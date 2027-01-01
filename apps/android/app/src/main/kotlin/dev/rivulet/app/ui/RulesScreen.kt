package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.VisibilityThreshold
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.spring
import androidx.compose.animation.core.tween
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.overscroll
import androidx.compose.foundation.rememberOverscrollEffect
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.withoutVisualEffect
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.Undo
import androidx.compose.material.icons.outlined.ArrowDownward
import androidx.compose.material.icons.outlined.ArrowUpward
import androidx.compose.material.icons.outlined.ContentCopy
import androidx.compose.material.icons.outlined.Delete
import androidx.compose.material.icons.outlined.Edit
import androidx.compose.material.icons.outlined.Info
import androidx.compose.material.icons.outlined.MyLocation
import androidx.compose.material.icons.outlined.PauseCircle
import androidx.compose.material.icons.outlined.PlayCircle
import androidx.compose.material.icons.outlined.Refresh
import androidx.compose.material.icons.outlined.SubdirectoryArrowRight
import androidx.compose.material.icons.outlined.Timer
import androidx.compose.material.icons.rounded.Add
import androidx.compose.material.icons.rounded.Warning
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.lifecycle.compose.LifecycleResumeEffect
import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.Explanation
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.JsonText
import dev.rivulet.app.logic.Labels
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.RuleLayout
import dev.rivulet.app.logic.RuleNetwork
import dev.rivulet.app.logic.RuleNoting.Side
import dev.rivulet.app.logic.RuleOrigin
import dev.rivulet.app.logic.RuleSetText
import dev.rivulet.app.logic.RuleText
import dev.rivulet.app.logic.pretty
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.RulesModel
import dev.rivulet.app.model.add
import dev.rivulet.app.model.addDestination
import dev.rivulet.app.model.dismiss
import dev.rivulet.app.model.end
import dev.rivulet.app.model.move
import dev.rivulet.app.model.notable
import dev.rivulet.app.model.notableOver
import dev.rivulet.app.model.note
import dev.rivulet.app.model.noteOver
import dev.rivulet.app.model.open
import dev.rivulet.app.model.ruleTitle
import dev.rivulet.app.model.saving
import dev.rivulet.app.model.titled
import dev.rivulet.app.model.writes
import dev.rivulet.control.RuleFinding
import dev.rivulet.control.RuleSetStatus
import dev.rivulet.control.RuleSetType
import java.text.NumberFormat
import kotlin.math.roundToInt

/**
 * The rules page, as on the iPhone: the rules in effect as their author wrote them, those that stand
 * together on one card between the comments, each with where it sends connections and how often it
 * matched; and the rule sets. The search filters what is shown; a domain or address in it asks the
 * kernel which rule it reaches. A tap opens the rule's own page ([page]), where nothing changes until
 * it is saved; a long press has the other actions, and carries the rule elsewhere once it moves.
 */
@Composable
fun RulesScreen(model: RulesModel, padding: PaddingValues, showSets: Boolean, show: (sets: Boolean) -> Unit, page: () -> Unit) {
    val store = model.store
    if (!store.shows) {
        NotRunning(Page.Rules.icon, Modifier.padding(padding))
        return
    }
    LaunchedEffect(store.configVersion, store.status.isOpen) { model.load() }
    WhileShown(model) { model.follow() }
    // A page of a rule that the system went back from is done with.
    LifecycleResumeEffect(model) {
        if (!model.saving && (model.editing?.inPlace == true || model.noting != null || model.setEditor != null)) model.dismiss()
        onPauseOrDispose {}
    }
    if (!model.loaded) {
        Box(Modifier.fillMaxSize().padding(padding), contentAlignment = Alignment.Center) { CircularProgressIndicator(Modifier.size(20.dp), strokeWidth = 2.dp) }
        return
    }
    val rules = rememberLazyListState()
    val sets = rememberLazyListState()
    // Where a lookup leads shows above the list.
    val asked = model.destination != null
    LaunchedEffect(asked) { if (asked) (if (showSets) sets else rules).animateScrollToItem(0) }
    var reveal by remember { mutableIntStateOf(0) }
    val locate: () -> Unit = {
        show(false)
        reveal++
    }
    if (showSets) RuleSetList(model, sets, padding, locate, page) else RuleList(model, rules, padding, reveal, locate, page)
}

/** The top bar's buttons: a new rule, or a new rule set and all of them fetched again. */
@Composable
fun RowScope.RulesActions(model: RulesModel, sets: Boolean, page: () -> Unit) {
    val store = model.store
    if (!store.shows || !model.loaded) return
    if (sets && store.runs && model.ruleSets.any { it.type == RuleSetType.Remote }) IconButton(onClick = { model.update(null) }, enabled = model.updating.isEmpty()) {
        if (model.updating.isEmpty()) Icon(Icons.Outlined.Refresh, contentDescription = tr(S.update_all))
        else CircularProgressIndicator(Modifier.size(20.dp).semantics { contentDescription = tr(S.updating_more) }, strokeWidth = 2.dp)
    }
    // Where the file cannot have a new rule it is only for a while.
    if (model.writes || !sets && store.runs) IconButton(onClick = { if (sets) model.editSet(null) else model.add(); page() }) {
        Icon(Icons.Rounded.Add, contentDescription = if (sets) tr(S.add_rule_set) else tr(S.add_rule))
    }
}

private val figures get() = NumberFormat.getIntegerInstance(dev.rivulet.app.Language.locale)

private fun count(n: Long): String = figures.format(n)

/** Rules or rule sets, and the search; on one line where there is room. */
@Composable
internal fun RulesControls(model: RulesModel, sets: Boolean, show: (Boolean) -> Unit) {
    if (!model.store.shows) return
    val segments: @Composable () -> Unit = {
        Segments(
            listOf(false, true), sets, { if (it) Phrase.kind("rule_set") else Phrase.rule },
            count = if (model.loaded) ({ (if (it) model.ruleSets.size else model.list.size).toLong() }) else null, select = show,
        )
    }
    val field: @Composable (Modifier) -> Unit = { m -> FindField(model.search, m, if (model.store.runs) tr(S.filter_or_look_up_a_domain_or) else tr(S.filter), submit = model::resolveSearch, change = model::search) }
    val around = Modifier.fillMaxWidth().clearOfSides().padding(horizontal = RuleMargin).padding(top = 2.dp, bottom = 8.dp)
    val narrow = with(LocalDensity.current) {
        androidx.compose.ui.platform.LocalWindowInfo.current.containerSize.width.toDp() < 480.dp
    }
    if (LocalDensity.current.fontScale > 1.2f || narrow && dev.rivulet.app.Language.locale.language != "zh") {
        Column(around, verticalArrangement = Arrangement.spacedBy(8.dp)) { segments(); field(Modifier) }
    } else {
        Row(around, verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) { segments(); field(Modifier.weight(1f)) }
    }
}

private val RuleMargin = 16.dp

/** From a card's edge to the words of a rule, after its number. */
private val RuleWords = 48.dp

/** Rows make room for one that is carried, soon enough to be there with it. */
private val MakingRoom = spring(stiffness = 900f, visibilityThreshold = IntOffset.VisibilityThreshold)

private const val QUERY = "query"
private const val FINAL = "final"

/** Nothing under the filter, and the way back to everything. */
@Composable
private fun Nothing(title: String, clear: () -> Unit) {
    Column(Modifier.fillMaxWidth().padding(top = 48.dp), horizontalAlignment = Alignment.CenterHorizontally) {
        Text(title, style = MaterialTheme.typography.titleMedium, color = Data.colors.t2)
        TextButton(onClick = clear) { Text(tr(S.clear_filters)) }
    }
}

// MARK: Rules

@Composable
private fun RuleList(model: RulesModel, list: LazyListState, padding: PaddingValues, reveal: Int, locate: () -> Unit, page: () -> Unit) {
    val drag = rememberRuleDrag(list) { from, to -> model.move(from, to) }
    var deleting by remember { mutableStateOf<RuleOrigin?>(null) }
    val visible = model.visible
    val whole = visible.size == model.list.size
    // While one is carried the list is as it would be with the rule there.
    val layout = drag.showing(model.layout, some = !whole)
    val origins = remember(model.list, model.layout) { model.layout.ids.zip(model.list).toMap() }
    val rows = remember(layout, whole, if (whole) null else visible) {
        if (whole) layout.rows else visible.map { it.index }.toSet().let { shown -> layout.rows.filter { (it.line as? RuleLayout.Line.Rule)?.at in shown } }
    }
    val moves = whole && model.writes && model.still
    val shadowed = remember(model.shadowed) { model.shadowed }
    val matched = model.matchedIndex
    val final = model.explanation?.usedDefault == true
    LaunchedEffect(reveal) {
        if (reveal == 0) return@LaunchedEffect
        val at = if (matched != null) rows.indexOfFirst { it.line == RuleLayout.Line.Rule(matched) } else if (final) rows.size else -1
        if (at >= 0) list.animateScrollToItem(at + 1, -list.layoutInfo.viewportSize.height / 3)
    }
    val none = rows.isEmpty() && model.list.isNotEmpty()
    // Pulled past its end the list stretches with the cards behind it.
    val pull = rememberOverscrollEffect()
    Box(Modifier.fillMaxSize()) {
        LazyColumn(
            Modifier.fillMaxSize().overscroll(pull).cardGround(RuleMargin, there = !none), state = list, overscrollEffect = pull?.withoutVisualEffect(),
            contentPadding = PaddingValues(start = RuleMargin, end = RuleMargin, top = padding.calculateTopPadding(), bottom = padding.calculateBottomPadding() + 16.dp),
        ) {
            item(key = QUERY, contentType = QUERY) { Box(Modifier.fillMaxWidth().gap(Gap.Above)) { QuerySlot(model, locate, page) } }
            if (none) item(key = "none") { Nothing(tr(S.no_matching_rules)) { model.search("") } }
            else {
                items(rows.size, key = { rows[it].id }, contentType = { if (rows[it].line is RuleLayout.Line.Rule) 0 else 1 }) { i ->
                    val row = rows[i]
                    when (val line = row.line) {
                        is RuleLayout.Line.Between -> Between(model, line.seam, Modifier.animateItem(fadeInSpec = null, placementSpec = MakingRoom, fadeOutSpec = null).gap(Gap.Between), page)
                        is RuleLayout.Line.Rule -> origins[layout.ids[line.at]]?.let { o ->
                            RuleLine(
                                model, o, line.at, row.id, shadowed[o.index], matched == o.index, first = rows.getOrNull(i - 1)?.line !is RuleLayout.Line.Rule,
                                last = rows.getOrNull(i + 1)?.line is RuleLayout.Line.Between, drag, moves, Modifier.animateItem(placementSpec = MakingRoom), page,
                            ) { deleting = o }
                        }
                    }
                }
                item(key = FINAL, contentType = FINAL) {
                    Card(first = rows.lastOrNull()?.line !is RuleLayout.Line.Rule, last = true, matched = final, Modifier.animateItem(fadeInSpec = null, placementSpec = MakingRoom, fadeOutSpec = null).gap(Gap.Below), color = Color.Transparent) { FinalRow(model, final) }
                }
            }
        }
        val held = drag.key
        val i = if (held == null) -1 else rows.indexOfFirst { it.id == held }
        val at = rows.getOrNull(i)?.line as? RuleLayout.Line.Rule
        val o = at?.let { origins[layout.ids[it.at]] }
        if (at != null && o != null) Carried(drag, top = rows.getOrNull(i - 1)?.line !is RuleLayout.Line.Rule, bottom = rows.getOrNull(i + 1)?.line is RuleLayout.Line.Between) {
            RuleRow(model, o, at.at, shadowed[o.index], matched == o.index)
        }
    }
    deleting?.let { o -> DeleteRule(model, o) { deleting = null } }
}

/** The rule on its way over the list: a card of its own while it is lifted, and the part of the one
 * under it when it is not, which may have its [top] or its [bottom] there. */
@Composable
private fun Carried(drag: RuleDrag, top: Boolean, bottom: Boolean, content: @Composable () -> Unit) {
    val lift = drag.lift.value
    val shape = RoundedCornerShape((if (top) CardRound else CardRound * lift), (if (top) CardRound else CardRound * lift), (if (bottom) CardRound else CardRound * lift), (if (bottom) CardRound else CardRound * lift))
    Box(
        Modifier.padding(horizontal = RuleMargin).offset { IntOffset(0, drag.y.roundToInt()) }.shadow(10.dp * lift, shape, clip = true).background(Data.colors.card).clearAndSetSemantics {},
    ) { content() }
}

/** A part of a card: round where the card begins and ends, a line where it goes on; [color] is none
 * where the card itself is behind the list. */
@Composable
private fun Card(first: Boolean, last: Boolean, matched: Boolean, modifier: Modifier = Modifier, line: Dp = RuleWords, color: Color = Data.colors.card, content: @Composable () -> Unit) {
    val top by animateDpAsState(if (first) CardRound else 0.dp, tween(180), label = "top")
    val bottom by animateDpAsState(if (last) CardRound else 0.dp, tween(180), label = "bottom")
    val colors = Data.colors
    Box(modifier.fillMaxWidth().clip(RoundedCornerShape(top, top, bottom, bottom)).background(color).background(if (matched) colors.accent.copy(alpha = 0.12f) else Color.Transparent)) {
        content()
        if (!last) Hairline(Modifier.align(Alignment.BottomStart).padding(start = line))
    }
}

/** What lies between two cards: the comment below the upper one, close under it, the space, and the
 * comment above the other, close over that. */
@Composable
private fun Between(model: RulesModel, seam: RuleLayout.Seam, modifier: Modifier, page: () -> Unit) = Column(modifier.fillMaxWidth()) {
    seam.below?.let { Note(model, it, Side.Below, seam.at, PaddingValues(top = NoteNear, bottom = if (seam.above == null) NoteFar else 0.dp), page) }
    if (seam.below == null && seam.above == null) Note(model, null, Side.Above, seam.at, PaddingValues(top = 18.dp), page)
    seam.above?.let { Note(model, it, Side.Above, seam.at, PaddingValues(top = if (seam.at == 0) NoteNear else NoteFar, bottom = NoteNear), page) }
}

/** From a comment to the rules it is about, and to the others. */
private val NoteNear = 6.dp
private val NoteFar = 22.dp

/** What an author wrote, its commands in the letters of code. */
@Composable
private fun noted(text: String): AnnotatedString = remember(text) {
    buildAnnotatedString {
        for (piece in RuleLayout.words(text)) if (piece.code) withStyle(SpanStyle(fontFamily = FontFamily.Monospace, fontSize = 0.95.em)) { append(piece.text) } else append(piece.text)
    }
}

/** A comment in two lines at most, or the space where one can be written. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun Note(model: RulesModel, text: String?, side: Side, at: Int, room: PaddingValues, page: () -> Unit) {
    var menu by remember { mutableStateOf(false) }
    val context = LocalContext.current
    val editable = model.notable(side, at)
    Box {
        Box(
            Modifier.fillMaxWidth().then(if (text == null && !editable) Modifier else Modifier.combinedClickable(interactionSource = null, indication = null, onLongClick = { menu = true }) {})
                .padding(horizontal = 16.dp).padding(room),
        ) {
            if (text != null) Text(
                noted(RuleLayout.line(text).orEmpty()), Modifier.semantics { contentDescription = RuleLayout.words(text).joinToString("") { it.text } },
                style = MaterialTheme.typography.labelMedium, fontWeight = FontWeight.Normal, color = Data.colors.t3, maxLines = 2, overflow = TextOverflow.Ellipsis,
            )
        }
        Menu(expanded = menu, onDismissRequest = { menu = false }, offset = RowMenuOffset) {
            if (editable) MenuItem(RuleText.ui(if (text == null) "add_note" else "edit_note"), Icons.Outlined.Edit) { menu = false; model.note(side, at); page() }
            if (text != null) MenuItem(tr(S.copy), Icons.Outlined.ContentCopy) { menu = false; copy(context, "comment", text) }
        }
    }
}

/** A rule in its card, with what a press on it does. [at]: its place now, also while one is carried. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun RuleLine(
    model: RulesModel, o: RuleOrigin, at: Int, key: String, finding: RuleFinding?, matched: Boolean, first: Boolean, last: Boolean, drag: RuleDrag, moves: Boolean,
    modifier: Modifier, page: () -> Unit, delete: () -> Unit,
) {
    var menu by remember { mutableStateOf(false) }
    val movable = moves && o.fileIndex != null
    val holds = if (movable) drag.holds(key, o.index, model.layout) { menu = true } else Modifier
    Card(first, last, matched, modifier, color = Color.Transparent) {
        // Carried it is not here, nor is the touch it was taken by.
        Box(Modifier.alpha(if (drag.key == key) 0f else 1f).then(holds).combinedClickable(onLongClick = { if (!drag.touched) menu = true }) { model.open(o.index); page() }) {
            RuleRow(model, o, at, finding, matched)
        }
        Menu(expanded = menu, onDismissRequest = { menu = false }, offset = RowMenuOffset) { RuleMenu(model, o, moves, { menu = false }, page, delete) }
    }
}

@Composable
private fun RuleMenu(model: RulesModel, o: RuleOrigin, moves: Boolean, close: () -> Unit, page: () -> Unit, delete: () -> Unit) {
    val context = LocalContext.current
    val i = o.index
    if (model.notable(i)) {
        MenuItem(if (o.disabled) tr(S.enable) else tr(S.disable), if (o.disabled) Icons.Outlined.PlayCircle else Icons.Outlined.PauseCircle) { close(); model.setEnabled(o, o.disabled) }
        if (model.notableOver(i)) MenuItem(RuleText.ui(if (model.titled(i)) "edit_above" else "note_above"), Icons.Outlined.Edit) { close(); model.noteOver(i); page() }
        if (moves) {
            MenuItem(tr(S.move_up), Icons.Outlined.ArrowUpward, enabled = i > 0) { close(); model.move(i, RuleLayout.Place(i - 1, false)) }
            MenuItem(tr(S.move_down), Icons.Outlined.ArrowDownward, enabled = i < model.list.size - 1) { close(); model.move(i, RuleLayout.Place(i + 1, true)) }
        }
    }
    if (model.writes || model.store.runs) MenuItem(tr(S.add_rule_below), Icons.Rounded.Add) { close(); model.add(i + 1, under = true); page() }
    MenuItem(tr(S.copy_rule), Icons.Outlined.ContentCopy) { close(); copy(context, "rule", JsonText.pretty(o.rule)) }
    if (o.overlay != null) MenuItem(tr(S.undo_temporary_rule), Icons.AutoMirrored.Outlined.Undo) { close(); model.end(o) }
    else if (model.writes || model.store.runs) MenuItem(if (model.writes) tr(S.delete_more) else tr(S.remove_for_hour), Icons.Outlined.Delete, danger = true) { close(); delete() }
}

/** A rule: its number and name, or its conditions where it has none; where it sends connections;
 * then one thing more in grey, and how often it matched. */
@Composable
private fun RuleRow(model: RulesModel, o: RuleOrigin, at: Int, finding: RuleFinding?, matched: Boolean) {
    val names = appNames(LocalContext.current)
    val comment = model.layout.beside(o.index)
    val title = remember(o.rule) { ruleTitle(o, names) }
    val second = remember(o.rule, comment, model.ruleSets) { RuleText.second(o.rule, comment, model.ruleSets, names) }
    val hit = model.hit(o)
    Line(
        "${at + 1}", matched, title, second?.let { if (o.name.isNullOrEmpty() && comment != null) noted(it) else AnnotatedString(it) }, model, hit?.hits ?: 0, hit?.lastHitMs, dim = o.disabled,
        route = { RouteWords(model.store, RuleText.target(o.rule), RuleText.isReject(o.rule), brief = true) },
        badges = { Badges(model, o, finding) },
    )
}

/** Temporary and for how long, disabled, or what the kernel found about it, as marks. */
@Composable
private fun Badges(model: RulesModel, o: RuleOrigin, finding: RuleFinding?) {
    val colors = Data.colors
    val size = with(LocalDensity.current) { MaterialTheme.typography.labelSmall.fontSize.toDp() } * 1.25f
    o.overlay?.let { ov ->
        val left = ov.expiresAtMs?.let { Format.remaining(it, model.now) }
        Row(
            Modifier.clearAndSetSemantics { contentDescription = left?.let { tr(S.temporary_expires_in, it) } ?: tr(S.temporary_label) },
            verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(3.dp),
        ) {
            Icon(Icons.Outlined.Timer, contentDescription = null, tint = colors.temporary, modifier = Modifier.size(size))
            Text(left ?: tr(S.temporary_label), style = MaterialTheme.typography.labelSmall, color = colors.temporary, maxLines = 1)
        }
    }
    if (o.disabled) Icon(Icons.Outlined.PauseCircle, contentDescription = tr(S.disabled_status), tint = colors.t2, modifier = Modifier.size(size))
    if (finding != null) {
        val never = RuleText.neverMatches(finding)
        Icon(if (never) Icons.Rounded.Warning else Icons.Outlined.Info, contentDescription = RuleText.finding(finding), tint = if (never) colors.reject else colors.t3, modifier = Modifier.size(size))
    }
    if (!o.disabled && model.store.runs && RuleNetwork.uses(o.rule, "wifi_ssid") && RuleNetwork.lacking("wifi_ssid", model.store.info?.network) == RuleNetwork.Lacking.WifiName) {
        Icon(Icons.Rounded.Warning, contentDescription = RuleNetwork.Lacking.WifiName.text, tint = colors.reject, modifier = Modifier.size(size))
    }
}

/** `route.final`: where connections go when no rule matched. */
@Composable
private fun FinalRow(model: RulesModel, matched: Boolean) {
    val hit = model.hits?.final
    Line(
        null, matched, tr(S.default_label), null, model, hit?.hits ?: 0, hit?.lastHitMs, strong = true,
        route = { model.final?.let { RouteWords(model.store, it, reject = false) } },
    )
}

/** What a rule and the default share: the name against the route, the grey line against the count;
 * all under each other in large type. */
@Composable
private fun Line(
    number: String?, matched: Boolean, title: String, detail: AnnotatedString?, model: RulesModel, hits: Long, last: Long?, strong: Boolean = false, dim: Boolean = false,
    route: @Composable () -> Unit, badges: @Composable RowScope.() -> Unit = {},
) {
    val colors = Data.colors
    val large = LocalDensity.current.fontScale > 1.2f
    // Before the kernel has said how often, nothing is said of it.
    val figure: (@Composable () -> Unit)? = if (model.store.runs && model.hits != null) ({ HitFigure(hits, last, model) }) else null
    // With no second line to come, the first stands in the middle of the same height.
    val alone = !large && detail == null && !model.store.runs
    val space = if (alone) 23.dp else 11.dp
    Row(Modifier.fillMaxWidth().alpha(if (dim) 0.45f else 1f).padding(start = 10.dp, end = 16.dp, top = space, bottom = space), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        // On the middle of the first line, and its point where the numbers end.
        if (number == null) Box(Modifier.width(26.dp).height(with(LocalDensity.current) { MaterialTheme.typography.bodyLarge.lineHeight.toDp() }), contentAlignment = Alignment.CenterEnd) {
            Icon(Icons.Outlined.SubdirectoryArrowRight, contentDescription = null, Modifier.offset(x = 3.dp).size(16.dp), tint = if (matched) colors.accentText else colors.t3)
        } else Text(
            number, Modifier.widthIn(min = 26.dp).alignByBaseline().semantics { contentDescription = if (matched) tr(S.rule_match_number, number) else tr(S.rule, number) },
            style = MaterialTheme.typography.bodySmall.tabular, textAlign = TextAlign.End, maxLines = 1,
            fontWeight = if (matched) FontWeight.Bold else FontWeight.Normal, color = if (matched) colors.accentText else colors.t3,
        )
        Column(Modifier.weight(1f).alignByBaseline(), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Row(Modifier.weight(1f), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(5.dp)) {
                    Text(
                        title, Modifier.weight(1f, fill = false), style = MaterialTheme.typography.bodyLarge, fontWeight = if (matched || strong) FontWeight.SemiBold else FontWeight.Normal,
                        color = colors.t1, maxLines = if (large) 2 else 1, overflow = TextOverflow.Ellipsis,
                    )
                    if (!large) badges()
                }
                if (!large) Box(Modifier.widthIn(max = 170.dp)) { route() }
            }
            if (large) {
                detail?.let { Text(it, style = MaterialTheme.typography.bodySmall, color = colors.t3, maxLines = 2, overflow = TextOverflow.Ellipsis) }
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) { badges() }
                route()
                figure?.invoke()
            } else if (!alone) Row(Modifier.heightIn(min = 20.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                Text(detail ?: AnnotatedString(""), Modifier.weight(1f), style = MaterialTheme.typography.bodySmall, color = colors.t3, maxLines = 1, overflow = TextOverflow.Ellipsis)
                figure?.invoke()
            }
        }
    }
}

/** Matches: when last, how many, and a short bar against the busiest rule; or that there were none. */
@Composable
private fun HitFigure(hits: Long, last: Long?, model: RulesModel) {
    val colors = Data.colors
    val style = MaterialTheme.typography.bodySmall.tabular
    if (hits == 0L && last == null) Text(tr(S.never_matched), style = style, color = colors.t4, maxLines = 1)
    else Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        if (last != null) Text(Format.ago(last, model.now), style = style, color = colors.t4, maxLines = 1)
        Text(count(hits), style = style, color = if (hits > 0) colors.t2 else colors.t4, maxLines = 1)
        HitBar(hits, model.topHits)
    }
}

/** From the left. The least is still longer than it is high, and more is always longer. */
@Composable
internal fun HitBar(hits: Long, top: Long, modifier: Modifier = Modifier) {
    val colors = Data.colors
    Box(
        modifier.size(32.dp, 4.dp).clip(CircleShape).background(colors.fill).drawBehind {
            if (hits > 0) {
                val least = 7.dp.toPx()
                val w = least + (size.width - least) * (hits.toFloat() / maxOf(top, 1)).coerceAtMost(1f)
                drawRoundRect(colors.accent.copy(alpha = 0.7f), size = Size(w, size.height), cornerRadius = CornerRadius(size.height / 2))
            }
        },
    )
}

/** Asks what goes: the rule itself, or its effect for a while. */
@Composable
internal fun DeleteRule(model: RulesModel, o: RuleOrigin, deleted: () -> Unit = {}, dismiss: () -> Unit) = ChoiceSheet(
    tr(S.delete_rule, ruleTitle(o, appNames(LocalContext.current))),
    listOfNotNull(
        SheetChoice(tr(S.delete_from_file), SheetChoice.Kind.Danger) { dismiss(); model.remove(o, write = true, done = deleted) }.takeIf { model.writes && model.removable(o) },
        SheetChoice(tr(S.remove_for_hour), SheetChoice.Kind.Plain) { dismiss(); model.remove(o, write = false, done = deleted) }.takeIf { model.store.runs },
    ),
    dismiss = dismiss,
)

// MARK: Looking up

/** The room above the first card, and in it where the searched destination goes. */
@Composable
private fun QuerySlot(model: RulesModel, locate: () -> Unit, page: () -> Unit) = Column {
    Spacer(Modifier.height(8.dp))
    AnimatedVisibility(model.destination != null) {
        FormSection(Modifier.padding(bottom = 18.dp)) { QueryCard(model, locate, page) }
    }
}

/** The rule the searched destination reaches and the outbounds from there, and why. */
@Composable
private fun QueryCard(model: RulesModel, locate: () -> Unit, page: () -> Unit) {
    val colors = Data.colors
    // Gone from the search, it is what it was while the card leaves.
    val shown = remember { arrayOf(model.destination.orEmpty()) }
    model.destination?.let { shown[0] = it }
    val e = model.explanation
    var trace by remember { mutableStateOf(false) }
    val quiet = MaterialTheme.typography.bodySmall
    Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 14.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text(shown[0], style = MaterialTheme.typography.bodyMedium, color = colors.t3, maxLines = 2, overflow = TextOverflow.MiddleEllipsis)
        val error = model.queryError
        when {
            error != null -> ErrorLine(error)
            e == null -> Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                CircularProgressIndicator(Modifier.size(16.dp), strokeWidth = 2.dp)
                Text(tr(S.looking_up), style = MaterialTheme.typography.bodyMedium, color = colors.t3)
            }
            else -> {
                outcome(model.store, e)?.let { Text(it, style = MaterialTheme.typography.titleMedium, color = colors.t1) }
                e.matched?.let { row ->
                    if (row.index != null || e.usedDefault) Row(
                        Modifier.clip(ControlShape).clickable(onClickLabel = tr(S.go_to, row.name), onClick = locate).padding(vertical = 4.dp),
                        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Icon(Icons.Outlined.MyLocation, contentDescription = null, Modifier.size(16.dp), tint = colors.accentText)
                        Text(row.name, style = MaterialTheme.typography.bodyLarge, color = colors.accentText)
                    } else Text(row.name, style = MaterialTheme.typography.bodyLarge, color = colors.t1)
                }
                if (model.verification?.target.equals(model.destination, ignoreCase = true)) VerifyRow(model, model.destination.orEmpty())
                else e.reason?.let { Text(it, style = quiet, color = colors.t3) }
                FlowRow(Modifier.padding(top = 4.dp), horizontalArrangement = Arrangement.spacedBy(10.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                    if (model.needsResolution) QuietButton(model::resolveSearch, enabled = !model.resolving) { Text(Phrase.stage("resolve")) }
                    if (model.writes || model.store.runs) QuietButton({ model.addDestination(); page() }) { Text(tr(S.route_via_more)) }
                    if (e.rows.isNotEmpty()) QuietButton({ trace = true }) { Text(tr(S.decision_steps)) }
                }
            }
        }
    }
    if (trace && e != null) Trace(model, e) { trace = false }
}

/** Every rule tried in order and what became of it. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
private fun Trace(model: RulesModel, e: Explanation, dismiss: () -> Unit) = Sheet(dismiss, color = Data.colors.card) {
    Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(horizontal = PageInset).padding(bottom = 24.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Text(model.destination.orEmpty(), style = MaterialTheme.typography.titleLarge, color = Data.colors.t1)
        Judged(e)
        inSets(model)?.let { Text(it, Modifier.padding(top = 10.dp), style = MaterialTheme.typography.bodySmall, color = Data.colors.t3) }
    }
}

/** Every rule judged on the way, why it matched or not. */
@Composable
internal fun Judged(e: Explanation) {
    val colors = Data.colors
    val small = MaterialTheme.typography.bodySmall
    e.rows.forEach { row ->
        Row(Modifier.fillMaxWidth().padding(top = 6.dp, end = 8.dp), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
            Text(row.index?.let { "${it + 1}" } ?: "–", Modifier.widthIn(min = 20.dp).alignByBaseline(), style = small.tabular, color = colors.t3, textAlign = TextAlign.End)
            Column(Modifier.weight(1f).alignByBaseline()) {
                Text(row.name, style = MaterialTheme.typography.bodyMedium, color = colors.t1)
                Text(row.why, style = small, color = colors.t3)
            }
            val matched = row.result == Explanation.Result.Matched
            Text(
                when (row.result) {
                    Explanation.Result.Matched -> tr(S.matches)
                    Explanation.Result.Missed -> tr(S.no_match)
                    Explanation.Result.Pending -> tr(S.pending)
                    Explanation.Result.Skipped -> tr(S.skip)
                },
                Modifier.alignByBaseline(), style = small, color = if (matched) colors.accentText else colors.t3,
            )
        }
    }
}

internal fun outcome(store: KernelStore, e: Explanation): String? = when (val v = e.verdict) {
    is Explanation.Verdict.Route -> {
        val groups = if (v.chain.lastOrNull() == v.outbound) v.chain.dropLast(1) else v.chain
        (groups + Labels.outbound(v.outbound)).joinToString(" → ")
    }
    is Explanation.Verdict.Reject -> if (v.drop) tr(S.drop) else tr(S.block)
    is Explanation.Verdict.Pending -> if (v.need == "resolve") tr(S.awaiting_dns_lookup) else tr(S.awaiting_domain_detection)
    is Explanation.Verdict.Error -> v.message
    null -> if (e.matched == null) tr(S.inconclusive) else null
}

/** The rule sets that have the destination, by what they have, and those that could not be asked. */
private fun inSets(model: RulesModel): String? {
    val m = model.inSets ?: return null
    val name = Phrase.kind("rule_set")
    val found = m.matches.groupBy { it.name }.toSortedMap().map { (tag, hits) -> tag + Format.parenthesized(hits.joinToString(Format.listSeparator) { h -> "${RuleText.field(h.field)?.label ?: h.field} ${h.value}" }) }
    val failed = m.unavailable.orEmpty().map { it.name + Format.parenthesized(it.reason) }
    return listOfNotNull(
        "$name " + found.joinToString(Format.listSeparator).ifEmpty { tr(S.none_label) },
        failed.takeIf { it.isNotEmpty() }?.let { tr(S.lookup_failed) + it.joinToString(Format.listSeparator) },
    ).joinToString(" · ")
}

/** Where connections go, as the connections page words it: direct green, a refusal orange, a group
 * with the node it has chosen, unless [brief]. */
@Composable
fun RouteWords(store: KernelStore, target: String, reject: Boolean, brief: Boolean = false) {
    val colors = Data.colors
    val role = store.summary.roles[target]
    val (text, tone) = when {
        reject -> target to colors.reject
        role == Catalog.Role.Block -> target to colors.reject
        role == Catalog.Role.Direct -> Labels.outbound(target) to colors.ok
        else -> listOfNotNull(target, store.selected(target).takeIf { !brief }).joinToString(" → ") { shortName(Labels.outbound(it), store.summary.subscriptions) } to colors.t1
    }
    Text(text, style = MaterialTheme.typography.bodyMedium, color = tone, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
}

// MARK: Rule sets

@Composable
private fun RuleSetList(model: RulesModel, list: LazyListState, padding: PaddingValues, locate: () -> Unit, page: () -> Unit) {
    val q = if (model.destination == null) model.search.trim() else ""
    val rows = model.ruleSets.filter { q.isEmpty() || it.name.contains(q, ignoreCase = true) }
    LazyColumn(Modifier.fillMaxSize(), state = list, contentPadding = PaddingValues(start = RuleMargin, end = RuleMargin, top = padding.calculateTopPadding(), bottom = padding.calculateBottomPadding() + 16.dp)) {
        item(key = QUERY, contentType = QUERY) { QuerySlot(model, locate, page) }
        if (model.ruleSets.isEmpty()) item(key = "empty") {
            Box(Modifier.fillMaxWidth().padding(top = 48.dp), contentAlignment = Alignment.Center) { Text(tr(S.no_rule_sets), style = MaterialTheme.typography.titleMedium, color = Data.colors.t2) }
        } else if (rows.isEmpty()) item(key = "none") { Nothing(tr(S.no_matching_rule_sets)) { model.search("") } }
        items(rows, key = { "set:${it.name}" }) { r ->
            Card(first = r === rows.first(), last = r === rows.last(), matched = false, Modifier.animateItem(placementSpec = MakingRoom), line = 16.dp) { RuleSetRow(model, r) { model.editSet(r.name); page() } }
        }
    }
}

/** A rule set: its name, what it is, and how long ago it was updated or why it was not. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun RuleSetRow(model: RulesModel, r: RuleSetStatus, edit: () -> Unit) {
    val colors = Data.colors
    val context = LocalContext.current
    val v = RuleSetText.view(r, model.now, model.store.ruleSetFailures[r.name])
    val failed = v.tone == RuleSetText.Tone.Danger
    val large = LocalDensity.current.fontScale > 1.2f
    var menu by remember { mutableStateOf(false) }
    val small = MaterialTheme.typography.bodySmall.tabular
    // Nothing is downloaded for a configuration that is not in use.
    val state: @Composable () -> Unit = {
        if (model.store.runs) {
            if (r.name in model.updating) CircularProgressIndicator(Modifier.size(18.dp), strokeWidth = 2.dp)
            else Text(if (failed) v.short else RuleSetText.updated(r, model.now), style = small, color = if (failed) colors.danger else colors.t3, maxLines = 2)
        }
    }
    Row(
        Modifier.fillMaxWidth().combinedClickable(onLongClick = { menu = true }, onClick = edit).heightIn(min = 62.dp).padding(horizontal = 16.dp, vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Text(r.name, style = MaterialTheme.typography.bodyLarge, color = colors.t1, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
            Text(RuleSetText.line(r), style = small, color = colors.t3, maxLines = if (large) 2 else 1, overflow = TextOverflow.Ellipsis)
            if (large) state()
        }
        if (!large) Box(Modifier.widthIn(max = 180.dp)) { state() }
    }
    Menu(expanded = menu, onDismissRequest = { menu = false }, offset = RowMenuOffset) {
        if (r.type == RuleSetType.Remote && model.store.runs) MenuItem(tr(S.update_now), Icons.Outlined.Refresh, enabled = r.name !in model.updating) { menu = false; model.update(listOf(r.name)) }
        MenuItem(tr(S.copy_source), Icons.Outlined.ContentCopy) { menu = false; copy(context, r.name, r.source) }
        r.error?.let { e -> MenuItem(tr(S.copy_error), Icons.Outlined.ContentCopy) { menu = false; copy(context, r.name, "${r.name}: $e") } }
    }
}
