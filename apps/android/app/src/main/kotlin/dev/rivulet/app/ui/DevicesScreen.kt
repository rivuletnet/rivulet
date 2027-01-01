package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.DesktopWindows
import androidx.compose.material.icons.outlined.Dns
import androidx.compose.material.icons.outlined.LaptopMac
import androidx.compose.material.icons.outlined.PhoneAndroid
import androidx.compose.material.icons.outlined.PhoneIphone
import androidx.compose.material.icons.rounded.Add
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.navigation.NavHostController
import dev.rivulet.app.RivuletApplication
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.Links
import dev.rivulet.app.logic.ReasonText
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.LinkModel
import dev.rivulet.control.LinkPlatform
import dev.rivulet.control.LinkRole
import dev.rivulet.control.LinkState
import dev.rivulet.control.LinkedDevice
import dev.rivulet.control.TextTable

/** The devices row of 更多: that one may look at this phone, or how many there are. */
fun devicesSummary(store: KernelStore): String? {
    val devices = store.links?.devices.orEmpty()
    if (devices.any { it.access != null }) return TextTable.message.getValue("link_open")
    return devices.size.takeIf { it > 0 }?.toString()
}

/** The paired devices: how each is reached, and what follows from it. */
@Composable
fun DevicesScreen(model: LinkModel, app: RivuletApplication, contentPadding: PaddingValues, open: (String) -> Unit) {
    // Read again when the kernel starts or stops, and after pairing.
    LaunchedEffect(model.calls.online, app.pairing == null) { model.load() }
    val devices = model.devices ?: return
    val now = System.currentTimeMillis()
    LazyColumn(contentPadding = formPadding(contentPadding)) {
        item(key = "devices") {
            FormSection {
                devices.forEachIndexed { i, d ->
                    if (i > 0) FormDivider(58.dp)
                    FormRow(onClick = { open(d.id) }) {
                        Icon(platformIcon(d.platform), contentDescription = null, tint = Data.colors.t2, modifier = Modifier.size(22.dp))
                        Column(Modifier.weight(1f).padding(start = 8.dp)) {
                            Text(d.name, style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
                            Caption(ReasonText.join(Links.line(d, now, model.viewing(d.id)), Links.letsLook(d)))
                        }
                        if (d.access != null && d.state != LinkState.Removed) Text(TextTable.message.getValue("link_lets_look"), style = MaterialTheme.typography.bodyMedium, color = Data.colors.temporary)
                        Chevron()
                    }
                }
                if (devices.isNotEmpty()) FormDivider(58.dp)
                FormRow(onClick = { app.openPairing(follow = false) }) {
                    Icon(Icons.Rounded.Add, contentDescription = null, tint = Data.colors.accentText, modifier = Modifier.size(22.dp))
                    Text(tr(S.pair), style = MaterialTheme.typography.bodyLarge, color = Data.colors.accentText, modifier = Modifier.padding(start = 8.dp))
                }
            }
        }
    }
}

internal fun platformIcon(p: LinkPlatform): ImageVector = when (p) {
    LinkPlatform.Ios -> Icons.Outlined.PhoneIphone
    LinkPlatform.Android -> Icons.Outlined.PhoneAndroid
    LinkPlatform.Macos -> Icons.Outlined.LaptopMac
    LinkPlatform.Windows -> Icons.Outlined.DesktopWindows
    else -> Icons.Outlined.Dns
}

/** A paired device: what it is called, how it is reached or why it is not, whether it may look at
 * this phone, its configurations to follow; 移除. */
@Composable
fun DeviceScreen(model: LinkModel, app: RivuletApplication, id: String, nav: NavHostController) {
    val back = rememberBack(nav)
    val open = rememberOpen(nav)
    var read by remember { mutableStateOf(false) }
    LaunchedEffect(model.calls.online) {
        model.load()
        read = true
    }
    // Kept while the page closes after removing it.
    var last by remember { mutableStateOf<LinkedDevice?>(null) }
    val current = model.device(id)
    if (current != null) last = current
    // One just paired is not in what was read before.
    val gone = read && model.devices != null && current == null
    LaunchedEffect(gone) { if (gone) back.go() }
    var renaming by remember { mutableStateOf(false) }
    var removing by remember { mutableStateOf(false) }
    val d = last
    SubScaffold(d?.name ?: tr(S.device), nav, wash = Wash.Page) { padding ->
        if (d == null) return@SubScaffold
        val now = System.currentTimeMillis()
        LazyColumn(contentPadding = formPadding(padding)) {
            item(key = "device") {
                FormSection {
                    FormValueRow(tr(S.name), d.name, onClick = { renaming = true })
                    val problem = Links.problem(d)
                    // What left by itself says when it did.
                    if (problem == null || d.state == LinkState.Lost) {
                        FormDivider()
                        FormValueRow(tr(S.status), ReasonText.join(Links.line(d, now, model.viewing(d.id)), Links.letsLook(d)))
                    }
                    problem?.let { p ->
                        FormDivider()
                        FormRow {
                            ProblemLine(p.text, next = p.next) {
                                if (d.state == LinkState.Removed) TextButton(onClick = { app.openPairing(follow = false) }) { Text(tr(S.pair_again)) }
                            }
                        }
                    }
                    FormDivider()
                    FormValueRow(tr(S.paired), Format.date(d.pairedAtMs))
                }
            }
            if (d.state != LinkState.Removed) {
                formGap("gap-access")
                item(key = "access") { AccessSection(model, d, now) }
            }
            if (d.role == LinkRole.Host && d.state != LinkState.Removed) {
                formGap("gap-profiles")
                item(key = "profiles") { ProfilesSection(model, app, d) { open(ProfileRoute(it)) } }
            }
            formGap("gap-remove")
            item(key = "remove") { FormSection { DestructiveRow(tr(S.remove_device)) { removing = true } } }
        }
    }
    if (renaming && d != null) RenameDevice(d.name, { renaming = false }) { renaming = false; model.rename(d.id, it) }
    if (removing && d != null) {
        Confirm(TextTable.fill(TextTable.message.getValue("link_remove"), mapOf("device" to d.name)), tr(S.remove), danger = true, onDismiss = { removing = false }) { removing = false; model.remove(d.id) {} }
    }
}

/** 允许接入, and when it was last looked at. */
@Composable
private fun AccessSection(model: LinkModel, d: LinkedDevice, now: Long) {
    val on = model.mayLook(d)
    FormSection {
        FormRow(onClick = { model.letLook(d.id, !on) }, vertical = 6.dp) {
            Text(TextTable.message.getValue("link_lets_look"), style = MaterialTheme.typography.bodyLarge, modifier = Modifier.weight(1f))
            Switch(checked = on, onCheckedChange = { model.letLook(d.id, it) })
        }
        if (on) {
            FormDivider()
            FormValueRow(tr(S.last_viewed), d.access?.viewedAtMs?.let { Format.ago(it, now) } ?: "—")
        }
    }
}

/** The configurations followed here open locally. Ask the host only for the others, on demand. */
@Composable
private fun ProfilesSection(model: LinkModel, app: RivuletApplication, d: LinkedDevice, open: (String) -> Unit) {
    val local by produceState<List<LinkModel.Followed>?>(null, d.id, model.calls.online, model.store.configVersion) {
        value = model.followed(d.id)
    }
    val followed = local ?: return
    var asked by rememberSaveable(d.id) { mutableIntStateOf(0) }
    LaunchedEffect(d.id, asked, d.state, model.calls.online) { if (asked > 0) model.loadProfiles(d.id) }
    val problem = model.profilesProblem?.takeIf { asked > 0 }
    val list = model.profiles?.takeIf { it.first == d.id }?.second
    var following by remember { mutableStateOf<String?>(null) }
    FormSection(header = tr(S.configuration).takeIf { followed.isNotEmpty() || asked > 0 }) {
        followed.forEach { p ->
            FormRow(onClick = { open(p.local) }) {
                Column(Modifier.weight(1f)) {
                    Text(p.remote, style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
                    if (p.local != p.remote) Caption(tr(S.this_device, p.local))
                }
                Text(tr(S.following_status), style = MaterialTheme.typography.bodyMedium, color = Data.colors.t3)
                Chevron()
            }
            FormDivider()
        }
        when {
            asked == 0 || problem != null -> {
                problem?.let {
                    FormRow { ProblemLine(it.text, next = it.next) }
                    FormDivider()
                }
                FormRow(onClick = { asked++ }) {
                    Text(if (followed.isEmpty()) tr(S.follow_configuration) else tr(S.view_other_configurations), style = MaterialTheme.typography.bodyLarge, color = Data.colors.accentText)
                }
            }
            list != null -> {
                val others = list.filterNot { p -> followed.any { it.remote == p.name } }
                if (others.isEmpty()) FormRow { Text(if (followed.isEmpty()) tr(S.no_configuration) else tr(S.no_other_configurations), color = Data.colors.t3) }
                others.forEachIndexed { i, p ->
                    if (i > 0) FormDivider()
                    LinkProfileRow(p, busy = model.busy, fetching = model.busy && following == p.name) {
                        following = p.name
                        model.follow(d, p) { app.lastImport = it }
                    }
                }
            }
            else -> FormRow { CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp) }
        }
    }
}

/** What this phone calls the device; empty for the name it gives itself. */
@Composable
private fun RenameDevice(old: String, dismiss: () -> Unit, rename: (String) -> Unit) {
    var name by remember { mutableStateOf(old) }
    AlertDialog(
        onDismissRequest = dismiss,
        title = { Text(tr(S.rename_named, old)) },
        text = { Field(value = name, onValueChange = { name = it }, singleLine = true, label = { Text(tr(S.name)) }) },
        confirmButton = { TextButton(enabled = name.isNotBlank(), onClick = { rename(name) }) { Text(tr(S.ok)) } },
        dismissButton = { TextButton(onClick = dismiss) { Text(tr(S.cancel)) } },
    )
}
