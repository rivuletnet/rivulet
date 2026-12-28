//! Subcommands that talk to a running daemon over the control socket.
use crate::{
    Context, Failure,
    args::{
        CaptureAction, CaptureArgs, ChangesAction, ChangesArgs, CloseArgs, Command, ConfigAction,
        ConfigArgs, ConfigFile, DeviceAction, DeviceArgs, DevicesAction, DnsAction, DnsArgs,
        FlowFilterArgs, FlowsAction, FlowsArgs, FollowAction, GroupsAction, GroupsArgs,
        InsightAction, InsightArgs, LogsAction, LogsArgs, ManagedAction, ManagedArgs, ModeArgs,
        NetAction, NetArgs, NodesAction, NodesArgs, OverlayAction, OverlayArgs, PatchSource,
        PeriodArgs, ProfileArgs, RuleSetAction, RuleSetArgs, RulesAction, RulesArgs, StandbyAction,
        StandbyArgs, SubAction, SubArgs, TailscaleAction, TailscaleArgs, Transport, UpdateArgs,
        When, WhyArgs,
    },
    check::{diagnostics, read, read_whole, refuse_hidden},
    complete::Names,
    output,
    paths::{self, Paths, Platform, ProcessEnv},
    print,
};
use futures_util::StreamExt;
use rivulet_control::{
    Client, ClientError, DeviceThere, ErrorCode, Event, EventKind, InvalidConfig, Notice, RpcError,
    Update,
    methods::{
        AgentChangesMethod, AgentUndo, CaptiveBypass, CaptureGet, CaptureSet, ConclusionsList,
        ConfigApply, ConfigHandBack, ConfigHistory, ConfigPlan, ConfigRollback, ConfigTakeover,
        ConfigWrite, DaemonInfoMethod, DaemonUpdate, DaemonUpgrade, DiagnoseRun, DnsQueryMethod,
        FlowsClose, FlowsGroups, FlowsList, InsightExportMethod, InsightIncidentsMethod,
        InsightNetworksMethod, InsightNodeMethod, InsightNodesMethod, InsightOriginsMethod,
        InsightOutboundUsageMethod, InsightOverviewMethod, InsightProblemMethod,
        InsightProblemsMethod, InsightReportMethod, InsightServicesMethod, InsightSiteMethod,
        InsightSitesMethod, InsightTargetsMethod, InsightTimelineMethod, LogsRead, LogsSetLevel,
        ManagedStatusMethod, ManagedUpdate, Method, ModeSet, NetworkList, NetworkSetName,
        ObservationsClear, ObservationsList, OperationLevel, OutboundsTest, OverlayAdd,
        OverlayList, OverlayRemove, ProfileList, RouteExplain, RouteHitsMethod, RoutePreviewMethod,
        RuleSetList, RuleSetMatchMethod, RuleSetUpdateMethod, SelectorSelect, StandbyGet,
        StandbySet, StateGet, StatsGet, SubscriptionList, SubscriptionUpdateMethod,
        TailscaleLoginMethod, TailscaleSetExitNodeMethod, TailscaleStatusMethod,
        TrafficHistoryMethod,
    },
    types::{
        AgentChange, AgentChangeId, Apply, CaptureUpdate, CloseFlows, CloseSelection,
        ConclusionsQuery, ConfigInput, DaemonInfo, DiagnoseRequest, DnsQuery, Empty, Explain,
        ExplainSubject, FlowFilter, FlowGroupsQuery, FlowPage, FlowScope, FlowSort, HandBack,
        InsightAttempts, InsightExportQuery, InsightIncidentsQuery, InsightNetworksQuery,
        InsightNodeProfile, InsightNodeQuery, InsightNodesQuery, InsightOriginsQuery,
        InsightOutboundUsageQuery, InsightOverviewQuery, InsightProblemQuery, InsightProblemsQuery,
        InsightReportQuery, InsightServicesQuery, InsightSiteQuery, InsightSitesQuery,
        InsightTargetsQuery, InsightTimelineQuery, LatencyTest, LogLevel, LogQuery, Mode,
        NetworkNaming, NewOverlay, ObservationId, PlanFacts, PlanRequest, PlanTarget, ProfileQuery,
        RemoveOverlay, Rollback, RuleSetMatchRequest, RuleSetUpdate, Selection, SetLogLevel,
        Standby, StatsQuery, Subscribe, TailscaleLogin, TailscaleQuery, TailscaleSetExitNode,
        TailscaleState, Takeover, TrafficQuery, TrafficResolution, UpdateRequest, UpgradeRequest,
        Version, WritePatch,
    },
};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    io::{self, IsTerminal as _, Read as _, Write as _},
    path::{Path, PathBuf},
    time::Duration,
};

/// Where diagnostics of a configuration with a new overlay point: the
/// configuration is not a file anyone wrote.
const OVERLAY_LABEL: &str = "<configuration with the overlay>";
/// Where diagnostics of a written configuration point: the daemon's
/// configuration file as the patch would leave it.
const WRITE_LABEL: &str = "<configuration file after the patch>";

/// A change of another device that takes this long says what it waits for.
const CONFIRMING: Duration = Duration::from_secs(3);

/// Reads a patch and checks its syntax locally, so its errors point into
/// the patch rather than into the configuration.
fn read_patch(source: &PatchSource) -> Result<String, Failure> {
    let (text, label) = match (&source.inline, &source.file) {
        (Some(text), _) => (text.clone(), "<inline patch>".to_string()),
        (None, Some(file)) if file.as_os_str() == "-" => {
            let mut text = String::new();
            io::stdin()
                .read_to_string(&mut text)
                .map_err(|e| Failure::new(format!("cannot read standard input: {e}")))?;
            (text, "<stdin>".to_string())
        }
        (None, Some(file)) => (read(file)?, file.display().to_string()),
        (None, None) => unreachable!("clap requires a patch"),
    };
    refuse_hidden(Path::new(&label), &text)?;
    if let Err(list) = rivulet_config::parse_patch(&text) {
        return Err(Failure::new(format!(
            "{}{label} is not a valid patch",
            crate::check::config_diagnostics(Path::new(&label), &list)
        )));
    }
    Ok(text)
}

/// Runs a client subcommand on a single-threaded runtime.
pub(crate) fn run(ctx: &Context, command: Command) -> Result<(), Failure> {
    let system = cfg!(unix)
        && paths::is_root()
        && ctx.socket.as_deref().map_or_else(
            || ctx.system_paths().is_ok_and(|p| system_socket(&p.socket)),
            system_socket,
        );
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Failure::new(format!("cannot start the async runtime: {e}")))?
        .block_on(output::SYSTEM_COMMAND.scope(system, exec(ctx, command)))
}

/// The running kernel and where it keeps its files.
pub(crate) struct Running {
    pub paths: Paths,
    pub pid: u32,
    pub build: String,
}

/// The files of the kernel that answers, or why none does.
pub(crate) fn running(ctx: &Context) -> Result<Running, Failure> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Failure::new(format!("cannot start the async runtime: {e}")))?
        .block_on(async {
            let (mut client, socket) = connect_to(ctx).await?;
            let info = fetch::<DaemonInfoMethod>(&mut client, &Empty {}).await?;
            // The system's kernel answers on the system's socket.
            let system = ctx.system_paths().ok().filter(|p| p.socket == socket);
            let mut paths = match system {
                Some(system) => system,
                None => ctx.paths()?,
            };
            if let Some(dir) = socket.parent().filter(|_| cfg!(unix)) {
                paths.runtime_dir = dir.into();
            }
            paths.socket = socket;
            let file = config_path(&mut client, &info).await?;
            if let Some(dir) = file.as_deref().and_then(Path::parent) {
                paths.config_dir = dir.into();
            }
            if let Some(dir) = info.profile.and_then(|p| p.base_dir) {
                paths.config_dir = dir.into();
            }
            if let Some(file) = file {
                paths.config_file = file;
            }
            if let Some(at) = info.locations {
                paths.state_dir = at.state_dir.into();
                paths.cache_dir = at.cache_dir.into();
            }
            Ok(Running {
                paths,
                pid: info.pid,
                build: info.build,
            })
        })
}

/// The names the kernel knows, for a shell to complete; none when it does not
/// answer at once.
pub(crate) fn names(ctx: &Context, names: Names, group: Option<&str>) -> Vec<String> {
    let ask = async {
        let mut client = connect_whole(ctx).await?;
        Ok(match names {
            Names::Profiles => {
                let list = fetch::<ProfileList>(&mut client, &Empty {}).await?;
                list.into_iter().map(|p| p.name).collect()
            }
            Names::Subscriptions => {
                let list = fetch::<SubscriptionList>(&mut client, &ProfileQuery::default()).await?;
                list.into_iter().map(|s| s.tag).collect()
            }
            Names::RuleSets => {
                let list = fetch::<RuleSetList>(&mut client, &Empty {}).await?;
                list.into_iter().map(|s| s.tag).collect()
            }
            Names::Overlays => {
                let list = fetch::<OverlayList>(&mut client, &Empty {}).await?;
                list.into_iter().map(|o| o.id.to_string()).collect()
            }
            Names::Modes => fetch::<StateGet>(&mut client, &Empty {}).await?.modes,
            Names::AllGroups | Names::Groups | Names::Members | Names::Outbounds | Names::Nodes => {
                let mut state = fetch::<StateGet>(&mut client, &Empty {}).await?;
                state.expand();
                let groups = &state.groups;
                let imported = state.subscriptions.values().flatten();
                let members = groups
                    .values()
                    .flat_map(|g| &g.members)
                    .chain(imported.map(|node| &node.name))
                    .filter(|m| !groups.contains_key(*m));
                match names {
                    Names::AllGroups => groups.keys().cloned().collect(),
                    Names::Groups => groups
                        .iter()
                        .filter(|(_, g)| g.manual)
                        .map(|(name, _)| name.clone())
                        .collect(),
                    Names::Members => group
                        .and_then(|g| groups.get(g))
                        .map(|g| g.members.clone())
                        .unwrap_or_default(),
                    Names::Nodes => members
                        .cloned()
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .collect(),
                    _ => groups
                        .keys()
                        .chain(members.collect::<BTreeSet<_>>())
                        .cloned()
                        .collect(),
                }
            }
        })
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()
        .and_then(|runtime| {
            let answer: Result<Vec<String>, Failure> = runtime
                .block_on(async { tokio::time::timeout(Duration::from_secs(1), ask).await })
                .ok()?;
            answer.ok()
        })
        .unwrap_or_default()
}

/// The configuration file the kernel described by `info` uses.
async fn config_path(client: &mut Client, info: &DaemonInfo) -> Result<Option<PathBuf>, Failure> {
    let known = info
        .locations
        .as_ref()
        .and_then(|l| l.config_file.clone())
        .or_else(|| info.profile.as_ref().map(|p| p.path.clone()));
    Ok(match known {
        Some(path) => Some(path),
        // An older kernel tells only with the configuration.
        None => client.config(None).await.map_err(failure)?.file.path,
    }
    .map(Into::into))
}

/// Connects to the kernel. What it sends has its credentials hidden unless
/// `--show-secrets` asks for them, so no command prints one by itself.
pub(crate) async fn connect(ctx: &Context) -> Result<Client, Failure> {
    let client = connect_signed(ctx).await?;
    Ok(if ctx.show_secrets {
        client
    } else {
        client.with_filter(rivulet_config::secrets::hide)
    })
}

/// [`connect`] without hiding anything, for the command whose whole point is
/// to show a secret.
async fn connect_signed(ctx: &Context) -> Result<Client, Failure> {
    // Requests with an actor of their own say it again there, for kernels that
    // do not know this one yet.
    let mut client = connect_whole(ctx).await?;
    // A rollback nobody signs is recorded with the generation it restores.
    if ctx.agent.is_some() || ctx.words != "rivulet config rollback" {
        client = client.with_actor(ctx.actor());
    }
    if ctx.agent.is_some() {
        client = client.as_agent();
    }
    Ok(client)
}

/// [`connect`] without hiding anything, to read a configuration that goes
/// back to the kernel or is compared rather than printed.
async fn connect_whole(ctx: &Context) -> Result<Client, Failure> {
    Ok(connect_to(ctx).await?.0)
}

fn system_socket(socket: &Path) -> bool {
    paths::socket_candidates(
        &paths::Overrides::default(),
        &ProcessEnv,
        true,
        Platform::current(),
    )
    .iter()
    .any(|p| p == socket)
}

fn system_denied(socket: &Path) -> Failure {
    let action = if cfg!(windows) {
        "run this command in an administrator terminal"
    } else {
        "rerun this command with sudo"
    };
    let message = format!(
        "permission denied on {}: the kernel runs as a system service; {action}, or ask an administrator to add your account to control.unix_users in device.jsonc (full control)",
        socket.display()
    );
    Failure::from_rpc(
        RpcError::new(ErrorCode::Forbidden, message)
            .with_reason(rivulet_control::Reason::service_permission_denied()),
    )
}

/// Connects to the kernel and tells on which socket.
async fn connect_to(ctx: &Context) -> Result<(Client, PathBuf), Failure> {
    let candidates = match &ctx.socket {
        Some(socket) => vec![socket.clone()],
        None => paths::socket_candidates(
            &ctx.overrides,
            &ProcessEnv,
            paths::is_root(),
            Platform::current(),
        ),
    };
    // Someone without a network looks here first.
    let blocked = candidates
        .iter()
        .find_map(|p| crate::block::blocked(p.parent()?))
        .map_or_else(String::new, |b| format!("; {}", b.text()));
    let Some(socket) = candidates.iter().find(|p| paths::exists(p)) else {
        let tried: Vec<_> = candidates.iter().map(|p| p.display().to_string()).collect();
        return Err(Failure::new(format!(
            "rivulet is not running: no control socket at {}{blocked}",
            tried.join(" or ")
        )));
    };
    let client = Client::connect(socket).await.map_err(|e| match e {
        ClientError::Io(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
            Failure::new(format!(
                "rivulet is not running: {} refuses connections{blocked}",
                socket.display()
            ))
        }
        ClientError::Io(e)
            if e.kind() == io::ErrorKind::PermissionDenied && system_socket(socket) =>
        {
            system_denied(socket)
        }
        e => Failure::new(format!("cannot connect to {}: {e}", socket.display())),
    })?;
    let client = match &ctx.device {
        Some(device) => client.on_device(device.clone()),
        None => client,
    };
    Ok((client, socket.clone()))
}

/// Explains a failed call. Invalid configurations list their diagnostics
/// against `file`, the configuration that was sent.
pub(crate) fn remote(error: RpcError, file: Option<&Path>) -> Failure {
    if error.code == ErrorCode::MethodNotFound as i32 {
        let words = format!(
            "the running daemon is an older build that does not know this command ({}); \
             restart it with this rivulet once (`upgrade` needs a daemon that supports it)",
            error.message
        );
        return Failure::explained(error, words);
    }
    if error.code == ErrorCode::InvalidConfig as i32
        && let Some(data) = error
            .data
            .clone()
            .and_then(|d| serde_json::from_value::<InvalidConfig>(d).ok())
    {
        let file = file.unwrap_or(Path::new("<config>"));
        let words = format!(
            "{}{} is invalid; nothing changed",
            diagnostics(
                file,
                data.diagnostics.iter().map(|d| (
                    d.line,
                    d.column,
                    d.path.as_str(),
                    d.message.as_str()
                ))
            ),
            file.display()
        );
        return Failure::explained(error, words);
    }
    if error.code == ErrorCode::FileChanged as i32 {
        let words = format!("{} (`{} config apply`)", error.message, output::program());
        return Failure::explained(error, words);
    }
    if error.code == ErrorCode::GenerationConflict as i32 {
        let current = error
            .data
            .as_ref()
            .and_then(|d| d["current_generation"].as_u64())
            .map_or_else(String::new, |g| format!(" (now generation {g})"));
        let words = format!(
            "the configuration changed since the given base generation{current}; review with `{} config plan` and apply again",
            output::program()
        );
        return Failure::explained(error, words);
    }
    match &error.data {
        Some(data) => {
            let words = format!("{} ({data})", error.message);
            Failure::explained(error, words)
        }
        None => Failure::from_rpc(error),
    }
}

pub(crate) fn transport(error: ClientError) -> Failure {
    Failure::new(format!("control connection failed: {error}"))
}

/// A reply of the kernel, with its result as it came.
#[derive(serde::Deserialize)]
struct Reply<'a> {
    #[serde(borrow)]
    result: Option<&'a serde_json::value::RawValue>,
    error: Option<RpcError>,
}

/// Calls `M`. With `--json` the result goes to standard output as the kernel
/// sent it; otherwise `human` formats it.
async fn call<M: Method>(
    client: &mut Client,
    json: bool,
    params: &M::Params,
    file: Option<&Path>,
    human: impl FnOnce(M::Output) -> String,
) -> Result<(), Failure> {
    if json {
        let raw = client.call_raw::<M>(params).await.map_err(failure)?;
        let reply: Reply<'_> =
            serde_json::from_slice(&raw).map_err(|e| transport(ClientError::Json(e)))?;
        return match reply.error {
            Some(e) => Err(remote(e, file)),
            // A result may be null.
            None => print(&format!("{}\n", reply.result.map_or("null", |r| r.get()))),
        };
    }
    let device = client.device().map(str::to_owned);
    let changes = M::LEVEL != OperationLevel::ReadOnly && M::NAME != ProfileList::NAME;
    let call = client.call::<M>(params);
    tokio::pin!(call);
    let result = tokio::select! {
        result = &mut call => result,
        // Most are confirmed at once; one that ends the connection is not.
        device = async {
            tokio::time::sleep(CONFIRMING).await;
            match device {
                Some(device) if changes => device,
                _ => std::future::pending().await,
            }
        } => {
            eprintln!(
                "waiting for {device} to be reached again; a change that ends the connection \
                 is taken back there within 30 seconds"
            );
            call.await
        }
    };
    match result {
        Ok(result) => print(&human(result)),
        Err(ClientError::Remote(e)) => Err(remote(e, file)),
        Err(e) => Err(transport(e)),
    }
}

/// `rivulet report`: every page of the report into a file, or to
/// standard output with `-o -`.
async fn report(client: &mut Client, args: crate::args::ReportArgs) -> Result<(), Failure> {
    use rivulet_control::types::ReportCategory;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let mut keep: Vec<ReportCategory> = ReportCategory::ALL
        .into_iter()
        .filter(|c| c.kept_by_default())
        .collect();
    keep.extend(args.keep.iter().map(|c| ReportCategory::from(*c)));
    let dropped: Vec<ReportCategory> = args.drop.iter().map(|c| (*c).into()).collect();
    keep.retain(|c| !dropped.contains(c));
    let mut query = InsightReportQuery {
        since_ms: moment(args.period.since),
        until_ms: until(&args.period),
        keep: Some(keep),
        after: None,
    };
    let path = args
        .output
        .unwrap_or_else(|| output::report_file(now).into());
    let to_stdout = path.as_os_str() == "-";
    let mut out: Box<dyn io::Write> = if to_stdout {
        Box::new(io::stdout().lock())
    } else {
        let file = std::fs::File::create(&path)
            .map_err(|e| Failure::new(format!("{}: {e}", path.display())))?;
        Box::new(io::BufWriter::new(file))
    };
    let (mut lines, mut bytes) = (0usize, 0usize);
    loop {
        let page = match client.call::<InsightReportMethod>(&query).await {
            Ok(page) => page,
            Err(ClientError::Remote(e)) => return Err(remote(e, None)),
            Err(e) => return Err(transport(e)),
        };
        for line in &page.lines {
            writeln!(out, "{line}").map_err(|e| Failure::new(e.to_string()))?;
            lines += 1;
            bytes += line.len() + 1;
        }
        match page.next {
            Some(next) => {
                query = InsightReportQuery {
                    after: Some(next),
                    ..Default::default()
                }
            }
            None => break,
        }
    }
    out.flush().map_err(|e| Failure::new(e.to_string()))?;
    if !to_stdout {
        print(&output::report_written(&path, lines, bytes))?;
    }
    Ok(())
}

/// Calls `M` for a command that also reads other methods: the error of the
/// call as a [`Failure`].
async fn fetch<M: Method>(client: &mut Client, params: &M::Params) -> Result<M::Output, Failure> {
    client.call::<M>(params).await.map_err(failure)
}

/// Why a call failed.
fn failure(e: ClientError) -> Failure {
    match e {
        ClientError::Remote(e) => remote(e, None),
        e => transport(e),
    }
}

/// The networks' names by identifier, to show names instead of
/// identifiers. Empty when the kernel cannot list them.
async fn network_names(client: &mut Client) -> output::Names {
    let list = client
        .call::<NetworkList>(&Empty {})
        .await
        .unwrap_or_default();
    output::Names::new(&list)
}

/// The identifier of the network an option names, by name or identifier;
/// `current` stays as it is.
async fn network_id(client: &mut Client, given: Option<String>) -> Result<Option<String>, Failure> {
    let Some(given) = given else {
        return Ok(None);
    };
    if given == "current" {
        return Ok(Some(given));
    }
    let list = fetch::<NetworkList>(client, &Empty {}).await?;
    if list.iter().any(|n| n.id == given) {
        return Ok(Some(given));
    }
    let named: Vec<_> = list
        .iter()
        .filter(|n| n.name.eq_ignore_ascii_case(&given))
        .collect();
    match named.as_slice() {
        [one] => Ok(Some(one.id.clone())),
        [] => Err(Failure::new(format!(
            "no network named '{given}': see `{} networks list`",
            output::program()
        ))),
        _ => Err(Failure::new(format!(
            "several networks are named '{given}': give its identifier (`{} networks list --wide`)",
            output::program()
        ))),
    }
}

/// `rivulet networks clear`: forgets the path observations behind the
/// conclusions on a network or a node.
async fn net_clear(
    c: &mut Client,
    json: bool,
    on: String,
    only: Option<crate::args::PathConclusion>,
) -> Result<(), Failure> {
    use crate::args::PathConclusion;
    use rivulet_control::types::{ConclusionKind, ObservationPath};
    let observations = fetch::<ObservationsList>(c, &Empty {}).await?;
    let node = observations
        .iter()
        .any(|o| matches!(&o.path, ObservationPath::Node { tag, .. } if *tag == on));
    let current = fetch::<DaemonInfoMethod>(c, &Empty {})
        .await?
        .network
        .map(|n| n.id);
    let (network, label) = if node {
        (None, format!("node {on}"))
    } else {
        let id = match network_id(c, Some(on.clone())).await? {
            Some(id) if id == "current" => current
                .clone()
                .ok_or_else(|| Failure::new("not on a known network"))?,
            Some(id) => id,
            None => unreachable!("a name was given"),
        };
        let names = network_names(c).await;
        let label = format!("network {}", names.network(&id));
        (Some(id), label)
    };
    let wanted = only.map(|k| match k {
        PathConclusion::Ipv6Unreachable => ConclusionKind::Ipv6Unreachable,
        PathConclusion::QuicUnreachable => ConclusionKind::QuicUnreachable,
        PathConclusion::MtuBlackhole => ConclusionKind::MtuBlackhole,
        PathConclusion::CaptivePortal => ConclusionKind::CaptivePortal,
        PathConclusion::SuspectDns => ConclusionKind::SuspectDns,
    });
    let chosen: Vec<_> = observations
        .into_iter()
        .filter(|o| match (&o.path, &network) {
            (ObservationPath::Node { tag, .. }, None) => *tag == on,
            (ObservationPath::Direct { .. }, Some(id)) => {
                o.network_id.as_ref().or(current.as_ref()) == Some(id)
            }
            _ => false,
        })
        .filter(|o| wanted.is_none_or(|k| output::conclusions::fact_kind(&o.fact) == k))
        .collect();
    if chosen.is_empty() {
        return Err(Failure::new(format!(
            "no conclusions on {label} to clear: see `{} networks conclusions`",
            output::program()
        )));
    }
    let mut kinds = Vec::new();
    for o in &chosen {
        fetch::<ObservationsClear>(c, &ObservationId { id: o.id }).await?;
        let kind = output::conclusions::fact_kind(&o.fact);
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    if json {
        return print(&format!(
            "{}\n",
            serde_json::to_string(&chosen).unwrap_or_default()
        ));
    }
    print(&output::conclusions::cleared(&kinds, &label))
}

/// The moment in Unix milliseconds.
fn moment(when: Option<When>) -> Option<u64> {
    when.map(|when| output::moment(when, output::now_ms()))
}

/// When the period ends, in Unix milliseconds.
fn until(period: &PeriodArgs) -> Option<u64> {
    let now = output::now_ms();
    period
        .until
        .map(|when| output::until(when, period.since, now))
}

/// The problems of the period an answer covers, to go under it.
async fn meanwhile(
    c: &mut Client,
    network_id: Option<String>,
    since_ms: u64,
    until_ms: u64,
) -> Result<String, Failure> {
    let query = InsightProblemsQuery {
        network_id,
        since_ms: Some(since_ms),
        until_ms: Some(until_ms),
    };
    let problems = fetch::<InsightProblemsMethod>(c, &query).await?;
    Ok(output::insight::meanwhile(
        &problems,
        &network_names(c).await,
    ))
}

/// `rivulet insight`.
async fn insight(client: &mut Client, json: bool, action: InsightAction) -> Result<(), Failure> {
    let c = client;
    match action {
        InsightAction::Export => {
            // Every page in one document, as the first page has it.
            let mut document: Option<rivulet_control::types::InsightExport> = None;
            let mut after = None;
            loop {
                let page = fetch::<InsightExportMethod>(c, &InsightExportQuery { after }).await?;
                after = page.next.clone();
                match &mut document {
                    None => document = Some(page),
                    Some(document) => {
                        document.slots.extend(page.slots);
                        document.reference.extend(page.reference);
                    }
                }
                if after.is_none() {
                    break;
                }
            }
            let mut document = document.expect("one page at least");
            document.next = None;
            let text =
                serde_json::to_string_pretty(&document).map_err(|e| Failure::new(e.to_string()))?;
            print(&format!("{text}\n"))
        }
        InsightAction::Report(args) => report(c, args).await,
        InsightAction::Status { period, network } => {
            let query = InsightOverviewQuery {
                network_id: network_id(c, network.clone()).await?,
                since_ms: moment(period.since),
                until_ms: until(&period),
                bars: None,
            };
            if json {
                return call::<InsightOverviewMethod>(c, json, &query, None, |_| String::new())
                    .await;
            }
            let overview = fetch::<InsightOverviewMethod>(c, &query).await?;
            // Those of the hours the overview covers.
            let problems = InsightProblemsQuery {
                network_id: query.network_id,
                since_ms: Some(overview.since_ms),
                until_ms: Some(overview.until_ms),
            };
            let problems = fetch::<InsightProblemsMethod>(c, &problems).await?;
            let names = network_names(c).await;
            print(&output::insight::overview(&overview, &problems, &names))
        }
        InsightAction::Problems { id: Some(id), .. } => {
            let names = network_names(c).await;
            call::<InsightProblemMethod>(c, json, &InsightProblemQuery { id }, None, |p| {
                output::insight::problem(&p, &names)
            })
            .await
        }
        InsightAction::Problems {
            id: None,
            period,
            network,
        } => {
            let query = InsightProblemsQuery {
                network_id: network_id(c, network).await?,
                since_ms: moment(period.since),
                until_ms: until(&period),
            };
            let names = network_names(c).await;
            call::<InsightProblemsMethod>(c, json, &query, None, |p| {
                output::insight::problems(&p, &names)
            })
            .await
        }
        InsightAction::Sites {
            site: None,
            period,
            network,
            via,
            limit,
        } => {
            let query = InsightSitesQuery {
                network_id: network_id(c, network).await?,
                outbound: via,
                since_ms: moment(period.since),
                until_ms: until(&period),
                limit: Some(limit),
            };
            if json {
                return call::<InsightSitesMethod>(c, json, &query, None, |_| String::new()).await;
            }
            let sites = fetch::<InsightSitesMethod>(c, &query).await?;
            let then = meanwhile(c, query.network_id, sites.since_ms, sites.until_ms).await?;
            print(&(output::insight::sites(&sites) + &then))
        }
        InsightAction::Sites {
            site: Some(site),
            period,
            network,
            ..
        } => {
            // Any domain stands for its site here.
            let query = InsightSiteQuery {
                site,
                network_id: network_id(c, network).await?,
                since_ms: moment(period.since),
                until_ms: until(&period),
            };
            if json {
                return call::<InsightSiteMethod>(c, json, &query, None, |_| String::new()).await;
            }
            let site = fetch::<InsightSiteMethod>(c, &query).await?;
            let then = meanwhile(c, query.network_id, site.since_ms, site.until_ms).await?;
            print(&(output::insight::site(&site) + &then))
        }
        InsightAction::Outbounds {
            outbound,
            period,
            network,
        } => {
            let query = InsightOutboundUsageQuery {
                network_id: network_id(c, network).await?,
                outbound,
                since_ms: moment(period.since),
                until_ms: until(&period),
            };
            if json {
                return call::<InsightOutboundUsageMethod>(c, json, &query, None, |_| {
                    String::new()
                })
                .await;
            }
            let used = fetch::<InsightOutboundUsageMethod>(c, &query).await?;
            let then = meanwhile(c, query.network_id, used.since_ms, used.until_ms).await?;
            print(&(output::insight::outbounds(&used) + &then))
        }
        InsightAction::Origins {
            network,
            period,
            wide,
        } => {
            let params = InsightOriginsQuery {
                network_id: network_id(c, network).await?,
                since_ms: moment(period.since),
                until_ms: until(&period),
                ..Default::default()
            };
            let names = network_names(c).await;
            call::<InsightOriginsMethod>(c, json, &params, None, |o| {
                output::insight_origins(&o, &names, wide)
            })
            .await
        }
        InsightAction::Targets {
            target,
            network,
            period,
        } => {
            let params = InsightTargetsQuery {
                network_id: network_id(c, network).await?,
                target,
                since_ms: moment(period.since),
                until_ms: until(&period),
                ..Default::default()
            };
            call::<InsightTargetsMethod>(c, json, &params, None, |t| output::insight_targets(&t))
                .await
        }
        InsightAction::Networks { period, wide } => {
            let params = InsightNetworksQuery {
                since_ms: moment(period.since),
                until_ms: until(&period),
            };
            let names = network_names(c).await;
            call::<InsightNetworksMethod>(c, json, &params, None, |n| {
                output::insight_networks(&n, &names, wide)
            })
            .await
        }
        InsightAction::Review { period } => {
            let params = rivulet_control::types::InsightReviewQuery {
                since_ms: moment(period.since),
                until_ms: until(&period),
            };
            call::<rivulet_control::methods::InsightReviewMethod>(c, json, &params, None, |t| {
                output::review(&t)
            })
            .await
        }
        InsightAction::Incidents { network, since } => {
            let params = InsightIncidentsQuery {
                since_ms: moment(since),
                network: network_id(c, network).await?,
            };
            let names = network_names(c).await;
            call::<InsightIncidentsMethod>(c, json, &params, None, |t| {
                output::incidents(&t, &names)
            })
            .await
        }
        InsightAction::Timeline { network, period } => {
            let params = InsightTimelineQuery {
                since_ms: moment(period.since),
                until_ms: until(&period),
                network: network_id(c, network).await?,
            };
            let names = network_names(c).await;
            call::<InsightTimelineMethod>(c, json, &params, None, |t| output::timeline(&t, &names))
                .await
        }
        InsightAction::Traffic {
            period:
                PeriodArgs {
                    since: None,
                    until: None,
                },
            wide,
        } => {
            let query = StatsQuery {
                memory: wide.then_some(true),
            };
            let show = |s| output::stats(&s, wide);
            let result = call::<StatsGet>(c, json, &query, None, show).await;
            // Older daemons accept only the original empty parameter set.
            if wide
                && let Err(failure) = &result
                && failure
                    .error
                    .as_ref()
                    .is_some_and(|e| e.code == ErrorCode::InvalidParams as i32)
            {
                return call::<StatsGet>(c, json, &StatsQuery::default(), None, show).await;
            }
            result
        }
        InsightAction::Traffic { period, .. } => {
            let query = TrafficQuery {
                resolution: TrafficResolution::Hour,
                since_ms: moment(period.since),
                until_ms: until(&period),
            };
            call::<TrafficHistoryMethod>(c, json, &query, None, |h| output::traffic_hours(&h)).await
        }
    }
}

/// Asks whether to go on, having said what happens then; `unasked` is the
/// error where nobody can answer.
fn confirm(what: &str, unasked: &str) -> Result<(), Failure> {
    if !io::stdin().is_terminal() {
        return Err(Failure::new(unasked));
    }
    let mut stderr = io::stderr().lock();
    write!(stderr, "{what}continue? [y/N] ")
        .and_then(|()| stderr.flush())
        .map_err(|e| Failure::new(format!("cannot prompt for confirmation: {e}")))?;
    let mut answer = String::new();
    io::stdin()
        .read_line(&mut answer)
        .map_err(|e| Failure::new(format!("cannot read confirmation: {e}")))?;
    if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
        return Err(Failure::new("cancelled"));
    }
    Ok(())
}

/// `host:port` for `route.explain`: a destination without a port gets 443,
/// a bare IPv6 address its brackets.
pub(crate) fn destination(target: &str) -> String {
    const PORT: u16 = 443;
    if target.parse::<std::net::Ipv6Addr>().is_ok() {
        return format!("[{target}]:{PORT}");
    }
    if let Some(rest) = target.strip_prefix('[') {
        return match rest.split_once(']') {
            Some((_, "")) => format!("{target}:{PORT}"),
            _ => target.to_string(),
        };
    }
    match target.rsplit_once(':') {
        Some((_, port)) if port.parse::<u16>().is_ok() => target.to_string(),
        _ => format!("{target}:{PORT}"),
    }
}

/// The site of the command line, which is a registrable domain: the kernel
/// keeps flows by it, so a host below it would silently match nothing.
async fn site(c: &mut Client, name: String) -> Result<String, Failure> {
    if let Ok(ip) = name.parse::<std::net::IpAddr>() {
        return Ok(ip.to_string());
    }
    let name = name.to_ascii_lowercase();
    let known = fetch::<rivulet_control::methods::DomainRegistrable>(
        c,
        &rivulet_control::types::RegistrableRequest {
            names: vec![name.clone()],
        },
    )
    .await?;
    match known.into_iter().find_map(|r| r.registrable_domain) {
        Some(site) if site != name => Err(Failure::new(format!(
            "{name} belongs to the site {site}: use {site}"
        ))),
        _ => Ok(name),
    }
}

/// The flow filter of the command line.
async fn flow_filter(c: &mut Client, f: FlowFilterArgs) -> Result<FlowFilter, Failure> {
    let service = match f.site {
        Some(name) => Some(site(c, name).await?),
        None => None,
    };
    Ok(FlowFilter {
        id: None,
        session: f.session,
        inbound: f.inbound,
        network_id: network_id(c, f.network).await?,
        outbound: f.via,
        network: f.transport.map(Into::into),
        app: f.app,
        service,
        transfer_issue: f.stalled.then_some(true),
        origin_kind: f.origin_kind.map(Into::into),
        origin_key: f.origin,
        target_key: f.target,
    })
}

/// Keep unknown fields in --json, including those inside a page from a
/// newer daemon. Shrink a page at the same cursor if large records fill
/// the frame; one unrepresentable record is still an error.
async fn read_page<M: Method>(
    c: &mut Client,
    limit: &mut u32,
    params: impl Fn(u32) -> M::Params,
) -> Result<Value, Failure> {
    *limit = (*limit).min(500);
    loop {
        match c.call_value::<M>(&params(*limit)).await {
            Err(ClientError::Remote(e))
                if *limit > 1 && e.code == ErrorCode::MessageTooLarge as i32 =>
            {
                *limit /= 2;
            }
            result => return result.map_err(failure),
        }
    }
}

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, Failure> {
    serde_json::from_value(value).map_err(|e| transport(ClientError::Json(e)))
}

fn take_rows(page: &mut Value, field: &str) -> Result<Vec<Value>, Failure> {
    match page[field].take() {
        Value::Array(rows) => Ok(rows),
        _ => Err(transport(ClientError::Protocol(format!("missing {field}")))),
    }
}

/// The first reply supplies the total and the optional session trace.
async fn flow_pages(c: &mut Client, page: &FlowPage) -> Result<Value, Failure> {
    let mut limit = page.limit;
    let get = |offset| {
        move |limit| FlowPage {
            offset,
            limit,
            ..page.clone()
        }
    };
    let mut result = read_page::<FlowsList>(c, &mut limit, get(page.offset)).await?;
    let total = decode::<u64>(result["total"].clone())?;
    let wanted = total.saturating_sub(page.offset).min(u64::from(page.limit));
    let mut flows = take_rows(&mut result, "flows")?;
    while !flows.is_empty() && (flows.len() as u64) < wanted {
        let offset = page.offset + flows.len() as u64;
        limit = limit.min(page.limit - flows.len() as u32);
        let mut next = read_page::<FlowsList>(c, &mut limit, get(offset)).await?;
        let more = take_rows(&mut next, "flows")?;
        if more.is_empty() {
            break;
        }
        flows.extend(more);
    }
    result["flows"] = Value::Array(flows);
    Ok(result)
}

/// Logs page backwards, but each page and the combined result are oldest first.
async fn log_pages(c: &mut Client, query: &LogQuery) -> Result<Value, Failure> {
    let mut limit = query.limit;
    let get = |before_seq| {
        move |limit| LogQuery {
            before_seq,
            limit,
            ..query.clone()
        }
    };
    let mut result = read_page::<LogsRead>(c, &mut limit, get(query.before_seq)).await?;
    let mut entries = take_rows(&mut result, "entries")?;
    let mut full = entries.len() == limit as usize;
    entries.reverse();
    while full && entries.len() < query.limit as usize {
        let Some(last) = entries.last() else { break };
        let before = decode::<u64>(last["seq"].clone())?;
        limit = limit.min(query.limit - entries.len() as u32);
        let mut next = read_page::<LogsRead>(c, &mut limit, get(Some(before))).await?;
        let more = take_rows(&mut next, "entries")?;
        full = more.len() == limit as usize;
        entries.extend(more.into_iter().rev());
    }
    entries.reverse();
    result["entries"] = Value::Array(entries);
    Ok(result)
}

/// `rivulet flows list|closed|rejected`: `page` without its filter.
async fn flow_list(
    c: &mut Client,
    json: bool,
    filter: FlowFilterArgs,
    mut page: FlowPage,
    columns: output::FlowColumns,
) -> Result<(), Failure> {
    page.filter = flow_filter(c, filter).await?;
    let result = flow_pages(c, &page).await?;
    if json {
        return print(&format!("{result}\n"));
    }
    print(&output::flows(
        &decode(result)?,
        page.offset,
        page.scope,
        output::now_ms(),
        columns,
    ))
}

/// One page of flows, not filtered.
fn flow_page(scope: FlowScope, offset: u64, limit: u32) -> FlowPage {
    FlowPage {
        scope,
        offset,
        limit,
        filter: FlowFilter::default(),
        sort: FlowSort::Default,
        since_ms: None,
        until_ms: None,
    }
}

/// `rivulet flows show`: the flow wherever the kernel keeps it, open,
/// closed or rejected. The destinations of a datagram session are refused
/// one by one under its number: they follow the session, or stand for it
/// when it got nowhere else.
async fn flow_show(c: &mut Client, json: bool, id: u64) -> Result<(), Failure> {
    let mut found = Vec::new();
    for (scope, limit) in [
        (FlowScope::Active, 1),
        (FlowScope::Closed, 1),
        (FlowScope::Rejected, 10),
    ] {
        if scope == FlowScope::Closed && !found.is_empty() {
            continue;
        }
        let mut params = flow_page(scope, 0, limit);
        params.filter.id = Some(id);
        let list = fetch::<FlowsList>(c, &params).await?;
        found.extend(list.flows.into_iter().map(|flow| (scope, flow)));
    }
    if found.len() > 1 && found[0].0 != FlowScope::Rejected && found[0].1.route.outbound.is_empty()
    {
        found.remove(0);
    }
    let Some((_, first)) = found.first() else {
        return Err(Failure::new(format!(
            "no flow {id}: it is neither open nor among the recent ones"
        )));
    };
    if json {
        return print(&format!("{}\n", json!(first)));
    }
    let names = network_names(c).await;
    let shown: Vec<String> = found
        .iter()
        .map(|(scope, flow)| output::flow_show(flow, *scope, &names, output::now_ms()))
        .collect();
    print(&shown.join("\n"))
}

/// `rivulet flows close`: the flows named, or every open one the filters
/// match, after saying how many that is.
async fn flows_close(c: &mut Client, json: bool, args: CloseArgs) -> Result<(), Failure> {
    let mut closed = 0;
    let mut missing = Vec::new();
    if args.ids.is_empty() {
        let mut page = flow_page(FlowScope::Active, 0, 1);
        page.filter = flow_filter(c, args.filter).await?;
        let matches = fetch::<FlowsList>(c, &page).await?.total;
        if !json {
            print(&format!(
                "{matches} open flow{} match\n",
                output::plural(matches)
            ))?;
        }
        if matches > 0 {
            page.limit = u32::MAX;
            let selection = CloseSelection::Page(Box::new(page));
            closed = fetch::<FlowsClose>(c, &CloseFlows { selection })
                .await?
                .closed;
        }
    }
    for id in args.ids {
        let selection = CloseSelection::FlowId(id);
        match c.call::<FlowsClose>(&CloseFlows { selection }).await {
            Ok(done) => closed += done.closed,
            Err(ClientError::Remote(e)) if e.code == ErrorCode::NotFound as i32 => {
                missing.push(id.to_string());
            }
            Err(ClientError::Remote(e)) => return Err(remote(e, None)),
            Err(e) => return Err(transport(e)),
        }
    }
    let closed_text = format!("closed {closed} flow{}", output::plural(closed));
    if !missing.is_empty() {
        let others = if closed > 0 {
            format!(" ({closed_text})")
        } else {
            String::new()
        };
        return Err(Failure::new(format!(
            "no open flow {}{others}: see `{} flows list`",
            missing.join(", "),
            output::program()
        )));
    }
    print(&if json {
        format!("{}\n", json!({"closed": closed}))
    } else {
        closed_text + "\n"
    })
}

/// `rivulet nodes list`: the record of every node, those without flows or
/// tests too.
async fn nodes_list(
    c: &mut Client,
    json: bool,
    subscription: Option<String>,
    query: InsightNodesQuery,
) -> Result<(), Failure> {
    let of = |subscription| InsightNodesQuery {
        subscription,
        ..query.clone()
    };
    let known = fetch::<SubscriptionList>(c, &ProfileQuery::default()).await?;
    let known: Vec<String> = known.into_iter().map(|s| s.tag).collect();
    if let Some(name) = &subscription
        && !known.contains(name)
    {
        return Err(Failure::new(format!(
            "no subscription named '{name}': see `{} subscriptions list`",
            output::program()
        )));
    }
    let mut list = fetch::<InsightNodesMethod>(c, &of(subscription.clone())).await?;
    if subscription.is_none() {
        let mut seen: BTreeSet<String> = list.nodes.iter().map(|n| n.outbound.clone()).collect();
        for name in known {
            // Asked for one subscription, the kernel lists all of its nodes.
            for node in fetch::<InsightNodesMethod>(c, &of(Some(name))).await?.nodes {
                if seen.insert(node.outbound.clone()) {
                    list.nodes.push(node);
                }
            }
        }
        let view = c.config(None).await.map_err(failure)?;
        for node in view.config["nodes"].as_array().into_iter().flatten() {
            if let Some(name) = node["name"].as_str()
                && seen.insert(name.to_owned())
            {
                list.nodes.push(InsightNodeProfile {
                    outbound: name.to_owned(),
                    subscription: None,
                    flows: InsightAttempts::default(),
                    tests: InsightAttempts::default(),
                    node_rtt: None,
                    connect: None,
                    slow_hours: Vec::new(),
                    verdict: None,
                });
            }
        }
    }
    if json {
        return print(&format!("{}\n", json!(list)));
    }
    let names = network_names(c).await;
    print(&output::insight_nodes(&list, &names))
}

/// `target` with the transport given, to run another command on the same.
fn same(target: &str, transport: Option<&str>) -> String {
    match transport {
        None => target.to_owned(),
        Some(transport) => format!("{target} --transport {transport}"),
    }
}

/// `rivulet status`.
async fn status(c: &mut Client, json: bool, all: bool) -> Result<(), Failure> {
    if json {
        return call::<DaemonInfoMethod>(c, json, &Empty {}, None, |_| String::new()).await;
    }
    let info = fetch::<DaemonInfoMethod>(c, &Empty {}).await?;
    let state = fetch::<StateGet>(c, &Empty {}).await.ok();
    let query = StatsQuery {
        memory: all.then_some(true),
    };
    let stats = match fetch::<StatsGet>(c, &query).await {
        Err(e)
            if all
                && e.error
                    .as_ref()
                    .is_some_and(|e| e.code == ErrorCode::InvalidParams as i32) =>
        {
            fetch::<StatsGet>(c, &StatsQuery::default()).await.ok()
        }
        result => result.ok(),
    };
    let conclusions = c
        .call::<ConclusionsList>(&ConclusionsQuery { all })
        .await
        .ok();
    let names = network_names(c).await;
    let mut out = output::status(&info, state.as_ref(), stats.as_ref(), output::now_ms());
    #[cfg(target_os = "linux")]
    if let Ok(update) = c
        .call::<rivulet_control::methods::UpdateStatus>(&Empty {})
        .await
        && update.phase == rivulet_control::types::UpdatePhase::Ready
    {
        out.push_str(&format!("{}\n", output::update_summary(&update)));
    }
    if let Some(list) = conclusions {
        out.push_str(&output::status_conclusions(
            &list,
            all,
            &names,
            output::now_ms(),
        ));
    }
    print(&out)
}

/// `rivulet why`: the route of a destination, then how its recent flows went;
/// of a flow, the rules it met.
async fn why(c: &mut Client, json: bool, args: WhyArgs) -> Result<(), Failure> {
    let (subject, target) = match (args.flow, args.target) {
        (None, Some(target)) => (
            ExplainSubject::Destination(destination(&target)),
            Some(target),
        ),
        (Some(id), _) => (ExplainSubject::FlowId(id), None),
        (None, None) => unreachable!("clap requires a target or --flow"),
    };
    let params = Explain {
        subject,
        network: args.transport.map(Into::into),
        ip_protocol: args.ip_protocol,
        inbound: args.inbound,
        resolve: args.resolve,
    };
    let Some(target) = target.filter(|_| !json) else {
        let told = call::<RouteExplain>(c, json, &params, None, |v| {
            output::wrap(&output::explain(&v), 4)
        })
        .await;
        return told.map_err(|failure| match args.flow {
            Some(id) => failure.when(
                ErrorCode::NotFound,
                format!(
                    "flow {id} is not open: `{} flows show {id}` says how it went",
                    output::program()
                ),
            ),
            None => failure,
        });
    };
    let destination = destination(&target);
    let route = fetch::<RouteExplain>(c, &params).await?;
    let udp = if args.transport.is_none()
        && args.ip_protocol.is_none()
        && destination.ends_with(":443")
    {
        let params = Explain {
            network: Some(Transport::Udp.into()),
            ..params
        };
        c.call::<RouteExplain>(&params).await.ok()
    } else {
        None
    };
    let host = output::destination_host(&destination);
    let site = if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        ip.to_string()
    } else {
        c.call::<rivulet_control::methods::DomainRegistrable>(
            &rivulet_control::types::RegistrableRequest {
                names: vec![host.clone()],
            },
        )
        .await
        .ok()
        .and_then(|r| r.into_iter().next())
        .and_then(|r| r.registrable_domain)
        .unwrap_or_else(|| host.clone())
    };
    let recent = |scope| FlowPage {
        scope,
        offset: 0,
        limit: 5,
        filter: FlowFilter {
            service: Some(site.clone()),
            ..FlowFilter::default()
        },
        sort: FlowSort::Default,
        since_ms: None,
        until_ms: None,
    };
    let open = c.call::<FlowsList>(&recent(FlowScope::Active)).await.ok();
    let closed = c.call::<FlowsList>(&recent(FlowScope::Closed)).await.ok();
    let sites = c
        .call::<InsightServicesMethod>(&InsightServicesQuery { network: None })
        .await
        .ok();
    let network = c
        .call::<DaemonInfoMethod>(&Empty {})
        .await
        .ok()
        .and_then(|i| i.network)
        .map(|n| n.id);
    let conclusions = c
        .call::<ConclusionsList>(&ConclusionsQuery { all: false })
        .await
        .unwrap_or_default();
    let names = network_names(c).await;
    let nodes = c
        .call::<InsightNodesMethod>(&InsightNodesQuery {
            network: network.clone(),
            subscription: None,
            days: None,
        })
        .await
        .ok();
    let state = c.call::<StateGet>(&Empty {}).await.ok();
    let beside = nodes
        .zip(state)
        .and_then(|(nodes, state)| output::slower_node(&route, &nodes, state));
    let again = same(&target, args.transport.map(Transport::name));
    print(&output::why(
        &again,
        args.verbose,
        &site,
        &route,
        udp.as_ref(),
        beside.as_deref(),
        output::OnPath {
            network: network.as_deref(),
            conclusions: &conclusions,
            names: &names,
        },
        open.as_ref(),
        closed.as_ref(),
        sites.as_ref(),
        output::now_ms(),
    ))
}

/// `rivulet devices <action>`.
async fn devices(
    ctx: &Context,
    c: &mut Client,
    json: bool,
    action: DevicesAction,
) -> Result<(), Failure> {
    use rivulet_control::{methods::*, types::*};
    let one = |d: LinkedDevice| output::devices(std::slice::from_ref(&d));
    match action {
        DevicesAction::List => {
            call::<LinkStatusMethod>(c, json, &Empty {}, None, |s| output::devices(&s.devices))
                .await
        }
        DevicesAction::Pair { for_ms } => pair(&mut connect_signed(ctx).await?, json, for_ms).await,
        DevicesAction::Join { code, name, follow } => {
            let code = if code == "-" {
                let mut text = String::new();
                io::stdin()
                    .read_to_string(&mut text)
                    .map_err(|e| Failure::new(format!("cannot read standard input: {e}")))?;
                text.trim().to_owned()
            } else {
                code
            };
            let params = LinkJoin { code, name, follow };
            call::<LinkJoinMethod>(c, json, &params, None, |joined| output::joined(&joined)).await
        }
        DevicesAction::Rename { device, new_name } => {
            let params = LinkRename {
                device,
                name: new_name,
            };
            call::<LinkRenameMethod>(c, json, &params, None, one).await
        }
        DevicesAction::Rm { device } => {
            call::<LinkRemove>(c, json, &LinkTarget { device }, None, |_| {
                "removed\n".into()
            })
            .await
        }
        DevicesAction::Allow { device } => {
            call::<LinkAllow>(c, json, &LinkTarget { device }, None, one).await
        }
        DevicesAction::AllowManage { device, yes } => {
            if !yes {
                let links = c.call::<LinkStatusMethod>(&Empty {}).await;
                let links = links.map_err(failure)?.devices;
                let named = links.iter().find(|d| d.id == device);
                let named = named.or_else(|| links.iter().find(|d| d.name == device));
                let Some(named) = named else {
                    return Err(Failure::new(format!("not found: paired device '{device}'")));
                };
                let profiles = c.call::<ProfileList>(&Empty {}).await.map_err(failure)?;
                confirm(
                    &output::may_manage(named, &profiles),
                    &format!(
                        "use --yes to confirm that '{}' may change this device",
                        named.name
                    ),
                )?;
            }
            call::<LinkAllowManage>(c, json, &LinkTarget { device }, None, one).await
        }
        DevicesAction::Disallow { device } => {
            call::<LinkDisallow>(c, json, &LinkTarget { device }, None, one).await
        }
        DevicesAction::AllowFollow { device } => {
            call::<LinkAllowFollow>(c, json, &LinkTarget { device }, None, one).await
        }
        DevicesAction::DisallowFollow { device } => {
            call::<LinkDisallowFollow>(c, json, &LinkTarget { device }, None, one).await
        }
        DevicesAction::Profiles { device } => {
            call::<LinkProfiles>(c, json, &LinkTarget { device }, None, |list| {
                output::linked_profiles(&list)
            })
            .await
        }
    }
}

/// `rivulet devices pair`: prints the code, then waits for a device to use
/// it. With `--json` it prints the code alone.
async fn pair(c: &mut Client, json: bool, for_ms: u64) -> Result<(), Failure> {
    use rivulet_control::{methods::*, types::*};
    let params = LinkPair {
        ttl_s: Some(u32::try_from(for_ms / 1000).unwrap_or(u32::MAX)),
    };
    call::<LinkPairMethod>(c, json, &params, None, |code| output::link_code(&code)).await?;
    if json {
        return Ok(());
    }
    loop {
        let status = fetch::<LinkStatusMethod>(c, &Empty {}).await?;
        let Some(pairing) = status.pairing else {
            return Err(Failure::new("the code was withdrawn"));
        };
        match pairing.state {
            LinkPairingState::Waiting => tokio::time::sleep(Duration::from_secs(1)).await,
            LinkPairingState::Paired => {
                let paired: Vec<_> = status
                    .devices
                    .into_iter()
                    .filter(|d| Some(&d.id) == pairing.device.as_ref())
                    .collect();
                return print(&output::paired(&paired, pairing.follow));
            }
            LinkPairingState::Expired => {
                return Err(Failure::new("no device used the code in time"));
            }
            LinkPairingState::Locked => {
                return Err(Failure::new(
                    "too many wrong codes were tried, so this one was withdrawn",
                ));
            }
        }
    }
}

/// `rivulet follow <action>`.
async fn follow(c: &mut Client, json: bool, action: FollowAction) -> Result<(), Failure> {
    use rivulet_control::{methods::*, types::*};
    match action {
        FollowAction::Status => {
            call::<FollowStatusMethod>(c, json, &Empty {}, None, |s| {
                s.map_or_else(
                    || "the profile in use follows no other device\n".into(),
                    |s| output::following(&s),
                )
            })
            .await
        }
        FollowAction::Start {
            device,
            profile,
            name,
            select,
        } => {
            let params = FollowStart {
                device,
                profile,
                name,
                select,
            };
            call::<FollowStartMethod>(c, json, &params, None, |s| output::following(&s)).await
        }
        FollowAction::Update => {
            call::<FollowUpdate>(c, json, &Empty {}, None, |s| output::following(&s)).await
        }
        FollowAction::Stop { name } => {
            let name = match name {
                Some(name) => name,
                None => fetch::<FollowStatusMethod>(c, &Empty {})
                    .await?
                    .map(|s| s.name)
                    .ok_or_else(|| Failure::new("the profile in use follows no other device"))?,
            };
            call::<FollowStop>(c, json, &ProfileName { name }, None, |_| "stopped\n".into()).await
        }
    }
}

async fn update(
    ctx: &Context,
    mut client: Option<&mut Client>,
    args: &UpdateArgs,
) -> Result<(), Failure> {
    use rivulet_control::{
        methods::{UpdateCheck, UpdateDownload, UpdateSet, UpdateStatus},
        types::{UpdatePhase, UpdateSettings},
    };
    if let Some(state) = args.automatic {
        let Some(c) = client else {
            return Err(Failure::new(
                "The running kernel does the daily check. Start it before turning the check on or off.",
            ));
        };
        let params = UpdateSettings {
            daily: matches!(state, crate::args::Switch::On),
        };
        return call::<UpdateSet>(c, ctx.json, &params, None, |status| {
            let state = if status.daily { "on" } else { "off" };
            format!("automatic checks {state}\n")
        })
        .await;
    }
    let download = args.download || args.install;
    let status = if let Some(c) = &mut client {
        let mut status = fetch::<UpdateCheck>(c, &Empty {}).await?;
        let mut requested = false;
        loop {
            match status.phase {
                UpdatePhase::Checking | UpdatePhase::Downloading => {
                    tokio::time::sleep(Duration::from_millis(500)).await;
                    status = fetch::<UpdateStatus>(c, &Empty {}).await?;
                }
                UpdatePhase::Available if download && !requested => {
                    requested = true;
                    status = fetch::<UpdateDownload>(c, &Empty {}).await?;
                }
                _ => break status,
            }
        }
    } else {
        rivulet_engine::offline_update(&ctx.paths()?.state_dir, download)
            .await
            .map_err(|e| Failure::new(e.to_string()))?
    };
    if status.phase == UpdatePhase::Failed {
        return Err(Failure::new(
            status.error.unwrap_or_else(|| "update failed".into()),
        ));
    }
    #[cfg(target_os = "linux")]
    if args.install && status.phase == UpdatePhase::Ready {
        let path = status
            .path
            .ok_or_else(|| Failure::new("missing verified package"))?;
        let online = client.is_some();
        let result = if let Some(c) = client {
            fetch::<DaemonUpdate>(
                c,
                &UpdateRequest {
                    binary: path,
                    restart: args.restart,
                    ..Default::default()
                },
            )
            .await?
        } else {
            crate::update_linux::offline(&ctx.paths()?.state_dir, &path)
                .map_err(|e| Failure::new(crate::update_linux::explain(e)))?
        };
        let pending = online && !result.restart && result.upgrade.is_none();
        if ctx.json {
            let mut value = json!(result);
            value["restart_required"] = json!(pending);
            return print(&format!("{value}\n"));
        }
        let mut message = format!("installed {}\n", result.installed);
        if let Some(upgrade) = result.upgrade {
            message.push_str(&output::upgrade(&upgrade));
        } else if pending {
            message.push_str(&format!(
                "handover versions differ; restart required: {} update --install --restart\n",
                output::program()
            ));
        } else if result.restart {
            message.push_str("restarting the kernel\n");
        }
        return print(&message);
    }
    if ctx.json {
        print(&format!("{}\n", serde_json::to_string(&status).unwrap()))
    } else {
        print(&format!("{}\n", output::update_summary(&status)))
    }
}

enum KeepOverlay {
    Write,
    Takeover,
    Unavailable(String),
}

/// Check the file before adding the overlay: applying the patch to the
/// temporary configuration a second time could give a different answer.
async fn keep_overlay(c: &mut Client, patch: &str) -> KeepOverlay {
    let mut plan = PlanRequest::from(ConfigInput::Patch(patch.to_owned()));
    plan.target = Some(PlanTarget::Write);
    let Err(error) = c.call::<ConfigPlan>(&plan).await else {
        return KeepOverlay::Write;
    };
    plan.target = Some(PlanTarget::Takeover);
    if c.call::<ConfigPlan>(&plan).await.is_ok() {
        return KeepOverlay::Takeover;
    }
    let error = failure(error);
    let why = rivulet_config::secrets::hide_text(
        error
            .message()
            .unwrap_or("cannot check the configuration file"),
    );
    KeepOverlay::Unavailable(format!(
        "could not verify a permanent change: {why}\nKeep the temporary modification until the file can be saved.\n"
    ))
}

async fn exec(ctx: &Context, command: Command) -> Result<(), Failure> {
    #[cfg(not(target_os = "linux"))]
    if matches!(&command, Command::Update(args) if args.install) {
        return Err(Failure::new(
            "--install is supported only on Linux. Use the Rivulet app to update.",
        ));
    }
    if let Command::Update(args) = &command
        && ctx.socket.is_none()
        && !paths::socket_candidates(
            &ctx.overrides,
            &ProcessEnv,
            paths::is_root(),
            Platform::current(),
        )
        .iter()
        .any(|path| paths::exists(path))
    {
        return update(ctx, None, args).await;
    }
    let json = ctx.json;
    // Read local input before connecting, so file errors do not depend on the daemon.
    let config_file = |arg: &ConfigFile| ctx.config_file(arg.file.clone());
    let mut file = match &command {
        Command::Config(ConfigArgs {
            action: ConfigAction::Plan { file: arg, .. },
        }) => Some(config_file(arg)?),
        Command::Config(ConfigArgs {
            action: ConfigAction::Apply(args),
        }) => Some(config_file(&args.file)?),
        Command::Rules(RulesArgs {
            action: RulesAction::Preview { file },
        }) => Some(file.clone()),
        _ => None,
    };
    let implicit_file = match &command {
        Command::Config(ConfigArgs {
            action: ConfigAction::Plan { file: arg, .. },
        }) => arg.file.is_none(),
        Command::Config(ConfigArgs {
            action: ConfigAction::Apply(args),
        }) => args.file.file.is_none(),
        _ => false,
    };
    let mut text = if implicit_file {
        None
    } else {
        file.as_deref().map(read_whole).transpose()?
    };
    let patch = match &command {
        Command::Config(ConfigArgs {
            action: ConfigAction::Edit(args),
        }) => Some(read_patch(&args.source)?),
        Command::Overlays(OverlayArgs {
            action: OverlayAction::Add(add),
        }) => Some(read_patch(&add.source)?),
        _ => None,
    };
    let mut client = match connect(ctx).await {
        Ok(client) => client,
        Err(error) => {
            if implicit_file
                && !error.system_denied()
                && let Some(path) = &file
            {
                read(path)?;
            }
            return Err(error);
        }
    };
    let mut implicit_generation = None;
    let mut profile_base = None;
    if implicit_file {
        let info = client
            .call::<DaemonInfoMethod>(&Empty {})
            .await
            .map_err(failure)?;
        implicit_generation = Some(info.generation);
        // The kernel's own file, not the one this user's kernel would use, and
        // read by the kernel: it may be root's.
        file = config_path(&mut client, &info).await?.or(file);
        let name = match info.profile {
            Some(profile) => {
                profile_base = profile.base_dir;
                Some(profile.name)
            }
            None => client
                .call::<rivulet_control::methods::ProfileList>(&Empty {})
                .await
                .ok()
                .and_then(|list| list.into_iter().find(|p| p.current))
                .map(|p| p.name),
        };
        text = match name {
            Some(name) => Some(
                fetch::<rivulet_control::methods::ProfileRead>(
                    &mut connect_whole(ctx).await?,
                    &rivulet_control::types::ProfileName { name },
                )
                .await?,
            ),
            None => file.as_deref().map(read_whole).transpose()?,
        };
    }
    let file = file.as_deref();
    // Relative rule-set paths resolve against the file's directory, which
    // the daemon cannot know on its own.
    let base_dir = file
        .map(|f| {
            std::path::absolute(f)
                .map(|f| f.parent().map(|d| d.to_string_lossy().into_owned()))
                .map_err(|e| Failure::new(format!("cannot resolve {}: {e}", f.display())))
        })
        .transpose()?
        .flatten();
    let base_dir = profile_base.or(base_dir);
    let c = &mut client;
    match command {
        Command::Status(args) => status(c, json, args.all).await,
        Command::Why(args) => why(c, json, args).await,
        Command::Profiles(ProfileArgs { action }) => {
            use crate::args::ProfileAction;
            use rivulet_control::{methods::*, types::*};
            match action {
                ProfileAction::List => {
                    call::<ProfileList>(c, json, &Empty {}, None, |rows| output::profiles(&rows))
                        .await
                }
                ProfileAction::Select { name } => {
                    call::<ProfileSwitch>(
                        c,
                        json,
                        &ProfileSelection {
                            account: None,
                            name,
                            actor: Some(ctx.actor()),
                        },
                        None,
                        |v| format!("applied generation {}\n", v.generation),
                    )
                    .await
                }
                ProfileAction::Add {
                    profile,
                    name,
                    user_agent,
                    from,
                    file,
                    select,
                } => {
                    let config = file.as_deref().map(read_whole).transpose()?;
                    // A profile's name has no colon.
                    let address = profile.contains("://");
                    if !address && (name.is_some() || user_agent.is_some()) {
                        return Err(Failure::new("--name and --user-agent go with an address"));
                    }
                    if address && (from.is_some() || file.is_some()) {
                        return Err(Failure::new("an address takes neither --from nor --file"));
                    }
                    let (name, url) = if address {
                        (name, Some(profile))
                    } else {
                        (Some(profile), None)
                    };
                    let params = NewProfile {
                        name,
                        config,
                        from,
                        url,
                        user_agent,
                        select,
                        first_use: false,
                        actor: Some(ctx.actor()),
                        account: None,
                    };
                    call::<ProfileCreate>(c, json, &params, file.as_deref(), |made| {
                        if made.existing {
                            format!("'{}' has this address already; updated it\n", made.name)
                        } else {
                            format!("added '{}'\n", made.name)
                        }
                    })
                    .await
                }
                ProfileAction::Rename { name, new_name } => {
                    call::<ProfileRename>(c, json, &RenameProfile { name, new_name }, None, |_| {
                        "renamed\n".into()
                    })
                    .await
                }
                ProfileAction::Rm { name } => {
                    call::<ProfileDelete>(c, json, &ProfileName { name }, None, |_| {
                        "removed\n".into()
                    })
                    .await
                }
            }
        }
        Command::Devices(args) => devices(ctx, c, json, args.action).await,
        Command::Follow(args) => follow(c, json, args.action).await,
        Command::Update(args) => update(ctx, Some(c), &args).await,
        Command::Upgrade(args) => {
            let binary = args
                .binary
                .map(|b| {
                    std::path::absolute(&b)
                        .map(|p| p.to_string_lossy().into_owned())
                        .map_err(|e| Failure::new(format!("cannot resolve {}: {e}", b.display())))
                })
                .transpose()?;
            if args.install {
                let params = UpdateRequest {
                    binary: binary.unwrap_or_default(),
                    restart: args.restart,
                    drain_timeout_s: Some(args.drain_timeout),
                    ready_timeout_s: Some(args.ready_timeout),
                };
                return call::<DaemonUpdate>(c, json, &params, None, |r| output::installed(&r))
                    .await;
            }
            let params = UpgradeRequest {
                binary,
                drain_timeout_s: Some(args.drain_timeout),
                ready_timeout_s: Some(args.ready_timeout),
            };
            call::<DaemonUpgrade>(c, json, &params, None, |r| output::upgrade(&r)).await
        }
        Command::Config(ConfigArgs { action }) => match action {
            ConfigAction::Show {
                generation,
                profile,
            } => {
                let view = c.config_of(profile.as_deref(), generation);
                let view = view.await.map_err(failure)?;
                if json {
                    return print(&format!("{}\n", json!(view)));
                }
                print(&output::config(&view))
            }
            ConfigAction::Facts => {
                let facts = c.config_facts().await.map_err(failure)?;
                if json {
                    return print(&format!("{}\n", json!(facts)));
                }
                print(&output::config_facts(&facts))
            }
            ConfigAction::Plan { all, .. } => {
                let params = PlanRequest {
                    input: ConfigInput::Config(text.unwrap_or_default()),
                    base_dir,
                    target: None,
                    facts: Some(plan_facts(all || json)),
                    file: false,
                    profile: None,
                };
                call::<ConfigPlan>(c, json, &params, file, |p| {
                    output::plan(&p, all, "--all lists them")
                })
                .await
            }
            ConfigAction::Apply(args) => {
                let base = match args.base.or(implicit_generation) {
                    Some(base) => base,
                    None => fetch::<DaemonInfoMethod>(c, &Empty {}).await?.generation,
                };
                let params = Apply {
                    account: None,
                    base_generation: base,
                    input: ConfigInput::Config(text.unwrap_or_default()),
                    connection_policy: args.policy.map(Into::into),
                    actor: Some(ctx.actor()),
                    base_dir,
                };
                call::<ConfigApply>(c, json, &params, file, |v| {
                    format!("applied generation {} (based on {base})\n", v.generation)
                })
                .await
            }
            ConfigAction::Rollback {
                generation,
                profile,
                policy,
                actor,
            } => {
                let params = Rollback {
                    account: None,
                    profile,
                    generation,
                    base_generation: None,
                    connection_policy: policy.map(Into::into),
                    actor: actor.or_else(|| ctx.agent.clone()),
                };
                call::<ConfigRollback>(c, json, &params, None, |v| {
                    format!(
                        "restored generation {generation} as generation {}\n",
                        v.generation
                    )
                })
                .await
            }
            ConfigAction::History { profile } => {
                let params = ProfileQuery { profile };
                call::<ConfigHistory>(c, json, &params, None, |h| output::history(&h)).await
            }
            ConfigAction::Edit(args) => {
                let patch = patch.unwrap_or_default();
                if args.dry_run {
                    let profile = args.profile;
                    return dry_run(ctx, c, patch, PlanTarget::Write, profile, WRITE_LABEL).await;
                }
                let applied = applied(&args.profile);
                let params = WritePatch {
                    replaces_overlays: args.replace_overlay.into_iter().collect(),
                    base_path: None,
                    base_sha256: None,
                    account: None,
                    patch: Some(patch),
                    config: None,
                    base_generation: None,
                    actor: Some(args.actor.unwrap_or_else(|| ctx.actor())),
                    connection_policy: args.policy.map(Into::into),
                    profile: args.profile,
                };
                call::<ConfigWrite>(c, json, &params, Some(Path::new(WRITE_LABEL)), |v| {
                    format!("configuration file updated{}\n", applied(v))
                })
                .await
            }
            ConfigAction::Check(_)
            | ConfigAction::Schema
            | ConfigAction::Import(_)
            | ConfigAction::Convert { .. } => {
                unreachable!("handled without a daemon connection")
            }
        },
        Command::Managed(ManagedArgs { action }) => match action {
            ManagedAction::Status { profile } => {
                let query = ProfileQuery { profile };
                call::<ManagedStatusMethod>(c, json, &query, None, |status| match status {
                    Some(status) => output::managed(&status),
                    None => "no managed configuration\n".into(),
                })
                .await
            }
            ManagedAction::Update { profile } => {
                let query = ProfileQuery { profile };
                call::<ManagedUpdate>(c, json, &query, None, |status| output::managed(&status))
                    .await
            }
            ManagedAction::HandBack { yes, profile } => {
                if !yes {
                    confirm(
                        "your changes to the provider's rules and groups are dropped\n",
                        "use --yes to confirm that your changes to the rules are dropped",
                    )?;
                }
                let applied = applied(&profile);
                let request = HandBack {
                    account: None,
                    base_generation: None,
                    actor: Some(ctx.actor()),
                    profile,
                };
                let label = Some(Path::new(WRITE_LABEL));
                call::<ConfigHandBack>(c, json, &request, label, |v| {
                    format!("the rules follow the provider again{}\n", applied(v))
                })
                .await
            }
            ManagedAction::Takeover { yes, profile } => {
                let view = c.config_of(profile.as_deref(), None);
                let view = view.await.map_err(failure)?;
                if view.managed_sections.is_empty() {
                    return Err(Failure::new("it does not follow a provider"));
                }
                let applied = applied(&profile);
                let mut plan = PlanRequest::from(ConfigInput::Patch("[]".into()));
                plan.target = Some(PlanTarget::Takeover);
                plan.profile.clone_from(&profile);
                let label = Some(Path::new(WRITE_LABEL));
                let nodes = match c.call::<ConfigPlan>(&plan).await {
                    Ok(preview) => preview.takeover.unwrap_or_default(),
                    Err(ClientError::Remote(e)) => return Err(remote(e, label)),
                    Err(e) => return Err(transport(e)),
                };
                if !yes {
                    confirm(
                        &output::takeover(&nodes),
                        "use --yes to confirm that the rules stop following the provider",
                    )?;
                }
                let request = Takeover {
                    replaces_overlays: Vec::new(),
                    patch: None,
                    account: None,
                    base_generation: Some(view.generation),
                    actor: Some(ctx.actor()),
                    profile,
                    connection_policy: None,
                };
                call::<ConfigTakeover>(c, json, &request, label, |v| {
                    format!(
                        "{}configuration file updated{}\n",
                        output::takeover(&nodes),
                        applied(v)
                    )
                })
                .await
            }
        },
        Command::Changes(ChangesArgs { action }) => match action {
            ChangesAction::List => {
                call::<AgentChangesMethod>(c, json, &Empty {}, None, |list| output::changes(&list))
                    .await
            }
            ChangesAction::Undo { id } => {
                let id = match id {
                    Some(id) => id,
                    None => {
                        let list = fetch::<AgentChangesMethod>(c, &Empty {}).await?;
                        // There, only what a device did itself can be.
                        let mine = |change: &&AgentChange| {
                            ctx.device.is_none() || change.from_device.is_some()
                        };
                        let mut can = list.iter().filter(mine).filter(|change| change.undoable);
                        can.next()
                            .ok_or_else(|| Failure::new("nothing to undo"))?
                            .id
                    }
                };
                call::<AgentUndo>(c, json, &AgentChangeId { id }, None, |v| {
                    format!("undid {id}; generation {} is in effect\n", v.generation)
                })
                .await
            }
        },
        Command::Overlays(OverlayArgs { action }) => match action {
            OverlayAction::List => {
                call::<OverlayList>(c, json, &Empty {}, None, |list| {
                    output::overlays(&list, output::now_ms())
                })
                .await
            }
            OverlayAction::Add(add) => {
                let patch = patch.unwrap_or_default();
                if add.dry_run {
                    let target = PlanTarget::Overlay;
                    return dry_run(ctx, c, patch, target, None, OVERLAY_LABEL).await;
                }
                let keep = if json || ctx.device.is_some() {
                    None
                } else {
                    Some(keep_overlay(c, &patch).await)
                };
                let lasting = output::lasting(&add.source, &patch);
                let params = NewOverlay {
                    replaces_overlays: Vec::new(),
                    account: None,
                    patch,
                    expires_in_ms: add.expires_in,
                    note: add.note,
                    actor: Some(add.actor.unwrap_or_else(|| ctx.actor())),
                    base_generation: None,
                    connection_policy: add.policy.map(Into::into),
                };
                call::<OverlayAdd>(c, json, &params, Some(Path::new(OVERLAY_LABEL)), |a| {
                    let mut text = output::overlay_added(&a, output::now_ms());
                    match keep {
                        Some(KeepOverlay::Unavailable(why)) => text.push_str(&why),
                        Some(mode) => {
                            if matches!(mode, KeepOverlay::Takeover) {
                                text.push_str(&format!(
                                    "temporary only: the provider manages these rules.\n\
                                     To maintain rules yourself, run `{} managed takeover` and confirm.\n\
                                     Rules will stop following the provider. Subscribed nodes will still update.\n\
                                     Only after takeover succeeds, save the patch:\n", output::program()
                                ));
                            } else {
                                text.push_str("to keep it for good:\n");
                            }
                            text.push_str(&format!("  {lasting} --replace-overlay {}\n", a.id));
                        }
                        None => {}
                    }
                    text
                })
                .await
            }
            OverlayAction::Rm { id, policy, actor } => {
                let params = RemoveOverlay {
                    account: None,
                    id,
                    actor: Some(actor.unwrap_or_else(|| ctx.actor())),
                    connection_policy: policy.map(Into::into),
                };
                call::<OverlayRemove>(c, json, &params, None, |v| {
                    format!(
                        "removed temporary modification {id}; applied generation {}\n",
                        v.generation
                    )
                })
                .await
            }
        },
        Command::Groups(GroupsArgs { action }) => match action {
            GroupsAction::List { group: Some(name) } => {
                let mut state = fetch::<StateGet>(c, &Empty {}).await?;
                state.expand();
                let group = state.groups.get(&name).ok_or_else(|| {
                    Failure::new(format!(
                        "no group named '{name}': see `{} groups list`",
                        output::program()
                    ))
                })?;
                if json {
                    let latency = group
                        .members
                        .iter()
                        .filter_map(|member| state.latency.get(member).map(|ms| (member, ms)))
                        .collect::<std::collections::BTreeMap<_, _>>();
                    let mut value = json!(group);
                    value["group"] = json!(name);
                    value["latency"] = json!(latency);
                    print(&format!("{value}\n"))
                } else {
                    print(&output::members(&state, &name, group))
                }
            }
            GroupsAction::List { group: None } => {
                call::<StateGet>(c, json, &Empty {}, None, |s| output::groups(&s)).await
            }
            GroupsAction::Select {
                group,
                member,
                policy,
            } => {
                let params = Selection {
                    replaced: None,
                    group: group.clone(),
                    member: member.clone(),
                    connection_policy: policy.map(Into::into),
                };
                let result = call::<SelectorSelect>(c, json, &params, None, |_| {
                    format!("{group}: selected {member}\n")
                })
                .await;
                if let Err(mut error) = result {
                    if error
                        .error
                        .as_ref()
                        .is_some_and(|e| e.code == ErrorCode::NotFound as i32)
                        && let Ok(mut state) = fetch::<StateGet>(c, &Empty {}).await
                    {
                        state.expand();
                        if let Some(g) = state.groups.get(&group) {
                            if json {
                                return Err(error.with_data(json!({"members":g.members})));
                            }
                            error.words = Some(format!(
                                "{}\n{}",
                                error.message().unwrap_or_default(),
                                output::members(&state, &group, g).trim_end()
                            ));
                        }
                    }
                    return Err(error);
                }
                Ok(())
            }
        },
        Command::Mode(ModeArgs { mode: None, .. }) => {
            call::<StateGet>(c, json, &Empty {}, None, |s| output::modes(&s)).await
        }
        Command::Mode(ModeArgs {
            mode: Some(mode),
            actor,
        }) => {
            let params = Mode {
                account: None,
                mode: mode.clone(),
                actor: Some(actor.unwrap_or_else(|| ctx.actor())),
            };
            call::<ModeSet>(c, json, &params, None, |_| format!("mode: {mode}\n")).await
        }
        Command::Device(DeviceArgs { action }) => {
            use rivulet_control::{
                methods::{DeviceGet, DeviceSet},
                types::DeviceUpdate,
            };
            match action {
                DeviceAction::Set { file, base } => {
                    let value =
                        rivulet_config::structure::document(&read_whole(&file)?).map_err(|e| {
                            Failure::explained(
                                rivulet_control::RpcError::invalid_config(std::slice::from_ref(&e)),
                                crate::check::config_diagnostics(&file, &[e]),
                            )
                        })?;
                    let Value::Object(changes) = value else {
                        return Err(Failure::new("expected a device changes object"));
                    };
                    let base_generation = match base {
                        Some(g) => g,
                        None => fetch::<DeviceGet>(c, &Empty {}).await?.generation,
                    };
                    call::<DeviceSet>(
                        c,
                        json,
                        &DeviceUpdate {
                            base_generation,
                            changes,
                        },
                        None,
                        |v| format!("applied generation {}\n", v.generation),
                    )
                    .await
                }
                DeviceAction::Show => {
                    call::<DeviceGet>(c, json, &Empty {}, None, |v| {
                        format!("{}\n", serde_json::to_string_pretty(&v).unwrap())
                    })
                    .await
                }
            }
        }
        Command::Capture(CaptureArgs { action }) => match action {
            CaptureAction::Set {
                way,
                state,
                inbound,
            } => {
                let on = Some(state == crate::args::Switch::On);
                let request = match way {
                    crate::args::CaptureWay::SystemProxy => CaptureUpdate {
                        system_proxy: on,
                        inbound,
                        ..CaptureUpdate::default()
                    },
                    crate::args::CaptureWay::Tun => CaptureUpdate {
                        tun: on,
                        inbound,
                        ..CaptureUpdate::default()
                    },
                };
                call::<CaptureSet>(c, json, &request, None, |status| output::capture(&status)).await
            }
            CaptureAction::Status => {
                call::<CaptureGet>(c, json, &Empty {}, None, |status| output::capture(&status))
                    .await
            }
        },
        Command::Standby(StandbyArgs { action }) => match action {
            StandbyAction::Status => {
                call::<StandbyGet>(c, json, &Empty {}, None, |s| output::standby(&s)).await
            }
            StandbyAction::On | StandbyAction::Off => {
                let request = Standby {
                    standby: matches!(action, StandbyAction::On),
                };
                call::<StandbySet>(c, json, &request, None, |s| output::standby(&s)).await
            }
        },
        Command::Networks(NetArgs { action }) => match action {
            NetAction::List { wide } => {
                if json {
                    return call::<NetworkList>(c, json, &Empty {}, None, |_| String::new()).await;
                }
                let current = c
                    .call::<DaemonInfoMethod>(&Empty {})
                    .await
                    .ok()
                    .and_then(|info| info.network)
                    .map(|n| n.id);
                call::<NetworkList>(c, json, &Empty {}, None, |list| {
                    output::networks(&list, current.as_deref(), wide)
                })
                .await
            }
            NetAction::Rename {
                network,
                name,
                clear: _,
            } => {
                let network = network_id(c, Some(network)).await?.unwrap_or_default();
                let params = NetworkNaming { network, name };
                call::<NetworkSetName>(c, json, &params, None, |n| {
                    output::networks(&[n], None, false)
                })
                .await
            }
            NetAction::Conclusions { wide } => {
                let names = network_names(c).await;
                call::<ConclusionsList>(c, json, &ConclusionsQuery { all: true }, None, |list| {
                    output::conclusions::listing(&list, &names, wide, output::now_ms())
                })
                .await
            }
            NetAction::Clear { on, conclusion } => net_clear(c, json, on, conclusion).await,
            NetAction::BypassPortal => {
                call::<CaptiveBypass>(c, json, &Empty {}, None, |a| {
                    output::overlay_added(&a, output::now_ms())
                })
                .await
            }
        },
        Command::Flows(FlowsArgs { action }) => match action {
            FlowsAction::List {
                filter,
                page,
                fastest,
                columns,
            } => {
                let mut page = flow_page(FlowScope::Active, page.offset, page.limit);
                if fastest {
                    page.sort = FlowSort::Rate;
                }
                flow_list(c, json, filter, page, columns.into()).await
            }
            FlowsAction::Closed {
                filter,
                page,
                period,
                columns,
            } => {
                let mut page = flow_page(FlowScope::Closed, page.offset, page.limit);
                page.since_ms = moment(period.since);
                page.until_ms = until(&period);
                flow_list(c, json, filter, page, columns.into()).await
            }
            FlowsAction::Rejected { filter, page, wide } => {
                let columns = output::FlowColumns {
                    wide,
                    ..Default::default()
                };
                let page = flow_page(FlowScope::Rejected, page.offset, page.limit);
                flow_list(c, json, filter, page, columns).await
            }
            FlowsAction::Show { id } => flow_show(c, json, id).await,
            FlowsAction::Close(args) => flows_close(c, json, args).await,
            FlowsAction::Count {
                by,
                network,
                period,
                no_rivulet,
                limit,
                wide,
            } => {
                let params = FlowGroupsQuery {
                    by: by.into(),
                    network_id: network_id(c, network).await?,
                    since_ms: moment(period.since),
                    until_ms: until(&period),
                    exclude_rivulet: no_rivulet,
                    limit: Some(limit),
                };
                call::<FlowsGroups>(c, json, &params, None, |g| output::flow_groups(&g, wide)).await
            }
        },
        Command::Nodes(NodesArgs { action }) => match action {
            NodesAction::List {
                subscription,
                days,
                network,
            } => {
                let params = InsightNodesQuery {
                    network: network_id(c, network).await?,
                    subscription: None,
                    days: Some(days),
                };
                nodes_list(c, json, subscription, params).await
            }
            NodesAction::Test(args) => {
                let params = LatencyTest {
                    outbounds: args.outbounds,
                    url: args.url,
                    timeout_ms: args.timeout,
                };
                call::<OutboundsTest>(c, json, &params, None, |r| {
                    output::latency(&r, args.verbose)
                })
                .await
            }
            NodesAction::Show {
                name,
                days,
                network,
            } => {
                let params = InsightNodeQuery {
                    outbound: name,
                    network: network_id(c, network).await?,
                    days: Some(days),
                };
                let names = network_names(c).await;
                call::<InsightNodeMethod>(c, json, &params, None, |n| {
                    output::insight_node(&n, &names)
                })
                .await
            }
        },
        Command::Insight(InsightArgs { action }) => insight(c, json, action).await,
        Command::Rules(RulesArgs { action }) => match action {
            RulesAction::Preview { .. } => {
                let params = PlanRequest {
                    input: ConfigInput::Config(text.unwrap_or_default()),
                    base_dir,
                    target: None,
                    facts: None,
                    file: false,
                    profile: None,
                };
                call::<RoutePreviewMethod>(c, json, &params, file, |p| output::route_preview(&p))
                    .await
            }
            RulesAction::List if json => {
                call::<RouteHitsMethod>(c, json, &Empty {}, None, |_| String::new()).await
            }
            RulesAction::List => {
                let hits = fetch::<RouteHitsMethod>(c, &Empty {}).await?;
                let view = c.config(None).await.map_err(failure)?;
                print(&output::rule_hits(&hits, &view, output::now_ms()))
            }
        },
        Command::Diagnose(args) => {
            let again = same(&args.target, args.transport.name());
            let params = DiagnoseRequest {
                target: args.target,
                network: args.transport.into(),
                inbound: args.inbound,
            };
            call::<DiagnoseRun>(c, json, &params, None, |diagnosis| {
                output::diagnose(&diagnosis)
                    + &output::next(&[("why", &again, "how its recent flows went")])
            })
            .await
        }
        Command::Dns(DnsArgs {
            action: DnsAction::Query(args),
        }) => {
            let params = DnsQuery {
                domain: args.domain,
                query_type: Some(args.query_type),
                origin: args.origin.map(Into::into),
            };
            call::<DnsQueryMethod>(c, json, &params, None, |v| output::dns(&v)).await
        }
        Command::Events(args) => {
            let params = Subscribe {
                kinds: args.kinds,
                device: None,
            };
            events(client, params, json).await
        }
        Command::Logs(args) => logs(ctx, client, args, json).await,
        Command::Subscriptions(SubArgs { action }) => match action {
            SubAction::List { profile } => {
                let query = ProfileQuery { profile };
                call::<SubscriptionList>(c, json, &query, None, |list| {
                    output::subscriptions(&list, output::now_ms())
                })
                .await
            }
            SubAction::Update { name, profile } => {
                call::<SubscriptionUpdateMethod>(
                    c,
                    json,
                    &rivulet_control::types::SubscriptionUpdate { tag: name, profile },
                    None,
                    |status| output::subscriptions(&[status], output::now_ms()),
                )
                .await
            }
        },
        Command::RuleSets(RuleSetArgs { action }) => match action {
            RuleSetAction::List { wide } => {
                call::<RuleSetList>(c, json, &Empty {}, None, |list| {
                    output::rule_sets(&list, output::now_ms(), wide)
                })
                .await
            }
            RuleSetAction::Update { names } => {
                call::<RuleSetUpdateMethod>(c, json, &RuleSetUpdate { tags: names }, None, |list| {
                    output::rule_sets(&list, output::now_ms(), false)
                })
                .await
            }
            RuleSetAction::Match { target } => {
                let params = RuleSetMatchRequest { target };
                call::<RuleSetMatchMethod>(c, json, &params, None, |m| output::rule_set_match(&m))
                    .await
            }
        },
        Command::Tailscale(TailscaleArgs { action }) => match action {
            TailscaleAction::Status { endpoint } => {
                let params = TailscaleQuery { tag: endpoint };
                call::<TailscaleStatusMethod>(c, json, &params, None, |list| {
                    output::tailscale(&list, output::now_ms())
                })
                .await
            }
            TailscaleAction::Login { endpoint, no_wait } => {
                tailscale_login(client, endpoint, no_wait, json).await
            }
            TailscaleAction::Ping {
                peer,
                kind,
                count,
                endpoint,
            } => tailscale_ping(client, endpoint, peer, kind, count, json).await,
            TailscaleAction::ExitNode {
                node,
                none,
                clear,
                endpoint,
            } => {
                let node = if clear || none { None } else { node };
                tailscale_exit_node(client, endpoint, node, none, json).await
            }
            TailscaleAction::File { action } => {
                crate::taildrop::run(ctx, client, action, json).await
            }
        },
        #[cfg(windows)]
        Command::UserProxy => unreachable!("handled without a daemon connection"),
        Command::Run(_)
        | Command::Supervise(_)
        | Command::Service(_)
        | Command::Version
        | Command::Licenses
        | Command::Paths
        | Command::Passwd
        | Command::Share(_)
        | Command::Cleanup => {
            unreachable!("handled without a daemon connection")
        }
    }
}

fn plan_facts(all: bool) -> PlanFacts {
    if all {
        PlanFacts::All
    } else {
        PlanFacts::Changed
    }
}

/// Says which generation a change to a configuration file became, for the
/// one in use.
fn applied(profile: &Option<String>) -> impl Fn(Version) -> String + use<> {
    let named = profile.is_some();
    move |version| match named {
        true => String::new(),
        false => format!("; applied generation {}", version.generation),
    }
}

/// Previews a patch applied as `target` says, with the lines of the
/// configuration file a write changes.
async fn dry_run(
    ctx: &Context,
    client: &mut Client,
    patch: String,
    target: PlanTarget,
    profile: Option<String>,
    label: &str,
) -> Result<(), Failure> {
    let ops = rivulet_config::parse_patch(&patch).unwrap_or_default();
    let params = PlanRequest {
        input: ConfigInput::Patch(patch),
        base_dir: None,
        target: Some(target),
        facts: Some(plan_facts(ctx.json)),
        file: target == PlanTarget::Write,
        profile,
    };
    let label = Some(Path::new(label));
    let more = &format!("`{} config facts` lists them", output::program());
    if ctx.json || target != PlanTarget::Write {
        return call::<ConfigPlan>(client, ctx.json, &params, label, |p| {
            // No file changes: what the modification does, last as those are.
            output::plan(&p, false, more)
                + &format!(
                    "temporary modification: {}\n",
                    output::ops_summary(&json!(ops))
                )
        })
        .await;
    }
    // The lines are compared whole, so that a changed password shows as a
    // changed line, and printed as `rivulet config show` would.
    let mut whole = connect_whole(ctx).await?;
    let view = whole.config_of(params.profile.as_deref(), None);
    let view = view.await.map_err(failure)?;
    let before = view
        .file
        .path
        .and_then(|path| std::fs::read_to_string(path).ok())
        .or(view.file.text);
    let mut preview = match whole.call::<ConfigPlan>(&params).await {
        Ok(preview) => preview,
        Err(ClientError::Remote(e)) => return Err(remote(e, label)),
        Err(e) => return Err(transport(e)),
    };
    let after = preview.file.take();
    if !ctx.show_secrets {
        let mut shown = json!(preview);
        rivulet_config::secrets::hide(&mut shown);
        preview = serde_json::from_value(shown)
            .map_err(|e| Failure::new(format!("cannot read the preview: {e}")))?;
    }
    let mut out = output::plan(&preview, false, more);
    if let (Some(before), Some(after)) = (before, after) {
        let shown = |text| {
            if ctx.show_secrets {
                std::borrow::Cow::Borrowed(text)
            } else {
                rivulet_config::secrets::hide_text(text)
            }
        };
        out.push_str(&output::line_diff(
            &before,
            &after,
            &shown(&before),
            &shown(&after),
        ));
    }
    print(&out)
}

/// The subscription filter passing log entries of `level` and more severe.
fn log_kind(level: Option<LogLevel>) -> EventKind {
    match level {
        None | Some(LogLevel::Trace) => EventKind::Log,
        Some(LogLevel::Error) => EventKind::LogError,
        Some(LogLevel::Warn) => EventKind::LogWarn,
        Some(LogLevel::Info) => EventKind::LogInfo,
        Some(LogLevel::Debug) => EventKind::LogDebug,
    }
}

/// `rivulet logs`: the recent entries, then with `--follow` new ones until
/// interrupted. Following subscribes before reading the recent entries, on
/// a second connection, so no entry falls between the two.
async fn logs(
    ctx: &Context,
    mut client: Client,
    args: LogsArgs,
    json: bool,
) -> Result<(), Failure> {
    if let Some(LogsAction::Level { level }) = args.action {
        let params = SetLogLevel {
            level: level.level(),
        };
        return call::<LogsSetLevel>(&mut client, json, &params, None, |c| {
            format!(
                "keeping {} and more severe (was {}; the daemon started with {})\n",
                c.level.as_str(),
                c.previous.as_str(),
                c.default.as_str()
            )
        })
        .await;
    }
    let level = args.level.map(Into::into);
    let query = LogQuery {
        limit: args.lines,
        level,
        before_seq: None,
    };
    if !args.follow {
        let result = log_pages(&mut client, &query).await?;
        if json {
            return print(&format!("{result}\n"));
        }
        let list: rivulet_control::types::LogList = decode(result)?;
        return print(
            &list
                .entries
                .iter()
                .map(output::log_line)
                .collect::<String>(),
        );
    }
    // Install SIGINT before the catch-up read can print the first visible entry.
    let mut interrupt = crate::signals::interrupt()?;
    let stream = client
        .subscribe(Subscribe {
            kinds: vec![log_kind(level)],
            device: None,
        })
        .await
        .map_err(|e| match e {
            ClientError::Remote(e) => remote(e, None),
            e => transport(e),
        })?;
    let mut reader = connect(ctx).await?;
    let recent =
        decode::<rivulet_control::types::LogList>(log_pages(&mut reader, &query).await?)?.entries;
    let line = |entry: &rivulet_control::types::LogEntry| {
        if json {
            format!("{}\n", serde_json::to_string(entry).unwrap_or_default())
        } else {
            output::log_line(entry)
        }
    };
    let mut last = 0;
    for entry in &recent {
        print(&line(entry))?;
        last = entry.seq;
    }
    let mut stream = std::pin::pin!(stream);
    loop {
        tokio::select! {
            _ = interrupt.recv() => return Ok(()),
            item = stream.next() => match item {
                None => return Err(Failure::new("the daemon closed the connection")),
                Some(Err(e)) => return Err(transport(e)),
                Some(Ok(Update::Lost(n))) => {
                    let _ = writeln!(io::stderr(), "rivulet: {n} log entries lost (too slow)");
                }
                Some(Ok(Update::Event(Notice { event: Event::Log(entry), .. }))) => {
                    if entry.seq > last {
                        print(&line(&entry))?;
                        last = entry.seq;
                    }
                }
                // Now, after what was read above, it is told as it happens.
                Some(Ok(Update::There(DeviceThere { missed: true }))) => {
                    let list: rivulet_control::types::LogList = decode(log_pages(&mut reader, &query).await?)?;
                    if list.entries.last().is_some_and(|entry| entry.seq < last) {
                        // The kernel there started anew.
                        last = 0;
                    }
                    for entry in list.entries.iter().filter(|entry| entry.seq > last) {
                        print(&line(entry))?;
                    }
                    last = list.entries.last().map_or(last, |entry| entry.seq);
                }
                Some(Ok(Update::Away(away))) => {
                    let _ = writeln!(io::stderr(), "rivulet: {}", away.message);
                }
                Some(Ok(Update::Event(_) | Update::There(_))) => {}
            },
        }
    }
}

/// The endpoint `tag` names, or the only one when it names none.
async fn tailscale_tag(client: &mut Client, tag: Option<String>) -> Result<String, Failure> {
    if let Some(tag) = tag {
        return Ok(tag);
    }
    let all = client
        .call::<TailscaleStatusMethod>(&TailscaleQuery { tag: None })
        .await
        .map_err(|e| match e {
            ClientError::Remote(e) => remote(e, None),
            e => transport(e),
        })?;
    match all.as_slice() {
        [one] => Ok(one.tag.clone()),
        [] => Err(Failure::new("no tailscale endpoint is configured")),
        _ => Err(Failure::new("several tailscale endpoints: name one")),
    }
}

/// `rivulet tailscale ping`: pings the device `count` times, a second
/// apart, printing each answer; fails when none came.
async fn tailscale_ping(
    mut client: Client,
    tag: Option<String>,
    peer: String,
    kind: crate::args::PingType,
    count: u32,
    json: bool,
) -> Result<(), Failure> {
    use rivulet_control::types::{TailscalePing, TailscalePingType};
    let tag = tailscale_tag(&mut client, tag).await?;
    let kind = match kind {
        crate::args::PingType::Disco => TailscalePingType::Disco,
        crate::args::PingType::Tsmp => TailscalePingType::Tsmp,
        crate::args::PingType::Icmp => TailscalePingType::Icmp,
        crate::args::PingType::Peerapi => TailscalePingType::Peerapi,
    };
    let params = TailscalePing { tag, peer, kind };
    let mut answered = 0;
    let mut last = None;
    for round in 0..count.max(1) {
        if round > 0 {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        if json {
            call::<rivulet_control::methods::TailscalePingMethod>(
                &mut client,
                true,
                &params,
                None,
                |_| String::new(),
            )
            .await?;
            answered += 1;
            continue;
        }
        match client
            .call::<rivulet_control::methods::TailscalePingMethod>(&params)
            .await
        {
            Ok(result) => {
                answered += 1;
                print(&output::tailscale_ping(&result))?;
            }
            Err(ClientError::Remote(e)) => {
                eprintln!("{}", e.message);
                last = Some(e);
            }
            Err(e) => return Err(transport(e)),
        }
    }
    match (answered, last) {
        (0, Some(e)) => Err(remote(e, None)),
        _ => Ok(()),
    }
}

/// `rivulet tailscale exit-node`: chooses the exit node (or drops the
/// choice) and prints the endpoint's state.
async fn tailscale_exit_node(
    mut client: Client,
    tag: Option<String>,
    node: Option<String>,
    off: bool,
    json: bool,
) -> Result<(), Failure> {
    let tag = tailscale_tag(&mut client, tag).await?;
    let params = TailscaleSetExitNode { tag, node, off };
    call::<TailscaleSetExitNodeMethod>(&mut client, json, &params, None, |s| {
        output::tailscale(&[s], output::now_ms())
    })
    .await
}

/// `rivulet tailscale login`: asks the endpoint to log in, prints its state
/// and the login URL, then (unless `no_wait`) waits for it to run.
async fn tailscale_login(
    mut client: Client,
    tag: Option<String>,
    no_wait: bool,
    json: bool,
) -> Result<(), Failure> {
    let rpc = |e: ClientError| match e {
        ClientError::Remote(e) => remote(e, None),
        e => transport(e),
    };
    let tag = tailscale_tag(&mut client, tag).await?;
    let params = TailscaleLogin { tag: tag.clone() };
    if json || no_wait {
        return call::<TailscaleLoginMethod>(&mut client, json, &params, None, |s| {
            output::tailscale(&[s], output::now_ms())
        })
        .await;
    }
    let status = client
        .call::<TailscaleLoginMethod>(&params)
        .await
        .map_err(rpc)?;
    print(&output::tailscale(
        std::slice::from_ref(&status),
        output::now_ms(),
    ))?;
    if status.state == TailscaleState::Running {
        return Ok(());
    }
    let stream = client
        .subscribe(Subscribe {
            kinds: vec![EventKind::TailscaleStatus],
            device: None,
        })
        .await
        .map_err(rpc)?;
    let mut stream = std::pin::pin!(stream);
    let mut interrupt = std::pin::pin!(tokio::signal::ctrl_c());
    let mut shown = status.login_url;
    let mut shown_state = status.state;
    loop {
        tokio::select! {
            // The first poll installs the handler: before anything is shown.
            biased;
            _ = &mut interrupt => return Ok(()),
            item = stream.next() => match item {
                None => return Err(Failure::new("the daemon closed the connection")),
                Some(Err(e)) => return Err(transport(e)),
                Some(Ok(Update::Event(Notice { event: Event::TailscaleStatus(s), .. }))) if s.tag == tag => {
                    let url = s.login_url.clone();
                    let state = s.state;
                    let running = state == TailscaleState::Running;
                    // A new login URL, or the node now waiting for an admin.
                    let approval = state == TailscaleState::NeedsApproval && shown_state != state;
                    if running || approval || (url.is_some() && url != shown) {
                        print(&output::tailscale(&[output::tailscale_top(s)], output::now_ms()))?;
                    }
                    if running {
                        return Ok(());
                    }
                    if url.is_some() {
                        shown = url;
                    }
                    shown_state = state;
                }
                Some(Ok(_)) => {}
            },
        }
    }
}

/// Prints events until interrupted or the daemon closes the connection.
async fn events(client: Client, params: Subscribe, json: bool) -> Result<(), Failure> {
    let stream = client.subscribe(params).await.map_err(|e| match e {
        ClientError::Remote(e) => remote(e, None),
        e => transport(e),
    })?;
    let mut stream = std::pin::pin!(stream);
    let mut interrupt = std::pin::pin!(tokio::signal::ctrl_c());
    loop {
        tokio::select! {
            // The first poll installs the handler: before anything is shown.
            biased;
            _ = &mut interrupt => return Ok(()),
            item = stream.next() => match item {
                None => return Err(Failure::new("the daemon closed the event stream")),
                Some(Err(e)) => return Err(transport(e)),
                Some(Ok(update)) => {
                    let line = if json {
                        format!("{}\n", json!(update))
                    } else {
                        output::update(&update)
                    };
                    print(&line)?;
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::destination;

    #[test]
    fn destinations_default_to_port_443() {
        assert_eq!(destination("example.com:80"), "example.com:80");
        assert_eq!(destination("example.com"), "example.com:443");
        assert_eq!(destination("127.0.0.1"), "127.0.0.1:443");
        assert_eq!(destination("127.0.0.1:53"), "127.0.0.1:53");
        assert_eq!(destination("::1"), "[::1]:443");
        assert_eq!(destination("[::1]"), "[::1]:443");
        assert_eq!(destination("[::1]:53"), "[::1]:53");
    }
}
