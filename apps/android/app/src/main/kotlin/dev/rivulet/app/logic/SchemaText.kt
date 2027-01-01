package dev.rivulet.app.logic

import android.content.res.AssetManager
import dev.rivulet.app.Language
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.get
import dev.rivulet.control.string
import kotlinx.serialization.json.JsonElement

/** Only schema annotations reach this lookup. Identifiers and configuration values stay raw. */
internal object SchemaText {
    private lateinit var translations: Lazy<JsonElement?>

    fun install(assets: AssetManager) {
        translations = lazy {
            runCatching {
                assets.open("schema-text.json").bufferedReader().use { RivuletJson.parseToJsonElement(it.readText()) }
            }.getOrNull()
        }
    }

    fun annotation(original: String): String {
        val language = Language.locale.language
        if (language == "zh" || original.isEmpty() || !::translations.isInitialized) return original
        return translations.value[original][language].string ?: original
    }
}
