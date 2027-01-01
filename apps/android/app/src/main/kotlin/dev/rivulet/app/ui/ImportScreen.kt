package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.app.quantity
import dev.rivulet.app.R
import android.content.ClipboardManager
import android.content.Context
import androidx.activity.compose.LocalActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.InsertDriveFile
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.ContentPaste
import androidx.compose.material.icons.outlined.Devices
import androidx.compose.material.icons.outlined.ExpandLess
import androidx.compose.material.icons.outlined.ExpandMore
import androidx.compose.material.icons.outlined.FileOpen
import androidx.compose.material.icons.outlined.Info
import androidx.compose.material.icons.outlined.QrCodeScanner
import androidx.compose.material.icons.outlined.Warning
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.DialogWindowProvider
import androidx.core.view.WindowCompat
import dev.rivulet.app.RivuletApplication
import dev.rivulet.app.logic.Cleaning
import dev.rivulet.app.logic.ConfigText
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.ImportPlan
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.model.ImportModel
import dev.rivulet.app.model.NearbyModel

/** The import page over whatever is shown. */
@Composable
fun ImportHost(app: RivuletApplication) {
    app.importing?.let { model ->
        if (model.into == null) Seen(app.nearby, model)
        PageOver(onBack = { if (model.scanning) model.stopScanning() else if (model.preview != null) model.again() else app.closeImport() }) {
            ImportScreen(model, close = app::closeImport, follow = { app.closeImport(); app.openPairing(follow = true) }) { if (model.into == null) Receiving(app) }
        }
        LaunchedEffect(model.done) {
            model.done?.let {
                app.closeImport()
                app.lastImport = it
            }
        }
    }
}

/** Others see this phone while the page of [model] is open, also over a turn of it. */
@Composable
internal fun Seen(nearby: NearbyModel, model: ImportModel) {
    val activity = LocalActivity.current
    DisposableEffect(model) {
        nearby.show(model)
        onDispose { if (activity?.isChangingConfigurations != true) nearby.hide(model) }
    }
}

/** A page over whatever is shown, not a dialog: nothing dimmed, the status bar's icons as on the
 * page below. */
@Composable
internal fun PageOver(onBack: () -> Unit, content: @Composable () -> Unit) {
    Dialog(onDismissRequest = onBack, properties = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false)) {
        val view = LocalView.current
        val dark = isSystemInDarkTheme()
        SideEffect {
            (view.parent as? DialogWindowProvider)?.window?.let { w ->
                w.setDimAmount(0f)
                WindowCompat.getInsetsController(w, view).apply {
                    isAppearanceLightStatusBars = !dark
                    isAppearanceLightNavigationBars = !dark
                }
            }
        }
        content()
    }
}

/** Bringing a configuration in: where it comes from, then what was read. */
@Composable
internal fun ImportScreen(model: ImportModel, close: () -> Unit, follow: () -> Unit, under: @Composable () -> Unit = {}) {
    val read = model.preview != null
    Scaffold(
        modifier = Modifier.wash(Wash.Page).imePadding(), containerColor = Color.Transparent,
        topBar = {
            PageBar({ Text(model.heading, maxLines = 1, overflow = TextOverflow.Ellipsis) }, Wash.Page, back = if (read) BarBack(model::again) else BarBack(Icons.Outlined.Close, tr(S.close), close))
        },
        bottomBar = {
            when (model.preview) {
                null -> ReadButton(model)
                is ImportModel.Preview.Config -> BottomAction(tr(S.import_action), busy = model.keeping, wash = Wash.Page, onClick = model::apply)
                is ImportModel.Preview.Nodes -> BottomAction(tr(S.add_nodes), busy = model.keeping, enabled = model.group.isNotEmpty(), wash = Wash.Page, onClick = model::apply)
            }
        },
    ) { padding ->
        Column(
            Modifier.fillMaxSize().clearOfSides().verticalScroll(rememberScrollState()).padding(formPadding(padding)),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) { if (read) ImportReview(model) else ImportForm(model, follow, under) }
    }
}

/** 继续, for what was typed; while it is read, the way to stop. */
@Composable
internal fun ReadButton(model: ImportModel, go: () -> Unit = model::read) {
    val focus = LocalFocusManager.current
    BottomAction(if (model.error != null && model.canRead) Phrase.button("retry_managed") else tr(S.continue_action), busy = model.reading, enabled = model.canRead && !model.scanning, cancel = model::cancel, wash = Wash.Page) {
        focus.clearFocus()
        go()
    }
}

/** Where a configuration comes from: an address or text typed, pasted or scanned, a file, or
 * another device. The guide's first step and the import page are both this. */
@Composable
internal fun ImportForm(model: ImportModel, follow: () -> Unit, under: @Composable () -> Unit = {}) {
    val context = LocalContext.current
    val focus = LocalFocusManager.current
    val pick = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri -> if (uri != null) model.readFile(uri) }
    val camera = rememberCamera(model::camera)
    RaisedCard(Modifier.fillMaxWidth()) {
        Column(Modifier.padding(start = 12.dp, end = 12.dp, top = 12.dp, bottom = 6.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            val file = model.file
            when {
                model.scanning -> CodeScanner(model::scanned, model::cameraFailed)
                file != null -> Row(
                    Modifier.fillMaxWidth().clip(ControlShape).background(Data.colors.control).padding(start = 12.dp, top = 4.dp, bottom = 4.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Icon(Icons.AutoMirrored.Outlined.InsertDriveFile, contentDescription = null, tint = Data.colors.accent)
                    Spacer(Modifier.width(12.dp))
                    Column(Modifier.weight(1f)) {
                        Text(file.first, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
                        Caption(Format.bytes(file.second.toByteArray().size.toLong()))
                    }
                    IconButton(onClick = model::clearFile, enabled = !model.busy) { Icon(Icons.Outlined.Close, contentDescription = tr(S.clear)) }
                }
                else -> Field(
                    value = model.input,
                    onValueChange = model::edit,
                    modifier = Modifier.fillMaxWidth(),
                    enabled = !model.busy,
                    placeholder = { Text(tr(S.subscription_url_or_node_link)) },
                    textStyle = MaterialTheme.typography.bodyLarge.copy(fontFamily = if (ImportPlan.address(model.input) == null && model.input.contains('\n')) FontFamily.Monospace else null),
                    minLines = 3,
                    maxLines = 6,
                    keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Uri),
                )
            }
            FlowRow(itemVerticalAlignment = Alignment.CenterVertically) {
                InputButton(tr(S.paste), Icons.Outlined.ContentPaste, enabled = !model.busy) {
                    focus.clearFocus()
                    pasted(context)?.let(model::put) ?: model.nothingPasted()
                }
                if (model.scanning) InputButton(tr(S.stop_scanning), Icons.Outlined.Close, onClick = model::stopScanning)
                else InputButton(tr(S.scan_code), Icons.Outlined.QrCodeScanner, enabled = !model.busy) {
                    focus.clearFocus()
                    camera()
                }
            }
        }
    }
    if (model.sealed) Passphrase(model)
    model.error?.let { ErrorLine(it) }
    if (model.cameraRefused) CameraRefused()
    FormSection {
        SourceRow(tr(S.select_file), Icons.Outlined.FileOpen, enabled = !model.busy) { pick.launch(arrayOf("*/*")) }
        // What another device has is a configuration of its own.
        if (model.into == null) {
            FormDivider(IconTextStart)
            SourceRow(Phrase.message("guide_follow"), ObjectIcons.Devices, enabled = !model.busy, onClick = follow)
        }
    }
    under()
}

/** Whether someone nearby can give one to this phone; nothing while that does not work. */
@Composable
internal fun Receiving(app: RivuletApplication) {
    val nearby = app.nearby
    nearby.problem?.let { ErrorLine(ImportModel.Problem(it)) }
    if (nearby.seen) Caption(tr(S.people_nearby_can_share_with_this_device), Modifier.padding(horizontal = 16.dp), maxLines = 2)
    else if (nearby.trouble == "denied" && !app.localNetwork.asking) Row(Modifier.padding(horizontal = 16.dp), verticalAlignment = Alignment.CenterVertically) {
        Caption(tr(S.can_t_access_local_network), Modifier.weight(1f, fill = false), maxLines = 2)
        TextButton(onClick = app.localNetwork::allow) { Text(tr(S.open_settings)) }
    }
}

/** What opens a sealed configuration, asked for as soon as one is there. */
@Composable
private fun Passphrase(model: ImportModel) {
    val focus = remember { FocusRequester() }
    val manager = LocalFocusManager.current
    LaunchedEffect(Unit) { focus.requestFocus() }
    Field(
        value = model.passphrase,
        onValueChange = model::unseal,
        modifier = Modifier.fillMaxWidth().focusRequester(focus),
        enabled = !model.busy,
        label = { Text(tr(S.passphrase)) },
        textStyle = MaterialTheme.typography.bodyLarge.copy(fontFamily = FontFamily.Monospace),
        keyboardOptions = KeyboardOptions(capitalization = KeyboardCapitalization.None, autoCorrectEnabled = false, keyboardType = KeyboardType.Password, imeAction = ImeAction.Go),
        keyboardActions = KeyboardActions(onGo = {
            manager.clearFocus()
            model.read()
        }),
        singleLine = true,
    )
}

/** What the clipboard holds as text; null when that is nothing. Read only when the user asks. */
internal fun pasted(context: Context): String? =
    context.getSystemService(ClipboardManager::class.java).primaryClip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(context)?.toString()?.takeIf { it.isNotBlank() }

@Composable
internal fun InputButton(title: String, icon: ImageVector, enabled: Boolean = true, onClick: () -> Unit) {
    TextButton(onClick = onClick, enabled = enabled, modifier = Modifier.heightIn(min = 48.dp)) {
        Icon(icon, contentDescription = null, modifier = Modifier.size(18.dp))
        Spacer(Modifier.width(6.dp))
        Text(title)
    }
}

/** Where the text of a row with an icon begins. */
internal val IconTextStart = FormInset + 24.dp + 16.dp

@Composable
private fun SourceRow(title: String, icon: ImageVector, enabled: Boolean, onClick: () -> Unit) {
    FormRow(Modifier.alpha(if (enabled) 1f else 0.5f), onClick = onClick.takeIf { enabled }, minHeight = 56.dp) {
        Icon(icon, contentDescription = null, tint = Data.colors.accent, modifier = Modifier.size(24.dp))
        Text(title, Modifier.weight(1f).padding(start = 8.dp), style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1)
        Chevron()
    }
}

/** What was read: its name, how much there is, what could not be taken; for nodes alone the
 * group they go into. */
@Composable
internal fun ImportReview(model: ImportModel) {
    val p = model.preview ?: return
    val url = (p as? ImportModel.Preview.Config)?.url ?: ((p as? ImportModel.Preview.Nodes)?.nodes as? ImportPlan.Nodes.Source)?.url
    ReviewCard(if (url != null) ObjectIcons.Subscription else ObjectIcons.Profile, model.title, previewLine(p), p.skipped)
    if (p is ImportModel.Preview.Nodes && !p.there) GroupChoice(model)
    model.error?.let { ErrorLine(it) }
}

/** `Clash · 7 个节点 · 48 条规则`, and whether the subscription ran out. */
internal fun previewLine(p: ImportModel.Preview): String = listOfNotNull(readLine(p), Cleaning.expired(p.userinfo)).joinToString(" · ")

private fun readLine(p: ImportModel.Preview): String = when (p) {
    is ImportModel.Preview.Config -> contentsLine(ConfigText.format(p.preview.format).takeUnless { p.nodesOnly }, p.counts.nodes, p.counts.sources, p.counts.rules)
    is ImportModel.Preview.Nodes -> contentsLine(null, p.count, 0, 0)
}

internal fun contentsLine(format: String?, nodes: Int, sources: Int, rules: Int): String = listOfNotNull(
    format, quantity(R.plurals.nodes_count, nodes).takeIf { nodes > 0 || sources == 0 }, quantity(R.plurals.sources_count, sources).takeIf { sources > 0 }, quantity(R.plurals.rules_count, rules).takeIf { rules > 0 },
).joinToString(" · ")

@Composable
internal fun ReviewCard(icon: ImageVector, title: String, contents: String?, skipped: List<ImportPlan.SkippedLine> = emptyList()) {
    FormSection {
        FormRow(vertical = 16.dp) {
            Icon(icon, contentDescription = null, tint = Data.colors.accent, modifier = Modifier.size(26.dp))
            Column(Modifier.weight(1f).padding(start = 8.dp), verticalArrangement = Arrangement.spacedBy(3.dp)) {
                Text(title, style = MaterialTheme.typography.titleMedium, color = Data.colors.t1, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
                if (contents != null) Text(contents, style = MaterialTheme.typography.bodyMedium.tabular, color = Data.colors.t3)
            }
        }
        if (skipped.isNotEmpty()) {
            FormDivider()
            Skipped(skipped)
        }
    }
}

@Composable
private fun GroupChoice(model: ImportModel) {
    var open by remember { mutableStateOf(false) }
    FormSection {
        Box {
            FormValueRow(tr(S.join_group), model.group, { open = true })
            Menu(expanded = open, onDismissRequest = { open = false }) {
                model.groupChoices.forEach { g -> DropdownMenuItem(text = { Text(g) }, onClick = { model.group = g; open = false }) }
            }
        }
    }
}

@Composable
internal fun ErrorLine(problem: ImportModel.Problem) {
    Explained(problem.help, Modifier.padding(horizontal = 4.dp)) {
        Row(verticalAlignment = Alignment.Top, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            Icon(Icons.Outlined.Warning, contentDescription = null, tint = Data.colors.reject, modifier = Modifier.size(18.dp))
            Text(problem.text, color = Data.colors.reject, style = MaterialTheme.typography.bodyMedium, maxLines = 6, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false))
        }
    }
}

/**
 * A line in the app's words; when the kernel's own words say more, an ⓘ, a tap shows them under
 * the line and a long press copies them.
 */
@OptIn(ExperimentalFoundationApi::class)
@Composable
internal fun Explained(help: String?, modifier: Modifier = Modifier, center: Boolean = false, content: @Composable () -> Unit) {
    if (help == null) {
        Box(modifier) { content() }
        return
    }
    val context = LocalContext.current
    var open by remember { mutableStateOf(false) }
    Column(modifier.fillMaxWidth().combinedClickable(onLongClick = { copy(context, tr(S.reason), help) }) { open = !open }) {
        Row(if (center) Modifier.align(Alignment.CenterHorizontally) else Modifier, verticalAlignment = Alignment.Top) {
            Box(Modifier.weight(1f, fill = !center)) { content() }
            Icon(Icons.Outlined.Info, contentDescription = null, tint = if (open) Data.colors.accent else Data.colors.t4, modifier = Modifier.padding(start = 6.dp, top = 2.dp).size(16.dp))
        }
        AnimatedVisibility(open) {
            Text(help, style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace), color = Data.colors.t4, modifier = Modifier.padding(top = 2.dp))
        }
    }
}

/** `跳过 3 项`; a tap lists them, each with what it is and why. */
@Composable
private fun Skipped(lines: List<ImportPlan.SkippedLine>) {
    if (lines.isEmpty()) return
    var open by remember { mutableStateOf(false) }
    Column {
        Row(Modifier.fillMaxWidth().clickable { open = !open }.heightIn(min = 48.dp).padding(start = FormInset, end = 16.dp), verticalAlignment = Alignment.CenterVertically) {
            Icon(Icons.Outlined.Warning, contentDescription = null, tint = Data.colors.temporary, modifier = Modifier.size(16.dp))
            Spacer(Modifier.width(6.dp))
            Text(tr(S.skipped, lines.size), color = Data.colors.temporary, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.weight(1f))
            Icon(if (open) Icons.Outlined.ExpandLess else Icons.Outlined.ExpandMore, contentDescription = null, tint = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        AnimatedVisibility(open) {
            Column(Modifier.padding(start = FormInset, end = 16.dp, bottom = 14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                lines.forEach { l ->
                    Explained(l.help) {
                        Column {
                            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                Text(l.name, style = MaterialTheme.typography.bodySmall, fontWeight = FontWeight.Medium, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f, fill = false))
                                Text(l.kind, style = MaterialTheme.typography.bodySmall, color = Data.colors.t4)
                            }
                            Caption(l.reason, maxLines = 3)
                        }
                    }
                }
            }
        }
    }
}
