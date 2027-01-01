package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.ExitTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.fadeIn
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.isImeVisible
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.PointerEventPass
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.DeviceShape
import dev.rivulet.app.logic.EndpointAddition
import dev.rivulet.app.logic.EndpointKind
import dev.rivulet.app.logic.EndpointText
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.model.KernelStore
import dev.rivulet.control.TextTable

/** What a row of "更多" opens. */
sealed interface MoreTarget {
    data class Page(val page: MorePage) : MoreTarget

    data class Endpoint(val name: String) : MoreTarget

    data class Add(val addition: EndpointAddition) : MoreTarget
}

/**
 * The "更多" tab: the pages without a tab of their own in groups, each row with its state in a
 * few words or a number (the Apple apps' `MoreView`). The configuration and the local proxy;
 * the endpoints under 网络 with adding at the group's end; diagnosis and logs; settings.
 */
@Composable
fun MoreScreen(store: KernelStore, contentPadding: PaddingValues, open: (MoreTarget) -> Unit) {
    val endpoints = store.summary.components.filter { it.kind == Catalog.Kind.Endpoint }
    var proxy by remember { mutableStateOf(false) }
    // The endpoints and this device's settings show while the VPN is off, too.
    LaunchedEffect(store.status.isOpen) { store.loadStopped() }
    // All of it at once: where a row stands goes by what is over it.
    if (store.waits) Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp) }
    AnimatedVisibility(!store.waits, enter = fadeIn(tween(160)), exit = ExitTransition.None) { LazyColumn(
        contentPadding = PaddingValues(
            start = 16.dp, end = 16.dp, top = contentPadding.calculateTopPadding() + 8.dp,
            bottom = contentPadding.calculateBottomPadding() + 16.dp,
        ),
        verticalArrangement = Arrangement.spacedBy(16.dp),
    ) {
        item(key = "config") {
            Group {
                MoreRow(MorePage.Config.icon, MorePage.Config.title, configSummary(store)) { open(MoreTarget.Page(MorePage.Config)) }
                FormDivider(54.dp)
                val port = DeviceShape.proxyPort(store.device?.settings)
                MoreRow(ObjectIcons.LocalProxy, tr(S.local_proxy), if (store.device == null) null else port?.toString() ?: Phrase.word("switch.off")) { proxy = true }
                FormDivider(54.dp)
                MoreRow(MorePage.Devices.icon, MorePage.Devices.title, devicesSummary(store)) { open(MoreTarget.Page(MorePage.Devices)) }
            }
        }
        item(key = "network") {
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                // With no endpoint the group has no title and no rows; adding stays.
                if (endpoints.isNotEmpty()) {
                    Text(Phrase.kind("network"), style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.padding(start = 16.dp))
                }
                Group {
                    endpoints.forEachIndexed { i, e ->
                        if (i > 0) FormDivider(54.dp)
                        // What was last known of it is not how it is while nothing runs.
                        val running = store.status.isOpen
                        val tone = when {
                            EndpointText.failing(e, store.tailscale) -> Data.colors.danger
                            EndpointText.needsUser(e, store.conclusions, store.tailscale, store.runtime, store.facts) -> Data.colors.reject
                            else -> null
                        }
                        MoreRow(
                            ObjectIcons.endpoint(e.type), EndpointKind.title(e.type), EndpointText.summary(e, store.tailscale, store.runtime, store.facts).takeIf { running }, tone,
                            caption = EndpointText.name(e),
                        ) { open(MoreTarget.Endpoint(e.name)) }
                    }
                    if (endpoints.isNotEmpty()) FormDivider(54.dp)
                    AddEndpoint(store) { open(MoreTarget.Add(it)) }
                }
            }
        }
        item(key = "tools") {
            Group {
                MoreRow(MorePage.Diagnose.icon, MorePage.Diagnose.title) { open(MoreTarget.Page(MorePage.Diagnose)) }
                FormDivider(54.dp)
                MoreRow(MorePage.Logs.icon, MorePage.Logs.title) { open(MoreTarget.Page(MorePage.Logs)) }
            }
        }
        item(key = "settings") { Group { MoreRow(MorePage.Settings.icon, MorePage.Settings.title) { open(MoreTarget.Page(MorePage.Settings)) } } }
    } }
    if (proxy) LocalProxySheet(store) { proxy = false }
}

@Composable
private fun Group(content: @Composable () -> Unit) {
    RaisedCard(Modifier.fillMaxWidth()) { content() }
}

/** The end of 网络: a menu of what can be added; Tailscale is written at once and goes on to its
 * login, the others open their form. */
@Composable
private fun AddEndpoint(store: KernelStore, add: (EndpointAddition) -> Unit) {
    var open by remember { mutableStateOf(false) }
    Box {
        MoreRow(Icons.Outlined.Add, TextTable.message.getValue("endpoint_add"), enabled = !store.catalog.isEmpty) { open = true }
        Menu(expanded = open, onDismissRequest = { open = false }, offset = androidx.compose.ui.unit.DpOffset(54.dp, 0.dp)) {
            EndpointAddition.entries.forEach { addition ->
                if (addition == EndpointAddition.TailscaleOwnServer) Hairline()
                DropdownMenuItem(
                    text = { Text(addition.title) },
                    leadingIcon = { Icon(ObjectIcons.endpoint(addition.type), contentDescription = null) },
                    onClick = {
                        open = false
                        add(addition)
                    },
                )
            }
        }
    }
}

@Composable
private fun MoreRow(icon: ImageVector, title: String, value: String? = null, valueColor: Color? = null, caption: String? = null, enabled: Boolean = true, onClick: () -> Unit) {
    val colors = Data.colors
    Row(
        Modifier.fillMaxWidth().heightIn(min = 56.dp).clickable(enabled = enabled, onClick = onClick).padding(horizontal = 16.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(icon, contentDescription = null, tint = if (enabled) colors.t2 else colors.t4, modifier = Modifier.size(22.dp))
        Spacer(Modifier.width(16.dp))
        Column(Modifier.weight(1f)) {
            Text(
                title, style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = TextOverflow.Ellipsis,
                color = if (enabled) MaterialTheme.colorScheme.onSurface else colors.t4,
            )
            caption?.let { Caption(it) }
        }
        value?.let {
            Spacer(Modifier.width(8.dp))
            Text(
                it, style = MaterialTheme.typography.bodyMedium.tabular, maxLines = 1, overflow = TextOverflow.Ellipsis,
                color = valueColor ?: MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

/** The local proxy: a mixed inbound on loopback for apps that do not go through the VPN; off
 * until turned on (`device.set`). */
@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
private fun LocalProxySheet(store: KernelStore, dismiss: () -> Unit) {
    val settings = store.device?.settings
    val port = DeviceShape.proxyPort(settings)
    DisposableEffect(store) { onDispose { store.finishProxy() } }
    Sheet(dismiss) {
        val focus = LocalFocusManager.current
        val keyboard = WindowInsets.isImeVisible
        var switching by remember { mutableStateOf(false) }
        LaunchedEffect(keyboard) { if (!keyboard && !switching) store.finishProxy() }
        Column(
            Modifier.navigationBarsPadding().pointerInput(focus) { detectTapGestures { focus.clearFocus() } }
                .padding(start = 24.dp, end = 24.dp, bottom = 24.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(tr(S.local_proxy), style = MaterialTheme.typography.titleLarge, modifier = Modifier.weight(1f))
                Switch(
                    checked = port != null, enabled = store.deviceEditable,
                    onCheckedChange = { on -> store.finishProxy(on) },
                    // Focus can leave on press. Let the switch consume the draft on release.
                    modifier = Modifier.pointerInput(store) {
                        awaitEachGesture {
                            awaitFirstDown(requireUnconsumed = false, pass = PointerEventPass.Initial)
                            switching = true
                            do {
                                val event = awaitPointerEvent(PointerEventPass.Final)
                            } while (event.changes.any { it.pressed })
                            switching = false
                            store.finishProxy()
                        }
                    },
                )
            }
            Field(
                value = store.proxyDraft ?: DeviceShape.savedProxyPort(settings).toString(),
                onValueChange = { store.proxyDraft = it },
                enabled = port != null && store.deviceEditable, singleLine = true, label = { Text(tr(S.port)) },
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number, imeAction = ImeAction.Done),
                keyboardActions = KeyboardActions(onDone = { store.finishProxy(); focus.clearFocus() }),
                modifier = Modifier.fillMaxWidth().onFocusChanged { if (!it.isFocused && !switching) store.finishProxy() },
            )
            if (port != null) Caption("127.0.0.1:$port")
            store.deviceError?.let { Caption(it, color = Data.colors.danger, maxLines = 3) }
        }
    }
}
