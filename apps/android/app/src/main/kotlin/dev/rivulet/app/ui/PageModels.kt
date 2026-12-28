package dev.rivulet.app.ui

import android.app.Application
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.runtime.snapshotFlow
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import dev.rivulet.app.RivuletApplication
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.model.HomeModel
import dev.rivulet.app.model.AppIdentities
import dev.rivulet.app.model.AskedVersion
import dev.rivulet.app.model.ConfigEditor
import dev.rivulet.app.model.ConfigModel
import dev.rivulet.app.model.DiagnoseModel
import dev.rivulet.app.model.InsightModel
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.LastHourModel
import dev.rivulet.app.model.LogsModel
import dev.rivulet.app.model.NodesModel
import dev.rivulet.app.model.ReadingsModel
import dev.rivulet.app.model.RulesModel
import dev.rivulet.app.model.Said
import dev.rivulet.app.model.SourcesModel
import dev.rivulet.app.model.TailscaleModel
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

/**
 * The models a page and its detail screen share (the rule being edited, the connection or
 * device opened). Kept as the activity's ViewModel, so a configuration change (rotation, dark
 * mode, HyperOS's small windows) recreating the activity finds them as they were.
 */
class PageModels(app: Application) : AndroidViewModel(app) {
    private val store = (app as RivuletApplication).store

    /** The configuration in use. */
    private val live = ProfilePages(store, viewModelScope).also(::hear)
    val rules get() = live.rules
    val home = HomeModel(store, viewModelScope, settings = (app as RivuletApplication).settings)
    /** The home page's figures of the last minutes. */
    val readings = ReadingsModel(store, viewModelScope)
    val insight = InsightModel(store, viewModelScope, (app as RivuletApplication).settings, { AppIdentities.name(app, it) })
    val tailscale = TailscaleModel(store, viewModelScope)
    val diagnose = DiagnoseModel(store, viewModelScope)
    val logs = LogsModel(store, viewModelScope)
    val sources get() = live.sources
    val config get() = live.config
    val links = dev.rivulet.app.model.LinkModel((app as RivuletApplication).links, viewModelScope)
    val endpoints = dev.rivulet.app.model.EndpointModel(store, viewModelScope)

    val tailscaleSetup = dev.rivulet.app.model.TailscaleSetup(store, (app as RivuletApplication).settings, endpoints, tailscale, viewModelScope)

    val vpnApps = dev.rivulet.app.model.VpnAppsModel(store, (app as RivuletApplication).controller, viewModelScope) {
        AppIdentities.installed(app, it)
    }

    /** The notices over the pages and on the home page's header. */
    val notices = NoticesState()

    /** A node the home page asked the nodes page to show. */
    var nodeFocus: String? by mutableStateOf(null)

    /** The last hour's events, over whatever page is shown. */
    val lastHour = LastHourModel(store)

    /** The version an event of the last hour leads to, for the page of its configuration. */
    internal var asked: AskedVersion? = null

    /** The configurations that do not run that a page was opened for, by name. */
    private val unused = mutableMapOf<String, ProfilePages>()

    /** The pages about the configuration that runs, or about [profile], which does not: another
     * one, or while nothing runs also the one in use. */
    fun pages(profile: String?): ProfilePages = if (profile == null) live else unused.getOrPut(profile) {
        ProfilePages(KernelStore(profile, store, viewModelScope), viewModelScope).also { settle(it.store); hear(it) }
    }

    /** What was just done to rules, and the way back from it: said once, wherever one is by then. */
    var told: Said? by mutableStateOf(null)

    private fun hear(pages: ProfilePages) {
        viewModelScope.launch { snapshotFlow { pages.rules.said }.collect { if (it != null) told = it } }
    }

    /** A page with unsaved changes that is to be asked before anything else takes its place ([Holds]). */
    internal var guard: ((() -> Unit) -> Unit)? = null

    /** Goes on with [next], once the page that is shown lets go. */
    internal fun leaving(next: () -> Unit) = guard?.invoke(next) ?: next()

    init {
        viewModelScope.launch { snapshotFlow { (app as RivuletApplication).resting }.collect { if (it) rest() } }
        viewModelScope.launch { snapshotFlow { config.profiles to store.status.isOpen }.collect { unused.values.forEach { settle(it.store) } } }
    }

    /** Lets go of the long lists no page shows: a page that comes to one reads it anyway. */
    private fun rest() {
        insight.flows.rest()
        logs.rest()
    }

    /** Reads the configurations there are and the one in use, to the end though the page that asked
     * is left meanwhile. */
    fun loadConfigurations() = viewModelScope.launch {
        store.loadStopped()
        config.load()
    }

    /** A page goes on only while its name is that of a configuration that does not run. */
    private fun settle(pages: KernelStore) {
        val name = pages.profile ?: return
        if (!config.loaded) return
        val p = config.profiles.firstOrNull { it.name == name }
        pages.end(
            when {
                p == null -> Phrase.message("profile_other_gone", "name" to name)
                p.current && store.status.isOpen -> Phrase.message("profile_other_used", "name" to name)
                else -> null
            },
        )
    }
}

/** The models of the pages about one configuration. */
class ProfilePages(val store: KernelStore, scope: CoroutineScope) {
    val rules = RulesModel(store, scope)
    val sources = SourcesModel(store, scope)
    val config = ConfigModel(store, scope)
    val text = ConfigEditor(config, scope)
}

/** The node editor's draft, kept per editor screen (its back stack entry) across configuration
 * changes; dropped when the screen is left. */
class NodeEditor(store: KernelStore) : ViewModel() {
    val model = NodesModel(store, viewModelScope)

    /** Whether the draft was begun; a recreated screen keeps it instead of beginning again. */
    var begun = false
}
