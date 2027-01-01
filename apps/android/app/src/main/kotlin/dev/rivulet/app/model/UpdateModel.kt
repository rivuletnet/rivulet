package dev.rivulet.app.model

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import android.content.Intent
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import dev.rivulet.app.logic.HomeNotice
import dev.rivulet.app.logic.NoticeTone
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.logic.UpdateLook
import dev.rivulet.control.AppRelease
import java.io.File
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.filterNotNull
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull

/** What the system does with a package of the app; the tests stand in for it. */
interface AppPackages {
    /** Whether the user lets this app install, which the system's settings ask. */
    val allowed: Boolean

    /**
     * Puts [release] in place of the app that runs, which ends it: this returns only when the user
     * did not want it after all. Throws [Refused] when it cannot be. [confirm] hands any system prompt
     * to the foreground activity before another tap can replace this session.
     */
    suspend fun install(file: File, release: AppRelease, confirm: suspend (Intent) -> Unit)

    class Refused(message: String) : Exception(message)
}

/** Telling of a newer version and putting it in place. What the kernel knows of it is the store's. */
class UpdateModel(
    val store: KernelStore, private val settings: AppSettings, private val scope: CoroutineScope, private val packages: AppPackages,
    /** Takes away the notification, which has nothing to add any more. */
    private val clear: () -> Unit,
) {
    /** What it brings is shown. */
    var open by mutableStateOf(false)
        private set
    var busy by mutableStateOf(false)
        private set

    /** Why the last try failed. */
    var error: String? by mutableStateOf(null)
        private set

    /** The system's page where the user lets this app install is to be opened, or is open. */
    var asking by mutableStateOf(false)
        private set
    private var installing: Job? = null

    // Package verification can finish while the app is paused or being
    // recreated. Keep the request, never the activity, until it can launch.
    internal class Confirmation(val intent: Intent) {
        val launched = CompletableDeferred<Unit>()
    }

    internal var confirmation by mutableStateOf<Confirmation?>(null)
        private set

    internal fun present(request: Confirmation, start: (Intent) -> Unit) {
        if (confirmation !== request) return
        confirmation = null
        runCatching { start(request.intent) }.fold(request.launched::complete, request.launched::completeExceptionally)
    }

    private suspend fun confirm(intent: Intent) {
        val request = Confirmation(intent)
        busy = true
        confirmation = request
        try {
            request.launched.await()
            busy = false
        } finally {
            if (confirmation === request) confirmation = null
        }
    }

    /** Among the home page's notices, which float once for each version. */
    val notice: HomeNotice?
        get() = store.updateNews?.version?.let {
            HomeNotice("update:$it", NoticeTone.Update, UpdateLook.new(it), target = Notices.Target.Update, untold = settings.updateTold != it && !open)
        }

    /** The notice floated, or what it is about was opened. */
    fun told() {
        settings.updateTold = store.updateNews?.version ?: return
        clear()
    }

    fun show() {
        open = true
        told()
    }

    fun close() {
        open = false
        if (!busy) error = null
    }

    fun install() {
        if (busy || asking) return
        val here = store.updateReady ?: return
        error = null
        if (!packages.allowed) {
            asking = true
            return
        }
        busy = true
        installing?.cancel()
        installing = scope.launch {
            try {
                packages.install(File(here.path), here.release, ::confirm)
                busy = false
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                busy = false
                error = (e as? AppPackages.Refused)?.message ?: tr(S.system_didn_t_finish_installation)
                open = true
            }
        }
    }

    /** Back from the system's page, which may have taken so long that the app had to start again. */
    fun answered() {
        asking = false
        if (!packages.allowed) return
        open = true
        scope.launch {
            withTimeoutOrNull(WAIT_MS) { snapshotFlow { store.updateReady }.filterNotNull().first() }
            install()
        }
    }

    private companion object {
        const val WAIT_MS = 15_000L
    }
}
