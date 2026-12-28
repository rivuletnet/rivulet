//! Structured reasons sent alongside human-readable control messages.
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Localizable details accompanying an existing message, error or reason field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Reason {
    /// Stable dotted identifier.
    pub code: ReasonCode,
    /// Named substitution values. Empty if the code takes no parameters.
    #[schemars(schema_with = "params_schema")]
    pub params: BTreeMap<String, Value>,
}

/// Schema for the string-keyed substitution values, shared with JSON-RPC errors.
pub fn params_schema(_: &mut SchemaGenerator) -> Schema {
    json_schema!({"type": "object", "additionalProperties": {}})
}

macro_rules! reasons {
    ($( $variant:ident, $constructor:ident($($key:ident: $ty:ty),*) => $wire:literal; )*) => {
        /// Stable control API reason codes. New values may be added.
        #[derive(Clone, Debug, PartialEq, Eq, JsonSchema)]
        pub enum ReasonCode {
            $(
                #[doc = $wire]
                #[schemars(rename = $wire)]
                $variant,
            )*
            /// A newer daemon sent an identifier this version does not know.
            #[schemars(skip)]
            Unknown(String),
        }

        impl ReasonCode {
            /// The stable wire identifier.
            pub fn as_str(&self) -> &str {
                match self { $(Self::$variant => $wire,)* Self::Unknown(code) => code }
            }
        }
        impl Serialize for ReasonCode {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for ReasonCode {
            fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let code = String::deserialize(deserializer)?;
                Ok(match code.as_str() {
                    $($wire => Self::$variant,)*
                    _ => Self::Unknown(code),
                })
            }
        }

        impl Reason {
            $(
                #[doc = concat!("Creates details for `", $wire, "`.")]
                pub fn $constructor($($key: $ty),*) -> Self {
                    Self {
                        code: ReasonCode::$variant,
                        params: BTreeMap::from([$(
                            (stringify!($key).into(), serde_json::json!($key)),
                        )*]),
                    }
                }
            )*
        }

        /// Every code with the names of its params. The clients' phrases may
        /// fill only these (doccheck's `text` test).
        pub const REASON_PARAMS: &[(&str, &[&str])] =
            &[$( ($wire, &[$(stringify!($key)),*]), )*];

        #[cfg(test)]
        pub(crate) fn examples() -> Vec<(&'static str, Reason)> {
            vec![$( ($wire, Reason::$constructor($(<$ty>::default()),*)), )*]
        }
    };
}

reasons! {
    SocketDefunct, socket_defunct(role: String) => "socket.defunct";
    RpcParse, rpc_parse() => "rpc.parse";
    RpcInvalidRequest, rpc_invalid_request() => "rpc.invalid_request";
    RpcMethodNotFound, rpc_method_not_found() => "rpc.method_not_found";
    RpcInvalidParams, rpc_invalid_params() => "rpc.invalid_params";
    RpcInternal, rpc_internal() => "rpc.internal";
    RpcInvalidConfig, rpc_invalid_config() => "rpc.invalid_config";
    RpcGenerationConflict, rpc_generation_conflict(current_generation: u64) => "rpc.generation_conflict";
    RpcNotFound, rpc_not_found() => "rpc.not_found";
    RpcUnsupported, rpc_unsupported() => "rpc.unsupported";
    RpcMessageTooLarge, rpc_message_too_large() => "rpc.message_too_large";
    RpcFileChanged, rpc_file_changed() => "rpc.file_changed";
    RpcForbidden, rpc_forbidden() => "rpc.forbidden";
    RpcUnreachable, rpc_unreachable() => "rpc.unreachable";
    ServicePermissionDenied, service_permission_denied() => "service.permission_denied";
    ServiceNotInstalled, service_not_installed() => "service.not_installed";
    ServiceAppManaged, service_app_managed(label: String) => "service.app_managed";
    ServiceInstallFailed, service_install_failed() => "service.install_failed";
    ServiceUninstallFailed, service_uninstall_failed() => "service.uninstall_failed";
    ServiceStatusFailed, service_status_failed() => "service.status_failed";
    ServiceUpgradeUnsupported, service_upgrade_unsupported() => "service.upgrade_unsupported";
    ServiceUnreachable, service_unreachable(socket: String) => "service.unreachable";
    ServiceUpgradeBusy, service_upgrade_busy() => "service.upgrade_busy";
    ServiceUpgradeFailed, service_upgrade_failed(stage: String) => "service.upgrade_failed";
    ServiceHandoverIncompatible, service_handover_incompatible(running: String, new: String, running_handover_version: u32, new_handover_version: u32) => "service.handover_incompatible";
    ServiceUpdateUnsupported, service_update_unsupported() => "service.update_unsupported";
    ServiceUpdateSource, service_update_source(path: String) => "service.update_source";
    ServiceUpdateSignature, service_update_signature(team: String) => "service.update_signature";
    ProfileInvalidName, profile_invalid_name(name: String) => "profile.invalid_name";
    ProfileExists, profile_exists(name: String) => "profile.exists";
    ProfileCurrent, profile_current(name: String) => "profile.current";
    ConfigTunAddress, config_tun_address(route_table_visible: bool) => "config.tun_address";
    ConfigTunInventoryFailed, config_tun_inventory_failed(error: String) => "config.tun_inventory_failed";
    ConfigTunRestartRequired, config_tun_restart_required(interface: String) => "config.tun_restart_required";
    ConfigTunAddressConflict, config_tun_address_conflict(overlap: Vec<String>) => "config.tun_address_conflict";
    ConfigKernelNode, config_kernel_node_route() => "config.kernel_node_route";
    ConfigKernelPeer, config_kernel_peer_udp() => "config.kernel_peer_udp";
    ConfigKernelRequest, config_kernel_request_route() => "config.kernel_request_route";
    ConfigKernelRequestBlocked, config_kernel_request_blocked(policy: String) => "config.kernel_request_blocked";
    RouteFamilyUnavailable, route_family_unavailable(observation: u64, action: String) => "route.family_unavailable";
    RoutePrefixReplayed, route_prefix_replayed() => "route.prefix_replayed";
    RouteSuspectDns, route_suspect_dns(observation: u64, name: String) => "route.suspect_dns";
    RouteQuicUnreachable, route_quic_unreachable(observation: u64) => "route.quic_unreachable";
    RouteMtuClamped, route_mtu_clamped(observation: Option<u64>) => "route.mtu_clamped";
    RouteCaptivePortal, route_captive_portal(observation: Option<u64>, host: String) => "route.captive_portal";
    KernelDirectRetry, kernel_direct_retry(cause: String) => "kernel.direct_retry";
    KernelPolicyDenied, kernel_policy_denied(policy: String) => "kernel.policy_denied";
    ConfigBuiltinOutbound, config_builtin_outbound() => "config.builtin_outbound";
    ConfigTailnetRoute, config_tailnet_route(endpoint: String, map_source: String, first_rules: Vec<String>) => "config.tailnet_route";
    ConfigTailnetDns, config_tailnet_dns(endpoint: String, map_source: String, first_rules: Vec<String>) => "config.tailnet_dns";
    ConfigTailnetUnavailable, config_tailnet_unavailable(endpoint:String, map_source:String) => "config.tailnet_unavailable";
    ConfigLanDirect, config_lan_direct(first_rules: Vec<String>) => "config.lan_direct";
    ConfigLanResolver, config_lan_resolver(first_rules: Vec<String>) => "config.lan_resolver";
    ConfigNodeDomainResolution, config_node_domain_resolution() => "config.node_domain_resolution";
    ConfigFakeipRange, config_fakeip_range() => "config.fakeip_range";
    ConfigFakeipConflict, config_fakeip_conflict(overlap: Vec<String>) => "config.fakeip_conflict";
    DnsFakeipRangeChanged, dns_fakeip_range_changed(ranges: Vec<String>) => "dns.fakeip_range_changed";
    DnsExitStarted, dns_exit_started() => "dns.exit_started";
    DnsExitEnded, dns_exit_ended() => "dns.exit_ended";
    ConfigDnsNegativeConfirmation, config_dns_negative_confirmation() => "config.dns_negative_confirmation";
    DnsAuthoritativeNxdomain, dns_authoritative_nxdomain(outbound: String, authority: String) => "dns.authoritative_nxdomain";
    ConfigDnsApplicationSignals, config_dns_application_signals() => "config.dns_application_signals";
    ConfigDnsDirect, config_dns_direct() => "config.dns_direct";
    ConfigDnsProxy, config_dns_proxy() => "config.dns_proxy";
    ConfigDnsIpRule, config_dns_ip_rule() => "config.dns_ip_rule";
    ConfigDnsBlock, config_dns_block() => "config.dns_block";
    ConfigDefault, config_default() => "config.default";
    ConfigFromInputs, config_from_inputs(operation: String) => "config.from_inputs";
    ConfigFirstMember, config_first_member() => "config.first_member";
    ConfigMemberMissing, config_member_missing(member: String) => "config.member_missing";
    ConfigDeviceIdentityMissing, config_device_identity_missing(fields: Vec<String>) => "config.device_identity_missing";
    DnsSystemResolverUnavailable, dns_system_resolver_unavailable(cause: String) => "dns.system_resolver_unavailable";
    DnsSystemResolverSelfAnswer, dns_system_resolver_self_answer() => "dns.system_resolver_self_answer";
    ConfigDeviceUnsupported, config_device_unsupported(platform: String) => "config.device_unsupported";
    DnsRuleSelected, dns_rule_selected(rule: usize) => "dns.rule_selected";
    DnsFactSelected, dns_fact_selected(key: String) => "dns.fact_selected";
    DnsHostsAnswer, dns_hosts_answer() => "dns.hosts_answer";
    ConfigInvalidValue, config_invalid_value(path: String, line: usize, column: usize) => "config.invalid_value";
    ConfigSyntax, config_syntax(line: usize, column: usize) => "config.syntax";
    ConfigUnknownField, config_unknown_field(path: String, line: usize, column: usize) => "config.unknown_field";
    ConfigMissingField, config_missing_field(path: String, line: usize, column: usize) => "config.missing_field";
    ConfigUnknownReference, config_unknown_reference(path: String, line: usize, column: usize) => "config.unknown_reference";
    ConfigDuplicate, config_duplicate(path: String, line: usize, column: usize) => "config.duplicate";
    FlowCompleted, flow_completed() => "flow.completed";
    FlowNoAnswer, flow_no_answer() => "flow.no_answer";
    FlowGivenUp, flow_given_up() => "flow.given_up";
    FlowIdleTimeout, flow_idle_timeout() => "flow.idle_timeout";
    FlowClosed, flow_closed() => "flow.closed";
    FlowReload, flow_reload() => "flow.reload";
    FlowSelectorChanged, flow_selector_changed() => "flow.selector_changed";
    FlowShutdown, flow_shutdown() => "flow.shutdown";
    FlowFailed, flow_failed() => "flow.failed";
    FlowRelayFailed, flow_relay_failed(side: String, peer: String, io_kind: String) => "flow.relay_failed";
    OutboundConnectRefused, outbound_connect_refused() => "outbound.connect_refused";
    OutboundTimeout, outbound_timeout() => "outbound.timeout";
    OutboundDnsFailed, outbound_dns_failed() => "outbound.dns_failed";
    OutboundRejected, outbound_rejected() => "outbound.rejected";
    OutboundDropped, outbound_dropped() => "outbound.dropped";
    OutboundCertificate, outbound_certificate() => "outbound.certificate";
    OutboundAuth, outbound_auth() => "outbound.auth";
    OutboundProtocol, outbound_protocol() => "outbound.protocol";
    OutboundUnsupported, outbound_unsupported() => "outbound.unsupported";
    OutboundCancelled, outbound_cancelled() => "outbound.cancelled";
    OutboundIo, outbound_io() => "outbound.io";
    OutboundFailed, outbound_failed() => "outbound.failed";
    RouteRuleRejected, route_rule_rejected(rule: Option<usize>, rule_name: Option<String>) => "route.rule_rejected";
    RouteFakeipUnmapped, route_fakeip_unmapped() => "route.fakeip_unmapped";
    RouteFakeipExpired, route_fakeip_expired() => "route.fakeip_expired";
    RouteNoRoute, route_no_route() => "route.no_route";
    RouteFlowLimit, route_flow_limit(limit: usize) => "route.flow_limit";
    RouteBlocked, route_blocked(outbound: String) => "route.blocked";
    RouteUnsupported, route_unsupported(network: String) => "route.unsupported";
    RouteOutboundUnavailable, route_outbound_unavailable(outbound: String) => "route.outbound_unavailable";
    DnsTimeout, dns_timeout(timeout_ms: u64) => "dns.timeout";
    DnsFailed, dns_failed() => "dns.failed";
    DnsNoAddresses, dns_no_addresses() => "dns.no_addresses";
    DnsNoServer, dns_no_server() => "dns.no_server";
    DnsRejected, dns_rejected(method: String) => "dns.rejected";
    DnsBlocked, dns_blocked(server: String) => "dns.blocked";
    DnsResponseError, dns_response_error(rcode: String) => "dns.response_error";
    DiagnoseIpTarget, diagnose_ip_target() => "diagnose.ip_target";
    DiagnoseNoProbeOutbound, diagnose_no_probe_outbound() => "diagnose.no_probe_outbound";
    DiagnoseConnectNode, diagnose_connect_node() => "diagnose.connect_node";
    DiagnoseConnectTarget, diagnose_connect_target() => "diagnose.connect_target";
    DiagnoseHandshake, diagnose_handshake() => "diagnose.handshake";
    DiagnoseProbeTimeout, diagnose_probe_timeout(stage: String, timeout_ms: u64) => "diagnose.probe_timeout";
    DiagnoseRouteDnsNoAddresses, diagnose_route_dns_no_addresses() => "diagnose.route_dns_no_addresses";
    DiagnoseSyntheticRoute, diagnose_synthetic_route() => "diagnose.synthetic_route";
    DiagnoseCaptureUnconfirmed, diagnose_capture_unconfirmed() => "diagnose.capture_unconfirmed";
    DiagnoseOutboundResolution, diagnose_outbound_resolution() => "diagnose.outbound_resolution";
    DiagnoseProxyStreamUnconfirmed, diagnose_proxy_stream_unconfirmed() => "diagnose.proxy_stream_unconfirmed";
    DiagnoseRouteContextUnavailable, diagnose_route_context_unavailable() => "diagnose.route_context_unavailable";
    CaptureReadFailed, capture_read_failed() => "capture.read_failed";
    CaptureProxyReadFailed, capture_proxy_read_failed() => "capture.proxy_read_failed";
    CaptureDnsWakeIntact, capture_dns_wake_intact() => "capture.dns_wake_intact";
    CaptureDnsWakeRestored, capture_dns_wake_restored() => "capture.dns_wake_restored";
    CaptureDnsWakeExternal, capture_dns_wake_external(scopes: BTreeMap<String, Vec<String>>) => "capture.dns_wake_external";
    CaptureDnsWakeUnverified, capture_dns_wake_unverified(error: String) => "capture.dns_wake_unverified";
    TailscaleWakeVerified, tailscale_wake_verified(region: i32, elapsed_ms: u64) => "tailscale.wake_verified";
    TailscaleWakeReconnected, tailscale_wake_reconnected(region: i32, elapsed_ms: u64) => "tailscale.wake_reconnected";
    TailscaleWakeUnverified, tailscale_wake_unverified(region: i32) => "tailscale.wake_unverified";
    TailscalePeerOffline, tailscale_peer_offline(device: String, last_seen_ms: Option<u64>) => "tailscale.peer_offline";
    CaptureRoutesUnreported, capture_routes_unreported() => "capture.routes_unreported";
    CaptureRoutesReadFailed, capture_routes_read_failed(interface: String) => "capture.routes_read_failed";
    CaptureTunIncomplete, capture_tun_incomplete(interface: String) => "capture.tun_incomplete";
    CaptureNoTun, capture_no_tun() => "capture.no_tun";
    CaptureProxyUnsupported, capture_proxy_unsupported() => "capture.proxy_unsupported";
    CaptureNoPrimaryService, capture_no_primary_service() => "capture.no_primary_service";
    CaptureProxyMismatch, capture_proxy_mismatch() => "capture.proxy_mismatch";
    CaptureStillActive, capture_still_active() => "capture.still_active";
    CaptureExternalChange, capture_external_change() => "capture.external_change";
    CaptureChanged, capture_changed() => "capture.changed";
    BlockNeedsService, block_needs_service() => "block.needs_service";
    BlockFailed, block_failed(error: String) => "block.failed";
    BlockNotStarted, block_not_started() => "block.not_started";
    BlockTunDown, block_tun_down() => "block.tun_down";
    BlockDaemonDown, block_daemon_down(lift: String) => "block.daemon_down";
    SubscriptionUnsupportedType, subscription_unsupported_type(protocol: Option<String>) => "subscription.unsupported_type";
    SubscriptionInvalidField, subscription_invalid_field(field: Option<String>) => "subscription.invalid_field";
    SubscriptionUnsupportedOption, subscription_unsupported_option(option: Option<String>) => "subscription.unsupported_option";
    SubscriptionInvalidContent, subscription_invalid_content() => "subscription.invalid_content";
    ImportInvalidContent, import_invalid_content() => "import.invalid_content";
    ImportDownload, import_download() => "import.download";
    ImportEmpty, import_empty() => "import.empty";
    ImportNotText, import_not_text() => "import.not_text";
    ImportWebPage, import_web_page() => "import.web_page";
    ImportSyntax, import_syntax(line: usize) => "import.syntax";
    ImportNoNodes, import_no_nodes() => "import.no_nodes";
    ImportNoUsableNodes, import_no_usable_nodes(count: usize) => "import.no_usable_nodes";
    ImportUnfit, import_unfit(path: String) => "import.unfit";
    ImportInvalidUrl, import_invalid_url() => "import.invalid_url";
    ImportInvalidUserAgent, import_invalid_user_agent() => "import.invalid_user_agent";
    ImportUnsupported, import_unsupported(kind: String, location: String) => "import.unsupported";
    ImportInvalidItem, import_invalid_item(kind: String, location: String) => "import.invalid_item";
    ImportDuplicate, import_duplicate(kind: String, location: String) => "import.duplicate";
    ImportUnavailable, import_unavailable(kind: String, location: String) => "import.unavailable";
    ImportCycle, import_cycle(kind: String, location: String) => "import.cycle";
    ImportUnreachable, import_unreachable(kind: String, location: String) => "import.unreachable";
    ImportNameTaken, import_name_taken(name: String) => "import.name_taken";
    ImportBlocked, import_blocked(kind: String, location: String) => "import.blocked";
    ImportNoCatchAll, import_no_catch_all(kind: String, location: String) => "import.no_catch_all";
    ImportGeoUnavailable, import_geo_unavailable(kind: String, location: String) => "import.geo_unavailable";
    DownloadTimeout, download_timeout(timeout_ms: u64) => "download.timeout";
    DownloadAddress, download_address() => "download.address";
    DownloadConnect, download_connect() => "download.connect";
    DownloadDns, download_dns() => "download.dns";
    DownloadTls, download_tls() => "download.tls";
    DownloadCertificate, download_certificate() => "download.certificate";
    DownloadHttp, download_http() => "download.http";
    DownloadStatus, download_status(status: u16) => "download.status";
    DownloadRefused, download_refused(status: u16) => "download.refused";
    DownloadNotFound, download_not_found(status: u16) => "download.not_found";
    DownloadBusy, download_busy(status: u16) => "download.busy";
    DownloadServerError, download_server_error(status: u16) => "download.server_error";
    DownloadRedirect, download_redirect() => "download.redirect";
    DownloadTooLarge, download_too_large(limit_bytes: usize) => "download.too_large";
    DownloadNoCachedContent, download_no_cached_content() => "download.no_cached_content";
    ResourceRead, resource_read() => "resource.read";
    ResourceCache, resource_cache() => "resource.cache";
    RuleSetInvalidContent, rule_set_invalid_content() => "rule_set.invalid_content";
    RuleSetTooLarge, rule_set_too_large(limit_bytes: usize) => "rule_set.too_large";
    RuleSetNotDownloaded, rule_set_not_downloaded() => "rule_set.not_downloaded";
    RuleSetNotLoaded, rule_set_not_loaded() => "rule_set.not_loaded";
    RuleSetFileChanged, rule_set_file_changed() => "rule_set.file_changed";
    ManagedInvalidContent, managed_invalid_content() => "managed.invalid_content";
    ManagedPreviousFailure, managed_previous_failure() => "managed.previous_failure";
    ManagedPending, managed_pending() => "managed.pending";
    LinkCodeInvalid, link_code_invalid() => "link.code_invalid";
    LinkCodeRefused, link_code_refused() => "link.code_refused";
    LinkCodeExpired, link_code_expired() => "link.code_expired";
    LinkCodeUsed, link_code_used() => "link.code_used";
    LinkCannotListen, link_cannot_listen(port: u16) => "link.cannot_listen";
    LinkHostUnreachable, link_host_unreachable(device: String) => "link.host_unreachable";
    LinkIdentityMismatch, link_identity_mismatch(device: String) => "link.identity_mismatch";
    LinkVersion, link_version(device: String) => "link.version";
    LinkRemoved, link_removed(device: String, role: String) => "link.removed";
    LinkAccessOff, link_access_off(device: String, platform: String, here: String) => "link.access_off";
    LinkNotConnected, link_not_connected(device: String, platform: String, last_seen_ms: Option<u64>, link_path: Option<String>) => "link.not_connected";
    LinkReadOnly, link_read_only(method: String) => "link.read_only";
    LinkDeviceStopped, link_device_stopped(device: String, platform: String, last_seen_ms: Option<u64>) => "link.device_stopped";
    LinkDeviceAsleep, link_device_asleep(device: String, last_seen_ms: Option<u64>) => "link.device_asleep";
    LinkDeviceLost, link_device_lost(device: String, platform: String, last_seen_ms: Option<u64>, link_path: Option<String>) => "link.device_lost";
    LinkOnlyThisDevice, link_only_this_device() => "link.only_this_device";
    LinkManageOff, link_manage_off(device: String, platform: String, here: String) => "link.manage_off";
    LinkRulesOnly, link_rules_only() => "link.rules_only";
    LinkHiddenValue, link_hidden_value() => "link.hidden_value";
    LinkDropsOverlay, link_drops_overlay(overlay: u64) => "link.drops_overlay";
    LinkMemberChanged, link_member_changed(group: String, member: String) => "link.member_changed";
    LinkNotLastChange, link_not_last_change() => "link.not_last_change";
    LinkChangeWaiting, link_change_waiting(by: String) => "link.change_waiting";
    LinkChangeLimit, link_change_limit(minutes: u64) => "link.change_limit";
    LinkChangeUnconfirmed, link_change_unconfirmed(device: String) => "link.change_unconfirmed";
    LinkChangeInterrupted, link_change_interrupted() => "link.change_interrupted";
    LinkChangeWithdrawn, link_change_withdrawn() => "link.change_withdrawn";
    LinkChangeKept, link_change_kept(device: String) => "link.change_kept";
    LinkChangeUnknown, link_change_unknown(device: String) => "link.change_unknown";
    FollowNotAllowed, follow_not_allowed(device: String, here: String) => "follow.not_allowed";
    ChangeUndone, change_undone() => "change.undone";
    FollowPending, follow_pending() => "follow.pending";
    FollowInvalid, follow_invalid(error: String) => "follow.invalid";
    FollowFileMissing, follow_file_missing(path: String) => "follow.file_missing";
    FollowFileTooLarge, follow_file_too_large(path: String, limit_bytes: u64) => "follow.file_too_large";
    FollowReadOnly, follow_read_only() => "follow.read_only";
    FollowProfileGone, follow_profile_gone(profile: String) => "follow.profile_gone";
    LatencyPreviousFailure, latency_previous_failure() => "latency.previous_failure";
    LatencyTimeout, latency_timeout(stage: String, timeout_ms: u64) => "latency.timeout";
    LatencyResolve, latency_resolve() => "latency.resolve";
    LatencyConnect, latency_connect() => "latency.connect";
    LatencyTls, latency_tls() => "latency.tls";
    LatencyHttp, latency_http() => "latency.http";
    LatencyStatus, latency_status(status: u16) => "latency.status";
    LatencyBlocked, latency_blocked() => "latency.blocked";
    OverlayRuleComment, overlay_rule_comment() => "overlay.rule_comment";
    RulesCommentedOut, rules_commented_out() => "rules.commented_out";
    RulesCommentBetween, rules_comment_between() => "rules.comment_between";
    RulesCommentShared, rules_comment_shared() => "rules.comment_shared";
    OverlayTargetMissing, overlay_target_missing() => "overlay.target_missing";
    OverlayStartFailed, overlay_start_failed() => "overlay.start_failed";
    OverlayInvalid, overlay_invalid() => "overlay.invalid";
    ComponentAdded, component_added() => "component.added";
    ComponentConfigChanged, component_config_changed() => "component.config_changed";
    ComponentDnsStrategyChanged, component_dns_strategy_changed() => "component.dns_strategy_changed";
    ComponentRuleSetChanged, component_rule_set_changed(rule_set: String) => "component.rule_set_changed";
    ComponentFileChanged, component_file_changed() => "component.file_changed";
    ComponentDependencyRebuilt, component_dependency_rebuilt(kind: String, tag: String) => "component.dependency_rebuilt";
    ConfigGroupUdpMember, config_group_udp_member(group: String, selected: Option<String>, member: Option<String>) => "config.group_udp_member";
    GroupNoUdpMember, group_no_udp_member(group: String, selected: Option<String>) => "group.no_udp_member";
    GroupProbe, group_probe() => "group.probe";
    GroupFailure, group_failure() => "group.failure";
    GroupRecovered, group_recovered() => "group.recovered";
    TailscaleFailed, tailscale_failed() => "tailscale.failed";
    TaildropFailed, taildrop_failed() => "taildrop.failed";
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::BTreeSet, fs, path::Path};

    #[test]
    fn reason_codes_match_the_schema() {
        let schema: Value =
            serde_json::from_str(include_str!("../../control/schema/control.json")).unwrap();
        let enum_values = schema["$defs"]["ReasonCode"]["oneOf"].as_array().unwrap();
        let published: BTreeSet<_> = enum_values
            .iter()
            .map(|variant| variant["const"].as_str().unwrap())
            .collect();

        let mut code_set = BTreeSet::new();
        for (code, reason) in examples() {
            assert!(
                code.split_once('.').is_some_and(|(domain, kind)| {
                    [domain, kind].into_iter().all(|part| {
                        !part.is_empty()
                            && part.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                    })
                }),
                "{code}"
            );
            assert!(code_set.insert(code), "duplicate code {code}");
            let encoded = serde_json::to_value(&reason).unwrap();
            assert_eq!(encoded["code"], code);
            // Clients read `rule` as a position in the rule list, everywhere.
            if let Some(rule) = encoded["params"].get("rule") {
                assert!(rule.is_u64() || rule.is_null(), "{code}: rule is an index");
            }
            assert_eq!(serde_json::from_value::<Reason>(encoded).unwrap(), reason);
        }
        assert_eq!(published, code_set);
    }

    #[test]
    fn every_reason_has_a_producer() {
        fn collect_sources(dir: &Path, sources: &mut String) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    collect_sources(&path, sources);
                } else if path.extension().is_some_and(|ext| ext == "rs") {
                    let source = fs::read_to_string(path).unwrap();
                    // Unit fixtures cannot substitute for a runtime producer.
                    sources.push_str(source.split("#[cfg(test)]\nmod tests").next().unwrap());
                }
            }
        }

        let manifest = std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo");
        let crates = Path::new(&manifest).parent().unwrap();
        let mut sources = String::new();
        for name in [
            "cli",
            "config",
            "control",
            "dns",
            "engine",
            "route",
            "tun",
            "protocols/tailscale",
        ] {
            collect_sources(&crates.join(name).join("src"), &mut sources);
        }
        let used: BTreeSet<_> = sources
            .split("Reason::")
            .skip(1)
            .filter_map(|suffix| {
                let end = suffix.find(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')?;
                Some(&suffix[..end])
            })
            .collect();
        for (code, _) in examples() {
            assert!(
                used.contains(code.replace('.', "_").as_str()),
                "no producer for {code}"
            );
        }
    }
}
