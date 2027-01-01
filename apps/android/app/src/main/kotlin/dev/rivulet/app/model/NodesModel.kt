package dev.rivulet.app.model

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.rivulet.app.logic.NodeInventory
import dev.rivulet.app.logic.BoundPatch
import dev.rivulet.app.logic.ChangeBase
import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.ComponentChange
import dev.rivulet.app.logic.ComponentRemoval
import dev.rivulet.app.logic.ComponentCheck
import dev.rivulet.app.logic.ConfigSummary
import dev.rivulet.app.logic.ConfigText
import dev.rivulet.app.logic.Duration
import dev.rivulet.app.logic.FieldInput
import dev.rivulet.app.logic.FollowedFile
import dev.rivulet.app.logic.JsonText
import dev.rivulet.app.logic.PatchChange
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.Profile
import dev.rivulet.app.logic.input
import dev.rivulet.app.logic.newComponent
import dev.rivulet.control.ErrorCode
import dev.rivulet.control.Methods
import dev.rivulet.control.PlanRequest
import dev.rivulet.control.PlanTarget
import dev.rivulet.control.Preview
import dev.rivulet.control.RpcException
import dev.rivulet.control.RuleSetType
import dev.rivulet.control.SubscriptionStatus
import dev.rivulet.control.array
import dev.rivulet.control.call
import dev.rivulet.control.get
import dev.rivulet.control.string
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.booleanOrNull

/** A node, group or endpoint being added or edited. */
data class ComponentEditing(
    /** The name it had; null for a new one. */
    val original: String?,
    val kind: Catalog.Kind,
    val value: Map<String, JsonElement>,
    /** Which groups it should be in. */
    val memberOf: Map<String, Boolean>,
    val duration: Duration = Duration.Hour,
    /** Into the configuration file, when it can go there, or for [duration]. */
    val toFile: Boolean = true,
    /** The value and memberships as they were, to tell whether anything changed. */
    val baseline: String = "",
    /** What the types it had here before have of their own. */
    val aside: Map<String, Map<String, JsonElement>> = emptyMap(),
) {
    val name: String get() = value["name"].string.orEmpty()
    val type: String get() = value["type"].string.orEmpty()
    val fingerprint: String get() = JsonText.canonical(JsonObject(value)) + memberOf.toSortedMap().toString()
    val changed: Boolean get() = original == null || fingerprint != baseline
}

/**
 * The node editor's data (the macOS App's `NodesModel`): the configuration as in effect and as
 * in the file, the component being edited, what the kernel says the change does, and saving
 * it into the file or for a while.
 */
class NodesModel(val store: KernelStore, private val scope: CoroutineScope) {
    var editing: ComponentEditing? by mutableStateOf(null)
        private set
    var plan: Preview? by mutableStateOf(null)
        private set
    var planError: String? by mutableStateOf(null)
        private set
    var committing by mutableStateOf(false)
        private set
    var commitError: String? by mutableStateOf(null)
        private set
    var loaded by mutableStateOf(false)
        private set
    var effective: JsonElement by mutableStateOf(JsonNull)
        private set

    /** As the file has it, or will once a provider's configuration is the user's own. */
    var file: JsonElement by mutableStateOf(JsonNull)
        private set
    private var provided = false
    var fromFile by mutableStateOf(false)
        private set
    private var generation: Long? = null
    private var planJob: Job? = null

    /** What [plan] is of. */
    private var planned: BoundPatch? = null

    val catalog: Catalog get() = store.catalog

    suspend fun load() {
        if (!store.runs) store.loadConfig()
        val v = runCatching { store.connection.call(Methods.configGet) }.getOrNull() ?: return
        effective = v.config
        val base = ChangeBase(v)
        file = base.config
        provided = base.provided
        fromFile = v.file.fromFile
        generation = v.generation
        loaded = true
    }

    // MARK: Reading

    /** A component as in effect: nodes, groups, then endpoints. A group without a type is a
     * manual selector, so it gets one to edit. A node added here to a followed configuration is
     * as the file has it: it may have no effect, or share its name with one of the other device. */
    fun component(name: String): Pair<JsonObject, Catalog.Kind>? {
        FollowedFile.node(file, name)?.let { return it to Catalog.Kind.Node }
        for (kind in Catalog.Kind.entries) {
            val o = effective[kind.section].array?.firstOrNull { Profile.name(it) == name } as? JsonObject ?: continue
            if (kind == Catalog.Kind.Group && o["type"] == null) return JsonObject(o + ("type" to JsonPrimitive("selector"))) to kind
            return o to kind
        }
        return null
    }

    fun inFile(name: String): Boolean = Catalog.Kind.entries.any { k -> file[k.section].array?.any { Profile.name(it) == name } == true }

    /** Every name taken: components, node sources and the built-in ones. */
    val tags: Set<String>
        get() = Profile.names(effective) + Profile.builtins.map { it.first }

    /** Groups in effect, in configuration order. */
    val groupTags: List<String>
        get() = Profile.groups(effective).mapNotNull(Profile::name)

    /** Names a reference field (`detour`) or a group can name, but not [name] itself. */
    fun referable(name: String?): List<String> = store.summary.components.map { it.name }.filter { it != name }

    /** Node types, in the schema's order; the first is the default for a new node. */
    val nodeTypes: List<Catalog.TypeSpec> get() = catalog.ofRole(Catalog.Role.Node)

    private fun membersOf(group: String): List<String> = Profile.members(Profile.group(group, effective))

    // MARK: Editing

    /** The edit as it began, for 还原. */
    private var initial: ComponentEditing? = null

    private fun start(e: ComponentEditing) {
        editing = e.copy(baseline = if (e.original != null) e.fingerprint else "")
        initial = editing
        commitError = null
        schedulePlan()
    }

    fun beginEdit(tag: String) {
        val (value, kind) = component(tag) ?: return
        val memberOf = if (FollowedFile.node(file, tag) != null) FollowedFile.memberOf(file, effective, "members", tag) else groupTags.associateWith { tag in membersOf(it) }
        start(ComponentEditing(tag, kind, value, memberOf))
    }

    /** A new node of [type] (the schema's first node type by default), in the first group. */
    fun beginNewNode(type: String? = null) {
        val spec = type?.let(catalog::spec) ?: nodeTypes.firstOrNull() ?: return
        val memberOf = groupTags.associateWith { false }.toMutableMap()
        groupTags.firstOrNull()?.let { memberOf[it] = true }
        start(ComponentEditing(null, spec.kind, catalog.newComponent(spec, ComponentCheck.uniqueName(spec.type, tags)), memberOf))
    }

    /** A new node with the settings of [template], in the same groups. */
    fun beginNewNodeLike(template: String) {
        val (value, kind) = component(template) ?: return
        val copy = value.toMutableMap()
        copy["name"] = JsonPrimitive(ComponentCheck.uniqueName(template, tags))
        start(ComponentEditing(null, kind, copy, groupTags.associateWith { template in membersOf(it) }))
    }

    /** Group types, in the schema's order. */
    val groupTypes: List<Catalog.TypeSpec> get() = catalog.ofRole(Catalog.Role.Group)

    /** A new group of [type] (the schema's first group type by default) with the given members. */
    fun beginNewGroup(type: String? = null, members: List<String> = emptyList()) {
        val spec = type?.let(catalog::spec)?.takeIf { it.role == Catalog.Role.Group } ?: groupTypes.firstOrNull() ?: return
        val value = catalog.newComponent(spec, ComponentCheck.uniqueName("group", tags)).toMutableMap()
        value["members"] = kotlinx.serialization.json.JsonArray(members.map(::JsonPrimitive))
        start(ComponentEditing(null, Catalog.Kind.Group, value, emptyMap()))
    }

    /** Back to the edit as it began. */
    fun revert() {
        editing = initial ?: return
        commitError = null
        schedulePlan()
    }

    /** Changes the edit and asks the kernel again what it would do. */
    fun update(transform: (ComponentEditing) -> ComponentEditing) {
        val e = editing ?: return
        val next = transform(e)
        editing = next
        if (next.value != e.value || next.memberOf != e.memberOf || next.toFile != e.toFile) schedulePlan()
    }

    fun setField(name: String, value: JsonElement?) = update { e ->
        e.copy(value = if (value == null) e.value - name else e.value + (name to value))
    }

    /** Switches the edited node's or group's type, keeping the fields both types have. What only the
     * other one has is there again once it is switched back. */
    fun setType(type: String) = update { e ->
        val next = catalog.spec(type) ?: return@update e
        if (type == e.type) return@update e
        // The same name can be a switch in one schema and a nested password in another.
        val old = catalog.spec(e.type)?.let { it.primary + it.more }.orEmpty()
        val fields = (next.primary + next.more).filter { field ->
            old.any { it.name == field.name && it.schema["type"] == field.schema["type"] }
        }.map { it.name }.toSet()
        val value = catalog.newComponent(next, e.name) + e.aside[type].orEmpty() + e.value.filterKeys { it != "type" && it in fields }
        e.copy(value = value, aside = e.aside + (e.type to (e.value - fields - "type" - "name")))
    }

    /** What stops saving, in words. */
    fun problem(e: ComponentEditing): String? {
        val taken = tags - setOfNotNull(e.original)
        return ComponentCheck.problem(e.value, e.original, taken, catalog)
    }

    /** The change as patch operations: against the configuration in effect, and against the file
     * when the component is there (or is new). */
    fun change(e: ComponentEditing): PatchChange? {
        if (!e.changed) return null
        val value = JsonObject(e.value + ("name" to JsonPrimitive(e.name.trim())))
        val overlay = ComponentChange.save(value, e.kind, e.original, e.memberOf, effective, catalog)
        val writable = e.original?.let(::inFile) ?: true
        val write = when {
            !writable -> null
            FollowedFile.follows(file) -> FollowedFile.save(file, value, e.original, e.memberOf)
            else -> ComponentChange.save(value, e.kind, e.original, e.memberOf, file, catalog)
        }
        return PatchChange(overlay, write)
    }

    /** Whether the change can go into the file. */
    fun writable(e: ComponentEditing): Boolean = fromFile && change(e)?.write != null

    /** What saving the edit sends now, or null while there is nothing to save. */
    private fun patch(e: ComponentEditing): BoundPatch? {
        val change = (if (problem(e) == null) change(e) else null) ?: return null
        return change.bound(e.toFile && fromFile, generation, provided)
    }

    /** Asks the kernel what the change would do (and whether the result is valid) once typing pauses. */
    private fun schedulePlan() {
        planJob?.cancel()
        plan = null
        planError = null
        planned = null
        if (editing?.let(::patch) == null) return
        planJob = scope.launch {
            delay(400)
            runPlan()
        }
    }

    /** Plans what saving the edit would send. When the configuration has moved on, it is read
     * again and the change made anew against it. */
    private suspend fun runPlan() {
        repeat(2) {
            val patch = editing?.let(::patch) ?: return
            try {
                val p = store.connection.call(Methods.configPlan, PlanRequest(variant = PlanRequest.Variant.Patch(patch.json), target = patch.target))
                if (editing?.let(::patch) != patch) return
                if (p.baseGeneration == patch.generation) {
                    plan = p
                    planned = patch
                    return
                }
            } catch (ex: CancellationException) {
                throw ex
            } catch (ex: Exception) {
                planError = KernelStore.message(ex)
                return
            }
            load()
        }
        planError = RulesModel.CHANGED
    }

    /** Saves the edit as planned, into the file or for its duration; [done] runs after it worked. */
    fun commit(done: () -> Unit) {
        val e = editing ?: return
        if (committing || patch(e) == null) return
        val note = if (e.original == null) tr(S.add_named, e.name) else tr(S.edit_named, e.original)
        committing = true
        commitError = null
        scope.launch {
            try {
                if (planned != editing?.let(::patch)) {
                    planJob?.cancel()
                    runPlan()
                }
                val patch = planned?.takeIf { it == editing?.let(::patch) }
                if (patch != null && store.apply(patch, e.duration, note)) {
                    load()
                    done()
                }
            } catch (ex: Exception) {
                if (ex is RpcException && ex.code == ErrorCode.GENERATION_CONFLICT) {
                    // Read again: what is saved next is planned against the new one.
                    load()
                    schedulePlan()
                }
                commitError = KernelStore.message(ex)
            }
            committing = false
        }
    }

    // MARK: Deleting

    /** Deleting [tag] from the configuration in effect: what goes with it, and what stops it. */
    fun removal(tag: String): ComponentRemoval = ComponentRemoval(tag, component(tag)?.second?.section ?: "nodes", effective, catalog)

    fun canWriteDelete(tag: String): Boolean = fromFile && inFile(tag)

    fun delete(tag: String, write: Boolean, duration: Duration = Duration.Hour, done: () -> Unit) {
        val (_, kind) = component(tag) ?: return
        val toFile = write && canWriteDelete(tag)
        scope.launch {
            try {
                val patch = if (!toFile) BoundPatch(PlanTarget.Overlay, ComponentRemoval(tag, kind.section, effective, catalog).ops, generation)
                else BoundPatch.file(if (FollowedFile.follows(file)) FollowedFile.remove(file, tag) else ComponentRemoval(tag, kind.section, file, catalog).ops, generation, provided)
                if (!store.apply(patch, duration, Phrase.message("history_source_removed/unknown", "name" to tag))) return@launch
                load()
                done()
            } catch (ex: Exception) {
                store.actionError = tr(S.deletion_failed, KernelStore.message(ex))
            }
        }
    }

    /** The field kinds that hold numbers, for checks in the editor. */
    fun isNumber(f: Catalog.Field) = catalog.input(f) == FieldInput.Number
}

/** Every node, the subscriptions' among them: the configuration's, then its endpoints. Going out
 * directly and blocking are ways as well, but no nodes. */
val KernelStore.inventory: NodeInventory
    get() {
        val own = listOf(Catalog.Role.Node, Catalog.Role.Endpoint).flatMap { role -> summary.components.filter { summary.roles[it.name] == role } }
        return NodeInventory(own.map { it.name }, summary.subscriptions.map(::nodesOf))
    }

/** The provider the configuration follows as a whole, as a subscription of the nodes it brings:
 * those no subscription of the configuration does. */
val KernelStore.provider: SubscriptionStatus?
    get() = managed?.let { m ->
        SubscriptionStatus(
            category = m.failure?.category, checkedMs = m.checkedAtMs, code = m.failure?.code, error = m.failure?.error,
            name = ConfigText.provider(m), nodes = providerNodes.size.toLong(), params = m.failure?.params,
            skipped = emptyList(), type = RuleSetType.Remote, updatedMs = m.updatedAtMs, userinfo = m.userinfo,
        )
    }

val KernelStore.providerNodes: List<String>
    get() = if (managed == null) emptyList() else inventory.of(NodeInventory.Origin.Local).filter { summary.roles[it] == Catalog.Role.Node }

/** Whether a node leaves its server's certificate unchecked. */
fun KernelStore.insecure(tag: String): Boolean =
    summary.components.firstOrNull { it.name == tag }?.let { (it.value["tls"]["insecure"] as? JsonPrimitive)?.booleanOrNull == true } ?: (imported[tag]?.insecure == true)

/** A name's type in words (`Naive`), from the schema. */
fun KernelStore.typeLabel(tag: String): String? = (summary.types[tag] ?: imported[tag]?.protocol)?.let(catalog::label)
