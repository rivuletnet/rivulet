package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.KeyboardArrowRight
import androidx.compose.material.icons.outlined.Info
import androidx.compose.material.icons.outlined.Timer
import androidx.compose.material.icons.outlined.UnfoldMore
import androidx.compose.material.icons.outlined.Visibility
import androidx.compose.material.icons.outlined.VisibilityOff
import androidx.compose.material.icons.rounded.Check
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.TextRange
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.TextFieldValue
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.Duration
import dev.rivulet.app.logic.FieldInput
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.JsonText
import dev.rivulet.app.logic.LatencyText
import dev.rivulet.app.logic.NumberList
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.choiceTitle
import dev.rivulet.app.logic.defaultValue
import dev.rivulet.app.logic.input
import dev.rivulet.app.model.ComponentEditing
import dev.rivulet.app.model.NodesModel
import dev.rivulet.control.Change
import dev.rivulet.control.Preview
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.array
import dev.rivulet.control.string
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

// The node and group editors' pieces, as the iPhone draws them (`ComponentEditor`,
// `SchemaFieldRow`, `SaveBar`): rows of a grouped form, the label leading and the value trailing.

/** A row's label and an editable value at its trailing edge. */
@Composable
fun FieldRowText(
    label: String,
    text: String,
    prompt: String = "",
    keyboard: KeyboardOptions = KeyboardOptions.Default,
    mono: Boolean = false,
    secret: Boolean = false,
    trailing: (@Composable () -> Unit)? = null,
    error: Boolean = false,
    onChange: (String) -> Unit,
) {
    FormRow {
        if (label.isNotEmpty()) Text(label, style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1, maxLines = 1)
        InlineText(
            text, prompt, Modifier.weight(1f), align = if (label.isEmpty()) TextAlign.Start else TextAlign.End, keyboard = keyboard,
            mono = mono, secret = secret, color = if (error) Data.colors.danger else Data.colors.t1, onChange = onChange,
        )
        trailing?.invoke()
    }
}

/** A borderless field of one line, or as many as it takes from [lines] on, its prompt in the quietest grey while empty. */
@Composable
fun InlineText(
    text: String,
    prompt: String,
    modifier: Modifier = Modifier,
    align: TextAlign = TextAlign.End,
    keyboard: KeyboardOptions = KeyboardOptions.Default,
    mono: Boolean = false,
    secret: Boolean = false,
    style: TextStyle = MaterialTheme.typography.bodyLarge,
    color: Color = Data.colors.t1,
    lines: Int? = null,
    /** What it is called, when nothing beside it is read with it. */
    label: String? = null,
    onChange: (String) -> Unit,
) {
    val base = style.copy(textAlign = align, fontFamily = if (mono) FontFamily.Monospace else style.fontFamily)
    Box(modifier) {
        if (text.isEmpty()) Text(prompt, style = base, color = Data.colors.t4, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.fillMaxWidth())
        // Reached without a touch, writing goes on where the text ends.
        var held by remember { mutableStateOf(TextFieldValue(text, TextRange(text.length))) }
        val field = if (held.text == text) held else held.copy(text = text)
        var focused by remember { mutableStateOf(false) }
        // Not being written, it shows how it begins and not how it ends.
        val still = !focused && lines == null && !secret && text.isNotEmpty()
        if (still) Text(text, Modifier.fillMaxWidth().clearAndSetSemantics {}, style = base, color = color, maxLines = 1, overflow = TextOverflow.Ellipsis)
        BasicTextField(
            field, { held = it; if (it.text != text) onChange(it.text) }, singleLine = lines == null, minLines = lines ?: 1, textStyle = base.copy(color = color), cursorBrush = SolidColor(Data.colors.accent),
            keyboardOptions = keyboard, visualTransformation = if (secret) PasswordVisualTransformation('•') else VisualTransformation.None,
            modifier = Modifier.fillMaxWidth().onFocusChanged { focused = it.isFocused }.graphicsLayer { alpha = if (still) 0f else 1f }.then(if (label == null) Modifier else Modifier.semantics { contentDescription = label }),
        )
    }
}

/** A choice as a row: the label, then the value and up-down chevrons opening a menu (`Picker`
 * in a form). */
@Composable
fun PickerRow(label: String, shown: String, options: List<Pair<String, String>>, selected: String? = null, pick: (String) -> Unit) {
    var open by remember { mutableStateOf(false) }
    Box {
        FormRow(onClick = { open = true }) {
            Text(label, style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1, maxLines = 1, modifier = Modifier.weight(1f))
            Text(shown, style = MaterialTheme.typography.bodyLarge, color = Data.colors.t3, maxLines = 1, overflow = TextOverflow.Ellipsis, modifier = Modifier.widthIn(max = 200.dp))
            Icon(Icons.Outlined.UnfoldMore, contentDescription = null, tint = Data.colors.t3, modifier = Modifier.size(16.dp))
        }
        Box(Modifier.align(Alignment.TopEnd)) {
            Menu(expanded = open, onDismissRequest = { open = false }) {
                options.forEach { (key, title) ->
                    DropdownMenuItem(
                        text = { Text(title) },
                        leadingIcon = if (selected != null) ({ Box(Modifier.size(24.dp)) { if (key == selected) Icon(Icons.Rounded.Check, contentDescription = null) } }) else null,
                        onClick = { open = false; pick(key) },
                    )
                }
            }
        }
    }
}

/** A switch as a row (`Toggle`). */
@Composable
fun ToggleRow(label: String, on: Boolean, set: (Boolean) -> Unit) {
    FormRow(onClick = { set(!on) }, vertical = 6.dp) {
        Text(label, style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1, modifier = Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis)
        Switch(checked = on, onCheckedChange = set)
    }
}

/** A row that folds more rows away (`DisclosureGroup`). */
@Composable
fun DisclosureRow(title: String, open: Boolean, toggle: () -> Unit) {
    val turn by animateFloatAsState(if (open) 90f else 0f, label = "disclosure")
    FormRow(onClick = toggle) {
        Text(title, style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1, modifier = Modifier.weight(1f))
        Icon(Icons.AutoMirrored.Outlined.KeyboardArrowRight, contentDescription = null, tint = Data.colors.t1, modifier = Modifier.size(22.dp).rotate(turn))
    }
}

/** A red action alone in its section (`Button(role: .destructive)`). */
@Composable
fun DestructiveRow(title: String, onClick: () -> Unit) {
    FormRow(onClick = onClick) { Text(title, style = MaterialTheme.typography.bodyLarge, color = Data.colors.danger) }
}

/**
 * One field as a row, edited the way its schema says (the iPhone's `SchemaFieldRow`): a choice
 * or another outbound from a menu, a switch, text at the trailing edge, a masked secret, a list,
 * nested settings folded away, or JSON. The rows of a nested field follow inside the same card.
 */
@Composable
fun SchemaRow(catalog: Catalog, field: Catalog.Field, value: JsonElement?, referable: List<String>, placeholder: String? = null, set: (JsonElement?) -> Unit) {
    val label = field.title + if (field.required) " *" else ""
    val hint = placeholder ?: catalog.defaultValue(field)?.takeIf { it !is JsonObject }?.let { tr(S.default_with_value, catalog.choiceTitle(field, it) ?: JsonText.text(it)) }
    when (val input = catalog.input(field)) {
        is FieldInput.Nested -> {
            var open by remember { mutableStateOf(false) }
            DisclosureRow(field.title, open) { open = !open }
            if (open) {
                input.fields.forEach { f ->
                    FormDivider()
                    SchemaRow(catalog, f, (value as? JsonObject)?.get(f.name), referable) { v ->
                        val o = (value as? JsonObject)?.toMutableMap() ?: mutableMapOf()
                        if (v == null) o.remove(f.name) else o[f.name] = v
                        set(if (o.isEmpty()) null else JsonObject(o))
                    }
                }
            }
        }
        FieldInput.Bool -> {
            val on = value?.let { it == JsonPrimitive(true) } ?: (catalog.defaultValue(field) == JsonPrimitive(true))
            ToggleRow(label, on) { set(JsonPrimitive(it)) }
        }
        is FieldInput.Select -> {
            val none = if (!field.required || value == null) hint ?: if (field.required) tr(S.choose) else tr(S.none) else null
            val options = (if (none != null) listOf("" to none) else emptyList()) + input.choices.map { JsonText.canonical(it) to (catalog.choiceTitle(field, it) ?: JsonText.text(it)) }
            PickerRow(label, value?.let { catalog.choiceTitle(field, it) ?: JsonText.text(it) } ?: none.orEmpty(), options, value?.let(JsonText::canonical) ?: "") { key ->
                set(input.choices.firstOrNull { JsonText.canonical(it) == key })
            }
        }
        FieldInput.Reference -> {
            val v = value.string
            val options = listOf("" to tr(S.none_label)) + referable.map { it to it } + listOfNotNull(v?.takeIf { it.isNotEmpty() && it !in referable }?.let { it to it })
            PickerRow(label, v ?: tr(S.none_label), options, v.orEmpty()) { set(if (it.isEmpty()) null else JsonPrimitive(it)) }
        }
        FieldInput.Number -> FieldRowText(label, value?.let(JsonText::plain).orEmpty(), hint.orEmpty(), KeyboardOptions(keyboardType = KeyboardType.Number)) { t ->
            val s = t.trim()
            set(if (s.isEmpty()) null else s.toLongOrNull()?.let(::JsonPrimitive) ?: JsonPrimitive(s))
        }
        FieldInput.Secret -> {
            var revealed by remember { mutableStateOf(false) }
            FieldRowText(
                label, value.string.orEmpty(), if (field.required) tr(S.required) else "", secret = !revealed,
                trailing = {
                    Box(Modifier.size(28.dp).clip(CircleShape).clickable(onClickLabel = if (revealed) tr(S.hide) else tr(S.show)) { revealed = !revealed }, contentAlignment = Alignment.Center) {
                        Icon(if (revealed) Icons.Outlined.VisibilityOff else Icons.Outlined.Visibility, contentDescription = null, tint = Data.colors.accent, modifier = Modifier.size(22.dp))
                    }
                },
            ) { set(if (it.isEmpty() && !field.required) null else JsonPrimitive(it)) }
        }
        FieldInput.List -> FieldRowText(label, value.array.orEmpty().joinToString(", ", transform = JsonText::plain), tr(S.separate_with_commas)) { t ->
            val items = t.split(',', '，').map { it.trim() }.filter { it.isNotEmpty() }
            set(if (items.isEmpty()) null else JsonArray(items.map(::JsonPrimitive)))
        }
        FieldInput.Numbers -> {
            var text by remember { mutableStateOf(NumberList.text(value)) }
            LaunchedEffect(value) { if (NumberList.parse(text) != value && !(text.isBlank() && value == null)) text = NumberList.text(value) }
            FieldRowText(label, text, tr(S.separate_with_commas_e_g), KeyboardOptions(keyboardType = KeyboardType.Number), error = text.isNotBlank() && NumberList.parse(text) == null) { t ->
                text = t
                if (t.isBlank()) set(null) else NumberList.parse(t)?.let(set)
            }
        }
        FieldInput.Text -> FieldRowText(label, value.string.orEmpty(), hint ?: if (field.name == "server") "example.com" else "") {
            set(if (it.isEmpty() && !field.required) null else JsonPrimitive(it))
        }
        FieldInput.Json -> {
            var text by remember { mutableStateOf(value?.let(JsonText::canonical).orEmpty()) }
            var error by remember { mutableStateOf<String?>(null) }
            Column(Modifier.fillMaxWidth().padding(horizontal = FormInset, vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(label, style = MaterialTheme.typography.bodySmall, color = Data.colors.t3)
                BasicTextField(
                    text,
                    { t ->
                        text = t
                        if (t.isBlank()) {
                            error = null
                            set(null)
                        } else {
                            runCatching { RivuletJson.parseToJsonElement(t) }.onSuccess { error = null; set(it) }.onFailure { error = tr(S.invalid_json) }
                        }
                    },
                    textStyle = MaterialTheme.typography.bodyMedium.copy(fontFamily = FontFamily.Monospace, color = Data.colors.t1),
                    cursorBrush = SolidColor(Data.colors.accent), modifier = Modifier.fillMaxWidth(),
                )
                error?.let { Text(it, style = MaterialTheme.typography.labelMedium, color = Data.colors.danger) }
            }
        }
    }
}

/** Rows with hairlines between them. */
@Composable
fun <T> Rows(items: List<T>, row: @Composable (T) -> Unit) {
    items.forEachIndexed { i, it ->
        if (i > 0) FormDivider()
        row(it)
    }
}

/**
 * What is being edited, in the first section: its name (edited in place), what it is with the
 * type's description behind the info mark, whether it is only in effect for now, its latency
 * (a tap tests it), and the stages of the last test as one bar.
 */
@Composable
fun EditorHeader(model: NodesModel, e: ComponentEditing) {
    val store = model.store
    val spec = model.catalog.spec(e.type)
    val role = spec?.role
    val tag = e.original
    FormSection {
        Column(Modifier.fillMaxWidth().padding(horizontal = FormInset, vertical = 14.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Row(verticalAlignment = Alignment.Top) {
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
                    NameField(e.name, if (role == Catalog.Role.Group) tr(S.new_selection_group) else tr(S.new_node), startEditing = tag == null) { model.setField("name", JsonPrimitive(it)) }
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                        Text(
                            model.catalog.label(e.type),
                            style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.Normal), color = Data.colors.t3,
                        )
                        spec?.description?.takeIf { it.isNotBlank() }?.let { HelpTip(it.replace("`", "")) }
                        if (tag != null && model.loaded && !model.inFile(tag)) {
                            Icon(Icons.Outlined.Timer, contentDescription = null, tint = Data.colors.temporary, modifier = Modifier.size(12.dp))
                            Text(tr(S.temporary_label), style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.Normal), color = Data.colors.temporary)
                        }
                    }
                }
                if (tag != null && role != Catalog.Role.Group && role != Catalog.Role.Block) {
                    Box(Modifier.clip(RoundedCornerShape(6.dp)).clickable(enabled = store.status.isOpen && tag !in store.testing, onClickLabel = Phrase.test) { store.test(listOf(tag)) }.padding(2.dp)) {
                        LatencyLabel(store.runtime?.latency?.get(tag), testing = tag in store.testing)
                    }
                }
            }
            val r = if (tag != null && role != Catalog.Role.Group && role != Catalog.Role.Block) store.runtime?.latency?.get(tag) else null
            r?.segments?.let { StageBar(it) }
        }
    }
}

/** The type's description behind a small info mark, shown on a tap (`HelpTip`). */
@Composable
fun HelpTip(text: String) {
    var open by remember { mutableStateOf(false) }
    Box {
        Icon(
            Icons.Outlined.Info, contentDescription = tr(S.description), tint = Data.colors.accent,
            modifier = Modifier.size(16.dp).clip(CircleShape).clickable { open = true },
        )
        Menu(expanded = open, onDismissRequest = { open = false }) {
            Text(text, style = MaterialTheme.typography.bodySmall, color = Data.colors.t2, modifier = Modifier.widthIn(max = 280.dp).padding(horizontal = 14.dp, vertical = 8.dp))
        }
    }
}

/** The name in the header: plain text until tapped, then a field; a new component starts as one. */
@Composable
fun NameField(name: String, prompt: String, startEditing: Boolean, set: (String) -> Unit) {
    var editing by remember { mutableStateOf(false) }
    val style = MaterialTheme.typography.titleMedium
    if (editing || startEditing || name.isEmpty()) {
        InlineText(name, prompt, Modifier.fillMaxWidth(), align = TextAlign.Start, style = style, onChange = set)
    } else {
        Text(name, style = style, color = Data.colors.t1, maxLines = 1, overflow = TextOverflow.MiddleEllipsis, modifier = Modifier.clickable(onClickLabel = tr(S.rename_action)) { editing = true })
    }
}

/** A test's stages as one bar, a step of the accent per stage, and a legend under it; stages
 * that took no time are left out. */
@Composable
fun StageBar(segments: dev.rivulet.control.LatencySegments) {
    val shown = LatencyText.segments(segments).filter { (it.us ?: (it.ms * 1000)) > 0 }
    val total = shown.sumOf { it.us ?: (it.ms * 1000) }.toFloat()
    if (total <= 0f) return
    val accent = Data.colors.accent
    val tones = listOf(accent.copy(alpha = 0.3f), accent.copy(alpha = 0.5f), accent.copy(alpha = 0.75f), accent)
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Row(Modifier.fillMaxWidth().height(6.dp), horizontalArrangement = Arrangement.spacedBy(2.dp)) {
            shown.forEachIndexed { i, s ->
                Box(Modifier.weight(((s.us ?: (s.ms * 1000)) / total).coerceAtLeast(0.01f)).height(6.dp).clip(CircleShape).background(tones[i % tones.size]))
            }
        }
        BoxWithConstraints {
            // Each figure whole; the unit once at the end when room is short.
            val units = maxWidth > (shown.size * 96).dp
            Row(horizontalArrangement = Arrangement.spacedBy(if (units) 12.dp else 9.dp), verticalAlignment = Alignment.CenterVertically) {
                shown.forEachIndexed { i, s ->
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                        Box(Modifier.size(7.dp).clip(RoundedCornerShape(2.dp)).background(tones[i % tones.size]))
                        val figure = if (s.us == null) "${s.ms}" else Format.msFigure(s.us, s.ms)
                        Text("${s.label} $figure${if (units) " ${Format.millis}" else ""}", style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.Normal).tabular, color = Data.colors.t3, maxLines = 1)
                    }
                }
                if (!units) Text(Format.millis, style = MaterialTheme.typography.labelSmall.copy(fontWeight = FontWeight.Normal), color = Data.colors.t4)
            }
        }
    }
}

/** What the change does, or why it cannot be saved, and 保存 into the file or for a while instead;
 * one the file does not have can only be for a while. Giving up a new one closes it. */
internal fun NodesModel.componentActions(e: ComponentEditing, close: () -> Unit): EditActions {
    val changed = change(e) != null
    val new = e.original == null
    val writable = writable(e)
    val apply = { toFile: Boolean, d: Duration ->
        update { it.copy(toFile = toFile, duration = d) }
        commit(close)
    }
    return EditActions(
        shows = changed || commitError != null || new, ready = problem(e) == null && changed && planError == null && (writable || store.runs),
        title = if (store.runs && !writable) HOUR else if (new) tr(S.add_action) else tr(S.save), save = { apply(writable || !store.runs, Duration.Hour) },
        discard = { if (new) close() else revert() }, stays = !new, apply = if (store.runs) ({ d -> apply(false, d) }) else null,
        message = commitError ?: problem(e) ?: planError ?: plan?.let { planSummary(it, e.original, store.runs) } ?: if (changed) tr(S.checking_status) else null, busy = committing,
    )
}

/** `新增 hk-2 · 修改 proxy · 影响 3 条连接`. The component being edited is not named: changing it is
 * what the bar is for. A configuration that does not [runs] has no connections to speak of. When
 * it also becomes the user's own, the others are the provider's nodes, which only come from its
 * subscription then. */
fun planSummary(p: Preview, editing: String? = null, runs: Boolean = true): String {
    val by = linkedMapOf<String, MutableList<String>>()
    for (c in if (p.takeover == null) p.diff.components else emptyList()) {
        val verb = when (c.change) {
            Change.Added -> Phrase.reason("component.added")
            Change.Removed -> tr(S.remove_action)
            else -> tr(S.modify)
        }
        if (verb == tr(S.modify) && c.name == editing) continue
        by.getOrPut(verb) { mutableListOf() } += c.name
    }
    val parts = listOf(Phrase.reason("component.added"), tr(S.modify), tr(S.remove_action)).mapNotNull { v -> by[v]?.let { "$v ${it.joinToString(Format.listSeparator)}" } }.toMutableList()
    if (parts.isEmpty() && p.affectedFlows == 0L && runs) parts += tr(S.existing_connections_stay_open)
    if (p.affectedFlows > 0) parts += tr(S.affected_connections, p.affectedFlows)
    return parts.joinToString(" · ")
}

/** Deleting: from the file, or for an hour; not while something else uses it (the iPhone's
 * confirmation). */
@Composable
fun DeleteDialog(model: NodesModel, tag: String, closed: (Boolean) -> Unit) {
    val removal = model.removal(tag)
    AlertDialog(
        onDismissRequest = { closed(false) },
        title = { Text(tr(S.delete, tag)) },
        text = removal.says.ifEmpty { null }?.let { { Text(it) } },
        confirmButton = {
            Column(horizontalAlignment = Alignment.End) {
                if (removal.places.isNotEmpty()) {
                    TextButton(onClick = { closed(false) }) { Text(tr(S.ok)) }
                } else {
                    // Nothing runs to leave it out of for a while.
                    if (model.canWriteDelete(tag)) {
                        TextButton(onClick = { model.delete(tag, write = true) { closed(true) } }) { Text(tr(S.delete_from_file), color = Data.colors.danger) }
                    }
                    if (model.store.runs) TextButton(onClick = { model.delete(tag, write = false) { closed(true) } }) { Text(tr(S.remove_for_hour)) }
                    TextButton(onClick = { closed(false) }) { Text(tr(S.cancel)) }
                }
            }
        },
    )
}
