package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material3.Button
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.unit.dp
import dev.rivulet.app.logic.PeerText
import dev.rivulet.app.logic.shortTailnetName
import dev.rivulet.app.model.KernelStore
import dev.rivulet.control.TailscalePeer

/** Picks the device shared files go to: the devices that can receive files, online first. */
@Composable
fun ShareScreen(store: KernelStore, count: Int, onCancel: () -> Unit, openApp: () -> Unit, send: (TailscalePeer, String) -> Unit) {
    var sending by remember { mutableStateOf(false) }
    Scaffold(
        modifier = Modifier.wash(Wash.Bar), containerColor = Color.Transparent,
        topBar = {
            PageBar({ Text(if (count > 1) tr(S.send_files_to, count) else tr(S.send_to), maxLines = 1) }, back = BarBack(Icons.Outlined.Close, tr(S.cancel), onCancel))
        },
    ) { padding ->
        val targets = store.tailscale.flatMap { ts -> ts.peers.filter { it.taildropTarget == true }.sortedWith(PeerText.listOrder).map { ts to it } }
        if (count > 0 && store.status.isOpen && store.tailscale.isEmpty() && !store.tailscaleAsked) return@Scaffold Loading(true, padding)
        val message = when {
            count == 0 -> tr(S.no_files_received_for_sending)
            !store.status.isOpen -> tr(S.start_the_rivulet_vpn_before_sending)
            store.tailscale.isEmpty() -> tr(S.no_tailscale_endpoint_in_configuration)
            targets.isEmpty() -> tr(S.no_device_can_receive_files_right_now)
            else -> null
        }
        if (message != null) {
            Column(
                Modifier.fillMaxSize().padding(padding).padding(32.dp),
                verticalArrangement = Arrangement.spacedBy(16.dp, Alignment.CenterVertically),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                Text(message, style = MaterialTheme.typography.titleMedium)
                if (!store.status.isOpen) Button(onClick = openApp) { Text(tr(S.open_rivulet)) }
            }
            return@Scaffold
        }
        val now = System.currentTimeMillis()
        val several = store.tailscale.size > 1
        LazyColumn(Modifier.clearOfSides(), contentPadding = PaddingValues(top = padding.calculateTopPadding(), bottom = padding.calculateBottomPadding() + 16.dp)) {
            items(targets, key = { (ts, p) -> "${ts.name}/${p.id}" }) { (ts, p) ->
                val online = p.online == true
                Row(
                    Modifier.fillMaxWidth().clickable(enabled = !sending) {
                        sending = true
                        send(p, ts.name)
                    }.padding(horizontal = 16.dp, vertical = 12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    OsIcon(p, online)
                    Spacer(Modifier.width(12.dp))
                    Column(Modifier.weight(1f)) {
                        Text(shortTailnetName(p.name, ts.magicDnsSuffix), style = MaterialTheme.typography.bodyLarge)
                        Caption(listOfNotNull(PeerText.osName(p.os), ts.name.takeIf { several }).joinToString(" · "))
                    }
                    ReachChip(PeerText.reach(p), now)
                }
                Hairline(Modifier.padding(start = 68.dp))
            }
        }
    }
}
