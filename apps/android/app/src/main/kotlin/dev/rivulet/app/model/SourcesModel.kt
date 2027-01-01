package dev.rivulet.app.model

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.app.logic.Phrase
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.rivulet.app.logic.BoundPatch
import dev.rivulet.app.logic.ChangeBase
import dev.rivulet.app.logic.Cleaning
import dev.rivulet.app.logic.CleaningPreview
import dev.rivulet.app.logic.CleaningStep
import dev.rivulet.app.logic.ComponentRemoval
import dev.rivulet.app.logic.ConfigPatch
import dev.rivulet.app.logic.FollowedFile
import dev.rivulet.app.logic.ImportPlan
import dev.rivulet.app.logic.Profile
import dev.rivulet.app.logic.SourceEdit
import dev.rivulet.control.ErrorCode
import dev.rivulet.control.Methods
import dev.rivulet.control.ProcessEffect
import dev.rivulet.control.ProcessStep
import dev.rivulet.control.RpcException
import dev.rivulet.control.SubscriptionPreview
import dev.rivulet.control.call
import dev.rivulet.control.get
import dev.rivulet.control.string
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * Node sources (`subscriptions`) for the nodes page and a source's screen: the file to write
 * into, the source shown with its cleaning being edited and what the kernel previews of it,
 * adding a source, changing its settings and removing it. The macOS App's `NodesModel`, the
 * part about node sources. Writes go into the file; the first makes a provider's configuration
 * the user's own ([KernelStore.apply]).
 */
class SourcesModel(val store: KernelStore, private val scope: CoroutineScope) {
    enum class Tab(private val localized: () -> String) {
        Nodes({ Phrase.kind("node") }), Cleaning({ tr(S.filters_tab) }), Settings({ tr(S.settings) });

        val title: String get() = localized()
    }

    var effective: JsonElement by mutableStateOf(JsonNull)
        private set

    /** As the file has it, or will once a provider's configuration is the user's own. */
    var file: JsonElement by mutableStateOf(JsonNull)
        private set
    private var provided = false
    var fromFile by mutableStateOf(false)
        private set
    private var generation: Long? = null

    /** The source shown on its screen. Tests clear it to stand in for a process ended in the
     * background. */
    var source: String? by mutableStateOf(null)
        internal set
    var tab by mutableStateOf(Tab.Nodes)

    /** The steps being edited, for [source]. */
    var cleaning: List<CleaningStep> by mutableStateOf(emptyList())
        private set
    private var cleaningBase: List<ProcessStep> = emptyList()
    var preview: CleaningPreview? by mutableStateOf(null)
        private set
    var previewError: String? by mutableStateOf(null)
        private set
    private var previewJob: Job? = null

    var saving by mutableStateOf(false)
        private set
    var error: String? by mutableStateOf(null)
        private set

    /** What was changed of its settings and is not saved: null what is taken out. The rest stays as
     * the file has it, whatever becomes of that meanwhile. */
    private var changes: Map<String, JsonElement?> by mutableStateOf(emptyMap())
    private var joins: Map<String, Boolean> by mutableStateOf(emptyMap())
    var settingsError: String? by mutableStateOf(null)
        private set

    suspend fun load() {
        if (!store.runs) store.loadConfig()
        val v = runCatching { store.connection.call(Methods.configGet) }.getOrNull() ?: return
        effective = v.config
        val base = ChangeBase(v)
        file = base.config
        provided = base.provided
        fromFile = v.file.fromFile
        generation = v.generation
        if (!cleaningEdited) resetCleaning()
    }

    /** Shows [tag]; [fresh] drops an edit left from before (the screen opened anew). */
    fun open(tag: String, tab: Tab = Tab.Nodes, fresh: Boolean = false) {
        if (source != tag || fresh) {
            source = tag
            discard()
        }
        this.tab = tab
        scope.launch {
            load()
            store.loadSubscriptions()
            store.loadFacts()
        }
    }

    // MARK: Reading

    /** The source's steps as in effect. */
    fun savedSteps(tag: String): List<ProcessStep> = Cleaning.steps(Cleaning.source(tag, effective))

    /** The source as [file] has it. */
    fun sourceValue(tag: String): JsonObject? = Cleaning.source(tag, file) as? JsonObject

    val cleaningEdited: Boolean get() = cleaning.map { it.step } != cleaningBase

    /** Each step's effect on the last content: as the kernel last ran the saved steps, or as it
     * previewed the edited ones. */
    fun effects(tag: String): List<ProcessEffect?> {
        val p = preview
        if (cleaningEdited && p != null && p.name == tag) return Cleaning.effects(p.steps, cleaning, p.effects)
        return Cleaning.effects(savedSteps(tag), cleaning, store.subscription(tag)?.process.orEmpty())
    }

    /** The source a node comes from, when it is a source's. */
    fun sourceOf(tag: String): String? = store.sourceOf(tag)

    /** Names a download can go through: groups and nodes, not the source itself. */
    fun referable(except: String): List<String> = store.summary.components.map { it.name }.filter { it != except }

    // MARK: Cleaning

    fun editCleaning(steps: List<CleaningStep>) {
        cleaning = steps
        schedulePreview()
    }

    fun resetCleaning() {
        cleaningBase = source?.let(::savedSteps).orEmpty()
        cleaning = cleaningBase.map(CleaningStep::of)
        preview = null
        previewError = null
        error = null
    }

    /** Runs the edited steps on the source's last content a moment after the last edit
     * (`subscription.preview`: nothing is downloaded or written). Steps after one that is not
     * complete yet are left out. */
    private fun schedulePreview() {
        previewJob?.cancel()
        val tag = source
        // The last content is the one in use's.
        if (tag == null || !cleaningEdited || !store.runs) {
            preview = null
            previewError = null
            return
        }
        val steps = cleaning.takeWhile { it.problem == null }.map { it.step }
        if (preview?.name == tag && preview?.steps == steps) return
        previewJob = scope.launch {
            delay(250)
            try {
                val r = store.connection.call(Methods.subscriptionPreview, SubscriptionPreview(name = tag, process = steps))
                preview = CleaningPreview(tag, steps, r.process)
                previewError = null
            } catch (e: Exception) {
                // No content yet to try the steps on: nothing to show, nothing wrong.
                previewError = if (e is RpcException && e.code == ErrorCode.NOT_FOUND) null else KernelStore.message(e)
            }
        }
    }

    /** Opens the source's cleaning with a new step for this node: dropping it, or renaming it
     * (the new name to fill in). */
    fun cleanNode(tag: String, rename: Boolean) {
        val src = sourceOf(tag) ?: return
        open(src, Tab.Cleaning)
        val name = Cleaning.short(tag, src)
        val exact = Cleaning.exact(name)
        val step = if (rename) CleaningStep(CleaningStep.Kind.Rename, renames = listOf(exact to name)) else CleaningStep(CleaningStep.Kind.Exclude, pattern = exact)
        editCleaning(cleaning + step)
    }

    /** Writes the edited steps into the file (the rest of the file as it is). */
    fun saveCleaning() {
        val tag = source ?: return
        if (cleaning.any { it.problem != null }) return
        val steps = cleaning.map { it.step }
        error = null
        write({ Cleaning.replacing(steps, tag, file)?.let(::ops) ?: missing(tag) }, { error = it }) { resetCleaning() }
    }

    // MARK: Settings

    /** The settings of [source] as they are being edited; null when [file] does not have it. */
    val settings: JsonObject?
        get() = source?.let(::sourceValue)?.let { was -> JsonObject(changes.entries.fold(was.toMap()) { v, (key, now) -> if (now == null) v - key else v + (key to now) }) }

    /** Its groups as they are being edited ([takenBy]). */
    val settingsGroups: Map<String, Boolean> get() = source?.let(::takenBy).orEmpty().mapValues { (group, takes) -> joins[group] ?: takes }

    val settingsEdited: Boolean get() = source?.let { settings != sourceValue(it) || settingsGroups != takenBy(it) } == true

    /** Whether anything here waits to be saved. */
    val edited: Boolean get() = cleaningEdited || settingsEdited

    fun setSetting(key: String, value: String) {
        changes += key to value.ifEmpty { null }?.let(::JsonPrimitive)
    }

    fun setGroup(group: String, takes: Boolean) {
        joins += group to takes
    }

    fun resetSettings() {
        changes = emptyMap()
        joins = emptyMap()
        settingsError = null
    }

    /** Gives up all that waits to be saved. */
    fun discard() {
        resetCleaning()
        resetSettings()
    }

    // MARK: Sources

    /** The other device's groups in a followed configuration, and whether each takes the source
     * [tag]: they have no editor of their own here to put it into them. */
    fun takenBy(tag: String): Map<String, Boolean> =
        if (FollowedFile.follows(file)) FollowedFile.memberOf(file, effective, "subscriptions", tag) else emptyMap()

    /** Writes the settings as edited (and a new name, renamed everywhere) into the file, and in a
     * followed configuration which groups take it. */
    fun saveSettings() {
        val tag = source ?: return
        val typed = settings ?: return
        val value = ImportPlan.address(typed["url"].string.orEmpty())?.takeIf { typed["type"].string == "remote" }?.let { JsonObject(typed + ("url" to JsonPrimitive(it))) } ?: typed
        val takenBy = settingsGroups
        val renamed = Profile.name(value) ?: tag
        settingsError = null
        write({ (if (FollowedFile.follows(file)) FollowedFile.saveSource(file, value, tag, takenBy) else SourceEdit.replacing(tag, value, file)) ?: missing(tag) }, { settingsError = it }) {
            if (renamed != tag) source = renamed
            resetSettings()
        }
    }

    /** Deleting the source from the file; null in a followed configuration, whose groups the
     * kernel takes it out of. */
    fun removal(tag: String): ComponentRemoval? = if (FollowedFile.follows(file)) null else ComponentRemoval(tag, "subscriptions", file, store.catalog)

    /** Removes the source from the file, once the user agreed to what goes with it. */
    fun deleteSource(tag: String, done: () -> Unit) {
        settingsError = null
        write({ withoutSource(tag) }, { settingsError = it }, done)
    }

    /** From its menu, where nothing of it is open to say in what went wrong. */
    fun deleteListed(tag: String) = write({ withoutSource(tag) }, { store.actionError = tr(S.deletion_failed, it) }) {}

    private fun withoutSource(tag: String) = if (sourceValue(tag) == null) missing(tag) else removal(tag)?.ops ?: FollowedFile.remove(file, tag)

    private fun ops(next: JsonElement) = ConfigPatch.ops(file, next)

    private fun missing(tag: String): Nothing = error(tr(S.configuration_file_doesn_t_contain, tag))

    /** Writes [change] to the file; a provider's configuration is asked about first, and stays as
     * it is when they would rather not. */
    private fun write(change: () -> List<JsonElement>, failed: (String) -> Unit, then: () -> Unit) {
        if (saving) return
        saving = true
        scope.launch {
            try {
                val ops = change()
                if (ops.isEmpty()) {
                    then()
                } else if (store.apply(BoundPatch.file(ops, generation, provided))) {
                    load()
                    store.loadSubscriptions()
                    then()
                }
            } catch (e: Exception) {
                failed(KernelStore.message(e))
            }
            saving = false
        }
    }
}
