package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.unit.dp
import androidx.navigation.NavHostController
import dev.rivulet.app.RivuletApplication
import dev.rivulet.app.logic.EndpointKind
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.ReasonText
import dev.rivulet.app.model.ImportModel
import dev.rivulet.app.model.RunState
import kotlinx.coroutines.delay

/**
 * Before Tailscale is there: what it does, and the button to the login. It stays while the user
 * logs in in the browser; [done] gets the endpoint once that came through, and turning back
 * before leaves nothing behind.
 */
@Composable
internal fun TailscaleSetupScreen(app: RivuletApplication, models: PageModels, nav: NavHostController, onStart: () -> Unit, done: (String) -> Unit) {
    val setup = models.tailscaleSetup
    val tailscale = models.tailscale
    val store = app.store
    val uri = LocalUriHandler.current
    val context = LocalContext.current
    val back = rememberBack(nav)
    var mine by rememberSaveable { mutableStateOf<String?>(null) }
    LaunchedEffect(setup.pending, store.tailscale) {
        setup.pending?.let { mine = it }
        if (setup.pending == null) mine?.takeIf { models.endpoints.component(it) != null && !setup.busy }?.let(done)
    }
    LaunchedEffect(store.tailscale, tailscale.loggingIn) { tailscale.continueLogin()?.let { runCatching { uri.openUri(it) } } }
    // A start that nobody answers ends by the clock.
    var now by remember { mutableLongStateOf(System.currentTimeMillis()) }
    LaunchedEffect(app.controller.wanted, store.status.isOpen) {
        while (app.controller.wanted && !store.status.isOpen) {
            now = System.currentTimeMillis()
            delay(1_000)
        }
    }
    val state = RunState.of(store, app.controller, now)
    val leave = {
        setup.leave()
        back.go()
    }
    BackHandler(enabled = setup.pending != null || setup.busy, onBack = leave)
    val running = state == RunState.Running
    val status = setup.status().takeIf { running }
    val url = status?.loginUrl
    val waiting = setup.busy || state is RunState.Starting || (running && setup.asking && status?.error == null)
    SubScaffold(
        "Tailscale", nav, onBack = leave, wash = Wash.Page,
        bottomBar = {
            BottomAction(if (running) Phrase.button("login") else Phrase.message("tailscale_start_login"), busy = waiting, wash = Wash.Page) {
                if (url != null) runCatching { uri.openUri(url) } else setup.login(onStart.takeIf { !running })
            }
        },
    ) { padding ->
        Column(
            Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(formPadding(padding, top = 24.dp)),
            verticalArrangement = Arrangement.spacedBy(20.dp),
        ) {
            Icon(ObjectIcons.Tailscale, contentDescription = null, tint = Data.colors.accent, modifier = Modifier.padding(horizontal = 4.dp).size(44.dp))
            Text(Phrase.message("tailscale_about"), Modifier.padding(horizontal = 4.dp), style = MaterialTheme.typography.titleMedium, color = Data.colors.t1)
            if (url != null) TextButton(onClick = { copy(context, tr(S.sign_in_link), url) }, contentPadding = PaddingValues(horizontal = 4.dp)) { Text(tr(S.copy_link)) }
            val problem = when {
                setup.pending == null || waiting -> null
                state is RunState.Failed -> ImportModel.Problem(state.why, state.detail)
                else -> (tailscale.loginFailures[setup.pending] ?: status?.error?.let { e -> status.code?.let { ReasonText.text(it, status.params.orEmpty(), e) } ?: e })?.let { ImportModel.Problem(it) }
            }
            problem?.let { ErrorLine(it) }
        }
    }
}
