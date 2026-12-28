package dev.rivulet.app.ui

import android.view.WindowManager
import androidx.activity.compose.LocalActivity
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect

/** Keeps the window out of screenshots, recordings and the recent apps while shown. */
@Composable
internal fun NoScreenshots() {
    val window = LocalActivity.current?.window
    DisposableEffect(window) {
        val secure = WindowManager.LayoutParams.FLAG_SECURE
        val added = window != null && window.attributes.flags and secure == 0
        if (added) window.addFlags(secure)
        onDispose { if (added) window.clearFlags(secure) }
    }
}
