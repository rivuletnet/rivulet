package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.InsightIcon
import dev.rivulet.control.InsightRow
import dev.rivulet.control.InsightSite
import dev.rivulet.control.InsightSubjectKind
import java.io.File
import java.util.Base64

/** Keep the original identifier intact for history, links and filters. */
object SiteNames {
    // Some older messages carry only a name, without the report's subject kind.
    fun isDomain(name: String) = '.' in name && ':' !in name
    fun title(name: String): String = if (isDomain(name)) name else historical(name)
    fun title(name: String, kind: InsightSubjectKind?): String = when (kind) {
        InsightSubjectKind.Domain -> name
        InsightSubjectKind.Service -> historical(name)
        else -> title(name)
    }

    /** What a site calls itself, of its rows. */
    fun called(rows: List<InsightRow>): String? = rows.firstNotNullOfOrNull { row -> row.siteName.takeIf { row.key.kind == InsightSubjectKind.Domain } }

    fun historical(id: String): String = tr(S.legacy_category, id.removePrefix("service:"))
}

/** The kernel decides registrability and eligibility. Never infer a source from observed hosts. */
fun InsightSite.iconSource(): String? =
    iconDomain?.takeIf { kind == InsightSubjectKind.Domain && it == name && validDomain(it) }

private fun validDomain(name: String): Boolean =
    name.length in 3..253 && '.' in name && name.substringAfterLast('.').any { it in 'a'..'z' } &&
        name.split('.').all { label ->
            label.length in 1..63 && !label.startsWith('-') && !label.endsWith('-') &&
                label.all { it in 'a'..'z' || it in '0'..'9' || it == '-' }
        }

private const val MAX_BYTES = 128 * 1024
private const val MAX_ENCODED = (MAX_BYTES + 2) / 3 * 4

fun InsightIcon.bytesFor(source: String): ByteArray? {
    if (service != source || domain != source) return null
    val encoded = image?.takeIf { it.length in 1..MAX_ENCODED } ?: return null
    return runCatching { Base64.getDecoder().decode(encoded) }.getOrNull()?.takeIf { it.size in 1..MAX_BYTES }
}

/** A separate namespace keeps old product and page downloads out of the domain cache.
 * Files use the canonical domain without a suffix to fit 253-byte names. */
class SiteIconDisk(root: File) {
    // The v1 modification time recorded receipt, not kernel verification.
    // The kernel read no names of sites for the icons in v2.
    private val directory = File(root, "domains-v3")
    class Entry(val png: ByteArray, val verifiedMs: Long)

    fun read(source: String, now: Long): Entry? {
        if (!validDomain(source)) return null
        val file = File(directory, source)
        val verifiedMs = file.lastModified()
        if (!file.isFile) return null
        if (!usable(verifiedMs, now) || file.length() !in 1L..MAX_BYTES.toLong()) {
            file.delete()
            return null
        }
        return runCatching { Entry(file.readBytes(), verifiedMs) }.getOrNull()
    }

    /** Only replace a usable file after a successful decode and write. */
    @Synchronized
    fun write(source: String, png: ByteArray, verifiedMs: Long) {
        if (!validDomain(source) || png.size !in 1..MAX_BYTES || verifiedMs <= 0) return
        runCatching {
            directory.mkdirs()
            val temp = File.createTempFile(".icon", ".tmp", directory)
            try {
                temp.writeBytes(png)
                check(temp.setLastModified(verifiedMs))
                check(temp.renameTo(File(directory, source)))
            } finally {
                temp.delete()
            }
            val files = directory.listFiles().orEmpty()
            if (files.size > CAPACITY) {
                files.filter { it.name != source }.sortedBy { it.lastModified() }
                    .take(files.size - CAPACITY).forEach { it.delete() }
            }
        }
    }

    companion object {
        const val CAPACITY = 128
        const val KEEP_MS = 14L * 24 * 3600 * 1000
        const val MAX_AGE_MS = 60L * 24 * 3600 * 1000

        fun usable(verifiedMs: Long, now: Long): Boolean =
            verifiedMs > 0 && now >= verifiedMs && now - verifiedMs < MAX_AGE_MS
    }
}
