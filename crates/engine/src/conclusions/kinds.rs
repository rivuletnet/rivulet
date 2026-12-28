//! The kinds of conclusion and what each promises under each platform
//! capability: the evidence it rests on, what overturns it, whether it
//! expires, whether it is kept and by what, what the kernel does, what the
//! user is told, what it is about and what it depends on. The view
//! ([`super`]) takes the level, the action and the scope from here, and the
//! tests below hold the table to the model's rules, so a kind cannot be added
//! or changed without them.
//!
//! The levels of the events, and of the attention table's kinds, are here
//! too: everything the user may be told has one.
use rivulet_control::{
    ConfigProblem, Event, SystemProblem,
    types::{
        AttentionKind, ConclusionAction, ConclusionButton, ConclusionKind, ConclusionLevel,
        ConclusionObjectKind,
    },
};

/// What a platform can do, as the conclusions need it: by ability, not by
/// system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Capabilities {
    /// TCP connections can be clamped to a smaller segment size (Linux,
    /// Android, macOS as the system service).
    pub clamp: bool,
    /// A TCP connection's state can be read (stalls, retransmissions).
    pub tcp_state: bool,
    /// The platform says whether the network has a captive portal
    /// (Android).
    pub system_captive: bool,
    /// The process of a connection can be identified.
    pub process: bool,
}

impl Capabilities {
    /// Every combination, for the checks.
    #[cfg(test)]
    pub fn all() -> impl Iterator<Item = Self> {
        (0u8..16).map(|bits| Self {
            clamp: bits & 1 != 0,
            tcp_state: bits & 2 != 0,
            system_captive: bits & 4 != 0,
            process: bits & 8 != 0,
        })
    }
}

/// What overturns a conclusion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Overturn {
    /// The kernel tests it again with an attempt of its own on the next
    /// suitable connection, on a schedule; a contrary fact from real
    /// traffic also does.
    Shadow(&'static str),
    /// A contrary fact from real traffic.
    Fact(&'static str),
    /// The platform says it is over.
    Platform,
    /// What it is judged on says so: the inference, the provider, the
    /// configuration.
    Source(&'static str),
    /// Nothing can on this platform.
    Unreachable,
}

impl Overturn {
    /// Whether the conclusion can be checked again here, so keeping it for
    /// a later visit is safe.
    #[cfg(test)]
    pub fn rechecks(self) -> bool {
        !matches!(self, Self::Unreachable)
    }
}

/// How long a conclusion holds without being overturned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Expiry {
    /// Until overturned.
    Never,
    /// This long after its latest evidence (milliseconds).
    After(u64),
    /// As long as the path it was observed on: the network epoch.
    WithPath,
}

/// Whether and by what a conclusion is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Remember {
    /// Only in memory.
    No,
    /// In `network-conclusions.json`, by its scope's key.
    PerScope,
    /// In `attention.json`, the attention table.
    Table,
}

/// What a conclusion depends on (see [`super::scope`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScopeRule {
    /// The local network; on cellular data the carrier at one access
    /// network, learned at the carrier's level when `carrier` is set.
    Network { carrier: bool },
    /// The local network only: never on cellular data.
    LocalOnly,
    /// The network, in memory only, whatever its kind.
    NetworkInMemory,
    /// One instance of a proxy node.
    NodeInstance,
    /// The device and its configuration.
    Device,
}

/// What one kind promises under one set of capabilities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Contract {
    /// What concludes it.
    pub evidence: &'static str,
    pub overturn: Overturn,
    pub expiry: Expiry,
    pub remember: Remember,
    pub action: Option<ConclusionAction>,
    pub level: ConclusionLevel,
    pub scope: ScopeRule,
}

/// Every kind of conclusion with the objects it can be about.
pub(crate) const SUBJECTS: &[(ConclusionKind, ConclusionObjectKind)] = {
    use ConclusionKind as K;
    use ConclusionObjectKind as O;
    &[
        (K::Ipv6Unreachable, O::Network),
        (K::Ipv6Unreachable, O::Node),
        (K::QuicUnreachable, O::Network),
        (K::QuicUnreachable, O::Node),
        (K::MtuBlackhole, O::Network),
        (K::MtuBlackhole, O::Node),
        (K::CaptivePortal, O::Network),
        (K::SuspectDns, O::Network),
        (K::NodeDown, O::Node),
        (K::GroupDown, O::Group),
        (K::LocalNetworkSlow, O::Network),
        (K::LocalNetworkFailing, O::Network),
        (K::DnsSlow, O::Network),
        (K::DnsFailing, O::Network),
        (K::ServiceDown, O::Site),
        (K::NodeSlow, O::Node),
        (K::Slower, O::Network),
        (K::Slower, O::Node),
        (K::Slower, O::Site),
        (K::FailingMore, O::Network),
        (K::FailingMore, O::Node),
        (K::FailingMore, O::Site),
        (K::CaptureExternal, O::Device),
        (K::SubscriptionExpiring, O::Subscription),
        (K::SubscriptionExpired, O::Subscription),
        (K::SubscriptionQuotaLow, O::Subscription),
        (K::SubscriptionUsedUp, O::Subscription),
        (K::RuleSetEmpty, O::RuleSet),
        (K::TailscaleNeedsLogin, O::Endpoint),
        (K::TailscaleNeedsApproval, O::Endpoint),
        (K::ManagedFailed, O::Device),
        (K::FlowLimit, O::Device),
        (K::StateNotSaved, O::Device),
        (K::DeviceViewing, O::Device),
        (K::ChangeLeft, O::Device),
    ]
};

const MINUTE: u64 = 60_000;

/// What `kind` about `object` promises with `caps`; `None` for a pair not
/// in [`SUBJECTS`].
pub(crate) fn contract(
    kind: ConclusionKind,
    object: ConclusionObjectKind,
    caps: Capabilities,
) -> Option<Contract> {
    use ConclusionAction as A;
    use ConclusionKind as K;
    use ConclusionLevel as L;
    use ConclusionObjectKind as O;
    let node = object == O::Node;
    let inference = |level, evidence| Contract {
        evidence,
        overturn: Overturn::Source("connections do well again, or too few are left to tell"),
        expiry: Expiry::Never,
        remember: if level == L::RecordOnly {
            Remember::No
        } else {
            Remember::Table
        },
        action: None,
        level,
        scope: if object == O::Network {
            ScopeRule::NetworkInMemory
        } else {
            ScopeRule::Device
        },
    };
    let item = |level, evidence, overturn| Contract {
        evidence,
        overturn,
        expiry: Expiry::Never,
        remember: Remember::Table,
        action: None,
        level,
        scope: ScopeRule::Device,
    };
    if !SUBJECTS.contains(&(kind, object)) {
        return None;
    }
    Some(match kind {
        K::Ipv6Unreachable if node => Contract {
            evidence: "two IPv6 destinations failed within 5 minutes while IPv4 worked",
            overturn: Overturn::Fact("an IPv6 connection to the node that connects"),
            expiry: Expiry::After(30 * MINUTE),
            remember: Remember::No,
            action: Some(A::DialIpv4),
            level: L::Handled,
            scope: ScopeRule::NodeInstance,
        },
        K::Ipv6Unreachable => Contract {
            evidence: "two IPv6 destinations failed within 5 minutes while IPv4 worked",
            overturn: Overturn::Shadow(
                "an IPv6 shadow attempt, or any direct IPv6 connection, that connects",
            ),
            expiry: Expiry::Never,
            remember: Remember::PerScope,
            action: Some(A::DialIpv4),
            level: L::Handled,
            scope: ScopeRule::Network { carrier: true },
        },
        K::QuicUnreachable => Contract {
            evidence: "two destinations' QUIC unanswered within 5 minutes while TCP to 443 was",
            overturn: Overturn::Shadow("the client's Initial resent once, or any QUIC, answered"),
            expiry: Expiry::Never,
            remember: if node {
                Remember::No
            } else {
                Remember::PerScope
            },
            action: Some(A::RefuseQuic),
            level: L::Handled,
            scope: if node {
                ScopeRule::NodeInstance
            } else {
                ScopeRule::Network { carrier: true }
            },
        },
        K::MtuBlackhole if caps.clamp && caps.tcp_state => Contract {
            evidence: "two destinations' stalled TLS handshakes rescued by clamped connections",
            overturn: Overturn::Shadow(
                "an unclamped attempt, or any unclamped connection, receiving more than 1460 \
                 bytes in order",
            ),
            expiry: Expiry::Never,
            remember: if node {
                Remember::No
            } else {
                Remember::PerScope
            },
            action: Some(A::ClampSegments),
            level: L::Handled,
            scope: if node {
                ScopeRule::NodeInstance
            } else {
                ScopeRule::Network { carrier: false }
            },
        },
        // Nothing to do about it and nothing to overturn it: the stalls
        // are only counted, for reports.
        K::MtuBlackhole => Contract {
            evidence: if caps.tcp_state {
                "conclusive stalls of TLS handshakes, counted"
            } else {
                "none: stalls cannot be read here"
            },
            overturn: Overturn::Unreachable,
            expiry: Expiry::WithPath,
            remember: Remember::No,
            action: None,
            level: L::RecordOnly,
            scope: if node {
                ScopeRule::NodeInstance
            } else {
                ScopeRule::NetworkInMemory
            },
        },
        K::CaptivePortal if caps.system_captive => Contract {
            evidence: "the platform says the network has a captive portal",
            overturn: Overturn::Platform,
            expiry: Expiry::Never,
            remember: Remember::PerScope,
            action: Some(A::PortalDirect),
            level: L::NeedsYou,
            scope: ScopeRule::LocalOnly,
        },
        K::CaptivePortal => Contract {
            evidence: "two plain HTTP connections redirected to one host, or two nodes failing \
                       with a hijacking DNS, a portal before or a redirected request",
            overturn: Overturn::Fact(
                "a connection through a node, or a plain HTTP answer that is no redirect",
            ),
            expiry: Expiry::Never,
            remember: Remember::PerScope,
            action: Some(A::PortalDirect),
            level: L::NeedsYou,
            scope: ScopeRule::LocalOnly,
        },
        K::SuspectDns => Contract {
            evidence: "a direct destination the network's DNS answered could not be reached",
            overturn: Overturn::Source("the names it holds for expire"),
            expiry: Expiry::After(5 * MINUTE),
            remember: Remember::No,
            action: Some(A::Reroute),
            level: L::Handled,
            scope: ScopeRule::NetworkInMemory,
        },
        K::NodeDown => item(
            L::NeedsYou,
            "3 failures in 60 seconds from 2 connections 10 seconds apart, while the network works",
            Overturn::Fact("a connection through the node; unused for 15 minutes"),
        ),
        K::GroupDown => item(
            L::NeedsYou,
            "a probe round with every member failing, and real connections failing",
            Overturn::Fact("a member's probe that succeeds"),
        ),
        K::LocalNetworkSlow => inference(
            L::TellsWhy,
            "for 30 seconds, nothing beside what is slower or loses packets does well",
        ),
        K::LocalNetworkFailing => inference(
            L::TellsWhy,
            "for 30 seconds, nothing beside what fails gets through",
        ),
        K::DnsSlow => inference(
            L::TellsWhy,
            "for 30 seconds, DNS answers later than usual while connections do well",
        ),
        K::DnsFailing => inference(
            L::TellsWhy,
            "for 30 seconds, DNS does not answer while connections get through",
        ),
        K::ServiceDown => inference(
            L::TellsWhy,
            "for 30 seconds, a site that usually works fails while others get through",
        ),
        K::NodeSlow => inference(
            L::TellsWhy,
            "for 30 seconds, a chosen node is slower, loses packets or fails",
        ),
        K::Slower | K::FailingMore => inference(
            L::RecordOnly,
            "a trouble too short or too unclear to tell of",
        ),
        K::FlowLimit => Contract {
            remember: Remember::No,
            ..item(
                L::TellsWhy,
                "new flows refused for want of a slot, again and again for 5 minutes",
                Overturn::Fact("no flow refused for a minute"),
            )
        },
        K::StateNotSaved => Contract {
            remember: Remember::No,
            ..item(
                L::TellsWhy,
                "state files failing to be written, again and again for 5 minutes",
                Overturn::Fact("no write failing for 10 minutes"),
            )
        },
        K::DeviceViewing => Contract {
            remember: Remember::No,
            ..item(
                L::Passing,
                "a paired device that is allowed to asks about this one",
                Overturn::Fact("nothing asked for 5 minutes, or it is not allowed to any more"),
            )
        },
        K::ChangeLeft => Contract {
            remember: Remember::No,
            ..item(
                L::NeedsYou,
                "a change of a paired device was not confirmed, and could not be taken back in 5 tries",
                Overturn::Fact("it was undone, or a day passed"),
            )
        },
        K::CaptureExternal => item(
            L::NeedsYou,
            "another program changed the capture, for 5 seconds",
            Overturn::Fact("the capture back as it was"),
        ),
        K::SubscriptionQuotaLow => item(
            L::TellsWhy,
            "what the subscription's provider reports",
            Overturn::Source("the provider reports more time or traffic"),
        ),
        K::SubscriptionExpiring | K::SubscriptionExpired | K::SubscriptionUsedUp => item(
            L::NeedsYou,
            "what the subscription's provider reports",
            Overturn::Source("the provider reports more time or traffic"),
        ),
        K::RuleSetEmpty => item(
            L::NeedsYou,
            "an update failed and the rule set has no content meanwhile",
            Overturn::Fact("an update with content"),
        ),
        K::TailscaleNeedsLogin | K::TailscaleNeedsApproval => item(
            L::NeedsYou,
            "the endpoint's state",
            Overturn::Fact("the endpoint runs"),
        ),
        K::ManagedFailed => item(
            L::NeedsYou,
            "the managed update failed",
            Overturn::Fact("an update that succeeds"),
        ),
    })
}

/// The kind and object of an item of the attention table.
pub(crate) fn of_attention(kind: &AttentionKind) -> (ConclusionKind, ConclusionObjectKind) {
    use AttentionKind as A;
    use ConclusionKind as K;
    use ConclusionObjectKind as O;
    match kind {
        A::NodeDown(_) => (K::NodeDown, O::Node),
        A::GroupDown(_) => (K::GroupDown, O::Group),
        A::LocalNetworkSlow(_) => (K::LocalNetworkSlow, O::Network),
        A::LocalNetworkFailing(_) => (K::LocalNetworkFailing, O::Network),
        A::DnsSlow(_) => (K::DnsSlow, O::Network),
        A::DnsFailing(_) => (K::DnsFailing, O::Network),
        A::ServiceDown(_) => (K::ServiceDown, O::Site),
        A::NodeSlow(_) => (K::NodeSlow, O::Node),
        A::CaptureExternal(_) => (K::CaptureExternal, O::Device),
        A::SubscriptionExpiring(_) => (K::SubscriptionExpiring, O::Subscription),
        A::SubscriptionExpired(_) => (K::SubscriptionExpired, O::Subscription),
        A::SubscriptionQuotaLow(_) => (K::SubscriptionQuotaLow, O::Subscription),
        A::SubscriptionUsedUp(_) => (K::SubscriptionUsedUp, O::Subscription),
        A::RuleSetEmpty(_) => (K::RuleSetEmpty, O::RuleSet),
        A::TailscaleNeedsLogin(_) => (K::TailscaleNeedsLogin, O::Endpoint),
        A::TailscaleNeedsApproval(_) => (K::TailscaleNeedsApproval, O::Endpoint),
        A::ManagedFailed(_) => (K::ManagedFailed, O::Device),
        A::CaptivePortal(_) => (K::CaptivePortal, O::Network),
        A::FlowLimit(_) => (K::FlowLimit, O::Device),
        A::StateNotSaved(_) => (K::StateNotSaved, O::Device),
        A::DeviceViewing(_) => (K::DeviceViewing, O::Device),
        A::ChangeLeft(_) => (K::ChangeLeft, O::Device),
    }
}

/// The level of an item of the attention table: its kind's, the same
/// under every capability.
pub(crate) fn attention_level(kind: &AttentionKind) -> ConclusionLevel {
    let (kind, object) = of_attention(kind);
    contract(kind, object, Capabilities::NONE).map_or(ConclusionLevel::RecordOnly, |c| c.level)
}

impl Capabilities {
    /// None of them: the levels that do not depend on any.
    pub const NONE: Self = Self {
        clamp: false,
        tcp_state: false,
        system_captive: false,
        process: false,
    };
}

/// The buttons of an item of the attention table, the main one first.
pub(crate) fn attention_buttons(kind: &AttentionKind) -> Vec<ConclusionButton> {
    use AttentionKind as A;
    use ConclusionButton as B;
    match kind {
        A::NodeDown(_) | A::GroupDown(_) => vec![B::OpenGroup],
        A::CaptivePortal(c) => portal_buttons(c.portal.is_some()),
        A::CaptureExternal(_) => vec![B::RestoreCapture],
        A::SubscriptionExpiring(_)
        | A::SubscriptionExpired(_)
        | A::SubscriptionQuotaLow(_)
        | A::SubscriptionUsedUp(_) => vec![B::OpenSubscription],
        A::RuleSetEmpty(_) => vec![B::OpenRuleSet],
        A::TailscaleNeedsLogin(t) if t.login_url.is_some() => vec![B::Login],
        A::ManagedFailed(_) => vec![B::RetryManaged],
        A::DeviceViewing(_) => vec![B::OpenDevice],
        A::ChangeLeft(_) => vec![B::OpenChange],
        A::LocalNetworkSlow(_)
        | A::LocalNetworkFailing(_)
        | A::DnsSlow(_)
        | A::DnsFailing(_)
        | A::ServiceDown(_)
        | A::NodeSlow(_)
        | A::FlowLimit(_)
        | A::StateNotSaved(_)
        | A::TailscaleNeedsLogin(_)
        | A::TailscaleNeedsApproval(_) => Vec::new(),
    }
}

/// A captive portal's buttons: log in when the login page is known, and go
/// direct for a while.
pub(crate) fn portal_buttons(known: bool) -> Vec<ConclusionButton> {
    let mut buttons = Vec::new();
    if known {
        buttons.push(ConclusionButton::Login);
    }
    buttons.push(ConclusionButton::TemporaryDirect);
    buttons
}

/// What the user is told of `event`. Messages (a file received, the
/// kernel gone, another VPN taking over) have no level: they are notified
/// as they come, and are `record_only` here.
pub(crate) fn event_level(event: &Event) -> ConclusionLevel {
    use ConclusionLevel as L;
    match event {
        Event::ConclusionStarted(c) | Event::ConclusionUpdated(c) => c.level,
        Event::ConclusionEnded(e) => e.conclusion.level,
        Event::NetworkChanged(_)
        | Event::ConfigApplied(_)
        | Event::ProfileChanged(_)
        | Event::ModeChanged(_)
        | Event::SelectorChanged(_)
        | Event::CaptureChanged(_)
        | Event::ManagedPending(_)
        | Event::OverlayAdded(_)
        | Event::OverlayRemoved(_)
        | Event::OverlayExpired(_)
        | Event::OverlayInvalidated(_) => L::Passing,
        Event::GroupSwitched(_) | Event::MemoryReclaimed(_) | Event::SystemResumed(_) => {
            L::Handled
        }
        Event::ConfigProblem(ConfigProblem::ProfileFallback { .. }) => L::NeedsYou,
        Event::ConfigProblem(_) => L::Passing,
        Event::SystemProblem(
            SystemProblem::RoutingLoop { .. } | SystemProblem::SystemProxyFailed { .. },
        ) => L::NeedsYou,
        Event::SystemProblem(_)
        | Event::StateProblem(_)
        | Event::ResourceProblem(_)
        | Event::RoutingProblem(_)
        | Event::ControlProblem(_)
        | Event::FakeipChanged(_)
        | Event::FlowOpened(_)
        | Event::FlowClosed(_)
        | Event::FlowRejected(_)
        | Event::UpdateChanged(_)
        | Event::ProfileListChanged(_)
        | Event::AgentChanges(_)
        | Event::LinkChanged(_)
        | Event::LinkViewed(_)
        | Event::FollowChanged(_)
        | Event::ComponentError(_)
        | Event::ComponentRebuilt(_)
        | Event::LatencyTested(_)
        | Event::RuleSetUpdated(_)
        | Event::RuleSetFailed(_)
        | Event::SubscriptionUpdated(_)
        | Event::SubscriptionFailed(_)
        | Event::ManagedFailed(_)
        | Event::RoutesChanged(_)
        | Event::SocketFailed(_)
        | Event::NetworkNamed(_)
        // Their conclusions say it once.
        | Event::ObservationAdded(_)
        | Event::ObservationCleared(_)
        | Event::InsightFindingStarted(_)
        | Event::InsightFindingEnded(_)
        | Event::AttentionRaised(_)
        | Event::AttentionUpdated(_)
        | Event::AttentionResolved(_)
        | Event::Lifecycle(_)
        | Event::TailscaleStatus(_)
        | Event::TaildropReceived(_)
        | Event::TaildropSending(_)
        | Event::Traffic(_)
        | Event::TrafficTotal(_)
        | Event::Log(_) => L::RecordOnly,
    }
}

#[cfg(test)]
mod tests;
