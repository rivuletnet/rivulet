package dev.rivulet.app.model

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.rivulet.app.logic.BoundPatch
import dev.rivulet.app.logic.ChangeBase
import dev.rivulet.app.logic.ComponentChange
import dev.rivulet.app.logic.FollowedFile
import dev.rivulet.app.logic.Profile
import dev.rivulet.app.logic.RuleSetDraft
import dev.rivulet.control.Methods
import dev.rivulet.control.PlanRequest
import dev.rivulet.control.array
import dev.rivulet.control.call
import dev.rivulet.control.get
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

/**
 * One rule set being added ([name] null), edited or deleted (the macOS App's `RuleSetEditor`),
 * against the configuration as it was when opened. A picked file is copied beside the
 * configuration when it is saved, as the kernel reads no other app's files.
 */
class RuleSetEditor(private val rules: RulesModel, val name: String?, private val scope: CoroutineScope, private val io: CoroutineDispatcher = Dispatchers.IO) {
    /** A file picked elsewhere: its name and content. */
    class Picked(val name: String, val bytes: ByteArray)

    private var generation = 0L
    private var base: String? = null
    private var provided = false
    private var names: Set<String> = emptySet()
    private var initial: RuleSetDraft? by mutableStateOf(null)
    var draft by mutableStateOf(RuleSetDraft())

    var picked: Picked? by mutableStateOf(null)
        private set
    var error: String? by mutableStateOf(null)
    var busy by mutableStateOf(false)
        private set

    val ready: Boolean get() = initial != null
    val changed: Boolean get() = ready && (draft != initial || picked != null)
    val problem: String? get() = if (name == null && draft.key in names) tr(S.name_already_taken) else draft.problem

    /** Reads the rule set as the configuration has it; [again], for what it has of it since.
     * [kept] is what was typed before the system ended the app. */
    fun load(again: Boolean = false, kept: RuleSetDraft? = null) {
        if (ready && !again || busy) return
        busy = !again
        error = null
        scope.launch {
            try {
                read()
                if (kept != null) draft = kept
            } catch (e: Exception) {
                error = KernelStore.message(e)
            }
            if (!again) busy = false
        }
    }

    /** The configuration changed: what is not being edited is shown as it is now. */
    internal fun settle() {
        if (name != null && ready && !changed && !busy) load(again = true)
    }

    /** Back to what the file has. */
    fun discard() {
        picked = null
        draft = initial ?: return
        error = null
    }

    private suspend fun read() {
        val v = rules.store.connection.call(Methods.configGet)
        if (!v.file.fromFile || v.file.path == null) error(tr(S.current_configuration_is_read_only))
        val effective = v.config["rule_sets"].array.orEmpty()
        val given = ChangeBase(v)
        // One that follows another device has only the user's additions in its file: its rule sets
        // are the ones in effect, which are only shown.
        val file = if (FollowedFile.follows(v.file.config)) effective else given.config["rule_sets"].array.orEmpty()
        provided = given.provided
        if (name != null) {
            val entry = file.firstOrNull { Profile.name(it) == name }
            if (entry == null || entry != effective.firstOrNull { Profile.name(it) == name }) error(tr(S.rule_set_changed_or_has_temporary_changes))
            draft = RuleSetDraft.of(entry)
        }
        names = (file + effective).mapNotNull(Profile::name).toSet()
        generation = v.generation
        base = v.file.path
        initial = draft
    }

    /** Takes a file for the local source, its format told by its name. */
    fun pick(file: Picked) {
        picked = file
        draft = draft.copy(
            remote = false, path = file.name, format = RuleSetDraft.formatOf(file.name) ?: draft.format,
            name = if (name == null && draft.key.isEmpty()) file.name.substringBeforeLast('.') else draft.name,
        )
    }

    /** A path typed by hand is no longer the picked file's. */
    fun path(text: String) {
        picked = null
        draft = draft.copy(path = text)
    }

    /** Writes it into the configuration, or with [removing] deletes it there; [done] with the
     * version it was changed from and what was made of it. */
    fun save(removing: Boolean = false, failed: () -> Unit = {}, done: (base: Long, made: KernelStore.Made) -> Unit) {
        if (busy || !ready || (if (removing) name == null else !changed || problem != null)) return failed()
        busy = true
        error = null
        scope.launch {
            var copy: String? = null
            try {
                val file = picked?.takeIf { !removing && !draft.remote }
                if (file != null) copy = withContext(io) { rules.store.folder.keep(checkNotNull(base), file.name, file.bytes) }
                val d = if (copy != null) draft.copy(path = "${ConfigFolder.RULE_SETS}/$copy") else draft
                val from = generation
                val made = write(removing, d)
                if (made != null) {
                    copy = null
                    picked = null
                    initial = draft
                    rules.load()
                    busy = false
                    done(from, made)
                } else failed()
            } catch (e: Exception) {
                error = KernelStore.message(e)
                failed()
            }
            // Nothing refers to it.
            copy?.let { withContext(io) { rules.store.folder.drop(checkNotNull(base), it) } }
            busy = false
        }
    }

    /** Null when a provider's configuration is to stay as it is. */
    private suspend fun write(removing: Boolean, d: RuleSetDraft): KernelStore.Made? {
        val op = ComponentChange.op(if (removing) "remove" else "upsert", "rule_sets", name ?: d.key, if (removing) null else d.value)
        val patch = BoundPatch.file(listOf(op), generation, provided)
        val plan = rules.store.connection.call(Methods.configPlan, PlanRequest(variant = PlanRequest.Variant.Patch(patch.json), target = patch.target))
        if (plan.baseGeneration != generation) error(tr(S.configuration_updated_reopen_the_rule_set))
        if (plan.invalidated.orEmpty().isNotEmpty()) error(tr(S.resolve_temporary_changes_first_to_avoid_invalidating))
        return rules.store.made(patch, path = base)
    }
}
