package dev.rivulet.app

import android.app.LocaleManager
import android.content.Context
import android.content.res.Configuration
import android.os.Build
import android.os.LocaleList
import android.util.AtomicFile
import androidx.annotation.PluralsRes
import androidx.annotation.StringRes
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.rivulet.app.system.NotificationChannels
import dev.rivulet.app.vpn.RivuletVpnService
import java.io.File
import java.util.Locale
import java.util.ServiceLoader

/** A process may format messages with no Activity, including at boot in :vpn. */
internal interface Messages {
    fun get(@StringRes id: Int): String
    fun plural(@PluralsRes id: Int, count: Int): String
}

private val standalone by lazy { ServiceLoader.load(Messages::class.java).single() }

internal fun tr(@StringRes id: Int, vararg values: Any?): String {
    val pattern = (Language.messages ?: standalone).get(id)
    return if (values.isEmpty()) pattern else String.format(Language.locale, pattern, *values)
}

internal fun quantity(@PluralsRes id: Int, count: Int): String =
    (Language.messages ?: standalone).plural(id, count)

internal object Language {
    val choices = listOf("system", "zh", "en", "ru")
    var choice by mutableStateOf("system")
        private set
    var locale by mutableStateOf(Locale.SIMPLIFIED_CHINESE)
        private set
    var messages by mutableStateOf<Messages?>(null)
        private set

    fun resolve(preferences: List<Locale>): Locale = preferences.firstNotNullOfOrNull {
        when (it.language) {
            "zh" -> Locale.SIMPLIFIED_CHINESE
            "ru", "en" -> it.stripExtensions()
            else -> null
        }
    } ?: Locale.ENGLISH

    val manual: String get() = "https://rivuletnet.github.io/rivulet/" + when (locale.language) {
        "zh" -> ""
        else -> "${locale.language}/"
    }

    // Android 12 lacks app locales. Give framework and Compose controls the same
    // resources as our own labels without changing the application's system locale list.
    fun attach(activity: android.app.Activity) {
        if (Build.VERSION.SDK_INT < 33) {
            activity.applyOverrideConfiguration(Configuration().apply { setLocale(Language.locale) })
        }
    }

    private fun file(context: Context) = AtomicFile(File(context.noBackupFilesDir, "language"))

    /** Android 13 shares the choice with system settings. On Android 12 the pages write it
     * locally and tell the already bound VPN process to reread it, just as for permissions. */
    fun select(app: RivuletApplication, value: String) {
        require(value in choices)
        if (Build.VERSION.SDK_INT >= 33) {
            app.getSystemService(LocaleManager::class.java).applicationLocales = when (value) {
                "system" -> LocaleList.getEmptyLocaleList()
                "zh" -> LocaleList.forLanguageTags("zh-Hans")
                else -> LocaleList.forLanguageTags(value)
            }
        } else {
            val file = file(app)
            val stream = try { file.startWrite() } catch (_: java.io.IOException) { return }
            try {
                stream.write(value.toByteArray())
                file.finishWrite(stream)
            } catch (error: java.io.IOException) {
                file.failWrite(stream)
                return
            }
        }
        refresh(app)
        app.link.recheck()
    }

    fun refresh(app: RivuletApplication) {
        val preferences = app.systemLanguages()
        val picked = if (Build.VERSION.SDK_INT >= 33) {
            app.getSystemService(LocaleManager::class.java).applicationLocales[0]?.language
        } else {
            runCatching { file(app).readFully().decodeToString() }.getOrNull()
        }
        choice = picked?.takeIf { it in choices } ?: "system"
        val next = resolve(if (choice == "system") preferences else listOf(Locale.forLanguageTag(choice)))
        if (next == locale && messages != null) return
        dev.rivulet.control.TextTable.language = next.language
        locale = next
        val context = app.createConfigurationContext(Configuration().apply { setLocale(next) })
        messages = object : Messages {
            override fun get(id: Int) = context.getString(id)
            override fun plural(id: Int, count: Int) = context.resources.getQuantityString(id, count, count)
        }
        NotificationChannels.create(app)
        val manager = app.getSystemService(android.app.NotificationManager::class.java)
        if (manager.getNotificationChannel(dev.rivulet.app.logic.Notices.Channel.Update.id) != null) NotificationChannels.createUpdate(app)
        if (manager.getNotificationChannel(RivuletVpnService.CHANNEL) != null) RivuletVpnService.createChannel(app)
    }
}
