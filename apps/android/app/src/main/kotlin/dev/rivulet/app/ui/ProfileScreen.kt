package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.ContentCopy
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.navigation.NavHostController
import dev.rivulet.app.logic.ConfigText
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.model.ConfigEditor
import dev.rivulet.control.TextTable

/** A configuration's text as it is on file, or the whole of one that follows another device, copied
 * whole from the bar. One of the user's own is edited here; of one that cannot be used the first place that is wrong shows at once. */
@Composable
fun ConfigTextScreen(editor: ConfigEditor, nav: NavHostController) {
    val context = LocalContext.current
    val model = editor.model
    val store = model.store
    LaunchedEffect(store.configVersion) { if (model.fileText == null) model.load() }
    LaunchedEffect(model.fileText, model.followedText) { editor.open() }
    val back = rememberBack(nav)
    val leave = discardGuard(editor.changed && !editor.saving, back, editor::revert)
    var place by remember { mutableStateOf<CodePlace?>(null) }
    fun go(p: ConfigText.Problem) {
        place = CodePlace(p.line, p.column)
    }
    LaunchedEffect(model.wrong) { if (!editor.changed) model.wrong.firstOrNull()?.let(::go) }
    val text = editor.draft
    SubScaffold(
        store.profile ?: model.using ?: tr(S.source_text), nav, onBack = leave, fades = false,
        under = if (text != null && !model.editable) tr(S.read_only) else null,
        actions = {
            if (text != null) IconButton(onClick = { copy(context, tr(S.configuration), text) }) { Icon(Icons.Outlined.ContentCopy, contentDescription = tr(S.copy)) }
        },
        bottomBar = {
            EditBar(if (model.editable) editor.actions(back::go) else EditActions.None, Wash.Bar) { Problems(editor.problems, ::go) }
        },
    ) { padding ->
        if (text == null) {
            Waiting(model, padding)
        } else {
            val wrong = remember(editor.problems) { editor.problems.map { it.line }.toSet() }
            CodeText(text, model.editable && !editor.saving, wrong, place, Modifier.fillMaxSize().padding(padding), editor::edit)
        }
    }
}

private fun ConfigEditor.actions(done: () -> Unit) = EditActions(
    shows = changed || problems.isNotEmpty(), ready = ready, save = { save(done) }, discard = if (changed) ::revert else null,
    message = error ?: if (ending > 0) tr(S.temporary_changes_that_will_expire, ending) else null, busy = saving || checking,
)

/** What is wrong with a text, each leading to its line. */
@Composable
private fun ColumnScope.Problems(problems: List<ConfigText.Problem>, go: (ConfigText.Problem) -> Unit) {
    val last = remember { arrayOf(problems) }
    if (problems.isNotEmpty()) last[0] = problems
    AnimatedVisibility(problems.isNotEmpty()) {
        // The keyboard leaves little for the text.
        Column(Modifier.padding(bottom = 10.dp).fillMaxWidth().clip(ControlShape).background(Data.colors.card).heightIn(max = 132.dp).verticalScroll(rememberScrollState())) {
            last[0].forEach { p -> ProblemLine(p, Modifier.clickable { go(p) }.padding(horizontal = 16.dp, vertical = 10.dp)) }
        }
    }
}

@Composable
internal fun ProblemLine(p: ConfigText.Problem, modifier: Modifier = Modifier) {
    val style = MaterialTheme.typography.bodyMedium
    Row(modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(TextTable.fill(Phrase.word("line"), mapOf("line" to p.line.toString())), style = style.tabular, color = Data.colors.danger)
        Text(p.message, Modifier.weight(1f), style = style, color = Data.colors.t1, maxLines = 3, overflow = TextOverflow.Ellipsis)
    }
}
