//! The contract table held to the model's rules: a kind added or changed
//! against them fails here.
use super::*;
use rivulet_control::RuleSetErrorKind;
use rivulet_control::types::{
    AttentionCaptivePortal, AttentionCaptureExternal, AttentionCaptureWay, AttentionDeviceViewing,
    AttentionFlowLimit, AttentionGroupDown, AttentionLocalNetworkFailing,
    AttentionLocalNetworkSlow, AttentionManagedFailed, AttentionNodeDown, AttentionNodeSlow,
    AttentionRuleSetEmpty, AttentionServiceDown, AttentionStateNotSaved,
    AttentionSubscriptionExpiry, AttentionSubscriptionQuota, AttentionTailscale, InsightStage,
    TimingStage,
};

/// Every contract of the table, under every set of capabilities.
fn contracts()
-> impl Iterator<Item = (ConclusionKind, ConclusionObjectKind, Capabilities, Contract)> {
    SUBJECTS.iter().flat_map(|&(kind, object)| {
        Capabilities::all().map(move |caps| {
            let contract = contract(kind, object, caps)
                .unwrap_or_else(|| panic!("{kind:?} about {object:?} has no contract"));
            (kind, object, caps, contract)
        })
    })
}

/// One item of each kind of the attention table.
fn attention_samples() -> Vec<AttentionKind> {
    use AttentionKind as A;
    let expiry = AttentionSubscriptionExpiry {
        subscription: "s".into(),
        expire_ms: 1,
        managed: false,
    };
    let quota = AttentionSubscriptionQuota {
        subscription: "s".into(),
        used_bytes: 1,
        total_bytes: 2,
        managed: false,
    };
    let tailscale = AttentionTailscale {
        endpoint: "ts".into(),
        login_url: None,
    };
    let samples = vec![
        A::NodeDown(AttentionNodeDown {
            outbound: "hk".into(),
            group: None,
            stage: TimingStage::Tls,
            failures: 3,
            window_ms: 1,
        }),
        A::GroupDown(AttentionGroupDown {
            group: "auto".into(),
            members: 2,
            failed_members: 2,
        }),
        A::LocalNetworkSlow(AttentionLocalNetworkSlow {
            network: "n".into(),
            stage: Some(InsightStage::Connect),
            median_ms: Some(2),
            reference_median_ms: Some(1),
            cellular_median_ms: None,
            loss_rate: None,
        }),
        A::ServiceDown(AttentionServiceDown {
            network: "n".into(),
            site_name: None,
            service: "example.com".into(),
            outbounds: vec!["a".into(), "b".into()],
            failure_rate: 0.5,
        }),
        A::NodeSlow(Box::new(AttentionNodeSlow {
            network: "n".into(),
            outbound: "hk".into(),
            group: None,
            unsure: false,
            loss_rate: None,
            states: vec![rivulet_control::types::InsightState::Slower],
            stage: None,
            median_ms: None,
            reference_median_ms: None,
            failure_rate: None,
        })),
        A::CaptureExternal(AttentionCaptureExternal {
            which: AttentionCaptureWay::Tun,
        }),
        A::SubscriptionExpiring(expiry.clone()),
        A::SubscriptionExpired(expiry),
        A::SubscriptionQuotaLow(quota.clone()),
        A::SubscriptionUsedUp(quota),
        A::RuleSetEmpty(AttentionRuleSetEmpty {
            rule_set: "r".into(),
            category: RuleSetErrorKind::Http,
            details: None,
        }),
        A::TailscaleNeedsLogin(tailscale.clone()),
        A::TailscaleNeedsApproval(tailscale),
        A::ManagedFailed(AttentionManagedFailed {
            host: "h".into(),
            category: RuleSetErrorKind::Http,
            details: None,
        }),
        A::CaptivePortal(AttentionCaptivePortal { portal: None }),
        A::LocalNetworkFailing(AttentionLocalNetworkFailing {
            network: "n".into(),
            failure_rate: 0.5,
        }),
        A::FlowLimit(AttentionFlowLimit { limit: 4 }),
        A::StateNotSaved(AttentionStateNotSaved {
            stores: vec![rivulet_control::StateStore::Timeline],
        }),
        A::DeviceViewing(AttentionDeviceViewing {
            device: "d".into(),
            name: "desk".into(),
            viewer: None,
            looked_ms: None,
        }),
    ];
    // One of each: a kind added to the table needs a sample here.
    let mut names: Vec<&str> = samples.iter().map(AttentionKind::name).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), samples.len());
    samples
}

#[test]
fn every_kind_has_a_contract_for_every_platform() {
    for kind in ConclusionKind::ALL {
        assert!(
            SUBJECTS.iter().any(|(k, _)| *k == kind),
            "{kind:?} is about nothing"
        );
    }
    assert_eq!(contracts().count(), SUBJECTS.len() * 16);
    // Pairs not in the table have none.
    assert!(
        contract(
            ConclusionKind::CaptivePortal,
            ConclusionObjectKind::Node,
            Capabilities::NONE
        )
        .is_none()
    );
}

#[test]
fn contracts_keep_the_rules_of_the_model() {
    for (kind, object, caps, c) in contracts() {
        let what = format!("{kind:?} about {object:?} with {caps:?}");
        // What nothing can overturn is only recorded, and never kept for
        // a later visit.
        if c.overturn == Overturn::Unreachable {
            assert_eq!(c.level, ConclusionLevel::RecordOnly, "{what}");
            assert_eq!(c.remember, Remember::No, "{what}");
        }
        // What is kept can be checked again.
        if c.remember != Remember::No {
            assert!(c.overturn.rechecks(), "{what}");
        }
        // Handled means the kernel does something.
        if c.level == ConclusionLevel::Handled {
            assert!(c.action.is_some(), "{what}");
        }
        // An action is not hidden from the user.
        if c.action.is_some() {
            assert!(c.level >= ConclusionLevel::Handled, "{what}");
        }
        // Only recorded: not kept in the attention table.
        if c.level == ConclusionLevel::RecordOnly {
            assert_ne!(c.remember, Remember::Table, "{what}");
        }
        // Kept per scope only for the network's own kinds.
        if c.remember == Remember::PerScope {
            assert!(
                matches!(c.scope, ScopeRule::Network { .. } | ScopeRule::LocalOnly),
                "{what}"
            );
        }
        // Without the evidence's capability nothing is concluded to act on.
        if kind == ConclusionKind::MtuBlackhole && !(caps.clamp && caps.tcp_state) {
            assert_eq!(c.action, None, "{what}");
            assert_eq!(c.level, ConclusionLevel::RecordOnly, "{what}");
        }
        // No portals on cellular data.
        if kind == ConclusionKind::CaptivePortal {
            assert_eq!(c.scope, ScopeRule::LocalOnly, "{what}");
        }
    }
}

#[test]
fn every_attention_kind_is_a_conclusion_with_a_level() {
    for sample in attention_samples() {
        let (kind, object) = of_attention(&sample);
        assert!(
            SUBJECTS.contains(&(kind, object)),
            "{} is not in the table",
            sample.name()
        );
        // An item of the table is told: none is only recorded.
        assert!(
            attention_level(&sample) > ConclusionLevel::RecordOnly,
            "{}",
            sample.name()
        );
        // Asking for the user means a way to act, but for the ones only an
        // admin or the system can settle.
        if attention_level(&sample) == ConclusionLevel::NeedsYou
            && !matches!(
                sample,
                AttentionKind::TailscaleNeedsLogin(_)
                    | AttentionKind::TailscaleNeedsApproval(_)
                    | AttentionKind::CaptivePortal(_)
            )
        {
            assert!(!attention_buttons(&sample).is_empty(), "{}", sample.name());
        }
    }
}

#[test]
fn portals_log_in_when_the_page_is_known() {
    let known = AttentionKind::CaptivePortal(AttentionCaptivePortal {
        portal: Some("http://portal.test/".into()),
    });
    assert_eq!(
        attention_buttons(&known),
        [ConclusionButton::Login, ConclusionButton::TemporaryDirect]
    );
    let unknown = AttentionKind::CaptivePortal(AttentionCaptivePortal { portal: None });
    assert_eq!(
        attention_buttons(&unknown),
        [ConclusionButton::TemporaryDirect]
    );
}

#[test]
fn only_needs_you_notifies_by_default() {
    for level in [
        ConclusionLevel::RecordOnly,
        ConclusionLevel::Passing,
        ConclusionLevel::Handled,
        ConclusionLevel::TellsWhy,
        ConclusionLevel::NeedsYou,
    ] {
        assert_eq!(
            level.notifies_by_default(),
            level == ConclusionLevel::NeedsYou
        );
    }
}
