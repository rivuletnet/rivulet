package dev.rivulet.app.sample

import dev.rivulet.app.logic.ChangeBase
import dev.rivulet.app.logic.ComponentCheck
import dev.rivulet.app.logic.ConfigText
import dev.rivulet.app.logic.JsonText
import dev.rivulet.app.logic.Profile
import dev.rivulet.app.logic.pretty
import dev.rivulet.control.ConfigQuery
import dev.rivulet.control.ConfigView
import dev.rivulet.control.CreatedProfile
import dev.rivulet.control.Empty
import dev.rivulet.control.ErrorCode
import dev.rivulet.control.FileLayer
import dev.rivulet.control.HandBack
import dev.rivulet.control.HistoryChanges
import dev.rivulet.control.HistoryEntry
import dev.rivulet.control.HistorySource
import dev.rivulet.control.ManagedStatus
import dev.rivulet.control.Methods
import dev.rivulet.control.NewProfile
import dev.rivulet.control.Notice
import dev.rivulet.control.ConfigDiagnostic
import dev.rivulet.control.InvalidConfig
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.Rollback
import dev.rivulet.control.PlanRequest
import dev.rivulet.control.Preview
import dev.rivulet.control.ProfileInfo
import dev.rivulet.control.ProfileName
import dev.rivulet.control.ProfileQuery
import dev.rivulet.control.ProfileSelection
import dev.rivulet.control.ReasonCode
import dev.rivulet.control.RenameProfile
import dev.rivulet.control.RpcError
import dev.rivulet.control.RpcException
import dev.rivulet.control.SubscriptionStatus
import dev.rivulet.control.SubscriptionUpdate
import dev.rivulet.control.Takeover
import dev.rivulet.control.Version
import dev.rivulet.control.WritePatch
import dev.rivulet.control.array
import dev.rivulet.control.get
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive

/**
 * The sample kernel's configurations: the one in use is the kernel's own answers, the others are
 * kept here until they are switched to. The same while the sample kernel is stopped.
 */
internal class SampleProfiles(private val responses: MutableMap<String, Any>, private val push: (Notice.Payload) -> Unit) {
    /** An answer, which may be nothing. */
    class Answer(val value: Any?)

    /** [versions] are those its file had, the oldest first, the last as it is now. */
    private class Unused(val view: ConfigView, val managed: ManagedStatus?, val versions: List<Pair<HistoryEntry, ConfigView>> = emptyList())

    private val unused = mutableMapOf<String, Unused>()

    /** What was a provider's before it was made the user's own. */
    private val given = mutableMapOf<String, Unused>()

    /** The configuration the first use made. */
    private var firstUse: String? = null

    @Suppress("UNCHECKED_CAST")
    var list: List<ProfileInfo>
        get() = responses[Methods.profileList.name] as List<ProfileInfo>
        set(value) {
            responses[Methods.profileList.name] = value
        }

    private val current get() = list.firstOrNull { it.current }?.name

    /** The answer to a request about configurations, or about one that is not in use; null for
     * what the kernel answers itself. */
    fun answer(method: String, params: Any?): Answer? {
        val about = when (params) {
            is ConfigQuery -> params.profile
            is ProfileQuery -> params.profile
            is PlanRequest -> params.profile
            is WritePatch -> params.profile
            is Takeover -> params.profile
            is HandBack -> params.profile
            is Rollback -> params.profile
            is SubscriptionUpdate -> params.profile
            else -> null
        }
        val name = about ?: current
        val bad = broken[name]
        if (name != null && params is WritePatch) params.config?.let { return Answer(write(name, it, bad)) }
        if (bad != null) when (params) {
            is ConfigQuery -> throw invalid(bad.text, bad.what)
            is PlanRequest -> (params.variant as? PlanRequest.Variant.Config)?.let { if (bad.what in it.value) throw invalid(it.value, bad.what) }
            else -> Unit
        }
        if (about != null && about != current) return Answer(if (params is Rollback) goBack(about, params) else other(method, about))
        return when (params) {
            is ProfileSelection -> Answer(switch(params.name))
            is RenameProfile -> Answer(rename(params.name, params.newName))
            is NewProfile -> Answer(create(params))
            is ProfileName -> if (method == Methods.profileDelete.name) Answer(delete(params.name)) else null
            else -> null
        }
    }

    /** The versions of the configuration in use. */
    @Suppress("UNCHECKED_CAST")
    private var history: List<HistoryEntry>
        get() = responses[Methods.configHistory.name] as? List<HistoryEntry> ?: emptyList()
        set(value) {
            responses[Methods.configHistory.name] = value
        }

    private fun kept(name: String): Unused = unused.getOrPut(name) {
        val info = list.firstOrNull { it.name == name } ?: throw RpcException(ErrorCode.NOT_FOUND, "no profile '$name'")
        val text = SampleImport.profileText(if (info.source != null) "日常" else name)
        val config = ConfigText.parse(text) ?: JsonNull
        val view = ConfigView(config = config, file = FileLayer(config = config, fromFile = true, path = "config/profiles/$name.jsonc", profile = name, text = text), generation = 7, overlays = emptyList())
        if (info.source == null) Unused(view, null, versions(view)) else Unused(followed(view), SampleKernel.managed(System.currentTimeMillis()).copy(failure = null))
    }

    /** The last two of [view]: its last rule came with the one there is now. */
    private fun versions(view: ConfigView): List<Pair<HistoryEntry, ConfigView>> {
        val config = view.config as? JsonObject ?: return emptyList()
        val less = JsonObject(config + ("rules" to JsonArray(config["rules"].array.orEmpty().dropLast(1))))
        val now = System.currentTimeMillis()
        return listOf(
            entry(view, 4, now - 9 * 86_400_000L, HistorySource.Startup) to view.copy(config = less, generation = 4, file = view.file.copy(config = less, text = JsonText.pretty(less))),
            entry(view, view.generation, now - 3 * 86_400_000L, HistorySource.Write) to view,
        )
    }

    private fun entry(view: ConfigView, generation: Long, atMs: Long, source: HistorySource) = HistoryEntry(
        actor = "Android App".takeIf { source != HistorySource.Startup }, appliedAtMs = atMs, generation = generation, profile = view.file.profile, source = source,
        changes = HistoryChanges(
            items = emptyList(), controlChanged = false, dnsRulesChanged = false, dnsSettingsChanged = false, latencyTestChanged = false,
            routeRulesChanged = true, routeSettingsChanged = false, rulesMoved = false, subscriptionsChanged = false,
        ),
    )

    /** The file of [name], which is not in use, as it was; the one in use has no part in it. */
    private fun goBack(name: String, to: Rollback): Version {
        val it = kept(name)
        val (_, then) = it.versions.firstOrNull { (e, _) -> e.generation == to.generation } ?: throw RpcException(ErrorCode.NOT_FOUND, "no generation ${to.generation}")
        val next = then.copy(generation = it.view.generation + 1)
        unused[name] = Unused(next, it.managed, it.versions + (entry(next, next.generation, System.currentTimeMillis(), HistorySource.Rollback) to next))
        changed()
        return Version(generation = next.generation)
    }

    /** [view] as its provider's: the file says only whose. */
    private fun followed(view: ConfigView): ConfigView {
        val text = SampleImport.profileText("机场A")
        val file = ConfigText.parse(text) as JsonObject
        return view.copy(config = JsonObject(view.config as JsonObject + file), file = view.file.copy(config = file, text = text))
    }

    private class Broken(val text: String, val what: String)

    private val broken = mutableMapOf<String, Broken>()

    /** The file of [name] holds [text], which cannot be used while it has [what] in it. */
    fun spoil(name: String, text: String, what: String) {
        broken[name] = Broken(text, what)
    }

    /** The file of [name]. */
    fun text(name: String): String = broken[name]?.text
        ?: (if (name == current) responses[Methods.configGet.name] as ConfigView else kept(name).view).file.text.orEmpty()

    private fun invalid(text: String, what: String): RpcException {
        val before = text.substringBefore(what)
        val found = InvalidConfig(listOf(ConfigDiagnostic(line = before.count { it == '\n' } + 1L, column = before.length - before.lastIndexOf('\n').toLong(), message = "unknown outbound", path = "/final")))
        return RpcException(RpcError(code = ErrorCode.INVALID_CONFIG, message = "invalid configuration", data = RivuletJson.encodeToJsonElement(InvalidConfig.serializer(), found)))
    }

    private fun write(name: String, text: String, bad: Broken?): Version {
        if (bad != null && bad.what in text) throw invalid(text, bad.what)
        broken.remove(name)
        val view = if (name == current) responses[Methods.configGet.name] as ConfigView else kept(name).view
        val config = ConfigText.parse(text) ?: JsonNull
        val written = view.copy(config = config, generation = view.generation + 1, file = view.file.copy(config = config, text = text))
        if (name == current) responses[Methods.configGet.name] = written else unused[name] = Unused(written, null)
        return Version(generation = written.generation)
    }

    fun keep(name: String, view: ConfigView) {
        unused[name] = Unused(view, null)
    }

    /** The configuration in use, or [profile], is a provider's, which gave [config] or what it has. */
    fun provide(profile: String?, config: JsonElement?, path: String?, status: ManagedStatus) {
        val view = if (profile == null) responses[Methods.configGet.name] as ConfigView else kept(profile).view
        val given = followed(if (config == null) view else view.copy(config = config, overlays = emptyList()))
            .let { it.copy(file = it.file.copy(path = path ?: it.file.path)) }
        if (profile != null) return unused.set(profile, Unused(given, status))
        responses[Methods.configGet.name] = given
        responses[Methods.managedStatus.name] = status
    }

    /** The configuration in use is the user's own from now on. */
    fun takeOver() {
        val managed = responses.remove(Methods.managedStatus.name) as? ManagedStatus
        current?.let { taken(it, Unused(responses[Methods.configGet.name] as ConfigView, managed)) }
        responses[Methods.configGet.name] = own(responses[Methods.configGet.name] as ConfigView)
    }

    private fun taken(name: String, was: Unused) {
        given[name] = was
        list = list.map { if (it.name == name) it.copy(provider = was.managed?.source, source = null) else it }
    }

    /** The configuration in use follows its provider again. */
    fun handBack() {
        val was = current?.let(::returned) ?: return
        responses[Methods.configGet.name] = was.view
        was.managed?.let { responses[Methods.managedStatus.name] = it }
    }

    private fun returned(name: String): Unused? {
        list = list.map { if (it.name == name) it.copy(provider = null, source = it.provider) else it }
        return given.remove(name)
    }

    /** What [view]'s provider gave, as the user's own. */
    private fun own(view: ConfigView): ConfigView {
        val config = ChangeBase(view).config
        return view.copy(
            config = JsonObject(view.config as JsonObject - "managed"), generation = view.generation + 1,
            file = view.file.copy(config = config, text = JsonText.pretty(config)),
        )
    }

    private fun other(method: String, name: String): Any? {
        val it = kept(name)
        return when (method) {
            Methods.configGet.name -> it.view
            Methods.managedStatus.name -> it.managed
            Methods.configHistory.name -> it.versions.map { (entry, _) -> entry }
            Methods.subscriptionList.name -> {
                val known = (responses[method] as List<*>).filterIsInstance<SubscriptionStatus>()
                it.view.config["subscriptions"].array.orEmpty().mapNotNull(Profile::name)
                    .map { n -> known.firstOrNull { s -> s.name == n } ?: SampleKernel.sourceStatus(System.currentTimeMillis()).copy(name = n) }
            }
            Methods.configTakeover.name -> {
                unused[name] = Unused(own(it.view), null)
                taken(name, it)
                changed()
                Version(generation = 8)
            }
            Methods.configHandBack.name -> {
                returned(name)?.let { was -> unused[name] = was }
                changed()
                Version(generation = 8)
            }
            Methods.configPlan.name -> (responses[method] as Preview).copy(baseGeneration = it.view.generation, affectedFlows = 0)
            else -> Version(generation = 8)
        }
    }

    private fun switch(name: String): Version {
        val next = kept(name)
        val from = current
        if (from != null && from != name) (responses[Methods.configGet.name] as ConfigView).let { view ->
            unused[from] = Unused(view, responses[Methods.managedStatus.name] as? ManagedStatus, history.map { it to view })
        }
        unused.remove(name)
        history = next.versions.map { (entry, _) -> entry }
        responses[Methods.configGet.name] = next.view.copy(generation = 53)
        if (next.managed != null) responses[Methods.managedStatus.name] = next.managed else responses.remove(Methods.managedStatus.name)
        list = list.map { it.copy(current = it.name == name) }
        push(Notice.Payload.ProfileChanged(ProfileName(name = name)))
        return Version(generation = 53)
    }

    private fun rename(name: String?, to: String): Empty {
        val from = name ?: current
        if (list.any { it.name == to }) throw refused(ReasonCode.ProfileExists, to)
        unused.remove(from)?.let { unused[to] = Unused(it.view.copy(file = it.view.file.copy(profile = to)), it.managed, it.versions) }
        if (from == current) (responses[Methods.configGet.name] as ConfigView).let { responses[Methods.configGet.name] = it.copy(file = it.file.copy(profile = to)) }
        list = list.map { if (it.name == from) it.copy(name = to) else it }
        if (firstUse == from) firstUse = null
        return changed()
    }

    private fun delete(name: String): Empty {
        if (name == current) throw refused(ReasonCode.ProfileCurrent, name)
        if (list.none { it.name == name }) throw RpcException(ErrorCode.NOT_FOUND, "no profile '$name'")
        list = list.filter { it.name != name }
        unused.remove(name)
        return changed()
    }

    private fun create(p: NewProfile): CreatedProfile {
        list.firstOrNull { p.url != null && (it.source ?: it.provider) == p.url }?.let { same ->
            val at = System.currentTimeMillis()
            list = list.map { if (it.name == same.name) it.copy(checkedAtMs = at, updatedAtMs = at) else it }
            if (p.select == true && !same.current) switch(same.name)
            changed()
            return CreatedProfile(existing = true, name = same.name)
        }
        val like = p.name ?: "机场B"
        val earlier = firstUse.takeIf { p.firstUse == true }
        val name = if (p.firstUse == true) ComponentCheck.uniqueName(like, list.map { it.name }.toSet() - setOfNotNull(earlier)) else like
        if (earlier != null) {
            list = list.filter { it.name != earlier }
            unused.remove(earlier)
        }
        if (list.any { it.name == name }) throw refused(ReasonCode.ProfileExists, name)
        val now = System.currentTimeMillis()
        val select = p.select == true
        val first = list.isEmpty()
        list = list + ProfileInfo(current = false, modifiedAtMs = now, name = name, source = p.url, updatedAtMs = now.takeIf { p.url != null })
        if (select || first) switch(name)
        if (p.firstUse == true) firstUse = name
        changed()
        return CreatedProfile(name = name)
    }

    private fun changed(): Empty {
        push(Notice.Payload.ProfileListChanged(Empty()))
        return Empty()
    }

    private fun refused(code: ReasonCode, name: String) =
        RpcException(RpcError(code = ErrorCode.INVALID_CONFIG, message = code.raw, params = mapOf("name" to JsonPrimitive(name)), reasonCode = code))
}
