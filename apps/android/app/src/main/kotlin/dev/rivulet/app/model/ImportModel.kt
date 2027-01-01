package dev.rivulet.app.model

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import dev.rivulet.app.logic.BoundPatch
import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.ChangeBase
import dev.rivulet.app.logic.ConfigPatch
import dev.rivulet.app.logic.ConfigText
import dev.rivulet.app.logic.FollowedFile
import dev.rivulet.app.logic.ImportPlan
import dev.rivulet.app.logic.JsonText
import dev.rivulet.app.logic.Links
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.Profile
import dev.rivulet.app.logic.ReasonText
import dev.rivulet.app.logic.pretty
import dev.rivulet.control.ConfigImportFormat
import dev.rivulet.control.ConfigImportInput
import dev.rivulet.control.ConfigImportPreview
import dev.rivulet.control.ConfigView
import dev.rivulet.control.CreatedProfile
import dev.rivulet.control.Empty
import dev.rivulet.control.Methods
import dev.rivulet.control.NewProfile
import dev.rivulet.control.ProfileQuery
import dev.rivulet.control.RpcException
import dev.rivulet.control.RuleSetType
import dev.rivulet.control.SubscriptionParse
import dev.rivulet.control.SubscriptionUpdate
import dev.rivulet.control.UserInfo
import dev.rivulet.control.call
import dev.rivulet.control.get
import dev.rivulet.control.string
import dev.rivulet.embed.EmbedException
import dev.rivulet.embed.OpenedShare
import dev.rivulet.embed.ShareException
import dev.rivulet.embed.shareOpen
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.serialization.json.JsonElement

/**
 * Bringing a configuration in (the macOS App's `ImportModel`): an address, pasted or scanned
 * text or a file is read by the kernel (`config.import`, or `subscription.parse` for a list of
 * nodes; the embedded kernel's `first_profile` while it does not run). A whole configuration
 * becomes a new one that is switched to, and from an address it follows its provider; nodes
 * alone go into a group of the configuration in use, or make the first one. From the nodes page
 * it adds to a configuration there is ([into]) and takes only the nodes of whatever comes.
 */
class ImportModel(
    private val store: KernelStore,
    private val importer: ImportFiles,
    private val scope: CoroutineScope,
    /** Where files are read and the embedded kernel converts; the tests run it on their own
     * scheduler. */
    private val io: CoroutineDispatcher = Dispatchers.IO,
    /** A pairing code was pasted or scanned: it goes to the page that pairs. */
    private val pair: (String) -> Unit = {},
    /** What was given could be read. */
    private val wasRead: () -> Unit = {},
    /** For the first use: whatever comes becomes a configuration, nodes alone too, in the place
     * of the one made so before. */
    private val fresh: Boolean = false,
    /** The configuration of [store], by its name, that takes the nodes and nothing else of what
     * comes; null for the import that makes one. */
    val into: String? = null,
    /** Opens a sealed configuration with its passphrase; blocking. */
    private val open: (String, String) -> OpenedShare = ::shareOpen,
) {
    sealed interface Preview {
        val skipped: List<ImportPlan.SkippedLine>

        /** What the provider said of the subscription. */
        val userinfo: UserInfo?

        /** A whole configuration, or the first one made of nodes ([nodesOnly]). [url] when it came
         * from an address, which it then follows; [text] the source as read; [first] its complete
         * text when it is made beside no other. */
        data class Config(
            val preview: ConfigImportPreview,
            val counts: ImportPlan.Counts,
            val url: String?,
            val text: String?,
            val name: String? = null,
            val first: String? = null,
            val nodesOnly: Boolean = false,
        ) : Preview {
            override val skipped get() = ImportPlan.skippedLines(preview)
            override val userinfo get() = preview.userinfo
        }

        /** Nodes without anything that routes them, for the configuration in use. */
        data class Nodes(
            val nodes: ImportPlan.Nodes,
            val count: Int,
            override val skipped: List<ImportPlan.SkippedLine>,
            val name: String? = null,
            override val userinfo: UserInfo? = null,
            /** From an address that is there already: it is only updated, and what has them keeps them. */
            val there: Boolean = false,
        ) : Preview
    }

    /** Why something failed, in the user's words, and what the kernel said when that is more. */
    data class Problem(val text: String, val help: String? = null) {
        companion object {
            fun of(e: Throwable): Problem {
                val r = (e as? RpcException)?.error ?: return Problem(KernelStore.message(e))
                return Problem(KernelStore.message(e), ReasonText.help(r))
            }
        }
    }

    private class Failure(val problem: Problem) : Exception(problem.text)

    /** The address or text typed, pasted or scanned. */
    var input by mutableStateOf("")
        private set

    /** A file read in place of [input]: its name and text. */
    var file: Pair<String, String>? by mutableStateOf(null)
        private set

    /** What was given has a configuration someone sealed, which takes its passphrase to read. */
    val sealed: Boolean get() = Sharing.MARK in (file?.second ?: input)

    var passphrase by mutableStateOf("")
        private set

    /** The sealed one, opened: read in place of what was given. */
    private var opened: OpenedShare? = null

    /** What was given is being read; [cancel] ends it. */
    var reading by mutableStateOf(false)
        private set

    /** What was read is being kept. */
    var keeping by mutableStateOf(false)
        private set
    val busy: Boolean get() = reading || keeping
    var preview: Preview? by mutableStateOf(null)
        private set
    var error: Problem? by mutableStateOf(null)
        private set

    /** What will come of it: a new configuration, or nodes in the one it names. */
    val heading: String
        get() = (into ?: (store.profileName ?: ConfigImport.DEFAULT).takeIf { preview is Preview.Nodes })
            ?.let { Phrase.message("add_nodes_to", "name" to it) } ?: Phrase.message("import_new")

    /** The group the nodes go into. */
    var group by mutableStateOf("")

    /** The groups the configuration has that can take more. */
    private var groups: List<String> = emptyList()

    /** Set once kept. */
    var done: ConfigImport.Result? by mutableStateOf(null)
        private set

    /** The camera shows in place of the input. */
    var scanning by mutableStateOf(false)
        private set
    var cameraRefused by mutableStateOf(false)
        private set

    private var job: Job? = null

    /** Typed or filled in by the keyboard. An address that comes whole into an empty field was
     * pasted by the keyboard. */
    fun edit(text: String) {
        if (busy || (text == input && file == null)) return
        val whole = input.isBlank() && file == null && ImportPlan.address(text) != null
        reset()
        input = text
        if (Links.code(text) != null) pairWith(text) else if (whole) read()
    }

    /** Pasted or scanned: an address is read at once, a pairing code goes to pairing, and
     * anything else stays to be looked at. */
    fun put(text: String) {
        if (busy) return
        reset()
        input = text.trim()
        if (Links.code(text) != null) pairWith(text) else if (ImportPlan.address(text) != null) read()
    }

    /** What was typed stays. */
    fun nothingPasted() {
        if (!busy) error = Problem(ImportPlan.NOTHING_PASTED)
    }

    private fun pairWith(code: String) {
        input = ""
        pair(code.trim())
    }

    fun unseal(phrase: String) {
        if (busy) return
        passphrase = phrase
        error = null
    }

    private fun reset() {
        input = ""
        file = null
        passphrase = ""
        opened = null
        preview = null
        error = null
        done = null
        scanning = false
    }

    fun clearFile() = edit("")

    /** Forgets what was given and read. */
    fun clear() {
        cancel()
        reset()
    }

    /** What was typed before the system ended the app; not read until asked. */
    fun restore(text: String) {
        if (input.isEmpty() && file == null) input = text
    }

    /** Back to what was given, to change it. */
    fun again() {
        if (keeping) return
        preview = null
        error = null
        done = null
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
        error = Problem(tr(S.can_t_open_camera))
    }

    fun scanned(text: String) {
        if (scanning && text.isNotBlank()) put(text)
    }

    val canRead: Boolean get() = !busy && (file != null || input.isNotBlank()) && (!sealed || passphrase.isNotBlank())

    /** Reads a file and what is in it. */
    fun readFile(uri: android.net.Uri) {
        if (busy) return
        reset()
        begin {
            file = try {
                withContext(io) { importer.readText(uri) }
            } catch (e: java.io.IOException) {
                throw Failure(Problem(e.message.orEmpty(), e.cause?.message))
            }
            // Its passphrase is asked for first.
            if (sealed) null else load()
        }
    }

    fun read() {
        if (canRead) begin { load() }
    }

    /** Reading goes on until it answers, but nobody waits for it any more. */
    fun cancel() {
        job?.cancel()
        reading = false
    }

    private fun begin(body: suspend () -> Preview?) {
        reading = true
        error = null
        preview = null
        done = null
        job = scope.launch {
            // One cancelled meanwhile says nothing: another may already be on its way.
            val result = runCatching { body()?.let { known(it) } }
            if (!isActive) return@launch
            result.onSuccess {
                if (it == null) return@onSuccess
                preview = it
                // Added to a configuration there is, they go where its user picks nodes.
                if (it is Preview.Nodes) group = store.pickedGroup?.takeIf { g -> into != null && g in groupChoices } ?: groupChoices.firstOrNull().orEmpty()
                wasRead()
            }.onFailure { error = (it as? Failure)?.problem ?: Problem.of(it) }
            reading = false
        }
    }

    /** [p] by the name its nodes have where they come from the same address already. */
    private suspend fun known(p: Preview): Preview {
        val source = (p as? Preview.Nodes)?.nodes as? ImportPlan.Nodes.Source ?: return p
        val name = present(source.url, store.configView()) ?: return p
        return p.copy(nodes = source.copy(name = name), there = true)
    }

    private fun present(url: String, view: ConfigView): String? =
        if (ImportPlan.follows(url, view.file.config)) store.managed?.let(ConfigText::provider) ?: ImportPlan.host(url)
        else ImportPlan.sourceFrom(url, ChangeBase(view).config) ?: ImportPlan.sourceFrom(url, view.config)

    private suspend fun load(): Preview {
        val given = file?.second ?: input
        opened = if (sealed) unsealed(given) else null
        val text = opened?.text ?: given
        val typed = file == null && opened == null
        val url = if (typed) ImportPlan.address(text) else null
        if (typed) ImportPlan.brokenAddress(text)?.let { throw Failure(Problem(it)) }
        val taken = if (fresh || into != null) emptySet() else names()
        if (into != null || taken.isNotEmpty()) {
            // The groups and the node types it knows, also of one that does not run.
            store.loadStopped()
            groups = store.summary.groups.filter { it !in store.summary.subscriptions }
            if (into != null) {
                // One that is there for a while, or comes with a subscription, is not in the file.
                val view = store.configView()
                val written = if (FollowedFile.follows(view.file.config)) view.config else ChangeBase(view).config
                groups = groups.filter { Profile.group(it, written) != null }
            }
        }
        if (fresh || !store.status.isOpen) return loadStopped(text, url, taken)
        val c = store.connection
        if (url != null) {
            val p = try {
                c.call(Methods.configImport, ConfigImportInput(url = url), DOWNLOAD_MS)
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                throw unread(url, e)
            }
            return sorted(p, url, null, inUse())
        }
        return try {
            sorted(c.call(Methods.configImport, ConfigImportInput(text = text)), null, text)
        } catch (first: RpcException) {
            // Share links and bare node lists are not a configuration; the node parser reads them.
            val nodes = runCatching { c.call(Methods.subscriptionParse, SubscriptionParse(text = text)) }.getOrNull()
            if (nodes == null || nodes.nodes.isEmpty()) throw first
            Preview.Nodes(ImportPlan.Nodes.List(nodes.nodes), nodes.nodes.size, ImportPlan.skippedLines(nodes.skipped))
        }
    }

    private suspend fun unsealed(text: String): OpenedShare = try {
        withContext(io) { open(text, passphrase) }
    } catch (e: ShareException) {
        throw Failure(
            Problem(
                when (e) {
                    is ShareException.Passphrase -> tr(S.incorrect_passphrase)
                    is ShareException.Newer -> tr(S.update_rivulet_to_open_this)
                    is ShareException.Incomplete, is ShareException.Absent -> tr(S.incomplete_data_ask_the_sender_to_resend)
                },
            ),
        )
    }

    /** What the embedded kernel makes of it without running. */
    private suspend fun loadStopped(text: String, url: String?, taken: Set<String>): Preview {
        val result = try {
            withContext(io) { importer.convert(if (url != null) ConfigImportInput(url = url) else ConfigImportInput(text = text)) }
        } catch (e: EmbedException) {
            throw unread(url, e)
        }
        val p = result.preview
        if (into != null || taken.isNotEmpty() && result.nodesOnly) return onlyNodes(p, url, inUse())
        val counts = ImportPlan.counts(p, store.catalog)
        return Preview.Config(
            p, if (result.nodesOnly) counts.copy(nodes = p.fragment.nodes.size) else counts, url, text, result.name,
            first = result.configText.takeIf { taken.isEmpty() }, nodesOnly = result.nodesOnly,
        )
    }

    /** An address may hold a token: what the kernel said of it names only its host. */
    private fun unread(url: String?, e: Exception): Failure {
        val said = (e as? EmbedException)?.said() ?: e
        val problem = if ((said as? RpcException)?.error?.reasonCode != null) Problem.of(said) else Problem(Phrase.reason("import.invalid_content"), said.message)
        val help = if (url != null) problem.help?.replace(url, ImportPlan.host(url)) else problem.help
        return Failure(problem.copy(help = help?.takeIf { it.isNotBlank() && (url == null || url.substringAfter("://") !in it) }))
    }

    /** The names nothing new can have in the configuration that takes the nodes, the one its
     * provider's nodes get among them once it is the user's own. */
    private suspend fun inUse(): Set<String> =
        store.configView().let { Profile.names(it.file.config) + Profile.names(it.config) } + listOfNotNull(store.managed?.let(ConfigText::provider))

    /** The nodes of what was read: from an address as their source, whatever else it has. */
    private fun onlyNodes(p: ConfigImportPreview, url: String?, taken: Set<String>): Preview.Nodes {
        val nodes = routed(p)
        if (nodes.isEmpty()) throw Failure(Problem(Phrase.reason("import.no_nodes")))
        val skipped = ImportPlan.skippedLines(p, nodesOnly = into != null)
        return if (url != null) Preview.Nodes(source(url, taken, p.name), nodes.size, skipped, p.name, p.userinfo)
        else Preview.Nodes(ImportPlan.Nodes.List(nodes), nodes.size, skipped)
    }

    private suspend fun names(): Set<String> = store.call(Methods.profileList, Empty()).map { it.name }.toSet()

    private fun source(url: String, taken: Set<String>, called: String?) = ImportPlan.Nodes.Source(ImportPlan.sourceName(url, taken, called), url)

    private fun routed(p: ConfigImportPreview): List<JsonElement> {
        if (store.catalog.isEmpty) return p.fragment.nodes
        return p.fragment.nodes.filter { store.catalog.role(it["type"].string.orEmpty()) == Catalog.Role.Node }
    }

    /** A configuration, or only nodes when nothing in it says where traffic goes. */
    private fun sorted(p: ConfigImportPreview, url: String?, text: String?, existing: Set<String> = emptySet()): Preview {
        if (into != null) return onlyNodes(p, url, existing)
        val counts = ImportPlan.counts(p, store.catalog)
        val nodeList = p.format == ConfigImportFormat.Rivulet ||
            p.report.items.any { it.location == "/route/final" && it.status == dev.rivulet.control.ConfigImportStatus.Rewritten }
        if (url != null && nodeList && counts.groups == 0 && counts.rules == 0) {
            if (counts.nodes == 0 || counts.sources != 0) throw Failure(Problem(Phrase.reason("import.no_nodes")))
            return Preview.Nodes(source(url, existing, p.name), counts.nodes, ImportPlan.skippedLines(p), p.name, p.userinfo)
        }
        if (url == null && ImportPlan.nodesOnly(counts)) return onlyNodes(p, null, existing)
        return Preview.Config(p, counts, url, text, p.name)
    }

    /** What was read is called where it comes from. */
    private val called: String? get() = opened?.name?.takeIf { it.isNotBlank() } ?: file?.first

    /** What to call what was read: the provider's name, the file's, or the address's host, never
     * the address. */
    val title: String
        get() = when (val p = preview) {
            is Preview.Config -> p.name ?: called ?: p.url?.let(ImportPlan::host) ?: if (p.nodesOnly) nodesTitle(p.counts.nodes) else tr(S.configuration)
            is Preview.Nodes -> p.name ?: called ?: (p.nodes as? ImportPlan.Nodes.Source)?.let { ImportPlan.host(it.url) } ?: nodesTitle(p.count)
            null -> ""
        }

    private fun nodesTitle(count: Int) = if (count == 1) Phrase.kind("node") else tr(S.nodes)

    /** Groups the nodes can go into. */
    val groupChoices: List<String>
        get() = (preview as? Preview.Nodes)?.let {
            // A group of its own cannot be made in a followed configuration.
            if (store.followed && it.nodes is ImportPlan.Nodes.List) groups else ImportPlan.groupChoices(it.nodes, groups)
        }.orEmpty()

    fun apply() {
        scope.launch { keep() }
    }

    /** Keeps what was read; whether it is kept, once or before. */
    suspend fun keep(): Boolean {
        if (done != null) return true
        val p = preview ?: return false
        if (busy) return false
        keeping = true
        error = null
        try {
            done = when (p) {
                is Preview.Config -> create(p)
                is Preview.Nodes -> add(p)
            }
        } catch (e: CancellationException) {
            throw e
        } catch (e: Exception) {
            error = (e as? Failure)?.problem ?: Problem.of(e)
        } finally {
            keeping = false
        }
        return done != null
    }

    private suspend fun create(p: Preview.Config): ConfigImport.Result {
        val new = NewProfile(actor = KernelStore.ACTOR, firstUse = true.takeIf { fresh }, select = true)
        val before = if (fresh) null else runCatching { store.call(Methods.profileList, Empty()) }.getOrNull()?.firstOrNull { it.current }?.name
        if (p.url != null) return made(store.call(Methods.profileCreate, new.copy(url = p.url), DOWNLOAD_MS), vpn = true, before)
        // One of ours stays as written; another client's keeps this device's own sections.
        val text = when {
            p.first != null -> p.first
            p.preview.format == ConfigImportFormat.Rivulet && p.text != null -> p.text
            else -> JsonText.pretty(ImportPlan.importOnce(store.configView().file.config, p.preview.fragment))
        }
        // In the first use the kernel numbers a name that is taken.
        val name = ImportPlan.profileName(opened?.let { "${it.name}.jsonc" } ?: file?.first.orEmpty(), if (fresh) emptySet() else names())
        val vpn = checked(name, text)
        return made(store.call(Methods.profileCreate, new.copy(config = text, name = name)), vpn, before)
    }

    private suspend fun made(profile: CreatedProfile, vpn: Boolean, before: String?): ConfigImport.Result {
        if (!store.status.isOpen) store.changed()
        // Nothing tells of one that had nothing new.
        else if (profile.existing == true) store.loadManaged()
        return ConfigImport.Result.Imported(profile.name, vpn, existing = profile.name.takeIf { profile.existing == true }, replaced = before.takeIf { it != profile.name })
    }

    /** Whether the configuration [text] has the VPN take the phone's traffic. */
    private suspend fun checked(name: String, text: String): Boolean = when (val c = withContext(io) { importer.check(name, text) }) {
        is ConfigImport.Checked.Ok -> c.vpn
        is ConfigImport.Checked.Failed -> throw Failure(Problem(tr(S.can_t_use_this_configuration, c.result.reason)))
    }

    /** Writes the nodes into the configuration in use (patch operations, so its comments stay);
     * null when it is a provider's and is to stay as it is. */
    private suspend fun add(p: Preview.Nodes): ConfigImport.Result? {
        val view = store.configView()
        if (view.file.path == null || store.status.isOpen && !view.file.fromFile) throw Failure(Problem(tr(S.can_t_add_to_the_active_configuration)))
        val base = ChangeBase(view)
        val file = base.config
        val url = (p.nodes as? ImportPlan.Nodes.Source)?.url
        val same = when {
            url == null -> null
            ImportPlan.follows(url, view.file.config) -> ConfigText.provider(store.call(Methods.managedUpdate, ProfileQuery(), DOWNLOAD_MS)).also { store.loadManaged() }
            else -> present(url, view)?.also { store.call(Methods.subscriptionUpdate, SubscriptionUpdate(name = it), DOWNLOAD_MS) }
        }
        if (same != null) {
            told()
            return ConfigImport.Result.Imported(view.file.profile ?: ConfigImport.DEFAULT, vpn = true, nodes = p.count, existing = same)
        }
        val ops = if (FollowedFile.follows(file)) FollowedFile.addNodes(file, p.nodes, group, Profile.names(view.config))
        else ConfigPatch.ops(file, ImportPlan.addNodes(file, p.nodes, group, store.catalog, routes = into == null))
        if (ops.isNotEmpty() && !store.apply(BoundPatch.file(ops, view.generation, base.provided), path = view.file.path)) return null
        told()
        return ConfigImport.Result.Imported(view.file.profile ?: ConfigImport.DEFAULT, vpn = true, nodes = p.count)
    }

    /** Nothing tells of a change to a configuration that does not run, nor asks for what was added. */
    private suspend fun told() {
        val stopped = !store.runs || !store.status.isOpen
        if (stopped) store.changed()
        store.loadSubscriptions()
        if (stopped) store.subscriptions.filter { it.type == RuleSetType.Remote && it.checkedMs == null }.forEach { store.updateSource(it.name) }
    }

    private companion object {
        const val DOWNLOAD_MS = 60_000L
    }
}
