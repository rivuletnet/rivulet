package dev.rivulet.app.model

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.rivulet.embed.OpenedShare
import dev.rivulet.embed.shareOpen
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

/**
 * The first use, a step at a time: a configuration, the connection, what there is to do next
 * (the macOS App's `FirstRun`). Held by the app and its step kept, so another app, the system's
 * dialogs or its end in the background leave it where it was.
 */
class GuideModel(
    private val store: KernelStore,
    private val controller: KernelController,
    private val settings: AppSettings,
    private val scope: CoroutineScope,
    importer: ImportFiles,
    pair: (String) -> Unit,
    /** Opens a sealed configuration with its passphrase; blocking. */
    open: (String, String) -> OpenedShare = ::shareOpen,
    /** Whether there is a configuration to start with. */
    private val configured: () -> Boolean,
) {
    enum class Step { Import, Connect, Use }

    val source: ImportModel = ImportModel(store, importer, scope, pair = pair, wasRead = { step = Step.Connect }, fresh = true, open = open)

    private var current by mutableStateOf(Step.entries.firstOrNull { it.name == settings.guideStep } ?: Step.Import)
    var step: Step
        get() = current
        private set(value) {
            current = value
            settings.guideStep = value.name
        }

    /** Something was given to go on with. */
    val begun: Boolean get() = source.preview != null || source.input.isNotEmpty()

    /** From 连接 until it is connected or cannot be. */
    var connecting by mutableStateOf(false)
        private set

    /** Connected, but the configuration leaves the phone's traffic alone. */
    var idle by mutableStateOf(false)
        private set

    /** The nodes were tested once after connecting. */
    var tested = false

    /** Shown: where it was left, or from the start when what it goes on with is not there. */
    fun begin() {
        step = if (step != Step.Import && source.preview == null && !configured()) Step.Import else step
    }

    /** 继续 on the first step: reads what was given, unless that was done. */
    fun next() {
        if (source.preview != null) step = Step.Connect else source.read()
    }

    /** A configuration came from elsewhere: another device's, or a file opened with the app. */
    fun imported() {
        source.clear()
        step = Step.Connect
    }

    /** Keeps what was read, then connects with [start], which may ask the system first. */
    fun connect(start: () -> Unit) {
        if (connecting) return
        connecting = true
        idle = false
        scope.launch {
            if (source.preview != null && !source.keep()) {
                connecting = false
                return@launch
            }
            // The user may have gone back meanwhile.
            if (!connecting) return@launch
            tested = false
            if (!store.status.isOpen) start()
        }
    }

    /** How the start goes; [vpn] is whether the phone's traffic is taken, null when nobody knows. */
    fun observe(state: RunState, vpn: Boolean?) {
        if (!connecting || source.keeping) return
        when (state) {
            RunState.Running -> {
                connecting = false
                idle = vpn == false
                if (!idle) step = Step.Use
            }
            is RunState.Failed -> connecting = false
            RunState.Unknown, RunState.Stopping, is RunState.Starting, is RunState.Stopped -> {}
        }
    }

    fun cancel() {
        if (!connecting) return
        connecting = false
        if (!store.status.isOpen) controller.stop()
    }

    /** A step back, or out of what this one is at; false on the first with nothing to end. */
    fun back(): Boolean {
        when (step) {
            Step.Import -> when {
                source.scanning -> source.stopScanning()
                source.reading -> source.cancel()
                else -> return false
            }
            Step.Connect -> if (connecting) cancel() else if (!source.keeping) step = Step.Import
            Step.Use -> step = Step.Connect
        }
        return true
    }

    /** 稍后再说: the home page leads back here. */
    fun later() {
        source.cancel()
        settings.onboarded = true
    }

    fun finish() {
        settings.guideDone = true
        settings.onboarded = true
        step = Step.Import
        source.clear()
    }
}
