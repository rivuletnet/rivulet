package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Dns
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.navigation.NavHostController
import dev.rivulet.app.logic.EndpointKind
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.JsonText
import dev.rivulet.app.logic.WireGuardKey
import dev.rivulet.app.logic.WireGuardView
import dev.rivulet.app.model.EndpointModel
import kotlinx.coroutines.delay

/**
 * A WireGuard endpoint's page, laid out as the Tailscale page is: a card for this device (its
 * state, address, listen port, peers online, the traffic through it, the gear), then the peers,
 * one line each. Not working here is one of the card's states, with 设置.
 */
@Composable
fun WireGuardScreen(model: EndpointModel, name: String, contentPadding: PaddingValues, settings: () -> Unit, open: (String) -> Unit) {
    val store = model.store
    // Handshakes and traffic counters change without events: read them again while shown.
    LaunchedEffect(store.status.isOpen) {
        while (store.status.isOpen) {
            model.refresh()
            delay(3000)
        }
    }
    val wg = model.wireGuard(name) ?: return
    // Its figures stand over the peers, and come with them.
    if (store.status.isOpen && !model.loaded) return Loading(true, contentPadding)
    val now = System.currentTimeMillis()
    LazyColumn(
        contentPadding = PaddingValues(top = contentPadding.calculateTopPadding() + 8.dp, bottom = contentPadding.calculateBottomPadding() + 16.dp),
    ) {
        item { Box(Modifier.padding(start = 16.dp, end = 16.dp, bottom = 8.dp)) { WireGuardCard(model, wg, settings) } }
        if (wg.peers.isEmpty()) {
            item {
                Box(Modifier.fillMaxWidth().padding(32.dp), contentAlignment = Alignment.Center) {
                    Text(tr(S.no_peers_yet), color = MaterialTheme.colorScheme.onSurfaceVariant)
                }
            }
        }
        items(wg.peers, key = { it.publicKey }) { p ->
            WireGuardPeerLine(p, now) { open(p.publicKey) }
            Hairline(Modifier.padding(start = 56.dp))
        }
    }
}

@Composable
private fun WireGuardCard(model: EndpointModel, wg: WireGuardView, settings: () -> Unit) {
    val colors = Data.colors
    val dot = when {
        !wg.works -> colors.reject
        wg.error != null -> colors.danger
        wg.state == "running" -> colors.ok
        else -> colors.t4
    }
    RaisedCard(Modifier.fillMaxWidth()) {
        Column(Modifier.padding(start = 16.dp, end = 4.dp, top = 6.dp, bottom = 14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                StatusDot(dot)
                Spacer(Modifier.width(8.dp))
                Text(wg.stateText, style = MaterialTheme.typography.titleLarge, modifier = Modifier.weight(1f))
                IconButton(onClick = settings) { Icon(ObjectIcons.Settings, contentDescription = tr(S.settings), tint = MaterialTheme.colorScheme.onSurfaceVariant) }
            }
            Column(Modifier.padding(start = 18.dp, end = 12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                if (!wg.works) {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        if (wg.missing.isNotEmpty()) {
                            val fields = model.store.catalog.deviceEndpointFields()
                            Caption(tr(S.missing) + wg.missing.joinToString(Format.listSeparator) { fields[it]?.title ?: it }, Modifier.weight(1f, fill = false))
                        }
                        QuietButton(onClick = settings) { Text(tr(S.settings)) }
                    }
                    return@Column
                }
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(14.dp)) {
                    wg.addresses.firstOrNull()?.let { CopyText(it) }
                    Caption((wg.boundPort ?: wg.listenPort)?.let { tr(S.port_value, it) } ?: tr(S.automatic_port))
                    Caption(tr(S.online_total_peers, wg.onlinePeers ?: "—", wg.peers.size))
                }
                if (wg.uploaded != null || wg.downloaded != null) {
                    Caption(
                        listOfNotNull(
                            "↓ ${Format.bytes(wg.downloaded ?: 0)}", "↑ ${Format.bytes(wg.uploaded ?: 0)}",
                            wg.activeFlows?.takeIf { it > 0 }?.let { tr(S.connections_count, it) },
                        ).joinToString("  "),
                    )
                }
                wg.error?.let { Text(it, color = colors.danger, style = MaterialTheme.typography.bodyMedium, maxLines = 3, overflow = TextOverflow.Ellipsis) }
            }
        }
    }
}

/** One peer: its key's start and end, its allowed addresses in grey; at the right its last
 * handshake over its traffic. */
@Composable
private fun WireGuardPeerLine(p: WireGuardView.Peer, now: Long, onClick: () -> Unit) {
    Row(
        Modifier.fillMaxWidth().clickable(onClick = onClick).padding(horizontal = 16.dp, vertical = 10.dp).alpha(if (p.online == true) 1f else 0.5f),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(Icons.Outlined.Dns, contentDescription = null, tint = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.size(22.dp))
        Spacer(Modifier.width(18.dp))
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(WireGuardKey.short(p.publicKey), fontFamily = FontFamily.Monospace, fontWeight = FontWeight.Medium, style = MaterialTheme.typography.bodyLarge, maxLines = 1)
            Caption(listOfNotNull(p.endpoint ?: tr(S.waiting_for_peer), p.allowedIps.joinToString(", ").ifEmpty { null }).joinToString(" · "))
        }
        Spacer(Modifier.width(8.dp))
        Column(horizontalAlignment = Alignment.End, verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(p.lastHandshakeMs?.let { Format.ago(it, now) } ?: "—", style = MaterialTheme.typography.bodyMedium.tabular)
            if (p.received != null && p.sent != null) Caption("↓ ${Format.bytes(p.received)} ↑ ${Format.bytes(p.sent)}")
        }
    }
}

/** A WireGuard peer: its key, where it is and what it is let through, then its state. */
@Composable
fun WireGuardPeerScreen(model: EndpointModel, endpoint: String, key: String, nav: NavHostController) {
    LaunchedEffect(Unit) {
        while (true) {
            model.refresh()
            delay(3000)
        }
    }
    var last by remember { mutableStateOf<WireGuardView.Peer?>(null) }
    val current = model.wireGuard(endpoint)?.peers?.firstOrNull { it.publicKey == key }
    if (current != null) last = current
    val p = current ?: last
    SubScaffold(WireGuardKey.short(key), nav, wash = Wash.Page) { padding ->
        if (p == null) {
            if (model.store.waits) return@SubScaffold Loading(true, padding)
            Box(Modifier.fillMaxSize().padding(padding), contentAlignment = Alignment.Center) { Text(tr(S.no_longer_configured), color = MaterialTheme.colorScheme.onSurfaceVariant) }
            return@SubScaffold
        }
        val now = System.currentTimeMillis()
        LazyColumn(
            contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = padding.calculateTopPadding() + 8.dp, bottom = padding.calculateBottomPadding() + 16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            item {
                Block(tr(S.peer_label)) {
                    Row { Key(tr(S.public_key)); CopyText(p.publicKey) }
                    p.endpoint?.let { Row { Key(tr(S.peer_address)); CopyText(it) } } ?: Fact(tr(S.peer_address), tr(S.waiting_for_peer), KEY_WIDTH)
                    Fact(tr(S.pre_shared_key), if (p.hasPreSharedKey) tr(S.present) else tr(S.none_label), KEY_WIDTH)
                    Fact(tr(S.keepalive), p.keepalive?.let { tr(S.every_s, it) } ?: tr(S.don_t_send), KEY_WIDTH)
                    p.reserved?.let { Fact(tr(S.reserved_bytes), JsonText.text(it), KEY_WIDTH) }
                }
            }
            item {
                Block(tr(S.allowed_addresses)) {
                    p.allowedIps.forEach { Text(it, style = MaterialTheme.typography.bodyMedium.tabular) }
                }
            }
            item {
                Block(tr(S.status)) {
                    Row {
                        Key(tr(S.connections))
                        when (p.online) {
                            true -> Text(tr(S.online), color = Data.colors.ok)
                            false -> Text(tr(S.offline), color = MaterialTheme.colorScheme.onSurfaceVariant)
                            null -> Text("—")
                        }
                    }
                    Fact(tr(S.last_handshake), p.lastHandshakeMs?.let { Format.ago(it, now) } ?: "—", KEY_WIDTH)
                    Fact(tr(S.rx), p.received?.let { Format.bytes(it) } ?: "—", KEY_WIDTH)
                    Fact(tr(S.tx), p.sent?.let { Format.bytes(it) } ?: "—", KEY_WIDTH)
                }
            }
        }
    }
}

@Composable
private fun Key(text: String) {
    Text(text, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.width(KEY_WIDTH))
}

/** Wide enough for 预共享密钥. */
private val KEY_WIDTH = 104.dp
