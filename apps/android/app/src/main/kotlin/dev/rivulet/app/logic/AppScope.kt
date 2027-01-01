package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.array
import dev.rivulet.control.get
import dev.rivulet.control.string
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * Which apps' traffic enters the VPN: this device's `tun.include_package` or
 * `tun.exclude_package`, never both. The system takes the list when the interface is built, so
 * a change holds from the next one on.
 */
@Serializable
data class AppScope(val mode: Mode = Mode.All, val packages: List<String> = emptyList()) {
    enum class Mode(private val localized: () -> String) {
        All({ tr(S.all) }), Only({ tr(S.selected_only) }), Except({ tr(S.except_selected) });

        val title: String get() = localized()
    }

    /** The same apps in the same way, in whatever order; no list says as much as [Mode.All]. */
    fun same(o: AppScope): Boolean = normal.mode == o.normal.mode && normal.packages.toSet() == o.normal.packages.toSet()

    private val normal: AppScope get() = if (mode == Mode.Only || packages.isNotEmpty() && mode == Mode.Except) this else AppScope()

    /** What can be declared to the system on a phone with [installed]. An app gone from the phone
     * drops out; "only" stays "only" when none is left, which is no app rather than every app. */
    fun on(installed: (String) -> Boolean): AppScope = copy(packages = packages.distinct().filter(installed))

    /** `全部`, `仅 3 个应用`, `除了 2 个应用`. */
    val summary: String
        get() = when (normal.mode) {
            Mode.All -> Mode.All.title
            Mode.Only -> tr(S.selected_apps, packages.size)
            Mode.Except -> tr(S.excluded_apps, packages.size)
        }

    /** The device settings' items that change to declare this scope; the TUN's other fields stay. */
    fun changes(device: JsonElement?): Map<String, JsonElement> {
        val lists = when (normal.mode) {
            Mode.All -> emptyMap()
            Mode.Only -> mapOf(INCLUDE to list(packages))
            Mode.Except -> mapOf(EXCLUDE to list(packages))
        }
        val others = listeners(device)
        val at = others.indexOfFirst { it["type"].string == "tun" }
        if (device["tun"] !is JsonObject && at >= 0) {
            val tun = JsonObject((others[at] as JsonObject) - INCLUDE - EXCLUDE + lists)
            return mapOf("inbounds" to JsonArray(others.toMutableList().also { it[at] = tun }))
        }
        val tun = (device["tun"] as? JsonObject).orEmpty() - INCLUDE - EXCLUDE + lists
        return mapOf("tun" to if (tun.isEmpty()) JsonNull else JsonObject(tun))
    }

    companion object {
        private const val INCLUDE = "include_package"
        private const val EXCLUDE = "exclude_package"

        private fun list(packages: List<String>) = JsonArray(packages.distinct().map(::JsonPrimitive))

        private fun listeners(device: JsonElement?): List<JsonElement> = device["inbounds"].array.orEmpty()

        /** What the device settings say; the TUN is the `tun` item, or one among `inbounds`. */
        fun of(device: JsonElement?): AppScope {
            val tun = device["tun"] as? JsonObject ?: listeners(device).firstOrNull { it["type"].string == "tun" }
            fun packages(key: String) = tun[key].array.orEmpty().mapNotNull { it.string }
            val include = packages(INCLUDE)
            val exclude = packages(EXCLUDE)
            return when {
                include.isNotEmpty() -> AppScope(Mode.Only, include)
                exclude.isNotEmpty() -> AppScope(Mode.Except, exclude)
                else -> AppScope()
            }
        }
    }
}

/** An app on this phone. */
data class InstalledApp(
    val pkg: String,
    val name: String,
    /** Came with the phone and has no icon in the launcher. */
    val system: Boolean = false,
    /** The packages that run as the same user as this one, by name; empty for most. The system
     * tells them apart neither for a connection nor for the VPN's list. */
    val shared: List<InstalledApp> = emptyList(),
)

/** The apps to choose from: the ones chosen first, then the rest by name. */
object AppChoices {
    data class Listing(
        /** The apps [pinned] first, in the order of their names; the ones not on the phone last. */
        val chosen: List<InstalledApp>,
        /** Chosen packages this phone does not have. */
        val missing: List<String>,
        val others: List<InstalledApp>,
    )

    /**
     * [pinned] is what was chosen when the page opened: a tap changes the mark, not the place.
     * Apps that are chosen show whatever [system] says; a search looks among all of them.
     */
    fun listing(apps: List<InstalledApp>, pinned: Collection<String>, selected: Collection<String>, query: String, system: Boolean): Listing {
        val q = query.trim().lowercase()
        fun found(name: String, pkg: String) = q.isEmpty() || q in name.lowercase() || q in pkg.lowercase()
        val first = pinned.toSet()
        val now = selected.toSet()
        val known = apps.mapTo(HashSet()) { it.pkg }
        val (chosen, rest) = apps.filter { found(it.name, it.pkg) }.partition { it.pkg in first }
        return Listing(
            chosen, (first + now).filter { it !in known && found(it, it) }.sorted(),
            rest.filter { system || !it.system || it.pkg in now || q.isNotEmpty() },
        )
    }

    /** Whether the VPN's list with [selected] in it takes [app]: chosen, or running as the same
     * user as one that is. */
    fun covers(selected: Collection<String>, app: InstalledApp): Boolean = app.pkg in selected || app.shared.any { it.pkg in selected }
}
