package dev.rivulet.app.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import dev.rivulet.app.logic.ConclusionText
import dev.rivulet.app.logic.Conclusions
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.model.KernelStore
import dev.rivulet.control.Conclusion
import dev.rivulet.control.ConclusionLevel

/** Does what one of the kernel's buttons asks. */
@Composable
fun rememberPress(store: KernelStore, open: (Notices.Target) -> Unit): (Notices.Button) -> Unit {
    val uri = LocalUriHandler.current
    return { b ->
        when (b) {
            is Notices.Button.Open -> open(b.target)
            is Notices.Button.Browse -> runCatching { uri.openUri(b.url) }
            is Notices.Button.RetryManaged -> store.updateManaged()
            is Notices.Button.TemporaryDirect -> store.captiveBypass()
            is Notices.Button.StopAccess -> store.disallow(b.device)
            Notices.Button.AllowLocalNetwork -> store.localNetwork?.allow()
            // Only the VPN's own notification has it.
            Notices.Button.Reconnect -> Unit
        }
    }
}

@Composable
private fun Buttons(buttons: List<Notices.Button>, press: (Notices.Button) -> Unit, modifier: Modifier = Modifier) {
    if (buttons.isEmpty()) return
    FlowRow(modifier, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
        buttons.forEach { b -> TextButton(onClick = { press(b) }) { Text(b.label) } }
    }
}

/** An object's conclusions at the top of its detail page: what it says, since when, how far it
 * reaches, what it rests on, and the kernel's buttons. */
@Composable
fun ConclusionDetails(held: List<Conclusion>, store: KernelStore, open: (Notices.Target) -> Unit, here: Notices.Target? = null) {
    if (held.isEmpty()) return
    val colors = Data.colors
    val press = rememberPress(store, open)
    RaisedCard(Modifier.fillMaxWidth()) {
        held.sortedWith(Conclusions.LISTED).forEachIndexed { i, c ->
            if (i > 0) Hairline(Modifier.padding(start = 16.dp))
            val said = ConclusionText.said(c)
            val handled = c.level == ConclusionLevel.Handled
            val orange = c.level == ConclusionLevel.NeedsYou || c.level == ConclusionLevel.TellsWhy
            Column(Modifier.fillMaxWidth().padding(start = 16.dp, end = 8.dp, top = 10.dp, bottom = 10.dp), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    // The dot marks what needs the user or tells why, as on the home page's cards;
                    // what the kernel did reads quieter, after its arrow.
                    if (orange) {
                        Box(Modifier.size(7.dp).background(colors.reject, CircleShape))
                        Spacer(Modifier.width(8.dp))
                    } else if (handled) {
                        Text("↳", style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.Normal, color = colors.t4)
                        Spacer(Modifier.width(6.dp))
                    }
                    Text(
                        Format.keepParts(if (handled) ConclusionText.handled(said, store::networkName) else ConclusionText.headline(said, store::networkName)),
                        style = MaterialTheme.typography.titleSmall,
                        fontWeight = if (handled) FontWeight.Normal else null,
                        color = if (handled) colors.t2 else colors.t1,
                    )
                }
                ConclusionText.detail(said, store::networkName)?.let {
                    Text(Format.keepParts(it), style = MaterialTheme.typography.bodySmall, color = colors.t2)
                }
                val meta = ConclusionText.meta(c)
                Text(Format.keepParts(meta), style = MaterialTheme.typography.bodySmall.tabular, color = colors.t3)
                // A button that opens this very page does nothing here.
                val buttons = c.buttons.orEmpty().mapNotNull { Notices.button(it, c) }
                    .filterNot { it is Notices.Button.Open && it.target == here }
                Buttons(buttons, press, Modifier.padding(top = 2.dp))
            }
        }
    }
}
