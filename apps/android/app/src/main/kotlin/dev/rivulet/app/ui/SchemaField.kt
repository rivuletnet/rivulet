package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.input.TextFieldLineLimits
import androidx.compose.foundation.text.input.rememberTextFieldState
import androidx.compose.foundation.text.input.setTextAndPlaceCursorAtEnd
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Visibility
import androidx.compose.material.icons.outlined.VisibilityOff
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextField
import androidx.compose.material3.TextFieldLabelPosition
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.FieldInput
import dev.rivulet.app.logic.JsonText
import dev.rivulet.app.logic.NumberList
import dev.rivulet.app.logic.choiceTitle
import dev.rivulet.app.logic.defaultValue
import dev.rivulet.app.logic.input
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.array
import dev.rivulet.control.string
import kotlinx.coroutines.flow.drop
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

// Schema fields as Material fields, for the endpoint form; the nodes pages use `SchemaRow`.

/**
 * A one-line field whose empty state shows the schema's default: with a [hint] the label stays
 * above the field so it reads `默认 3m` the way a choice reads `默认 保留` (Material shows a
 * placeholder only while focused otherwise, and only its state-based field can keep the label
 * up). [placeholder] is an example shown while focused.
 */
@Composable
private fun HintedField(text: String, label: String, hint: String?, keyboard: KeyboardOptions = KeyboardOptions.Default, placeholder: String? = null, onChange: (String) -> Unit) {
    val state = rememberTextFieldState(text)
    val change by rememberUpdatedState(onChange)
    // The value can change from outside (a type switch, a revert); the field follows it.
    LaunchedEffect(text) { if (state.text.toString() != text) state.setTextAndPlaceCursorAtEnd(text) }
    LaunchedEffect(state) {
        snapshotFlow { state.text.toString() }.drop(1).collect { change(it) }
    }
    TextField(
        state = state, shape = ControlShape, colors = fieldColors(), label = { Text(label) }, placeholder = (hint ?: placeholder)?.let { { Text(it) } },
        labelPosition = TextFieldLabelPosition.Attached(alwaysMinimize = hint != null), lineLimits = TextFieldLineLimits.SingleLine,
        keyboardOptions = keyboard, modifier = Modifier.fillMaxWidth(),
    )
}

/** One field, edited the way its schema says (the macOS App's `SchemaFieldRow`). */
@Composable
fun SchemaField(
    catalog: Catalog, field: Catalog.Field, value: JsonElement?, referable: List<String>, placeholder: String? = null, set: (JsonElement?) -> Unit,
) {
    val label = field.title + if (field.required) " *" else ""
    val hint = placeholder ?: catalog.defaultValue(field)?.takeIf { it !is JsonObject }?.let { tr(S.default_with_value, catalog.choiceTitle(field, it) ?: JsonText.text(it)) }
    when (val input = catalog.input(field)) {
        is FieldInput.Nested -> Expandable(field.title, nested = true) {
            input.fields.forEach { f ->
                SchemaField(catalog, f, (value as? JsonObject)?.get(f.name), referable) { v ->
                    val o = (value as? JsonObject)?.toMutableMap() ?: mutableMapOf()
                    if (v == null) o.remove(f.name) else o[f.name] = v
                    set(if (o.isEmpty()) null else JsonObject(o))
                }
            }
        }
        FieldInput.Bool -> Row(
            Modifier.fillMaxWidth().clickable { set(JsonPrimitive(!(value?.let { it == JsonPrimitive(true) } ?: (catalog.defaultValue(field) == JsonPrimitive(true))))) }
                .padding(vertical = 4.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            val on = value?.let { it == JsonPrimitive(true) } ?: (catalog.defaultValue(field) == JsonPrimitive(true))
            Text(label, Modifier.weight(1f))
            Switch(checked = on, onCheckedChange = { set(JsonPrimitive(it)) })
        }
        is FieldInput.Select -> {
            val none = if (!field.required || value == null) hint ?: if (field.required) tr(S.choose) else tr(S.none) else null
            val options = (if (none != null) listOf("" to none) else emptyList()) + input.choices.map { JsonText.canonical(it) to (catalog.choiceTitle(field, it) ?: JsonText.text(it)) }
            Choice(label, value?.let { catalog.choiceTitle(field, it) ?: JsonText.text(it) } ?: none ?: "", options) { key -> set(input.choices.firstOrNull { JsonText.canonical(it) == key }) }
        }
        FieldInput.Reference -> {
            val options = listOf("" to tr(S.no_other_outbound)) + referable.map { it to it }
            Choice(label, value.string ?: tr(S.no_other_outbound), options) { set(if (it.isEmpty()) null else JsonPrimitive(it)) }
        }
        FieldInput.Number -> HintedField(value?.let(JsonText::plain).orEmpty(), label, hint, KeyboardOptions(keyboardType = KeyboardType.Number)) { t ->
            val s = t.trim()
            set(if (s.isEmpty()) null else s.toLongOrNull()?.let(::JsonPrimitive) ?: JsonPrimitive(s))
        }
        FieldInput.Secret -> {
            var revealed by remember { mutableStateOf(false) }
            Field(
                value = value.string.orEmpty(), onValueChange = { set(if (it.isEmpty() && !field.required) null else JsonPrimitive(it)) },
                label = { Text(label) }, singleLine = true,
                visualTransformation = if (revealed) VisualTransformation.None else PasswordVisualTransformation(),
                trailingIcon = {
                    IconButton(onClick = { revealed = !revealed }) {
                        Icon(if (revealed) Icons.Outlined.VisibilityOff else Icons.Outlined.Visibility, contentDescription = if (revealed) tr(S.hide) else tr(S.show))
                    }
                },
                modifier = Modifier.fillMaxWidth(),
            )
        }
        FieldInput.List -> Field(
            value = value.array.orEmpty().joinToString(", ", transform = JsonText::plain),
            onValueChange = { t ->
                val items = t.split(',', '，').map { it.trim() }.filter { it.isNotEmpty() }
                set(if (items.isEmpty()) null else JsonArray(items.map(::JsonPrimitive)))
            },
            label = { Text(label) }, placeholder = { Text(tr(S.separate_with_commas)) }, modifier = Modifier.fillMaxWidth(),
        )
        FieldInput.Numbers -> {
            var text by remember { mutableStateOf(NumberList.text(value)) }
            Field(
                value = text,
                onValueChange = { t ->
                    text = t
                    if (t.isBlank()) set(null) else NumberList.parse(t)?.let(set)
                },
                label = { Text(label) }, placeholder = { Text("0, 0, 0") }, singleLine = true,
                isError = text.isNotBlank() && NumberList.parse(text) == null,
                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number), modifier = Modifier.fillMaxWidth(),
            )
        }
        FieldInput.Text -> HintedField(value.string.orEmpty(), label, hint, placeholder = if (field.name == "server") "example.com" else null) {
            set(if (it.isEmpty() && !field.required) null else JsonPrimitive(it))
        }
        FieldInput.Json -> {
            var text by remember { mutableStateOf(value?.let(JsonText::canonical).orEmpty()) }
            var error by remember { mutableStateOf<String?>(null) }
            Field(
                value = text,
                onValueChange = { t ->
                    text = t
                    if (t.isBlank()) {
                        error = null
                        set(null)
                    } else {
                        runCatching { RivuletJson.parseToJsonElement(t) }
                            .onSuccess { error = null; set(it) }
                            .onFailure { error = tr(S.invalid_json) }
                    }
                },
                label = { Text(label) }, isError = error != null, supportingText = error?.let { { Text(it) } },
                textStyle = MaterialTheme.typography.bodyMedium.copy(fontFamily = FontFamily.Monospace), modifier = Modifier.fillMaxWidth(),
            )
        }
    }
}

