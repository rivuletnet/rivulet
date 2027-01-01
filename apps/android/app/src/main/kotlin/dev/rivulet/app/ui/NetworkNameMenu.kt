package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import android.Manifest
import android.content.Intent
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.ArrowDropDown
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TextField
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.rivulet.app.logic.NetworkText
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.WifiNameAccess
import dev.rivulet.control.NetworkIdentity
import dev.rivulet.control.NetworkKind

/**
 * A network's name with a small triangle. Tapping it opens 改名…, 恢复为「…」 while the user's
 * name is on it, and, for a Wi-Fi network while the app may still ask, 显示 Wi-Fi 名称.
 * Without the network (the kernel does not know [id]), [shown] as plain text.
 */
@Composable
fun NetworkName(
    store: KernelStore,
    id: String?,
    shown: String,
    style: TextStyle,
    modifier: Modifier = Modifier,
    fontWeight: FontWeight? = null,
    maxLines: Int = 1,
) {
    val network = id?.let(store::network)
    if (network == null) {
        Text(shown, style = style, fontWeight = fontWeight, maxLines = maxLines, overflow = TextOverflow.Ellipsis, modifier = modifier)
        return
    }
    var open by remember { mutableStateOf(false) }
    var renaming by remember { mutableStateOf(false) }
    val ask = rememberWifiNameAsk(store)
    Box(modifier) {
        Row(Modifier.clip(RoundedCornerShape(6.dp)).clickable { open = true }, verticalAlignment = Alignment.CenterVertically) {
            Text(
                NetworkText.name(network), style = style, fontWeight = fontWeight, maxLines = maxLines, overflow = TextOverflow.Ellipsis,
                modifier = Modifier.weight(1f, fill = false),
            )
            Icon(Icons.Rounded.ArrowDropDown, contentDescription = null, tint = Data.colors.t4, modifier = Modifier.size(20.dp))
        }
        Menu(expanded = open, onDismissRequest = { open = false }) {
            DropdownMenuItem(text = { Text(tr(S.rename)) }, onClick = {
                open = false
                renaming = true
            })
            NetworkText.restoreTitle(network)?.let { restore ->
                DropdownMenuItem(text = { Text(restore) }, onClick = {
                    open = false
                    store.renameNetwork(network.id, null)
                })
            }
            val offer = if (network.kind == NetworkKind.Wifi) store.wifiNames?.offer else null
            if (offer != null) {
                DropdownMenuItem(text = { Text(tr(S.show_wi_fi_name)) }, onClick = {
                    open = false
                    ask(offer)
                })
            }
        }
    }
    if (renaming) RenameNetwork(store, network) { renaming = false }
}

/** Does what [WifiNameAccess.offer] says: asks for location permission, or opens the system's
 * location settings. */
@Composable
internal fun rememberWifiNameAsk(store: KernelStore): (WifiNameAccess.Offer) -> Unit {
    val context = LocalContext.current
    val ask = rememberLauncherForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) {
        val activity = context as? android.app.Activity
        store.wifiNames?.answered(activity?.shouldShowRequestPermissionRationale(Manifest.permission.ACCESS_FINE_LOCATION) == true)
    }
    return { offer ->
        when (offer) {
            // Android 12 on ignores a request for the precise location alone.
            WifiNameAccess.Offer.Ask -> ask.launch(arrayOf(Manifest.permission.ACCESS_FINE_LOCATION, Manifest.permission.ACCESS_COARSE_LOCATION))
            WifiNameAccess.Offer.TurnOnLocation -> context.startActivity(Intent(Settings.ACTION_LOCATION_SOURCE_SETTINGS))
        }
    }
}

/** The name to give, over what the network is called without one; empty drops the name. */
@Composable
private fun RenameNetwork(store: KernelStore, network: NetworkIdentity, close: () -> Unit) {
    // Selected, so typing replaces it.
    var name by remember { NetworkText.userName(network).orEmpty().let { mutableStateOf(TextFieldValue(it, TextRange(0, it.length))) } }
    val focus = remember { FocusRequester() }
    LaunchedEffect(Unit) { focus.requestFocus() }
    AlertDialog(
        onDismissRequest = close,
        title = { Text(tr(S.name_network)) },
        text = {
            TextField(
                value = name, shape = ControlShape, colors = fieldColors(), onValueChange = { name = it }, singleLine = true, placeholder = { Text(NetworkText.fallback(network)) },
                modifier = Modifier.focusRequester(focus),
            )
        },
        confirmButton = {
            TextButton(onClick = {
                store.renameNetwork(network.id, name.text)
                close()
            }) { Text(tr(S.ok)) }
        },
        dismissButton = { TextButton(onClick = close) { Text(tr(S.cancel)) } },
    )
}
