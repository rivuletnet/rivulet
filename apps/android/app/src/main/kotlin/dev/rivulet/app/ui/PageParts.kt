package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.RowScope
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.Login
import androidx.compose.material.icons.outlined.Apps
import androidx.compose.material.icons.outlined.Cancel
import androidx.compose.material.icons.outlined.CellTower
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material.icons.outlined.ErrorOutline
import androidx.compose.material.icons.outlined.Lan
import androidx.compose.material.icons.outlined.NorthEast
import androidx.compose.material.icons.outlined.Search
import androidx.compose.material.icons.outlined.SettingsEthernet
import androidx.compose.material.icons.outlined.Smartphone
import androidx.compose.material.icons.outlined.Wifi
import androidx.compose.material.icons.rounded.Block
import androidx.compose.material.icons.rounded.Cancel
import androidx.compose.material.icons.rounded.Warning
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.compositionLocalOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.layout.AlignmentLine
import androidx.compose.ui.layout.FirstBaseline
import androidx.compose.ui.layout.Layout
import androidx.compose.ui.layout.Placeable
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.res.vectorResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.clearAndSetSemantics
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.Constraints
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.repeatOnLifecycle
import dev.rivulet.app.R
import dev.rivulet.app.logic.HostReach
import dev.rivulet.app.logic.LinkKey
import dev.rivulet.app.logic.LinkPoint
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.ProblemTone
import dev.rivulet.app.logic.Reroute
import dev.rivulet.app.logic.own
import dev.rivulet.app.logic.said
import dev.rivulet.app.logic.tone
import dev.rivulet.app.model.AppIdentities
import dev.rivulet.control.ConclusionObjectKind
import dev.rivulet.control.FlowOriginKind
import dev.rivulet.control.InsightCondition
import dev.rivulet.control.InsightProblem
import dev.rivulet.control.InsightProblemKind
import dev.rivulet.control.NetworkKind
import kotlinx.coroutines.delay

// The parts the insight's pages are made of: rows without cards, a thin line under each.

/** The side inset of the insight's pages. */
internal val PageInset = 20.dp

/** How wide a page is read at most. */
private val PageWidth = 820.dp

private val LocalInset = compositionLocalOf { PageInset }

/** A page of rows as wide as it reads well; each row brings its own inset ([inset]), so that it
 * shades to the sides while pressed. */
@Composable
internal fun ReadingPage(padding: PaddingValues, state: LazyListState = rememberLazyListState(), top: Dp = 10.dp, content: LazyListScope.() -> Unit) {
    BoxWithConstraints(Modifier.fillMaxSize()) {
        CompositionLocalProvider(LocalInset provides maxOf(PageInset, (maxWidth - PageWidth) / 2)) {
            LazyColumn(
                Modifier.fillMaxSize(), state,
                contentPadding = PaddingValues(top = padding.calculateTopPadding() + top, bottom = padding.calculateBottomPadding() + 24.dp), content = content,
            )
        }
    }
}

@Composable
internal fun Modifier.inset(): Modifier = padding(horizontal = LocalInset.current)

/** Text so large that what stands beside something goes under it. */
internal val veryLarge: Boolean @Composable get() = LocalDensity.current.fontScale > 1.35f

/** How often a page looks again where only its days and hours could change. */
internal const val MINUTE = 60_000L

/** Runs [block] while the app is on the screen: anew each time it is back, so that what it reads is
 * of then and not of when it was left. */
@Composable
internal fun WhileShown(vararg keys: Any?, block: suspend () -> Unit) {
    val lifecycle = LocalLifecycleOwner.current.lifecycle
    LaunchedEffect(lifecycle, *keys) { lifecycle.repeatOnLifecycle(Lifecycle.State.STARTED) { block() } }
}

/** Does [what] now and [every] so often. */
internal suspend inline fun again(every: Long, what: () -> Unit): Nothing {
    while (true) {
        what()
        delay(every)
    }
}

/** The current time, read again [every] so often. */
@Composable
internal fun rememberNow(every: Long = 1_000): Long {
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(every) {
        while (true) {
            delay(every)
            now = System.currentTimeMillis()
        }
    }
    return now
}

/** A row of a page without cards: a thin line under what it says. */
@Composable
internal fun Modifier.partRow(line: Dp = 0.dp, last: Boolean = false): Modifier {
    if (last) return this
    val color = Data.colors.line
    return drawBehind { drawRect(color, Offset(line.toPx(), size.height - 1f), Size(size.width - line.toPx(), 1f)) }
}

/** A full-width row that opens something. */
@Composable
internal fun PartLine(open: (() -> Unit)?, line: Dp = 0.dp, last: Boolean = false, height: Dp = 48.dp, label: String? = null, content: @Composable RowScope.() -> Unit) {
    Box((if (open == null) Modifier else Modifier.clickable(onClickLabel = label, role = Role.Button, onClick = open)).inset()) {
        Row(
            Modifier.fillMaxWidth().partRow(line, last).heightIn(min = height).padding(vertical = 8.dp),
            horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically, content = content,
        )
    }
}

/** A part's name, and the way to all of it. */
@Composable
internal fun PartTitle(title: String, modifier: Modifier = Modifier, more: String? = null, open: () -> Unit = {}) {
    Row(modifier.fillMaxWidth().heightIn(min = 44.dp), verticalAlignment = Alignment.CenterVertically) {
        Text(
            title, Modifier.weight(1f).semantics { heading() }, style = MaterialTheme.typography.titleMedium.copy(fontWeight = FontWeight.SemiBold),
            color = Data.colors.t1, maxLines = 2, overflow = TextOverflow.Ellipsis,
        )
        if (more != null) Row(
            Modifier.clip(CircleShape).clickable(onClickLabel = title, role = Role.Button, onClick = open).heightIn(min = 44.dp).padding(start = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Text(more, style = MaterialTheme.typography.bodyMedium.tabular, color = Data.colors.t3, maxLines = 1)
            Chevron()
        }
    }
}

/** In place of a part's rows. */
@Composable
internal fun PartEmpty(text: String) = Box(Modifier.inset().heightIn(min = 44.dp), contentAlignment = Alignment.CenterStart) {
    Text(text, style = MaterialTheme.typography.bodyMedium, color = Data.colors.t3)
}

/** Its icon, its name in full and what is said of it. */
@Composable
internal fun PageHead(title: String, icon: @Composable () -> Unit, note: @Composable () -> Unit) {
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(14.dp), verticalAlignment = Alignment.CenterVertically) {
        icon()
        Column(verticalArrangement = Arrangement.spacedBy(3.dp)) {
            Text(
                title, Modifier.semantics { heading() }, style = MaterialTheme.typography.titleLarge.copy(fontWeight = FontWeight.SemiBold),
                color = Data.colors.t1, maxLines = 3, overflow = TextOverflow.Ellipsis,
            )
            note()
        }
    }
}

/** A name with what belongs to it at the end of the line, or under it where the text is very large. */
@Composable
internal fun SideBySide(modifier: Modifier = Modifier, name: @Composable RowScope.() -> Unit, value: @Composable () -> Unit) {
    if (veryLarge) {
        Column(modifier, verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically, content = name)
            value()
        }
    } else {
        Row(modifier, horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
            Row(Modifier.weight(1f), horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically, content = name)
            value()
        }
    }
}

/** A row's name: on one line, on two where the text is very large. */
@Composable
internal fun RowScope.RowName(text: String, modifier: Modifier = Modifier, strong: Boolean = false) = Text(
    text, modifier.weight(1f, fill = false), style = MaterialTheme.typography.bodyLarge, fontWeight = if (strong) FontWeight.SemiBold else FontWeight.Normal,
    color = Data.colors.t1, maxLines = if (veryLarge) 2 else 1, overflow = if (veryLarge) TextOverflow.Ellipsis else TextOverflow.MiddleEllipsis,
)

/** Texts on one baseline: a line with Chinese in it is taller than one without. */
internal class TextLine(texts: List<Placeable>) {
    private fun base(text: Placeable) = text[FirstBaseline].takeIf { it != AlignmentLine.Unspecified } ?: 0

    private val top = texts.maxOfOrNull(::base) ?: 0
    val height = texts.maxOfOrNull { y(it) + it.height } ?: 0

    fun y(text: Placeable): Int = top - base(text)
}

/** Names with what is known under each: the names in a column of their own, or above their values
 * where the text is very large. */
@Composable
internal fun FactGrid(rows: List<Pair<String, @Composable () -> Unit>>, modifier: Modifier = Modifier) {
    val style = MaterialTheme.typography.bodyMedium.tabular
    val stacked = veryLarge
    Layout(
        contents = listOf(
            { rows.forEach { (name, _) -> Text(name, style = style, color = Data.colors.t3, maxLines = 1, overflow = TextOverflow.MiddleEllipsis) } },
            { rows.forEach { (_, value) -> Box { value() } } },
        ),
        modifier,
    ) { (names, values), constraints ->
        val loose = Constraints(maxWidth = constraints.maxWidth)
        val left = names.map { it.measure(if (stacked) loose else Constraints(maxWidth = minOf(150.dp.roundToPx(), constraints.maxWidth / 2))) }
        val column = if (stacked) 0 else (left.maxOfOrNull { it.width } ?: 0) + 20.dp.roundToPx()
        val right = values.map { it.measure(Constraints(maxWidth = (constraints.maxWidth - column).coerceAtLeast(0))) }
        val gap = 9.dp.roundToPx()
        val lines = left.indices.map { TextLine(listOf(left[it], right[it])) }
        val heights = left.indices.map { if (stacked) left[it].height + 2.dp.roundToPx() + right[it].height else lines[it].height }
        layout(constraints.maxWidth, heights.sum() + gap * (heights.size - 1).coerceAtLeast(0)) {
            var y = 0
            left.indices.forEach { i ->
                left[i].placeRelative(0, if (stacked) y else y + lines[i].y(left[i]))
                right[i].placeRelative(column, if (stacked) y + heights[i] - right[i].height else y + lines[i].y(right[i]))
                y += heights[i] + gap
            }
        }
    }
}

/** `↓ 1.2 GB`. */
@Composable
internal fun Moved(up: Boolean, text: String, modifier: Modifier = Modifier, style: TextStyle = MaterialTheme.typography.bodyMedium, plain: Boolean = false) {
    val colors = Data.colors
    val tint = if (up) colors.upText else colors.downText
    val said = (if (up) Phrase.upload else Phrase.download) + " " + text
    Text(
        buildAnnotatedString {
            withStyle(SpanStyle(color = tint)) { append(if (up) "↑" else "↓") }
            append("\u00a0" + text.replace(' ', '\u00a0'))
        },
        modifier.semantics { contentDescription = said }, style = style.tabular, color = if (plain) colors.t1 else tint, maxLines = 1,
    )
}

/** A name short enough for a button, cut in its middle. */
internal fun fitting(name: String, room: Int = 16): String {
    fun wide(c: Char) = if (c.code > 0x2E7F) 2 else 1
    if (name.sumOf(::wide) <= room) return name
    fun take(text: String, room: Int): String {
        var left = room
        return text.takeWhile { c -> left -= wide(c); left >= 0 }
    }
    return take(name, room / 2) + "…" + take(name.reversed(), room - room / 2 - 1).reversed()
}

// MARK: Icons and marks

private object Marks {
    val Failed = Icons.Rounded.Cancel
    val Unreached = Icons.Outlined.Cancel
    val Slow = Icons.Rounded.Warning
    val Switched = ObjectIcons.Group
    val None = Icons.Rounded.Block
    val Device = Icons.Outlined.Smartphone
}

/** A network's kind as an icon. */
internal fun networkIcon(kind: NetworkKind?): ImageVector = when (kind) {
    NetworkKind.Cellular -> Icons.Outlined.CellTower
    NetworkKind.Wired -> Icons.Outlined.SettingsEthernet
    NetworkKind.Wifi -> Icons.Outlined.Wifi
    else -> UnknownNetwork
}

/** A network of which no more is known. */
internal val UnknownNetwork = Icons.Outlined.Lan

/** The size of an icon on a row. */
internal val RowIconSize = 28.dp

/** An installed app's own icon, a site's; a symbol for what has none. */
@Composable
internal fun LinkIdentity(point: LinkPoint, size: Dp) {
    val key = point.id
    when (key.axis) {
        LinkKey.Axis.Source -> {
            val icon = AppIdentities.icon(key.name.takeIf { key.kind == FlowOriginKind.App.raw })
            if (icon != null) Image(icon, contentDescription = null, filterQuality = FilterQuality.High, modifier = Modifier.size(size))
            else if (key.own) Glyph(ImageVector.vectorResource(R.drawable.ic_stat_rivulet), size)
            else SiteIcon(null, point.title, size)
        }
        LinkKey.Axis.Site, LinkKey.Axis.Host -> SiteIcon(key.name.takeIf { '.' in it && !Reroute.isIP(it) }, point.title, size)
        else -> Glyph(if (key.axis == LinkKey.Axis.Exit && point.title == Phrase.direct) Icons.Outlined.NorthEast else axisIcon(key.axis), size)
    }
}

/** A symbol on a plate as large as the icons. */
@Composable
internal fun Glyph(icon: ImageVector, size: Dp) {
    Box(Modifier.size(size).clip(RoundedCornerShape(size * 0.24f)).background(Data.colors.accent.copy(alpha = 0.18f)), contentAlignment = Alignment.Center) {
        Icon(icon, contentDescription = null, Modifier.size(size * 0.56f), tint = Data.colors.accentText)
    }
}

internal fun axisIcon(axis: LinkKey.Axis): ImageVector = when (axis) {
    LinkKey.Axis.Source -> Icons.Outlined.Apps
    LinkKey.Axis.Inlet -> Icons.AutoMirrored.Outlined.Login
    LinkKey.Axis.Rule -> ObjectIcons.Rule
    LinkKey.Axis.Group -> ObjectIcons.Group
    LinkKey.Axis.Exit -> ObjectIcons.Node
    LinkKey.Axis.Host, LinkKey.Axis.Site -> ObjectIcons.Site
    LinkKey.Axis.Network -> networkIcon(null)
    LinkKey.Axis.FailureStage -> Icons.Outlined.ErrorOutline
}

@Composable
internal fun ProblemIcon(problem: InsightProblem, network: NetworkKind?, size: Dp) {
    val site = problem.site
    if (site != null) return LinkIdentity(LinkPoint.site(site), size)
    Glyph(
        objectIcon(problem.`object`.kind, network), size,
    )
}

/** What the kernel tells something about. */
internal fun objectIcon(kind: ConclusionObjectKind, network: NetworkKind?): ImageVector = when (kind) {
    ConclusionObjectKind.Node -> ObjectIcons.Node
    ConclusionObjectKind.Network -> networkIcon(network)
    ConclusionObjectKind.Group -> ObjectIcons.Group
    ConclusionObjectKind.Device -> Marks.Device
    ConclusionObjectKind.Subscription -> ObjectIcons.Subscription
    ConclusionObjectKind.RuleSet -> ObjectIcons.RuleSet
    else -> ObjectIcons.Site
}

/** What kind of problem it is, in the colour of how much it matters. */
@Composable
internal fun ProblemMark(problem: InsightProblem, size: Dp = 18.dp) = Icon(
    when (problem.kind) {
        InsightProblemKind.Failing -> Marks.Failed
        InsightProblemKind.Switched -> Marks.Switched
        InsightProblemKind.CaptivePortal -> Icons.AutoMirrored.Outlined.Login
        else -> if (problem.tone == ProblemTone.Note) Marks.None else Marks.Slow
    },
    contentDescription = null, Modifier.size(size), tint = Data.colors.of(problem.tone),
)

internal fun Palette.of(tone: ProblemTone): Color = when (tone) {
    ProblemTone.Slow -> reject
    ProblemTone.Failing -> danger
    ProblemTone.Note -> t3
}

internal fun Palette.of(condition: InsightCondition): Color = if (condition == InsightCondition.Failing) danger else reject

/** How a site or an outbound is doing now, in a list. */
@Composable
internal fun ConditionMark(condition: InsightCondition, axis: LinkKey.Axis) = ConditionMark(condition, condition.said(axis))

@Composable
internal fun ConditionMark(condition: InsightCondition, words: String) = Icon(
    if (condition == InsightCondition.Failing) Marks.Failed else Marks.Slow, contentDescription = words,
    Modifier.size(15.dp), tint = Data.colors.of(condition),
)

/** How many hosts of something in a list are in trouble, where no listed problem marks it. */
@Composable
internal fun TroubledMark(hosts: List<HostReach.Trouble>) = Row(
    Modifier.clearAndSetSemantics { contentDescription = HostReach.words(hosts).orEmpty() }, horizontalArrangement = Arrangement.spacedBy(3.dp), verticalAlignment = Alignment.CenterVertically,
) {
    Icon(Marks.Unreached, contentDescription = null, Modifier.size(14.dp), tint = Data.colors.t3)
    Text("${hosts.size}", style = MaterialTheme.typography.bodyMedium.tabular, color = Data.colors.t3, maxLines = 1)
}

/** A search field, filled as the segments beside it are. */
@Composable
internal fun FindField(value: String, modifier: Modifier = Modifier, prompt: String = tr(S.search), focused: Boolean = false, submit: () -> Unit = {}, change: (String) -> Unit) {
    val colors = Data.colors
    val focus = LocalFocusManager.current
    val style = MaterialTheme.typography.bodyMedium.copy(color = colors.t1)
    val requester = remember { FocusRequester() }
    if (focused) LaunchedEffect(Unit) { requester.requestFocus() }
    Row(
        modifier.fillMaxWidth().heightIn(min = 40.dp).clip(CircleShape).background(colors.fill).padding(start = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(Icons.Outlined.Search, contentDescription = null, tint = colors.t4, modifier = Modifier.size(18.dp))
        Box(Modifier.weight(1f).padding(horizontal = 8.dp), contentAlignment = Alignment.CenterStart) {
            if (value.isEmpty()) Text(prompt, style = style, color = colors.t4, maxLines = 1, overflow = TextOverflow.Ellipsis)
            BasicTextField(
                value, change, singleLine = true, textStyle = style, cursorBrush = SolidColor(colors.accent),
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Search),
                keyboardActions = KeyboardActions(onSearch = { focus.clearFocus(); submit() }),
                modifier = Modifier.fillMaxWidth().focusRequester(requester),
            )
        }
        if (value.isNotEmpty()) {
            Box(Modifier.size(40.dp).clickable(role = Role.Button) { change("") }, contentAlignment = Alignment.Center) {
                Icon(Icons.Outlined.Close, contentDescription = tr(S.clear_search), tint = colors.t4, modifier = Modifier.size(18.dp))
            }
        }
    }
}
