package dev.rivulet.app.ui

import android.content.Context
import android.net.Uri
import android.provider.OpenableColumns
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Visibility
import androidx.compose.material.icons.outlined.VisibilityOff
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.unit.dp
import dev.rivulet.app.logic.cachedDownload
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.Labels
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.RuleSetDraft
import dev.rivulet.app.logic.RuleSetText
import dev.rivulet.app.model.RuleSetEditor
import dev.rivulet.app.model.RulesModel
import dev.rivulet.app.model.removeSet
import dev.rivulet.app.model.writes
import dev.rivulet.control.RuleSetStatus
import dev.rivulet.control.RuleSetType
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/** A rule set: how it stands, where it is from, how it updates. */
@Composable
internal fun RuleSetForm(model: RulesModel, editor: RuleSetEditor, padding: PaddingValues) {
    LaunchedEffect(editor) { editor.load() }
    val status = model.ruleSets.firstOrNull { it.name == editor.name }
    var deleting by remember { mutableStateOf(false) }
    LazyColumn(contentPadding = formPadding(padding, top = 12.dp), verticalArrangement = Arrangement.spacedBy(20.dp)) {
        // What the kernel told of it stands there until the file is read, and the rest has its room.
        val draft = if (editor.ready) editor.draft else status?.takeIf { editor.error == null }?.let(RuleSetDraft::of)
        if (draft != null) source(model, editor, draft, status?.let(RuleSetText::line))
        else editor.error?.let { error ->
            item(key = "error") {
                FormSection {
                    FormRow { ErrorLine(error) }
                    FormDivider()
                    ActionRow(Phrase.button("retry_managed")) { editor.load() }
                }
            }
        }
        if (status != null && model.store.runs) item(key = "state") { State(model, status) }
        if (editor.name != null && draft != null && model.writes) item(key = "delete") { FormSection { DestructiveRow("删除这个规则集…") { if (editor.ready) deleting = true } } }
    }
    if (deleting) ChoiceSheet(
        "从配置中删除规则集「${editor.name}」？", listOf(SheetChoice("删除", SheetChoice.Kind.Danger) { deleting = false; model.removeSet() }),
    ) { deleting = false }
}

/** A blue action as a row. */
@Composable
internal fun ActionRow(title: String, busy: Boolean = false, go: () -> Unit) = FormRow(onClick = if (busy) null else go) {
    Text(title, Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge, color = if (busy) Data.colors.t4 else Data.colors.accentText)
    if (busy) CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
}

private fun androidx.compose.foundation.lazy.LazyListScope.source(model: RulesModel, editor: RuleSetEditor, d: RuleSetDraft, summary: String?) {
    val read = editor.ready
    val writes = model.writes
    fun set(next: RuleSetDraft) {
        if (read && !editor.busy) editor.draft = next
    }
    if (editor.name == null) item(key = "name") { FormSection { Entry("名称", d.name, "必填") { set(d.copy(name = it)) } } }
    item(key = "source") {
        Column {
            summary?.let { FormHeader(it, small = true) }
            FormSection {
                if (writes) {
                    FormRow { Segments(listOf(true, false), d.remote, { if (it) "远程地址" else "本地文件" }, Modifier.fillMaxWidth()) { set(d.copy(remote = it)) } }
                    FormDivider()
                }
                if (d.remote) Address(d.url, writes) { set(d.copy(url = it)) } else FilePath(editor, d.path, writes)
                FormDivider()
                val formats = RuleSetDraft.formats.let { f -> if (f.any { it.first == d.format }) f else f + (d.format to d.format) }
                Pick("格式", formats, d.format, writes) { set(d.copy(format = it)) }
                if (d.takesBehavior) {
                    FormDivider()
                    val kinds = listOf("" to if (!read) "" else if (d.needsBehavior) "选一个" else "自动") + RuleSetDraft.behaviors
                    Pick("条目类型", if (kinds.any { it.first == d.behavior }) kinds else kinds + (d.behavior to d.behavior), d.behavior, writes) { set(d.copy(behavior = it)) }
                }
            }
        }
    }
    if (d.remote) item(key = "download") {
        FormSection {
            if (writes) Entry("更新间隔", d.interval, if (read) "1d" else "") { set(d.copy(interval = it)) } else PairRow("更新间隔") { Figure(d.interval.ifEmpty { if (read) "1d" else "" }) }
            FormDivider()
            val exits = listOf("" to "按规则") + (model.outbounds.filter { it != "block" } + d.detour).filter { it.isNotEmpty() }.distinct().map { it to Labels.outbound(it) }
            Pick("下载出口", exits, d.detour, writes) { set(d.copy(detour = it)) }
        }
    }
}

@Composable
private fun Pick(label: String, options: List<Pair<String, String>>, selected: String, writes: Boolean, pick: (String) -> Unit) {
    val shown = options.firstOrNull { it.first == selected }?.second ?: selected
    if (writes) PickRow(label, shown, options, selected, pick = pick) else PairRow(label) { Figure(shown) }
}

@Composable
private fun Address(url: String, writes: Boolean, change: (String) -> Unit) {
    var revealed by rememberSaveable { mutableStateOf(false) }
    FormRow(vertical = 4.dp) {
        Text("地址", style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1)
        InlineText(
            url, "https://", Modifier.weight(1f), secret = !revealed, label = "地址", keyboard = KeyboardOptions(autoCorrectEnabled = false, keyboardType = KeyboardType.Uri),
            onChange = { if (writes) change(it) },
        )
        IconButton(onClick = { revealed = !revealed }) {
            Icon(if (revealed) Icons.Outlined.VisibilityOff else Icons.Outlined.Visibility, contentDescription = if (revealed) "隐藏地址" else "显示地址", tint = Data.colors.t3, modifier = Modifier.size(20.dp))
        }
    }
}

@Composable
private fun FilePath(editor: RuleSetEditor, path: String, writes: Boolean) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val pick = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument()) { uri ->
        if (uri != null) scope.launch {
            val file = withContext(Dispatchers.IO) { read(context, uri) }
            if (file != null) editor.pick(file) else editor.error = "读不了这个文件"
        }
    }
    FormRow(vertical = 4.dp) {
        Text("路径", style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1)
        InlineText(path, "", Modifier.weight(1f), label = "路径", onChange = { if (writes && !editor.busy) editor.path(it) })
        if (writes) TextButton(onClick = { pick.launch(arrayOf("*/*")) }) { Text("选择…") }
    }
}

/** How its last update went and when the next one is. */
@Composable
private fun State(model: RulesModel, r: RuleSetStatus) {
    val v = RuleSetText.view(r, model.now, model.store.ruleSetFailures[r.name])
    val failed = v.tone == RuleSetText.Tone.Danger
    val remote = r.type == RuleSetType.Remote
    if (!failed && r.updatedAtMs == null && !remote) return
    Column {
        FormHeader("更新", small = true)
        val rows = listOfNotNull<@Composable () -> Unit>(
            if (failed) ({ FormRow { Text(v.short, style = MaterialTheme.typography.bodyLarge, color = Data.colors.danger) } }) else null,
            cachedDownload(r.code, r.updatedAtMs, model.now)?.let { note -> { FormRow { Text(note, color = Data.colors.t3) } } }
                ?: r.updatedAtMs?.let { at -> { PairRow("上次更新") { Figure(Format.ago(at, model.now)) } } },
            r.nextUpdateMs?.takeIf { remote }?.let { at -> { PairRow("下次检查") { Figure(Format.until(at, model.now)) } } },
            if (remote) ({ ActionRow("现在更新", busy = r.name in model.updating) { model.update(listOf(r.name)) } }) else null,
        )
        FormSection { Rows(rows) { it() } }
    }
}

private fun read(context: Context, uri: Uri): RuleSetEditor.Picked? = runCatching {
    val name = context.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c -> if (c.moveToFirst()) c.getString(0) else null }
    context.contentResolver.openInputStream(uri)?.use { RuleSetEditor.Picked(name ?: "rule-set", it.readBytes()) }
}.getOrNull()
