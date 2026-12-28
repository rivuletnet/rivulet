//! Method catalogue, operation levels and typed handler requests and replies.
use crate::{ErrorCode, RpcError, types::*};
use schemars::{JsonSchema, SchemaGenerator};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{
    Value, json,
    value::{RawValue, to_raw_value},
};

/// Effect classification available to callers and access-control policies.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OperationLevel {
    /// Inspection only.
    ReadOnly,
    /// Generates network test traffic.
    TestTraffic,
    /// Alters configuration or runtime state.
    ModifyState,
    /// Explicitly terminates live resources.
    Destructive,
}

/// Statically pairs a method name with its request and result types.
pub trait Method {
    /// Name on the wire.
    const NAME: &'static str;
    /// Effect classification.
    const LEVEL: OperationLevel;
    /// Named parameters.
    type Params: Serialize + DeserializeOwned + JsonSchema;
    /// Successful response payload.
    type Output: Serialize + DeserializeOwned + JsonSchema;
}

macro_rules! methods {
    ($( $(#[$attr:meta])* $marker:ident, $name:literal, $params:ty, $result:ty, $level:ident; )+) => {
        $(
            $(#[$attr])*
            #[derive(Clone, Copy, Debug)]
            pub struct $marker;
            impl Method for $marker {
                const NAME: &'static str = $name;
                const LEVEL: OperationLevel = OperationLevel::$level;
                type Params = $params;
                type Output = $result;
            }
        )+
        /// Every method's name, in catalogue order.
        pub const NAMES: &[&str] = &[$($name),+];

        /// Parsed request passed to a handler.
        #[derive(Debug)]
        pub enum Request { $( $(#[$attr])* $marker($params) ),+ }

        /// Typed result returned by a handler.
        #[derive(Debug)]
        pub enum Reply { $( $(#[$attr])* $marker($result) ),+ }

        impl Request {
            fn method_level(&self) -> OperationLevel {
                match self { $(Self::$marker(_) => $marker::LEVEL),+ }
            }
            /// Reads the request of a method from its parameters.
            pub fn parse(name: &str, params: Value) -> Result<Self, RpcError> {
                if !params.is_object() {
                    return Err(RpcError::new(ErrorCode::InvalidParams, "Expected named parameters"));
                }
                match name {
                    $($name => serde_json::from_value(params).map(Self::$marker)
                        .map_err(|e| RpcError::new(ErrorCode::InvalidParams, e.to_string())),)+
                    _ => Err(RpcError::new(ErrorCode::MethodNotFound, "Method not found"))
                }
            }
        }
        impl Reply {
            /// The result as the method answers it.
            pub fn encode(self, name: &str) -> Result<Value, RpcError> {
                match self {
                    $(Self::$marker(result) if name == $name => serde_json::to_value(result)
                         .map_err(|e| RpcError::new(ErrorCode::Internal, e.to_string())),)+
                    _ => Err(RpcError::new(ErrorCode::Internal, "Mismatched handler reply")),
                }
            }
            /// The same as its JSON text: as a [`Value`] a long one takes
            /// many times the room.
            pub(crate) fn text(self, name: &str) -> Result<Box<RawValue>, RpcError> {
                match self {
                    $(Self::$marker(result) if name == $name => to_raw_value(&result)
                         .map_err(|e| RpcError::new(ErrorCode::Internal, e.to_string())),)+
                    _ => Err(RpcError::new(ErrorCode::Internal, "Mismatched handler reply")),
                }
            }
        }
        pub(crate) fn schemas(schemas: &mut SchemaGenerator) -> Vec<Value> {
            vec![$(json!({"name": $name, "level": $marker::LEVEL,
                "params": schemas.subschema_for::<$params>(), "result": schemas.subschema_for::<$result>()})),+]
        }
    };
}

methods! {
    /// Inspect the running daemon.
    DaemonInfoMethod, "daemon.info", Empty, DaemonInfo, ReadOnly;
    /// Replace the running daemon with a new executable without a network
    /// change: the new process takes over the listening ports, the TUN
    /// interface, the control socket and the system network settings, and
    /// admits every new connection; this process finishes its own
    /// connections and exits. Answers once the new process admits
    /// connections; fails, leaving this process as it was, when the new one
    /// is not ready in time or its handover version differs. Only on the
    /// local control socket.
    DaemonUpgrade, "daemon.upgrade", UpgradeRequest, UpgradeResult, Destructive;
    /// Install a verified Linux release or a macOS service kernel from an
    /// authenticated app bundle. Only on the local control socket.
    DaemonUpdate, "daemon.update", UpdateRequest, UpdateResult, Destructive;
    /// Install the verified Windows package through this machine's system service.
    UpdateInstall, "update.install", Empty, Empty, Destructive;
    /// Read this device's software update status.
    UpdateStatus, "update.status", Empty, AppUpdate, ReadOnly;
    /// Check for a signed release now, locally only.
    UpdateCheck, "update.check", Empty, AppUpdate, ModifyState;
    /// Start or resume the verified release download, locally only.
    UpdateDownload, "update.download", Empty, AppUpdate, ModifyState;
    /// Copy the ready package into a local regular file and verify its bytes.
    UpdateTake, "update.take", AppUpdateTake, Empty, Destructive;
    /// Stop checking or downloading, keeping the partial file, locally only.
    UpdateCancel, "update.cancel", Empty, AppUpdate, ModifyState;
    /// Change automatic checks on this device, locally only.
    UpdateSet, "update.set", UpdateSettings, AppUpdate, ModifyState;
    /// Whether the daemon is on standby.
    StandbyGet, "standby.get", Empty, Standby, ReadOnly;
    /// Go on standby or resume: on standby every system change is undone,
    /// no inbound listens and no endpoint runs; resuming builds them again
    /// from the configuration and the device settings. The state is kept in
    /// the device settings.
    StandbySet, "standby.set", Standby, Standby, ModifyState;
    /// Get a generation's configuration, the configuration file layer and
    /// the temporary modifications stacked on it, in pages.
    ConfigGet, "config.get", ConfigQuery, ConfigPage, ReadOnly;
    /// List the retained generations and what each changed. `config.get`
    /// returns their content.
    ConfigHistory, "config.history", ProfileQuery, Vec<HistoryEntry>, ReadOnly;
    /// Get the configuration's JSON Schema (draft 2020-12, with
    /// descriptions in Chinese), the one `rivulet config schema` prints.
    ConfigSchema, "config.schema", Empty, Value, ReadOnly;
    /// Inspect the effective settings and their origins, in pages.
    ConfigFactsMethod, "config.facts", ConfigFactsQuery, ConfigFacts, ReadOnly;
    /// Preview a complete configuration or a patch.
    ConfigPlan, "config.plan", PlanRequest, Preview, ReadOnly;
    /// Apply a change to an expected generation.
    ConfigApply, "config.apply", Apply, Version, ModifyState;
    /// Reapply a historical configuration file layer.
    ConfigRollback, "config.rollback", Rollback, Version, ModifyState;
    /// Edit the configuration file with a patch, keeping its comments and
    /// layout, replace it atomically and apply it.
    ConfigWrite, "config.write", WritePatch, Version, ModifyState;
    /// List a device configuration profile.
    ProfileList, "profile.list", Empty, Vec<ProfileInfo>, ModifyState;
    /// Create a device configuration profile. Returns its name.
    ProfileCreate, "profile.create", NewProfile, CreatedProfile, ModifyState;
    /// Rename a device configuration profile.
    ProfileRename, "profile.rename", RenameProfile, Empty, ModifyState;
    /// Delete a device configuration profile.
    ProfileDelete, "profile.delete", ProfileName, Empty, ModifyState;
    /// Switch a device configuration profile.
    ProfileSwitch, "profile.switch", ProfileSelection, Version, ModifyState;
    /// Read a device configuration profile.
    ProfileRead, "profile.read", ProfileName, String, ModifyState;
    /// Write a device configuration profile.
    ProfileWrite, "profile.write", WriteProfile, Empty, ModifyState;
    /// Inspect the managed configuration source, if one is configured.
    ManagedStatusMethod, "managed.status", ProfileQuery, Option<ManagedStatus>, ReadOnly;
    /// Check for a managed configuration update immediately.
    ManagedUpdate, "managed.update", ProfileQuery, ManagedStatus, ModifyState;
    /// Write the provider sections into the local file and end management.
    ConfigTakeover, "config.takeover", Takeover, Version, ModifyState;
    /// Follow a provider whole again and drop the changes made since `config.takeover`.
    ConfigHandBack, "config.hand_back", HandBack, Version, ModifyState;
    /// Split a legacy profile into portable and device settings without applying it.
    ConfigConvert, "config.convert", rivulet_config::structure::ConvertRequest, rivulet_config::structure::Conversion, ReadOnly;
    /// Convert an external configuration and report its mappings without applying it.
    ConfigImport, "config.import", rivulet_config::import::Input, rivulet_config::import::Preview, ReadOnly;
    /// Add a temporary modification on top of the configuration file.
    OverlayAdd, "overlay.add", NewOverlay, OverlayAdded, ModifyState;
    /// List the temporary modifications in effect.
    OverlayList, "overlay.list", Empty, Vec<Overlay>, ReadOnly;
    /// Remove a temporary modification.
    OverlayRemove, "overlay.remove", RemoveOverlay, Version, ModifyState;
    /// Inspect current observations on live network paths.
    ObservationsList, "observations.list", Empty, Vec<PathObservation>, ReadOnly;
    /// Clear one observation and its evidence.
    ObservationsClear, "observations.clear", ObservationId, Empty, ModifyState;
    /// While the network has a captive portal, send all traffic direct for
    /// ten minutes, so a login page's resources on other hosts load: a
    /// temporary modification the engine removes early once the portal is
    /// gone. One already in effect is returned instead of adding another.
    /// Fails with `not_found` without a captive portal.
    CaptiveBypass, "captive.bypass", Empty, OverlayAdded, ModifyState;
    /// What coding agents and paired devices changed lately and can still be
    /// undone or looked up, the latest first. Requests whose `agent` member
    /// is true make these changes, and what comes with `link.change`. The `agent_changes` event sends the list again
    /// whenever it changes.
    AgentChangesMethod, "agent.changes", Empty, Vec<AgentChange>, ReadOnly;
    /// Put back what one entry of `agent.changes` says was changed:
    /// the configuration file as it was written, temporary modifications,
    /// device settings, mode and selections. What others changed stays.
    /// Fails with `generation_conflict` or `file_changed`, changing
    /// nothing, when undoing would overwrite someone else's later change.
    AgentUndo, "agent.undo", AgentChangeId, Version, ModifyState;
    /// The problems worth the user's attention that hold now, the most
    /// interrupting level first, then the latest first: a proxy node in
    /// use that stopped working, an automatic group whose members all
    /// fail. The `attention_*` events announce each change.
    AttentionList, "attention.list", Empty, Vec<AttentionItem>, ReadOnly;
    /// The kernel's conclusions that hold now: by default those of level
    /// `passing` and above, with `all` also the ones only recorded. The most
    /// important level first, then the latest first. The `conclusion_*`
    /// events announce each change.
    ConclusionsList, "conclusions.list", ConclusionsQuery, Vec<Conclusion>, ReadOnly;
    /// Inspect current runtime state.
    StateGet, "state.get", Empty, RuntimeState, ReadOnly;
    /// Select a group member.
    SelectorSelect, "selector.select", Selection, Empty, ModifyState;
    /// Measure the latency of outbounds now, through each one to the test
    /// URL. Answers once every test ended, with one result per outbound in
    /// request order; each result is also sent as a `latency_tested` event
    /// and kept as the outbound's last result. Unknown tags fail with
    /// `not_found` before anything is tested.
    OutboundsTest, "outbounds.test", LatencyTest, Vec<LatencyResult>, TestTraffic;
    /// Change the runtime mode.
    ModeSet, "mode.set", Mode, Empty, ModifyState;
    /// Read desired device capture and its current system status.
    DeviceGet, "device.get", Empty, DeviceSettings, ReadOnly;
    /// Atomically replace device settings against a known generation.
    DeviceSet, "device.set", DeviceUpdate, Version, ModifyState;
    /// Inspect the desired and actual device capture.
    CaptureGet, "capture.get", Empty, CaptureStatus, ReadOnly;
    /// Turn the system proxy or TUN capture on or off.
    CaptureSet, "capture.set", CaptureUpdate, CaptureStatus, ModifyState;
    /// List matching flows.
    FlowsList, "flows.list", FlowPage, FlowList, ReadOnly;
    /// Count the kept flows by origin and target.
    FlowsGroups, "flows.groups", FlowGroupsQuery, FlowGroups, ReadOnly;
    /// Close matching flows.
    FlowsClose, "flows.close", CloseFlows, Closed, Destructive;
    /// Explain a route using the engine's opaque explanation record. With
    /// `resolve` the request generates DNS queries, and
    /// [`Request::level`] reports `test_traffic`.
    RouteExplain, "route.explain", Explain, Value, ReadOnly;
    /// Count how often each route rule matched, and `route.final`.
    RouteHitsMethod, "route.hits", Empty, RouteHits, ReadOnly;
    /// Route the kept flows (active, recently closed and rejected) again
    /// with the route rules of a candidate configuration or patch, offline:
    /// nothing is resolved or sent, and a rule that needs a resolution the
    /// flow does not have counts its IP conditions as not holding. Lists
    /// the flows whose route would change.
    RoutePreviewMethod, "route.preview", PlanRequest, RoutePreview, ReadOnly;
    /// Resolve a domain using the active DNS policy, returning the engine's
    /// opaque explanation record: rules, servers, cache, group and answer.
    DnsQueryMethod, "dns.query", DnsQuery, Box<DnsExplanation>, TestTraffic;
    /// Diagnose capture, DNS, routing and reachability of a destination.
    DiagnoseRun, "diagnose.run", DiagnoseRequest, Box<Diagnosis>, TestTraffic;
    /// Read traffic and resource counters, in total and per outbound.
    StatsGet, "stats.get", StatsQuery, Stats, ReadOnly;
    /// Read traffic samples of a resolution, optionally within a time
    /// range: in total and per outbound.
    TrafficHistoryMethod, "traffic.history", TrafficQuery, TrafficHistory, ReadOnly;
    /// Read one minute with its retained per-flow traffic contributions.
    TrafficMinuteMethod, "traffic.minute", TrafficMinuteQuery, TrafficMinute, ReadOnly;
    /// Summarize the flows that ended in the last 15 minutes on a network
    /// (the current one by default) per registrable domain, outbound, address family
    /// and transport: quantiles of every stage, failures, and the
    /// usual times of each stage.
    InsightServicesMethod, "insight.services", InsightServicesQuery, InsightServices, ReadOnly;
    /// Fetch a site icon through the kernel for a recently observed domain.
    InsightIconMethod, "insight.icon", InsightIconQuery, InsightIcon, TestTraffic;
    /// The five-minute series of a domain, an outbound or both on a
    /// network, for up to 48 hours. Needs `service` or `outbound`.
    InsightHistoryMethod, "insight.history", InsightHistoryQuery, InsightHistory, ReadOnly;
    /// Export the aggregates as they are kept, a page at a time: what is
    /// in memory, the five-minute intervals of the last 48 hours and the
    /// reference. Includes registrable domains but no addresses or ports.
    InsightExportMethod, "insight.export", InsightExportQuery, InsightExport, ReadOnly;
    /// The occasional events of the last hour, kept in the state
    /// directory, oldest first: network changes, observations,
    /// memory reclaims, group switches, configuration changes and
    /// warnings. Holds the destinations and names the events carry.
    InsightTimelineMethod, "insight.timeline", InsightTimelineQuery, InsightTimeline, ReadOnly;
    /// Failure clusters, concurrent outcomes and retained session counts.
    InsightReviewMethod, "insight.review", InsightReviewQuery, InsightReview, ReadOnly;
    /// Compact incident evidence over seven days, without packet addresses.
    InsightIncidentsMethod, "insight.incidents", InsightIncidentsQuery, InsightIncidents, ReadOnly;
    /// What is inferred now from the last 15 minutes against the
    /// reference: aggregates slower or failing more than usual with their
    /// shared characteristics and preceding events from the timeline, and
    /// those that keep failing. Holds no addresses or full domain names.
    InsightFindingsMethod, "insight.findings", InsightFindingsQuery, InsightFindings, ReadOnly;
    /// The outbounds flows went through over the last 15 minutes and
    /// those open now, by the group the rules chose: flows and bytes,
    /// the round trip to the node and connecting against the reference,
    /// and what the findings put on each. Holds no addresses or names.
    InsightOutboundsMethod, "insight.outbounds", InsightOutboundsQuery, InsightOutbounds, ReadOnly;
    /// Each node's record over local days (7 by default, up to 35):
    /// attempts and successes of real flows and speed tests, the round
    /// trip to the node and connecting, the local hours it is slow at,
    /// and whether it has failed for a week; with an `exclude` step per
    /// subscription for the nodes that have. Holds no addresses.
    InsightNodesMethod, "insight.nodes", InsightNodesQuery, InsightNodes, ReadOnly;
    /// One node by local day and by local hour of the last 7 days, all
    /// networks together and each on its own. Holds no addresses.
    InsightNodeMethod, "insight.node", InsightNodeQuery, InsightNode, ReadOnly;
    /// The networks with traffic over a period (7 days by default, up to
    /// 35) side by side: flows, bytes, connecting directly, failures
    /// through nodes, the same nodes' round trips compared with the other
    /// networks, and what that says about the network. Holds no names.
    InsightNetworksMethod, "insight.networks", InsightNetworksQuery, InsightNetworks, ReadOnly;
    /// Flows by the app that opened them over a period (24 hours by
    /// default, up to 35 days): flows, failures by stage and bytes, most
    /// bytes first, with those whose app was not found, and the apps
    /// failing clearly more than the others. Not on iOS. Holds no paths.
    InsightAppsMethod, "insight.apps", InsightAppsQuery, InsightApps, ReadOnly;
    /// Flows by who opened them over a period (24 hours by default, up to
    /// 35 days): apps, system processes, other devices and the kernel's
    /// own purposes, each with flows, failures by stage and bytes, most
    /// bytes first, and the networks it fails clearly more on. Not on
    /// iOS. Holds no paths.
    InsightOriginsMethod, "insight.origins", InsightOriginsQuery, InsightOrigins, ReadOnly;
    /// Flows by where they went over a period (24 hours by default, up to
    /// 35 days): sites, local networks, tailnet peers and addresses, with
    /// flows, failures by stage and bytes, most bytes first; for one
    /// target, by outbound with the stage that belongs to the target.
    InsightTargetsMethod, "insight.targets", InsightTargetsQuery, InsightTargets, ReadOnly;
    /// A period at a glance: bytes by bar and outbound, how many flows,
    /// sites, apps and outbounds, the time to the router, and since when
    /// flows are kept one by one. 24 hours by default, up to 35 days.
    InsightOverviewMethod, "insight.overview", InsightOverviewQuery, InsightOverview, ReadOnly;
    /// Problems over the last 35 days, the running ones first: what each
    /// happened to, from when to when, where it lay, the numbers then
    /// against the usual ones, the sites and apps in it. Things with the
    /// same cause are one problem.
    InsightProblemsMethod, "insight.problems", InsightProblemsQuery, InsightProblems, ReadOnly;
    /// One problem with its curve and whether its flows are still kept.
    /// Unknown numbers fail with `not_found`.
    InsightProblemMethod, "insight.problem", InsightProblemQuery, InsightProblemDetail, ReadOnly;
    /// Sites over a period (24 hours by default, up to 35 days), a
    /// service's domains as one: flows, bytes, the response time against
    /// the usual one, and how each is doing now.
    InsightSitesMethod, "insight.sites", InsightSitesQuery, InsightSites, ReadOnly;
    /// One site over a period: the way to it in parts, and the same
    /// through each outbound it could go through. Measures nothing; what
    /// has too few samples can be tested with `outbounds.test`.
    InsightSiteMethod, "insight.site", InsightSiteQuery, InsightSiteDetail, ReadOnly;
    /// Outbounds over a period (24 hours by default, up to 35 days):
    /// flows, bytes, the round trip to the node against the usual one, and
    /// for one outbound its curve.
    InsightOutboundUsageMethod, "insight.outbound_usage", InsightOutboundUsageQuery, InsightOutboundUsage, ReadOnly;
    /// A diagnostic report of a period as lines of JSON, a page at a
    /// time, with private values kept or replaced by codes by category.
    InsightReportMethod, "insight.report", InsightReportQuery, InsightReport, ReadOnly;
    /// The networks the daemon remembers, with their display names: the
    /// current one first, then by when the device was last on them. A
    /// network is remembered while it has a name the user gave, and
    /// otherwise for 90 days after the last visit.
    NetworkList, "network.list", Empty, Vec<NetworkIdentity>, ReadOnly;
    /// Name a network, or drop the name (empty or `null`); kept in the
    /// state directory, by the network's identifier. Answers with the
    /// network. Unknown networks fail with `not_found`. Sends
    /// `network_named` when its display name changes.
    NetworkSetName, "network.set_name", NetworkNaming, NetworkIdentity, ModifyState;
    /// Report the Wi-Fi name an app read for the current network, where the
    /// daemon cannot read it itself (macOS, Android); `null` when it cannot
    /// any more. Only for display: the identifier stays the same. Fails
    /// with `invalid_params` unless the network is the current one and
    /// Wi-Fi. Answers with the network; sends `network_named` when its
    /// display name changes.
    NetworkReportWifiName, "network.report_wifi_name", WifiNameReport, NetworkIdentity, ModifyState;
    /// Read the most recent log entries, optionally from a level up.
    LogsRead, "logs.read", LogQuery, LogList, ReadOnly;
    /// Change the least severe level kept in the log, until the next change
    /// or restart.
    LogsSetLevel, "logs.set_level", SetLogLevel, LogLevelChange, ModifyState;
    /// Subscribe to future notifications on this connection.
    EventsSubscribe, "events.subscribe", Subscribe, Empty, ReadOnly;
    /// Report the state of Tailscale endpoints: login, this node and its
    /// peers. Unknown tags fail with `not_found`.
    TailscaleStatusMethod, "tailscale.status", TailscaleQuery, Vec<TailscaleStatus>, ReadOnly;
    /// Make a Tailscale endpoint log in now: retry at once if it is waiting
    /// after a failure, and start a login that needs approval if it has no
    /// usable node key. Answers once the endpoint is running or has a login
    /// URL (at most about 10 seconds), with its state.
    TailscaleLoginMethod, "tailscale.login", TailscaleLogin, TailscaleStatus, ModifyState;
    /// Ping a device of the tailnet once through a Tailscale endpoint
    /// (disco, TSMP, ICMP or peerAPI). Fails with `invalid_params` when no
    /// peer has that name or it does not answer within 10 seconds.
    TailscalePingMethod, "tailscale.ping", TailscalePing, TailscalePingResult, TestTraffic;
    /// Choose a Tailscale endpoint's exit node, or none (`off`), over its
    /// `exit_node` setting, or drop that choice (`node: null`). The choice is kept
    /// across restarts and configuration changes until dropped. Answers with
    /// the endpoint's state.
    TailscaleSetExitNodeMethod, "tailscale.set_exit_node", TailscaleSetExitNode, TailscaleStatus, ModifyState;
    /// List the received files waiting in Tailscale endpoints' inboxes
    /// (Taildrop), by endpoint and name. Unknown tags fail with
    /// `not_found`.
    TailscaleFileList, "tailscale.file.list", TaildropQuery, Vec<TaildropFile>, ReadOnly;
    /// Take a waiting file: copy it into the file the client passed with
    /// the request on the local socket (opened for writing with the
    /// client's own identity), then remove it from the inbox. Answers once
    /// copied. Not available over HTTP.
    TailscaleFileTake, "tailscale.file.take", TaildropTake, TaildropTaken, Destructive;
    /// Remove a waiting file.
    TailscaleFileDelete, "tailscale.file.delete", TaildropDelete, Empty, Destructive;
    /// Start sending the file the client passed with the request on the
    /// local socket (opened for reading with the client's own identity) to
    /// a device of the tailnet. Answers at once with the transfer's
    /// identifier; `taildrop_sending` events follow it. Not available over
    /// HTTP.
    TailscaleFileSend, "tailscale.file.send", TaildropSend, TaildropSendStarted, Destructive;
    /// Cancel an outgoing transfer.
    TailscaleFileCancel, "tailscale.file.cancel", TaildropCancel, Empty, Destructive;
    /// List every rule set: where it comes from, its entries and, for
    /// remote ones, the last and next update check.
    RuleSetList, "rule_set.list", Empty, Vec<RuleSetStatus>, ReadOnly;
    /// Update rule sets now: download the remote ones (conditionally) and
    /// re-read the local ones. Answers when done, with their state;
    /// a failed download is reported in its `result`, not as an error.
    RuleSetUpdateMethod, "rule_set.update", RuleSetUpdate, Vec<RuleSetStatus>, ModifyState;
    /// Find the entries of the loaded rule sets that a domain or an IP
    /// address matches.
    RuleSetMatchMethod, "rule_set.match", RuleSetMatchRequest, RuleSetMatch, ReadOnly;
    /// List node subscriptions and their update state.
    SubscriptionList, "subscription.list", ProfileQuery, Vec<SubscriptionStatus>, ReadOnly;
    /// Download or re-read one node subscription now.
    SubscriptionUpdateMethod, "subscription.update", SubscriptionUpdate, SubscriptionStatus, ModifyState;
    /// Parse a pasted node list without changing the configuration.
    SubscriptionParseMethod, "subscription.parse", SubscriptionParse, SubscriptionImport, ReadOnly;
    /// Preview processing steps on the last loaded content of a node subscription,
    /// without refreshing it or changing the configuration.
    SubscriptionPreviewMethod, "subscription.preview", SubscriptionPreview, SubscriptionPreviewResult, ReadOnly;
    /// The registrable domains of names by the public suffix list the
    /// kernel carries, for widening a rule from a host to its site.
    DomainRegistrable, "domain.registrable", RegistrableRequest, Vec<Registrable>, ReadOnly;

    /// The devices this one is paired with, how each stands, and the
    /// pairing code made last without its secret. `link_changed` sends it
    /// again whenever it changes.
    LinkStatusMethod, "link.status", Empty, LinkStatus, ReadOnly;
    /// Make a pairing code for one device to scan, replacing the last one,
    /// and listen for it. It holds for one device and a few minutes, and
    /// five wrong ones withdraw it. A device that pairs to follow a
    /// configuration can read this one's configurations from then on, with
    /// their passwords; `pairing.follow` of `link.status` says so. Not on
    /// phones, and only on the local control socket.
    LinkPairMethod, "link.pair", LinkPair, LinkCode, Destructive;
    /// Withdraw the pairing code. Only on the local control socket.
    LinkCancelPairing, "link.cancel_pairing", Empty, Empty, ModifyState;
    /// Pair with the device whose code was scanned. Answers once both have
    /// recorded the other. Only on the local control socket.
    LinkJoinMethod, "link.join", LinkJoin, LinkJoined, Destructive;
    /// Give a paired device another name on this one. Only on the local
    /// control socket.
    LinkRenameMethod, "link.rename", LinkRename, LinkedDevice, ModifyState;
    /// Remove a paired device: it is disconnected at once and refused from
    /// then on. What follows it keeps its last version. Only on the local
    /// control socket.
    LinkRemove, "link.remove", LinkTarget, Empty, Destructive;
    /// Let a paired device look at this one, and no more than that, until
    /// `link.disallow`. Answers with the device. That this device may look
    /// at it is for it to say.
    /// Only on the local control socket.
    LinkAllow, "link.allow", LinkTarget, LinkedDevice, Destructive;
    /// Let a paired device look at this one and also choose nodes, change
    /// the route rules and switch between the configurations here, until
    /// `link.allow` or `link.disallow`. Answers with the device. Only on the
    /// local control socket.
    LinkAllowManage, "link.allow_manage", LinkTarget, LinkedDevice, Destructive;
    /// Stop letting a paired device look at this one, at once: what it is
    /// being answered ends too. Only on the local control socket.
    LinkDisallow, "link.disallow", LinkTarget, LinkedDevice, ModifyState;
    /// Let a guest read this device's configurations, with their passwords,
    /// to follow one. Answers with the device. Only on the local control
    /// socket.
    LinkAllowFollow, "link.allow_follow", LinkTarget, LinkedDevice, Destructive;
    /// Stop letting a guest read this device's configurations. What it
    /// follows stays there as it is now. Only on the local control socket.
    LinkDisallowFollow, "link.disallow_follow", LinkTarget, LinkedDevice, ModifyState;
    /// Call a read-only method on a paired device that lets this one look
    /// at it, and answer with its result. Passwords, keys and subscription
    /// addresses are hidden there, before they are sent. Fails with
    /// `forbidden` when the method is not read-only or the device does not
    /// allow it, and with `unreachable` when it cannot be reached; the
    /// reason says which. A host is connected to for this; one that dials
    /// this device has to be connected.
    LinkQueryMethod, "link.query", LinkQuery, Value, ReadOnly;
    /// Change something on a paired device that lets this one manage it:
    /// `selector.select`, `profile.switch`, `overlay.add`, `overlay.remove`
    /// and `config.write` of route rules alone, and `agent.undo` of what
    /// this device did last. Answers with the method's result once the
    /// change is in effect there and the two devices reached each other
    /// anew with it; without that the other device takes it back. Fails
    /// with `forbidden` when it is something else or not allowed, with
    /// `generation_conflict` when somebody changed something there since,
    /// and with the reasons `link.change_taken_back` and
    /// `link.change_unknown`, which tell what became of it.
    LinkChangeMethod, "link.change", LinkChange, Value, ModifyState;
    /// Ask a host for its configurations, to choose one to follow.
    LinkProfiles, "link.profiles", LinkTarget, Vec<LinkProfile>, ModifyState;
    /// Follow a configuration of a host: download it, check it and add it
    /// as a new configuration here. Fails, adding nothing, when it cannot
    /// be used here. Everything in the host's configuration file is
    /// followed, with the files it names; nothing of the host's device
    /// settings is. Nodes and subscriptions added here stay here.
    FollowStartMethod, "follow.start", FollowStart, FollowStatus, ModifyState;
    /// How following is going for the configuration in use; `null` when it
    /// follows none. `follow_changed` sends it again whenever it changes.
    FollowStatusMethod, "follow.status", Empty, Option<FollowStatus>, ReadOnly;
    /// Ask the host for a newer version of the configuration in use now.
    /// Answers when done; that the host cannot be reached or its version
    /// used is in the answer, not an error.
    FollowUpdate, "follow.update", Empty, FollowStatus, ModifyState;
    /// Stop following: the named configuration becomes an ordinary one with
    /// the content it has now, additions included.
    FollowStop, "follow.stop", ProfileName, Empty, ModifyState;
}

impl Request {
    /// Where a request that carries a file takes the descriptor passed with
    /// it; `None` for the others.
    pub(crate) fn file_slot(&mut self) -> Option<&mut PassedFile> {
        match self {
            Self::UpdateTake(take) => Some(&mut take.file),
            Self::TailscaleFileTake(take) => Some(&mut take.file),
            Self::TailscaleFileSend(send) => Some(&mut send.file),
            _ => None,
        }
    }

    /// Operation level of this request: its method's level, except that a
    /// resolving route explanation or a URL import generates test traffic,
    /// and that previewing a change is for those who may make it: it reads
    /// the files the change names.
    pub fn level(&self) -> OperationLevel {
        match self {
            Self::RouteExplain(explain) if explain.resolve => OperationLevel::TestTraffic,
            Self::ConfigImport(rivulet_config::import::Input::Url { .. }) => {
                OperationLevel::TestTraffic
            }
            Self::ConfigPlan(plan) | Self::RoutePreviewMethod(plan) if !plan.input.is_empty() => {
                OperationLevel::ModifyState
            }
            other => other.method_level(),
        }
    }
}
