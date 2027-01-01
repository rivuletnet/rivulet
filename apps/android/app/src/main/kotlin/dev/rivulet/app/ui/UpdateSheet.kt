package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.core.graphics.drawable.toBitmap
import dev.rivulet.app.BuildConfig
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.UpdateLook
import dev.rivulet.app.logic.UpdateNotes
import dev.rivulet.app.model.UpdateModel
import dev.rivulet.control.AppRelease
import kotlinx.coroutines.launch

/** The newer version: what changed in it, and getting it or putting it in place. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun UpdateSheet(updates: UpdateModel, install: () -> Unit) {
    val look = updates.store.update
    // Installed meanwhile, or taken back: nothing is left to show.
    LaunchedEffect(look, updates.open) { if (updates.open && (look == UpdateLook.Current || look == UpdateLook.Unknown || look == UpdateLook.Unchecked)) updates.close() }
    // As it was, while the kernel looks at it again.
    var last by remember { mutableStateOf<AppRelease?>(null) }
    val release = look?.release ?: last
    LaunchedEffect(release) { last = release }
    if (!updates.open || release == null) return

    val state = rememberSheet(whole = true)
    val scope = rememberCoroutineScope()
    val colors = Data.colors
    LaunchedEffect(release.version) { updates.told() }
    Sheet(updates::close, state, colors.card) {
        Column(Modifier.fillMaxWidth().navigationBarsPadding().padding(bottom = 12.dp)) {
            Row(
                Modifier.fillMaxWidth().padding(start = 24.dp, end = 24.dp, bottom = 16.dp), verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(14.dp),
            ) {
                AppIcon()
                Text("Rivulet ${release.version}", Modifier.semantics { heading() }, style = MaterialTheme.typography.titleLarge.tabular, color = colors.t1)
            }
            Column(Modifier.weight(1f, fill = false).fillMaxWidth().verticalScroll(rememberScrollState()).padding(horizontal = 24.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                remember(release.summary) { UpdateNotes.of(release.summary) }.forEachIndexed { i, line -> Note(line, first = i == 0) }
            }
            Column(Modifier.fillMaxWidth().padding(start = 24.dp, end = 24.dp, top = 20.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                val failed = updates.error?.let { tr(S.update_failed_reason, it) } ?: look?.text?.takeIf { look is UpdateLook.Incomplete }
                failed?.let { Text(it, Modifier.fillMaxWidth(), style = MaterialTheme.typography.bodyMedium, color = colors.reject) }
                val wide = Modifier.fillMaxWidth()
                when (look) {
                    is UpdateLook.Downloading -> {
                        Text(look.text.orEmpty(), style = MaterialTheme.typography.bodyMedium.tabular, color = colors.t2)
                        LinearProgressIndicator({ look.percent / 100f }, wide.clearAndSetSemantics {}.padding(bottom = 6.dp), color = colors.accent, trackColor = colors.control, drawStopIndicator = {})
                        QuietButton(updates.store::cancelUpdate, wide.heightIn(min = 52.dp)) { Text(tr(S.cancel), style = MaterialTheme.typography.titleMedium) }
                    }
                    is UpdateLook.Incomplete -> PrimaryButton(Phrase.button("retry_managed"), wide, onClick = updates.store::fetchUpdate)
                    is UpdateLook.Found -> PrimaryButton("${Phrase.message("update.download")} ${Format.bytes(release.size)}", wide, onClick = updates.store::fetchUpdate)
                    else -> PrimaryButton(if (updates.error == null) tr(S.update) else Phrase.button("retry_managed"), wide, busy = updates.busy, enabled = look is UpdateLook.Ready, onClick = install)
                }
                TextButton(onClick = { scope.launch { state.hide() }.invokeOnCompletion { updates.close() } }, wide.heightIn(min = 48.dp), enabled = !updates.busy) { Text(tr(S.later_action)) }
            }
        }
    }
}

@Composable
private fun Note(line: UpdateNotes.Line, first: Boolean) {
    val colors = Data.colors
    when (line.kind) {
        UpdateNotes.Kind.Heading -> Text(
            line.text, Modifier.padding(top = if (first) 0.dp else 8.dp).semantics { heading() }, style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold, color = colors.t1,
        )
        UpdateNotes.Kind.Text -> Text(line.text, style = MaterialTheme.typography.bodyMedium, color = colors.t1)
        UpdateNotes.Kind.Item -> Row(horizontalArrangement = Arrangement.spacedBy(9.dp)) {
            Text("•", Modifier.clearAndSetSemantics {}, style = MaterialTheme.typography.bodyMedium, color = colors.t3)
            Text(line.text, style = MaterialTheme.typography.bodyMedium, color = colors.t1)
        }
    }
}

/** The app's icon in the shape the phone gives it. */
@Composable
private fun AppIcon() {
    val context = LocalContext.current
    val size = with(LocalDensity.current) { 44.dp.roundToPx() }
    val icon = remember(size) { context.applicationInfo.loadIcon(context.packageManager).toBitmap(size, size).asImageBitmap() }
    Image(icon, contentDescription = null, Modifier.size(44.dp))
}

/** The version that runs, what is known of a newer one, and what can be done about it now. */
@Composable
internal fun VersionRow(update: UpdateLook, updates: UpdateModel) {
    val colors = Data.colors
    val store = updates.store
    // Large type leaves no room beside the button.
    val below = LocalDensity.current.fontScale > 1.3f
    val text = @Composable { modifier: Modifier, align: androidx.compose.ui.text.style.TextAlign ->
        update.text?.let { Text(it, modifier, style = MaterialTheme.typography.bodySmall.tabular, color = colors.t3, textAlign = align) }
    }
    FormRow {
        Column(if (below) Modifier.weight(1f) else Modifier) {
            Text("Rivulet", style = MaterialTheme.typography.bodyLarge, color = colors.t1)
            Text(BuildConfig.VERSION_NAME, style = MaterialTheme.typography.bodySmall.tabular, color = colors.t3)
            if (below) text(Modifier, androidx.compose.ui.text.style.TextAlign.Start)
        }
        if (!below) Box(Modifier.weight(1f)) { text(Modifier.fillMaxWidth(), androidx.compose.ui.text.style.TextAlign.End) }
        val say = @Composable { words: String -> Text(words, maxLines = 1) }
        val quiet = @Composable { act: () -> Unit, words: String ->
            QuietButton(act, Modifier.heightIn(min = BarControl), contentPadding = PaddingValues(horizontal = 16.dp)) { say(words) }
        }
        when (update) {
            is UpdateLook.Ready -> CapsuleButton(updates::show, prominent = true) { say(tr(S.update_more)) }
            is UpdateLook.Found, is UpdateLook.Incomplete -> quiet(store::fetchUpdate, Phrase.message("update.download"))
            is UpdateLook.Downloading -> quiet(store::cancelUpdate, tr(S.cancel))
            UpdateLook.Checking -> CircularProgressIndicator(Modifier.padding(horizontal = 12.dp, vertical = 10.dp).size(20.dp), color = colors.t3, strokeWidth = 2.dp)
            UpdateLook.Unknown, UpdateLook.Current, UpdateLook.Unchecked -> quiet(store::checkUpdate, tr(S.check_for_updates))
        }
    }
}
