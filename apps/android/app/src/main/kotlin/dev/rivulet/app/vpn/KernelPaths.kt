package dev.rivulet.app.vpn

import android.content.Context
import java.io.File

/** Where the built-in kernel keeps its files, all in the app's private storage. */
class KernelPaths(context: Context) {
    /** The configuration; edits made through the control interface are written back here. */
    val config = File(context.filesDir, "config/config.jsonc")
    val state = File(context.filesDir, "state")
    val cache = File(context.cacheDir, "kernel")

    /** Holds `control.sock`; the whole path must stay well under 100 bytes. */
    val runtime = File(context.filesDir, "run")
    val socket = File(runtime, "control.sock")

    fun create() {
        listOf(config.parentFile!!, state, cache, runtime).forEach { it.mkdirs() }
    }
}
