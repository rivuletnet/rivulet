package dev.rivulet.app.model

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.rivulet.app.logic.AppScope
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

/**
 * Which apps enter the VPN, being chosen. Saving writes the device settings and, while the VPN
 * runs, builds it again: the system takes the list only with a new interface.
 */
class VpnAppsModel(
    private val store: KernelStore,
    private val controller: KernelController,
    private val scope: CoroutineScope,
    private val installed: (String) -> Boolean,
) {
    private var draft: AppScope? by mutableStateOf(null)

    /** As the device settings have it. */
    val saved: AppScope get() = AppScope.of(store.device?.settings)

    /** As the page shows it: the choice being made, else the saved one. */
    val shown: AppScope get() = draft ?: saved
    val changed: Boolean get() = !shown.same(saved)
    val editable: Boolean get() = store.deviceEditable

    /** Whether the VPN that runs was built with another list than the saved one. */
    val pending: Boolean
        get() = controller.apps?.let { !it.same(saved.on(installed)) } == true

    /** Why the choice cannot be saved; null when it can. */
    val problem: String?
        get() = shown.takeIf { it.mode == AppScope.Mode.Only }?.let {
            when {
                it.packages.isEmpty() -> tr(S.no_apps_selected)
                it.packages.none(installed) -> NONE_INSTALLED
                else -> null
            }
        }

    /** Set when the saved choice is "only" apps this phone does not have: no app enters. */
    val savedProblem: String? get() = NONE_INSTALLED.takeIf { saved.mode == AppScope.Mode.Only && saved.packages.none(installed) }

    /** The apps chosen stay chosen when the mode changes, also through [AppScope.Mode.All]. */
    fun choose(mode: AppScope.Mode) {
        draft = shown.copy(mode = mode)
    }

    /** Marks [packages] chosen or not. */
    fun set(packages: List<String>, on: Boolean) {
        draft = shown.copy(packages = if (on) (shown.packages + packages).distinct() else shown.packages - packages.toSet())
    }

    /** Drops what was not saved. */
    fun discard() {
        draft = null
    }

    fun save(done: () -> Unit) {
        val next = shown
        if (!changed || problem != null || !editable) return
        scope.launch {
            if (!store.changeDevice(next.changes(store.device?.settings))) return@launch
            draft = null
            reconnect()
            done()
        }
    }

    /** Builds the VPN again with the saved list. */
    fun reconnect() {
        if (controller.wanted) controller.restart()
    }

    companion object {
        val NONE_INSTALLED: String get() = tr(S.none_of_the_selected_apps_are_installed)
    }
}
