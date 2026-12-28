package dev.rivulet.app.ui

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import dev.rivulet.app.logic.HomeNotice
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.model.KernelStore

/** A page with the pill on it and the layer over it, as the app puts them together. */
@Composable
internal fun NoticesHarness(
    store: KernelStore, items: List<HomeNotice>, usedSinceMs: Long? = null, open: (Notices.Target) -> Unit = {}, history: (() -> Unit)? = {},
) {
    val state = remember { NoticesState() }
    CompositionLocalProvider(LocalNotices provides state) {
        Box(Modifier.fillMaxSize()) {
            Box(Modifier.align(Alignment.TopEnd).noticeBar(Wash.Home).padding(20.dp)) { NoticePill(state, items, history) }
            NoticeLayer(store, state, items, usedSinceMs, open, history)
        }
    }
}
