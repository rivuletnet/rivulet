package dev.rivulet.app.model

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.rivulet.app.logic.ConfigText
import dev.rivulet.control.ErrorCode
import dev.rivulet.control.Methods
import dev.rivulet.control.PlanRequest
import dev.rivulet.control.PlanTarget
import dev.rivulet.control.RpcException
import dev.rivulet.control.WritePatch
import java.security.MessageDigest
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/**
 * The text of [model]'s configuration being edited. The kernel checks what is typed, and writes it
 * only over the text that was opened. A file that cannot be used is edited the same way.
 */
class ConfigEditor(val model: ConfigModel, private val scope: CoroutineScope) {
    /** What was opened: the text, and of the configuration that runs the version it is of. */
    private class Base(val text: String, val path: String?, val generation: Long?)

    private var base: Base? by mutableStateOf(null)
    var draft: String? by mutableStateOf(null)
        private set
    val changed: Boolean by derivedStateOf { draft != base?.text }

    /** What the kernel finds wrong with [draft]. */
    var problems: List<ConfigText.Problem> by mutableStateOf(emptyList())
        private set

    /** The temporary modifications that end with it. */
    var ending by mutableStateOf(0)
        private set
    var checking by mutableStateOf(false)
        private set
    var saving by mutableStateOf(false)
        private set
    var error: String? by mutableStateOf(null)
        private set
    val ready: Boolean get() = changed && !checking && !saving && problems.isEmpty()
    private var check: Job? = null

    /** Shows the file as last read, unless there are changes to it here; of a configuration that
     * follows another device the whole, which is only looked at. */
    fun open() {
        val text = model.followedText ?: model.fileText ?: return
        if (saving || base != null && changed) return
        base = Base(text, model.path, model.generation)
        revert()
    }

    fun revert() {
        check?.cancel()
        checking = false
        draft = base?.text
        problems = model.wrong
        ending = 0
        error = null
    }

    fun edit(text: String) {
        if (text == draft) return
        draft = text
        if (!changed) return revert()
        error = null
        check?.cancel()
        checking = true
        check = scope.launch {
            // Once the typing pauses.
            delay(PAUSE_MS)
            val answer = runCatching { model.store.call(Methods.configPlan, PlanRequest(PlanRequest.Variant.Config(text), target = PlanTarget.Write)) }
            answer.exceptionOrNull()?.let { if (it is CancellationException) throw it }
            ending = answer.getOrNull()?.invalidated.orEmpty().size
            refuse(answer.exceptionOrNull())
            checking = false
        }
    }

    /** Shows why the kernel did not take the text: what is wrong in it, or else what happened. */
    private fun refuse(e: Throwable?) {
        val refused = e as? RpcException
        problems = refused?.error?.let(ConfigText::problems).orEmpty()
        error = when {
            e == null || problems.isNotEmpty() -> null
            refused?.code == ErrorCode.FILE_CHANGED || refused?.code == ErrorCode.GENERATION_CONFLICT -> tr(S.file_changed_elsewhere_not_overwritten)
            else -> KernelStore.message(e)
        }
    }

    fun save(done: () -> Unit) {
        val base = base ?: return
        val text = draft ?: return
        if (!ready) return
        saving = true
        error = null
        scope.launch {
            val store = model.store
            val runs = store.runs && store.status.isOpen
            try {
                val version = store.call(
                    Methods.configWrite,
                    WritePatch(
                        actor = KernelStore.ACTOR, config = text, baseSha256 = sha256(base.text),
                        baseGeneration = base.generation.takeIf { runs }, basePath = base.path.takeIf { runs },
                    ),
                )
                model.wrote(text, version.generation)
                this@ConfigEditor.base = Base(text, base.path, version.generation)
                revert()
                saving = false
                done()
                // One with thousands of nodes takes a while. The kernel says so with an event while it runs.
                if (!runs) store.changed()
                model.load()
            } catch (e: Exception) {
                if (e is CancellationException) throw e
                refuse(e)
            } finally {
                saving = false
            }
        }
    }

    private fun sha256(text: String) = MessageDigest.getInstance("SHA-256").digest(text.encodeToByteArray()).joinToString("") { "%02x".format(it) }

    private companion object {
        const val PAUSE_MS = 500L
    }
}
