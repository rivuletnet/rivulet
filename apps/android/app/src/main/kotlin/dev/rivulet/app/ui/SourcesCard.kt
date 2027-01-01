package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.Crossfade
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Refresh
import androidx.compose.material.icons.rounded.Check
import androidx.compose.material.icons.rounded.Warning
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import dev.rivulet.app.logic.cachedDownload
import dev.rivulet.app.logic.Cleaning
import dev.rivulet.app.logic.ConfigText
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.RuleSetText
import dev.rivulet.app.logic.currentMs
import dev.rivulet.app.logic.failed
import dev.rivulet.app.logic.failure
import dev.rivulet.app.logic.usingCache
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.SourcesModel
import dev.rivulet.control.ManagedStatus
import dev.rivulet.control.UserInfo
import kotlinx.coroutines.delay

/** The symbols at the start of a configuration's rows, and where the text beside them starts. */
private val ConfigIcon = 20.dp
private val ConfigIconGap = 12.dp
internal val ConfigTextStart = FormInset + ConfigIcon + ConfigIconGap

/** The symbol of a row of a configuration's page, or its place, as high as the row's first line. */
@Composable
internal fun ConfigRowIcon(icon: ImageVector?, on: Boolean = true) {
    val line = with(LocalDensity.current) { MaterialTheme.typography.bodyLarge.lineHeight.toDp() }
    Box(Modifier.padding(end = ConfigIconGap).size(ConfigIcon, line), contentAlignment = Alignment.Center) {
        if (icon != null) Icon(icon, contentDescription = null, tint = if (on) Data.colors.accentText else Data.colors.t4, modifier = Modifier.size(ConfigIcon))
    }
}

/** The subscriptions a configuration of the user's own takes its nodes from, a row each. */
@Composable
internal fun SourcesCard(store: KernelStore, sources: List<String>, open: (NodeTarget) -> Unit) {
    val now = rememberNow(MINUTE)
    FormSection {
        sources.forEachIndexed { i, name ->
            if (i > 0) FormDivider(ConfigTextStart)
            val s = store.subscription(name)
            val updating = name in store.sourceUpdating
            val address = RuleSetText.blamesAddress(s?.code) && store.editable(name)
            SourceLine(
                name, first = i == 0, known = s != null, read = s?.currentMs?.let { tr(S.updated_relative, Format.ago(it, now)) }, info = s?.userinfo, now = now,
                note = s?.cachedDownload(now),
                failure = s?.takeIf { it.failed && !updating }?.let { RuleSetText.briefly(it.failure) },
                correct = if (address) ({ open(NodeTarget.Source(name, SourcesModel.Tab.Settings)) }) else null,
            ) { UpdateButton(updating, failed = s.failed || s?.usingCache == true || name in store.sourceUnasked) { store.updateSource(name) } }
        }
    }
}

/** The provider a configuration follows as a whole, in the same row; what of it could not be taken
 * is said under it, as it has no page that would. */
@Composable
internal fun ManagedCard(store: KernelStore, m: ManagedStatus) {
    val now = rememberNow(MINUTE)
    val cached = cachedDownload(m.failure?.code, m.updatedAtMs, now)
    FormSection {
        SourceLine(
            ConfigText.provider(m), first = true, known = true, info = m.userinfo, now = now,
            read = if (m.pending != null && m.failure == null) Phrase.reason("managed.pending") else m.currentMs?.let { tr(S.updated_relative, Format.ago(it, now)) },
            failure = m.failure?.takeIf { !store.managedBusy && cached == null }?.let { RuleSetText.briefly(it.failure) },
            note = listOfNotNull(cached, ConfigText.skipped(m).takeIf { it > 0 }?.let { tr(S.skipped, it) }).joinToString(" · ").ifEmpty { null },
        ) { UpdateButton(store.managedBusy, failed = m.failure != null || store.managedUnasked, update = store::updateManaged) }
    }
}

/**
 * A subscription: its name, one line of what is left and until when, a bar of it, and why the last
 * update failed. Every line starts at the same edge. [read] says when it was last current, for one
 * whose provider says nothing else; [correct] opens the address when the failure is about it.
 * Before it is [known], its lines keep their place.
 */
@Composable
private fun SourceLine(
    name: String, first: Boolean, known: Boolean, read: String?, info: UserInfo?, now: Long, failure: String?,
    correct: (() -> Unit)? = null, note: String? = null, action: @Composable () -> Unit,
) {
    val colors = Data.colors
    val small = MaterialTheme.typography.bodyMedium.tabular
    val left = Cleaning.allowance(info)
    val ends = Cleaning.ending(info, now)
    Row(Modifier.fillMaxWidth().padding(start = FormInset, end = 16.dp, top = 14.dp, bottom = 14.dp)) {
        ConfigRowIcon(ObjectIcons.Subscription.takeIf { first })
        Column(Modifier.weight(1f)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(name, style = MaterialTheme.typography.bodyLarge.copy(fontWeight = FontWeight.SemiBold), color = colors.t1)
                    val said = listOfNotNull(left?.let { tr(S.left, it.first) }, ends?.first).joinToString(" · ")
                    val facts = buildAnnotatedString {
                        append(Format.keepParts(said.ifEmpty { read ?: if (known) "" else " " }))
                        if (ends != null && ends.second) addStyle(SpanStyle(color = colors.reject), length - Format.keepParts(ends.first).length, length)
                    }
                    if (facts.isNotEmpty()) Text(facts, style = small, color = colors.t3)
                }
                action()
            }
            if (left != null) RemainingBar(left.second.toFloat(), Modifier.padding(top = 9.dp))
            // A failure from before is there with the rest of the row; one that comes fades in.
            if (known) {
                var last by remember { mutableStateOf(failure) }
                if (failure != null) last = failure
                AnimatedVisibility(failure != null, enter = fadeIn() + expandVertically(), exit = fadeOut() + shrinkVertically()) {
                    Failure(tr(S.update_failed_reason, last), correct)
                }
            }
            if (note != null) Text(note, Modifier.padding(top = 8.dp), style = small, color = colors.t3)
        }
    }
}

/** Why it failed, with the way to the address beside it, or under it where there is no room. */
@Composable
private fun Failure(text: String, correct: (() -> Unit)?) {
    val colors = Data.colors
    val style = MaterialTheme.typography.bodyMedium
    val line = with(LocalDensity.current) { style.lineHeight.toDp() }
    FlowRow(Modifier.padding(top = 8.dp), horizontalArrangement = Arrangement.spacedBy(10.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Row(horizontalArrangement = Arrangement.spacedBy(5.dp)) {
            Box(Modifier.height(line), contentAlignment = Alignment.Center) { Icon(Icons.Rounded.Warning, contentDescription = null, tint = colors.reject, modifier = Modifier.size(16.dp)) }
            Text(Format.keepParts(text), style = style, color = colors.t2)
        }
        if (correct != null) Text(tr(S.change_url), Modifier.clip(CircleShape).clickable(role = Role.Button, onClick = correct), style = style, color = colors.accentText)
    }
}

/** What is left of an allowance: a bar that empties, like a battery. */
@Composable
private fun RemainingBar(share: Float, modifier: Modifier = Modifier) {
    val colors = Data.colors
    val shown by animateFloatAsState(share.coerceIn(0f, 1f), label = "remaining")
    Box(modifier.fillMaxWidth().height(4.dp).clip(CircleShape).background(colors.fill)) {
        Box(Modifier.fillMaxHeight().fillMaxWidth(shown).clip(CircleShape).background(if (share < 0.1f) colors.reject else colors.accent))
    }
}

/** 更新: busy while it does, and then a check for a moment, as nothing else may have changed. */
@Composable
internal fun UpdateButton(updating: Boolean, failed: Boolean, update: () -> Unit) {
    val colors = Data.colors
    var was by remember { mutableStateOf(updating) }
    var done by remember { mutableStateOf(false) }
    LaunchedEffect(updating) {
        done = was && !updating && !failed
        was = updating
        if (done) {
            delay(DONE_MS)
            done = false
        }
    }
    val state = if (updating) Update.Busy else if (done) Update.Done else Update.Ready
    Box(
        Modifier.size(36.dp).clip(CircleShape).background(colors.fill).clickable(enabled = !updating, role = Role.Button, onClick = update)
            .semantics { contentDescription = state.title },
        contentAlignment = Alignment.Center,
    ) {
        Crossfade(state, label = "update") {
            Box(Modifier.size(20.dp), contentAlignment = Alignment.Center) {
                when (it) {
                    Update.Busy -> CircularProgressIndicator(Modifier.size(17.dp), color = colors.t3, strokeWidth = 2.dp)
                    Update.Done -> Icon(Icons.Rounded.Check, contentDescription = null, tint = colors.ok)
                    Update.Ready -> Icon(Icons.Outlined.Refresh, contentDescription = null, tint = colors.t2)
                }
            }
        }
    }
}

private enum class Update(private val localized: () -> String) {
    Ready({ tr(S.update) }), Busy({ tr(S.updating) }), Done({ tr(S.updated_status) });

    val title: String get() = localized()
}

/** How long the check stays. */
private const val DONE_MS = 1_600L
