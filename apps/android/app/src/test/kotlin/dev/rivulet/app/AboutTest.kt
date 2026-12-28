package dev.rivulet.app

import android.content.ClipboardManager
import android.content.Context
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.getUnclippedBoundsInRoot
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.ui.About
import dev.rivulet.app.ui.RivuletTheme
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** "关于" has iPhone's rows in iPhone's order. */
@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36])
class AboutTest {
    @get:Rule
    val compose = createComposeRule()

    @Test
    fun saysWhatIsInstalledAndOpensTheGuide() {
        var opened = 0
        var guide by mutableStateOf<(() -> Unit)?>({ opened++ })
        var licenses = 0
        compose.setContent { RivuletTheme { About("1.2.3", guide) { licenses++ } } }

        val rows = listOf("Rivulet", "内核", "许可证", "开源许可", "拷贝版本信息", "开始使用 Rivulet")
        val tops = rows.map { compose.onNodeWithText(it).getUnclippedBoundsInRoot().top }
        assertEquals(tops.sorted(), tops)
        compose.onNodeWithText("开源许可").performClick()
        assertEquals(1, licenses)
        compose.onNodeWithText("1.2.3").assertExists()

        compose.onNodeWithText("拷贝版本信息").performClick()
        val clipboard = ApplicationProvider.getApplicationContext<Context>().getSystemService(ClipboardManager::class.java)
        assertEquals("Rivulet ${BuildConfig.VERSION_NAME} (${BuildConfig.VERSION_CODE})\n内核 1.2.3", clipboard.primaryClip!!.getItemAt(0).text.toString())

        compose.onNodeWithText("开始使用 Rivulet").performClick()
        assertEquals(1, opened)
        guide = null
        compose.onNodeWithText("开始使用 Rivulet").assertDoesNotExist()
    }
}
