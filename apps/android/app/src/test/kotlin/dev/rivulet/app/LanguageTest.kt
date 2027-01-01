package dev.rivulet.app

import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.ui.MorePage
import dev.rivulet.app.ui.Page
import java.util.Locale
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36])
class LanguageTest {
    @Test
    fun firstSupportedLanguageWins() {
        assertEquals(Locale.SIMPLIFIED_CHINESE, Language.resolve(listOf(Locale.FRANCE, Locale.TAIWAN, Locale.US)))
        assertEquals("ru", Language.resolve(listOf(Locale.JAPAN, Locale.forLanguageTag("ru-KZ"), Locale.CHINA)).language)
        assertEquals("en", Language.resolve(listOf(Locale.GERMANY)).language)
        assertEquals("en", Language.resolve(listOf(Locale.US, Locale.CHINA)).language)
    }

    @Test
    fun labelsFollowTheAppLanguageWithoutRestartingTheVpn() {
        val app = ApplicationProvider.getApplicationContext<TestApplication>()
        assertEquals("洞察", Page.Insight.title)
        assertEquals("节点和组", Notices.Channel.Nodes.label)
        Language.select(app, "ru")
        assertEquals("Аналитика", Page.Insight.title)
        assertEquals("Узлы и группы", Notices.Channel.Nodes.label)
        assertEquals("через 2 мин", Format.until(120_000, 0))
        assertEquals("https://rivuletnet.github.io/rivulet/ru/", Language.manual)
        Language.select(app, "en")
        assertEquals("Configuration", MorePage.Config.title)
        assertEquals("https://rivuletnet.github.io/rivulet/en/", Language.manual)
        Language.select(app, "system")
        assertEquals("配置", MorePage.Config.title)
        assertEquals("https://rivuletnet.github.io/rivulet/", Language.manual)
    }
}
