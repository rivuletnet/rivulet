package dev.rivulet.app.ui

import android.content.Context
import android.content.Intent
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.CheckCircle
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.LifecycleResumeEffect
import dev.rivulet.app.model.AppSettings
import dev.rivulet.app.system.Background

/**
 * What keeps the VPN on with the screen off, each set on a page of the system's. HyperOS stops
 * apps that may not start themselves and limits them by a battery policy, and no app can read
 * either, so once its page was opened the user says that it is set.
 */
internal class KeepAlive(private val settings: AppSettings, private val exempt: Boolean, xiaomi: Boolean) {
    class Item(val title: String, val done: Boolean, val opened: Boolean, val pages: (Context) -> List<Intent>, val open: () -> Unit = {}, val set: ((Boolean) -> Unit)? = null)

    val items: List<Item> = buildList {
        if (xiaomi) {
            add(Item("允许自启动", settings.autostartSet, settings.autostartOpened, Background::autostart, { settings.autostartOpened = true }) { settings.autostartSet = it })
            add(Item("省电策略选「无限制」", settings.batteryPolicySet, settings.batteryPolicyOpened, Background::batteryPolicy, { settings.batteryPolicyOpened = true }) { settings.batteryPolicySet = it })
        }
        add(Item("允许在后台运行", exempt, false, Background::batteryOptimization))
    }

    val done: Boolean get() = items.all { it.done }
}

/** Read again on the way back from the system's settings. */
@Composable
internal fun rememberKeepAlive(settings: AppSettings, xiaomi: Boolean): KeepAlive {
    val context = LocalContext.current
    var exempt by remember { mutableStateOf(Background.ignoringBatteryOptimizations(context)) }
    LifecycleResumeEffect(Unit) {
        exempt = Background.ignoringBatteryOptimizations(context)
        onPauseOrDispose {}
    }
    return KeepAlive(settings, exempt, xiaomi)
}

internal const val KEEP_ALIVE = "锁屏后保持连接"

@Composable
fun KeepAliveScreen(settings: AppSettings, xiaomi: Boolean, padding: PaddingValues) {
    val context = LocalContext.current
    val keep = rememberKeepAlive(settings, xiaomi)
    LazyColumn(Modifier.fillMaxSize(), contentPadding = formPadding(padding)) {
        item {
            FormSection {
                keep.items.forEachIndexed { i, item ->
                    if (i > 0) FormDivider()
                    val open = {
                        Background.open(context, item.pages(context))
                        item.open()
                    }
                    FormRow(onClick = open, minHeight = 64.dp) {
                        Text(item.title, Modifier.weight(1f), style = MaterialTheme.typography.bodyLarge, color = Data.colors.t1)
                        when {
                            item.done -> Done()
                            item.opened -> QuietButton(onClick = { item.set?.invoke(true) }) { Text("设好了") }
                            else -> QuietButton(onClick = open) { Text("去设置") }
                        }
                    }
                }
            }
        }
    }
}

/** The mark of what is done. */
@Composable
internal fun Done() = Icon(Icons.Rounded.CheckCircle, contentDescription = "已完成", tint = Data.colors.ok, modifier = Modifier.padding(horizontal = 6.dp).size(24.dp))
