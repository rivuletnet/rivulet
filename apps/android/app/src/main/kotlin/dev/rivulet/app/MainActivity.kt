package dev.rivulet.app

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import android.content.Intent
import android.net.VpnService
import androidx.lifecycle.lifecycleScope
import androidx.lifecycle.withResumed
import dev.rivulet.app.logic.WashChoice
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import dev.rivulet.app.ui.AppShell
import dev.rivulet.app.ui.MorePage
import dev.rivulet.app.ui.Page
import dev.rivulet.app.ui.RivuletTheme
import dev.rivulet.app.system.Background
import dev.rivulet.app.system.LocalNetwork
import dev.rivulet.app.system.SystemPackages
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch

class MainActivity : ComponentActivity() {
    private val app get() = application as RivuletApplication

    /** The system's VPN consent dialog. */
    private val consent = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) {
        app.vpn.permissionResult(it.resultCode == RESULT_OK)
    }

    /** Other apps reach the local network through this one; without the permission the VPN still
     * runs. */
    private val permissions = registerForActivityResult(ActivityResultContracts.RequestMultiplePermissions()) { answers ->
        if (LocalNetwork.PERMISSION in answers) {
            app.localNetwork.answered(shouldShowRequestPermissionRationale(LocalNetwork.PERMISSION))
            app.nearby.recheck()
        } else {
            // Another request, or this one was interrupted: it can be asked for again.
            app.localNetwork.unanswered()
        }
    }

    /** The system's page where the user lets this app install its update. */
    private val installing = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) {
        lifecycleScope.launch { lifecycle.withResumed { app.updates.answered() } }
    }

    override fun attachBaseContext(newBase: android.content.Context) {
        super.attachBaseContext(newBase)
        Language.attach(this)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        // What scrolls under the three buttons already fades out behind the tab bar.
        window.isNavigationBarContrastEnforced = false
        // Debug builds take a page and a start from the launch intent, for screenshots:
        // `am start -n dev.rivulet.app/.MainActivity --es page Nodes --ez start true`.
        val requested = if (BuildConfig.DEBUG) intent.getStringExtra("page") else null
        val page = requested?.let { p -> Page.entries.firstOrNull { it.name == p } }
        val more = requested?.let { p -> MorePage.entries.firstOrNull { it.name == p } }
        // Debug only: show the HyperOS steps of the guide on other phones (`--ez xiaomi true`),
        // or skip the guide (`--ez onboarded true`).
        val xiaomi = Background.isXiaomi || (BuildConfig.DEBUG && intent.getBooleanExtra("xiaomi", false))
        if (BuildConfig.DEBUG && intent.hasExtra("onboarded")) {
            app.settings.onboarded = intent.getBooleanExtra("onboarded", true)
            app.settings.guideDone = app.settings.onboarded
        }
        // Debug, sample kernel: a phone without a configuration (`--ez empty true`).
        if (BuildConfig.DEBUG && intent.getBooleanExtra("empty", false)) app.sample?.links?.profiles = emptyList()
        // Debug: the gradient, `--es wash "#e7a13c 1"`.
        if (BuildConfig.DEBUG) intent.getStringExtra("wash")?.let(WashChoice::parse)?.let { app.settings.wash = it }
        handle(intent)
        setContent {
            RivuletTheme(app.settings.wash) {
                // The system's questions, one after another. The phone turned meanwhile, the answer still
                // comes here, and asking anew would lose it.
                val request = app.vpn.permissionRequest
                val local = app.localNetwork.asking
                var asked by rememberSaveable { mutableStateOf<String?>(null) }
                LaunchedEffect(request, local) {
                    if (asked == VpnService.SERVICE_INTERFACE && request != null || asked == LocalNetwork.PERMISSION && local) return@LaunchedEffect
                    asked = when {
                        request != null -> VpnService.SERVICE_INTERFACE.also { consent.launch(request) }
                        local -> LocalNetwork.PERMISSION.also { permissions.launch(arrayOf(it)) }
                        else -> null
                    }
                }
                app.updates.confirmation?.let { request ->
                    LaunchedEffect(request) {
                        lifecycle.withResumed { app.updates.present(request) { startActivity(it) } }
                    }
                }
                val toInstall = app.updates.asking
                var sent by rememberSaveable { mutableStateOf(false) }
                LaunchedEffect(toInstall) {
                    if (toInstall && !sent) runCatching { installing.launch(SystemPackages.permission(this@MainActivity)) }.onFailure { app.updates.answered() }
                    sent = toInstall
                }
                // Debug: an endpoint's page (`--es endpoint wg`).
                val endpoint = if (BuildConfig.DEBUG) intent.getStringExtra("endpoint") else null
                AppShell(app, page ?: if (more != null || endpoint != null) Page.More else Page.Home, more, endpoint, onStart = ::start, xiaomi = xiaomi)
            }
        }
    }

    override fun onStart() {
        super.onStart()
        app.nearby.front(true)
    }

    override fun onStop() {
        // Turned or resized, it is back at once.
        if (!isChangingConfigurations) app.nearby.front(false)
        super.onStop()
    }

    override fun onResume() {
        super.onResume()
        app.usedSinceMs = System.currentTimeMillis()
        app.link.used(true)
        // The permission or the location switch may have changed in the system's settings.
        app.wifiNames.recheck()
        app.localNetwork.recheck()
        app.nearby.recheck()
    }

    override fun onPause() {
        app.usedSinceMs = null
        app.link.used(false)
        super.onPause()
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        handle(intent)
    }

    private fun handle(intent: Intent) {
        // Debug, sample kernel: a file arrives from another device (`--es receive photo.jpg`).
        if (BuildConfig.DEBUG) intent.getStringExtra("receive")?.let { app.sample?.receive(it, "macbook", "A file from the sample kernel.\n".toByteArray()) }
        // Debug, sample kernel: the configuration is managed (`--es managed failed`, or `pending`
        // before its first download).
        if (BuildConfig.DEBUG) {
            intent.getStringExtra("managed")?.let {
                app.sample?.provide(pending = it == "pending")
            }
        }
        // Debug, sample kernel: the subscriptions' states (`--es sources refused`, or `several`).
        if (BuildConfig.DEBUG) intent.getStringExtra("sources")?.let { app.sample?.showSources(several = it == "several") }
        // Debug, sample kernel: something always new in the log and among the connections (`--ez busy true`).
        if (BuildConfig.DEBUG && intent.getBooleanExtra("busy", false)) app.sample?.beBusy()
        // Debug, sample kernel: rules as people have them (`--es rules notes`), or many (`--ei ruleCount 300`).
        if (BuildConfig.DEBUG) intent.getIntExtra("ruleCount", 0).takeIf { it > 0 }.let { count ->
            val rules = intent.getStringExtra("rules")
            if (rules != null || count != null) app.sample?.showRules(rules ?: "mixed", count)
            intent.removeExtra("rules")
            intent.removeExtra("ruleCount")
        }
        // Debug, sample kernel: putting another configuration to use takes long, or goes wrong the
        // first time (`--es switch slow`, or `refused`).
        if (BuildConfig.DEBUG) when (intent.getStringExtra("switch")) {
            "slow" -> app.sample?.switchTakesMs = 3_000
            "refused" -> app.sample?.fail(dev.rivulet.control.Methods.profileSwitch.name, dev.rivulet.control.RpcException(dev.rivulet.control.ErrorCode.INVALID_CONFIG, tr(S.port_is_in_use)))
        }
        // Debug, sample kernel: a newer version of the app (`--es update available`, `downloading`, `ready`,
        // `failed`, `current`).
        if (BuildConfig.DEBUG) intent.getStringExtra("update")?.let { app.sample?.offerUpdate(it) }
        // Debug, sample kernel: it takes its time over every answer (`--ei late 700`).
        if (BuildConfig.DEBUG) app.sample?.answersAfterMs = intent.getIntExtra("late", 0).toLong()
        // Debug, sample kernel: endpoints in trouble (`--es endpoints broken`).
        if (BuildConfig.DEBUG && intent.getStringExtra("endpoints") == "broken") app.sample?.breakEndpoints()
        // Debug, sample kernel: the home page's failing hour (`--es insight failing`), or a day of the
        // insight (`--es insight slow`, `calm`, `many`, `empty`) with a page of it
        // (`--es show problem:1`, `exit:tokyo-naive`, `site:github.com`, `app:com.android.chrome`, `link:5001`,
        // `links`, `discoveries`, `problems`, `sites`, `apps`, `report`).
        if (BuildConfig.DEBUG) {
            intent.getStringExtra("insight")?.let {
                if (it == "failing") app.sample?.useInsight(dev.rivulet.app.sample.SampleInsight.Case.Failing)
                else app.sample?.useDay(dev.rivulet.app.sample.SampleDay.Case.valueOf(it.replaceFirstChar(Char::uppercase)))
            }
            intent.getStringExtra("show")?.let { app.showing = it }
            // The real data sample's connections, copied into the app's files (`--es real insight-vm`).
            intent.getStringExtra("real")?.let { app.sample?.useRealFlows(java.io.File(filesDir, it)) }
        }
        // Debug, sample kernel: the shared sample of conclusions (`--es conclusions conclusions`,
        // `apps/fixtures/conclusions` copied into the app's files), or another VPN taking over (`--ez revoked true`).
        if (BuildConfig.DEBUG) {
            intent.getStringExtra("conclusions")?.let { app.sample?.useConclusions(java.io.File(filesDir, it)) }
            if (intent.getBooleanExtra("revoked", false)) app.side.notifier.revoked()
            // One of the sample's begins again, once the app is in front (`--es raise tailscale_needs_login`).
            intent.getStringExtra("raise")?.let { kind -> window.decorView.postDelayed({ app.sample?.raise(kind) }, 500) }
        }
        // Debug, sample kernel: a paired Mac (`--ez paired true`, or `--es paired asleep`; `several`
        // for more devices), 允许接入 open for it (`--ez access true`; `--es access lately` once it stopped looking), the configuration following its
        // (`--es follow refused`), 允许跟随 off there (`--ez closed true`), and the pairing page
        // (`--ez pair true`).
        if (BuildConfig.DEBUG) app.sample?.links?.let { links ->
            if (intent.getBooleanExtra("paired", false)) links.pair()
            intent.getStringExtra("paired")?.let { if (it == "several") links.pairSeveral() else links.pair(dev.rivulet.control.LinkState.of(it)) }
            if (intent.getBooleanExtra("access", false)) links.open()
            if (intent.getStringExtra("access") == "lately") links.open(lately = true)
            intent.getStringExtra("follow")?.let(links::follow)
            if (intent.getBooleanExtra("closed", false)) links.followable = false
        }
        if (BuildConfig.DEBUG && intent.getBooleanExtra("pair", false)) app.openPairing(follow = false)
        // Debug: puts `files/ask.json` to the VPN's process while no kernel runs, and its answer in
        // `files/answer.json` (`--ez ask true`, for scripts/processes.sh).
        if (BuildConfig.DEBUG && intent.getBooleanExtra("ask", false)) {
            intent.removeExtra("ask")
            lifecycleScope.launch(Dispatchers.IO) {
                val answer = runCatching { app.link.answer("profile.create", java.io.File(filesDir, "ask.json").readText()) }
                java.io.File(filesDir, "answer.json").writeText(answer.getOrElse { it.toString() })
            }
        }
        // A configuration file shared from another app or opened with Rivulet: previewed first.
        val shared = when (intent.action) {
            Intent.ACTION_SEND -> androidx.core.content.IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, android.net.Uri::class.java)
            Intent.ACTION_VIEW -> intent.data
            else -> null
        }
        if (shared != null) {
            app.openImport(shared)
            setIntent(Intent(this, MainActivity::class.java))
        } else if (intent.action == Intent.ACTION_SEND) intent.getStringExtra(Intent.EXTRA_TEXT)?.let { text ->
            // A message with a sealed configuration, or an address: as if it were pasted.
            app.openImport()
            app.importing?.put(text)
            setIntent(Intent(this, MainActivity::class.java))
        }
        // A notification opens what it is about.
        intent.getStringExtra(EXTRA_OPEN)?.let { dev.rivulet.app.logic.Notices.Target.decode(it) }?.let {
            // Over whatever is shown, and before its notice would float.
            if (it == dev.rivulet.app.logic.Notices.Target.Update) app.updates.show() else app.opening = it
            intent.removeExtra(EXTRA_OPEN)
        }
        if (intent.getBooleanExtra(EXTRA_LOCAL_NETWORK, false)) {
            intent.removeExtra(EXTRA_LOCAL_NETWORK)
            app.localNetwork.allow()
        }
        // The quick-settings tile opens the app when it cannot start the VPN itself.
        if (intent.getBooleanExtra(EXTRA_START, false) || (BuildConfig.DEBUG && intent.getBooleanExtra("start", false))) start()
    }

    private fun start() {
        // Only the system's question about the VPN: the local network is asked for where
        // it is needed, and notifications where the user turns them on.
        app.controller.start()
    }

    companion object {
        const val EXTRA_START = "dev.rivulet.app.extra.START"
        const val EXTRA_LOCAL_NETWORK = "dev.rivulet.app.extra.LOCAL_NETWORK"
        const val EXTRA_OPEN = "dev.rivulet.app.extra.OPEN"
    }
}
