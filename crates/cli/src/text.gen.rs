//! Generated from apps/text.toml by `cargo run -p rivulet-doccheck --bin text`; do not edit.
//! The words of each value and how to fill them: apps/text.toml.
//!
//! The text table's English phrases, by family and the kernel's value, sorted by value.
#![allow(
    dead_code,
    reason = "the commands take their words from here as they move to it"
)]

/// 原因码的短语
pub const REASON: &[(&str, &str)] = &[
    (
        "block.daemon_down",
        "traffic blocked · the daemon is down, lift with {lift}",
    ),
    ("block.failed", "block_when_down failed · {error}"),
    (
        "block.needs_service",
        "block_when_down has no effect · only in the system service on Linux and macOS",
    ),
    (
        "block.not_started",
        "block_when_down not in effect · TUN not up yet",
    ),
    (
        "block.tun_down",
        "traffic blocked · TUN is down, turn it off to lift",
    ),
    ("capture.changed", "capture changed"),
    ("capture.dns_wake_external", "external DNS kept · {scopes}"),
    (
        "capture.dns_wake_intact",
        "DNS settings intact after waking",
    ),
    ("capture.dns_wake_restored", "DNS restored after waking"),
    (
        "capture.dns_wake_unverified",
        "could not verify DNS after waking · {error}",
    ),
    ("capture.external_change", "changed elsewhere"),
    ("capture.no_primary_service", "no primary network service"),
    ("capture.no_tun", "no TUN inbound"),
    ("capture.proxy_mismatch", "system proxy differs"),
    ("capture.proxy_read_failed", "cannot read the system proxy"),
    ("capture.proxy_unsupported", "system proxy unsupported"),
    ("capture.read_failed", "cannot read the capture"),
    (
        "capture.routes_read_failed",
        "cannot read routes · {interface}",
    ),
    ("capture.routes_unreported", "routes not reported"),
    ("capture.still_active", "capture still active"),
    ("capture.tun_incomplete", "TUN incomplete · {interface}"),
    ("change.undone", "undone"),
    ("component.added", "added"),
    ("component.config_changed", "configuration changed"),
    ("component.dependency_rebuilt", "dependency rebuilt · {tag}"),
    ("component.dns_strategy_changed", "DNS strategy changed"),
    ("component.file_changed", "file changed"),
    (
        "component.rule_set_changed",
        "rule set changed · {rule_set}",
    ),
    ("config.builtin_outbound", "built-in outbound"),
    ("config.default", "built-in default"),
    (
        "config.device_identity_missing",
        "not in effect on this device · missing {fields}",
    ),
    (
        "config.device_unsupported",
        "not usable on this device · {platform}",
    ),
    (
        "config.dns_application_signals",
        "NXDOMAIN for apps' encrypted DNS and private proxy probes",
    ),
    (
        "config.dns_block",
        "blocked destinations get an empty answer",
    ),
    (
        "config.dns_direct",
        "direct destinations use the current network's DNS",
    ),
    (
        "config.dns_ip_rule",
        "FakeIP first, resolved for address rules when connecting",
    ),
    (
        "config.dns_negative_confirmation",
        "names confirmed nonexistent with the authority through a node",
    ),
    (
        "config.dns_proxy",
        "proxied destinations get FakeIP, the node gets the name",
    ),
    ("config.duplicate", "line {line} · duplicate · {path}"),
    (
        "config.fakeip_conflict",
        "FakeIP range overlaps an interface or route of the device",
    ),
    (
        "config.fakeip_range",
        "free FakeIP range chosen by the device's interfaces and routes",
    ),
    ("config.first_member", "first member in order"),
    (
        "config.from_inputs",
        "depends on other settings · {operation}",
    ),
    ("config.group_udp_member", "UDP member · {member}"),
    (
        "config.invalid_value",
        "line {line} · invalid value · {path}",
    ),
    (
        "config.kernel_node_route",
        "nodes dialed directly or through their detour",
    ),
    ("config.kernel_peer_udp", "peer-to-peer UDP direct"),
    (
        "config.kernel_request_blocked",
        "routing blocks kernel requests · {policy}",
    ),
    (
        "config.kernel_request_route",
        "kernel requests routed by destination",
    ),
    (
        "config.lan_direct",
        "LAN destinations go direct by default · check {first_rules} first",
    ),
    (
        "config.lan_resolver",
        "LAN names use network DNS by default · check {first_rules} first",
    ),
    (
        "config.member_missing",
        "the selected node is no longer in the group · {member}",
    ),
    (
        "config.missing_field",
        "line {line} · missing setting · {path}",
    ),
    (
        "config.node_domain_resolution",
        "resolution chosen by the node's server and detour",
    ),
    (
        "config.syntax",
        "line {line} · cannot be read, check the quotes, commas and brackets there",
    ),
    (
        "config.tailnet_dns",
        "MagicDNS on {endpoint} answers by default · check {first_rules} first",
    ),
    (
        "config.tailnet_route",
        "Tailscale destinations default to {endpoint} · check {first_rules} first",
    ),
    (
        "config.tailnet_unavailable",
        "the endpoint has no live network map · {endpoint}",
    ),
    ("config.tun_address", "first free TUN range in order"),
    (
        "config.tun_address/no_route_table",
        "no route table on the device, first candidate range used",
    ),
    (
        "config.tun_address_conflict",
        "TUN address overlaps an interface or route of the device",
    ),
    (
        "config.tun_inventory_failed",
        "cannot read the device's interfaces or routes · {error}",
    ),
    (
        "config.tun_restart_required",
        "changing the address or MTU of a TUN of the same name needs a restart · {interface}",
    ),
    (
        "config.unknown_field",
        "line {line} · unknown setting · {path}",
    ),
    (
        "config.unknown_reference",
        "line {line} · refers to a missing name · {path}",
    ),
    (
        "diagnose.capture_unconfirmed",
        "device capture not confirmed",
    ),
    ("diagnose.connect_node", "cannot reach the node"),
    ("diagnose.connect_target", "cannot reach the target"),
    ("diagnose.handshake", "handshake failed"),
    ("diagnose.ip_target", "the target is an IP"),
    ("diagnose.no_probe_outbound", "no outbound to try"),
    (
        "diagnose.outbound_resolution",
        "the routing DNS query failed; the outbound resolves on its own",
    ),
    ("diagnose.probe_timeout", "{stage} timeout · {timeout}"),
    (
        "diagnose.proxy_stream_unconfirmed",
        "the proxy may hand over the stream before the target confirms",
    ),
    (
        "diagnose.route_context_unavailable",
        "the route preview cannot use payload sniffing or process information",
    ),
    (
        "diagnose.route_dns_no_addresses",
        "the routing DNS query gave no usable address",
    ),
    (
        "diagnose.synthetic_route",
        "outbound chosen by a route preview",
    ),
    (
        "dns.authoritative_nxdomain",
        "the authority confirmed the name does not exist · {authority} · via {outbound}",
    ),
    ("dns.blocked", "blocked by DNS"),
    ("dns.exit_ended", "FakeIP exit ended"),
    ("dns.exit_started", "cached FakeIP addresses now go direct"),
    (
        "dns.fact_selected",
        "chosen by an effective setting · {key}",
    ),
    ("dns.failed", "DNS failed"),
    ("dns.fakeip_range_changed", "FakeIP range switched"),
    ("dns.hosts_answer", "answered by the hosts table"),
    ("dns.no_addresses", "no addresses"),
    ("dns.no_server", "no DNS server"),
    ("dns.rejected", "DNS rejected"),
    ("dns.rejected/drop", "DNS rejected (dropped)"),
    ("dns.response_error", "DNS error · {rcode}"),
    (
        "dns.rule_selected",
        "chosen by the matching DNS rule · rule {rule_number}",
    ),
    (
        "dns.system_resolver_self_answer",
        "the current network's DNS answered the tunnel's own or a FakeIP address",
    ),
    (
        "dns.system_resolver_unavailable",
        "the device cannot provide the current network's DNS",
    ),
    (
        "dns.system_resolver_unavailable/no_physical_path",
        "current network DNS unavailable for now: no physical path",
    ),
    ("dns.timeout", "DNS timeout · {timeout}"),
    ("download.address", "invalid address"),
    (
        "download.busy",
        "too many requests (HTTP {status}) · try again later",
    ),
    (
        "download.certificate",
        "invalid certificate · check the address and this device's clock",
    ),
    ("download.connect", "cannot connect"),
    (
        "download.dns",
        "server not found · check the address and the network",
    ),
    ("download.http", "download interrupted · try again"),
    ("download.no_cached_content", "no cached copy"),
    (
        "download.not_found",
        "the address is wrong or no longer exists (HTTP {status}) · check it or get it again",
    ),
    ("download.redirect", "invalid redirect"),
    (
        "download.refused",
        "the server refuses access (HTTP {status}) · check that the address is complete and still valid",
    ),
    (
        "download.server_error",
        "the server failed (HTTP {status}) · try again later",
    ),
    ("download.status", "HTTP {status}"),
    ("download.status/unknown", "unexpected status"),
    ("download.timeout", "download timeout · {timeout}"),
    ("download.tls", "handshake failed"),
    ("download.too_large", "file too large · limit {size_limit}"),
    ("flow.closed", "closed by hand"),
    ("flow.completed", "completed"),
    ("flow.failed", "failed"),
    ("flow.given_up", "given up by the app before an answer"),
    ("flow.idle_timeout", "idle timeout"),
    ("flow.no_answer", "closed without an answer"),
    ("flow.relay_failed", "{peer} · {side} · {io_kind}"),
    ("flow.relay_failed/unknown", "relay error"),
    ("flow.reload", "configuration reloaded"),
    ("flow.selector_changed", "selector switched"),
    ("flow.shutdown", "kernel exiting"),
    (
        "follow.file_missing",
        "a file it names cannot be read · {path}",
    ),
    (
        "follow.file_too_large",
        "a file it names is too large · {path} · limit {size_limit}",
    ),
    (
        "follow.invalid",
        "the new version does not work here · {error}",
    ),
    ("follow.not_allowed", "{device} does not allow following"),
    ("follow.pending", "waiting for the first version"),
    (
        "follow.profile_gone",
        "the other device has no configuration {profile} any more",
    ),
    (
        "follow.read_only",
        "this comes from the followed device, change it there",
    ),
    ("group.failure", "switched on failure"),
    (
        "group.no_udp_member",
        "no eligible UDP member, direct connection not used automatically · {group}",
    ),
    ("group.probe", "switched by probe"),
    ("group.recovered", "switched back on recovery"),
    ("import.blocked", "its target is unavailable, blocked"),
    ("import.cycle", "reference cycle"),
    (
        "import.download",
        "cannot be downloaded · check the address and the network, then try again",
    ),
    ("import.duplicate", "duplicate"),
    (
        "import.empty",
        "empty content · check at the provider's site that the subscription is valid",
    ),
    ("import.geo_unavailable", "cannot match the source's region"),
    (
        "import.invalid_content",
        "unrecognized format · Clash, sing-box, Surge and share links are supported",
    ),
    ("import.invalid_item", "invalid item"),
    ("import.invalid_url", "incomplete address · copy it again"),
    ("import.invalid_user_agent", "invalid User-Agent"),
    (
        "import.name_taken",
        "something in it has the name of the endpoint {name} here",
    ),
    (
        "import.no_catch_all",
        "no MATCH rule · what no rule matches goes direct",
    ),
    (
        "import.no_nodes",
        "no nodes in it · check at the provider's site that the subscription is valid",
    ),
    (
        "import.no_usable_nodes",
        "none of the {count} nodes is supported · try another subscription format",
    ),
    (
        "import.not_text",
        "not UTF-8 text · convert it to UTF-8 and try again",
    ),
    (
        "import.syntax",
        "unreadable from line {line} on · incomplete or broken, get it again",
    ),
    ("import.unavailable", "what it refers to was not imported"),
    (
        "import.unfit",
        "the converted configuration is invalid · {path}",
    ),
    ("import.unreachable", "never matched"),
    ("import.unsupported", "unsupported"),
    (
        "import.web_page",
        "a web page, not a configuration · copy the subscription address again from the provider's site",
    ),
    ("kernel.direct_retry", "direct, tried again · {cause}"),
    ("kernel.policy_denied", "blocked by routing · {policy}"),
    ("latency.blocked", "outbound rejected"),
    ("latency.connect", "cannot connect"),
    ("latency.http", "HTTP error"),
    ("latency.previous_failure", "failed last time"),
    ("latency.resolve", "resolution failed"),
    ("latency.status", "status {status}"),
    ("latency.status/unknown", "unexpected status"),
    ("latency.timeout", "{stage} timeout · {timeout}"),
    ("latency.tls", "handshake failed"),
    ("link.access_off", "{device} does not allow access"),
    ("link.cannot_listen", "cannot listen on port {port}"),
    (
        "link.change_interrupted",
        "the kernel stopped before the change was confirmed, so it was taken back",
    ),
    (
        "link.change_kept",
        "{device} could not be reached with the change, but something else changed since, so it was left",
    ),
    (
        "link.change_limit",
        "too many changes · try again in {minutes} min",
    ),
    (
        "link.change_unconfirmed",
        "{device} could not be reached with the change, so it was taken back",
    ),
    (
        "link.change_unknown",
        "the connection to {device} broke, whether the change is in effect is not known",
    ),
    (
        "link.change_waiting",
        "{by} just changed something there, which is still being confirmed",
    ),
    (
        "link.change_withdrawn",
        "managing was turned off before the change was confirmed, so it was taken back",
    ),
    ("link.code_expired", "the pairing code expired"),
    ("link.code_invalid", "not a pairing code"),
    ("link.code_refused", "wrong pairing code"),
    ("link.code_used", "the pairing code was used already"),
    ("link.device_asleep", "{device} fell asleep · {ago}"),
    (
        "link.device_lost",
        "{device} dropped off: its VPN is off, it is asleep or on another network · last connected {ago} · over {link_path}",
    ),
    (
        "link.device_lost/computer",
        "{device} dropped off: its kernel stopped, it is asleep or on another network · last connected {ago} · over {link_path}",
    ),
    (
        "link.device_stopped",
        "the VPN on {device} is off · since {ago}",
    ),
    (
        "link.device_stopped/computer",
        "the kernel on {device} stopped · {ago}",
    ),
    (
        "link.drops_overlay",
        "temporary modification {overlay} on that device would no longer apply",
    ),
    (
        "link.hidden_value",
        "part of it is hidden from other devices, so it cannot be changed from here",
    ),
    ("link.host_unreachable", "cannot reach {device}"),
    ("link.identity_mismatch", "the other side is not {device}"),
    (
        "link.manage_off",
        "{device} lets this device look, not change anything",
    ),
    ("link.member_changed", "{group} uses {member} by now"),
    (
        "link.not_connected",
        "{device} allows access but cannot be reached now · last connected {ago} · over {link_path}",
    ),
    (
        "link.not_last_change",
        "only the last change this device made can be undone from here",
    ),
    (
        "link.only_this_device",
        "the other device allows this device, not an account of its web panel",
    ),
    (
        "link.read_only",
        "this does not work on another device · {method}",
    ),
    ("link.removed", "{device} removed this device"),
    (
        "link.rules_only",
        "on another device only the rules in use can be changed, one by one",
    ),
    (
        "link.version",
        "{device} runs another version, update first",
    ),
    ("managed.invalid_content", "invalid content"),
    ("managed.pending", "waiting for the first download"),
    ("managed.previous_failure", "failed last time"),
    ("outbound.auth", "authentication failed"),
    ("outbound.cancelled", "cancelled"),
    ("outbound.certificate", "invalid certificate"),
    ("outbound.connect_refused", "connection refused"),
    ("outbound.dns_failed", "outbound resolution failed"),
    ("outbound.dropped", "outbound dropped"),
    ("outbound.failed", "outbound error"),
    ("outbound.io", "transport error"),
    ("outbound.protocol", "protocol error"),
    ("outbound.rejected", "outbound rejected"),
    ("outbound.timeout", "outbound timeout"),
    ("outbound.unsupported", "unsupported by the outbound"),
    ("overlay.invalid", "validation failed"),
    (
        "overlay.rule_comment",
        "comments go to the configuration file, not into a temporary change",
    ),
    ("overlay.start_failed", "failed to start"),
    ("overlay.target_missing", "target gone"),
    (
        "profile.current",
        "switch to another configuration first · {name}",
    ),
    (
        "profile.exists",
        "configuration name already in use · {name}",
    ),
    (
        "profile.invalid_name",
        "invalid configuration name · {name}",
    ),
    ("resource.cache", "cache write failed"),
    ("resource.read", "cannot read the file"),
    ("route.blocked", "outbound rejected · {outbound}"),
    (
        "route.captive_portal",
        "captive portal login page, direct · {host}",
    ),
    ("route.fakeip_expired", "FakeIP expired"),
    (
        "route.fakeip_unmapped",
        "this kernel has no name for this FakeIP address: never assigned or reclaimed",
    ),
    (
        "route.family_unavailable",
        "IPv6 unreachable on this path · {action}",
    ),
    ("route.flow_limit", "over the flow limit · {limit}"),
    (
        "route.mtu_clamped",
        "large packets lost, rescued by a clamped connection",
    ),
    (
        "route.mtu_clamped/observation",
        "segments clamped (large packets lost on this path)",
    ),
    ("route.no_route", "no route"),
    (
        "route.outbound_unavailable",
        "outbound unavailable · {outbound}",
    ),
    (
        "route.prefix_replayed",
        "redialed over IPv4 by name, first bytes replayed",
    ),
    (
        "route.quic_unreachable",
        "QUIC unreachable on this path, the app falls back to TCP",
    ),
    ("route.rule_rejected", "rejected by rule · {rule}"),
    (
        "route.suspect_dns",
        "DNS answer suspect, destination IP rules skipped · {name}",
    ),
    (
        "route.unsupported",
        "unsupported by the outbound · {network}",
    ),
    ("rpc.file_changed", "configuration file changed"),
    ("rpc.forbidden", "forbidden"),
    ("rpc.generation_conflict", "configuration changed"),
    ("rpc.internal", "internal error"),
    ("rpc.invalid_config", "invalid configuration"),
    ("rpc.invalid_params", "invalid params"),
    ("rpc.invalid_request", "invalid request"),
    ("rpc.message_too_large", "message too large"),
    ("rpc.method_not_found", "no such method"),
    ("rpc.not_found", "not found"),
    ("rpc.parse", "malformed request"),
    ("rpc.unreachable", "the other device is not connected"),
    ("rpc.unsupported", "unsupported by the kernel"),
    ("rule_set.file_changed", "file changed"),
    ("rule_set.invalid_content", "invalid content"),
    ("rule_set.not_downloaded", "not downloaded yet"),
    ("rule_set.not_loaded", "not loaded yet"),
    (
        "rule_set.too_large",
        "takes too much memory · limit {size_limit}",
    ),
    (
        "rules.comment_between",
        "there is a comment between these rules, remove it or take fewer",
    ),
    (
        "rules.comment_shared",
        "other rules would come under another comment, take a different range",
    ),
    (
        "rules.commented_out",
        "reads as a rule that is commented out, add words",
    ),
    ("service.app_managed", "system service managed by the app"),
    (
        "service.handover_incompatible",
        "handover versions differ · {versions}",
    ),
    ("service.install_failed", "system service install failed"),
    ("service.not_installed", "system service not installed"),
    (
        "service.permission_denied",
        "no permission for the system service",
    ),
    (
        "service.status_failed",
        "cannot read the system service's status",
    ),
    (
        "service.uninstall_failed",
        "system service uninstall failed",
    ),
    (
        "service.unreachable",
        "cannot reach the system service · {socket}",
    ),
    ("service.update_signature", "signature mismatch · {team}"),
    ("service.update_source", "not the kernel the app ships"),
    ("service.update_unsupported", "kernel cannot update itself"),
    ("service.upgrade_busy", "kernel upgrade in progress"),
    ("service.upgrade_failed", "kernel upgrade failed"),
    (
        "service.upgrade_unsupported",
        "kernel cannot upgrade in place",
    ),
    ("socket.defunct", "socket defunct, recovering · {role}"),
    ("subscription.invalid_content", "invalid content"),
    ("subscription.invalid_field", "invalid field · {field}"),
    (
        "subscription.unsupported_option",
        "unsupported option · {option}",
    ),
    (
        "subscription.unsupported_type",
        "unsupported protocol · {protocol}",
    ),
    ("taildrop.failed", "send failed"),
    ("tailscale.failed", "Tailscale error"),
    (
        "tailscale.peer_offline",
        "{device} offline · last seen {seen}",
    ),
    (
        "tailscale.wake_reconnected",
        "relay reconnected after waking · {region} · {elapsed}",
    ),
    (
        "tailscale.wake_unverified",
        "could not verify the relay after waking · {region}",
    ),
    (
        "tailscale.wake_verified",
        "relay fine after waking · {region} · {elapsed}",
    ),
];

/// 看到原因之后可以做什么，按原因码
pub const NEXT: &[(&str, &str)] = &[
    (
        "follow.not_allowed",
        "on {device}, allow following or run: rivulet devices allow-follow {here_word}",
    ),
    (
        "link.access_off",
        "on {device}, allow access or run: rivulet devices allow {here_word}",
    ),
    (
        "link.access_off/phone",
        "on {device}, open More › Paired devices › {here} and turn on Allow access",
    ),
    (
        "link.change_unknown",
        "a change that is not confirmed is taken back, look again once it is connected",
    ),
    ("link.change_waiting", "try again in half a minute"),
    (
        "link.device_asleep",
        "it connects by itself once {device} wakes",
    ),
    (
        "link.device_lost",
        "check that {device} is awake and online, with Rivulet running",
    ),
    ("link.device_stopped", "start Rivulet on {device}"),
    (
        "link.drops_overlay",
        "remove that modification first, or change it on that device itself",
    ),
    ("link.hidden_value", "change it on that device itself"),
    (
        "link.host_unreachable",
        "check that {device} is awake and online, with Rivulet running",
    ),
    (
        "link.manage_off",
        "make the change on {device}, allow remote changes there or run: rivulet devices allow-manage {here_word}",
    ),
    (
        "link.manage_off/phone",
        "a phone cannot be changed from another device; make the change on {device}",
    ),
    ("link.member_changed", "look at it again, then choose"),
    (
        "link.not_connected",
        "check that {device} is awake and online, with Rivulet running",
    ),
    ("link.not_last_change", "undo it on that device itself"),
    (
        "link.only_this_device",
        "use the app or a terminal on this device itself",
    ),
    ("link.read_only", "do it on that device itself"),
    (
        "link.removed",
        "show a pairing code on {device} or run: rivulet devices pair. Pair again here in the app or run: rivulet devices join '<code>'",
    ),
    (
        "link.removed/guest",
        "show a pairing code here in the app or run: rivulet devices pair. Scan it with {device} to pair again",
    ),
    (
        "link.rules_only",
        "change anything else on that device itself",
    ),
];

/// 事件的标题
pub const EVENT: &[(&str, &str)] = &[
    ("agent_changes", "changes by agents listed"),
    ("attention_raised", "attention · {headline}"),
    (
        "attention_resolved",
        "attention resolved · {headline} · {ended}",
    ),
    ("attention_updated", "attention updated · {headline}"),
    ("capture_changed", "capture now {desired}"),
    (
        "capture_changed/differs",
        "capture wants {desired}, is {actual}",
    ),
    ("component_error", "{name} failed · {error}"),
    ("component_rebuilt", "{name} rebuilt"),
    (
        "conclusion_ended",
        "conclusion ended · {headline} · {ended}",
    ),
    ("conclusion_started", "conclusion · {headline}"),
    ("conclusion_updated", "conclusion updated · {headline}"),
    ("config_applied", "configuration applied"),
    ("config_problem", "configuration problem · {what}"),
    ("control_problem", "control problem · {what}"),
    ("fakeip_changed", "FakeIP: {reason}"),
    ("flow_closed", "flow #{id} closed · {outbound}"),
    ("flow_opened", "flow to {destination} via {outbound}"),
    ("flow_rejected", "flow to {destination} rejected"),
    ("follow_changed", "following {profile} on {device}"),
    (
        "follow_changed/problem",
        "not following {profile} on {device} · {reason}",
    ),
    ("group_switched", "{group} switched to {member} · {reason}"),
    (
        "group_switched/from",
        "{group} switched from {previous} to {member} · {reason}",
    ),
    ("insight_finding_ended", "{subject} {end}"),
    ("insight_finding_started", "likely {subject} {states}"),
    ("latency_tested", "{outbound} latency {latency}"),
    ("latency_tested/failed", "{outbound} latency test failed"),
    ("lifecycle", "lifecycle · {step}"),
    ("link_changed", "paired devices changed"),
    (
        "link_viewed",
        "{device} is looking at this device · {viewer}",
    ),
    ("log", "{message}"),
    ("log_debug", "debug and worse"),
    ("log_error", "error log"),
    ("log_info", "info and worse"),
    ("log_warn", "warnings and worse"),
    (
        "managed_failed",
        "managed configuration update failed, retrying later",
    ),
    ("managed_pending", "managed configuration pending"),
    (
        "memory_reclaimed",
        "memory tight, returned {freed} of idle buffers",
    ),
    ("mode_changed", "mode changed from {previous} to {mode}"),
    ("network_changed", "network changed to {network}"),
    ("network_changed/offline", "offline"),
    ("network_named", "network named {name}"),
    ("observation_added", "path observation · {fact}"),
    ("observation_cleared", "path observation ended · {fact}"),
    ("overlay_added", "{note}, for {duration}"),
    ("overlay_added/lasting", "{note}, until it is undone"),
    ("overlay_added/unnamed", "overlay {id} added"),
    ("overlay_expired", "expired: {note}"),
    ("overlay_expired/unnamed", "overlay {id} expired"),
    ("overlay_invalidated", "no longer applies, removed: {note}"),
    (
        "overlay_invalidated/unnamed",
        "overlay {id} no longer applies, removed",
    ),
    ("overlay_removed", "undid: {note}"),
    ("overlay_removed/unnamed", "overlay {id} removed"),
    ("profile_changed", "switched to configuration {name}"),
    ("profile_list_changed", "configuration list changed"),
    ("resource_problem", "resource problem · {what}"),
    ("routes_changed", "routes changed · {what}"),
    (
        "routes_changed/gateway",
        "the gateway of {interface} changed",
    ),
    ("routing_problem", "routing problem · {what}"),
    (
        "rule_set_failed",
        "rule set {tag} update failed, using the cached copy",
    ),
    (
        "rule_set_failed/empty",
        "rule set {tag} update failed, empty until it succeeds",
    ),
    (
        "rule_set_failed/previous",
        "rule set {tag} reload failed, using the previous content",
    ),
    ("rule_set_updated", "rule set {tag} updated"),
    ("selector_changed", "{group} switched to {member}"),
    ("socket_failed", "socket failed, recovering"),
    ("state_problem", "state problem · {what}"),
    (
        "subscription_failed",
        "subscription {name} update failed, retrying later",
    ),
    (
        "subscription_updated",
        "subscription {name} updated · {added} added · {removed} removed · {renamed} renamed",
    ),
    ("system_problem", "system problem · {what}"),
    ("system_resumed", "resumed from sleep · slept {slept}"),
    ("taildrop_received", "received {filename} from {from}"),
    ("taildrop_sending", "sending {filename} to {target}"),
    (
        "taildrop_sending/canceled",
        "canceled sending {filename} to {target}",
    ),
    ("taildrop_sending/done", "sent {filename} to {target}"),
    (
        "taildrop_sending/failed",
        "failed to send {filename} to {target}",
    ),
    (
        "tailscale_status",
        "Tailscale {name} {state} · {peers} peers",
    ),
    ("traffic", "traffic · up {up} · down {down}"),
    ("traffic_total", "total traffic · up {up} · down {down}"),
    ("update_changed", "software update changed"),
];

/// 结论的标题，按种类
pub const CONCLUSION: &[(&str, &str)] = &[
    ("captive_portal", "needs a web login"),
    ("capture_external", "{which} changed by another program"),
    ("change_left", "a change by {name} could not be taken back"),
    ("device_viewing", "{name} is looking at this device"),
    (
        "device_viewing/lately",
        "{name} looked at this device a moment ago",
    ),
    ("dns_failing", "{network}: DNS not answering"),
    ("dns_slow", "{network}: DNS slower"),
    ("failing_more", "failing more"),
    ("flow_limit", "flow slots kept full"),
    ("group_down", "every node of {group} unreachable"),
    ("ipv6_unreachable", "IPv6 unreachable"),
    ("local_network_failing", "{network} failing more"),
    ("local_network_slow", "{network} slower"),
    ("local_network_slow/lossy", "{network} losing packets"),
    ("managed_failed", "managed configuration update failed"),
    ("mtu_blackhole", "large packets lost"),
    ("node_down", "{outbound} unreachable"),
    ("node_slow", "{outbound} slower"),
    ("node_slow/failing_more", "{outbound} failing more"),
    ("node_slow/lossy", "{outbound} losing packets"),
    ("node_slow/unsure", "{outbound} or the local network slower"),
    (
        "node_slow/unsure_failing_more",
        "{outbound} or the local network failing more",
    ),
    (
        "node_slow/unsure_lossy",
        "{outbound} or the local network losing packets",
    ),
    ("quic_unreachable", "QUIC unreachable"),
    ("rule_set_empty", "rule set {rule_set} empty"),
    ("service_down", "{service} failing more"),
    ("slower", "slower"),
    ("slower/lossy", "losing packets"),
    ("state_not_saved", "state files kept failing to save"),
    (
        "subscription_expired",
        "subscription {subscription} expired",
    ),
    (
        "subscription_expiring",
        "subscription {subscription} expiring",
    ),
    (
        "subscription_quota_low",
        "subscription {subscription} running out of data",
    ),
    (
        "subscription_used_up",
        "subscription {subscription} data used up",
    ),
    ("suspect_dns", "suspect DNS answers · {names} names"),
    (
        "tailscale_needs_approval",
        "Tailscale {endpoint} waiting for admin approval",
    ),
    ("tailscale_needs_login", "Tailscale {endpoint} needs login"),
];

/// 待处理标题下面的一行，按种类
pub const ATTENTION: &[(&str, &str)] = &[
    ("captive_portal", "{portal}"),
    ("capture_external", "traffic no longer goes through Rivulet"),
    (
        "change_left",
        "changed {rules} rules · chose nodes in {groups} · switched to {profile}",
    ),
    ("device_viewing", "{viewer}"),
    ("dns_failing", "{servers} · {failure_percent}% unanswered"),
    (
        "dns_slow",
        "{servers} {median_ms} ms, usually {reference_median_ms} ms",
    ),
    ("flow_limit", "limit {limit}, new flows refused"),
    (
        "group_down",
        "{failed_members} of {members} members failed probes",
    ),
    ("local_network_failing", "{failure_percent}% failed"),
    (
        "local_network_slow",
        "{stage} {median_ms} ms, usually {reference_median_ms} ms · cellular usually {cellular_median_ms} ms · {loss_percent}% lost",
    ),
    ("managed_failed", "{host} · {details}"),
    ("node_down", "{failures} {stage} failures in {window}"),
    (
        "node_slow",
        "{stage} {median_ms} ms, usually {reference_median_ms} ms · {failure_percent}% failed · {loss_percent}% lost",
    ),
    ("rule_set_empty", "{details}"),
    (
        "service_down",
        "{failure_percent}% failed through {outbound_count} outbounds",
    ),
    ("state_not_saved", "{stores}"),
    (
        "subscription_expired",
        "expired {expire_day} · its nodes may not connect",
    ),
    ("subscription_expiring", "expires {expire_day}"),
    ("subscription_quota_low", "{left} left · {used} used"),
    ("subscription_used_up", "{used} used"),
    (
        "tailscale_needs_approval",
        "tailnet devices unreachable until approved",
    ),
    (
        "tailscale_needs_login",
        "tailnet devices unreachable until login",
    ),
];

/// 结论的级别
pub const LEVEL: &[(&str, &str)] = &[
    ("handled", "handled"),
    ("needs_you", "needs you"),
    ("passing", "passing"),
    ("record_only", "record only"),
    ("tells_why", "slower or failing more"),
];

/// 内核对结论做的事
pub const ACTION: &[(&str, &str)] = &[
    ("clamp_segments", "clamp segments"),
    ("dial_ipv4", "dial IPv4"),
    ("portal_direct", "portal direct"),
    ("refuse_quic", "fall back to TCP"),
    ("reroute", "reroute"),
];

/// 结论的按钮
pub const BUTTON: &[(&str, &str)] = &[
    ("login", "log in"),
    ("open_change", "view change"),
    ("open_device", "view device"),
    ("open_group", "switch node"),
    ("open_rule_set", "view rule set"),
    ("open_subscription", "view subscription"),
    ("restore_capture", "restore capture"),
    ("retry_managed", "retry"),
    ("temporary_direct", "go direct for now"),
];

/// 连接的阶段
pub const STAGE: &[(&str, &str)] = &[
    ("answer", "answer"),
    ("confirm", "node reaching site"),
    ("connect", "connect"),
    ("first_download", "first byte"),
    ("node_rtt", "to node"),
    ("resolve", "resolve"),
    ("site", "node reaching site"),
    ("tls", "handshake"),
    ("transfer", "transfer"),
];

/// 洞察里的问题，按种类
pub const PROBLEM: &[(&str, &str)] = &[
    ("captive_portal", "{subject} needs a web login"),
    ("capture_external", "capture changed by another program"),
    ("dns_failing", "{subject}: DNS not answering"),
    ("dns_slow", "{subject}: DNS slower"),
    ("failing", "{subject} unreachable"),
    ("failing/failing_more", "{subject} failing more"),
    ("failing/site", "{subject} does not load"),
    (
        "failing/unsure_failing_more",
        "{subject} or the local network failing more",
    ),
    ("ipv6_unreachable", "{subject}: IPv6 unreachable"),
    ("mtu_blackhole", "{subject}: large packets lost"),
    ("quic_unreachable", "{subject}: QUIC unreachable"),
    ("slow", "{subject} slower"),
    ("slow/lossy", "{subject} losing packets"),
    ("slow/unsure", "{subject} or the local network slower"),
    (
        "slow/unsure_lossy",
        "{subject} or the local network losing packets",
    ),
    ("suspect_dns", "{subject}: suspect DNS answers"),
    ("switched", "{subject} changed node"),
];

/// 洞察里的问题，已显示对象时的短状态
pub const PROBLEM_STATE: &[(&str, &str)] = &[
    ("captive_portal", "Web login required"),
    ("capture_external", "Capture changed by another program"),
    ("dns_failing", "DNS not responding"),
    ("dns_slow", "Slow DNS"),
    ("failing", "Unreachable"),
    ("failing/failing_more", "More failures"),
    ("failing/site", "Unavailable"),
    (
        "failing/unsure_failing_more",
        "More failures on node or local network",
    ),
    ("ipv6_unreachable", "IPv6 unreachable"),
    ("mtu_blackhole", "Large packets lost"),
    ("quic_unreachable", "QUIC unreachable"),
    ("slow", "Slow"),
    ("slow/lossy", "Packet loss"),
    ("slow/unsure", "Slow node or local network"),
    ("slow/unsure_lossy", "Packet loss on node or local network"),
    ("suspect_dns", "Suspicious DNS answers"),
    ("switched", "Node changed"),
];

/// 时间花在哪一段
pub const LEG: &[(&str, &str)] = &[
    ("broadband", "broadband"),
    ("broadband/slow", "slow on the broadband line"),
    ("dns", "looking the name up"),
    ("dns/slow", "slow at looking the name up"),
    ("node", "to node"),
    ("node/slow", "slow at {outbound}"),
    ("processing", "the site's processing"),
    ("processing/slow", "slow at {subject}, processing"),
    ("router", "to the router"),
    ("router/slow", "slow at the router"),
    ("site", "to the site"),
    ("site/slow", "slow on the way to {subject}"),
];

/// 结论对象的种类
pub const OBJECT_KIND: &[(&str, &str)] = &[
    ("app", "app"),
    ("device", "device"),
    ("endpoint", "endpoint"),
    ("group", "Group"),
    ("network", "network"),
    ("node", "Node"),
    ("rule_set", "rule set"),
    ("site", "site"),
    ("subscription", "subscription"),
];

/// 结论结束的原因
pub const CONCLUSION_END: &[(&str, &str)] = &[
    ("cleared", "cleared"),
    ("expired", "expired"),
    ("left", "left the network"),
    ("no_samples", "no data since"),
    ("not_in_use", "not in use"),
    ("overturned", "overturned"),
    ("recovered", "recovered"),
    ("replaced", "configuration changed"),
    ("superseded", "superseded"),
    ("superseded/by", "superseded by {problem}"),
];

/// 填进别的短语的值，键是占位名加值
pub const WORD: &[(&str, &str)] = &[
    ("agent.claude-code", "Claude Code"),
    ("agent.codex", "Codex"),
    ("agent.gemini-cli", "Gemini CLI"),
    ("capture_way.system_proxy", "system proxy"),
    ("capture_way.tun", "TUN"),
    (
        "conclusion_meta",
        "since {since} · {scope} · seen {count} times",
    ),
    ("family_action.empty_aaaa", "empty AAAA answers"),
    ("family_action.ipv4_only", "IPv4 only"),
    ("family_action.keep_literal", "IPv6 literal kept"),
    ("family_action.no_ipv4_target", "no IPv4 target"),
    ("family_action.send_domain", "name sent to the node"),
    ("follow_state.current", "up to date"),
    ("group_name.auto", "Auto"),
    ("group_name.pick", "Proxy"),
    ("group_switch_reason.failure", "failure"),
    ("group_switch_reason.probe", "probe"),
    ("group_switch_reason.recovered", "recovered"),
    ("hosts.broken", "transfers from {count} hosts broken off"),
    ("hosts.unreached", "{count} hosts not reached"),
    ("insecure", "certificate not checked"),
    (
        "insight_cause.outbound_or_local",
        "{outbound} or the local network",
    ),
    ("insight_state.failing_more", "failing more"),
    ("insight_state.lossy", "losing packets"),
    ("insight_state.slower", "slower"),
    ("io_kind.broken pipe", "broken pipe"),
    ("io_kind.connection aborted", "connection aborted"),
    ("io_kind.connection refused", "connection refused"),
    ("io_kind.connection reset", "connection reset"),
    (
        "io_kind.failed to write whole buffer",
        "failed to write whole buffer",
    ),
    ("io_kind.host unreachable", "host unreachable"),
    ("io_kind.invalid data", "invalid data"),
    ("io_kind.invalid input parameter", "invalid input parameter"),
    ("io_kind.network down", "network down"),
    ("io_kind.network unreachable", "network unreachable"),
    ("io_kind.not connected", "not connected"),
    ("io_kind.other error", "other error"),
    ("io_kind.permission denied", "permission denied"),
    ("io_kind.timed out", "timed out"),
    ("io_kind.unexpected end of file", "unexpected end of file"),
    ("latency_stage.connect", "connect"),
    ("latency_stage.http", "request"),
    ("latency_stage.resolve", "resolve"),
    ("latency_stage.tls", "handshake"),
    (
        "left_out.group_gone",
        "the other device has no group {group} any more",
    ),
    (
        "left_out.invalid",
        "does not work with the other device's version",
    ),
    (
        "left_out.name_taken",
        "the other device has one of that name",
    ),
    ("line", "line {line}"),
    ("link_pairing.expired", "the pairing code expired"),
    ("link_pairing.locked", "too many wrong codes"),
    ("link_pairing.paired", "paired"),
    (
        "link_pairing.waiting",
        "scan with Rivulet on a phone · {left}",
    ),
    ("link_path.lan", "the local network"),
    ("link_path.tailnet", "Tailscale"),
    ("link_state.asleep", "asleep · {ago}"),
    ("link_state.idle", "seen {ago}"),
    ("link_state.lost", "not connected · {ago}"),
    ("link_state.removed", "removed there"),
    ("link_state.stopped", "VPN off · {ago}"),
    ("link_state.stopped/computer", "kernel stopped · {ago}"),
    ("mode.direct", "Direct"),
    ("mode.global", "Global"),
    ("mode.rule", "Rules"),
    ("peer.app", "app"),
    ("peer.remote", "remote"),
    ("probe.connects", "connects"),
    ("probe.fails", "does not open"),
    ("probe.opens", "opens"),
    ("probe.slowest", "slowest: {leg}"),
    ("probe_stage.connect_node", "connect to node"),
    ("probe_stage.connect_target", "connect to target"),
    ("probe_stage.handshake", "handshake"),
    ("probe_stage.resolve", "resolve"),
    ("protocol.bittorrent", "BitTorrent"),
    ("protocol.dns", "DNS"),
    ("protocol.http", "HTTP"),
    ("protocol.quic", "QUIC"),
    ("protocol.stun", "STUN"),
    ("protocol.tls", "TLS"),
    ("scope.access", "this carrier access"),
    ("scope.carrier", "the carrier"),
    ("scope.device", "this device"),
    ("scope.local_network", "this network"),
    ("scope.name", "this name"),
    ("scope.node_instance", "this node"),
    ("side.client", "client"),
    ("side.download", "download"),
    ("side.upload", "upload"),
    ("state_store.attention", "attention items"),
    ("state_store.config_history", "configuration history"),
    ("state_store.fakeip_mapping", "FakeIP mapping"),
    ("state_store.insight", "network insights"),
    ("state_store.latency_results", "latency results"),
    ("state_store.managed_status", "managed configuration status"),
    ("state_store.network_conclusions", "network conclusions"),
    ("state_store.network_key", "network identifier key"),
    ("state_store.network_names", "network names"),
    ("state_store.overlays", "temporary modifications"),
    ("state_store.rule_hits", "rule matches"),
    ("state_store.rule_set_retry", "rule set retry times"),
    ("state_store.runtime_state", "runtime state"),
    (
        "state_store.service_catalog_retry",
        "service catalog retry times",
    ),
    ("state_store.subscription_retry", "subscription retry times"),
    ("state_store.timeline", "timeline"),
    ("state_store.traffic_history", "traffic history"),
    ("strength.strongest", "strongest"),
    ("strength.weakest", "weakest"),
    ("switch.off", "off"),
    ("tailscale_state.needs_approval", "waiting for approval"),
    ("tailscale_state.needs_login", "needs login"),
    ("tailscale_state.running", "running"),
    ("tailscale_state.starting", "starting"),
    ("update_phase.available", "update available"),
    ("update_phase.checking", "checking for updates"),
    ("update_phase.current", "up to date"),
    ("update_phase.downloading", "downloading update"),
    ("update_phase.failed", "update failed"),
    ("update_phase.no_source", "no update source"),
    ("update_phase.ready", "download verified"),
    ("update_phase.unchecked", "not checked yet"),
    ("update_phase.unpublished", "no release published yet"),
    (
        "update_phase.unsupported",
        "updates unsupported on this platform",
    ),
];

/// App 自己的消息
pub const MESSAGE: &[(&str, &str)] = &[
    ("add_nodes_to", "add nodes to {name}"),
    ("command_intro_agree", "yes"),
    ("command_intro_ask", "use Rivulet to see why GitHub is slow"),
    ("command_intro_change", "switched proxy to osaka"),
    ("command_intro_done", "done, GitHub is 4 times as fast."),
    (
        "command_intro_finding",
        "it is the node tokyo; osaka in the same group is much faster. Switch?",
    ),
    ("command_intro_try", "copy one to try"),
    (
        "command_intro_try_1",
        "use Rivulet to see what is using the bandwidth",
    ),
    (
        "command_intro_try_2",
        "use Rivulet to find the fastest node and switch to it",
    ),
    (
        "command_intro_try_3",
        "use Rivulet to send YouTube through a node in Japan",
    ),
    ("compare_differs", "different"),
    ("compare_less", "less: {names}"),
    ("compare_more", "more: {names}"),
    ("compare_order", "in another order"),
    ("compare_other", "different: {names}"),
    ("customize", "make it custom…"),
    (
        "customize_nodes_fixed",
        "The configuration becomes your own: its rules no longer follow the provider, and {count} nodes no longer update. It can follow the provider again later.",
    ),
    (
        "customize_nodes_update",
        "The configuration becomes your own: its rules no longer follow the provider, its nodes keep updating. It can follow the provider again later.",
    ),
    (
        "customize_source_gone",
        "The nodes of {name} go too, and the configuration becomes your own: its rules no longer follow the provider. It can follow the provider again later.",
    ),
    ("customize_title", "change this configuration?"),
    (
        "download.cached",
        "Server declined the request, still using content from {time}",
    ),
    ("endpoint_add", "add Tailscale or WireGuard"),
    ("endpoint_own_server", "Tailscale (own server)…"),
    ("endpoint_remove", "delete {type} {endpoint}?"),
    ("follow_again", "follow the provider again…"),
    (
        "follow_again_drops",
        "Your changes to its rules, groups and nodes are dropped. The history still has them.",
    ),
    ("follow_again_title", "follow the provider again?"),
    ("followed_again", "follows the provider again"),
    (
        "group_picks_fallback",
        "{group} uses the first node that works by itself",
    ),
    (
        "group_picks_urltest",
        "{group} uses the fastest node by itself",
    ),
    ("guide_follow", "follow another computer"),
    ("guide_more", "next"),
    ("guide_phone", "use it on a phone too"),
    ("guide_reach_manual", "set up by hand"),
    ("guide_reach_proxy", "browsers and most apps"),
    ("guide_reach_tun", "every app"),
    ("history_final", "the default is now {outbound}"),
    ("history_overlay_expired", "expired: {note}"),
    ("history_overlay_undone", "undid: {note}"),
    ("history_rule_blocked", "{what} is blocked"),
    ("history_rule_disabled", "disabled the rule for {what}"),
    ("history_rule_enabled", "enabled the rule for {what}"),
    (
        "history_rule_footer",
        "changed the comment below rules {first}–{last}",
    ),
    (
        "history_rule_heading",
        "changed the heading of rules {first}–{last}",
    ),
    ("history_rule_modified", "changed the rule for {what}"),
    ("history_rule_note", "changed the comment on rule {first}"),
    ("history_rule_removed", "removed the rule for {what}"),
    ("history_rule_some", "some connections"),
    ("history_rule_to", "{what} goes by {outbound}"),
    ("history_rules_added", "added {count} rules"),
    ("history_rules_disabled", "disabled {count} rules"),
    ("history_rules_enabled", "enabled {count} rules"),
    ("history_rules_modified", "changed {count} rules"),
    ("history_rules_moved", "changed the order of the rules"),
    ("history_rules_removed", "removed {count} rules"),
    ("history_source_added", "added {count} nodes from {name}"),
    ("history_source_added/unknown", "added {name}"),
    ("history_source_modified", "changed {name}"),
    (
        "history_source_removed",
        "removed {count} nodes from {name}",
    ),
    ("history_source_removed/unknown", "removed {name}"),
    ("history_switched", "switched to {profile}"),
    ("import_expired", "the subscription has expired"),
    ("import_new", "import as a new configuration"),
    ("imported_using", "imported, now using {name}"),
    ("link_add", "add a device"),
    ("link_allow_follow", "may follow"),
    ("link_code_withdrawn", "the pairing code was withdrawn"),
    ("link_copy_code", "copy the pairing code"),
    ("link_copy_command", "copy the command"),
    ("link_disallow", "Stop Allowing"),
    ("link_enter_code", "enter a pairing code"),
    ("link_followed", "followed by {devices}"),
    ("link_followed/many", "followed by {count} devices"),
    ("link_follows", "follows {profile}"),
    ("link_lets_look", "allows access"),
    ("link_lets_manage", "allows access and changes"),
    ("link_may_look", "can be looked at"),
    ("link_new_code", "new pairing code"),
    ("link_open", "may look at this device"),
    ("link_remove", "remove {device}?"),
    (
        "link_remove/body",
        "it is disconnected and has to be paired again",
    ),
    ("link_show_code", "show a pairing code"),
    ("link_viewing", "looking now"),
    ("link_viewing_by", "{name} · {viewer}"),
    ("link_viewing_here", "looking at this device"),
    (
        "link_viewing_here/lately",
        "looked at this device a moment ago",
    ),
    ("local_network", "local network unreachable"),
    (
        "local_network/body",
        "{address} · no Nearby devices permission",
    ),
    ("nodes_added", "added {count} nodes to {name}"),
    ("notify_problems", "notify me of problems"),
    ("open_source_licenses", "Open source licenses"),
    ("profile_editing", "changing {name}"),
    (
        "profile_exists",
        "{name} was here already and is up to date now",
    ),
    ("profile_other_gone", "{name} was renamed or removed"),
    ("profile_other_used", "{name} is in use now"),
    ("profile_own", "custom"),
    ("profile_provider", "subscription"),
    ("profile_unused", "not in use"),
    ("quit", "quit"),
    ("quit_stop", "stop and quit"),
    (
        "remove_empty",
        "These groups have no other member and go too: {groups}.",
    ),
    ("remove_field", "{field} of {name} is {to}"),
    ("remove_final", "the default is {to}"),
    ("remove_first", "Change these first: {places}."),
    ("remove_leaves", "These groups no longer use it: {groups}."),
    ("remove_nodes", "Its nodes go with it."),
    ("remove_rule", "rule {n} goes to {to}"),
    ("remove_rule/named", "rule {n} {name} goes to {to}"),
    ("reroute_always", "always"),
    ("reroute_app", "every connection of {app}"),
    ("reroute_blocked", "{target} is blocked for {duration}"),
    ("reroute_blocked_always", "{target} is blocked from now on"),
    ("reroute_domain", "{domain} and its subdomains"),
    ("reroute_exact", "only {host}"),
    ("reroute_site", "every domain of {site}"),
    ("rerouted", "{target} goes by {outbound} for {duration}"),
    ("rerouted_always", "{target} goes by {outbound} from now on"),
    ("rule.add_note", "Add comment"),
    (
        "rule.affected",
        "Recent connections that would change route",
    ),
    (
        "rule.all_prompt",
        "A rule with no conditions matches all connections that reach it",
    ),
    ("rule.changed", "Unsaved changes to “{name}”"),
    ("rule.edit_above", "Edit comment above"),
    ("rule.edit_note", "Edit comment"),
    ("rule.forever", "Always, save to configuration"),
    ("rule.new_note_prompt", "This comment hasn’t been saved"),
    ("rule.note_above", "Add comment above"),
    ("rule.note_group", "Add a comment to these rules"),
    ("rule.note_prompt", "Unsaved changes to the comment"),
    ("rule.other", "Other conditions…"),
    ("rule.rule_prompt", "This rule hasn’t been added"),
    ("rule.set_prompt", "This rule set hasn’t been added"),
    (
        "source_exists",
        "{name} is in it already and is up to date now",
    ),
    ("still_running", "the proxy keeps running"),
    (
        "tailscale_about",
        "Connects your devices in a private network that works from anywhere. Log in to the same Tailscale account on each",
    ),
    ("tailscale_start_login", "start the VPN and log in"),
    ("update.current", "up to date"),
    ("update.daily", "check for updates automatically"),
    ("update.download", "download"),
    ("update.downloading", "downloading {percent}"),
    ("update.incomplete", "download incomplete"),
    ("update.new", "Rivulet {version} is available"),
    ("update.ready", "ready to install"),
    ("update.title", "software update"),
    ("use_again", "go back to {name}"),
    ("vpn_revoked", "VPN disconnected"),
    (
        "vpn_revoked/body",
        "another VPN or the system settings turned Rivulet off",
    ),
    ("vpn_stopped", "the system stopped Rivulet"),
    ("windows_license_terms", "Rivulet and Windows components"),
];

/// The phrase of `key` in `family`.
pub fn get(family: &[(&str, &'static str)], key: &str) -> Option<&'static str> {
    family
        .binary_search_by(|(k, _)| (*k).cmp(key))
        .ok()
        .map(|i| family[i].1)
}

/// `phrase` with its `{name}`s filled from `args`; a ` · ` part with a placeholder that has no
/// value is left out.
pub fn fill(phrase: &str, args: &[(&str, &str)]) -> String {
    phrase
        .split(" · ")
        .filter_map(|part| {
            let mut out = String::new();
            let mut rest = part;
            while let Some(open) = rest.find('{') {
                let close = rest[open..].find('}')? + open;
                let name = &rest[open + 1..close];
                let value = args
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map(|(_, v)| *v)
                    .filter(|v| !v.is_empty())?;
                out.push_str(&rest[..open]);
                out.push_str(value);
                rest = &rest[close + 1..];
            }
            out.push_str(rest);
            Some(out)
        })
        .collect::<Vec<_>>()
        .join(" · ")
}
