# Glossary

| Term | Meaning |
| --- | --- |
| Configuration | A file describing nodes, groups, rules, and DNS. Also called shared configuration because multiple devices can use it |
| Device settings | Settings specific to one device, including listening ports, traffic capture, and keys |
| Destination | A node, group, endpoint, `direct` (Direct), or `block` (Block) selected to handle a connection |
| Final route | Destination for unmatched connections, specified by top-level `final` |
| Capture | Bringing app traffic into Rivulet via a [proxy port, system proxy, or TUN](guide/capture.md) |
| TUN | A virtual network interface that captures all traffic routed to it |
| Endpoint | A Tailscale or WireGuard network that this device joins under its own identity |
| Manual group | A `selector` group whose member you choose |
| Automatic group | A `urltest` or `fallback` group selecting a member based on test results |
| Managed configuration | A complete configuration maintained by a provider and refreshed by the kernel from a URL |
| Rule set | Domains or addresses grouped for reference by rules |
| Mode | A name you can switch at runtime and match with a `mode` condition |
| Temporary change | An overlay on the configuration with optional expiration, kept out of the file |
| Hot reload | Applying a configuration without restarting the kernel, preserving unchanged components and existing connections |
| Insights | [Long-term performance and problems](guide/insight.md) derived from real connections |
| First byte | Time from accepting a connection to receiving the first data from the site |
| Pairing | Exchanging device keys to enable encrypted communication. Grants no permissions by itself |
| Allow access | Permit a [paired device](guide/devices.md) to view local status, connections, and access history |
| Follow | Use and automatically refresh a configuration from another computer |
| Standby | The kernel stops listening and capturing without exiting. See [Standby](guide/running.md#standby) |
| Inference | The kernel derives omitted settings from the configuration and current network |
| FakeIP | A virtual address the kernel returns to an app and maps back to a domain when a connection arrives |
| Sniffing | Identifying a domain or protocol from an app's initial data |
| Unified latency | Duration of the second test request on the same connection, excluding connection setup |
