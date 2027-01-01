package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import android.content.Intent
import android.net.Uri
import android.provider.Settings
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.ExpandMore
import androidx.compose.material.icons.outlined.UnfoldMore
import androidx.compose.material.icons.rounded.Check
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.selected
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.rivulet.app.logic.Duration
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.Labels
import dev.rivulet.app.logic.RuleDraft
import dev.rivulet.app.logic.RuleNetwork
import dev.rivulet.app.logic.RuleOps
import dev.rivulet.app.logic.RuleText
import dev.rivulet.app.logic.label
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.RulesModel
import dev.rivulet.app.model.WifiNameAccess
import dev.rivulet.app.model.dirty
import dev.rivulet.app.model.saving
import dev.rivulet.control.NetworkKind
import dev.rivulet.control.RouteChange

// The parts of a rule's page and of the one a rule is added on: the rows of the nodes' editor.

/** Changes the draft, except while it is on its way to the kernel. */
internal fun RulesModel.write(change: (RuleDraft) -> RuleDraft) {
    if (!saving) updateDraft(change)
}

/** Whether words are too large to stand beside each other. */
@Composable
internal fun stacks(): Boolean = LocalDensity.current.fontScale > 1.4f

/** A label and what stands across from it; in large type under it. */
@Composable
internal fun PairRow(label: String, onClick: (() -> Unit)? = null, value: @Composable () -> Unit) = PairRow({ Text(label, style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1) }, onClick, value)

@Composable
internal fun PairRow(label: @Composable () -> Unit, onClick: (() -> Unit)? = null, value: @Composable () -> Unit) = FormRow(onClick = onClick) {
    if (stacks()) Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        label()
        Box(Modifier.fillMaxWidth(), contentAlignment = Alignment.CenterEnd) { value() }
    } else {
        label()
        Box(Modifier.weight(1f), contentAlignment = Alignment.CenterEnd) { value() }
    }
}

/** What is chosen, with the marks of a menu. On one line only it is the middle that has no room:
 * how a place begins and ends says which it is. */
@Composable
internal fun Chosen(text: String, color: Color = Data.colors.t1, lines: Int = 2) = Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(4.dp)) {
    Text(text, Modifier.weight(1f, fill = false), style = MaterialTheme.typography.bodyLarge, color = color, textAlign = TextAlign.End, maxLines = lines, overflow = shortened(lines))
    Icon(Icons.Outlined.UnfoldMore, contentDescription = null, tint = Data.colors.t3, modifier = Modifier.size(16.dp))
}

private fun shortened(lines: Int) = if (lines == 1) TextOverflow.MiddleEllipsis else TextOverflow.Ellipsis

/** A quiet figure. */
@Composable
internal fun Figure(text: String, color: Color = Data.colors.t3) = Text(text, style = MaterialTheme.typography.bodyLarge.tabular, color = color, textAlign = TextAlign.End, maxLines = 2, overflow = TextOverflow.Ellipsis)

/** Text to type across from its label. */
@Composable
internal fun Entry(label: String, text: String, prompt: String, many: Boolean = false, keyboard: KeyboardType = KeyboardType.Text, change: (String) -> Unit) = PairRow(label) {
    InlineText(text, prompt, Modifier.fillMaxWidth(), lines = if (many) 1 else null, keyboard = plain(keyboard), label = label, onChange = change)
}

private fun plain(type: KeyboardType) = KeyboardOptions(KeyboardCapitalization.None, autoCorrectEnabled = false, keyboardType = type)

/** One of a menu's choices, marked when it is taken. */
@Composable
internal fun PickItem(title: String, on: Boolean, detail: String? = null, lines: Int = Int.MAX_VALUE, pick: () -> Unit) = DropdownMenuItem(
    // Over two lines the detail stays in its own column.
    text = { if (detail == null) Text(title, maxLines = lines, overflow = shortened(lines)) else Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) { Text(title); Text(detail, color = Data.colors.t3) } }, modifier = Modifier.semantics { selected = on },
    trailingIcon = { if (on) Icon(Icons.Rounded.Check, contentDescription = null, tint = Data.colors.accentText, modifier = Modifier.size(20.dp)) }, onClick = pick,
)

/** A row whose value is one of [options], from a menu, with its [detail]; a null one draws a line.
 * With [oneLine] none is ever broken, see [Chosen]. */
@Composable
internal fun PickRow(label: String, shown: String, options: List<Pair<String, String>?>, selected: String?, detail: (String) -> String? = { null }, oneLine: Boolean = false, pick: (String) -> Unit) {
    var open by remember { mutableStateOf(false) }
    Box {
        PairRow(label, { open = true }) { Chosen(shown, lines = if (oneLine) 1 else 2) }
        Box(Modifier.align(Alignment.TopEnd)) {
            Menu(expanded = open, onDismissRequest = { open = false }) {
                options.forEach { o -> if (o == null) Hairline() else PickItem(o.second, o.first == selected, detail(o.first), if (oneLine) 1 else Int.MAX_VALUE) { open = false; pick(o.first) } }
            }
        }
    }
}

/** Its name and what is written beside it; only the file has comments. */
@Composable
internal fun RuleWords(model: RulesModel, d: RuleDraft, commented: Boolean, writes: Boolean = true) {
    Entry(tr(S.name_label), d.name, tr(S.none_label)) { t -> model.write { it.copy(name = t) } }
    if (!commented) return
    FormDivider()
    if (writes) Entry(tr(S.comment), d.comment, RuleText.ui("add_note"), many = true) { t -> model.write { it.copy(comment = t) } }
    else PairRow(tr(S.comment)) { Text(d.comment, style = MaterialTheme.typography.bodyLarge, color = Data.colors.t3, textAlign = TextAlign.End) }
}

/** The conditions, one a row, and whether all of them or any one is asked for. */
@Composable
internal fun RuleConditions(model: RulesModel, d: RuleDraft, pickApps: (Long) -> Unit) = Column {
    FormHeader(tr(S.conditions), small = true)
    FormSection {
        if (d.rows.size > 1 && d.extra.isEmpty()) {
            FormRow { Segments(listOf(false, true), d.either, { if (it) tr(S.match_any) else tr(S.match_all) }, Modifier.fillMaxWidth()) { on -> model.write { it.copy(either = on) } } }
            FormDivider()
        }
        if (d.rows.isEmpty() && d.extra.isEmpty()) {
            FormRow { Text(tr(S.all_connections), style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1) }
            FormDivider()
        }
        d.rows.forEach { row ->
            Condition(model, row, { pickApps(row.id) }) { change -> model.write { it.copy(rows = it.rows.mapNotNull { r -> if (r.id == row.id) change(r) else r }) } }
            FormDivider()
        }
        d.extra.keys.sorted().forEach { key ->
            // Kept as it is; changed in the configuration's text.
            FormRow { Text(RuleText.combo(key, d.extra[key]), style = MaterialTheme.typography.bodyLarge, color = Data.colors.t3) }
            FormDivider()
        }
        var open by remember { mutableStateOf(false) }
        Box {
            FormRow(onClick = { open = true }) { MenuLabel(tr(S.add_condition), Data.colors.accentText) }
            Menu(expanded = open, onDismissRequest = { open = false }) {
                RuleText.fields.forEach { f ->
                    MenuItem(f.label) { open = false; model.write { it.copy(rows = it.rows + RuleDraft.Row(field = "").becoming(f.key, model.store.info?.network?.let(RuleNetwork::of))) } }
                }
            }
        }
    }
}

@Composable
private fun MenuLabel(text: String, color: Color = Data.colors.t1) = Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(2.dp)) {
    Text(text, style = MaterialTheme.typography.bodyLarge, color = color)
    Icon(Icons.Outlined.ExpandMore, contentDescription = null, tint = Data.colors.t4, modifier = Modifier.size(16.dp))
}

/** A condition: what it asks for, whose menu says whether that must not hold and takes it out, and
 * the values. [change] to null takes it out. */
@Composable
private fun Condition(model: RulesModel, row: RuleDraft.Row, pickApps: () -> Unit, change: ((RuleDraft.Row) -> RuleDraft.Row?) -> Unit) {
    val store = model.store
    val field = RuleText.field(row.field)
    val label = field?.label ?: row.field
    val ask = rememberWifiNameAsk(store)
    var naming by remember { mutableStateOf(false) }
    var picking by remember { mutableStateOf(false) }
    val listed = listed(model, row.field)
    val apps = row.field == "package_name"
    PairRow(
        label = {
            Box {
                Box(Modifier.clickable { naming = true }.semantics { contentDescription = tr(S.condition, label) }) { MenuLabel(label + if (row.negate) tr(S.not) else "") }
                Menu(expanded = naming, onDismissRequest = { naming = false }) {
                    // What is done to the condition would be out of sight under all it can ask for.
                    PickItem(tr(S.not_label), row.negate) { naming = false; change { it.copy(negate = !it.negate) } }
                    MenuItem(tr(S.remove_condition)) { naming = false; change { null } }
                    Hairline()
                    RuleText.fields.forEach { f ->
                        PickItem(f.label, f.key == row.field) {
                            naming = false
                            if (f.key == "wifi_ssid" && f.key != row.field) store.wifiNames?.offer?.takeIf { it == WifiNameAccess.Offer.Ask }?.let(ask)
                            change { it.becoming(f.key, store.info?.network?.let(RuleNetwork::of)) }
                        }
                    }
                }
            }
        },
        onClick = if (apps) pickApps else if (listed != null) ({ picking = true }) else null,
    ) {
        when {
            apps -> {
                val name = appNames(LocalContext.current)
                Chosen(row.values.joinToString(Format.listSeparator, transform = name).ifEmpty { tr(S.choose_one) })
            }
            listed != null -> Box {
                fun shown(v: String) = if (field?.kind == RuleText.Kind.Bool) if (v == "false") tr(S.no) else tr(S.yes) else RuleText.shown(row.field, v)
                Chosen(row.values.joinToString(Format.listSeparator, transform = ::shown).ifEmpty { tr(S.choose_one) })
                Menu(expanded = picking, onDismissRequest = { picking = false }) {
                    // What is written and there no more stays to be taken out.
                    val all = listed + row.values.filter { it !in listed }
                    all.forEach { v ->
                        PickItem(shown(v), v in row.values) {
                            if (field?.kind == RuleText.Kind.Bool) {
                                picking = false
                                change { it.copy(text = v) }
                            } else change { r -> r.copy(text = all.filter { (it in r.values) != (it == v) }.joinToString(if (row.field in RuleDraft.LINES) "\n" else ", ")) }
                        }
                    }
                }
            }
            else -> {
                val lines = row.field in RuleDraft.LINES
                InlineText(
                    if (lines) row.text else row.text.replace(", ", Format.listSeparator), placeholder(row.field), Modifier.fillMaxWidth(), lines = 1, label = label,
                    keyboard = plain(if (field?.kind == RuleText.Kind.Port) KeyboardType.Text else if (row.field.startsWith("domain")) KeyboardType.Uri else KeyboardType.Text),
                ) { t -> change { it.copy(text = if (lines) t else t.replace("、", ", ")) } }
            }
        }
    }
    if (row.field == "network_type" || row.field == "wifi_ssid") NetworkNow(store, row, ask) { name -> change { it.adding(name) } }
}

/** What the values of a field are picked from, when they are not typed. */
private fun listed(model: RulesModel, field: String): List<String>? = when (field) {
    "protocol" -> RuleText.protocols
    "network" -> RuleText.networks
    "network_type" -> RuleNetwork.kinds.map { it.first }
    "rule_set" -> model.ruleSets.map { it.name }
    "inbound" -> model.store.info?.listeners.orEmpty().map { it.name }
    "mode" -> model.store.modes
    else -> if (RuleText.field(field)?.kind == RuleText.Kind.Bool) listOf("true", "false") else emptyList()
}.takeIf { it.isNotEmpty() }

private fun placeholder(field: String) = when (field) {
    "process_name" -> "curl"
    "process_path" -> "/usr/bin/curl"
    "domain_suffix" -> "example.com"
    "domain" -> "www.example.com"
    "domain_keyword" -> "example"
    "domain_wildcard" -> "*.example.com"
    "domain_regex" -> "^api\\."
    "ip_cidr" -> "10.0.0.0/8"
    "port" -> "443"
    "port_range" -> "8000:9000"
    "source_ip_cidr" -> "192.168.1.0/24"
    "source_port" -> "53"
    "source_port_range" -> ":1024"
    "auth_user" -> "alice"
    "wifi_ssid" -> "Home"
    else -> ""
}

/** The network the device is on, as the condition sees it: taking its name, or that the condition
 * cannot be decided now and what would change that. */
@Composable
private fun NetworkNow(store: KernelStore, row: RuleDraft.Row, ask: (WifiNameAccess.Offer) -> Unit, take: (String) -> Unit) {
    val network = store.info?.network
    val lacking = RuleNetwork.lacking(row.field, network)
    val name = network?.wifiName?.takeIf { row.field == "wifi_ssid" && network.kind == NetworkKind.Wifi && it !in row.values }
    if (lacking == null && name == null) return
    val context = LocalContext.current
    Row(Modifier.fillMaxWidth().padding(start = FormInset, end = 8.dp).heightIn(min = 40.dp), verticalAlignment = Alignment.CenterVertically) {
        Text(lacking?.text.orEmpty(), Modifier.weight(1f), style = MaterialTheme.typography.bodySmall, color = Data.colors.reject, maxLines = 2, overflow = TextOverflow.Ellipsis)
        val access = store.wifiNames
        val offer = access?.offer
        when {
            name != null -> TextButton(onClick = { take(name) }) { Text(tr(S.use_current_wi_fi)) }
            lacking != RuleNetwork.Lacking.WifiName -> Unit
            offer == WifiNameAccess.Offer.Ask -> TextButton(onClick = { ask(offer) }) { Text(tr(S.allow_location)) }
            offer == WifiNameAccess.Offer.TurnOnLocation -> TextButton(onClick = { ask(offer) }) { Text(tr(S.turn_on_location)) }
            access?.refused == true -> TextButton(onClick = {
                context.startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.fromParts("package", context.packageName, null)))
            }) { Text(tr(S.system_settings)) }
        }
    }
}

private const val REJECT = "\u0000reject"
private const val DROP = "\u0000drop"

/** Where the rule sends connections: groups, no proxy, refusing, single nodes. */
@Composable
internal fun RouteRow(model: RulesModel, d: RuleDraft) {
    var open by remember { mutableStateOf(false) }
    val now = if (d.action == RuleDraft.Action.Reject) if (d.drop) DROP else REJECT else d.outbound
    fun label(tag: String) = when (tag) {
        REJECT -> tr(S.block)
        DROP -> tr(S.drop)
        else -> Labels.outbound(tag)
    }
    PairRow(tr(S.route), { open = true }) { Chosen(if (now.isEmpty()) tr(S.choose_one) else shortName(label(now), model.store.summary.subscriptions)) }
    if (!open) return
    // One that refuses is 拦截 itself.
    val choices = model.exits.map { (part, tags) ->
        if (part != RulesModel.OTHERS) part to tags
        else part to tags.partition { model.store.summary.roles[it] == dev.rivulet.app.logic.Catalog.Role.Direct }.let { (direct, rest) ->
            direct + REJECT + DROP + rest.filter { model.store.summary.roles[it] != dev.rivulet.app.logic.Catalog.Role.Block }
        }
    }
    ExitSheet(model.store, tr(S.route), choices, now, { open = false }, ::label, whole = true) { way ->
        model.write {
            when (way) {
                // Rejecting has no outbound. Picking the original action again should clear the edit.
                REJECT, DROP -> it.copy(
                    action = RuleDraft.Action.Reject, drop = way == DROP,
                    outbound = model.original?.takeIf { o -> o.action == RuleDraft.Action.Reject }?.outbound ?: it.outbound,
                )
                else -> it.copy(action = RuleDraft.Action.Route, outbound = way, drop = false)
            }
        }
    }
}

/** What is seldom changed, folded away. */
@Composable
internal fun RuleMore(content: @Composable ColumnScope.() -> Unit) = FormSection {
    var open by rememberSaveable { mutableStateOf(false) }
    DisclosureRow(tr(S.more_settings), open) { open = !open }
    AnimatedVisibility(open) { Column { content() } }
}

@Composable
internal fun RuleSwitch(label: String, on: Boolean, set: (Boolean) -> Unit) {
    FormDivider()
    ToggleRow(label, on, set)
}

/** How long a temporary rule is to stay. */
@Composable
internal fun RuleLasts(model: RulesModel, d: RuleDraft, until: Long?, keeps: Boolean) {
    val asIs = until?.let { tr(S.expiry_time, Format.until(it, model.now)) } ?: tr(S.never_expires)
    fun title(d: Duration) = tr(S.from_now, d.label)
    val now = d.lasts
    FormDivider()
    PickRow(
        tr(S.duration),
        when (now) {
            RuleDraft.Lasts.AsIs -> asIs
            is RuleDraft.Lasts.More -> title(now.duration)
            RuleDraft.Lasts.Always -> RuleText.ui("forever")
        },
        listOf("" to asIs, null) + Duration.entries.map { it.name to title(it) } + listOfNotNull((ALWAYS to RuleText.ui("forever")).takeIf { keeps }),
        when (now) {
            RuleDraft.Lasts.AsIs -> ""
            is RuleDraft.Lasts.More -> now.duration.name
            RuleDraft.Lasts.Always -> ALWAYS
        },
    ) { key ->
        model.write { it.copy(lasts = if (key.isEmpty()) RuleDraft.Lasts.AsIs else if (key == ALWAYS) RuleDraft.Lasts.Always else RuleDraft.Lasts.More(Duration.valueOf(key))) }
    }
}

private const val ALWAYS = "always"

/** The latest connections that would go another way once this is saved, to look through. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun RuleReach(model: RulesModel) {
    var open by remember { mutableStateOf(false) }
    val changed = model.preview?.changed.orEmpty()
    if (changed.isEmpty() || !model.dirty || model.restored) return
    FormDivider()
    PairRow(RuleText.ui("affected"), { open = true }) { Row(verticalAlignment = Alignment.CenterVertically) { Figure(tr(S.record_count, changed.size)); Chevron() } }
    if (open) Sheet({ open = false }, color = Data.colors.card) {
        Text(RuleText.ui("affected"), Modifier.padding(horizontal = PageInset).padding(bottom = 6.dp), style = MaterialTheme.typography.titleLarge, color = Data.colors.t1)
        LazyColumn(Modifier.fillMaxWidth().heightIn(min = 240.dp)) {
            items(changed) { RouteChangeRow(model.store, it, Modifier.padding(horizontal = PageInset, vertical = 9.dp)) }
        }
    }
}

/** A connection a change sends elsewhere: from where, to where. */
@Composable
internal fun RouteChangeRow(store: KernelStore, c: RouteChange, modifier: Modifier = Modifier) = Row(modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
    Column(Modifier.weight(1f)) {
        Text(c.domain ?: c.destination, style = MaterialTheme.typography.bodyMedium, color = Data.colors.t1, maxLines = 1, overflow = TextOverflow.MiddleEllipsis)
        Caption(listOfNotNull(if (c.scope == dev.rivulet.control.FlowScope.Active) tr(S.connecting) else tr(S.ended), c.process?.let(appNames(LocalContext.current)), c.sniff?.label).joinToString(" · "))
    }
    Caption("${RuleOps.refusal(c.before) ?: c.before.outbound?.let(Labels::outbound) ?: "—"} →")
    val refusal = RuleOps.refusal(c.after)
    RouteWords(store, refusal ?: c.after.outbound ?: "—", refusal != null)
}
