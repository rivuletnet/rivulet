package dev.rivulet.app.system

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.os.PowerManager
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

/** Whether the screen is on, from [start] to [stop]. */
class ScreenLight(private val context: Context) {
    var on by mutableStateOf(true)
        private set

    private val receiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            on = intent.action == Intent.ACTION_SCREEN_ON
        }
    }

    fun start() {
        context.registerReceiver(receiver, IntentFilter(Intent.ACTION_SCREEN_ON).apply { addAction(Intent.ACTION_SCREEN_OFF) })
        on = context.getSystemService(PowerManager::class.java).isInteractive
    }

    fun stop() {
        runCatching { context.unregisterReceiver(receiver) }
    }
}
