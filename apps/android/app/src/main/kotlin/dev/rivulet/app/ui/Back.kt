package dev.rivulet.app.ui

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import androidx.activity.compose.BackHandler
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.navigation.NavBackStackEntry
import androidx.navigation.NavHostController
import androidx.navigation.NavOptionsBuilder

/** A page of the app. Navigation itself takes any object, and ends the app on one that is no page,
 * such as a page's name where it needs parameters. */
sealed interface Route

/** Opens a page; the only way to one. */
fun NavHostController.open(route: Route, options: NavOptionsBuilder.() -> Unit = {}) = navigate(route, options)

/**
 * Leaves the screen [entry] shows, and only that one: nothing happens once it is no longer on
 * top. Without this a second tap on the arrow, or a save that finishes after the user already
 * went back, pops the screen under it too, down to an empty one.
 */
class Back(private val nav: NavHostController, private val entry: NavBackStackEntry?) {
    fun go() {
        if (entry == null || nav.currentBackStackEntry?.id == entry.id) nav.popBackStack()
    }
}

/** The [Back] of the screen being composed (inside a `NavHost` destination). */
@Composable
fun rememberBack(nav: NavHostController): Back {
    val entry = LocalLifecycleOwner.current as? NavBackStackEntry
    return remember(nav, entry) { Back(nav, entry) }
}

/**
 * Opens a screen over the one being composed, once: a second tap before the new screen is up,
 * or a tap on a screen already being left, does nothing (instead of stacking the same screen
 * twice, which then takes two backs to leave).
 */
@Composable
fun rememberOpen(nav: NavHostController): (Route) -> Unit {
    val entry = LocalLifecycleOwner.current as? NavBackStackEntry
    return remember(nav, entry) {
        { route: Route -> if (entry == null || nav.currentBackStackEntry?.id == entry.id) nav.open(route) }
    }
}

/**
 * Asks before an edit with unsaved changes is left: the system back (gesture or button) comes
 * here while [unsaved], and so do the tabs and the returned action, for the arrow in the top bar.
 */
@Composable
fun discardGuard(unsaved: Boolean, back: Back, discard: () -> Unit = {}): () -> Unit = discardGuard(unsaved, discard, back::go)

/** The models of the pages, for what is asked of whichever is shown. */
internal val LocalPages = staticCompositionLocalOf<PageModels?> { null }

/** While [on], whatever would take the page away (another tab, a notification) [ask]s first, with what
 * comes after. */
@Composable
internal fun Holds(on: Boolean, ask: (next: () -> Unit) -> Unit) {
    val pages = LocalPages.current ?: return
    val now by rememberUpdatedState(ask)
    if (on) DisposableEffect(pages) {
        val guard: (() -> Unit) -> Unit = { now(it) }
        pages.guard = guard
        onDispose { if (pages.guard === guard) pages.guard = null }
    }
}

/** [discardGuard] for a form inside a page: [leave] closes the form. */
@Composable
fun discardGuard(unsaved: Boolean, discard: () -> Unit, leave: () -> Unit): () -> Unit {
    // What comes after leaving, while it is asked about.
    var asking: (() -> Unit)? by remember { mutableStateOf(null) }
    BackHandler(enabled = unsaved) { asking = {} }
    Holds(unsaved) { asking = it }
    asking?.let { next ->
        AlertDialog(
            onDismissRequest = { asking = null },
            title = { Text(tr(S.discard_changes)) },
            text = { Text(tr(S.leaving_will_discard_unapplied_changes)) },
            confirmButton = {
                TextButton(onClick = {
                    asking = null
                    discard()
                    leave()
                    next()
                }) { Text(tr(S.discard)) }
            },
            dismissButton = { TextButton(onClick = { asking = null }) { Text(tr(S.keep_editing)) } },
        )
    }
    return { if (unsaved) asking = {} else leave() }
}
