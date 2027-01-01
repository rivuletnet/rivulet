package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import android.content.Context
import android.content.Intent
import androidx.activity.compose.LocalActivity
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.ContentCopy
import androidx.compose.material.icons.outlined.Share
import androidx.compose.material.icons.outlined.Warning
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.DialogProperties
import androidx.core.content.FileProvider
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewmodel.compose.viewModel
import androidx.navigation.NavHostController
import dev.rivulet.app.RivuletApplication
import dev.rivulet.app.model.ConfigModel
import dev.rivulet.app.model.NearbyDevice
import dev.rivulet.app.model.NearbyModel
import dev.rivulet.app.model.Sharing
import dev.rivulet.app.system.Background
import dev.rivulet.app.system.LocalNetwork
import dev.rivulet.embed.SealedShare
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** The configuration sealed for the page that is open; the passphrase stays while the phone is turned. */
class SealedModel : ViewModel() {
    private var of: String? = null
    var sealed: SealedShare? by mutableStateOf(null)
        private set

    suspend fun seal(sharing: Sharing, name: String, text: String) {
        if (of == text) return
        sealed = null
        val made = withContext(Dispatchers.IO) { sharing.seal(name, text) }
        of = text
        sealed = made
    }
}

/** Gives the configuration [name] to someone: a device nearby, or whoever another app reaches. */
@Composable
fun ShareProfileScreen(app: RivuletApplication, model: ConfigModel, name: String, nav: NavHostController) {
    val context = LocalContext.current
    val activity = LocalActivity.current
    val nearby = app.nearby
    val store = model.store
    LaunchedEffect(store.configVersion) { if (model.fileText == null) model.load() }
    // One that follows another device has only that in its file.
    val text = model.followedText ?: model.fileText
    val held = viewModel { SealedModel() }
    LaunchedEffect(text) { if (text != null) held.seal(app.sharing, name, text) }
    DisposableEffect(Unit) {
        nearby.look()
        onDispose { if (activity?.isChangingConfigurations != true) nearby.rest() }
    }
    SubScaffold(tr(S.share_named, name), nav) { padding ->
        Column(
            Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(formPadding(padding)),
            verticalArrangement = Arrangement.spacedBy(24.dp),
        ) {
            Nearby(nearby, app.localNetwork) { if (text != null) nearby.send(it, name, text) }
            Elsewhere(held.sealed) { send(context, name, it) }
        }
    }
}

@Composable
private fun Nearby(nearby: NearbyModel, localNetwork: LocalNetwork, send: (NearbyDevice) -> Unit) {
    val sending = nearby.sending
    val devices = nearby.rows
    val trouble = nearby.trouble
    FormSection(header = tr(S.nearby)) {
        devices.forEachIndexed { i, d ->
            if (i > 0) FormDivider(58.dp)
            DeviceRow(d, sending?.takeIf { it.device.id == d.id }, nearby.outcomes[d.id], { send(d) }, nearby::cancel)
        }
        if (trouble != null) {
            if (devices.isNotEmpty()) FormDivider(58.dp)
            FormRow {
                Icon(Icons.Outlined.Warning, contentDescription = null, tint = Data.colors.reject, modifier = Modifier.size(22.dp))
                Text(if (trouble == "denied") tr(S.can_t_access_local_network) else tr(S.can_t_find_nearby_devices), Modifier.weight(1f).padding(start = 8.dp), style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1)
                if (trouble == "denied") TextButton(onClick = localNetwork::allow) { Text(tr(S.open_settings)) }
            }
        } else if (devices.isEmpty()) FormRow {
            CircularProgressIndicator(Modifier.padding(2.dp).size(18.dp), strokeWidth = 2.dp)
            Text(tr(S.ask_the_recipient_to_open_configuration_tap), Modifier.padding(start = 8.dp), style = MaterialTheme.typography.bodyLarge, color = Data.colors.t2)
        }
    }
}

/** A tap gives the configuration to the device, and takes it back while it waits. */
@Composable
private fun DeviceRow(d: NearbyDevice, sending: NearbyModel.Sending?, outcome: NearbyModel.Outcome?, send: () -> Unit, cancel: () -> Unit) {
    FormRow(onClick = if (sending != null) cancel else send, minHeight = 60.dp) {
        Icon(platformIcon(d.platform), contentDescription = null, tint = Data.colors.t2, modifier = Modifier.size(22.dp))
        Column(Modifier.weight(1f).padding(start = 8.dp)) {
            Text(d.name, style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
            if (sending != null) Caption(tr(S.waiting_for_recipient))
            else if (outcome != null) Caption(outcome.text, color = if (outcome.sent) Data.colors.ok else Data.colors.reject)
        }
        if (sending != null) {
            if (sending.digits == null) CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp) else Digits(sending.digits)
            IconButton(onClick = cancel) { Icon(Icons.Outlined.Close, contentDescription = tr(S.withdraw), tint = Data.colors.t3) }
        }
    }
}

/** The four figures both screens show. */
@Composable
private fun Digits(digits: String) = Text(
    digits, style = MaterialTheme.typography.headlineSmall.copy(fontFamily = FontFamily.Monospace, fontWeight = FontWeight.SemiBold), color = Data.colors.t1, maxLines = 1,
)

@Composable
private fun Elsewhere(sealed: SealedShare?, send: (SealedShare) -> Unit) {
    val context = LocalContext.current
    FormSection(header = tr(S.send_to_another_app)) {
        FormRow(onClick = sealed?.let { { copy(context, tr(S.passphrase), it.passphrase) } }, minHeight = 68.dp) {
            if (sealed == null) CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp) else {
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
                    Text(sealed.passphrase, style = MaterialTheme.typography.titleLarge.copy(fontFamily = FontFamily.Monospace), color = Data.colors.t1, maxLines = 1)
                    Caption(tr(S.send_the_passphrase_separately))
                }
                Icon(Icons.Outlined.ContentCopy, contentDescription = tr(S.copy), tint = Data.colors.accent, modifier = Modifier.size(20.dp))
            }
        }
        FormDivider()
        FormRow(Modifier.alpha(if (sealed != null) 1f else 0.5f), onClick = sealed?.let { { send(it) } }) {
            Icon(Icons.Outlined.Share, contentDescription = null, tint = Data.colors.accentText, modifier = Modifier.size(22.dp))
            Text(tr(S.send), Modifier.padding(start = 8.dp), style = MaterialTheme.typography.bodyLarge, color = Data.colors.accentText)
        }
    }
}

/** As a message when it fits one, else as a file. */
private fun send(context: Context, name: String, sealed: SealedShare) {
    val message = tr(S.open_in_rivulet_copy_this_entire_message, sealed.text)
    val intent = Intent(Intent.ACTION_SEND)
    if (message.length <= MESSAGE_LIMIT) intent.setType("text/plain").putExtra(Intent.EXTRA_TEXT, message)
    else {
        val shared = File(context.cacheDir, "shared").apply { deleteRecursively(); mkdirs() }
        val file = shared.resolve("$name.rivulet").apply { writeText(sealed.text) }
        intent.setType("application/octet-stream").addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            .putExtra(Intent.EXTRA_STREAM, FileProvider.getUriForFile(context, "${context.packageName}.files", file))
    }
    Background.open(context, listOf(Intent.createChooser(intent, tr(S.share_named, name))))
}

private const val MESSAGE_LIMIT = 3_000

/** Another device wants to give a configuration. */
@Composable
internal fun OfferHost(nearby: NearbyModel) {
    val offer = nearby.offer?.takeIf { !it.accepted } ?: return
    AlertDialog(
        // Not by a tap beside it: the other one waits for an answer.
        onDismissRequest = { nearby.answer(false) },
        properties = DialogProperties(dismissOnClickOutside = false),
        title = { Text(if (offer.name.isBlank()) tr(S.wants_to_share_a_configuration, offer.device) else tr(S.wants_to_share, offer.device, offer.name)) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Digits(offer.digits)
                Text(tr(S.accept_only_if_the_numbers_on_both))
            }
        },
        confirmButton = { TextButton(onClick = { nearby.answer(true) }) { Text(tr(S.accept)) } },
        dismissButton = { TextButton(onClick = { nearby.answer(false) }) { Text(tr(S.decline)) } },
    )
}
