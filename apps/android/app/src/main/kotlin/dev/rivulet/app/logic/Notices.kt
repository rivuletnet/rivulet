package dev.rivulet.app.logic

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import dev.rivulet.control.Conclusion
import dev.rivulet.control.ConclusionButton
import dev.rivulet.control.ConclusionKind
import dev.rivulet.control.ConclusionLevel
import dev.rivulet.control.ConclusionObject
import dev.rivulet.control.ConclusionObjectKind
import dev.rivulet.control.TextTable

/**
 * What the kernel's conclusions say in a notification and in the app's notices, and where
 * they open. The level is the kernel's: what needs the user is notified on its kind's
 * channel, what tells why on one channel that is off until the user turns it on; the words are the
 * text table's, the buttons the ones the kernel names.
 */
object Notices {
    /** The notification channels' groups: the two levels that notify, and the app's messages. */
    enum class Group(val id: String, private val localized: () -> String) {
        NeedsYou("needs_you", { TextTable.level.getValue("needs_you") }),
        TellsWhy("tells_why", { TextTable.level.getValue("tells_why") }),
        Messages("messages", { tr(S.app_messages) });

        val label: String get() = localized()
    }

    /** How much a channel interrupts when it is created; the user can change that later, the app
     * cannot. */
    enum class Weight { High, Plain, Silent }

    /** The notifications by what they are about, each with its switch in the app and its channel of
     * the system's: in the order, the groups and the words of the iPhone's. */
    enum class Channel(val id: String, private val localized: () -> String, val group: Group, val weight: Weight = Weight.Plain) {
        Nodes("attention_nodes", { tr(S.nodes_and_groups) }, Group.NeedsYou, Weight.High),
        Network("attention_device", { TextTable.objectKind.getValue("network") }, Group.NeedsYou),
        Subscriptions("attention_subscriptions", { TextTable.objectKind.getValue("subscription") }, Group.NeedsYou),
        RuleSets("attention_rule_sets", { TextTable.objectKind.getValue("rule_set") }, Group.NeedsYou),
        Tailscale("attention_tailscale", { "Tailscale" }, Group.NeedsYou),
        TellsWhy("attention_slower", { TextTable.level.getValue("tells_why") }, Group.TellsWhy),

        /** Told once as it begins, without a sound. No less important than the others: the system
         * would fold it into the VPN's own, and its button with it. */
        Viewing("attention_viewing", { tr(S.a_device_is_viewing) }, Group.Messages),

        /** Without a sound, as a file asks nothing of the user. */
        Files("taildrop_received", { tr(S.files_received) }, Group.Messages, Weight.Silent),
        Revoked("vpn_revoked", { TextTable.message.getValue("vpn_revoked") }, Group.Messages, Weight.High),

        /** Only in a build that has a source of updates. */
        Update("software_update", { TextTable.message.getValue("update.title") }, Group.Messages, Weight.Silent);

        val label: String get() = localized()

        /** Whether it is on before the user touches it. */
        val onByDefault: Boolean get() = this != TellsWhy
    }

    /** Where a notification or a card opens the app. */
    sealed interface Target {
        data class Group(val name: String) : Target
        data class Node(val tag: String) : Target
        data class Network(val id: String) : Target
        data class Service(val name: String) : Target
        data object RuleSets : Target
        data class Endpoint(val name: String) : Target

        /** The question whether to take the endpoint [name] out. */
        data class RemoveEndpoint(val name: String) : Target
        data class Source(val name: String) : Target
        data object Config : Target
        data class Device(val id: String) : Target

        /** What the newer version of the app brings. */
        data object Update : Target

        /** As an intent carries it: `group:auto`. */
        fun encode(): String = when (this) {
            is Group -> "group:$name"
            is Node -> "node:$tag"
            is Network -> "network:$id"
            is Service -> "service:$name"
            RuleSets -> "rule_sets"
            is Endpoint -> "endpoint:$name"
            is RemoveEndpoint -> "remove_endpoint:$name"
            is Source -> "source:$name"
            Config -> "config"
            is Device -> "device:$id"
            Update -> "update"
        }

        companion object {
            fun decode(s: String): Target? {
                val name = s.substringAfter(':', "")
                return when (s.substringBefore(':')) {
                    "group" -> Group(name)
                    "node" -> Node(name)
                    "network" -> Network(name)
                    "service" -> Service(name)
                    "rule_sets" -> RuleSets
                    "endpoint" -> Endpoint(name)
                    "remove_endpoint" -> RemoveEndpoint(name)
                    "source" -> Source(name)
                    "config" -> Config
                    "device" -> Device(name)
                    "update" -> Update
                    else -> null
                }
            }
        }
    }

    /** A button: the kernel names it, the words are the table's, what it does the app's. */
    sealed interface Button {
        val label: String

        /** Opens the app at [target]. */
        data class Open(override val label: String, val target: Target) : Button

        /** Opens [url] in the browser. */
        data class Browse(override val label: String, val url: String) : Button

        /** Asks the kernel to update the managed configuration again. */
        data class RetryManaged(override val label: String) : Button

        /** Goes direct for a while past the login page (`captive.bypass`). */
        data class TemporaryDirect(override val label: String) : Button

        /** Asks for the local network permission, or opens the system's settings for it. */
        data object AllowLocalNetwork : Button {
            override val label: String get() = tr(S.allow)
        }

        /** Stops letting the paired device [device] look at this phone (`link.disallow`). */
        data class StopAccess(val device: String) : Button {
            override val label: String get() = TextTable.message.getValue("link_disallow")
        }

        /** Opens the app and starts the VPN: the system asks first while another VPN holds it. */
        data object Reconnect : Button {
            override val label: String get() = tr(S.reconnect)
        }
    }

    /**
     * What a conclusion says: [title] its headline, [body] the figures under it, [buttons] the
     * kernel's in its order. [channel] is where it is notified, if its level is notified.
     */
    data class Note(
        val key: String,
        val channel: Channel?,
        val title: String,
        val body: String?,
        val target: Target?,
        val buttons: List<Button> = emptyList(),
        val silent: Boolean = false,
        /** When it began, for what only the app knows; a conclusion tells it itself. */
        val sinceMs: Long? = null,
        /** How urgent one of the app's own is; a conclusion's follows from its kind. */
        val tone: NoticeTone = NoticeTone.Problem,
    )

    /** Where a conclusion opens: its object. */
    fun target(c: Conclusion): Target? = target(c.kind, c.`object`, c.args)

    fun target(kind: ConclusionKind, about: ConclusionObject, args: Map<String, String>?): Target? {
        val name = about.name
        return when (about.kind) {
            ConclusionObjectKind.Network -> name.takeIf { it.isNotEmpty() }?.let(Target::Network)
            ConclusionObjectKind.Node -> args?.get("group")?.let(Target::Group) ?: Target.Node(name)
            ConclusionObjectKind.Group -> Target.Group(name)
            ConclusionObjectKind.Site -> Target.Service(name)
            ConclusionObjectKind.Subscription -> source(about, args)
            ConclusionObjectKind.RuleSet -> Target.RuleSets
            ConclusionObjectKind.Endpoint -> Target.Endpoint(name)
            // The managed profile's host is the device's object.
            ConclusionObjectKind.Device -> if (kind == ConclusionKind.ManagedFailed) Target.Config else args?.get("device")?.let(Target::Device)
            else -> null
        }
    }

    /** A node source; the configuration, for the provider it follows as a whole. */
    private fun source(about: ConclusionObject, args: Map<String, String>?): Target =
        if (args?.get("managed") == "true") Target.Config else Target.Source(args?.get("subscription") ?: about.name)

    /** The app's action for one of the kernel's buttons; null for one the app cannot do. */
    fun button(b: ConclusionButton, c: Conclusion): Button? {
        val label = ConclusionText.button(b)
        val args = c.args.orEmpty()
        return when (b) {
            ConclusionButton.OpenGroup -> target(c)?.let { Button.Open(label, it) }
            ConclusionButton.Login -> (args["portal"] ?: args["login_url"])?.let { Button.Browse(label, it) } ?: target(c)?.let { Button.Open(label, it) }
            ConclusionButton.TemporaryDirect -> Button.TemporaryDirect(label)
            ConclusionButton.OpenRuleSet -> Button.Open(label, Target.RuleSets)
            ConclusionButton.RetryManaged -> Button.RetryManaged(label)
            ConclusionButton.OpenSubscription -> Button.Open(label, source(c.`object`, args))
            // The notice opens the device's page itself.
            ConclusionButton.OpenDevice -> args["device"]?.let(Button::StopAccess)
            // The versions of the configuration, which say what each of them changed.
            ConclusionButton.OpenChange -> Button.Open(label, Target.Config)
            // Android's VPN service has no other capture to put back.
            ConclusionButton.RestoreCapture, is ConclusionButton.Unknown -> null
        }
    }

    /** Whoever added a tailnet out of curiosity gets rid of it where it asks for its login. */
    private fun unwanted(c: Conclusion): Button? =
        if (c.kind.raw == "tailscale_needs_login") Button.Open(tr(S.no_thanks), Target.RemoveEndpoint(c.`object`.name)) else null

    /** The channel a conclusion of [kind] is notified on, by its level; none for a network that
     * wants a login, as the system opens the login page itself. */
    fun channel(level: ConclusionLevel, kind: String): Channel? = if (kind == "device_viewing") Channel.Viewing else when (level) {
        ConclusionLevel.NeedsYou -> when (kind) {
            "node_down", "group_down" -> Channel.Nodes
            "captive_portal" -> null
            "subscription_expired", "subscription_used_up", "subscription_expiring", "subscription_quota_low", "managed_failed" -> Channel.Subscriptions
            "rule_set_empty" -> Channel.RuleSets
            "tailscale_needs_login", "tailscale_needs_approval" -> Channel.Tailscale
            else -> Channel.Network
        }
        ConclusionLevel.TellsWhy -> Channel.TellsWhy
        else -> null
    }

    /** What [c] says, wherever it shows. */
    fun note(c: Conclusion, networkName: (String) -> String? = { null }): Note {
        val said = ConclusionText.said(c)
        return Note(
            key = c.key,
            channel = channel(c.level, c.kind.raw),
            title = ConclusionText.headline(said, networkName),
            // Whose program looks is told in the app only.
            body = if (c.kind == ConclusionKind.DeviceViewing) null else ConclusionText.detail(said, networkName),
            target = target(c),
            buttons = c.buttons.orEmpty().mapNotNull { button(it, c) } + listOfNotNull(unwanted(c)),
            // What tells why never interrupts.
            silent = c.level != ConclusionLevel.NeedsYou,
        )
    }

    /** Android's own: onRevoke, when another VPN took over or the system settings switched it
     * off; which of the two is not told, so the title does not say. */
    val revoked get() = Note(
        "vpn_revoked", Channel.Revoked, TextTable.message.getValue("vpn_revoked"), TextTable.message.getValue("vpn_revoked/body"), null,
        listOf(Button.Reconnect),
    )

    /** The version [version] of the app is here, or waits to be downloaded. */
    fun update(version: String) = Note("software_update", Channel.Update, TextTable.message.getValue("update.title"), UpdateLook.new(version), Target.Update, silent = true)

    /** Android's own: a connection to [address] on the local network, which the system blocks
     * without its permission. */
    fun localNetwork(address: String, sinceMs: Long? = null) = Note(
        "local_network", Channel.Network, TextTable.message.getValue("local_network"),
        TextTable.fill(TextTable.message.getValue("local_network/body"), mapOf("address" to address)), null,
        listOf(Button.AllowLocalNetwork), sinceMs = sinceMs,
    )
}
