//! What a paired device that looks at this one is told as it happens.
//!
//! This is the only list of it, and a new event has to be put on one side.
use crate::{
    ErrorCode, Event, EventKind, Origin, RpcError, Update,
    access::shown_event,
    methods::{OperationLevel, Request},
    types::{LogEntry, Subscribe},
};
use rivulet_core::reason::Reason;
use serde_json::Value;

/// Which devices are told of a kind of event.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Told {
    /// Those that may look at this one.
    Looks,
    /// Of those only the ones that may manage it.
    Manages,
    /// None, but a line of the log can be about it.
    Logged,
    /// None, and the log does not say more than its line.
    Nobody,
}

impl Told {
    fn in_events(self) -> bool {
        matches!(self, Told::Looks | Told::Manages)
    }
}

/// What the pages of an app show that looks at another device: not each
/// connection there, nor what concerns other devices.
fn told(kind: EventKind) -> Told {
    match kind {
        EventKind::TrafficTotal
        | EventKind::ConfigApplied
        | EventKind::ProfileChanged
        | EventKind::ModeChanged
        | EventKind::CaptureChanged
        | EventKind::OverlayAdded
        | EventKind::OverlayRemoved
        | EventKind::OverlayExpired
        | EventKind::OverlayInvalidated
        | EventKind::SelectorChanged
        | EventKind::GroupSwitched
        | EventKind::LatencyTested
        | EventKind::SubscriptionUpdated
        | EventKind::SubscriptionFailed
        | EventKind::RuleSetUpdated
        | EventKind::RuleSetFailed
        | EventKind::ManagedFailed
        | EventKind::ManagedPending
        | EventKind::FollowChanged
        | EventKind::AgentChanges
        | EventKind::NetworkChanged
        | EventKind::NetworkNamed
        | EventKind::TailscaleStatus
        | EventKind::AttentionRaised
        | EventKind::AttentionUpdated
        | EventKind::AttentionResolved
        | EventKind::ConclusionStarted
        | EventKind::ConclusionUpdated
        | EventKind::ConclusionEnded
        | EventKind::InsightFindingStarted
        | EventKind::InsightFindingEnded
        | EventKind::Log
        | EventKind::LogError
        | EventKind::LogWarn
        | EventKind::LogInfo
        | EventKind::LogDebug => Told::Looks,
        // As `profile.list` is theirs to read.
        EventKind::ProfileListChanged => Told::Manages,
        EventKind::FakeipChanged
        | EventKind::FlowOpened
        | EventKind::FlowClosed
        | EventKind::FlowRejected
        | EventKind::Traffic
        | EventKind::ComponentError
        | EventKind::ComponentRebuilt
        | EventKind::StateProblem
        | EventKind::ConfigProblem
        | EventKind::ResourceProblem
        | EventKind::RoutingProblem
        | EventKind::SystemProblem
        | EventKind::ControlProblem
        | EventKind::RoutesChanged
        | EventKind::SocketFailed
        | EventKind::SystemResumed
        | EventKind::ObservationAdded
        | EventKind::ObservationCleared
        | EventKind::MemoryReclaimed
        | EventKind::Lifecycle => Told::Logged,
        EventKind::UpdateChanged
        | EventKind::LinkChanged
        | EventKind::LinkViewed
        | EventKind::TaildropReceived
        | EventKind::TaildropSending => Told::Nobody,
    }
}

/// The kinds a device is told of that asks for `asked`, or for whatever there
/// is when it names none: then without those that have to be named.
pub fn watchable(asked: &[EventKind]) -> Vec<EventKind> {
    let kinds = if asked.is_empty() {
        EventKind::ALL
    } else {
        asked
    };
    let kinds = kinds.iter().copied();
    kinds
        .filter(|kind| told(*kind).in_events() && (!asked.is_empty() || kind.in_default()))
        .collect()
}

/// An update as a device that looks at this one gets it, with what an account
/// that may only read does not get hidden; nothing when it is not for a
/// device that does not also manage this one.
pub fn tell(mut update: Update, manages: bool) -> Option<Value> {
    if let Update::Event(notice) = &update {
        match told(notice.event.kind()) {
            Told::Looks => {}
            Told::Manages if manages => {}
            Told::Manages | Told::Logged | Told::Nobody => return None,
        }
    }
    if let Update::Event(notice) = &mut update
        && let Event::Log(entry) = &mut notice.event
    {
        only_line(entry, manages);
    }
    shown_event(update, OperationLevel::ReadOnly).ok()
}

/// Leaves of a line of the log only its text when the event it is about is
/// not for the device.
pub(crate) fn only_line(entry: &mut LogEntry, manages: bool) {
    let hidden = |event: &Event| match told(event.kind()) {
        Told::Looks | Told::Logged => false,
        Told::Manages => !manages,
        Told::Nobody => true,
    };
    if entry.event.as_deref().is_some_and(hidden) {
        entry.event = None;
    }
}

/// Whether a request is one to a paired device. That one allowed this device,
/// not whoever has an account here.
pub fn asks_a_device(request: &Request) -> bool {
    matches!(
        request,
        Request::LinkQueryMethod(_)
            | Request::LinkChangeMethod(_)
            | Request::LinkProfiles(_)
            | Request::FollowStartMethod(_)
            | Request::EventsSubscribe(Subscribe {
                device: Some(_),
                ..
            })
    )
}

/// The refusal of [`asks_a_device`] to an account.
pub fn only_this_device() -> RpcError {
    RpcError::new(
        ErrorCode::Forbidden,
        "the other device allows this device, not an account of its web panel",
    )
    .with_reason(Reason::link_only_this_device())
}

/// Whether what a subscription asks for can be had.
pub(crate) fn check(request: &Subscribe, origin: Origin) -> Result<(), RpcError> {
    if request.device.is_none() {
        return Ok(());
    }
    if origin == Origin::Account {
        return Err(only_this_device());
    }
    let mut kinds = request.kinds.iter();
    match kinds.find(|kind| !told(**kind).in_events()) {
        None => Ok(()),
        Some(kind) => Err(RpcError::new(
            ErrorCode::InvalidParams,
            format!(
                "other devices are not told of '{}'",
                serde_json::to_value(kind)
                    .ok()
                    .as_ref()
                    .and_then(Value::as_str)
                    .unwrap_or_default()
            ),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Notice, types::Empty};

    fn notice(event: Event) -> Update {
        Update::Event(Notice {
            generation: 1,
            actor: None,
            account: None,
            event,
        })
    }

    #[test]
    fn a_device_is_told_what_it_may_see() {
        let kinds = watchable(&[]);
        assert!(kinds.contains(&EventKind::SelectorChanged));
        for named in [EventKind::TrafficTotal, EventKind::LogInfo] {
            assert!(!kinds.contains(&named));
            assert_eq!(watchable(&[named]), [named]);
        }
        assert!(watchable(&[EventKind::FlowOpened, EventKind::LinkChanged]).is_empty());

        let list = || notice(Event::ProfileListChanged(Empty {}));
        assert!(tell(list(), false).is_none());
        assert!(tell(list(), true).is_some());
        assert_eq!(tell(Update::Lost(3), false).unwrap()["lost"], 3);
        let ask = |kinds: &[EventKind]| Subscribe {
            kinds: kinds.to_vec(),
            device: Some("laptop".into()),
        };
        assert!(check(&ask(&[EventKind::Log]), Origin::Local).is_ok());
        assert!(check(&ask(&[EventKind::Traffic]), Origin::Local).is_err());
        let refused = check(&ask(&[]), Origin::Account).unwrap_err();
        assert_eq!(
            refused.reason_code,
            Some(crate::ReasonCode::LinkOnlyThisDevice)
        );

        let secret = "https://example.com/list?token=abc";
        let failure = notice(Event::RuleSetFailed(crate::RuleSetFailure {
            tag: "ads".into(),
            category: crate::RuleSetErrorKind::Redirect,
            error: format!("redirected to {secret}"),
            fallback: crate::RuleSetFallback::Empty,
            next_attempt_ms: None,
            details: None,
        }));
        let told = tell(failure, true).unwrap().to_string();
        assert!(!told.contains("abc") && told.contains("ads"), "{told}");
    }

    /// A line of the log carries the event it is about.
    #[test]
    fn the_log_tells_no_more_than_the_events() {
        let viewed = Event::LinkViewed(crate::types::LinkViewed {
            device: "hunter2".into(),
            name: "phone".into(),
            viewer: None,
        });
        let entry = |event| crate::types::LogEntry {
            seq: 1,
            time_ms: 1,
            level: crate::types::LogLevel::Info,
            message: "a line".into(),
            event: Some(Box::new(event)),
        };
        let told = tell(notice(Event::Log(entry(viewed))), true).unwrap();
        let text = told.to_string();
        assert!(
            text.contains("a line") && !text.contains("hunter2"),
            "{text}"
        );
        let list = Event::ProfileListChanged(Empty {});
        for manages in [false, true] {
            let told = tell(notice(Event::Log(entry(list.clone()))), manages).unwrap();
            assert_eq!(told.to_string().contains("profile_list_changed"), manages);
        }
    }
}
