//! Manually switched selector groups.
use crate::{
    FlowPolicy,
    snapshot::{Instance, Role},
    state::RuntimeStore,
};
use rivulet_core::{
    addr::Target,
    component::{BoxFuture, Capabilities, Dialer, UdpSupport},
    datagram::DatagramSession,
    error::{FlowError, FlowErrorKind},
    flow::FlowContext,
    stream::Duplex,
    tag::Tag,
};
use serde_json::Value;
use std::{collections::HashMap, fmt, sync::Arc};

/// Configuration field choosing what happens to a selector's flows on the
/// previous member when the selection changes. Values are the
/// `connection_policy` names of `config.apply`; the default is `disconnect`.
pub const SELECTOR_POLICY_FIELD: &str = "connection_policy";

/// Reads [`SELECTOR_POLICY_FIELD`] from a selector's raw configuration.
pub(crate) fn switch_policy(raw: &Value, default: FlowPolicy) -> FlowPolicy {
    match raw.get(SELECTOR_POLICY_FIELD).and_then(Value::as_str) {
        Some("preserve") => FlowPolicy::Keep,
        Some("drain") => FlowPolicy::Drain,
        Some("disconnect") => FlowPolicy::Interrupt,
        _ => default,
    }
}

type Member = (Tag, Arc<Instance>);

pub(crate) enum Selection {
    Explicit,
    Inferred,
    /// No explicit default. Only a non-direct exit may replace this missing pick.
    Replacement(Tag),
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Exit {
    #[default]
    Unavailable,
    Direct,
    Other,
}

impl Exit {
    pub fn eligible(self, allow_direct: bool) -> bool {
        self == Self::Other || (allow_direct && self == Self::Direct)
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct Exits {
    pub tcp: Exit,
    pub udp: Exit,
}

impl Exits {
    pub fn node(direct: bool, udp: bool) -> Self {
        let tcp = if direct { Exit::Direct } else { Exit::Other };
        Self {
            tcp,
            udp: if udp { tcp } else { Exit::Unavailable },
        }
    }
}

pub(crate) fn node_exits(
    registry: &crate::Registry,
    kind: rivulet_core::component::ComponentKind,
    component: &rivulet_config::Component,
) -> Exits {
    use rivulet_config::{ComponentSettings, FactoryLookup};
    match &component.settings {
        ComponentSettings::Direct => Exits::node(true, true),
        ComponentSettings::Block => Exits::node(false, true),
        ComponentSettings::Protocol(settings) => Exits::node(
            false,
            registry
                .lookup(kind, &component.protocol)
                .is_some_and(|f| f.capabilities(settings).udp != UdpSupport::None),
        ),
        _ => Exits::default(),
    }
}

/// Evaluate a nested group bottom up. Do not rely on a group's static
/// capabilities: the only UDP member it can reach now may be direct.
/// Visit a shared subgroup once and release its lock before inspecting its parent.
pub(crate) fn exits(root: &Instance) -> Exits {
    let node = |i: &Instance| match &i.role {
        Role::Unavailable(_) => Exits::default(),
        _ => Exits::node(i.protocol == "direct", crate::auto_group::supports_udp(i)),
    };
    if !matches!(root.role, Role::Selector(_) | Role::AutoGroup(_)) {
        return node(root);
    }
    let mut done = HashMap::<u64, Exits>::new();
    let mut stack = vec![(root, false)];
    while let Some((i, ready)) = stack.pop() {
        if done.contains_key(&i.id) {
            continue;
        }
        let members = match &i.role {
            Role::Selector(g) => &g.members,
            Role::AutoGroup(g) => &g.members,
            _ => {
                done.insert(i.id, node(i));
                continue;
            }
        };
        if !ready {
            stack.push((i, true));
            stack.extend(members.iter().map(|(_, m)| (m.as_ref(), false)));
            continue;
        }
        let get = |m: &Instance| done[&m.id];
        let result = match &i.role {
            Role::Selector(g) => {
                let selected = g.pick(get).ok().flatten().map(|(m, _)| m);
                let udp = g.udp_by(selected, get);
                Exits {
                    tcp: selected.map(|(_, m)| get(m).tcp).unwrap_or_default(),
                    udp: udp.map(|(_, m)| get(m).udp).unwrap_or_default(),
                }
            }
            Role::AutoGroup(g) => g.exits(get),
            _ => unreachable!(),
        };
        done.insert(i.id, result);
    }
    done[&root.id]
}

pub(crate) fn fallback<'a, T>(
    members: &'a [T],
    default: Option<&'a T>,
    missing: bool,
    path: impl Fn(&T) -> Exits,
) -> Option<&'a T> {
    default.or_else(|| {
        members
            .iter()
            .find(|m| !missing || path(m).tcp == Exit::Other)
    })
}

pub(crate) fn udp_choice<'a, T>(
    members: &'a [T],
    selected: Option<&'a T>,
    path: impl Fn(&T) -> Exits,
) -> Option<&'a T> {
    let selected = selected?;
    if path(selected).udp != Exit::Unavailable {
        return Some(selected);
    }
    members.iter().find(|m| path(m).udp == Exit::Other)
}

pub(crate) fn missing_member(tag: &Tag, member: &Tag) -> FlowError {
    FlowError::new(
        FlowErrorKind::Rejected,
        format!("selected node '{member}' is no longer in group '{tag}'"),
    )
}

/// A group whose current member comes from the runtime state.
pub(crate) struct Selector {
    pub tag: Tag,
    pub members: Vec<(Tag, Arc<Instance>)>,
    pub default: Option<Tag>,
    pub policy: FlowPolicy,
    explicit_default: bool,
    state: Arc<RuntimeStore>,
    caps: Capabilities,
}
impl fmt::Debug for Selector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Selector")
            .field("tag", &self.tag)
            .field("default", &self.default)
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}
impl Selector {
    /// If supplied, `default` must be one of the members.
    pub fn new(
        tag: Tag,
        members: Vec<(Tag, Arc<Instance>)>,
        default: Option<Tag>,
        policy: FlowPolicy,
        state: Arc<RuntimeStore>,
    ) -> Self {
        // Stream capabilities follow the default; datagrams can use any member.
        let explicit_default = default.is_some();
        let default = default.or_else(|| members.first().map(|(tag, _)| tag.clone()));
        let mut caps = members
            .iter()
            .find(|(t, _)| Some(t) == default.as_ref())
            .and_then(|(_, i)| i.dialer())
            .map(|d| *d.capabilities())
            .unwrap_or(Capabilities {
                tcp: false,
                udp: rivulet_core::component::UdpSupport::None,
                multiplexed: false,
                requires_privilege: false,
            });
        caps.udp = group_udp_capability(&members);
        Self {
            tag,
            explicit_default,
            members,
            default,
            policy,
            state,
            caps,
        }
    }
    pub fn has_member(&self, tag: &Tag) -> bool {
        self.members.iter().any(|(t, _)| t == tag)
    }
    pub fn current(&self) -> Option<Member> {
        self.choice().ok().flatten().map(|(member, _)| member)
    }

    pub(crate) fn choice(&self) -> Result<Option<(Member, Selection)>, Tag> {
        self.pick(exits)
            .map(|choice| choice.map(|(m, source)| (m.clone(), source)))
    }

    fn pick(&self, path: impl Fn(&Instance) -> Exits) -> Result<Option<(&Member, Selection)>, Tag> {
        let find = |t: &Tag| self.members.iter().find(|(m, _)| m == t);
        let chosen = self.state.choice(&self.tag, |t| self.has_member(t));
        if let Some(member) = chosen.as_ref().and_then(find) {
            return Ok(Some((member, Selection::Explicit)));
        }
        let default = self
            .default
            .as_ref()
            .filter(|_| self.explicit_default)
            .and_then(find);
        let member = fallback(&self.members, default, chosen.is_some(), |(_, i)| path(i));
        if let Some(member) = member {
            let source = match (chosen, self.explicit_default) {
                (Some(missing), false) => Selection::Replacement(missing),
                (None, true) => Selection::Explicit,
                _ => Selection::Inferred,
            };
            Ok(Some((member, source)))
        } else if let Some(missing) = chosen {
            Err(missing)
        } else {
            Ok(None)
        }
    }

    fn udp_by<'a>(
        &'a self,
        selected: Option<&'a Member>,
        path: impl Fn(&Instance) -> Exits,
    ) -> Option<&'a Member> {
        udp_choice(&self.members, selected, |(_, i)| path(i))
    }

    pub(crate) fn udp_member(&self, selected: Option<&Member>) -> Option<Member> {
        self.udp_by(selected, exits).cloned()
    }
    fn selected(&self) -> Result<Option<Member>, FlowError> {
        self.choice()
            .map(|m| m.map(|(member, _)| member))
            .map_err(|m| missing_member(&self.tag, &m))
    }
    fn member_dialer(&self) -> Result<Arc<dyn Dialer>, FlowError> {
        let (tag, instance) = self.selected()?.ok_or_else(|| empty_group(&self.tag))?;
        instance.dialer().ok_or_else(|| {
            FlowError::new(
                FlowErrorKind::Unsupported,
                format!("selector member '{tag}' cannot dial"),
            )
        })
    }
}
pub(crate) fn group_udp_capability(members: &[(Tag, Arc<Instance>)]) -> UdpSupport {
    let mut support = UdpSupport::None;
    for dialer in members.iter().filter_map(|(_, member)| member.dialer()) {
        match dialer.capabilities().udp {
            UdpSupport::Native => return UdpSupport::Native,
            UdpSupport::OverStream => support = UdpSupport::OverStream,
            UdpSupport::None => {}
        }
    }
    support
}

pub(crate) fn no_udp(tag: &Tag) -> FlowError {
    FlowError::new(
        FlowErrorKind::Rejected,
        format!(
            "group '{tag}' has no eligible UDP member. Direct connection was not selected automatically"
        ),
    )
}
pub(crate) fn empty_group(tag: &Tag) -> FlowError {
    FlowError::new(
        FlowErrorKind::Rejected,
        format!("group '{tag}' currently has no members"),
    )
}

impl Dialer for Selector {
    fn capabilities(&self) -> &Capabilities {
        &self.caps
    }
    fn connect<'a>(
        &'a self,
        ctx: &'a FlowContext,
        target: &'a Target,
    ) -> BoxFuture<'a, Result<Duplex, FlowError>> {
        Box::pin(async move { self.member_dialer()?.connect(ctx, target).await })
    }
    fn open_datagrams<'a>(
        &'a self,
        ctx: &'a FlowContext,
    ) -> BoxFuture<'a, Result<DatagramSession, FlowError>> {
        Box::pin(async move {
            let (_, member) = self
                .udp_member(self.selected()?.as_ref())
                .ok_or_else(|| no_udp(&self.tag))?;
            member
                .dialer()
                .expect("routable member")
                .open_datagrams(ctx)
                .await
        })
    }
    fn carries_icmp(&self) -> bool {
        self.member_dialer().is_ok_and(|d| d.carries_icmp())
    }
    fn carries_ip(&self) -> bool {
        self.member_dialer().is_ok_and(|d| d.carries_ip())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn switch_policy_defaults_to_disconnect() {
        assert_eq!(
            switch_policy(&json!({}), FlowPolicy::Interrupt),
            FlowPolicy::Interrupt
        );
        assert_eq!(
            switch_policy(
                &json!({ SELECTOR_POLICY_FIELD: "disconnect" }),
                FlowPolicy::Interrupt
            ),
            FlowPolicy::Interrupt
        );
        assert_eq!(
            switch_policy(
                &json!({ SELECTOR_POLICY_FIELD: "preserve" }),
                FlowPolicy::Interrupt
            ),
            FlowPolicy::Keep
        );
        assert_eq!(
            switch_policy(
                &json!({ SELECTOR_POLICY_FIELD: "drain" }),
                FlowPolicy::Interrupt
            ),
            FlowPolicy::Drain
        );
    }
}
