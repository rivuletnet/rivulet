package dev.rivulet.app.sample

import dev.rivulet.app.logic.Links
import dev.rivulet.app.model.OfflineLinks
import dev.rivulet.control.Conclusion
import dev.rivulet.control.ConclusionButton
import dev.rivulet.control.ConclusionEvidence
import dev.rivulet.control.ConclusionKind
import dev.rivulet.control.ConclusionLevel
import dev.rivulet.control.ConclusionObject
import dev.rivulet.control.ConclusionObjectKind
import dev.rivulet.control.ConclusionScope
import dev.rivulet.control.ConfigView
import dev.rivulet.control.Empty
import dev.rivulet.control.ErrorCode
import dev.rivulet.control.FollowAdded
import dev.rivulet.control.FollowLeftOut
import dev.rivulet.control.FollowLeftOutCause
import dev.rivulet.control.FollowSource
import dev.rivulet.control.FollowStart
import dev.rivulet.control.FollowState
import dev.rivulet.control.FollowStatus
import dev.rivulet.control.FollowVersion
import dev.rivulet.control.LinkAccess
import dev.rivulet.control.LinkJoin
import dev.rivulet.control.LinkJoined
import dev.rivulet.control.LinkPath
import dev.rivulet.control.LinkPlatform
import dev.rivulet.control.LinkProblem
import dev.rivulet.control.LinkProfile
import dev.rivulet.control.LinkRename
import dev.rivulet.control.LinkRole
import dev.rivulet.control.LinkState
import dev.rivulet.control.LinkStatus
import dev.rivulet.control.LinkTarget
import dev.rivulet.control.LinkedDevice
import dev.rivulet.control.Methods
import dev.rivulet.control.Notice
import dev.rivulet.control.ProfileInfo
import dev.rivulet.control.ProfileName
import dev.rivulet.control.ReasonCode
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.RpcError
import dev.rivulet.control.RpcException
import dev.rivulet.control.RpcMethod
import dev.rivulet.control.array
import dev.rivulet.control.get
import dev.rivulet.control.string
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * The paired devices of the sample kernel: a Mac that a pairing code adds, whose configurations
 * can be followed. It answers while the sample kernel is stopped as well, as the embedded one does.
 */
class SampleLinks(
    private val responses: MutableMap<String, Any>,
    private val push: (Notice.Payload) -> Unit,
    /** Answers about the configuration, what it goes by and the device while the sample kernel is stopped. */
    private val configuration: (String, Any?) -> Any?,
    /** The file of a configuration. */
    private val file: (String) -> String,
    /** A conclusion begins, and one ends by its key. */
    private val raise: (Conclusion) -> Unit,
    private val end: (String) -> Unit,
) : OfflineLinks {
    private var devices: List<LinkedDevice> = emptyList()
    private var follow: FollowStatus? = null

    /** The names of the configurations there are; tests empty it to stand for a phone without any. */
    var profiles: List<String>
        get() = (responses[Methods.profileList.name] as List<*>).filterIsInstance<ProfileInfo>().map { it.name }
        set(value) {
            val now = System.currentTimeMillis()
            responses[Methods.profileList.name] = value.mapIndexed { i, n -> ProfileInfo(current = i == 0, modifiedAtMs = now, name = n) }
        }

    /** The Mac as already paired. */
    fun pair(state: LinkState = LinkState.Connected) {
        val now = System.currentTimeMillis()
        devices = listOf(mac(now, state))
    }

    /** The Mac, a server that lets this phone look at it and may look here, and a computer that
     * cannot be reached. */
    fun pairSeveral() {
        val now = System.currentTimeMillis()
        devices = listOf(
            mac(now, LinkState.Connected),
            mac(now, LinkState.Connected).copy(id = "$MAC-server", access = LinkAccess(), letsLook = true, name = "机柜", platform = LinkPlatform.Linux, via = LinkPath.Tailnet),
            mac(now, LinkState.Lost).copy(id = "$MAC-pc", name = "客厅的电脑", platform = LinkPlatform.Windows),
        )
    }

    /** Whether the Mac lets this phone follow it (允许跟随 there). */
    var followable = true

    /** 允许接入 cannot be switched on. */
    var refuse = false

    /** 允许接入 open for the Mac, which looks now, or did until two minutes ago ([lately]). */
    fun open(lately: Boolean = false) {
        if (devices.isEmpty()) pair()
        val now = System.currentTimeMillis()
        devices = devices.map { if (it.id == MAC) it.copy(access = LinkAccess(viewedAtMs = now - 3 * 60_000)) else it }
        changed()
        devices.filter { it.id == MAC }.forEach { raise(viewing(it, now, if (lately) now - 2 * 60_000 else null)) }
    }

    /** That [d] is looking at this phone, or did last at [looked]. */
    private fun viewing(d: LinkedDevice, now: Long, looked: Long?) = Conclusion(
        args = mapOf("device" to d.id, "name" to d.name, "viewer" to "Rivulet") + listOfNotNull(looked?.let { "looked_ms" to it.toString() }), buttons = listOf(ConclusionButton.OpenDevice), evidence = ConclusionEvidence(1, now, now),
        key = "device_viewing:${d.id}", kind = ConclusionKind.DeviceViewing, level = ConclusionLevel.Passing, `object` = ConclusionObject(ConclusionObjectKind.Device, ""),
        scope = ConclusionScope.Device, sinceMs = now, text = if (looked == null) "conclusion.device_viewing" else "conclusion.device_viewing/lately",
    )

    /** The configuration in use as one that follows the Mac's, in the state [case] names. */
    fun follow(case: String) {
        if (devices.isEmpty()) pair()
        val now = System.currentTimeMillis()
        fun problem(code: ReasonCode, vararg params: Pair<String, String>) =
            LinkProblem(code = code, error = code.raw, params = params.associate { (k, v) -> k to JsonPrimitive(v) })
        val current = FollowStatus(
            checkedAtMs = now - 2 * 60_000, name = PROFILE, source = FollowSource(device = MAC, deviceName = MAC_NAME, profile = PROFILE),
            state = FollowState.Current, version = FollowVersion(id = "a", modifiedAtMs = now - 3 * 3_600_000, receivedAtMs = now - 3 * 3_600_000 + 4_000),
        )
        val status = when (case) {
            "waiting" -> current.copy(checkedAtMs = null, state = FollowState.Waiting, version = null, problem = problem(ReasonCode.FollowPending))
            "unreachable" -> current.copy(checkedAtMs = now - 5 * 3_600_000, state = FollowState.Unreachable, problem = problem(ReasonCode.LinkHostUnreachable, "device" to MAC_NAME))
            "refused" -> current.copy(
                state = FollowState.Refused, problem = problem(ReasonCode.FollowFileMissing, "path" to "rules/work.json"),
                refused = FollowVersion(id = "b", modifiedAtMs = now - 9 * 60_000, receivedAtMs = now - 9 * 60_000),
                leftOut = listOf(
                    FollowLeftOut(cause = FollowLeftOutCause.GroupGone, group = "work", kind = FollowAdded.Node, name = ADDED),
                    FollowLeftOut(cause = FollowLeftOutCause.NameTaken, kind = FollowAdded.Subscription, name = "spare"),
                ),
            )
            "not_allowed" -> current.copy(state = FollowState.NotAllowed, problem = problem(ReasonCode.FollowNotAllowed, "device" to MAC_NAME, "here" to "Pixel 10"))
            "gone" -> current.copy(state = FollowState.Gone, problem = problem(ReasonCode.FollowProfileGone, "profile" to PROFILE))
            "unpaired" -> current.copy(state = FollowState.Unpaired, problem = problem(ReasonCode.LinkRemoved, "device" to MAC_NAME))
            else -> current
        }
        use(status)
        push(Notice.Payload.FollowChanged(status))
    }

    override fun names(): List<String> = profiles

    override fun vpn(): Boolean = true

    override fun text(name: String): String = file(name)

    override fun answer(method: String, params: String): String {
        val m = (METHODS + CONFIGURATION).first { it.name == method }
        return try {
            RivuletJson.encodeToString(JsonObject.serializer(), JsonObject(mapOf("result" to reply(m, params))))
        } catch (e: RpcException) {
            RivuletJson.encodeToString(JsonObject.serializer(), JsonObject(mapOf("error" to RivuletJson.encodeToJsonElement(RpcError.serializer(), e.error))))
        }
    }

    @Suppress("UNCHECKED_CAST")
    private fun <P, R> reply(m: RpcMethod<P, R>, params: String) =
        RivuletJson.encodeToJsonElement(m.result, RivuletJson.decodeFromString(m.params, params).let { if (m in CONFIGURATION) configuration(m.name, it) else call(m.name, it) } as R)

    fun answers(method: String): Boolean = METHODS.any { it.name == method }

    fun call(method: String, params: Any?): Any? = when (method) {
        Methods.linkStatus.name -> LinkStatus(devices = devices)
        Methods.linkJoin.name -> join(params as LinkJoin)
        Methods.linkRename.name -> (params as LinkRename).let { p -> edit(p.device) { it.copy(name = p.name) } }
        Methods.linkRemove.name -> {
            devices = devices.filter { it.id != (params as LinkTarget).device }
            changed()
        }
        Methods.linkAllow.name -> if (refuse) throw RpcException(ErrorCode.FORBIDDEN, "not from here") else edit((params as LinkTarget).device) { it.copy(access = LinkAccess()) }
        Methods.linkDisallow.name -> (params as LinkTarget).let { p ->
            edit(p.device) { it.copy(access = null) }.also { end("device_viewing:${p.device}") }
        }
        Methods.linkProfiles.name -> {
            val d = devices.firstOrNull { it.id == (params as LinkTarget).device } ?: throw RpcException(ErrorCode.NOT_FOUND, "no such device")
            if (d.state != LinkState.Connected) throw error(ReasonCode.LinkHostUnreachable, "device" to d.name)
            if (!followable) throw error(ReasonCode.FollowNotAllowed, "device" to d.name, "here" to "Pixel 10")
            macProfiles(d.id)
        }
        Methods.followStart.name -> start(params as FollowStart)
        Methods.followStatus.name -> follow
        Methods.followUpdate.name -> {
            follow = follow?.copy(checkedAtMs = System.currentTimeMillis())
            follow ?: throw RpcException(ErrorCode.NOT_FOUND, "this configuration follows none")
        }
        Methods.followStop.name -> stop((params as ProfileName).name)
        else -> throw RpcException(ErrorCode.UNSUPPORTED, "sample kernel has no $method")
    }

    private fun error(code: ReasonCode, vararg params: Pair<String, String>) =
        RpcException(RpcError(code = ErrorCode.UNREACHABLE, message = code.raw, params = params.associate { (k, v) -> k to JsonPrimitive(v) }, reasonCode = code))

    /** Any pairing code will do; one with `expired` in it is too old. */
    private fun join(p: LinkJoin): LinkJoined {
        val code = p.code
        if (Links.code(code) == null) throw error(ReasonCode.LinkCodeInvalid)
        if ("expired" in code) throw error(ReasonCode.LinkCodeExpired)
        val now = System.currentTimeMillis()
        val d = mac(now, LinkState.Connected).copy(name = Links.codeDevice(code) ?: MAC_NAME, pairedAtMs = now)
        devices = devices.filter { it.id != d.id } + d
        changed()
        // Paired for nothing more, the Mac does not let itself be followed.
        followable = p.follow
        return LinkJoined(device = d, profiles = if (p.follow) macProfiles(d.id) else emptyList())
    }

    private fun start(p: FollowStart): FollowStatus {
        val now = System.currentTimeMillis()
        val device = devices.first { it.id == p.device }
        val name = p.name ?: p.profile
        val status = FollowStatus(
            checkedAtMs = now, name = name, source = FollowSource(device = p.device, deviceName = device.name, profile = p.profile), state = FollowState.Current,
            version = FollowVersion(id = "a", modifiedAtMs = now - 3 * 3_600_000, receivedAtMs = now),
        )
        use(status)
        return status
    }

    /** The configuration in use follows: the file has only what was added here. */
    private fun use(status: FollowStatus) {
        follow = status
        val now = System.currentTimeMillis()
        val list = (responses[Methods.profileList.name] as List<*>).filterIsInstance<ProfileInfo>().filter { it.name != status.name }
        responses[Methods.profileList.name] = listOf(ProfileInfo(current = true, follows = status.source, modifiedAtMs = now, name = status.name)) + list.map { it.copy(current = false) }
        val view = responses[Methods.configGet.name] as ConfigView
        val own = view.config["nodes"].array.orEmpty().filter { it["name"].string == ADDED }
        val file = JsonObject(
            mapOf(
                "follow" to JsonObject(mapOf("device" to JsonPrimitive(status.source.device), "profile" to JsonPrimitive(status.source.profile))),
                "nodes" to JsonArray(own),
                "endpoints" to JsonArray(view.config["endpoints"].array.orEmpty().filter { it["name"].string == ADDED_ENDPOINT }),
                "groups" to JsonArray(listOf(JsonObject(mapOf("name" to JsonPrimitive("proxy"), "members" to JsonArray(listOf(JsonPrimitive(ADDED))))))),
            ),
        )
        responses[Methods.configGet.name] = view.copy(file = view.file.copy(config = file, profile = status.name))
    }

    private fun stop(name: String): Empty {
        follow = null
        val list = (responses[Methods.profileList.name] as List<*>).filterIsInstance<ProfileInfo>()
        responses[Methods.profileList.name] = list.map { if (it.name == name) it.copy(follows = null) else it }
        val view = responses[Methods.configGet.name] as ConfigView
        responses[Methods.configGet.name] = view.copy(file = view.file.copy(config = view.config))
        return Empty()
    }

    private fun edit(device: String, change: (LinkedDevice) -> LinkedDevice): LinkedDevice {
        devices = devices.map { if (it.id == device) change(it) else it }
        changed()
        return devices.first { it.id == device }
    }

    private fun changed(): Empty {
        push(Notice.Payload.LinkChanged(LinkStatus(devices = devices)))
        return Empty()
    }

    private fun macProfiles(id: String): List<LinkProfile> {
        val now = System.currentTimeMillis()
        val local = (responses[Methods.profileList.name] as List<*>).filterIsInstance<ProfileInfo>()
        fun follows(name: String) = local.firstOrNull { it.follows?.device == id && it.follows?.profile == name }?.name
        return listOf(
            LinkProfile(current = true, followedBy = follows(PROFILE), modifiedAtMs = now - 3 * 3_600_000, name = PROFILE),
            LinkProfile(current = false, followedBy = follows("出差"), modifiedAtMs = now - 6 * 86_400_000, name = "出差"),
        )
    }

    private fun mac(now: Long, state: LinkState) = LinkedDevice(
        id = MAC, lastSeenMs = if (state == LinkState.Connected) now else now - 5 * 3_600_000, name = MAC_NAME, pairedAtMs = now - 12 * 86_400_000,
        platform = LinkPlatform.Macos, role = LinkRole.Host, state = state, via = if (state == LinkState.Connected) LinkPath.Lan else null,
    )

    companion object {
        const val MAC = "Zm9sbG93LXNhbXBsZS1tYWM"
        const val MAC_NAME = "书房的 Mac"
        const val PROFILE = "日常"

        /** The node of the sample configuration that stands for one added on the phone. */
        const val ADDED = "us-naive"

        /** Its endpoint that stands for one added on the phone; the others are the Mac's. */
        const val ADDED_ENDPOINT = "wg"

        /** A code the sample Mac could show. */
        const val CODE = "rivulet://pair?v=1&k=c2FtcGxl&s=c2VjcmV0&p=9443&a=192.0.2.10&n=%E4%B9%A6%E6%88%BF%E7%9A%84%20Mac"

        private val CONFIGURATION: List<RpcMethod<*, *>> =
            listOf(
                Methods.configSchema, Methods.configGet, Methods.configHistory, Methods.configPlan, Methods.configRollback, Methods.configTakeover, Methods.configHandBack, Methods.configWrite,
                Methods.deviceGet, Methods.deviceSet, Methods.managedStatus, Methods.managedUpdate,
                Methods.profileCreate, Methods.profileDelete, Methods.profileList, Methods.profileRename, Methods.profileSwitch, Methods.selectorSelect, Methods.stateGet, Methods.subscriptionList, Methods.subscriptionUpdate,
            ) + SampleUpdate.METHODS

        private val METHODS: List<RpcMethod<*, *>> = listOf(
            Methods.linkStatus, Methods.linkJoin, Methods.linkRename, Methods.linkRemove, Methods.linkAllow, Methods.linkDisallow, Methods.linkProfiles,
            Methods.followStart, Methods.followStatus, Methods.followUpdate, Methods.followStop,
        )
    }
}
