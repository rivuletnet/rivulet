package dev.rivulet.app.system

import android.graphics.Bitmap
import android.graphics.BitmapFactory
import java.io.ByteArrayOutputStream
import kotlin.math.max
import kotlin.math.roundToInt

/** Image decoding and scaling. */
object SiteIconImage {
    /** The PNG [data] decodes to as one image at most [size] px a side (an `.ico` gives its
     * largest frame); null when it is not an image. A smaller one is not scaled up. */
    fun png(data: ByteArray, size: Int = 64): ByteArray? {
        val image = bounded(data, 1024) ?: return null
        val side = max(image.width, image.height)
        val scaled = if (side <= size) image else {
            val k = size.toFloat() / side
            Bitmap.createScaledBitmap(image, max(1, (image.width * k).roundToInt()), max(1, (image.height * k).roundToInt()), true)
        }
        if (minOf(scaled.width, scaled.height) < 16 || !visible(scaled)) return null
        val out = ByteArrayOutputStream()
        return if (scaled.compress(Bitmap.CompressFormat.PNG, 100, out)) out.toByteArray() else null
    }

    fun bitmap(png: ByteArray): Bitmap? = bounded(png, 64)?.takeIf(::visible)

    private fun visible(image: Bitmap): Boolean {
        if (!image.hasAlpha()) return true
        val pixels = IntArray(image.width * image.height)
        image.getPixels(pixels, 0, image.width, 0, 0, image.width, image.height)
        return pixels.any { it ushr 24 > 16 }
    }

    private fun bounded(data: ByteArray, maxSide: Int): Bitmap? = runCatching {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(data, 0, data.size, bounds)
        val side = maxOf(bounds.outWidth, bounds.outHeight)
        val short = minOf(bounds.outWidth, bounds.outHeight)
        if (short < 16 || side > maxSide || side > 2 * short) return null
        BitmapFactory.decodeByteArray(data, 0, data.size)?.takeIf {
            it.width == bounds.outWidth && it.height == bounds.outHeight
        }
    }.getOrNull()

    /** Whether all four corners of [image] are opaque: an icon that fills its square. */
    fun opaqueCorners(image: Bitmap): Boolean {
        val (w, h) = image.width to image.height
        if (w < 2 || h < 2) return false
        // One pixel in from each corner, past a rounded edge's antialiasing.
        val inset = max(1, minOf(w, h) / 16)
        val corners = listOf(inset to inset, w - 1 - inset to inset, inset to h - 1 - inset, w - 1 - inset to h - 1 - inset)
        return corners.all { (x, y) -> (image.getPixel(x, y) ushr 24) > 240 }
    }
}
