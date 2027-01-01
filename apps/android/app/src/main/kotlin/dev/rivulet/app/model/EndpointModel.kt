package dev.rivulet.app.model

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.app.logic.Format
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.ComponentChange
import dev.rivulet.app.logic.ComponentNames
import dev.rivulet.app.logic.ComponentRemoval
import dev.rivulet.app.logic.ConfigSummary
import dev.rivulet.app.logic.DeviceShape
import dev.rivulet.app.logic.EndpointDraft
import dev.rivulet.app.logic.EndpointKind
import dev.rivulet.app.logic.FollowedFile
import dev.rivulet.app.logic.PatchChange
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.Profile
import dev.rivulet.app.logic.WireGuardConf
import dev.rivulet.app.logic.WireGuardKey
import dev.rivulet.app.logic.WireGuardView
import dev.rivulet.app.logic.loggedIn
import dev.rivulet.control.ConfigView
import dev.rivulet.control.ConnectionPolicy
import dev.rivulet.control.DeviceUpdate
import dev.rivulet.control.Empty
import dev.rivulet.control.Methods
import dev.rivulet.control.PlanRequest
import dev.rivulet.control.PlanTarget
import dev.rivulet.control.Stats
import dev.rivulet.control.WritePatch
import dev.rivulet.control.call
import dev.rivulet.control.get
import dev.rivulet.control.string
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * The endpoints: their pages' data, the form open on one, and adding them (the macOS App's
 * `WireGuardModel`, `EndpointEditor` and `addTailscale`).
 */
class EndpointModel(val store: KernelStore, private val scope: CoroutineScope) {
    /** The outbound statistics, for the traffic through an endpoint; read with the state. */
    var stats: Stats? by mutableStateOf(null)
        private set

    /** The kernel has said how the endpoints are, or will not. */
    var loaded by mutableStateOf(false)
        private set

    /** The form open, from a page's gear or from adding. */
    var editor: EndpointEditor? by mutableStateOf(null)

    /** The configuration's endpoints, in its order. */
    val endpoints: List<ConfigSummary.Component> get() = store.summary.components.filter { it.kind == Catalog.Kind.Endpoint }

    fun component(name: String): ConfigSummary.Component? = endpoints.firstOrNull { it.name == name }

    /** Every name the configuration uses for a node, group or endpoint. */
    val takenNames: Set<String>
        get() = store.summary.components.map { it.name }.toSet() + store.summary.groups + store.followedFile?.let(FollowedFile::added).orEmpty()

    fun wireGuard(name: String): WireGuardView? = component(name)?.takeIf { it.type == EndpointKind.WIREGUARD }?.let {
        // What a stopped kernel last said is not how it is.
        val open = store.status.isOpen
        WireGuardView.of(it, store.device?.settings, store.runtime.takeIf { open }, stats, store.facts.takeIf { open })
    }

    /** Reads the kernel's state and statistics again: handshakes and counters change without events. */
    suspend fun refresh() {
        if (!store.status.isOpen) return
        store.loadState()
        runCatching { store.connection.call(Methods.statsGet) }.getOrNull()?.let { stats = it }
        loaded = true
    }

    /** Opens the form on the endpoint [name] as configured and set on this device; [leftOut] is
     * the one added here to a followed configuration that has no effect, not the other device's
     * of that name. */
    fun edit(name: String, leftOut: Boolean = false): EndpointEditor {
        val file = store.followedFile
        val entry = if (leftOut) file?.let { FollowedFile.endpoint(it, name) } else component(name)?.value
        val type = entry["type"].string.orEmpty()
        val d = EndpointDraft.of(type, name, entry, DeviceShape.identity(name, store.device?.settings), deviceFields(type))
        val theirs = !leftOut && !store.editable(name)
        return EndpointEditor(this, isNew = false, d, theirs = theirs, memberOf = if (theirs) emptyMap() else groups(name)).also { editor = it }
    }

    /** Opens the form on a new endpoint of [type], named after it. */
    fun new(type: String, ownServer: Boolean = false): EndpointEditor = draft(type, ownServer).also { editor = it }

    /** A new endpoint: WireGuard starts with a key pair and one empty peer. */
    private fun draft(type: String, ownServer: Boolean = false): EndpointEditor {
        val name = ComponentNames.unique(ComponentNames.base(type), takenNames)
        val original = EndpointDraft(type, name, emptyMap(), emptyMap(), emptyList(), deviceFields(type))
        var d = original
        if (EndpointKind.hasPeers(type)) d = d.with("private_key", JsonPrimitive(WireGuardKey.generate())).addPeer()
        // As in the official apps on every system these run on; the kernel's own default is the
        // command line's.
        if (type == EndpointKind.TAILSCALE) d = d.with("accept_routes", JsonPrimitive(true))
        return EndpointEditor(this, isNew = true, d, original, ownServer, memberOf = groups(name))
    }

    /** The groups of a followed configuration, and whether each takes the endpoint [name] added
     * here: its rules are the other device's, so this is how traffic gets to it. */
    private fun groups(name: String): Map<String, Boolean> =
        store.followedFile?.let { FollowedFile.memberOf(it, store.summary.groups, "members", name) }.orEmpty()

    /** Adds a Tailscale endpoint with a name of its own, then [done] gets its name, or null when
     * it could not be added; its login follows once the kernel reports it
     * ([TailscaleModel.continueLogin]). */
    fun addTailscale(done: (String?) -> Unit) {
        val editor = draft(EndpointKind.TAILSCALE)
        store.actionError = null
        launch {
            editor.run(writesConfig = true) { name ->
                done(name)
                scope.launch { if (store.status.isOpen) store.loadTailscale() }
            }
            editor.error?.let {
                store.actionError = tr(S.couldn_t_add_tailscale, it)
                done(null)
            }
        }
    }

    /** The endpoint about to be taken out from a reminder about it, checked and asked about over
     * whatever page is open. */
    var removing: EndpointRemoval? by mutableStateOf(null)

    /** Asks about taking the endpoint [name] out; false when it is not this configuration's own. */
    fun askRemoval(name: String): Boolean {
        val type = component(name)?.type ?: return false
        if (!store.editable(name)) return false
        val removal = EndpointRemoval(store, name, type, store.configPath)
        launch {
            removal.prepare()
            removing = removal
        }
        return true
    }

    private fun deviceFields(type: String): Set<String> = DeviceShape.identityFields(type, store.catalog).toSet()

    internal fun launch(block: suspend () -> Unit) {
        scope.launch { block() }
    }
}

/** An endpoint's form: every parameter in one draft, saved to the configuration
 * (`config.write`, the file's comments kept) and to this device (`device.set`), each only when
 * its part changed. Endpoints belong to the local file even when a provider or another device
 * supplies the rest. */
class EndpointEditor(
    private val model: EndpointModel,
    isNew: Boolean,
    draft: EndpointDraft,
    original: EndpointDraft = draft,
    /** A new Tailscale endpoint on one's own control server, asked for before the login. */
    val ownServer: Boolean = false,
    /** The other device's, in a followed configuration: only what is this device's can be set. */
    val theirs: Boolean = false,
    memberOf: Map<String, Boolean> = emptyMap(),
) {
    private val store get() = model.store
    private val path = store.configPath

    /** Whether the configuration does not have the endpoint yet. Written there, it is one being
     * edited, even when setting this device's part failed. */
    var isNew by mutableStateOf(isNew)
        private set
    /** The form showing it, so that one finds it again after a configuration change. */
    var screen: String? = null

    var draft by mutableStateOf(draft)
    var original by mutableStateOf(original)
        private set
    var memberOf by mutableStateOf(memberOf)
    private var originalGroups by mutableStateOf(memberOf)
    var busy by mutableStateOf(false)
        private set
    var error: String? by mutableStateOf(null)

    /** What a wg-quick file left out. */
    var ignored: List<String> by mutableStateOf(emptyList())
        private set

    /** Taking it out of the configuration; null for a new one and the other device's. */
    val removal: EndpointRemoval? = if (isNew || theirs) null else EndpointRemoval(store, original.name, original.type, path)

    /** Whether something was typed or chosen here. */
    val edited: Boolean get() = draft != original || memberOf != originalGroups
    val changed: Boolean get() = isNew || edited

    val problem: String?
        get() = if (ownServer && draft["control_url"].string.isNullOrEmpty()) tr(S.enter_server_address) else draft.problem(model.takenNames, isNew)

    /** Whether saving writes the configuration. */
    val writesConfig: Boolean get() = isNew || draft.entry != original.entry || memberOf != originalGroups

    /** Fills the draft from the text of a wg-quick file, or says in [error] why not; [file] is
     * its name, when it came from one. */
    fun load(text: String, file: String?) {
        val named = file?.let { "$it " }.orEmpty()
        try {
            val conf = WireGuardConf.parse(text)
            val name = file?.let(ComponentNames::fromFile)?.let { ComponentNames.unique(it, model.takenNames) } ?: draft.name
            draft = conf.draft(name, draft.deviceFields)
            ignored = conf.ignored
            error = null
        } catch (e: WireGuardConf.ParseError.Line) {
            error = tr(S.can_t_read_line, named, e.number)
        } catch (e: WireGuardConf.ParseError) {
            error = tr(S.not_a_wireguard_configuration, named)
        }
    }

    /** Back to what it was. */
    fun discard() {
        draft = original
        memberOf = originalGroups
        ignored = emptyList()
        error = null
    }

    /** Saves what changed, then calls [done] with the endpoint's name. */
    fun save(done: (String) -> Unit) {
        if (problem != null || busy) return
        val writes = writesConfig
        model.launch { run(writes, done) }
    }

    internal suspend fun run(writesConfig: Boolean, done: (String) -> Unit) {
        busy = true
        error = null
        draft = draft.copy(name = draft.name.trim())
        val d = draft
        try {
            if (writesConfig) {
                val v = store.configView()
                (if (path != v.file.path) tr(S.configuration_switched_reopen_the_form) else obstacle(d, v))?.let {
                    error = it
                    busy = false
                    return
                }
                val ops = mutableListOf<JsonElement>()
                if (isNew || d.entry != original.entry) ops += ComponentChange.op("upsert", Catalog.Kind.Endpoint.section, d.name, d.entry)
                if (FollowedFile.follows(v.file.config)) ops += FollowedFile.join(v.file.config, d.name, memberOf)
                store.call(Methods.configWrite, WritePatch(actor = KernelStore.ACTOR, baseGeneration = v.generation, basePath = path, patch = PatchChange.json(ops)))
                // The configuration has it now. What this device was read to have stays, so
                // trying again sends only what is still missing.
                val identity = if (isNew) emptyMap() else original.identity
                isNew = false
                original = EndpointDraft.of(d.type, d.name, d.entry, identity, d.deviceFields)
                originalGroups = memberOf
            }
            val identity = d.identity
            if (identity != original.identity) {
                // Writing the configuration moved the device's generation on; read it again.
                val device = store.call(Methods.deviceGet, Empty())
                store.call(Methods.deviceSet, DeviceUpdate(baseGeneration = device.generation, changes = JsonObject(DeviceShape.identity(d.name, identity))))
            }
            reload()
            original = d
            busy = false
            done(d.name)
        } catch (e: Exception) {
            error = KernelStore.message(e)
            busy = false
            reload()
        }
    }

    /** Why the configuration as it is now does not take the draft: a namesake made while the
     * form was open, or the endpoint changed meanwhile. */
    private fun obstacle(d: EndpointDraft, v: ConfigView): String? {
        if (isNew) return d.problem(Profile.names(v.config) + Profile.names(v.file.config), isNew = true)
        val config = if (FollowedFile.follows(v.file.config)) v.file.config else v.config
        val now = Profile.endpoints(config).firstOrNull { Profile.name(it) == d.name }
        return if (now == original.entry) null else tr(S.endpoint_changed_reopen_settings)
    }

    private suspend fun reload() {
        store.loadConfig()
        if (!store.status.isOpen) return
        store.loadFacts()
        model.refresh()
    }
}

/** Taking an endpoint out of the configuration, checked before it is asked about. What this
 * device keeps for it stays (the macOS App's `EndpointRemoval`). */
class EndpointRemoval(private val store: KernelStore, val name: String, val type: String, private val path: String?) {
    /** What this device keeps of it: nothing for a tailnet it never logged in to. */
    val kept: String?
        get() = when {
            type != EndpointKind.TAILSCALE -> tr(S.keep_local_wireguard_keys)
            store.tailscale.firstOrNull { it.name == name }?.loggedIn == false -> null
            else -> tr(S.keep_this_device_s_tailscale_login)
        }

    /** Why it cannot be removed. */
    var error: String? by mutableStateOf(null)
        private set
    var affectedFlows: Long? by mutableStateOf(null)
        private set
    var busy by mutableStateOf(false)
        private set
    private var write: WritePatch? = null

    private fun obstacle(v: ConfigView): String? {
        if (v.managedSections?.contains(Catalog.Kind.Endpoint.section) == true) return tr(S.the_provider_updates_this_endpoint_switch_to)
        if (!v.file.fromFile || path == null || path != v.file.path) return tr(S.the_file_changed_or_is_read_only)
        if (v.file.config["managed"]["download_detour"].string == name) return tr(S.change_the_subscription_download_route_first)
        // In a followed configuration the kernel takes it out of the groups it was added to.
        val followed = FollowedFile.follows(v.file.config)
        for (config in if (followed) listOf(v.file.config) else listOf(v.config, v.file.config)) {
            if (Profile.endpoints(config).none { Profile.name(it) == name }) return tr(S.endpoint_or_temporary_changes_detected_review_the)
            val groups = if (followed) emptyList() else Profile.groups(config).filter { name in Profile.members(it) }.mapNotNull(Profile::name)
            if (groups.isNotEmpty()) return tr(S.remove_this_endpoint_from_group_first, groups.joinToString(if (dev.rivulet.app.Language.locale.language == "zh") "」、「" else Format.listSeparator))
            val places = ComponentRemoval(name, Catalog.Kind.Endpoint.section, config, store.catalog).places
            if (places.isNotEmpty()) return Phrase.message("remove_first", "places" to places.joinToString(Format.listSeparator))
        }
        return null
    }

    suspend fun prepare() {
        if (busy) return
        busy = true
        write = null
        affectedFlows = null
        error = null
        try {
            val v = store.configView()
            error = obstacle(v)
            if (error == null) {
                val patch = PatchChange.json(listOf(ComponentChange.op("remove", Catalog.Kind.Endpoint.section, name)))
                // Nothing runs that it could touch while the kernel does not; the write checks the rest.
                if (store.status.isOpen) {
                    val plan = store.connection.call(Methods.configPlan, PlanRequest(variant = PlanRequest.Variant.Patch(patch), target = PlanTarget.Write))
                    if (plan.invalidated.isNotEmpty()) error = tr(S.deletion_would_invalidate_temporary_changes_resolve_them)
                    affectedFlows = plan.affectedFlows
                }
                write = WritePatch(
                    actor = KernelStore.ACTOR, baseGeneration = v.generation, basePath = path,
                    connectionPolicy = ConnectionPolicy.Preserve, patch = patch,
                ).takeIf { error == null }
            }
        } catch (e: Exception) {
            error = KernelStore.message(e)
        }
        busy = false
    }

    /** Removes what [prepare] checked, once; a failed write needs a fresh check. */
    suspend fun remove(): Boolean {
        val checked = write ?: return false
        write = null
        busy = true
        try {
            store.call(Methods.configWrite, checked)
            store.loadConfig()
            if (store.status.isOpen) store.loadTailscale()
        } catch (e: Exception) {
            error = KernelStore.message(e)
        }
        busy = false
        return error == null
    }
}
