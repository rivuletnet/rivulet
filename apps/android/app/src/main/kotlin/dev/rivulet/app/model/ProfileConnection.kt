package dev.rivulet.app.model

import dev.rivulet.app.logic.Cleaning
import dev.rivulet.app.logic.GroupFilter
import dev.rivulet.app.logic.Profile
import dev.rivulet.control.ConfigQuery
import dev.rivulet.control.ErrorCode
import dev.rivulet.control.EventKind
import dev.rivulet.control.GroupKind
import dev.rivulet.control.GroupStatus
import dev.rivulet.control.HandBack
import dev.rivulet.control.KernelConnection
import dev.rivulet.control.KernelSignal
import dev.rivulet.control.Methods
import dev.rivulet.control.PlanRequest
import dev.rivulet.control.ProfileQuery
import dev.rivulet.control.Rollback
import dev.rivulet.control.RpcException
import dev.rivulet.control.RpcMethod
import dev.rivulet.control.RuntimeState
import dev.rivulet.control.SubscriptionNode
import dev.rivulet.control.SubscriptionUpdate
import dev.rivulet.control.Takeover
import dev.rivulet.control.WritePatch
import dev.rivulet.control.array
import dev.rivulet.control.get
import dev.rivulet.control.string
import java.io.FileDescriptor
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.emptyFlow
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive

/**
 * The kernel for one configuration that is not in use (the macOS App's `ProfileConnection`):
 * what can be asked of such a one goes out with its name, and what is only about the one in use
 * does not go out at all. So a model given this instead of the kernel's connection cannot touch
 * the wrong configuration.
 */
class ProfileConnection(private val base: KernelConnection, val name: String) : KernelConnection {
    /** Why nothing is asked any more: the name is not that configuration's now. */
    @Volatile
    private var ended: String? = null

    fun end(reason: String?) {
        ended = reason
    }

    @Suppress("UNCHECKED_CAST")
    private fun <P> named(method: String, params: P): P {
        ended?.let { throw RpcException(ErrorCode.NOT_FOUND, it) }
        return when (params) {
            is ConfigQuery -> params.copy(profile = name)
            is ProfileQuery -> params.copy(profile = name)
            is PlanRequest -> params.copy(profile = name)
            is WritePatch -> params.copy(profile = name)
            is Takeover -> params.copy(profile = name)
            is HandBack -> params.copy(profile = name)
            is Rollback -> params.copy(profile = name)
            is SubscriptionUpdate -> params.copy(profile = name)
            else -> if (method in GENERAL) params else throw RpcException(ErrorCode.UNSUPPORTED, "$method is about the configuration in use")
        } as P
    }

    /** The events are the kernel's, which the store of the one in use hears. */
    override val signals: Flow<KernelSignal> = emptyFlow()

    override fun start() = Unit

    override fun stop() = Unit

    override fun subscribe(kinds: Set<EventKind>) = Unit

    override suspend fun <P, R> call(method: RpcMethod<P, R>, params: P): R = base.call(method, named(method.name, params))

    override suspend fun <P, R> call(method: RpcMethod<P, R>, params: P, timeoutMs: Long): R = base.call(method, named(method.name, params), timeoutMs)

    override suspend fun <P, R> call(method: RpcMethod<P, R>, params: P, fd: FileDescriptor, timeoutMs: Long): R =
        base.call(method, named(method.name, params), fd, timeoutMs)

    private companion object {
        /** What does not name a configuration and is no configuration's. */
        val GENERAL = setOf(Methods.configImport.name, Methods.configSchema.name, Methods.deviceGet.name, Methods.subscriptionParse.name)
    }
}

/** What a configuration that does not run has of it: its groups with their members, and the nodes
 * of its [subscriptions]; of the one the kernel starts with also what it goes on with then, as
 * `state.get` says ([kept]) while none runs. Nothing is tested or in use. */
fun runtimeOf(config: JsonElement, subscriptions: Map<String, List<SubscriptionNode>>, kept: RuntimeState? = null): RuntimeState {
    fun nodesOf(source: String) = subscriptions[source].orEmpty().map { it.name }
    fun taken(source: String, filter: JsonElement): List<String> {
        val nodes = nodesOf(source)
        val passing = GroupFilter.passing(nodes.map { Cleaning.short(it, source) }, filter["include"].string.orEmpty(), filter["exclude"].string.orEmpty()).orEmpty().toSet()
        val kept = nodes.filter { Cleaning.short(it, source) in passing }.ifEmpty { listOf("block") }
        return if (filter["sort"].string == "name") kept.sorted() else kept
    }
    val groups = LinkedHashMap<String, GroupStatus>()
    for (group in Profile.groups(config)) {
        val name = Profile.name(group) ?: continue
        val members = group["members"].array.orEmpty().flatMap { m -> m.string?.let(::listOf) ?: m["subscription"].string?.let { taken(it, m) }.orEmpty() }
        val kind = group["type"].string?.let(GroupKind::of) ?: GroupKind.Selector
        groups[name] = GroupStatus(inUse = false, kind = kind, manual = kind == GroupKind.Selector, members = members.distinct())
    }
    for (source in config["subscriptions"].array.orEmpty()) {
        val name = Profile.name(source) ?: continue
        if (name in groups || source["create_group"] == JsonPrimitive(false)) continue
        groups[name] = GroupStatus(inUse = false, kind = GroupKind.Selector, manual = true, members = nodesOf(name))
    }
    // Read at another moment than the configuration.
    val chosen = kept?.selectors.orEmpty().filter { (group, member) -> groups[group]?.members.orEmpty().contains(member) }
    for ((group, member) in chosen) groups[group] = groups.getValue(group).copy(tcp = member)
    return RuntimeState(components = emptyList(), groups = groups, mode = kept?.mode ?: "rule", selectors = chosen, subscriptions = subscriptions)
}
