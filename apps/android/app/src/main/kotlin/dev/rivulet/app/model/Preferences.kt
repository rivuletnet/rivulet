package dev.rivulet.app.model

import android.content.Context
import android.content.SharedPreferences
import androidx.compose.runtime.mutableStateOf
import kotlin.properties.ReadWriteProperty
import kotlin.reflect.KProperty

/**
 * Preferences the screens can observe, kept in the file [name]. One process alone opens a file:
 * the system's SharedPreferences writes the whole of it from what the process read at first, so
 * a second one would put back what the first has changed since.
 */
abstract class Preferences(context: Context, name: String) {
    protected val prefs: SharedPreferences = context.getSharedPreferences(name, Context.MODE_PRIVATE)

    protected fun pref(key: String, default: String) = kept(prefs.getString(key, default) ?: default) { putString(key, it) }

    protected fun pref(key: String, default: Boolean) = kept(prefs.getBoolean(key, default)) { putBoolean(key, it) }

    protected fun pref(key: String, default: Long) = kept(prefs.getLong(key, default)) { putLong(key, it) }

    private fun <T> kept(first: T, put: SharedPreferences.Editor.(T) -> Unit) = object : ReadWriteProperty<Any?, T> {
        private val state = mutableStateOf(first)

        override fun getValue(thisRef: Any?, property: KProperty<*>): T = state.value

        override fun setValue(thisRef: Any?, property: KProperty<*>, value: T) {
            state.value = value
            prefs.edit().apply { put(value) }.apply()
        }
    }
}
