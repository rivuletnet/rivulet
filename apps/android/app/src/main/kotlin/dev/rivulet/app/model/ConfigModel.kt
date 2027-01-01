package dev.rivulet.app.model

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.app.logic.Format
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.rivulet.app.logic.ConfigText
import dev.rivulet.app.logic.FollowedFile
import dev.rivulet.app.logic.ImportPlan
import dev.rivulet.control.Apply
import dev.rivulet.control.ConfigInput
import dev.rivulet.control.Empty
import dev.rivulet.control.HistoryEntry
import dev.rivulet.control.ManagedFailure
import dev.rivulet.control.Methods
import dev.rivulet.control.NewProfile
import dev.rivulet.control.Overlay
import dev.rivulet.control.PlanRequest
import dev.rivulet.control.Preview
import dev.rivulet.control.ProfileInfo
import dev.rivulet.control.ProfileName
import dev.rivulet.control.ProfileQuery
import dev.rivulet.control.ProfileSelection
import dev.rivulet.control.RemoveOverlay
import dev.rivulet.control.RenameProfile
import dev.rivulet.control.Rollback
import dev.rivulet.control.RpcException
import dev.rivulet.control.call
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import java.io.File

/**
 * The configuration page's data (the Apple apps' `ConfigModel`; the text editor is [ConfigEditor]): this
 * device's configurations and switching between them, a configuration with its temporary
 * modifications and history, and new configurations. With the store of a configuration that is not
 * in use, only that configuration and its history. While the kernel does not run, what answers for
 * it does.
 */
class ConfigModel(
    val store: KernelStore,
    private val scope: CoroutineScope,
    /** Where files are read; the tests run it on their own scheduler. */
    private val io: CoroutineDispatcher = Dispatchers.IO,
) {
    var profiles: List<ProfileInfo> by mutableStateOf(emptyList())
        private set
    var effective: JsonElement by mutableStateOf(JsonNull)
        private set
    var file: JsonElement by mutableStateOf(JsonNull)
        private set
    var fromFile by mutableStateOf(false)
        private set
    var generation: Long? by mutableStateOf(null)
        private set
    var overlays: List<Overlay> by mutableStateOf(emptyList())
        private set

    /** The versions of the configuration itself, whether or not it is in use; newest first. */
    var history: List<HistoryEntry> by mutableStateOf(emptyList())
        private set

    /** The version its file is now. The [generation] of the one in use goes on without it. */
    val version: Long? get() = history.firstOrNull()?.generation
    var busy by mutableStateOf(false)
        private set
    /** Why it could not be read. */
    var failure: String? by mutableStateOf(null)
        private set
    var loaded by mutableStateOf(false)
        private set

    /** The file when nothing else can be read of it, and what is [wrong] with it. */
    private var broken: String? by mutableStateOf(null)
    var wrong: List<ConfigText.Problem> by mutableStateOf(emptyList())
        private set

    /** The current configuration's file and its text as the kernel last read or wrote it. */
    var path: String? by mutableStateOf(null)
        private set
    var loadedText: String? by mutableStateOf(null)
        private set

    /** The file as it is on disk now; another app may have edited it. */
    var diskText: String? by mutableStateOf(null)
        private set

    /** What applying the edited file would do, or why it cannot be applied. */
    var outsidePlan: Preview? by mutableStateOf(null)
        private set
    var outsidePlanError: String? by mutableStateOf(null)
        private set

    /** Whether the file on disk differs from what the kernel loaded. */
    val changedOutside: Boolean
        get() {
            val disk = diskText ?: return false
            val loaded = loadedText ?: return false
            return fromFile && ConfigText.fileChanged(disk, loaded)
        }

    val runningFromMemory: Boolean get() = path != null && !fromFile
    val needsFile: Boolean get() = runningFromMemory || changedOutside
    val fileText: String? get() = broken ?: if (runningFromMemory) diskText else loadedText

    /** The whole of a configuration that follows another device: its file says only which device
     * and what was added here. */
    val followedText: String? by derivedStateOf {
        if (loaded && broken == null && FollowedFile.follows(file) && effective is JsonObject) ImportPlan.standalone(effective) else null
    }

    /** The file was just written here, and is yet to be read again. */
    private var written by mutableStateOf(false)

    /** Whether the text shown is the one in the file, which can be put in its place. */
    val editable: Boolean get() = store.managed == null && !store.followed && followedText == null && (broken != null || written || loaded && fromFile && !changedOutside)

    /** The file holds [text] now, as the version [generation]; [load] reads what that amounts to. */
    fun wrote(text: String, generation: Long) {
        written = true
        broken = null
        wrong = emptyList()
        if (!loaded) failure = null
        loadedText = text
        this.generation = generation
    }
    private var loadId = 0

    suspend fun load() {
        // The configuration in use can change between the two questions; asked again they agree.
        repeat(AGAIN) { if (!read(last = false)) delay(AGAIN_MS) else return }
        read(last = true)
    }

    /** Whether what was read went together; what did not is told of only the [last] time. */
    private suspend fun read(last: Boolean): Boolean {
        val id = ++loadId
        val next = if (store.runs) runCatching { store.call(Methods.profileList, Empty()) }.getOrNull() else null
        val read = if (next?.isEmpty() == true) null else runCatching { store.configView() }
        val v = read?.getOrNull()
        val changes = if (v == null) null else runCatching { store.call(Methods.configHistory, ProfileQuery(profile = v.file.profile)) }.getOrNull()
        val refused = (read?.exceptionOrNull() as? RpcException)?.error?.let(ConfigText::problems).orEmpty()
        val name = store.profile ?: next?.firstOrNull { it.current }?.name
        val text = if (refused.isEmpty() || name == null) null else runCatching { store.text(name) }.getOrNull()
        // Given up by the page that asked: that is no failure, and the next page asks again.
        currentCoroutineContext().ensureActive()
        if (id != loadId) return true
        // Put to use meanwhile: another model has it now, and what is shown here stays until then.
        if (v == null && loaded && store.ended != null) return true
        val parted = v != null && store.runs && store.status.isOpen && v.file.path != null && next?.firstOrNull { it.current }?.name != v.file.profile
        if (parted && !last) return false
        // The end of a switch waits until it was seen to go on.
        if (switching != null && next?.firstOrNull { it.current }?.name == switching) {
            seen?.join()
            if (id != loadId) return true
        }
        // A phone without a configuration yet.
        none = next?.isEmpty() == true
        broken = text
        wrong = refused
        written = false
        if (none) {
            profiles = emptyList()
            path = null
            failure = null
            loaded = true
            return true
        }
        if (v == null || parted) {
            if (next != null) profiles = next
            failure = read?.exceptionOrNull()?.let(KernelStore::message) ?: tr(S.switching_configuration)
            loaded = false
            return true
        }
        if (v.file.path != path || generation != v.generation || v.file.fromFile != fromFile) {
            diskText = null
            outsidePlan = null
            outsidePlanError = null
        }
        effective = v.config
        file = v.file.config
        fromFile = v.file.fromFile
        generation = v.generation
        overlays = v.overlays
        path = v.file.path
        loadedText = v.file.text
        history = changes?.reversed().orEmpty()
        if (store.runs) profiles = if (v.file.path == null) emptyList() else next.orEmpty()
        // Said together with what is in use now.
        if (switching != null && using == switching) switchEnded(null)
        failure = null
        loaded = true
        // Only a running kernel can be behind its file.
        if (store.runs && store.status.isOpen) checkDisk()
        return true
    }

    /** Why the last update failed, of the providers' configurations that are not in use. */
    var failures: Map<String, ManagedFailure> by mutableStateOf(emptyMap())
        private set

    suspend fun loadFailures() {
        failures = profiles.filter { it.source != null && !it.current }.mapNotNull { p ->
            runCatching { store.call(Methods.managedStatus, ProfileQuery(profile = p.name)) }.getOrNull()?.failure?.let { p.name to it }
        }.toMap()
    }

    /** Whether this phone has no configuration. */
    var none by mutableStateOf(false)
        private set

    private suspend fun readFile(p: String): String? = withContext(io) {
        runCatching { File(p).readText() }.getOrNull()
    }

    suspend fun checkDisk() {
        val p = path ?: return
        val g = generation ?: return
        val text = readFile(p)
        if (path != p || generation != g) return
        if (text != null && text == diskText && outsidePlanError == null) return
        diskText = text
        outsidePlan = null
        outsidePlanError = null
        if (!needsFile) return
        if (text == null) {
            outsidePlanError = tr(S.can_t_read_the_configuration_check_the)
            return
        }
        val plan = runCatching {
            store.connection.call(Methods.configPlan, PlanRequest(PlanRequest.Variant.Config(text), baseDir = baseDir))
        }.getOrNull()
        if (path != p || generation != g || text != diskText) return
        outsidePlan = plan?.takeIf { it.baseGeneration == g }
        if (outsidePlan == null) outsidePlanError = tr(S.can_t_identify_changes_check_the_file)
    }

    private val baseDir: String?
        get() = store.info?.profile?.takeIf { it.path == path }?.baseDir

    /** Applies the file as it is now, as `rivulet config apply` does. */
    fun applyOutside() {
        val text = diskText ?: return
        val g = generation ?: return
        val p = path ?: return
        if (busy || !loaded || !needsFile || outsidePlan?.baseGeneration != g) return
        run(tr(S.couldn_t_apply)) {
            val live = store.connection.call(Methods.configGet)
            if (live.file.path != p || live.generation != g || readFile(p) != text || path != p || generation != g) {
                error(tr(S.configuration_or_file_changed_review_the_new))
            }
            store.connection.call(Methods.configApply, Apply(actor = KernelStore.ACTOR, baseDir = baseDir, baseGeneration = g, input = ConfigInput.Config(text)))
        }
    }

    /** The one being switched to, marked at once. */
    var switching: String? by mutableStateOf(null)
        private set

    /** The name of the configuration in use as last read, which [effective] is. */
    val using: String? get() = profiles.firstOrNull { it.current }?.name

    /** The name of the configuration in use, or on its way to be. */
    val current: String? get() = switching ?: using

    /** How putting a configuration to use from its page went, for the button there: [why] not, or
     * for a moment that it is done. */
    class Switched(val name: String, val why: String?)

    var switched: Switched? by mutableStateOf(null)
        private set

    /** Over when a switch has been under way long enough to be seen; none when its page does not
     * say how it goes. */
    private var seen: Job? = null

    /** The switch under way is over: done, or not, and [why]. */
    private fun switchEnded(why: String?) {
        val name = switching ?: return
        switching = null
        if (seen == null) return
        val now = Switched(name, why)
        switched = now
        if (why == null) scope.launch {
            delay(DONE_MS)
            if (switched === now) switched = null
        }
    }

    /** Puts [name] to use. With [shown] its page says how that goes, instead of a message at the
     * bottom of the screen. */
    fun switchTo(name: String, shown: Boolean = false) {
        if (busy || name == current) return
        switching = name
        switched = null
        seen = if (shown) scope.launch { delay(SEEN_MS) } else null
        run(
            tr(S.switch_failed),
            told = if (shown) ::switchEnded else null,
            after = { done ->
                // Another read can have taken the place of the one after the switch.
                repeat(AGAIN) { if (done && using != name) load() }
                switching = null
            },
        ) { store.call(Methods.profileSwitch, ProfileSelection(actor = KernelStore.ACTOR, name = name)) }
    }

    /** The page that shows [switched] was left. */
    fun forgetSwitched() {
        switched = null
    }

    /** A copy of [from] (the current one when null). */
    fun copy(name: String, from: String?, then: () -> Unit = {}) = run(tr(S.creation_failed), then) { store.call(Methods.profileCreate, NewProfile(from = from, name = name)) }

    /** A configuration with this device's own sections and nothing that routes yet. */
    fun createBlank(name: String, then: () -> Unit = {}) = run(tr(S.creation_failed), then) {
        val f = store.configView().file.config
        store.call(Methods.profileCreate, NewProfile(config = ImportPlan.blankProfile(f), name = name))
    }

    fun rename(name: String, newName: String, then: () -> Unit = {}) = run(tr(S.rename_failed), then) { store.call(Methods.profileRename, RenameProfile(name = name, newName = newName)) }

    fun delete(name: String, then: () -> Unit = {}) = run(tr(S.delete_failed), then) { store.call(Methods.profileDelete, ProfileName(name = name)) }

    fun revoke(o: Overlay) = run(tr(S.undo_failed)) { store.connection.call(Methods.overlayRemove, RemoveOverlay(actor = KernelStore.ACTOR, id = o.id)) }

    fun rollback(generation: Long) = run(tr(S.rollback_failed)) { store.call(Methods.configRollback, Rollback(actor = KernelStore.ACTOR, generation = generation, profile = using)) }

    /** Does [body], then reads everything again; [then] only when it went well. What went wrong is
     * [told] on the page or at the bottom of the screen. */
    private fun run(what: String, then: () -> Unit = {}, told: ((String) -> Unit)? = null, after: suspend (done: Boolean) -> Unit = {}, body: suspend () -> Unit) {
        if (busy) return
        busy = true
        store.actionError = null
        scope.launch {
            var done = false
            try {
                body()
                done = true
            } catch (e: Exception) {
                // Not at once, or the button would seem not to have been pressed.
                if (told != null) seen?.join()
                "$what${Format.colon}${KernelStore.message(e)}".let { if (told != null) told(it) else store.actionError = it }
            }
            // The kernel says so with an event while it runs.
            if (done && !(store.runs && store.status.isOpen)) store.changed()
            load()
            after(done)
            busy = false
            if (done) then()
        }
    }

    private companion object {
        /** How often and how soon what did not go together is read again. */
        const val AGAIN = 3
        const val AGAIN_MS = 100L

        /** How long a switch is shown under way at least, and then that it is done. */
        const val SEEN_MS = 500L
        const val DONE_MS = 1_200L
    }
}
