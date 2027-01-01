package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.app.logic.Format
import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.net.Uri
import android.provider.OpenableColumns
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Add
import androidx.compose.material.icons.outlined.ContentPaste
import androidx.compose.material.icons.outlined.FileOpen
import androidx.compose.material.icons.outlined.QrCodeScanner
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import androidx.navigation.NavHostController
import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.DeviceShape
import dev.rivulet.app.logic.EndpointDraft
import dev.rivulet.app.logic.EndpointKind
import dev.rivulet.app.logic.ImportPlan
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.WireGuardKey
import dev.rivulet.app.model.EndpointEditor
import dev.rivulet.app.model.EndpointModel
import dev.rivulet.app.model.EndpointRemoval
import dev.rivulet.control.get
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonPrimitive

/**
 * An endpoint's form: every parameter in one page, whichever file keeps it. What a new WireGuard
 * endpoint can be filled from; the name when new; the fields used most; WireGuard's peers, one
 * block each with this device's pre-shared key; the groups of a followed configuration; the rest
 * under 更多; removing it. Of the other device's endpoint only what this device keeps is here.
 */
@Composable
fun EndpointFormScreen(model: EndpointModel, route: EndpointFormRoute, nav: NavHostController, removed: () -> Unit, saved: (String) -> Unit) {
    val (name, type) = route
    // Begun once per screen; kept across configuration changes by the model.
    val screen = rememberSaveable { java.util.UUID.randomUUID().toString() }
    val editor = remember(screen) {
        model.editor?.takeIf { it.screen == screen }
            ?: (if (name == null) model.new(type, route.ownServer) else model.edit(name, route.leftOut)).also { it.screen = screen }
    }
    val catalog = model.store.catalog
    val title = if (editor.isNew) tr(S.add, catalog.label(type)) else tr(S.named_settings, editor.draft.name)
    val back = rememberBack(nav)
    val leave = discardGuard(editor.edited && !editor.busy, back)
    SubScaffold(
        title, nav, onBack = leave, wash = Wash.Page,
        bottomBar = {
            EditBar(
                editor.actions(back::go) {
                    editor.save { n ->
                        model.editor = null
                        saved(n)
                    }
                },
            )
        },
    ) { padding ->
        LazyColumn(
            contentPadding = PaddingValues(start = 16.dp, end = 16.dp, top = padding.calculateTopPadding() + 8.dp, bottom = padding.calculateBottomPadding() + 16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            val (primary, more) = EndpointDraft.layout(type, catalog, route.ownServer).let { (first, rest) ->
                val here = DeviceShape.identityFields(type, catalog)
                if (editor.theirs) first.filter { it in here } to rest.filter { it in here } else first to rest
            }
            val referable = model.store.summary.components.map { it.name }.filter { it != editor.draft.name }
            if (editor.isNew && EndpointKind.importsConf(type)) item(key = "source") { ConfSource(editor) }
            item(key = "fields") {
                Block(null) {
                    if (editor.isNew) {
                        Field(
                            value = editor.draft.name, onValueChange = { editor.draft = editor.draft.copy(name = it) }, singleLine = true,
                            label = { Text(tr(S.name)) }, modifier = Modifier.fillMaxWidth(),
                        )
                    }
                    Fields(editor, catalog, primary, referable)
                }
            }
            if (EndpointKind.hasPeers(type)) peers(editor, catalog)
            // The other device's rules do not name it: this is how traffic gets to it. A tailnet's
            // own addresses find Tailscale without that.
            if (editor.memberOf.isNotEmpty() && type != EndpointKind.TAILSCALE) {
                item(key = "groups") {
                    FormHeader(tr(S.in_these_groups), small = true)
                    FormSection { Groups(editor) }
                }
            }
            if (more.isNotEmpty()) {
                item(key = "more") {
                    Expandable(tr(S.more)) {
                        Fields(editor, catalog, more, referable)
                        if (editor.memberOf.isNotEmpty() && type == EndpointKind.TAILSCALE) Expandable(tr(S.in_these_groups), nested = true) { Groups(editor) }
                    }
                }
            }
            editor.removal?.let { r ->
                item(key = "remove") {
                    Spacer(Modifier.height(24.dp))
                    RemoveRow(r) {
                        model.editor = null
                        removed()
                    }
                }
            }
        }
    }
}

/** What fills the form: a wg-quick file, its text, or its code. */
@Composable
private fun ConfSource(editor: EndpointEditor) {
    val context = LocalContext.current
    var scanning by rememberSaveable { mutableStateOf(false) }
    val pick = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) readText(context, uri)?.let { (file, text) -> editor.load(text, file) } ?: run { editor.error = tr(S.can_t_read_this_file) }
    }
    val camera = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) {
        scanning = it
        editor.error = if (it) null else tr(S.camera_access_denied)
    }
    RaisedCard(Modifier.fillMaxWidth()) {
        Column(Modifier.padding(horizontal = 8.dp, vertical = 4.dp)) {
            if (scanning) {
                Column(Modifier.padding(8.dp)) {
                    CodeScanner(found = {
                        scanning = false
                        editor.load(it, null)
                    }, failed = {
                        scanning = false
                        editor.error = tr(S.can_t_open_camera)
                    })
                }
            }
            Row {
                SourceButton(Icons.Outlined.FileOpen, tr(S.choose_file)) { pick.launch(arrayOf("*/*")) }
                SourceButton(Icons.Outlined.ContentPaste, tr(S.paste)) {
                    pasted(context)?.let {
                        scanning = false
                        editor.load(it, null)
                    } ?: run { editor.error = ImportPlan.NOTHING_PASTED }
                }
                SourceButton(Icons.Outlined.QrCodeScanner, if (scanning) tr(S.stop_scanning) else tr(S.scan_code)) {
                    when {
                        scanning -> scanning = false
                        ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED -> scanning = true
                        else -> camera.launch(Manifest.permission.CAMERA)
                    }
                }
            }
        }
    }
}

@Composable
private fun SourceButton(icon: ImageVector, text: String, onClick: () -> Unit) {
    TextButton(onClick = onClick) {
        Icon(icon, contentDescription = null, modifier = Modifier.size(18.dp))
        Spacer(Modifier.width(6.dp))
        Text(text)
    }
}

/** The groups of the followed configuration, and whether each takes it. */
@Composable
private fun Groups(editor: EndpointEditor) {
    Rows(editor.memberOf.keys.toList()) { g -> ToggleRow(g, editor.memberOf[g] == true) { v -> editor.memberOf += g to v } }
}

/** Asked about once the kernel has said what the removal touches, or what is in its way. */
@Composable
private fun RemoveRow(removal: EndpointRemoval, removed: () -> Unit) {
    val scope = rememberCoroutineScope()
    var asking by remember { mutableStateOf(false) }
    FormSection {
        DestructiveRow(tr(S.delete_endpoint)) {
            scope.launch {
                removal.prepare()
                asking = true
            }
        }
    }
    if (asking) RemovalDialog(removal, { asking = false }, removed)
}

private val EndpointRemoval.title get() = Phrase.message("endpoint_remove", "type" to EndpointKind.title(type), "endpoint" to name)

/** Asks about [removal], checked before, or says what is in its way. */
@Composable
internal fun RemovalDialog(removal: EndpointRemoval, close: () -> Unit, removed: () -> Unit = {}) {
    val scope = rememberCoroutineScope()
    val problem = removal.error
    if (problem != null) {
        AlertDialog(
            onDismissRequest = close, title = { Text(removal.title) }, text = { Text(problem) },
            confirmButton = { TextButton(onClick = close) { Text(tr(S.ok)) } },
        )
        return
    }
    val flows = removal.affectedFlows?.takeIf { it > 0 }?.let { tr(S.connections_that_will_stay_open, it) }.orEmpty()
    Confirm(removal.title, tr(S.delete_action), danger = true, message = (flows + removal.kept.orEmpty()).ifEmpty { null }, onDismiss = close) {
        scope.launch {
            if (removal.remove()) {
                close()
                removed()
            }
        }
    }
}

@Composable
private fun Fields(editor: EndpointEditor, catalog: Catalog, names: List<String>, referable: List<String>) {
    val type = editor.draft.type
    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
        names.mapNotNull { EndpointDraft.field(it, type, catalog) }.forEach { f ->
            // What to type, not the server of those who have none of their own.
            val example = if (editor.ownServer && f.name == "control_url") EndpointKind.OWN_SERVER_EXAMPLE else DeviceShape.placeholder(f.name)
            SchemaField(catalog, f, editor.draft[f.name], referable, example) { v -> editor.draft = editor.draft.with(f.name, v) }
            if (f.name == "private_key") PublicKey(editor)
        }
    }
}

/** The public key of the private key: what the other side needs; a new pair on request. */
@Composable
private fun PublicKey(editor: EndpointEditor) {
    val key = (editor.draft["private_key"] as? JsonPrimitive)?.content?.let(WireGuardKey::publicKey)
    Row(verticalAlignment = Alignment.CenterVertically) {
        Text(tr(S.local_public_key), color = MaterialTheme.colorScheme.onSurfaceVariant, modifier = Modifier.width(88.dp))
        if (key != null) {
            Column(Modifier.weight(1f)) { CopyText(key) }
        } else {
            Text("—", color = Data.colors.t4, modifier = Modifier.weight(1f))
        }
        TextButton(onClick = { editor.draft = editor.draft.with("private_key", JsonPrimitive(WireGuardKey.generate())) }) { Text(tr(S.new_key)) }
    }
}

/** One block per peer, its fields in the order a wg-quick file has them, then this device's key. */
private fun androidx.compose.foundation.lazy.LazyListScope.peers(editor: EndpointEditor, catalog: Catalog) {
    val theirs = editor.theirs
    val type = editor.draft.type
    val spec = EndpointDraft.field("peers", type, catalog)
    val order = listOf("public_key", "address", "port", "allowed_ips", "persistent_keepalive_interval", "reserved")
    val peerFields = catalog.fields(catalog.resolve(spec?.schema ?: JsonNull)["items"] ?: JsonNull)
        .sortedBy { order.indexOf(it.name).let { i -> if (i < 0) order.size else i } }
    val psk = catalog.deviceEndpointFields()["peers"]?.let { catalog.fields(catalog.resolve(it.schema)["additionalProperties"] ?: JsonNull) }
        ?.firstOrNull { it.name == "pre_shared_key" }
    val peers = editor.draft.peers
    peers.forEachIndexed { i, peer ->
        item(key = "peer-${peer.id}") {
            RaisedCard {
                Column(Modifier.fillMaxWidth().padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Text(if (peers.size > 1) tr(S.peer, i + 1) else tr(S.peer_label), style = MaterialTheme.typography.titleSmall, color = Data.colors.t2, modifier = Modifier.weight(1f))
                        if (peers.size > 1 && !theirs) TextButton(onClick = { editor.draft = editor.draft.removePeer(peer.id) }) { Text(tr(S.delete_action)) }
                    }
                    // Which peer the key is for.
                    if (theirs) peer.value["public_key"]?.let { Caption((it as? JsonPrimitive)?.content.orEmpty()) }
                    else peerFields.forEach { f ->
                        SchemaField(catalog, f, peer.value[f.name], emptyList()) { v ->
                            editor.draft = editor.draft.withPeer(peer.id) { p -> p.copy(value = if (v == null || v is JsonNull) p.value - f.name else p.value + (f.name to v)) }
                        }
                    }
                    psk?.let { f ->
                        SchemaField(catalog, f, peer.preSharedKey?.let(::JsonPrimitive), emptyList()) { v ->
                            editor.draft = editor.draft.withPeer(peer.id) { p -> p.copy(preSharedKey = (v as? JsonPrimitive)?.content?.ifEmpty { null }) }
                        }
                    }
                }
            }
        }
    }
    if (!theirs) item(key = "add-peer") {
        TextButton(onClick = { editor.draft = editor.draft.addPeer() }) {
            Icon(Icons.Outlined.Add, contentDescription = null, modifier = Modifier.size(18.dp))
            Spacer(Modifier.width(6.dp))
            Text(tr(S.add_peer))
        }
    }
}

/** Why it cannot be saved and what a wg-quick file left out, over saving it. */
private fun EndpointEditor.actions(close: () -> Unit, save: () -> Unit) = EditActions(
    shows = changed || error != null, ready = changed && problem == null, save = save, title = if (isNew) tr(S.add_action) else tr(S.save),
    discard = if (edited) ({ if (isNew) close() else discard() }) else null, stays = !isNew,
    message = listOfNotNull(error ?: problem.takeIf { changed }, ignored.takeIf { it.isNotEmpty() }?.let { tr(S.not_imported) + it.joinToString(Format.listSeparator) }).joinToString("\n").ifEmpty { null }, busy = busy,
)

/** A picked file's name and text, or null when it cannot be read. */
private fun readText(context: Context, uri: Uri): Pair<String?, String>? = runCatching {
    val name = context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
        if (c.moveToFirst()) c.getString(0) else null
    }
    val text = context.contentResolver.openInputStream(uri)?.use { it.readBytes().decodeToString() } ?: return null
    name to text
}.getOrNull()
