package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.provider.Settings
import android.view.TextureView
import androidx.activity.compose.LocalActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.ContentPaste
import androidx.compose.material.icons.outlined.Devices
import androidx.compose.material.icons.outlined.QrCodeScanner
import androidx.compose.material.icons.outlined.Warning
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.content.ContextCompat
import androidx.core.net.toUri
import androidx.lifecycle.compose.LifecycleResumeEffect
import dev.rivulet.app.RivuletApplication
import dev.rivulet.app.logic.Links
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.model.PairModel
import dev.rivulet.app.system.LocalNetwork
import dev.rivulet.app.system.QrCamera
import dev.rivulet.control.LinkJoined
import dev.rivulet.control.LinkProfile
import dev.rivulet.control.TextTable

/** The pairing page over whatever is shown. */
@Composable
fun PairHost(app: RivuletApplication) {
    app.pairing?.let { model ->
        PageOver(onBack = { if (model.scanning) model.stopScanning() else app.closePairing() }) {
            PairScreen(model, app.localNetwork, close = app::closePairing)
        }
        val joined = model.joined
        LaunchedEffect(joined) {
            // Paired for nothing more: what can be done with the device is on its page.
            if (joined != null && !model.follow) {
                app.closePairing()
                app.opening = Notices.Target.Device(joined.device.id)
            }
        }
        LaunchedEffect(model.done) {
            model.done?.let {
                app.closePairing()
                app.lastImport = it
            }
        }
    }
}

/** Pairing with the device that shows a code, then the configurations it has to follow when it
 * was for one. */
@Composable
internal fun PairScreen(model: PairModel, localNetwork: LocalNetwork, close: () -> Unit) {
    val joined = model.joined?.takeIf { model.follow }
    Scaffold(
        modifier = Modifier.wash(Wash.Page), containerColor = Color.Transparent,
        topBar = { PageBar({ Text(joined?.device?.name ?: tr(S.pair_action), maxLines = 1, overflow = TextOverflow.MiddleEllipsis) }, Wash.Page, BarBack(Icons.Outlined.Close, tr(S.close), close)) },
    ) { padding ->
        LazyColumn(
            Modifier.fillMaxSize().clearOfSides().imePadding(),
            contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = padding.calculateTopPadding() + 8.dp, bottom = padding.calculateBottomPadding() + 24.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            if (joined == null) {
                item(key = "code") { CodeCard(model, localNetwork) }
            } else {
                item(key = "profiles") { JoinedProfiles(model, joined) }
            }
            model.problem?.let { p -> item(key = "error") { ProblemLine(p.text, Modifier.padding(horizontal = 4.dp), p.next) } }
            if (joined == null && !localNetwork.granted && model.error != null) {
                item(key = "network") {
                    ProblemLine(TextTable.message.getValue("local_network"), Modifier.padding(horizontal = 4.dp)) { TextButton(onClick = localNetwork::allow) { Text(tr(S.allow)) } }
                }
            }
        }
    }
}

@Composable
private fun CodeCard(model: PairModel, localNetwork: LocalNetwork) {
    val context = LocalContext.current
    val activity = LocalActivity.current
    val focus = LocalFocusManager.current
    val camera = rememberCamera(model::camera)
    val network = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) {
        localNetwork.answered(activity?.shouldShowRequestPermissionRationale(LocalNetwork.PERMISSION) == true)
        // Without it the other device may still be reached through Tailscale.
        model.pair()
    }
    RaisedCard(Modifier.fillMaxWidth()) {
        Column(Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            val code = model.validCode
            // While it is typed the start of a code already looks like one.
            var typing by remember { mutableStateOf(false) }
            when {
                model.scanning -> CodeScanner(model::scanned, model::cameraFailed)
                code != null && !typing -> Row(
                    Modifier.fillMaxWidth().clip(ControlShape).background(MaterialTheme.colorScheme.surfaceContainerHighest).padding(start = 12.dp, top = 4.dp, bottom = 4.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Icon(ObjectIcons.Devices, contentDescription = null, tint = Data.colors.accent)
                    Spacer(Modifier.width(12.dp))
                    Text(Links.codeDevice(code) ?: tr(S.pairing_code), maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f))
                    IconButton(onClick = { model.edit("") }, enabled = !model.busy) { Icon(Icons.Outlined.Close, contentDescription = tr(S.clear)) }
                }
                else -> Field(
                    value = model.code, onValueChange = model::edit, modifier = Modifier.fillMaxWidth().onFocusChanged { typing = it.isFocused },
                    label = { Text(tr(S.pairing_code)) }, placeholder = { Text("rivulet://pair") }, maxLines = 3,
                )
            }
            Row(verticalAlignment = Alignment.CenterVertically) {
                TextButton(enabled = !model.busy, onClick = {
                    focus.clearFocus()
                    pasted(context)?.let {
                        model.stopScanning()
                        model.edit(it)
                    } ?: model.nothingPasted()
                }) {
                    Icon(Icons.Outlined.ContentPaste, contentDescription = null, modifier = Modifier.size(18.dp))
                    Spacer(Modifier.width(6.dp))
                    Text(tr(S.paste))
                }
                if (model.scanning) {
                    TextButton(onClick = model::stopScanning) { Text(tr(S.stop_scanning)) }
                } else {
                    TextButton(enabled = !model.busy, onClick = {
                        focus.clearFocus()
                        camera()
                    }) {
                        Icon(Icons.Outlined.QrCodeScanner, contentDescription = null, modifier = Modifier.size(18.dp))
                        Spacer(Modifier.width(6.dp))
                        Text(tr(S.scan_code))
                    }
                }
            }
            if (model.cameraRefused) CameraRefused()
            Field(
                value = model.name, onValueChange = { model.name = it }, enabled = !model.busy, singleLine = true,
                label = { Text(tr(S.this_phone_s_name)) }, modifier = Modifier.fillMaxWidth(),
            )
            Row(verticalAlignment = Alignment.CenterVertically) {
                Spacer(Modifier.weight(1f))
                if (model.busy) CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
                Spacer(Modifier.width(12.dp))
                Button(
                    onClick = {
                        focus.clearFocus()
                        if (localNetwork.askFirst()) network.launch(LocalNetwork.PERMISSION) else model.pair()
                    },
                    enabled = model.ready,
                ) { Text(tr(S.pair_action)) }
            }
        }
    }
}

/** Turns the camera on, asking the system for it the first time; [answer] is whether it may be used. */
@Composable
internal fun rememberCamera(answer: (Boolean) -> Unit): () -> Unit {
    val context = LocalContext.current
    val ask = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission(), answer)
    return {
        if (ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) answer(true)
        else ask.launch(Manifest.permission.CAMERA)
    }
}

@Composable
internal fun CameraRefused() {
    val context = LocalContext.current
    ProblemLine(tr(S.camera_access_denied)) {
        TextButton(onClick = { context.startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, "package:${context.packageName}".toUri())) }) { Text(tr(S.open_settings)) }
    }
}

/** What the back camera sees; every QR code in it is given to [found]. */
@Composable
internal fun CodeScanner(found: (String) -> Unit, failed: () -> Unit) {
    val context = LocalContext.current
    val view = remember { TextureView(context) }
    val camera = remember { QrCamera(context, view, found, failed) }
    // Another app may take the camera while this one is behind it.
    LifecycleResumeEffect(camera) {
        camera.start()
        onPauseOrDispose { camera.stop() }
    }
    DisposableEffect(camera) { onDispose(camera::stop) }
    AndroidView({ view }, Modifier.fillMaxWidth().aspectRatio(1f).clip(ControlShape))
}

/** The other device's configurations, each to follow. */
@Composable
private fun JoinedProfiles(model: PairModel, joined: LinkJoined) {
    FormSection(header = tr(S.configuration)) {
        if (joined.profiles.isEmpty()) FormRow { Text(tr(S.no_configuration), color = Data.colors.t3) }
        joined.profiles.forEachIndexed { i, p ->
            if (i > 0) FormDivider()
            LinkProfileRow(p, busy = model.busy, fetching = model.following == p.name) { model.follow(p) }
        }
    }
}

/** A configuration of another device: whether that one uses it, what follows it here, or 跟随. */
@Composable
internal fun LinkProfileRow(p: LinkProfile, busy: Boolean, fetching: Boolean, follow: () -> Unit) {
    FormRow {
        Column(Modifier.weight(1f)) {
            Text(p.name, style = MaterialTheme.typography.bodyLarge, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
            if (p.current) Caption(tr(S.active))
        }
        when {
            fetching -> CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
            p.followedBy != null -> Text(if (p.followedBy == p.name) tr(S.following_status) else tr(S.following_named, p.followedBy), style = MaterialTheme.typography.bodyMedium, color = Data.colors.t3, maxLines = 1, overflow = TextOverflow.Ellipsis)
            else -> TextButton(onClick = follow, enabled = !busy) { Text(tr(S.follow)) }
        }
    }
}

/** What went wrong, in the colour of a failure; what to do about it under it ([next]), or at the
 * end when it is done here. */
@Composable
internal fun ProblemLine(text: String, modifier: Modifier = Modifier, next: String? = null, action: @Composable RowScope.() -> Unit = {}) {
    Row(modifier.fillMaxWidth(), verticalAlignment = if (next == null) Alignment.CenterVertically else Alignment.Top, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Icon(Icons.Outlined.Warning, contentDescription = null, tint = Data.colors.reject, modifier = Modifier.size(18.dp))
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
            Text(text, color = Data.colors.reject, style = MaterialTheme.typography.bodyMedium, maxLines = 6, overflow = TextOverflow.Ellipsis)
            next?.let { NextStep(it) }
        }
        action()
    }
}

/** What to do about what went wrong: a sentence of the kernel's, whole. */
@Composable
internal fun NextStep(text: String, modifier: Modifier = Modifier) = Text(text, modifier, color = Data.colors.t2, style = MaterialTheme.typography.bodyMedium)
