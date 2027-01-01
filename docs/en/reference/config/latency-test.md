# Latency tests

A latency test measures the time to reach a URL through a node. Manual tests and [automatic groups](groups.md#automatic-selection) share these settings. The defaults usually suffice.

```jsonc
"latency_test": { "url": "https://probe.example.org/", "timeout": "5s" }
```

## Two measurements

Each test sends two consecutive `HEAD` requests to `url` through the node and reports two timings.

- **Unified latency** measures the second request on the same connection, roughly one round trip through the node to the test URL. It excludes handshakes, allowing comparisons across protocols. It corresponds to mihomo's `unified-delay`. The app and automatic groups use this value.
- **New connection** measures the time from connection start to the first response, including resolution and handshakes. Reusing a session can lower the result.

A 2xx or 3xx response counts as success. Redirects are never followed. If the second request fails, the test still succeeds without a unified latency value.

## Test scope

Up to ten nodes run concurrently. Nested groups expand into individual nodes, each tested once. Results persist locally across restarts and clear when a node changes or is removed.

Run `rivulet nodes test` for a manual test. Add `-v` for separate resolution, connection, and handshake timings.

Network changes cancel queued and active tests. Manual tests still return in order. Canceled entries show errors and stay out of the node's test history. Active automatic groups retest once the new network passes validation.

Tailscale endpoints can test only tailnet addresses unless they use an exit node for external access.

## Parameters

<!-- fields:latency_test -->

### `timeout`

Optional, string. Default is `5s`.

Timeout per test, including connection setup. Maximum `1m`.

### `url`

Optional, string. Default is `https://www.gstatic.com/generate_204`.

Test URL beginning with `http://` or `https://`.

<!-- /fields -->
