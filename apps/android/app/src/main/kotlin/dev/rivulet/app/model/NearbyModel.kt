package dev.rivulet.app.model

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.rivulet.app.logic.ImportPlan
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.system.LocalNetwork
import dev.rivulet.control.Empty
import dev.rivulet.control.LinkPlatform
import dev.rivulet.control.Methods
import dev.rivulet.control.NewProfile
import dev.rivulet.control.RivuletJson
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.JsonObjectBuilder
import kotlinx.serialization.json.buildJsonObject
import kotlinx.serialization.json.put

/** A device that shares, or that this phone may share with. */
@Serializable
data class NearbyDevice(val id: String, val name: String, val platform: LinkPlatform)

/** One event of `rivulet share nearby`; which fields it has depends on [event]. */
@Serializable
private class NearbyEvent(
    val event: String,
    val devices: List<NearbyDevice> = emptyList(),
    val trouble: String? = null,
    val digits: String = "",
    val why: String = "",
    val offer: String = "",
    val device: String = "",
    val name: String = "",
    val text: String = "",
)

/**
 * Configurations straight from one device to another nearby. Others see this phone while a page that
 * brings a configuration in is in front ([show]); it looks for others while one is given ([look]).
 * Nothing goes on once the app is left.
 */
class NearbyModel(
    private val store: KernelStore,
    private val scope: CoroutineScope,
    private val sharing: Sharing,
    private val files: ImportFiles,
    private val localNetwork: LocalNetwork,
    /** What others see this phone as. */
    private val name: () -> String,
    /** Whether there is a configuration to start with. */
    private val configured: () -> Boolean,
    /** The first configuration came, and is in use. */
    private val imported: (ConfigImport.Result) -> Unit,
    /** One came and is kept: the page that waited for it is done. */
    private val received: () -> Unit,
    private val io: CoroutineDispatcher = Dispatchers.IO,
) {
    /** A configuration given to [device], whose screen shows [digits] once it asks. */
    data class Sending(val device: NearbyDevice, val digits: String? = null)

    /** How giving one to a device ended. */
    data class Outcome(val device: NearbyDevice, val text: String, val sent: Boolean = false)

    data class Offer(val id: String, val device: String, val name: String, val digits: String, val accepted: Boolean = false)

    var devices: List<NearbyDevice> by mutableStateOf(emptyList())
        private set

    /** `denied` or `failed`: nothing is found, and nobody finds this phone. */
    var trouble: String? by mutableStateOf(null)
        private set
    var sending: Sending? by mutableStateOf(null)
        private set

    /** By the device's id, until it is tried again or the page is left. */
    var outcomes: Map<String, Outcome> by mutableStateOf(emptyMap())
        private set

    /** The devices there are, and those that left with something to tell: the one given to, and
     * how it ended until the device is back, which is under another id. */
    val rows: List<NearbyDevice>
        get() {
            val ended = outcomes.values.map { it.device }.filter { d -> devices.none { it.name == d.name } }
            return (devices + listOfNotNull(sending?.device) + ended).distinctBy { it.id }
        }

    /** What another device wants to give, on its way in once accepted. */
    var offer: Offer? by mutableStateOf(null)
        private set

    /** The configuration last kept beside others, until told. */
    var saved: String? by mutableStateOf(null)

    /** Why the last one accepted did not come, on the page others see this phone by. */
    var problem: String? by mutableStateOf(null)
        private set

    /** Others can find this phone. */
    val seen: Boolean get() = shown && trouble == null && localNetwork.granted

    /** The pages now open that bring a configuration in. */
    private var pages = emptySet<Any>()
    private var front = false
    private var looking = false

    /** One came in and is being kept. */
    private var keeping = false
    private var link: NearbyLink? = null

    /** What the [link] was told last. */
    private var shown by mutableStateOf(false)
    private var looked = false

    /** Tells the events of the [link] from those of one that ended. */
    private var turn = 0

    /** The app came to the front, or left it. */
    fun front(now: Boolean) {
        front = now
        settle()
    }

    /** Lets others see this phone while [page] is open. The first time, this asks for the local
     * network. */
    fun show(page: Any) {
        pages += page
        ask()
        settle()
    }

    /** [page] was left. What was accepted comes in first. */
    fun hide(page: Any) {
        pages -= page
        if (pages.isEmpty()) problem = null
        settle()
    }

    private fun ask() {
        if (localNetwork.askFirst()) localNetwork.allow()
    }

    /** The permission may have changed. */
    fun recheck() {
        link?.recheck()
    }

    /** Looks for devices to give one to, until [rest]. */
    fun look() {
        looking = true
        ask()
        settle()
    }

    fun rest() {
        cancel()
        looking = false
        devices = emptyList()
        outcomes = emptyMap()
        settle()
    }

    fun send(to: NearbyDevice, name: String, text: String) {
        val link = link ?: return
        outcomes -= to.id
        sending = Sending(to)
        link.tell("send") {
            put("to", to.id)
            put("name", name)
            put("text", text)
        }
    }

    /** Takes back what waits for an answer. */
    fun cancel() {
        if (sending == null) return
        sending = null
        link?.tell("cancel")
    }

    fun answer(accept: Boolean) {
        val o = offer?.takeIf { !it.accepted } ?: return
        offer = if (accept) o.copy(accepted = true) else null
        link?.tell("answer") {
            put("offer", o.id)
            put("accept", accept)
        }
    }

    /** Brings the [link] to what is wanted of it now. */
    private fun settle() {
        val show = pages.isNotEmpty() || keeping || offer?.accepted == true
        if (!front || !show && !looking) return stop()
        val link = link ?: start()
        if (show != shown) {
            shown = show
            if (!show) offer = null
            link.tell(if (show) "show" else "hide")
        }
        if (looking != looked) {
            looked = looking
            link.tell(if (looking) "look" else "rest")
        }
    }

    private fun start(): NearbyLink {
        val mine = ++turn
        return sharing.nearby(name()) { json ->
            // On the kernel's thread, as it can hold a whole configuration.
            val e = RivuletJson.decodeFromString<NearbyEvent>(json)
            scope.launch { if (mine == turn) happened(e) }
        }.also { link = it }
    }

    private fun stop() {
        turn++
        link?.end()
        link = null
        shown = false
        looked = false
        devices = emptyList()
        trouble = null
        sending?.let { ended(LOST) }
        withdrawn()
    }

    private fun NearbyLink.tell(what: String, more: JsonObjectBuilder.() -> Unit = {}) = command(
        buildJsonObject {
            put("do", what)
            more()
        }.toString(),
    )

    private fun happened(e: NearbyEvent) {
        when (e.event) {
            "devices" -> if (looking) devices = e.devices
            "trouble" -> trouble = e.trouble
            "waiting" -> sending = sending?.copy(digits = e.digits)
            "declined" -> ended(tr(S.recipient_didn_t_accept))
            "sent" -> ended(tr(S.sent_to_recipient), sent = true)
            "failed" -> ended(
                when (e.why) {
                    "unreachable" -> Phrase.reason("download.connect")
                    "busy" -> tr(S.recipient_is_reviewing_another_transfer)
                    "version" -> tr(S.versions_differ_update_and_retry)
                    else -> LOST
                },
            )
            "offered" -> {
                problem = null
                offer = Offer(e.offer, e.device, e.name, e.digits)
            }
            "withdrawn" -> if (offer?.id == e.offer) {
                withdrawn()
                settle()
            }
            "received" -> {
                if (offer?.id == e.offer) offer = null
                keeping = true
                scope.launch {
                    keep(e.name, e.text)
                    keeping = false
                    settle()
                }
            }
        }
    }

    private fun ended(how: String, sent: Boolean = false) {
        val device = sending?.device ?: return
        sending = null
        outcomes += device.id to Outcome(device, how, sent)
    }

    private fun withdrawn() {
        if (offer?.accepted == true) fail(tr(S.transfer_incomplete_ask_the_sender_to_try))
        offer = null
    }

    private fun fail(why: String) {
        if (pages.isEmpty()) store.actionError = why else problem = why
    }

    /** Keeps what came as a configuration of its own, in use only when it is the first. */
    private suspend fun keep(called: String, text: String) {
        val first = !configured()
        try {
            val taken = if (first) emptySet() else store.call(Methods.profileList, Empty()).map { it.name }.toSet()
            val name = ImportPlan.profileName("$called.jsonc", taken)
            val vpn = when (val c = withContext(io) { files.check(name, text) }) {
                is ConfigImport.Checked.Ok -> c.vpn
                is ConfigImport.Checked.Failed -> error(c.result.reason)
            }
            val made = store.call(Methods.profileCreate, NewProfile(actor = KernelStore.ACTOR, config = text, name = name, select = first))
            if (!store.status.isOpen) store.changed()
            if (first) imported(ConfigImport.Result.Imported(made.name, vpn)) else saved = made.name
            received()
        } catch (e: Exception) {
            fail(tr(S.creation_failed_reason, KernelStore.message(e)))
        }
    }

    private companion object {
        val LOST: String get() = tr(S.disconnected_status)
    }
}
