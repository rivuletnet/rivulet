package dev.rivulet.app.ui

import android.Manifest
import android.os.Build
import androidx.activity.compose.LocalActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.platform.LocalContext
import androidx.core.app.NotificationManagerCompat
import androidx.lifecycle.compose.LifecycleResumeEffect
import dev.rivulet.app.model.AppSettings
import dev.rivulet.app.system.Background

/** Whether the system shows the app's notifications, and how to have it do so. */
internal class NotificationAsk(val allowed: Boolean, val ask: () -> Unit)

/** The system's own question while it still shows one, else its settings. */
@Composable
internal fun rememberNotificationAsk(settings: AppSettings): NotificationAsk {
    val context = LocalContext.current
    val activity = LocalActivity.current
    fun allowed() = NotificationManagerCompat.from(context).areNotificationsEnabled()
    var on by remember { mutableStateOf(allowed()) }
    LifecycleResumeEffect(Unit) {
        on = allowed()
        onPauseOrDispose {}
    }
    val request = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
        on = allowed()
        settings.notificationsRefused = !granted && activity?.shouldShowRequestPermissionRationale(Manifest.permission.POST_NOTIFICATIONS) == false
    }
    return NotificationAsk(on) {
        // Android 12 posts notifications without asking.
        if (Build.VERSION.SDK_INT >= 33 && !settings.notificationsRefused) request.launch(Manifest.permission.POST_NOTIFICATIONS)
        else Background.open(context, Background.notificationSettings(context))
    }
}
