package dev.rivulet.app.model

import android.content.Context
import android.content.Intent
import android.content.pm.ApplicationInfo
import android.content.pm.ComponentInfo
import android.content.pm.PackageInfo
import android.content.pm.PackageManager
import android.net.Uri
import android.util.LruCache
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.core.graphics.drawable.toBitmap
import dev.rivulet.app.logic.ChineseApps
import dev.rivulet.app.logic.InstalledApp
import java.text.Collator
import java.util.Locale
import java.util.Optional
import java.util.concurrent.ConcurrentHashMap
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.withContext

/**
 * The apps of this phone as its package manager knows them: the kernel gives a package, this its
 * label and icon. A label is looked up once per package; an icon is drawn off the main thread
 * and the latest ones are kept. One this phone does not have keeps its raw value and no icon.
 */
object AppIdentities {
    /** Icons are drawn at most this big. */
    private const val ICON_PX = 96
    private val names = ConcurrentHashMap<String, Optional<String>>()
    private val icons = LruCache<String, Optional<ImageBitmap>>(256)

    /** Lets go of all but the icons drawn last: any other is drawn again when a page shows it. */
    fun rest() = icons.trimToSize(24)

    /** Icons drawn at a time: scrolling a long list must not take every thread. */
    private val drawing: CoroutineDispatcher = Dispatchers.IO.limitedParallelism(4)

    /** The app's label; null when this phone does not have it. */
    fun name(context: Context, pkg: String): String? = names.getOrPut(pkg) {
        Optional.ofNullable(info(context.packageManager, pkg)?.let { label(context.packageManager, it) })
    }.orElse(null)

    fun installed(context: Context, pkg: String): Boolean = info(context.packageManager, pkg) != null

    // The flags overload is API 33; minSdk is 31.
    @Suppress("DEPRECATION")
    private fun info(pm: PackageManager, pkg: String): ApplicationInfo? = runCatching { pm.getApplicationInfo(pkg, 0) }.getOrNull()

    private fun label(pm: PackageManager, info: ApplicationInfo): String =
        runCatching { pm.getApplicationLabel(info).toString() }.getOrNull()?.ifBlank { null } ?: info.packageName

    /** The app's icon, null until it is drawn and for an app this phone does not have. */
    @Composable
    fun icon(pkg: String?): ImageBitmap? {
        val context = LocalContext.current
        var icon by remember(pkg) { mutableStateOf(pkg?.let { icons.get(it) }) }
        LaunchedEffect(pkg) { if (pkg != null && icon == null) icon = draw(context, pkg) }
        return icon?.orElse(null)
    }

    private suspend fun draw(context: Context, pkg: String): Optional<ImageBitmap> = withContext(drawing) {
        val pm = context.packageManager
        val icon = info(pm, pkg)?.let { runCatching { pm.getApplicationIcon(it).toBitmap(ICON_PX, ICON_PX).asImageBitmap() }.getOrNull() }
        Optional.ofNullable(icon).also { icons.put(pkg, it) }
    }

    /** The ones of [apps] made for mainland China ([ChineseApps]), by what this phone knows of them. */
    @Suppress("DEPRECATION")
    suspend fun chinese(context: Context, apps: List<InstalledApp>): List<String> = withContext(Dispatchers.IO) {
        val pm = context.packageManager
        // The ones that open a website whatever its host, chosen as the default or not.
        val browsers = listOf("http", "https").flatMapTo(HashSet()) { scheme ->
            val any = Intent(Intent.ACTION_VIEW, Uri.fromParts(scheme, "", null)).addCategory(Intent.CATEGORY_BROWSABLE)
            pm.queryIntentActivities(any, PackageManager.MATCH_ALL).mapNotNull { it.activityInfo?.packageName }
        }
        ChineseApps.among(apps, browsers) { pkg ->
            ensureActive()
            // SDKs' components are often off until the app turns them on. A kind at a time: a
            // large app's do not fit one reply.
            fun read(kind: Int, of: (PackageInfo) -> Array<out ComponentInfo>?): List<String> =
                runCatching { of(pm.getPackageInfo(pkg, kind or PackageManager.MATCH_DISABLED_COMPONENTS)) }.getOrNull()?.map { it.name }.orEmpty()
            read(PackageManager.GET_SERVICES) { it.services } + read(PackageManager.GET_RECEIVERS) { it.receivers } +
                read(PackageManager.GET_ACTIVITIES) { it.activities } + read(PackageManager.GET_PROVIDERS) { it.providers }
        }
    }

    /** Every app of this phone but this one, by name. Read anew each time: apps come and go. */
    @Suppress("DEPRECATION")
    suspend fun list(context: Context): List<InstalledApp> = withContext(Dispatchers.IO) {
        val pm = context.packageManager
        val launcher = pm.queryIntentActivities(Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER), 0)
            .mapNotNullTo(HashSet()) { it.activityInfo?.packageName }
        val all = pm.getInstalledApplications(0).filter { it.packageName != context.packageName }
        // Apps came, went or changed their label since the last look.
        names.clear()
        val byUid = all.map { info ->
            val name = label(pm, info)
            names[info.packageName] = Optional.of(name)
            info.uid to InstalledApp(info.packageName, name, info.flags and ApplicationInfo.FLAG_SYSTEM != 0 && info.packageName !in launcher)
        }.groupBy({ it.first }, { it.second })
        val order = Collator.getInstance(Locale.CHINA)
        byUid.values.flatMap { same -> if (same.size == 1) same else same.map { a -> a.copy(shared = same.filter { it.pkg != a.pkg }) } }
            .sortedWith(Comparator<InstalledApp> { a, b -> order.compare(a.name, b.name) }.thenBy { it.pkg })
    }
}
