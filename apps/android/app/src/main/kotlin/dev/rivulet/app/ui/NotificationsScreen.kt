package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.OpenInNew
import androidx.compose.material.icons.outlined.ArrowCircleDown
import androidx.compose.material.icons.outlined.Lightbulb
import androidx.compose.material.icons.outlined.MoveToInbox
import androidx.compose.material.icons.outlined.OfflineBolt
import androidx.compose.material.icons.outlined.Speed
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleResumeEffect
import dev.rivulet.app.RivuletApplication
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.system.Background
import dev.rivulet.app.system.NotificationChannels
import dev.rivulet.app.vpn.RivuletVpnService
import dev.rivulet.app.vpn.VpnSettings
import dev.rivulet.control.NetworkKind

/** What the user hears of, a switch each. One is on only when it is heard: turned on in the app and let
 * through by the system. */
internal class NotificationSwitches(val ask: NotificationAsk, val topics: Map<Notices.Channel, Item>, val speed: Item) {
    class Item(val on: Boolean, val set: (Boolean) -> Unit)

    val count: Int get() = topics.values.count(Item::on) + if (speed.on) 1 else 0
}

/** Null until the VPN's process, which keeps most of them, has answered. The system's side is read
 * again on the way back from its settings. */
@Composable
internal fun rememberNotificationSwitches(app: RivuletApplication): NotificationSwitches? {
    val context = LocalContext.current
    val ask = rememberNotificationAsk(app.settings)
    var visit by remember { mutableIntStateOf(0) }
    LifecycleResumeEffect(Unit) {
        visit++
        onPauseOrDispose {}
    }
    val open = remember(visit) { (Notices.Channel.entries.map { it.id } + RivuletVpnService.CHANNEL).filterTo(mutableSetOf()) { NotificationChannels.open(context, it) } }
    val kept = app.link.state ?: return null

    // What the system holds back, only the user can let through, in its settings.
    fun item(channel: String, on: Boolean, set: (Boolean) -> Unit) = NotificationSwitches.Item(on && ask.allowed && channel in open) {
        set(it)
        if (it && !ask.allowed) ask.ask()
        else if (it && channel !in open) Background.open(context, Background.notificationChannel(context, channel))
    }
    return NotificationSwitches(
        ask,
        Notices.Channel.entries.filter { it != Notices.Channel.Update || app.store.update != null }.associateWith { c ->
            // The pages' process posts these.
            if (c == Notices.Channel.Files) item(c.id, app.settings.filesNotified) { on ->
                app.settings.filesNotified = on
                if (!on) NotificationChannels.clear(context, c)
            } else item(c.id, c.id !in kept.notificationsOff) { app.link.set(c.id, it) }
        },
        item(RivuletVpnService.CHANNEL, kept.speedInNotification) { app.link.set(VpnSettings.SPEED, it) },
    )
}

@Composable
fun NotificationsScreen(app: RivuletApplication, padding: PaddingValues) {
    val context = LocalContext.current
    val switches = rememberNotificationSwitches(app) ?: return
    val colors = Data.colors
    LazyColumn(Modifier.fillMaxSize(), contentPadding = formPadding(padding), verticalArrangement = Arrangement.spacedBy(20.dp)) {
        item(key = "system") {
            FormSection {
                val allowed = switches.ask.allowed
                FormRow(onClick = { if (allowed) Background.open(context, Background.notificationSettings(context)) else switches.ask.ask() }) {
                    Text(if (allowed) tr(S.allowed_by_system) else tr(S.blocked_by_system), Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge, color = if (allowed) colors.t1 else colors.reject)
                    Icon(Icons.AutoMirrored.Outlined.OpenInNew, contentDescription = tr(S.system_settings), Modifier.size(18.dp), tint = colors.t4)
                }
            }
        }
        for (group in Notices.Group.entries) item(key = group.id) {
            // A single one says what it is itself.
            val topics = switches.topics.entries.filter { it.key.group == group }
            FormSection(header = group.label.takeIf { topics.size > 1 }) {
                topics.forEachIndexed { i, (topic, item) ->
                    if (i > 0) SwitchDivider()
                    SwitchRow(topic.label, item.on, topic.icon, item.set)
                }
            }
        }
        item(key = "speed") { FormSection { SwitchRow(tr(S.show_speed_in_notifications), switches.speed.on, Icons.Outlined.Speed, switches.speed.set) } }
    }
}

private val Notices.Channel.icon: ImageVector
    get() = when (this) {
        Notices.Channel.Nodes -> ObjectIcons.Node
        Notices.Channel.Network -> networkIcon(NetworkKind.Wifi)
        Notices.Channel.Subscriptions -> ObjectIcons.Subscription
        Notices.Channel.RuleSets -> ObjectIcons.RuleSet
        Notices.Channel.Tailscale -> ObjectIcons.Tailscale
        Notices.Channel.TellsWhy -> Icons.Outlined.Lightbulb
        Notices.Channel.Viewing -> ObjectIcons.Looking
        Notices.Channel.Files -> Icons.Outlined.MoveToInbox
        Notices.Channel.Revoked -> Icons.Outlined.OfflineBolt
        Notices.Channel.Update -> Icons.Outlined.ArrowCircleDown
    }
