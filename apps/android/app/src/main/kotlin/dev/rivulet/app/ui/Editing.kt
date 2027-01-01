package dev.rivulet.app.ui

import dev.rivulet.app.logic.Format
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.ExpandLess
import androidx.compose.material.icons.outlined.ExpandMore
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.role
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp

// Pieces the editors (nodes, rules) share.

/** A titled group of fields. */
@Composable
internal fun Block(title: String?, content: @Composable () -> Unit) {
    RaisedCard {
        Column(Modifier.fillMaxWidth().padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            if (title != null) Text(title, style = MaterialTheme.typography.titleSmall, color = Data.colors.t2)
            content()
        }
    }
}

/** Fields shown when opened. */
@Composable
internal fun Expandable(title: String, nested: Boolean = false, content: @Composable () -> Unit) {
    var open by remember { mutableStateOf(false) }
    val body = @Composable {
        Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Row(Modifier.fillMaxWidth().clickable { open = !open }.padding(vertical = 4.dp), verticalAlignment = Alignment.CenterVertically) {
                Text(
                    title, modifier = Modifier.weight(1f),
                    style = if (nested) MaterialTheme.typography.bodyLarge else MaterialTheme.typography.titleSmall,
                    color = if (nested) MaterialTheme.colorScheme.onSurface else Data.colors.t2,
                )
                Icon(if (open) Icons.Outlined.ExpandLess else Icons.Outlined.ExpandMore, contentDescription = null)
            }
            if (open) content()
        }
    }
    if (nested) {
        Surface(shape = MaterialTheme.shapes.small, color = MaterialTheme.colorScheme.surfaceContainerHigh) {
            Box(Modifier.padding(horizontal = 12.dp, vertical = 4.dp)) { body() }
        }
    } else {
        RaisedCard {
            Box(Modifier.padding(16.dp)) { body() }
        }
    }
}

/** A choice from a list, as a dropdown field. */
@Composable
fun Choice(
    label: String,
    shown: String,
    options: List<Pair<String, String>>,
    leading: androidx.compose.ui.graphics.vector.ImageVector? = null,
    pick: (String) -> Unit,
) {
    var open by remember { mutableStateOf(false) }
    Box {
        ChoiceField(label, shown, leading, open) { open = true }
        Menu(expanded = open, onDismissRequest = { open = false }) {
            options.forEach { (key, title) ->
                DropdownMenuItem(text = { Text(title) }, onClick = { open = false; pick(key) })
            }
        }
    }
}

/** A field that shows what is chosen, and opens the choices. */
@Composable
fun ChoiceField(label: String, shown: String, leading: androidx.compose.ui.graphics.vector.ImageVector? = null, open: Boolean = false, choose: () -> Unit) {
    Box {
        Field(
            value = shown, onValueChange = {}, readOnly = true, label = { Text(label) }, singleLine = true,
            leadingIcon = leading?.let { { Icon(it, contentDescription = null) } },
            trailingIcon = { Icon(if (open) Icons.Outlined.ExpandLess else Icons.Outlined.ExpandMore, contentDescription = null) },
            modifier = Modifier.fillMaxWidth(),
        )
        // The read-only field takes no taps itself; this layer opens the menu.
        Box(
            Modifier.matchParentSize().clickable(onClick = choose).semantics(mergeDescendants = true) {
                contentDescription = "$label${Format.colon}$shown"
                role = Role.DropdownList
            },
        )
    }
}

/** A line of how something stands. */
@Composable
internal fun SaveLine(text: String, color: Color = Data.colors.t3, icon: androidx.compose.ui.graphics.vector.ImageVector? = null, busy: Boolean = false) {
    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
        icon?.let { Icon(it, contentDescription = null, tint = color, modifier = Modifier.size(14.dp)) }
        if (busy) CircularProgressIndicator(Modifier.size(10.dp), strokeWidth = 1.5.dp)
        Text(text, style = MaterialTheme.typography.labelMedium.copy(fontWeight = FontWeight.Normal), color = color, maxLines = 2, overflow = TextOverflow.Ellipsis)
    }
}
