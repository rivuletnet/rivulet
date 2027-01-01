package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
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
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.Notes
import androidx.compose.material.icons.outlined.Check
import androidx.compose.material.icons.outlined.ContentCopy
import androidx.compose.material.icons.outlined.KeyboardDoubleArrowDown
import androidx.compose.material.icons.outlined.MoreVert
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.IconToggleButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withLink
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.LogBuffer
import dev.rivulet.app.logic.LogEvent
import dev.rivulet.app.logic.LogLine
import dev.rivulet.app.logic.LogRow
import dev.rivulet.app.model.LogsModel
import dev.rivulet.control.LogLevel

/**
 * The kernel's log in Chinese, from each line's event: its kind's icon, the sentence with the
 * objects it names to open, an error's red dot or a warning's orange one, the same line in a
 * row folded with a count. A line without an event stays as the kernel wrote it, grey. Tapping
 * a line shows its fields and the kernel's own text, to copy. Read only while the page is
 * shown.
 */
@Composable
fun LogsScreen(model: LogsModel, contentPadding: PaddingValues, openLink: (LogEvent.Link) -> Unit) {
    DisposableEffect(model) {
        model.attach()
        onDispose { model.detach() }
    }
    // The newest first, from the bottom up: what comes in goes under the lines being read, older ones over them.
    val rows = remember(model) { derivedStateOf { LogRow.rows(model.lines).asReversed() } }.value
    val keys = remember(rows) { rows.map { it.key } }
    val place = rememberListPlace(follow = model.following)
    place.Keep(keys) { gone -> gone.drop(1).toLongOrNull()?.let { seq -> rows.indexOfFirst { it is LogRow.Line && it.line.id <= seq }.takeIf { it >= 0 } ?: rows.lastIndex } }
    var opened by remember { mutableStateOf<LogLine?>(null) }
    Column(Modifier.fillMaxSize().padding(top = contentPadding.calculateTopPadding())) {
        Column(Modifier.padding(horizontal = 16.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            // Levels below what the kernel keeps would never show anything.
            val levels = LogBuffer.order.filter { LogBuffer.shown(it, model.kept) }
            Box(Modifier.horizontalScroll(rememberScrollState())) { Segments(levels, model.level, { LogBuffer.label(it) }) { model.level = it } }
            FindField(model.search, prompt = tr(S.search_logs)) { model.search = it }
        }
        Hairline()
        if (rows.isEmpty()) {
            Box(Modifier.fillMaxSize().padding(bottom = contentPadding.calculateBottomPadding()), contentAlignment = Alignment.Center) {
                if (model.loaded || !model.store.status.isOpen) Icon(ObjectIcons.Log, contentDescription = null, tint = Data.colors.t4, modifier = Modifier.size(44.dp))
                else CircularProgressIndicator(Modifier.size(24.dp), strokeWidth = 2.dp)
            }
            return@Column
        }
        LazyColumn(
            Modifier.fillMaxSize().then(place.touch), place.list, contentPadding = PaddingValues(top = 4.dp, bottom = contentPadding.calculateBottomPadding() + 8.dp),
            reverseLayout = true, verticalArrangement = Arrangement.Top,
        ) {
            items(rows, key = { it.key }) { r ->
                when (r) {
                    is LogRow.Day -> Text(
                        LogRow.title(r.date), style = MaterialTheme.typography.labelMedium, fontWeight = FontWeight.SemiBold, color = Data.colors.t4,
                        modifier = Modifier.padding(start = 16.dp, top = 12.dp, bottom = 4.dp),
                    )
                    is LogRow.Line -> LineRow(r.line, openLink) { opened = r.line }
                }
            }
            if (model.hasEarlier) {
                item(key = "earlier") {
                    Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.Center) {
                        TextButton(onClick = { model.follow = false; model.loadEarlier() }, enabled = !model.loadingEarlier) {
                            if (model.loadingEarlier) CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp) else Text(tr(S.earlier_logs))
                        }
                    }
                }
            }
        }
    }
    opened?.let { LineSheet(it) { opened = null } }
}

/** A kind's icon. */
internal fun kindIcon(k: LogEvent.Kind): ImageVector = when (k) {
    LogEvent.Kind.Config -> ObjectIcons.Profile
    LogEvent.Kind.Node -> ObjectIcons.Node
    LogEvent.Kind.RuleSet -> ObjectIcons.RuleSet
    LogEvent.Kind.Tailscale -> ObjectIcons.Tailscale
    LogEvent.Kind.Dns -> ObjectIcons.Dns
    LogEvent.Kind.System -> ObjectIcons.Settings
    LogEvent.Kind.Other -> Icons.AutoMirrored.Outlined.Notes
}

/** One line: the time, its kind's icon, the sentence with its objects to open, the level's dot
 * and how many times it came in a row. */
@Composable
private fun LineRow(line: LogLine, openLink: (LogEvent.Link) -> Unit, open: () -> Unit) {
    val colors = Data.colors
    val event = line.event
    val mono = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace, fontSize = 12.sp).tabular
    val text = buildAnnotatedString {
        for (p in event.parts) {
            when (p) {
                is LogEvent.Part.Text -> append(p.text)
                is LogEvent.Part.Linked -> withLink(
                    LinkAnnotation.Clickable(p.text, TextLinkStyles(SpanStyle(color = colors.accentText))) { openLink(p.link) },
                ) { append(p.text) }
            }
        }
    }
    Row(
        Modifier.fillMaxWidth().clickable(onClick = open).heightIn(min = 40.dp).padding(horizontal = 16.dp, vertical = 6.dp),
        verticalAlignment = Alignment.Top, horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Text(Format.clock(line.last.timeMs), style = mono, color = colors.t4, modifier = Modifier.padding(top = 2.dp))
        Icon(kindIcon(event.kind), contentDescription = event.kind.title, tint = colors.t3, modifier = Modifier.size(16.dp).padding(top = 1.dp))
        Text(
            text, maxLines = 3, overflow = TextOverflow.Ellipsis, modifier = Modifier.weight(1f),
            style = if (event.raw) mono.copy(color = colors.t3) else MaterialTheme.typography.bodyMedium.copy(color = colors.t1),
        )
        when (line.level) {
            LogLevel.Error -> LevelDot(colors.danger)
            LogLevel.Warn -> LevelDot(colors.reject)
            else -> Unit
        }
        if (line.count > 1) {
            Text(
                "×${line.count}", style = MaterialTheme.typography.labelSmall.tabular, color = colors.t3,
                modifier = Modifier.background(colors.fill, CircleShape).padding(horizontal = 6.dp, vertical = 1.dp),
            )
        }
    }
}

@Composable
private fun LevelDot(color: androidx.compose.ui.graphics.Color) {
    Box(Modifier.padding(top = 6.dp).size(7.dp).clip(CircleShape).background(color))
}

/** A line opened: the sentence, its fields, and the kernel's own text to copy. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun LineSheet(line: LogLine, dismiss: () -> Unit) {
    val colors = Data.colors
    val context = LocalContext.current
    val raw = LogLine.rawText(line.entries)
    Sheet(dismiss, color = colors.card) {
        Column(Modifier.fillMaxWidth().navigationBarsPadding().padding(horizontal = 20.dp).padding(bottom = 16.dp), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Icon(kindIcon(line.event.kind), contentDescription = null, tint = colors.t3, modifier = Modifier.size(18.dp))
                Text(line.event.kind.title, style = MaterialTheme.typography.labelMedium, color = colors.t3)
                Text(LogBuffer.label(line.level), style = MaterialTheme.typography.labelMedium, color = when (line.level) {
                    LogLevel.Error -> colors.danger
                    LogLevel.Warn -> colors.reject
                    else -> colors.t4
                })
                if (line.count > 1) Text("×${line.count}", style = MaterialTheme.typography.labelMedium.tabular, color = colors.t3)
            }
            if (!line.event.raw) Text(line.event.text, style = MaterialTheme.typography.titleMedium)
            if (line.event.fields.isNotEmpty()) {
                Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                    line.event.fields.forEach { f ->
                        Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                            Text(f.label, style = MaterialTheme.typography.bodyMedium, color = colors.t3, modifier = Modifier.width(64.dp))
                            Text(f.value, style = MaterialTheme.typography.bodyMedium, modifier = Modifier.weight(1f))
                        }
                    }
                }
            }
            SelectionContainer {
                Text(
                    raw, style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace, fontSize = 12.sp, lineHeight = 17.sp),
                    color = colors.t2,
                    modifier = Modifier.fillMaxWidth().clip(ControlShape).background(colors.fill).padding(12.dp),
                )
            }
            QuietButton(onClick = { copy(context, tr(S.logs), raw) }) {
                Icon(Icons.Outlined.ContentCopy, contentDescription = null, modifier = Modifier.size(18.dp))
                Spacer(Modifier.width(8.dp))
                Text(tr(S.copy))
            }
        }
    }
}

/** The bar's buttons: follow the newest line, and a menu with what the kernel keeps and copying
 * every line shown. */
@Composable
fun LogsActions(model: LogsModel) {
    val context = LocalContext.current
    var menu by remember { mutableStateOf(false) }
    IconToggleButton(checked = model.follow, onCheckedChange = { model.follow = it }) {
        Icon(
            Icons.Outlined.KeyboardDoubleArrowDown, contentDescription = tr(S.follow_latest),
            tint = if (model.follow) Data.colors.accent else MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
    Box {
        IconButton(onClick = { menu = true }) { Icon(Icons.Outlined.MoreVert, contentDescription = tr(S.more)) }
        Menu(expanded = menu, onDismissRequest = { menu = false }) {
            DropdownMenuItem(
                text = { Text(tr(S.copy_all)) },
                leadingIcon = { Icon(Icons.Outlined.ContentCopy, contentDescription = null) },
                onClick = {
                    menu = false
                    copy(context, tr(S.logs), LogLine.rawText(model.lines.flatMap { it.entries }))
                },
            )
            Hairline()
            Text(
                tr(S.retained_by_core), style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.onSurfaceVariant,
                modifier = Modifier.padding(horizontal = 16.dp, vertical = 8.dp),
            )
            LogBuffer.order.forEach { l ->
                DropdownMenuItem(
                    text = { Text(LogBuffer.label(l)) },
                    leadingIcon = { if (model.kept == l) Icon(Icons.Outlined.Check, contentDescription = null) else Box(Modifier.size(24.dp)) },
                    onClick = {
                        menu = false
                        model.keep(l)
                    },
                )
            }
        }
    }
}
