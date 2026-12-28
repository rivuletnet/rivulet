package dev.rivulet.app.logic

/** Files that arrived one after another, told as one notification that counts them: a minute
 * without another one ends the row (the Mac's `FileTally`). */
data class FileTally(val count: Int = 0, private val name: String = "", private val bytes: Long = 0, private val senders: Set<String> = emptySet(), val sinceMs: Long = 0, private val lastMs: Long = 0) {
    /** With a file saved at [nowMs], or that file alone when these are over. */
    fun with(name: String, from: String?, size: Long, nowMs: Long): FileTally {
        val row = takeIf { count > 0 && nowMs < lastMs + ROW_MS } ?: FileTally(sinceMs = nowMs)
        return row.copy(count = row.count + 1, name = name, bytes = row.bytes + size, senders = row.senders + from?.substringBefore('.').orEmpty(), lastMs = nowMs)
    }

    /** `来自 mac 的 3 个文件已存好`. */
    val title: String
        get() {
            val files = if (count == 1) "文件" else "$count 个文件"
            return (senders.singleOrNull()?.takeIf { it.isNotEmpty() }?.let { "来自 $it 的" + (if (count == 1) "" else " ") }.orEmpty() + files + "已存好")
        }

    /** `photo.jpg · 2.40 MB`, `photo.jpg 等 · 12.1 MB`. */
    val body: String get() = (if (count == 1) name else "$name 等") + " · " + Format.bytes(bytes)

    private companion object {
        /** How long after a file the next one still belongs to it. */
        const val ROW_MS = 60_000L
    }
}
