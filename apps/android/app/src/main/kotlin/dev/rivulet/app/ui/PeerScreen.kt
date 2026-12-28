package dev.rivulet.app.ui

import dev.rivulet.app.logic.Phrase
import android.content.Intent
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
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
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.ArrowDownward
import androidx.compose.material.icons.outlined.ArrowUpward
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.core.net.toUri
import androidx.navigation.NavHostController
import dev.rivulet.app.logic.ExitNodeText
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.PeerPing
import dev.rivulet.app.logic.PeerText
import dev.rivulet.app.logic.TailscaleText
import dev.rivulet.app.logic.shortTailnetName
import dev.rivulet.app.model.TailscaleModel
import dev.rivulet.app.system.AndroidTaildropFiles
import dev.rivulet.control.TaildropSendState
import dev.rivulet.control.TailscalePath
import dev.rivulet.control.TailscalePeer
import dev.rivulet.control.TailscaleStatus
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** A device of the tailnet: its addresses, its path and a ping, the device itself
 * (system and Tailscale version), files to and from it, and the exit node when it offers one. */
@Composable
fun PeerScreen(model: TailscaleModel, endpoint: String, id: String, nav: NavHostController) {
    val store = model.store
    // Kept after the peer leaves the list (removed from the tailnet), so the page does not vanish.
    var last by remember { mutableStateOf<TailscalePeer?>(null) }
    val current = model.peer(endpoint, id)
    if (current != null) last = current
    val peer = current ?: last
    val ts = model.status(endpoint)
    LaunchedEffect(Unit) {
        while (true) {
            delay(3000)
            store.loadTailscale()
        }
    }
    SubScaffold(peer?.let { shortTailnetName(it.name, ts?.magicDnsSuffix) } ?: "设备", nav, wash = Wash.Page) { padding ->
        if (ts == null) return@SubScaffold Loading(store.status.isOpen, padding)
        if (peer == null) {
            Box(Modifier.fillMaxSize().padding(padding), contentAlignment = Alignment.Center) { Text("不在 tailnet 里了", color = MaterialTheme.colorScheme.onSurfaceVariant) }
            return@SubScaffold
        }
        val now = System.currentTimeMillis()
        LazyColumn(
            contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = padding.calculateTopPadding() + 8.dp, bottom = padding.calculateBottomPadding() + 16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            item { Header(ts, peer) }
            item { Addresses(peer) }
            item { PathBlock(model, ts, peer, now) }
            item { DeviceBlock(peer, now) }
            item { Files(model, ts, peer, now) }
            if (peer.exitNode) item { ExitBlock(model, ts, peer) }
        }
    }
}

@Composable
private fun Header(ts: TailscaleStatus, p: TailscalePeer) {
    val online = p.online == true
    Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.padding(vertical = 4.dp)) {
        OsIcon(p, online, size = 44)
        Spacer(Modifier.width(12.dp))
        Column(Modifier.weight(1f)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                Text(shortTailnetName(p.name, ts.magicDnsSuffix), style = MaterialTheme.typography.titleMedium, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false))
                Roles(p, 16)
            }
            val short = shortTailnetName(p.name, ts.magicDnsSuffix)
            Caption(listOfNotNull(PeerText.system(p), p.hostname.takeIf { it.isNotEmpty() && it != short }).joinToString(" · "))
        }
    }
}

@Composable
private fun Addresses(p: TailscalePeer) {
    Block("地址") {
        p.addresses.forEach { a -> Row { Key(if (':' in a) "IPv6" else "IPv4"); CopyText(a) } }
        Row { Key("MagicDNS"); CopyText(p.name) }
    }
}

@Composable
private fun Key(text: String) {
    Text(text, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.width(88.dp))
}

/** How it is reached: the way, the direct endpoint, the latency and a ping; traffic and the
 * handshake as the kernel counts them. */
@Composable
private fun PathBlock(model: TailscaleModel, ts: TailscaleStatus, p: TailscalePeer, now: Long) {
    val colors = Data.colors
    val online = p.online == true
    Block("路径") {
        Row {
            Key("方式")
            when {
                p.online == null -> Text("状态未知", color = MaterialTheme.colorScheme.onSurfaceVariant)
                !online -> Text("离线", color = MaterialTheme.colorScheme.onSurfaceVariant)
                p.path == TailscalePath.Direct -> Text(Phrase.direct, color = colors.ok)
                p.path == TailscalePath.Relay -> Text("经中继${(p.relayName ?: p.relay)?.let { " $it" } ?: ""}", color = colors.temporary)
                else -> Text("空闲", color = MaterialTheme.colorScheme.onSurfaceVariant)
            }
        }
        p.directAddress?.let { Row { Key("直连地址"); CopyText(it) } }
        if (online) p.latencyMs?.let { Fact("延迟", latencyText(it)) }
        p.lastHandshakeMs?.let { Fact("最近握手", Format.ago(it, now)) }
        if (p.rxBytes != null || p.txBytes != null) Fact("收 / 发", "${Format.bytes(p.rxBytes ?: 0)} / ${Format.bytes(p.txBytes ?: 0)}")
        p.postQuantum?.let { Fact("密钥交换", if (it) "ML-KEM-768 + X25519" else "X25519") }
        val ping = model.pings[p.id]
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            QuietButton(onClick = { model.ping(p, ts.name) }, enabled = p.online != false && ping != PeerPing.Running) { Text("测一下") }
            when (ping) {
                null -> Unit
                PeerPing.Running -> CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
                is PeerPing.Answered -> Text(PeerText.pingText(ping.result) { TailscaleText.relayName(it, p, ts) }, style = MaterialTheme.typography.bodyMedium.tabular)
                is PeerPing.Failed -> Text(ping.message, color = colors.danger, style = MaterialTheme.typography.bodyMedium, maxLines = 2, overflow = TextOverflow.Ellipsis)
            }
        }
    }
}

/** The device itself: its system with the version, the Tailscale version, tags, subnets. */
@Composable
private fun DeviceBlock(p: TailscalePeer, now: Long) {
    Block("设备") {
        Fact("系统", PeerText.system(p))
        p.version?.let { Fact("Tailscale", PeerText.version(it)) }
        if (p.tags.isNotEmpty()) Fact("标签", p.tags.joinToString("  "))
        if (p.subnets.isNotEmpty()) Fact("子网", p.subnets.joinToString("、") + if (p.subnetsAccepted) "" else "（本机未接受）")
        if (p.online != true) p.lastSeenMs?.let { Fact("上次在线", Format.ago(it, now)) }
        p.keyExpiryMs?.let { Fact("密钥到期", Format.date(it)) }
    }
}

/** Files to it (the latest transfer, sending more) and from it (saved in Downloads). */
@Composable
private fun Files(model: TailscaleModel, ts: TailscaleStatus, p: TailscalePeer, now: Long) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val taildrop = model.store.taildrop
    val received = taildrop.receivedFrom(p, ts.name)
    val transfer = taildrop.transferTo(p, ts.name)
    if (p.taildropTarget != true && received.isEmpty() && transfer == null) return
    val pick = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris ->
        if (uris.isNotEmpty()) {
            scope.launch {
                val opened = AndroidTaildropFiles.open(context, uris)
                taildrop.send(opened.sources, p, ts.name)
                opened.error?.let { model.store.actionError = it }
            }
        }
    }
    Block("文件") {
        transfer?.let { t ->
            Row(verticalAlignment = Alignment.CenterVertically) {
                Icon(Icons.Outlined.ArrowUpward, contentDescription = "发出", tint = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.size(18.dp))
                Spacer(Modifier.width(8.dp))
                Box(Modifier.weight(1f)) { TransferLine(t) }
                if (t.state == TaildropSendState.Sending) TextButton(onClick = { taildrop.cancel(t) }) { Text("取消") }
            }
            t.error?.let { Caption(it, color = Data.colors.danger, maxLines = 3) }
        }
        received.take(5).forEach { f ->
            Row(
                Modifier.fillMaxWidth().clickable {
                    val view = Intent(Intent.ACTION_VIEW, f.uri.toUri()).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                    runCatching { context.startActivity(Intent.createChooser(view, f.name)) }
                },
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Icon(Icons.Outlined.ArrowDownward, contentDescription = "收到", tint = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.size(18.dp))
                Spacer(Modifier.width(8.dp))
                Text(f.name, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                Spacer(Modifier.width(8.dp))
                Caption("${Format.bytes(f.size)} · ${Format.ago(f.atMs, now)}")
            }
        }
        if (p.taildropTarget == true) QuietButton(onClick = { pick.launch(arrayOf("*/*")) }) { Text("发送文件…") }
    }
}

@Composable
private fun ExitBlock(model: TailscaleModel, ts: TailscaleStatus, p: TailscalePeer) {
    Block("出口节点") {
        if (p.exitNodeInUse == true) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Text("正在用", color = Data.colors.accent)
                val restorable = ExitNodeText.restorable(ts)
                if (restorable != null) {
                    QuietButton(onClick = { model.setExitNode(null, ts.name) }) { Text("恢复 $restorable") }
                } else {
                    QuietButton(onClick = { model.chooseExitNode(null, ts) }) { Text("不用") }
                }
            }
        } else {
            QuietButton(onClick = { model.useExitNode(p, ts) }, enabled = p.online != false) { Text("设为出口节点") }
        }
    }
}
