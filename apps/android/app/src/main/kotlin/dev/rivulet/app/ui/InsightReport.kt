package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import android.app.Activity
import android.content.Intent
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.InsightReportPreview
import dev.rivulet.app.logic.InsightReportPreview.Window
import dev.rivulet.app.model.KernelStore
import dev.rivulet.control.ErrorCode
import dev.rivulet.control.Methods
import dev.rivulet.control.ReportCategory
import dev.rivulet.control.RpcException
import dev.rivulet.control.call
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

private class ReportRequest(val period: Window, val keep: Set<ReportCategory>)

/** A preview being put together, what came of it, or why nothing did. */
private class Preview(val value: InsightReportPreview? = null, val issue: String? = null)

private fun issue(e: Exception): String = when (e) {
    is InsightReportPreview.TooLarge -> tr(S.report_exceeds_mib_shorten_the_time_range)
    is RpcException -> when (e.code) {
        ErrorCode.UNSUPPORTED, -32601 -> tr(S.this_platform_or_core_version_doesn_t)
        ErrorCode.MESSAGE_TOO_LARGE -> tr(S.too_much_data_shorten_the_period_or)
        ErrorCode.FORBIDDEN -> tr(S.this_connection_has_no_read_access)
        else -> tr(S.couldn_t_read_data_check_the_core)
    }
    else -> tr(S.incomplete_or_incompatible_data_refresh_and_retry)
}

private fun LazyListScope.note(text: String) {
    item { Caption(text, Modifier.inset().padding(vertical = 6.dp), maxLines = 8) }
}

private fun time(ms: Long) = "${Format.date(ms)} ${Format.hourMinute(ms)}"

/** What the kernel puts together to be sent to someone who helps: read here first, line by line. */
@Composable
internal fun InsightReport(store: KernelStore, padding: PaddingValues) {
    NoScreenshots()
    val resolver = LocalContext.current.contentResolver
    val scope = rememberCoroutineScope()
    var hours by remember { mutableIntStateOf(1) }
    var keep by remember { mutableStateOf(InsightReportPreview.defaults) }
    var request by remember { mutableStateOf<ReportRequest?>(null) }
    var pending by remember { mutableStateOf<InsightReportPreview?>(null) }
    var status by remember { mutableStateOf<String?>(null) }
    val busy = pending != null
    fun invalidate() {
        request = null
        status = null
    }
    val result = request?.let { asked ->
        var read by remember(asked) { mutableStateOf(Preview()) }
        LaunchedEffect(asked) {
            read = try {
                Preview(withContext(Dispatchers.Default) { InsightReportPreview.collect(asked.period, asked.keep) { store.connection.call(Methods.insightReport, it) } })
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                Preview(issue = issue(e))
            }
        }
        read
    }
    val save = rememberLauncherForActivityResult(ActivityResultContracts.StartActivityForResult()) { reply ->
        val document = pending ?: return@rememberLauncherForActivityResult
        val uri = reply.data?.data
        if (reply.resultCode != Activity.RESULT_OK || uri?.scheme != "content" || document !== result?.value) {
            pending = null
            return@rememberLauncherForActivityResult
        }
        scope.launch {
            status = try {
                withContext(Dispatchers.IO) {
                    requireNotNull(resolver.openOutputStream(uri, "wt")).buffered().use(document::writeTo)
                }
                tr(S.preview_saved_lines, document.count)
            } catch (e: CancellationException) {
                throw e
            } catch (_: Exception) {
                tr(S.couldn_t_save_check_the_location_and)
            } finally {
                pending = null
            }
        }
    }
    ReadingPage(padding) {
        val retained = InsightReportPreview.labels.filterKeys { it in keep }.values.joinToString(Format.listSeparator)
        note(if (keep.isEmpty()) tr(S.all_six_types_of_identifiers_are_masked)
            else tr(S.will_remain_visible_and_may_contain_private, retained))
        item {
            Box(Modifier.inset().padding(vertical = 8.dp)) {
                Segments(listOf(1, 24, 168, 840), hours, { if (it == 1) tr(S.hour) else tr(S.duration_days, it / 24) }, enabled = !busy) { if (hours != it) { invalidate(); hours = it } }
            }
        }
        item { PartTitle(tr(S.keep_original_text), Modifier.inset().padding(top = 10.dp)) }
        InsightReportPreview.labels.entries.forEachIndexed { i, (category, title) ->
            item {
                val enabled = category in keep
                Row(
                    Modifier.toggleable(value = enabled, enabled = !busy, role = Role.Switch) { invalidate(); keep = if (it) keep + category else keep - category }
                        .inset().partRow(last = i == InsightReportPreview.labels.size - 1).heightIn(min = 52.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(title, Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1)
                    result?.value?.categories?.get(category)?.let { Caption(tr(S.items, it), Modifier.padding(end = 10.dp)) }
                    Switch(enabled, enabled = !busy, onCheckedChange = null)
                }
            }
        }
        note(tr(S.connections_and_events_h_services_h_long))
        if (!store.status.isOpen) note(tr(S.reconnect_to_the_core_to_generate_a))
        item {
            CapsuleButton(
                prominent = true, enabled = store.status.isOpen && !busy && (result == null || result.value != null || result.issue != null),
                onClick = {
                    status = null
                    val now = System.currentTimeMillis()
                    request = ReportRequest(Window(now - hours * 3_600_000L, now), keep)
                }, modifier = Modifier.inset().padding(vertical = 6.dp).fillMaxWidth(),
            ) { Text(if (result?.value == null) tr(S.generate_preview) else tr(S.regenerate)) }
        }
        result?.issue?.let { note(it) }
        if (result != null && result.value == null && result.issue == null) item {
            Box(Modifier.fillMaxWidth().padding(24.dp), contentAlignment = Alignment.Center) { CircularProgressIndicator(Modifier.size(24.dp), strokeWidth = 2.dp) }
        }
        result?.value?.let { document ->
            note(tr(S.to_lines, time(document.window.start), time(document.window.end), document.count, Format.bytes(document.sizeBytes)))
            if (document.omitted > 0) note(tr(S.connections_or_log_entries_omitted_due_to, document.omitted))
            item {
                CapsuleButton(enabled = !busy, modifier = Modifier.inset().padding(vertical = 6.dp).fillMaxWidth(), onClick = {
                    pending = document
                    val intent = Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
                        addCategory(Intent.CATEGORY_OPENABLE)
                        type = "application/x-ndjson"
                        putExtra(Intent.EXTRA_TITLE, "rivulet-insight.jsonl")
                        putExtra(Intent.EXTRA_LOCAL_ONLY, true)
                    }
                    try {
                        save.launch(intent)
                    } catch (_: Exception) {
                        pending = null
                        status = tr(S.can_t_open_the_system_file_picker)
                    }
                }) { Text(tr(S.save_to_local_file)) }
            }
            status?.let { note(it) }
            note(tr(S.report_tap_a_line_to_expand_leaving))
            items(document.count) { index ->
                var expanded by remember(document, index) { mutableStateOf(false) }
                val line = remember(document, index) { document.line(index) }
                RaisedCard(Modifier.inset().padding(bottom = 6.dp).fillMaxWidth().clickable { expanded = !expanded }) {
                    Text(line, style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.Monospace,
                        modifier = Modifier.padding(12.dp), maxLines = if (expanded) Int.MAX_VALUE else 3)
                }
            }
        }
    }
}
