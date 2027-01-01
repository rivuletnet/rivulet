package dev.rivulet.app.model

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.app.logic.Format
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.rivulet.app.logic.ImportPlan
import dev.rivulet.app.logic.Links
import dev.rivulet.control.Empty
import dev.rivulet.control.FollowStart
import dev.rivulet.control.LinkJoin
import dev.rivulet.control.LinkJoined
import dev.rivulet.control.LinkProfile
import dev.rivulet.control.LinkRename
import dev.rivulet.control.LinkStatus
import dev.rivulet.control.LinkTarget
import dev.rivulet.control.LinkedDevice
import dev.rivulet.control.Methods
import dev.rivulet.control.ProfileName
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.RpcError
import dev.rivulet.control.RpcException
import dev.rivulet.control.RpcMethod
import dev.rivulet.control.call
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.jsonObject

/** What the embedded kernel and the files answer while the kernel is not running; the tests
 * stand in for it. All of it blocks. */
interface OfflineLinks {
    /** The JSON-RPC answer to a request about paired devices, the configuration or this device's
     * settings (`offline_request`); up to 30 s. */
    fun answer(method: String, params: String): String

    /** The configurations there are. */
    fun names(): List<String>

    /** The file of the configuration [name] as it is, whether or not it can be used; blocking. */
    fun text(name: String): String

    /** Whether the configuration the next start reads takes the phone's traffic. */
    fun vpn(): Boolean
}

/**
 * Requests about paired devices, following, the configuration and this device's settings: to the
 * running kernel, or to the embedded one's own answerer while it does not run, so that a phone
 * without a configuration can pair and get its first one, and one with a configuration can
 * change it.
 */
class LinkCalls(
    val store: KernelStore,
    private val offline: OfflineLinks,
    private val io: CoroutineDispatcher = Dispatchers.IO,
    /** Waits for a start or a stop on its way: until it is over neither the kernel nor what
     * answers for it does. */
    private val settled: suspend () -> Unit = {},
) {
    val online: Boolean get() = store.status.isOpen

    suspend fun <P, R> call(method: RpcMethod<P, R>, params: P): R {
        if (!online) settled()
        if (online) return store.connection.call(method, params, TIMEOUT_MS)
        val answer = withContext(io) { offline.answer(method.name, RivuletJson.encodeToString(method.params, params)) }
        val o = RivuletJson.parseToJsonElement(answer).jsonObject
        (o["error"] as? JsonObject)?.let { throw RpcException(RivuletJson.decodeFromJsonElement(RpcError.serializer(), it)) }
        return RivuletJson.decodeFromJsonElement(method.result, o.getValue("result"))
    }

    /** The file of the configuration [name], also one nothing else can be read of. */
    suspend fun text(name: String): String {
        if (!online) settled()
        return if (online) store.connection.call(Methods.profileRead, ProfileName(name = name)) else withContext(io) { offline.text(name) }
    }

    private suspend fun names(): Set<String> =
        if (online) store.connection.call(Methods.profileList).map { it.name }.toSet() else withContext(io) { offline.names().toSet() }

    /**
     * Follows the configuration [profile] of [device] as a new one here, called as it is there
     * unless that is taken, or as the device when it has no name there, and uses it
     * from then on, as importing one does.
     */
    suspend fun follow(device: LinkedDevice, profile: String): ConfigImport.Result.Imported {
        val taken = names()
        val name = if (ImportPlan.validProfileName(profile) && profile !in taken) null else ImportPlan.profileName("${if (profile == ConfigImport.DEFAULT) device.name else profile}.x", taken)
        val status = call(Methods.followStart, FollowStart(device = device.id, name = name, profile = profile, select = true))
        val vpn = online || withContext(io) { offline.vpn() }
        return ConfigImport.Result.Imported(status.name, vpn, from = device.name)
    }

    private companion object {
        /** The other device may have to be dialled first. */
        const val TIMEOUT_MS = 40_000L
    }
}

/**
 * Pairing with the device that shows a code: the code scanned or pasted, what this phone is
 * called there, then the configurations it has to follow when that is what for ([follow]).
 */
class PairModel(private val calls: LinkCalls, private val scope: CoroutineScope, phoneName: String, val follow: Boolean) {
    var code by mutableStateOf("")
        private set

    /** What the other device calls this phone. */
    var name by mutableStateOf(phoneName)
    var busy by mutableStateOf(false)
        private set
    var problem: Links.Problem? by mutableStateOf(null)
        private set
    val error: String? get() = problem?.text

    /** The camera shows on the page. */
    var scanning by mutableStateOf(false)
        private set

    /** The camera permission was refused: the code can still be pasted. */
    var cameraRefused by mutableStateOf(false)
        private set
    var joined: LinkJoined? by mutableStateOf(null)
        private set

    /** The configuration being fetched to follow. */
    var following: String? by mutableStateOf(null)
        private set

    /** Set once a configuration is followed. */
    var done: ConfigImport.Result? by mutableStateOf(null)
        private set

    val validCode: String? get() = Links.code(code)

    val ready: Boolean get() = !busy && validCode != null && name.isNotBlank()

    /** What was typed stays. */
    fun nothingPasted() {
        problem = Links.Problem(ImportPlan.NOTHING_PASTED)
    }

    fun edit(text: String) {
        if (busy || text == code) return
        code = text
        problem = if (validCode != null || Links.beginsCode(text)) null else Links.Problem(Links.notACode)
    }

    fun camera(granted: Boolean) {
        cameraRefused = !granted
        scanning = granted
    }

    fun stopScanning() {
        scanning = false
    }

    /** The camera did not open, or another app took it. */
    fun cameraFailed() {
        scanning = false
        problem = Links.Problem(tr(S.can_t_open_camera))
    }

    /** A code the camera read; anything but a pairing code is said and the camera goes on. */
    fun scanned(text: String) {
        if (!scanning) return
        if (Links.code(text) == null) {
            problem = Links.Problem(Links.notACode)
            return
        }
        scanning = false
        edit(text.trim())
    }

    fun pair() {
        val c = validCode ?: return
        if (!ready) return
        busy = true
        problem = null
        scope.launch {
            try {
                joined = calls.call(Methods.linkJoin, LinkJoin(code = c, follow = follow, name = name.trim()))
            } catch (e: Exception) {
                problem = Links.problem(e)
            }
            busy = false
        }
    }

    fun follow(profile: LinkProfile) {
        val device = joined?.device ?: return
        if (busy || profile.followedBy != null) return
        busy = true
        following = profile.name
        problem = null
        scope.launch {
            try {
                done = calls.follow(device, profile.name)
            } catch (e: Exception) {
                problem = Links.problem(e)
            }
            following = null
            busy = false
        }
    }
}

/** The paired devices' pages: the devices, a device's configurations, and what can be changed. */
class LinkModel(val calls: LinkCalls, private val scope: CoroutineScope) {
    val store get() = calls.store

    /** As read while the kernel is not running. */
    private var kept: LinkStatus? by mutableStateOf(null)

    /** Null until read. */
    val devices: List<LinkedDevice>? get() = (if (calls.online) store.links else kept)?.devices

    fun device(id: String): LinkedDevice? = devices?.firstOrNull { it.id == id }

    /** The configurations of the device shown, by its `id`. */
    var profiles: Pair<String, List<LinkProfile>>? by mutableStateOf(null)
        private set

    /** Why the configurations of the device shown cannot be listed. */
    var profilesProblem: Links.Problem? by mutableStateOf(null)
        private set
    var busy by mutableStateOf(false)
        private set

    suspend fun load() {
        if (calls.online) store.loadLinks()
        else runCatching { calls.call(Methods.linkStatus, Empty()) }.getOrNull()?.let { kept = it }
    }

    data class Followed(val remote: String, val local: String)

    /** The files here know which configurations we follow, even when this host is away or a
     * different configuration is in use. Device names and the names here can both change. */
    suspend fun followed(id: String): List<Followed> {
        val profiles = runCatching { calls.call(Methods.profileList, Empty()) }.getOrNull()
        if (profiles == null) return listOfNotNull(store.follow?.takeIf { it.source.device == id }?.let { Followed(it.source.profile, it.name) })
        return profiles.mapNotNull { p -> p.follows?.takeIf { it.device == id }?.let { Followed(it.profile, p.name) } }
    }

    suspend fun loadProfiles(id: String) {
        if (profiles?.first != id) profiles = null
        profilesProblem = null
        try {
            profiles = id to calls.call(Methods.linkProfiles, LinkTarget(id))
        } catch (e: Exception) {
            profilesProblem = Links.problem(e)
        }
    }

    /** An empty name goes back to the one the device gives itself. */
    fun rename(id: String, name: String) = run(tr(S.rename_failed)) { calls.call(Methods.linkRename, LinkRename(device = id, name = name.trim())) }

    fun remove(id: String, then: () -> Unit) = run(tr(S.removal_failed)) {
        calls.call(Methods.linkRemove, LinkTarget(id))
        then()
    }

    /** Where 允许接入 was just switched to, by device, until the kernel has done it. */
    private var switched: Map<String, Boolean> by mutableStateOf(emptyMap())

    /** Whether [d] may look at this phone, as last switched. */
    fun mayLook(d: LinkedDevice): Boolean = switched[d.id] ?: (d.access != null)

    /** Lets the device [id] look at this phone, or no more. Switched again before the kernel has
     * answered, it is asked again; when that fails the switch goes back. */
    fun letLook(id: String, on: Boolean) {
        val asking = id in switched
        switched = switched + (id to on)
        if (asking) return
        store.actionError = null
        scope.launch {
            var asked: Boolean? = null
            try {
                while (asked != switched[id]) {
                    asked = switched[id]
                    calls.call(if (asked == true) Methods.linkAllow else Methods.linkDisallow, LinkTarget(id))
                }
            } catch (e: Exception) {
                store.actionError = tr(S.action_failed_reason, if (asked == true) tr(S.open) else tr(S.close), Links.problem(e).whole)
            }
            load()
            switched = switched - id
        }
    }

    /** Whether the device [id] looks at this phone now. */
    fun viewing(id: String): Boolean = calls.online && Links.viewing(store.conclusions, id)

    fun follow(device: LinkedDevice, profile: LinkProfile, then: (ConfigImport.Result) -> Unit) = run(tr(S.couldn_t_follow)) {
        then(calls.follow(device, profile.name))
        loadProfiles(device.id)
    }

    private fun run(failure: String, body: suspend () -> Unit) {
        if (busy) return
        busy = true
        store.actionError = null
        scope.launch {
            try {
                body()
            } catch (e: Exception) {
                store.actionError = "$failure${Format.colon}${Links.problem(e).whole}"
            }
            load()
            busy = false
        }
    }
}
