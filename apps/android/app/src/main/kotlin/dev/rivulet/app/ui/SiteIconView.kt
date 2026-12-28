package dev.rivulet.app.ui

import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import dev.rivulet.app.model.SiteIcons

/**
 * A site's icon ([SiteIcons]) on a rounded square: every icon the same size, corner and plate,
 * so a column of them reads evenly; one with a transparent ground sits on the plate a little
 * inset. Until it arrives, or when the site has none, [fallback] on the same square: by
 * default a web symbol for domains, a monogram otherwise.
 */
@Composable
fun SiteIcon(domain: String?, name: String, size: Dp, fallback: (@Composable () -> Unit)? = null) {
    val colors = Data.colors
    val shape = RoundedCornerShape(size * 0.24f)
    val icon = domain?.let { SiteIcons.shared?.icon(it) }
    if (domain != null) LaunchedEffect(domain) { SiteIcons.shared?.show(domain) }
    Box(
        Modifier.size(size).clip(shape).background(if (icon == null) colors.fill else colors.iconPlate).border(0.5.dp, colors.line, shape),
        contentAlignment = Alignment.Center,
    ) {
        when {
            icon != null -> Image(
                icon.image, contentDescription = null, contentScale = ContentScale.Fit, filterQuality = FilterQuality.High,
                modifier = Modifier.fillMaxSize().padding(if (icon.opaqueCorners) 0.dp else size * 0.14f),
            )
            fallback != null -> fallback()
            domain != null -> Icon(
                ObjectIcons.Site,
                contentDescription = null, tint = colors.t3, modifier = Modifier.size(size * 0.7f),
            )
            else -> {
                val mark = initial(name)
                val sp = with(LocalDensity.current) { (size * 0.5f).toSp() }
                Text(mark, fontSize = sp, fontWeight = FontWeight.SemiBold, color = colors.t2, maxLines = 1)
            }
        }
    }
}

/** The first letter or digit, a letter in capitals; a Chinese name's first character. */
fun initial(name: String): String = name.firstOrNull { it.isLetterOrDigit() }?.uppercaseChar()?.toString() ?: "·"
