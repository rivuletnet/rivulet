package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import androidx.compose.foundation.background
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
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Bedtime
import androidx.compose.material.icons.outlined.Computer
import androidx.compose.material.icons.outlined.ContentCopy
import androidx.compose.material.icons.outlined.DesktopWindows
import androidx.compose.material.icons.outlined.Dns
import androidx.compose.material.icons.outlined.ExpandLess
import androidx.compose.material.icons.outlined.ExpandMore
import androidx.compose.material.icons.outlined.FilterList
import androidx.compose.material.icons.outlined.Lan
import androidx.compose.material.icons.outlined.LaptopMac
import androidx.compose.material.icons.outlined.PhoneAndroid
import androidx.compose.material.icons.outlined.PhoneIphone
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material.icons.outlined.SyncAlt
import androidx.compose.material.icons.outlined.Tv
import androidx.compose.material.icons.rounded.Bolt
import androidx.compose.material.icons.rounded.Check
import androidx.compose.material.icons.rounded.FiberManualRecord
import androidx.compose.material.icons.rounded.Warning
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.rivulet.app.logic.DeviceShape
import dev.rivulet.app.logic.EndpointKind
import dev.rivulet.app.logic.EndpointText
import dev.rivulet.app.logic.ExitNodeText
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.Labels
import dev.rivulet.app.logic.PeerText
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.ReasonText
import dev.rivulet.app.logic.Taildrop
import dev.rivulet.app.logic.TailscaleText
import dev.rivulet.app.logic.shortTailnetName
import dev.rivulet.app.model.TailscaleModel
import dev.rivulet.control.TaildropSendState
import dev.rivulet.control.TaildropSending
import dev.rivulet.control.TailscalePath
import dev.rivulet.control.TailscalePeer
import dev.rivulet.control.TailscaleState
import dev.rivulet.control.TailscaleStatus
import kotlin.math.roundToLong
import kotlinx.coroutines.delay

/**
 * A Tailscale endpoint's page: a card for this device (its state, address, how many devices are
 * online and direct, the exit node menu, the gear), then the tailnet's devices, one line each,
 * under a search field and a filter menu. Tapping one opens its details.
 */
@Composable
fun TailscaleScreen(model: TailscaleModel, name: String, contentPadding: PaddingValues, start: () -> Unit, settings: () -> Unit, open: (TailscalePeer) -> Unit) {
    val store = model.store
    val uri = LocalUriHandler.current
    // Latencies and traffic counters change without events: read them again while shown.
    LaunchedEffect(store.status.isOpen) {
        while (store.status.isOpen) {
            delay(3000)
            store.loadTailscale()
        }
    }
    // A new endpoint's login: asked for, then its page opened in the browser.
    LaunchedEffect(store.tailscale) { model.continueLogin()?.let { runCatching { uri.openUri(it) } } }
    val ts = model.status(name)
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(store.tailscale) { now = System.currentTimeMillis() }
    val shown = model.shown(name)
    if (ts == null && store.status.isOpen && !store.tailscaleAsked) return Loading(true, contentPadding)
    LazyColumn(
        contentPadding = PaddingValues(top = contentPadding.calculateTopPadding() + 8.dp, bottom = contentPadding.calculateBottomPadding() + 16.dp),
    ) {
        item { Box(Modifier.padding(horizontal = 16.dp)) { TailscaleCard(model, name, ts, start.takeIf { !store.status.isOpen }, settings) } }
        if (ts != null && (ts.state == TailscaleState.Running || ts.peers.isNotEmpty())) {
            item { DeviceBar(model, ts, shown.size) }
            if (shown.isEmpty()) {
                item {
                    Box(Modifier.fillMaxWidth().padding(32.dp), contentAlignment = Alignment.Center) {
                        Text(if (ts.peers.isEmpty()) tr(S.no_devices_yet) else tr(S.no_matching_devices), color = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                }
            }
            items(shown, key = { it.id }) { p ->
                PeerLine(model, ts, p, now) { open(p) }
                Hairline(Modifier.padding(start = 56.dp))
            }
        }
    }
}

@Composable
internal fun Centered(padding: PaddingValues, title: String) {
    Column(
        Modifier.fillMaxSize().padding(padding).padding(32.dp),
        verticalArrangement = Arrangement.spacedBy(8.dp, Alignment.CenterVertically),
        horizontalAlignment = Alignment.CenterHorizontally,
    ) {
        Icon(ObjectIcons.Tailscale, contentDescription = null, tint = Data.colors.t4, modifier = Modifier.size(40.dp))
        Text(title, style = MaterialTheme.typography.titleMedium)
    }
}

/** This device on the tailnet: its state and what to do about it; the exit node; the gear for
 * the settings and the › for the secondary facts. Not working here is one of its states, and so
 * is the VPN being off ([start] turns it on). */
@Composable
private fun TailscaleCard(model: TailscaleModel, name: String, ts: TailscaleStatus?, start: (() -> Unit)?, settings: () -> Unit) {
    val store = model.store
    val colors = Data.colors
    val context = LocalContext.current
    val uri = LocalUriHandler.current
    val missing = DeviceShape.missing(name, store.facts).orEmpty()
    val unavailable = start == null && EndpointText.unavailable(name, store.runtime, store.facts)
    // One just added goes on to its login once it runs.
    val login = start != null && model.loggingIn == name
    var more by rememberSaveable { mutableStateOf(false) }
    val running = !unavailable && ts?.state == TailscaleState.Running
    RaisedCard(Modifier.fillMaxWidth()) {
        Column(Modifier.padding(start = 16.dp, end = 4.dp, top = 6.dp, bottom = 14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            // All of the line opens the facts, not its arrow alone.
            val unfold = if (running) Modifier.clickable(role = Role.Button, onClickLabel = if (more) tr(S.collapse) else tr(S.expand)) { more = !more } else Modifier
            Row(unfold, verticalAlignment = Alignment.CenterVertically) {
                val (dot, title) = when {
                    unavailable -> colors.reject to Phrase.bare(Phrase.reason("config.device_identity_missing"))
                    login -> colors.temporary to Labels.tailscaleState(TailscaleState.NeedsLogin)
                    ts == null -> colors.t4 to tr(S.not_started)
                    ts.error != null -> colors.danger to Labels.tailscaleState(ts.state)
                    running -> colors.ok to (ts.node?.let { shortTailnetName(it.name, ts.magicDnsSuffix) } ?: Labels.tailscaleState(ts.state))
                    else -> colors.temporary to Labels.tailscaleState(ts.state)
                }
                StatusDot(dot)
                Spacer(Modifier.width(8.dp))
                Text(title, style = MaterialTheme.typography.titleLarge, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                IconButton(onClick = settings) { Icon(ObjectIcons.Settings, contentDescription = tr(S.settings), tint = MaterialTheme.colorScheme.onSurfaceVariant) }
                if (running) {
                    Box(Modifier.size(48.dp), contentAlignment = Alignment.Center) {
                        Icon(if (more) Icons.Outlined.ExpandLess else Icons.Outlined.ExpandMore, contentDescription = null, tint = MaterialTheme.colorScheme.onSurfaceVariant)
                    }
                }
            }
            Column(Modifier.padding(start = 18.dp, end = 12.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                when {
                    start != null -> Button(onClick = start) { Text(if (login) Phrase.message("tailscale_start_login") else tr(S.start_vpn)) }
                    unavailable -> Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        if (missing.isNotEmpty()) {
                            val fields = store.catalog.deviceEndpointFields()
                            Caption(tr(S.missing) + missing.joinToString(Format.listSeparator) { fields[it]?.title ?: it }, Modifier.weight(1f, fill = false))
                        }
                        QuietButton(onClick = settings) { Text(tr(S.settings)) }
                    }
                    ts == null -> Unit
                    running -> Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(14.dp)) {
                        ts.node?.addresses?.firstOrNull()?.let { CopyText(it) }
                        Caption(tr(S.online_direct_total, TailscaleText.onlinePeers(ts), TailscaleText.directPeers(ts), ts.peers.size))
                    }
                    ts.state == TailscaleState.NeedsLogin -> {
                        val url = ts.loginUrl
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            if (url != null) {
                                Button(onClick = { runCatching { uri.openUri(url) } }) { Text(Phrase.button("login")) }
                                QuietButton(onClick = { copy(context, tr(S.sign_in_link), url) }) { Text(tr(S.copy_link)) }
                            } else {
                                Button(onClick = { model.login(name) }) { Text(Phrase.button("login")) }
                            }
                        }
                        model.loginFailures[name]?.let { Caption(it, color = colors.danger, maxLines = 3) }
                    }
                    ts.state == TailscaleState.Starting -> CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
                    else -> Unit
                }
                if (!unavailable && ts?.error != null) {
                    val text = ts.code?.let { ReasonText.text(it, ts.params.orEmpty(), ts.error!!) } ?: ts.error!!
                    Text(text, color = colors.danger, style = MaterialTheme.typography.bodyMedium, maxLines = 3, overflow = TextOverflow.Ellipsis)
                }
                if (running) ExitNodeControl(model, ts!!)
                if (running && more) Facts(ts!!)
            }
        }
    }
}

/** The exit node as a menu: none, or one of the devices offering it; a small 恢复 brings back
 * the configured one when the app's choice is another. */
@Composable
private fun ExitNodeControl(model: TailscaleModel, ts: TailscaleStatus) {
    val options = ExitNodeText.options(ts)
    val current = ExitNodeText.current(ts)
    if (options.isEmpty() && current == null) return
    val restorable = ExitNodeText.restorable(ts)
    var open by remember { mutableStateOf(false) }
    Row(verticalAlignment = Alignment.CenterVertically) {
        Text(tr(S.exit_node), color = MaterialTheme.colorScheme.onSurfaceVariant, style = MaterialTheme.typography.bodyMedium)
        val exit = ts.exitNode
        if (exit != null && ts.exitNodeOff != true && !exit.usable) {
            Spacer(Modifier.width(6.dp))
            Icon(Icons.Rounded.Warning, contentDescription = exit.problem ?: tr(S.unavailable), tint = Data.colors.reject, modifier = Modifier.size(16.dp))
        }
        Spacer(Modifier.weight(1f))
        if (restorable != null) TextButton(onClick = { model.setExitNode(null, ts.name) }) { Text(tr(S.restore, restorable)) }
        Box {
            val shown = when {
                current == null -> tr(S.don_t_use)
                current.startsWith("?") -> current.drop(1)
                else -> ts.peers.firstOrNull { it.id == current }?.let { shortTailnetName(it.name, ts.magicDnsSuffix) } ?: current
            }
            QuietButton(onClick = { open = true }, contentPadding = PaddingValues(start = 14.dp, end = 8.dp)) {
                Text(shown, maxLines = 1, overflow = TextOverflow.Ellipsis)
                Icon(Icons.Outlined.ExpandMore, contentDescription = null, modifier = Modifier.size(18.dp))
            }
            Menu(expanded = open, onDismissRequest = { open = false }) {
                DropdownMenuItem(text = { Text(tr(S.don_t_use)) }, trailingIcon = { if (current == null) Icon(Icons.Rounded.Check, contentDescription = null) }, onClick = {
                    open = false
                    if (current != null) model.chooseExitNode(null, ts)
                })
                Hairline()
                options.forEach { p ->
                    DropdownMenuItem(
                        text = { Text(shortTailnetName(p.name, ts.magicDnsSuffix)) },
                        trailingIcon = { if (p.id == current) Icon(Icons.Rounded.Check, contentDescription = null) },
                        enabled = p.online != false || p.id == current,
                        onClick = {
                            open = false
                            if (p.id != current) model.chooseExitNode(p, ts)
                        },
                    )
                }
            }
        }
    }
}

/** MagicDNS, files, the local network, port mapping, the home relay, the account. */
@Composable
private fun Facts(ts: TailscaleStatus) {
    val rows = buildList {
        ts.magicDnsSuffix?.let { add("MagicDNS" to it) }
        ts.taildrop?.let { add(tr(S.files) to TailscaleText.taildrop(it)) }
        ts.exitNode?.takeIf { ts.exitNodeOff != true }?.let { add(tr(S.local_network) to if (it.allowLanAccess) Phrase.direct else tr(S.via_exit_node)) }
        ts.portMapping?.let { add(tr(S.port_mapping) to ExitNodeText.portMapping(it)) }
        (ts.homeRelayName ?: ts.homeRelay)?.let { add(tr(S.primary_relay) to it) }
        ts.node?.user?.let { add(tr(S.account) to it) }
        ts.node?.keyExpiryMs?.let { add(tr(S.key_expires) to Format.date(it)) }
        ts.wakeRelay?.let { add(tr(S.after_wake) to ReasonText.text(it.code, it.params, it.code.raw)) }
    }
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Hairline()
        rows.forEach { (k, v) -> Fact(k, v, keyWidth = 84.dp) }
    }
}

/** The search field, the filter menu and the count. */
@Composable
private fun DeviceBar(model: TailscaleModel, ts: TailscaleStatus, shown: Int) {
    var open by remember { mutableStateOf(false) }
    Row(Modifier.padding(start = 16.dp, end = 8.dp, top = 12.dp, bottom = 4.dp), verticalAlignment = Alignment.CenterVertically) {
        FindField(model.search, Modifier.weight(1f), tr(S.name_address_tag)) { model.search = it }
        Box {
            val f = model.filter
            IconButton(onClick = { open = true }) {
                Icon(Icons.Outlined.FilterList, contentDescription = f.summary ?: tr(S.filter), tint = if (f.isEmpty) MaterialTheme.colorScheme.onSurfaceVariant else Data.colors.accent)
            }
            Menu(expanded = open, onDismissRequest = { open = false }) {
                listOf(
                    Triple(tr(S.online_only), f.online) { model.filter = f.copy(online = !f.online) },
                    Triple(tr(S.can_act_as_exit_node), f.exit) { model.filter = f.copy(exit = !f.exit) },
                    Triple(tr(S.can_receive_files), f.files) { model.filter = f.copy(files = !f.files) },
                ).forEach { (title, on, flip) ->
                    DropdownMenuItem(text = { Text(title) }, trailingIcon = { if (on) Icon(Icons.Rounded.Check, contentDescription = null) }, onClick = flip)
                }
            }
        }
        Text(
            if (model.narrowed) tr(S.devices, shown, ts.peers.size) else tr(S.devices_count, ts.peers.size),
            style = MaterialTheme.typography.bodySmall.tabular, color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

/** One device: its system, name and roles, its system and address in grey; at the right its
 * latency and how it is reached, or when it was last online. */
@Composable
private fun PeerLine(model: TailscaleModel, ts: TailscaleStatus, p: TailscalePeer, now: Long, onClick: () -> Unit) {
    val online = p.online == true
    Row(
        Modifier.fillMaxWidth().clickable(onClick = onClick).padding(horizontal = 16.dp, vertical = 10.dp).alpha(if (online) 1f else 0.5f),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(osIcon(p.os), contentDescription = PeerText.osName(p.os), tint = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.size(22.dp))
        Spacer(Modifier.width(18.dp))
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                Text(
                    shortTailnetName(p.name, ts.magicDnsSuffix), style = MaterialTheme.typography.bodyLarge, fontWeight = FontWeight.Medium,
                    maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false),
                )
                Roles(p, 14)
            }
            Caption(PeerText.line(p))
            model.store.taildrop.transferTo(p, ts.name)?.let { TransferLine(it) }
        }
        Spacer(Modifier.width(8.dp))
        PeerReach(p, now)
    }
}

/** A device's roles as small icons: exit node (tinted while in use), subnets. */
@Composable
internal fun Roles(p: TailscalePeer, size: Int) {
    PeerText.roles(p).forEach { r ->
        val (icon, tint, text) = when (r) {
            PeerText.Role.ExitInUse -> Triple(ObjectIcons.Site, Data.colors.accent, tr(S.active_exit_node))
            PeerText.Role.Exit -> Triple(ObjectIcons.Site, Data.colors.t4, tr(S.available_exit_node))
            PeerText.Role.Subnet -> Triple(Icons.Outlined.Lan, Data.colors.t4, tr(S.subnets))
        }
        Icon(icon, contentDescription = text, tint = tint, modifier = Modifier.size(size.dp))
    }
}

/** The latency once, then a direct or relayed mark; idle or last online otherwise. */
@Composable
private fun PeerReach(p: TailscalePeer, now: Long) {
    val style = MaterialTheme.typography.bodyMedium.tabular
    when {
        p.online == null -> Text(tr(S.unknown_status), style = style, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1)
        p.online == false -> Text(PeerText.lastOnline(p, now), style = style, color = MaterialTheme.colorScheme.onSurfaceVariant, maxLines = 1)
        p.path == TailscalePath.Idle || p.latencyMs == null -> Text(tr(S.idle), style = style, color = Data.colors.t4)
        else -> Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(latencyText(p.latencyMs!!), style = style)
            val relayed = p.path == TailscalePath.Relay
            Icon(
                if (relayed) Icons.Outlined.SyncAlt else Icons.Rounded.Bolt, contentDescription = if (relayed) tr(S.relayed) else Phrase.direct,
                tint = if (relayed) Data.colors.temporary else Data.colors.ok, modifier = Modifier.size(14.dp),
            )
        }
    }
}

/** `37 ms`, `<1 ms`. */
internal fun latencyText(ms: Double): String = if (ms < 1) "<1 ${Format.millis}" else "${ms.roundToLong()} ${Format.millis}"

/** Text that copies itself when tapped. */
@Composable
internal fun CopyText(text: String, label: String = text) {
    val context = LocalContext.current
    Row(Modifier.clickable { copy(context, label, text) }, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(text, style = MaterialTheme.typography.bodyMedium.tabular, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false))
        Icon(Icons.Outlined.ContentCopy, contentDescription = tr(S.copy), tint = Data.colors.t4, modifier = Modifier.size(13.dp))
    }
}

/** The peer's system in a rounded square, coloured while it is online. */
@Composable
internal fun OsIcon(p: TailscalePeer, online: Boolean, size: Int = 40) {
    val bg = if (online) MaterialTheme.colorScheme.primaryContainer else MaterialTheme.colorScheme.surfaceContainerHighest
    val fg = if (online) MaterialTheme.colorScheme.onPrimaryContainer else MaterialTheme.colorScheme.onSurfaceVariant
    Box(Modifier.size(size.dp).background(bg, ControlShape), contentAlignment = Alignment.Center) {
        Icon(osIcon(p.os), contentDescription = PeerText.osName(p.os), tint = fg, modifier = Modifier.size((size * 0.55).dp))
    }
}

internal fun osIcon(os: String): ImageVector = when (os.lowercase()) {
    "ios", "ipados" -> Icons.Outlined.PhoneIphone
    "android" -> Icons.Outlined.PhoneAndroid
    "macos", "darwin" -> Icons.Outlined.LaptopMac
    "windows" -> Icons.Outlined.DesktopWindows
    "linux", "freebsd", "openbsd" -> Icons.Outlined.Dns
    "tvos" -> Icons.Outlined.Tv
    else -> Icons.Outlined.Computer
}

/** How a peer is reached: direct green, relayed amber, offline dim. */
@Composable
internal fun ReachChip(r: PeerText.Reach, now: Long) {
    val colors = Data.colors
    val (icon, tint) = when (r) {
        PeerText.Reach.Direct -> Icons.Rounded.Bolt to colors.ok
        is PeerText.Reach.Relay -> Icons.Outlined.SyncAlt to colors.reject
        PeerText.Reach.Idle -> Icons.Rounded.FiberManualRecord to colors.ok
        is PeerText.Reach.Offline, PeerText.Reach.Unknown -> Icons.Outlined.Bedtime to MaterialTheme.colorScheme.onSurfaceVariant
    }
    Surface(shape = RoundedCornerShape(50), color = tint.copy(alpha = 0.13f)) {
        Row(Modifier.padding(horizontal = 9.dp, vertical = 3.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
            Icon(icon, contentDescription = null, tint = tint, modifier = Modifier.size(14.dp))
            Text(PeerText.reachText(r, now), style = MaterialTheme.typography.labelMedium, color = tint, maxLines = 1)
        }
    }
}

/** The latest transfer to a device: its progress, or how it ended. */
@Composable
internal fun TransferLine(t: TaildropSending) {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        if (t.state == TaildropSendState.Sending) {
            LinearProgressIndicator(progress = { if (t.size == 0L) 1f else t.sent.toFloat() / t.size }, modifier = Modifier.width(56.dp))
        }
        Caption(
            "${t.filename} · ${Taildrop.progressText(t)}",
            color = if (t.state == TaildropSendState.Failed) Data.colors.danger else MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

internal fun copy(context: Context, label: String, text: String) {
    context.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText(label, text))
}
