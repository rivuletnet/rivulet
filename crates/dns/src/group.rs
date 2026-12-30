//! Server groups: concurrent members, answer validation and a fallback server.
use crate::{
    message::{self, Question},
    settings::{AcceptMode, Group},
    upstream::{Exchange, ServerContext, ServerInfo, Upstream},
};
use futures_util::{FutureExt, StreamExt, future::WeakShared, stream::FuturesUnordered};
use hickory_proto::op::{Message, ResponseCode};
use rivulet_config::rules::{Action, Condition, Policy, Rule};
use rivulet_core::{
    addr::Target,
    component::{BoxFuture, BuildError},
    error::{FlowError, FlowErrorKind},
    tag::Tag,
};
use rivulet_route::{Facts, RuleSet, Step, Table};
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    net::IpAddr,
    sync::{Arc, Mutex},
};

/// How one server of a group answered.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum MemberResult {
    /// A usable answer: NOERROR, or NXDOMAIN unless configured as a failure.
    Answer {
        /// Response code name.
        rcode: String,
        /// Address records of the answer.
        addresses: Vec<IpAddr>,
        /// Outcome of the accept condition; none when the group has none.
        accepted: Option<bool>,
    },
    /// No usable answer: an error, a timeout, or a failure response code.
    Failure {
        /// Error category or response code name.
        reason: String,
    },
    /// Still running when the group decided; the query was cancelled.
    Cancelled,
}

/// The fallback server's part in a group decision.
#[derive(Clone, Debug, Serialize)]
pub struct OtherwiseReport {
    /// Path of an endpoint-backed resolver on this branch.
    #[serde(skip)]
    pub path: Option<Arc<crate::AnswerPath>>,
    /// Fallback server.
    pub server: Tag,
    /// Whether it was queried while the members were still running.
    pub speculative: bool,
    /// Whether its result became the group's result.
    pub used: bool,
    /// Its result, when it finished.
    pub result: MemberResult,
    /// Nested decision when the fallback is itself a group.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<Box<GroupReport>>,
}

/// One member of a group decision.
#[derive(Clone, Debug, Serialize)]
pub struct MemberReport {
    /// Path of an endpoint-backed resolver on this branch.
    #[serde(skip)]
    pub path: Option<Arc<crate::AnswerPath>>,
    /// Actual answering leaf when this member also delegates.
    #[serde(skip)]
    pub answer_server: Option<Tag>,
    /// Member server.
    pub server: Tag,
    /// How it answered.
    #[serde(flatten)]
    pub result: MemberResult,
}

/// How the group chose its result.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum GroupOutcome {
    /// A member's answer was usable and passed the accept condition, if any.
    Selected {
        /// Winning member.
        server: Tag,
    },
    /// The fallback server's result was used.
    Otherwise,
    /// No answer passed the accept condition and there is no fallback; the
    /// last usable answer was returned without passing validation.
    NotAccepted {
        /// Member whose answer was returned.
        server: Tag,
    },
    /// No member produced a usable answer and there is no fallback.
    Failed,
}

/// Complete record of one group exchange, for explanations.
#[derive(Clone, Debug, Serialize)]
pub struct GroupReport {
    /// Group tag.
    pub group: Tag,
    /// Members in configuration order.
    pub members: Vec<MemberReport>,
    /// Fallback server, if configured.
    pub otherwise: Option<OtherwiseReport>,
    /// Decision.
    #[serde(flatten)]
    pub outcome: GroupOutcome,
}

impl GroupReport {
    /// Leaf whose answer was selected, including a nested fallback.
    pub fn answer_server(&self) -> Option<&Tag> {
        match &self.outcome {
            GroupOutcome::Selected { server } | GroupOutcome::NotAccepted { server } => self
                .members
                .iter()
                .find(|m| &m.server == server)
                .and_then(|m| m.answer_server.as_ref())
                .or(Some(server)),
            GroupOutcome::Otherwise => {
                let fallback = self.otherwise.as_ref()?;
                Some(
                    fallback
                        .group
                        .as_deref()
                        .and_then(Self::answer_server)
                        .unwrap_or(&fallback.server),
                )
            }
            GroupOutcome::Failed => None,
        }
    }
}

struct Acceptor {
    mode: AcceptMode,
    table: Table,
}
impl Acceptor {
    fn new(
        mode: AcceptMode,
        condition: &Condition,
        sets: &BTreeMap<Tag, rivulet_route::RuleSet>,
        tag: &Tag,
    ) -> Result<Self, BuildError> {
        // One rule whose match means "this address is acceptable".
        let policy = Policy {
            rules: vec![Rule {
                name: None,
                disabled: false,
                resolve: false,
                condition: condition.clone(),
                action: Action::Server(tag.clone()),
            }],
            fallback: None,
        };
        let table = Table::dns(&policy, sets).map_err(|e| format!("accept condition: {e}"))?;
        Ok(Self { mode, table })
    }
    fn address(&self, ip: IpAddr) -> bool {
        let facts = Facts::new(Target::Socket((ip, 0).into()));
        let mut evaluation = self.table.evaluate(&facts, false);
        matches!(evaluation.step(), Step::Done(d) if d.rule == Some(0))
    }
    // An answer without addresses (NXDOMAIN, an empty answer, other record
    // types) has nothing to validate and always passes.
    fn passes(&self, ips: &[IpAddr]) -> bool {
        if ips.is_empty() {
            return true;
        }
        match self.mode {
            AcceptMode::AllIps => ips.iter().all(|&ip| self.address(ip)),
            AcceptMode::AnyIp => ips.iter().any(|&ip| self.address(ip)),
        }
    }
}

/// One address of each private range, standing in for LAN answers.
const PRIVATE_PROBES: [IpAddr; 4] = [
    IpAddr::V4(std::net::Ipv4Addr::new(10, 0, 0, 1)),
    IpAddr::V4(std::net::Ipv4Addr::new(172, 16, 0, 1)),
    IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 0, 1)),
    IpAddr::V6(std::net::Ipv6Addr::new(0xfd00, 0, 0, 0, 0, 0, 0, 1)),
];

/// Whether an accept condition fails for an answer holding one private
/// address of any range. A condition that does not compile (an unknown rule
/// set) is reported by the build instead and counts as not rejecting.
pub(crate) fn rejects_private(
    mode: AcceptMode,
    condition: &Condition,
    sets: &BTreeMap<Tag, rivulet_route::RuleSet>,
) -> bool {
    let placeholder = Tag::new("accept").expect("valid tag");
    Acceptor::new(mode, condition, sets, &placeholder)
        .is_ok_and(|a| PRIVATE_PROBES.iter().any(|&ip| !a.passes(&[ip])))
}

// Each top-level exchange owns its own table. Share whole subgroups as well as
// leaves, so a diamond expands by server, not by path. Only live consumers
// keep work running; completed results remain available to lazy fallbacks.
type Work = BoxFuture<'static, Arc<Exchange>>;
enum Entry {
    Running(WeakShared<Work>),
    Done(Arc<Exchange>),
}
struct Query {
    question: Question,
    entries: Mutex<HashMap<usize, Entry>>,
}

tokio::task_local! {
    // Pass the table only while constructing a direct subgroup's future.
    // Neither polling a server nor a bootstrap lookup inherits the table.
    static PARENT: Arc<Query>;
}

impl Query {
    async fn ask(self: &Arc<Self>, server: &Arc<dyn Upstream>) -> Arc<Exchange> {
        // The group graph keeps the configured instances alive for the query.
        let key = Arc::as_ptr(server).cast::<()>() as usize;
        let work = {
            let mut entries = self.entries.lock().unwrap();
            let running = match entries.get(&key) {
                Some(Entry::Done(answer)) => return answer.clone(),
                Some(Entry::Running(work)) => work.upgrade(),
                None => None,
            };
            running.unwrap_or_else(|| {
                let (query, server) = (self.clone(), server.clone());
                let work: Work = Box::pin(async move {
                    let exchange = if server.info().kind == crate::ServerKind::Group {
                        PARENT
                            .sync_scope(query.clone(), || server.exchange(&query.question))
                            .await
                    } else {
                        server.exchange(&query.question).await
                    };
                    let answer = Arc::new(exchange);
                    query
                        .entries
                        .lock()
                        .unwrap()
                        .insert(key, Entry::Done(answer.clone()));
                    answer
                });
                let work = work.shared();
                entries.insert(key, Entry::Running(work.downgrade().unwrap()));
                work
            })
        };
        work.await
    }
}

async fn branch(
    query: Option<&Arc<Query>>,
    server: &Arc<dyn Upstream>,
    question: &Question,
) -> Exchange {
    let Some(query) = query else {
        return server.exchange(question).await;
    };
    let answer = query.ask(server).await;
    Exchange {
        result: answer.result.as_ref().cloned().map_err(|error| {
            let cause = std::error::Error::source(error).unwrap().to_string();
            let mut copy = FlowError::new(error.kind, cause);
            if let Some(reason) = error.reason() {
                copy = copy.with_reason(reason.clone());
            }
            if error.policy_denied() {
                copy = copy.with_policy_decision();
            }
            if error.is_destination_reply() {
                copy = copy.with_destination_reply();
            }
            copy
        }),
        path: answer.path.clone(),
        group: answer.group.clone(),
    }
}

pub(crate) struct GroupUpstream {
    share: bool,
    info: ServerInfo,
    members: Vec<Arc<dyn Upstream>>,
    otherwise: Option<Arc<dyn Upstream>>,
    accept: Option<Acceptor>,
    speculative: bool,
    fail_on_nxdomain: bool,
}

enum Verdict {
    Usable(Message, Option<bool>),
    Failed(Option<Message>, MemberResult),
}

impl GroupUpstream {
    pub(crate) fn build(
        info: ServerInfo,
        settings: &Group,
        ctx: &ServerContext,
        rule_sets: &BTreeMap<Tag, RuleSet>,
    ) -> Result<Self, BuildError> {
        let members: Vec<_> = settings
            .servers
            .iter()
            .map(|t| ctx.server(t))
            .collect::<Result<_, _>>()?;
        let otherwise = settings
            .otherwise
            .as_ref()
            .map(|t| ctx.server(t))
            .transpose()?;
        let accept = settings
            .accept
            .as_ref()
            .map(|(mode, c)| Acceptor::new(*mode, c, rule_sets, &ctx.tag))
            .transpose()?;
        // Flat groups with distinct members need no per-query table.
        let mut seen = HashSet::new();
        let share = members.iter().chain(&otherwise).any(|server| {
            server.info().kind == crate::ServerKind::Group
                || !seen.insert(server.info().tag.clone())
        });
        Ok(Self {
            share,
            info,
            members,
            otherwise,
            accept,
            speculative: settings.speculative,
            fail_on_nxdomain: settings.fail_on_nxdomain,
        })
    }
    fn judge(&self, result: Result<Message, FlowError>) -> Verdict {
        let m = match result {
            Ok(m) => m,
            Err(e) => {
                return Verdict::Failed(
                    None,
                    MemberResult::Failure {
                        reason: failure_reason(&e),
                    },
                );
            }
        };
        let code = m.metadata.response_code;
        let usable = code == ResponseCode::NoError
            || (code == ResponseCode::NXDomain && !self.fail_on_nxdomain);
        if !usable {
            let reason = message::rcode_name(code);
            return Verdict::Failed(Some(m), MemberResult::Failure { reason });
        }
        let accepted = self
            .accept
            .as_ref()
            .map(|a| a.passes(&message::addresses(&m)));
        Verdict::Usable(m, accepted)
    }
    async fn run(&self, question: &Question, query: Option<Arc<Query>>) -> Exchange {
        let query = query.as_ref();
        let mut members: Vec<MemberReport> = self
            .members
            .iter()
            .map(|m| MemberReport {
                answer_server: None,
                path: None,
                server: m.info().tag.clone(),
                result: MemberResult::Cancelled,
            })
            .collect();
        let mut running: FuturesUnordered<_> = self
            .members
            .iter()
            .enumerate()
            .map(|(i, m)| async move { (i, branch(query, m, question).await) })
            .collect();
        // The speculative query runs on its own task so it progresses while
        // members are awaited; dropping the guard cancels it.
        let mut speculative = None;
        if self.speculative
            && let Some(o) = &self.otherwise
        {
            let (o, question, query) = (o.clone(), question.clone(), query.cloned());
            speculative = Some(Abort(crate::router::spawn_query(async move {
                branch(query.as_ref(), &o, &question).await
            })));
        }
        // Best answer that failed validation, and the last failure response.
        let mut rejected: Option<(usize, Message)> = None;
        let mut failed: Option<(Option<Message>, FlowError)> = None;
        while let Some((i, exchange)) = running.next().await {
            members[i].path = exchange.path;
            members[i].answer_server = exchange
                .group
                .as_ref()
                .and_then(GroupReport::answer_server)
                .cloned();
            match self.judge(exchange.result) {
                Verdict::Usable(m, accepted) => {
                    members[i].result = MemberResult::Answer {
                        rcode: message::rcode_name(m.metadata.response_code),
                        addresses: message::addresses(&m),
                        accepted,
                    };
                    if accepted != Some(false) {
                        let otherwise = self.otherwise.as_ref().map(|o| OtherwiseReport {
                            server: o.info().tag.clone(),
                            path: None,
                            speculative: speculative.is_some(),
                            used: false,
                            result: MemberResult::Cancelled,
                            group: None,
                        });
                        return self.finish(
                            Ok(m),
                            members,
                            otherwise,
                            GroupOutcome::Selected {
                                server: self.members[i].info().tag.clone(),
                            },
                        );
                    }
                    rejected = Some((i, m));
                }
                Verdict::Failed(m, result) => {
                    let reason = match &result {
                        MemberResult::Failure { reason } => reason.clone(),
                        _ => String::new(),
                    };
                    members[i].result = result;
                    failed = Some((m, FlowError::new(FlowErrorKind::Dns, reason)));
                }
            }
        }
        if let Some(o) = &self.otherwise {
            let was_speculative = speculative.is_some();
            let exchange = match speculative {
                Some(mut task) => match (&mut task.0).await {
                    Ok(exchange) => exchange,
                    Err(e) => Exchange::single(Err(FlowError::new(FlowErrorKind::Cancelled, e))),
                },
                None => branch(query, o, question).await,
            };
            let result = match &exchange.result {
                Ok(m) => MemberResult::Answer {
                    rcode: message::rcode_name(m.metadata.response_code),
                    addresses: message::addresses(m),
                    accepted: None,
                },
                Err(e) => MemberResult::Failure {
                    reason: failure_reason(e),
                },
            };
            let report = OtherwiseReport {
                server: o.info().tag.clone(),
                path: exchange.path,
                speculative: was_speculative,
                used: true,
                result,
                group: exchange.group.map(Box::new),
            };
            return self.finish(
                exchange.result,
                members,
                Some(report),
                GroupOutcome::Otherwise,
            );
        }
        if let Some((i, m)) = rejected {
            let server = self.members[i].info().tag.clone();
            return self.finish(Ok(m), members, None, GroupOutcome::NotAccepted { server });
        }
        let result = match failed {
            Some((Some(m), _)) => Ok(m),
            Some((None, e)) => Err(e),
            None => Err(FlowError::new(FlowErrorKind::Dns, "group has no members")),
        };
        self.finish(result, members, None, GroupOutcome::Failed)
    }
    fn finish(
        &self,
        result: Result<Message, FlowError>,
        members: Vec<MemberReport>,
        otherwise: Option<OtherwiseReport>,
        outcome: GroupOutcome,
    ) -> Exchange {
        let path = match &outcome {
            GroupOutcome::Selected { server } | GroupOutcome::NotAccepted { server } => members
                .iter()
                .find(|m| &m.server == server)
                .and_then(|m| m.path.clone()),
            GroupOutcome::Otherwise => otherwise.as_ref().and_then(|o| o.path.clone()),
            GroupOutcome::Failed => None,
        };
        Exchange {
            path,
            result,
            group: Some(GroupReport {
                group: self.info.tag.clone(),
                members,
                otherwise,
                outcome,
            }),
        }
    }
}

struct Abort(tokio::task::JoinHandle<Exchange>);
impl Drop for Abort {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn failure_reason(e: &FlowError) -> String {
    match e.kind {
        FlowErrorKind::Timeout => "timeout".into(),
        _ => e.to_string(),
    }
}

impl Upstream for GroupUpstream {
    fn info(&self) -> &ServerInfo {
        &self.info
    }
    fn exchange<'a>(&'a self, question: &'a Question) -> BoxFuture<'a, Exchange> {
        let query = PARENT
            .try_with(Arc::clone)
            .ok()
            .filter(|parent| parent.question == *question)
            .or_else(|| {
                self.share.then(|| {
                    Arc::new(Query {
                        question: question.clone(),
                        entries: Mutex::default(),
                    })
                })
            });
        Box::pin(self.run(question, query))
    }
}
