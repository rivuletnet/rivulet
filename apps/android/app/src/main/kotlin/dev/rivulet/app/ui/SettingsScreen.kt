package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.selection.toggleable
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Check
import androidx.compose.material.icons.outlined.ContentCopy
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.semantics.selected
import androidx.core.net.toUri
import androidx.compose.ui.unit.dp
import dev.rivulet.app.BuildConfig
import dev.rivulet.app.Language
import dev.rivulet.app.RivuletApplication
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.model.UpdateModel
import dev.rivulet.app.model.VpnAppsModel
import dev.rivulet.app.system.Background
import dev.rivulet.app.vpn.RivuletTile
import dev.rivulet.app.vpn.VpnSettings
import kotlinx.coroutines.delay

/**
 * Settings: the app's own preferences and how it is installed. What enters the VPN and what keeps
 * it running, the notifications, about. What belongs to an object is with it: the configuration
 * file on the configuration page, the endpoints on their pages, the local proxy in 更多.
 */
@Composable
fun SettingsScreen(app: RivuletApplication, vpnApps: VpnAppsModel, contentPadding: PaddingValues, xiaomi: Boolean, openApps: () -> Unit, openKeepAlive: () -> Unit, openNotifications: () -> Unit, openLicenses: () -> Unit, openGuide: () -> Unit) {
    val context = LocalContext.current
    val keep = rememberKeepAlive(app.settings, xiaomi)
    val notifications = rememberNotificationSwitches(app)
    val colors = Data.colors
    val kept = app.link.state

    LazyColumn(Modifier.fillMaxSize(), contentPadding = formPadding(contentPadding), verticalArrangement = Arrangement.spacedBy(20.dp)) {
        item(key = "vpn") {
            FormSection(header = "VPN") {
                val open = app.store.status.isOpen
                val problem = vpnApps.savedProblem ?: NOT_YET.takeIf { vpnApps.pending }
                SettingRow(tr(S.apps_using_vpn), if (open) vpnApps.saved.summary else tr(S.disconnected), problem?.takeIf { open }, onClick = openApps)
                FormDivider()
                kept?.let { k ->
                    SwitchRow(tr(S.start_at_boot), k.startAtBoot) { app.link.set(VpnSettings.START_AT_BOOT, it) }
                    FormDivider()
                }
                FormValueRow(KEEP_ALIVE, if (keep.done) tr(S.set_up) else tr(S.not_set_up), openKeepAlive, if (keep.done) colors.t3 else colors.reject)
                FormDivider()
                if (RivuletTile.canAsk && kept?.tileAdded == false) {
                    FormValueRow(QUICK_SWITCH, "", { RivuletTile.ask(context, app.link) }, chevron = false)
                    FormDivider()
                }
                // The way from the page that opens to the switch is each maker's own.
                FormValueRow(tr(S.always_on_vpn), if (kept?.alwaysOn == true) tr(S.enabled) else tr(S.vpn_system_settings), { Background.open(context, Background.vpnSettings()) })
            }
        }
        item(key = "notifications") {
            FormSection {
                if (notifications?.ask?.allowed == false) FormValueRow(tr(S.notifications), tr(S.disabled), openNotifications, colors.reject)
                else FormValueRow(tr(S.notifications), notifications?.let { tr(S.notifications_enabled_count, it.count) }.orEmpty(), openNotifications)
            }
        }
        item(key = "language") { LanguageSetting(app) }
        item(key = "appearance") { Appearance(app.settings.wash) { app.settings.wash = it } }
        item(key = "about") { About(kernelVersion(app), openGuide.takeIf { app.sample == null }, app.updates, openLicenses) }
    }
}

@Composable
internal fun LanguageSetting(app: RivuletApplication) {
    val activity = androidx.activity.compose.LocalActivity.current
    var expanded by remember { mutableStateOf(false) }
    val labels = listOf(tr(S.follow_system), "简体中文", "English", "Русский")
    FormSection {
        FormValueRow(tr(S.language), labels[Language.choices.indexOf(Language.choice)], { expanded = true })
        Menu(expanded, { expanded = false }) {
            Language.choices.forEachIndexed { index, choice ->
                androidx.compose.material3.DropdownMenuItem(
                    text = { Text(labels[index]) },
                    modifier = Modifier.semantics { selected = choice == Language.choice },
                    trailingIcon = { if (choice == Language.choice) Icon(Icons.Outlined.Check, contentDescription = null) },
                    onClick = {
                        expanded = false
                        val previous = Language.locale
                        Language.select(app, choice)
                        if (android.os.Build.VERSION.SDK_INT < 33 && previous != Language.locale) activity?.recreate()
                    },
                )
            }
        }
    }
}

/** What is installed, in the order iPhone has it. The sample has no guide to go through. */
@Composable
internal fun About(kernel: String, openGuide: (() -> Unit)?, updates: UpdateModel? = null, openLicenses: () -> Unit) {
    val context = LocalContext.current
    val colors = Data.colors
    var copied by remember { mutableStateOf(false) }
    LaunchedEffect(copied) {
        if (copied) {
            delay(1_400)
            copied = false
        }
    }
    FormSection(header = tr(S.about)) {
        val update = updates?.store?.update
        if (update == null) FormValueRow("Rivulet", BuildConfig.VERSION_NAME)
        else {
            VersionRow(update, updates)
            FormDivider()
            SwitchRow(Phrase.message("update.daily"), updates.store.updatesDaily, onChange = updates.store::checkDaily)
        }
        FormDivider()
        FormValueRow(tr(S.core), kernel)
        FormDivider()
        FormValueRow(tr(S.license), "GPL-3.0-or-later")
        FormDivider()
        FormValueRow(Phrase.message("open_source_licenses"), "", openLicenses)
        FormDivider()
        FormRow(onClick = { copy(context, "version", tr(S.version_info, BuildConfig.VERSION_NAME, BuildConfig.VERSION_CODE, kernel)); copied = true }) {
            Text(tr(S.copy_version_info), style = MaterialTheme.typography.bodyLarge, color = colors.accentText, modifier = Modifier.weight(1f))
            Icon(if (copied) Icons.Outlined.Check else Icons.Outlined.ContentCopy, contentDescription = null, tint = if (copied) colors.ok else colors.accentText, modifier = Modifier.size(20.dp))
        }
        FormDivider()
        FormValueRow(tr(S.manual), "", {
            Background.open(context, listOf(android.content.Intent(android.content.Intent.ACTION_VIEW, Language.manual.toUri())))
        })
        if (openGuide == null) return@FormSection
        FormDivider()
        FormRow(onClick = openGuide) { Text(tr(S.get_started_with_rivulet), style = MaterialTheme.typography.bodyLarge, color = colors.accentText) }
    }
}

private fun kernelVersion(app: RivuletApplication): String {
    val running = app.store.info?.let { it.build.ifEmpty { it.version } }
    if (running != null) return running
    if (app.sample != null) return tr(S.sample)
    return runCatching { dev.rivulet.embed.version() }.getOrDefault("—")
}

/** A label with its value under it, which may be long, and what is wrong with it. */
@Composable
private fun SettingRow(title: String, value: String, problem: String?, onClick: () -> Unit) {
    val colors = Data.colors
    FormRow(onClick = onClick) {
        Column(Modifier.weight(1f)) {
            Text(title, style = MaterialTheme.typography.bodyLarge, color = colors.t1)
            problem?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = colors.reject) }
        }
        Text(value, style = MaterialTheme.typography.bodyLarge, color = colors.t3)
        Chevron()
    }
}

/** A setting switched in place; the whole row is the switch. */
@Composable
internal fun SwitchRow(title: String, checked: Boolean, icon: ImageVector? = null, onChange: (Boolean) -> Unit) {
    val colors = Data.colors
    FormRow(Modifier.toggleable(checked, role = Role.Switch, onValueChange = onChange), vertical = 6.dp) {
        icon?.let { Icon(it, contentDescription = null, Modifier.padding(end = 6.dp).size(SwitchIcon), tint = colors.t2) }
        Text(title, Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge, color = colors.t1)
        Switch(checked, onCheckedChange = null)
    }
}

private val SwitchIcon = 22.dp

/** The line between switches with icons, from where their words begin. */
@Composable
internal fun SwitchDivider() = FormDivider(FormInset + SwitchIcon + 14.dp)
