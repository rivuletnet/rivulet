package dev.rivulet.app.model

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import android.content.ContentResolver
import android.net.Uri
import android.provider.OpenableColumns
import dev.rivulet.app.logic.Phrase
import dev.rivulet.control.ConfigImportInput
import dev.rivulet.control.ConfigImportPreview
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.RpcError
import dev.rivulet.control.RpcException
import dev.rivulet.embed.EmbedException
import kotlinx.serialization.SerialName
import kotlinx.serialization.Serializable
import java.io.File
import dev.rivulet.embed.firstProfile as kernelFirstProfile
import dev.rivulet.embed.profileNames as kernelProfileNames
import dev.rivulet.embed.selectedConfig as kernelSelectedConfig
import dev.rivulet.embed.tunPlan as kernelTunPlan

/** A complete, checked-on-install profile returned by the embedded importer. */
@Serializable
class FirstProfile(
    @SerialName("config_text") val configText: String,
    val preview: ConfigImportPreview,
    @SerialName("nodes_only") val nodesOnly: Boolean,
    /** What to call it, for one from an address. */
    val name: String? = null,
)

/**
 * The configuration files while the kernel is not running: a file from the system file
 * picker, another app's share sheet or a file manager read in, converted and checked by the
 * embedded kernel (the iOS App's `ConfigFile`).
 */
class ConfigImport(
    private val resolver: ContentResolver,
    private val config: File,
    private val state: File,
    private val scratch: File,
) : ImportFiles {
    sealed interface Result {
        /** Kept as the configuration [name], which follows one of the paired device [from] when
         * given, or [nodes] nodes added to it. What was at its address was here already as
         * [existing], a configuration or a subscription, and is up to date now. */
        data class Imported(val name: String, val vpn: Boolean, val nodes: Int = 0, val from: String? = null, val existing: String? = null,
            /** The configuration that was in use before, when another was. */
            val replaced: String? = null) : Result

        data class Invalid(val name: String, val reason: String) : Result
    }

    /** A file read and checked: its text, and whether it has a tun inbound. */
    sealed interface Checked {
        data class Ok(val file: String, val text: String, val vpn: Boolean) : Checked

        data class Failed(val result: Result.Invalid) : Checked
    }

    /** The file's display name, as the other app gave it. */
    fun name(uri: Uri): String =
        runCatching {
            resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
                if (c.moveToFirst()) c.getString(0) else null
            }
        }.getOrNull() ?: uri.lastPathSegment?.substringAfterLast('/') ?: tr(S.configuration_file)

    /** A file's name and text; blocking, call it off the main thread. */
    override fun readText(uri: Uri): Pair<String, String> {
        val buffer = java.io.ByteArrayOutputStream()
        val name = try {
            val name = name(uri)
            (resolver.openInputStream(uri) ?: throw java.io.IOException()).use { src ->
                val chunk = ByteArray(64 * 1024)
                while (buffer.size() <= LIMIT) {
                    val n = src.read(chunk)
                    if (n < 0) break
                    buffer.write(chunk, 0, n)
                }
            }
            name
        } catch (e: Exception) {
            // Moved or deleted, or the app that shared it no longer lets us read it.
            throw java.io.IOException(tr(S.can_t_read_file), e)
        }
        if (buffer.size() > LIMIT) throw java.io.IOException(Phrase.bare(Phrase.reason("download.too_large")))
        return name to buffer.toString(Charsets.UTF_8.name())
    }

    /** Checks [text] with the kernel (the same checks as starting): whether it has a tun
     * inbound; blocking. */
    override fun check(name: String, text: String): Checked {
        scratch.mkdirs()
        val candidate = File(scratch, "import.jsonc")
        return try {
            candidate.writeText(text)
            val vpn = kernelTunPlan(candidate.path, state.path) != null
            Checked.Ok(name, text, vpn)
        } catch (e: EmbedException) {
            // The kernel names the file it read, which is the scratch copy.
            Checked.Failed(Result.Invalid(name, e.said()?.let(KernelStore::message) ?: (e.message ?: e.toString()).replace(candidate.path, name)))
        } finally {
            candidate.delete()
        }
    }

    /** The configurations there are, while the kernel is not running. */
    fun names(): List<String> = if (selected().exists()) runCatching { kernelProfileNames(config.path) }.getOrDefault(listOf(DEFAULT)) else emptyList()

    /** The file of the configuration [name], while the kernel is not running: the one it is started
     * with comes first in [names], the others are beside it; blocking. */
    fun text(name: String): String = (if (name == names().firstOrNull()) config else File(config.parentFile, "profiles/$name.jsonc")).readText()

    /** What the kernel converts [input] (`config.import`'s params) to, without it running;
     * blocking. */
    override fun convert(input: ConfigImportInput): FirstProfile = RivuletJson.decodeFromString(
        FirstProfile.serializer(),
        kernelFirstProfile(RivuletJson.encodeToString(ConfigImportInput.serializer(), input)),
    )

    /** The configuration the next start reads: the one switched to last, else the one it is started with. */
    fun selected(): File = runCatching { File(kernelSelectedConfig(config.path)) }.getOrDefault(config)

    /** Whether there is a configuration to start with: imported, or followed from another device. */
    val any: Boolean get() = selected().isFile

    companion object {
        const val LIMIT = 16L * 1024 * 1024

        /** What the kernel calls the file it is started with while that has no name. */
        const val DEFAULT = "默认"
    }
}

/** Why the kernel's library refused something, as a call to the kernel would have said it. */
fun EmbedException.said(): RpcException? = (this as? EmbedException.Refused)?.let {
    runCatching { RpcException(RivuletJson.decodeFromString(RpcError.serializer(), it.message!!)) }.getOrNull()
}

/** What importing needs of the files and the embedded kernel; the tests stand in for it. */
interface ImportFiles {
    /** A file's name and text; blocking. */
    fun readText(uri: Uri): Pair<String, String>

    /** Checks a configuration's text as starting would: whether it has a tun inbound. */
    fun check(name: String, text: String): ConfigImport.Checked

    /** What the embedded kernel converts `config.import`'s params to. */
    fun convert(input: ConfigImportInput): FirstProfile
}
