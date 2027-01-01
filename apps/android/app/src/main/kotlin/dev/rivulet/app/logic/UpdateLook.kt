package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.AppRelease
import dev.rivulet.control.AppUpdate
import dev.rivulet.control.UpdatePhase

/** What the app shows of a newer version of itself: the kernel's `update.status`, seen from the app
 * that runs. As the Mac's. */
sealed interface UpdateLook {
    /** Nobody has checked yet. */
    data object Unknown : UpdateLook
    data object Checking : UpdateLook
    data object Current : UpdateLook

    /** There is one, which is not here yet. */
    data class Found(override val release: AppRelease) : UpdateLook
    data class Downloading(override val release: AppRelease, val percent: Int) : UpdateLook

    /** Downloaded and verified, at [path]. */
    data class Ready(override val release: AppRelease, val path: String) : UpdateLook

    /** The check failed. */
    data object Unchecked : UpdateLook

    /** The download failed. */
    data class Incomplete(override val release: AppRelease) : UpdateLook

    /** The newer version, once it is known. */
    val release: AppRelease? get() = null

    /** Nothing to say before the first check. */
    val text: String?
        get() = when (this) {
            Unknown -> null
            Checking -> tr(S.checking_now)
            Current -> Phrase.message("update.current")
            is Found -> new(release.version)
            is Downloading -> Phrase.message("update.downloading", "percent" to "$percent%")
            is Ready -> Phrase.message("update.ready")
            Unchecked -> tr(S.check_failed)
            is Incomplete -> Phrase.message("update.incomplete")
        }

    companion object {
        /** Null for a kernel or a build without a source of updates, where nothing of all this shows.
         * [app] is the version that runs: right after an update the kernel may still tell of it. */
        fun of(update: AppUpdate, app: String): UpdateLook? {
            val release = update.release?.takeIf { newer(it.version, app) }
            return when (update.phase) {
                UpdatePhase.NoSource, UpdatePhase.Unsupported, is UpdatePhase.Unknown -> null
                UpdatePhase.Unchecked -> Unknown
                UpdatePhase.Checking -> Checking
                UpdatePhase.Current, UpdatePhase.Unpublished -> Current
                UpdatePhase.Failed -> if (release != null && update.downloaded > 0) Incomplete(release) else Unchecked
                UpdatePhase.Available -> release?.let(::Found) ?: Current
                UpdatePhase.Downloading ->
                    release?.let { Downloading(it, if (it.size <= 0) 0 else (update.downloaded.coerceIn(0, it.size) * 100 / it.size).toInt()) } ?: Current
                UpdatePhase.Ready -> release?.let { r -> update.path?.let { Ready(r, it) } ?: Found(r) } ?: Current
            }
        }

        /** `Rivulet 0.7.0 现已可用` */
        fun new(version: String): String = Phrase.message("update.new", "version" to version)

        /** Whether [a] comes after [b], both of three numbers. */
        fun newer(a: String, b: String): Boolean {
            fun parts(v: String) = v.split('.').map { it.toLongOrNull() ?: 0 }
            val (x, y) = parts(a) to parts(b)
            for (i in 0 until maxOf(x.size, y.size)) {
                val order = (x.getOrNull(i) ?: 0).compareTo(y.getOrNull(i) ?: 0)
                if (order != 0) return order > 0
            }
            return false
        }
    }
}

/** What changed in a release: its notes as plain lines. Only headings and list items are told apart;
 * links and markup stay the text they are. */
object UpdateNotes {
    enum class Kind { Heading, Item, Text }

    data class Line(val kind: Kind, val text: String)

    fun of(summary: String): List<Line> = summary.lines().mapNotNull { raw ->
        val line = raw.trim()
        fun after(marks: Int) = line.drop(marks).takeIf { marks > 0 && it.startsWith(' ') }?.trim()
        when {
            line.isEmpty() -> null
            else -> after(line.takeWhile { it == '#' }.length)?.let { Line(Kind.Heading, it) }
                ?: after(if (line[0] in "-*•") 1 else 0)?.let { Line(Kind.Item, it) }
                ?: Line(Kind.Text, line)
        }
    }
}
