package dev.rivulet.app.ui

import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.PathBuilder
import androidx.compose.ui.graphics.vector.PathNode
import androidx.compose.ui.graphics.vector.addPathNodes
import androidx.compose.ui.graphics.vector.path
import androidx.compose.ui.unit.dp

/** The same 24-unit outlines as NavigationGlyph in the Apple clients. */
internal object RivuletIcons {
    /** The app's own three waves, the shape of `ic_stat_rivulet` and of the Mac's sidebar. */
    const val WAVES = "M2.67,6.67 C5.13,5.04 7.04,7.69 9.53,7.69 C12.27,7.69 14,5.2 16.8,5.2 C18.49,5.2 20,5.97 21.33,6.67 " +
        "M2.67,12 C5.13,10.37 7.04,13.03 9.53,13.03 C12.27,13.03 14,10.53 16.8,10.53 C18.49,10.53 20,11.31 21.33,12 " +
        "M2.67,17.33 C5.13,15.71 7.04,18.36 9.53,18.36 C12.27,18.36 14,15.87 16.8,15.87 C18.49,15.87 20,16.64 21.33,17.33"
    val Waves = icon("Waves", addPathNodes(WAVES))

    val Nodes = icon("Nodes") {
        circle(12f, 5.5f, 2.8f)
        circle(5.5f, 18f, 2.8f)
        circle(18.5f, 18f, 2.8f)
        moveTo(10.7f, 8f)
        lineTo(6.8f, 15.5f)
        moveTo(13.3f, 8f)
        lineTo(17.2f, 15.5f)
        moveTo(8.3f, 18f)
        lineTo(15.7f, 18f)
    }

    val Insight = icon("Insight") {
        moveTo(2f, 12.5f)
        lineTo(6.5f, 12.5f)
        lineTo(10f, 4.5f)
        lineTo(14f, 19.5f)
        lineTo(17.5f, 11.5f)
        lineTo(22f, 11.5f)
    }

    val Rules = icon("Rules") {
        circle(8.5f, 7.5f, 2.7f)
        circle(15.5f, 16.5f, 2.7f)
        moveTo(3f, 7.5f)
        lineTo(5.8f, 7.5f)
        moveTo(11.2f, 7.5f)
        lineTo(21f, 7.5f)
        moveTo(3f, 16.5f)
        lineTo(12.8f, 16.5f)
        moveTo(18.2f, 16.5f)
        lineTo(21f, 16.5f)
    }

    val More = icon("More", filled = true) {
        for (x in listOf(5f, 12f, 19f)) circle(x, 12f, 1.65f)
    }

    /** The kernel's memory (`memorychip` in the Apple clients). */
    val Memory = icon("Memory") {
        moveTo(8.5f, 6f)
        lineTo(15.5f, 6f)
        quadTo(18f, 6f, 18f, 8.5f)
        lineTo(18f, 15.5f)
        quadTo(18f, 18f, 15.5f, 18f)
        lineTo(8.5f, 18f)
        quadTo(6f, 18f, 6f, 15.5f)
        lineTo(6f, 8.5f)
        quadTo(6f, 6f, 8.5f, 6f)
        close()
        for (at in listOf(9.5f, 14.5f)) {
            moveTo(at, 3f); lineTo(at, 6f)
            moveTo(at, 18f); lineTo(at, 21f)
            moveTo(3f, at); lineTo(6f, at)
            moveTo(18f, at); lineTo(21f, at)
        }
    }

    val Clock = icon("Clock") {
        circle(12f, 12f, 9f)
        moveTo(12f, 7f)
        lineTo(12f, 12f)
        lineTo(15.4f, 14f)
    }

    /** A group: what it leaves by goes one way or the other (`arrow.left.arrow.right`). */
    val Group = icon("Group") { arrows(3.5f, 20.5f, 7.5f, 16.5f, 4f) }

    /** Rule sets (`square.stack`). */
    val RuleSet = icon("RuleSet") {
        box(4.5f, 9f, 19.5f, 21f, 2.6f)
        moveTo(6.7f, 5.8f); lineTo(17.3f, 5.8f)
        moveTo(8.7f, 2.8f); lineTo(15.3f, 2.8f)
    }

    /** The log (`list.bullet.rectangle`). */
    val Log = icon("Log", dots = { for (y in listOf(8.6f, 12f, 15.4f)) circle(6.6f, y, 1.1f) }) {
        box(2.5f, 4.5f, 21.5f, 19.5f, 2.6f)
        for ((y, end) in listOf(8.6f to 17.8f, 12f to 14.5f, 15.4f to 17.8f)) { moveTo(10f, y); lineTo(end, y) }
    }

    /** A globe with points on it that are joined (`network`). */
    val Tailscale = icon("Tailscale", dots = { circle(7.9f, 9.6f, 1.9f); circle(15.9f, 10.3f, 1.9f); circle(12.4f, 16.2f, 1.9f) }, line = 1.5f) {
        circle(12f, 12f, 9.2f)
        // From one edge over the points to the other.
        moveTo(4f, 7.5f); quadTo(12f, 12.6f, 20.2f, 8.1f)
        moveTo(2.9f, 13.2f); quadTo(12f, 18.6f, 21f, 14.2f)
        moveTo(12.7f, 2.9f); quadTo(5.6f, 9.8f, 8.7f, 20.5f)
        moveTo(12.7f, 2.9f); quadTo(10.2f, 11.4f, 14f, 20.9f)
        moveTo(14.6f, 3.2f); quadTo(14.4f, 11f, 19.5f, 17f)
    }

    /** A shield with a lock (`lock.shield`). */
    val WireGuard = icon("WireGuard", dots = { box(8.7f, 11.2f, 15.3f, 16f, 1f) }) {
        moveTo(12f, 2.6f)
        lineTo(19.8f, 5.5f)
        lineTo(19.8f, 11.8f)
        curveTo(19.8f, 16.4f, 16.6f, 19.2f, 12f, 21.4f)
        curveTo(7.4f, 19.2f, 4.2f, 16.4f, 4.2f, 11.8f)
        lineTo(4.2f, 5.5f)
        close()
        moveTo(10f, 11.2f); lineTo(10f, 9.4f)
        arcTo(2f, 2f, 0f, false, true, 14f, 9.4f)
        lineTo(14f, 11.2f)
    }

    /** A letter under a magnifying glass (`character.magnify`). */
    val Dns = icon("Dns") {
        circle(10.6f, 10.6f, 7.9f)
        moveTo(16.4f, 16.4f); lineTo(21.2f, 21.2f)
        moveTo(7.6f, 14f); lineTo(10.6f, 6.8f); lineTo(13.6f, 14f)
        moveTo(8.6f, 11.8f); lineTo(12.6f, 11.8f)
    }

    /** `stethoscope`. */
    val Diagnose = icon("Diagnose") {
        moveTo(5.6f, 3.4f); lineTo(3.4f, 3.4f); lineTo(3.4f, 7.6f)
        arcTo(4.4f, 5f, 0f, false, false, 12.2f, 7.6f)
        lineTo(12.2f, 3.4f); lineTo(10f, 3.4f)
        moveTo(7.8f, 12.6f); lineTo(7.8f, 16f)
        arcTo(4.9f, 4.9f, 0f, false, false, 17.6f, 16f)
        lineTo(17.6f, 13.6f)
        circle(17.6f, 11f, 2.6f)
    }

    /** The proxy other apps on the phone are given (`arrow.left.arrow.right.square`). */
    val LocalProxy = icon("LocalProxy") {
        box(3f, 3f, 21f, 21f, 3.4f)
        arrows(7.2f, 16.8f, 9.3f, 14.7f, 2f)
    }

    /** One arrow to the left at [top], one to the right at [bottom], with heads of [head]. */
    private fun PathBuilder.arrows(left: Float, right: Float, top: Float, bottom: Float, head: Float) {
        moveTo(right, top); lineTo(left, top)
        moveTo(left + head, top - head); lineTo(left, top); lineTo(left + head, top + head)
        moveTo(left, bottom); lineTo(right, bottom)
        moveTo(right - head, bottom - head); lineTo(right, bottom); lineTo(right - head, bottom + head)
    }

    private fun PathBuilder.box(left: Float, top: Float, right: Float, bottom: Float, r: Float) {
        moveTo(left + r, top)
        lineTo(right - r, top); arcTo(r, r, 0f, false, true, right, top + r)
        lineTo(right, bottom - r); arcTo(r, r, 0f, false, true, right - r, bottom)
        lineTo(left + r, bottom); arcTo(r, r, 0f, false, true, left, bottom - r)
        lineTo(left, top + r); arcTo(r, r, 0f, false, true, left + r, top)
        close()
    }

    /** [dots] are filled, over the lines. */
    private fun icon(name: String, filled: Boolean = false, dots: (PathBuilder.() -> Unit)? = null, line: Float = 1.85f, draw: PathBuilder.() -> Unit): ImageVector =
        icon(name, PathBuilder().apply(draw).nodes, filled, dots, line)

    private fun icon(name: String, lines: List<PathNode>, filled: Boolean = false, dots: (PathBuilder.() -> Unit)? = null, line: Float = 1.85f): ImageVector =
        ImageVector.Builder(name, 24.dp, 24.dp, 24f, 24f).apply {
            val ink = SolidColor(LightPalette.templateInk)
            addPath(
                lines,
                fill = if (filled) ink else null,
                stroke = if (filled) null else ink,
                strokeLineWidth = line,
                strokeLineCap = StrokeCap.Round,
                strokeLineJoin = StrokeJoin.Round,
            )
            dots?.let { path(fill = ink, pathBuilder = it) }
        }.build()

    private fun PathBuilder.circle(x: Float, y: Float, r: Float) {
        moveTo(x - r, y)
        arcTo(r, r, 0f, false, true, x + r, y)
        arcTo(r, r, 0f, false, true, x - r, y)
        close()
    }
}
