package dev.rivulet.app.logic

import java.util.Locale
import kotlin.math.IEEErem
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.atan2
import kotlin.math.cbrt
import kotlin.math.cos
import kotlin.math.hypot
import kotlin.math.min
import kotlin.math.pow
import kotlin.math.roundToInt
import kotlin.math.sin

/**
 * The gradient setting: the colour chosen for it, `0xrrggbb`, and how strongly it shows, from 0,
 * no gradient, to 1. The rules are the colour table's (`apps/colors.toml`), the results every
 * client shares `apps/fixtures/wash`.
 */
data class WashChoice(val color: Int = STANDARD_COLOR, val strength: Float = STANDARD_STRENGTH) {
    private val gain get() = strength / 0.5

    /** Half as fast past the table's own strength. */
    private val eased get() = if (gain > 1) (1 + gain) / 2 else gain

    /** How far down the gradient reaches, as a multiple of its positions. */
    val reach: Float get() = maxOf(1.0, eased).toFloat()

    private val turn = OkLab.of(color).hue - HOME
    private val vivid = OkLab.channels(color).let { min(1.0, (it.max() - it.min()) / 0.25) }

    /** What the table's colour [rgb], rising from the surface [over], is with this choice. */
    fun color(rgb: Int, over: Int, dark: Boolean): Int {
        val own = OkLab.of(rgb)
        val ground = OkLab.of(over).l
        val rise = own.l - ground
        // Past the table's own strength it is the colour that grows, so that text keeps its
        // contrast. Only what darkens a light page goes on: near white sRGB has no more colour.
        val lightness = ground + rise * (if (!dark && rise < 0) gain else min(gain, 1.0))
        return turned(own).copy(l = lightness).scaled(gain).fitted
    }

    /** The same for a translucent colour, and its opacity [alpha]. */
    fun glow(rgb: Int, alpha: Float): Pair<Int, Float> = turned(OkLab.of(rgb)).fitted to (alpha * eased).toFloat()

    private fun turned(own: OkLab): OkLab {
        val aside = (own.hue - HOME).IEEErem(2 * PI)
        return own.turned(turn + aside * (cos(turn) - 1)).scaled(vivid)
    }

    /** As kept: `#007aff 0.5`. */
    override fun toString() = String.format(Locale.ROOT, "#%06x %s", color, strength)

    companion object {
        const val STANDARD_COLOR = 0x007aff
        const val STANDARD_STRENGTH = 0.5f
        /** The faintest gradient there is; below it there is none. */
        const val WEAKEST = 0.2f
        private val HOME = OkLab.of(STANDARD_COLOR).hue

        /** The strength a drag to a place on the slider gives, both from 0 to 1: nothing lies
         * between off and [WEAKEST], and what the app comes with and the ends hold the slider a
         * little. */
        fun dragged(to: Float): Float = when {
            to < WEAKEST / 2 -> 0f
            to <= WEAKEST + HOLD -> WEAKEST
            abs(to - STANDARD_STRENGTH) <= HOLD -> STANDARD_STRENGTH
            to >= 1 - HOLD -> 1f
            else -> to
        }

        /** The strength a screen reader's step from [strength] towards [to] reaches: onward by its
         * direction, and never past a fixed place without stopping there. A drag's rule would hold
         * a step shorter than its catch. */
        fun step(strength: Float, to: Float): Float {
            val stops = listOf(0f, WEAKEST, STANDARD_STRENGTH, 1f)
            return if (to > strength) {
                val next = stops.firstOrNull { it > strength } ?: return 1f
                if (next == WEAKEST || to >= next) next else to
            } else {
                val next = stops.lastOrNull { it < strength } ?: return 0f
                if (next == 0f || to <= next) next else to
            }
        }

        private const val HOLD = 0.025f

        fun parse(text: String): WashChoice? {
            val (color, strength) = Regex("#([0-9a-f]{6}) ([0-9.E-]+)").matchEntire(text)?.destructured ?: return null
            val shown = strength.toFloatOrNull()?.let { if (it <= 0f) 0f else it.coerceIn(WEAKEST, 1f) } ?: return null
            return WashChoice(color.toInt(16), shown)
        }

        /** The colour of a hue, from 0 to 1 around the wheel, as light and as rich as the ones offered. */
        fun ofHue(hue: Float): Int = (hue * 2 * PI).let { OkLab(0.7, 0.14 * cos(it), 0.14 * sin(it)).fitted }

        fun hueOf(color: Int): Float = (OkLab.of(color).hue / (2 * PI)).let { if (it < 0) it + 1 else it }.toFloat()
    }
}

/** Björn Ottosson's OKLab, https://bottosson.github.io/posts/oklab/ (public domain). */
private data class OkLab(val l: Double, val a: Double, val b: Double) {
    val hue get() = atan2(b, a)

    fun turned(by: Double): OkLab = (hue + by).let { h -> hypot(a, b).let { copy(a = it * cos(h), b = it * sin(h)) } }

    fun scaled(chroma: Double) = copy(a = a * chroma, b = b * chroma)

    private val linear: List<Double> by lazy {
        val long = (l + 0.3963377774 * a + 0.2158037573 * b).pow(3)
        val medium = (l - 0.1055613458 * a - 0.0638541728 * b).pow(3)
        val short = (l - 0.0894841775 * a - 1.2914855480 * b).pow(3)
        listOf(
            4.0767416621 * long - 3.3077115913 * medium + 0.2309699292 * short,
            -1.2684380046 * long + 2.6097574011 * medium - 0.3413193965 * short,
            -0.0041960863 * long - 0.7034186147 * medium + 1.7076147010 * short,
        )
    }

    private val inSrgb get() = linear.all { it > -0.0001 && it < 1.0001 }

    /** The nearest sRGB colour of this lightness and hue. */
    val fitted: Int
        get() {
            var fitted = this
            if (!inSrgb) {
                var low = 0.0
                var high = 1.0
                repeat(24) {
                    val middle = (low + high) / 2
                    if (scaled(middle).inSrgb) low = middle else high = middle
                }
                fitted = scaled(low)
            }
            return fitted.linear.fold(0) { rgb, value ->
                val x = value.coerceIn(0.0, 1.0)
                val channel = if (x <= 0.0031308) 12.92 * x else 1.055 * x.pow(1 / 2.4) - 0.055
                rgb shl 8 or (channel * 255).roundToInt()
            }
        }

    companion object {
        fun channels(rgb: Int) = listOf(16, 8, 0).map { (rgb shr it and 0xff) / 255.0 }

        fun of(rgb: Int): OkLab {
            val (red, green, blue) = channels(rgb).map { if (it <= 0.04045) it / 12.92 else ((it + 0.055) / 1.055).pow(2.4) }
            val long = cbrt(0.4122214708 * red + 0.5363325363 * green + 0.0514459929 * blue)
            val medium = cbrt(0.2119034982 * red + 0.6806995451 * green + 0.1073969566 * blue)
            val short = cbrt(0.0883024619 * red + 0.2817188376 * green + 0.6299787005 * blue)
            return OkLab(
                0.2104542553 * long + 0.7936177850 * medium - 0.0040720468 * short,
                1.9779984951 * long - 2.4285922050 * medium + 0.4505937099 * short,
                0.0259040371 * long + 0.7827717662 * medium - 0.8086757660 * short,
            )
        }
    }
}
