package dev.rivulet.app

import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.FieldInput
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.JsonText
import dev.rivulet.app.logic.RuleText
import dev.rivulet.app.logic.choiceTitle
import dev.rivulet.app.logic.input
import dev.rivulet.app.ui.contentsLine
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
        assertEquals("域名", RuleText.field("domain")?.label)
        assertEquals("节点和组", Notices.Channel.Nodes.label)
        Language.select(app, "ru")
        assertEquals("Аналитика", Page.Insight.title)
        assertEquals("Узел", Page.Nodes.title)
        assertEquals("Правила", Page.Rules.title)
        assertEquals("Домен", RuleText.field("domain")?.label)
        assertEquals("1,25 МБ/с", Format.rate(1_250_000.0))
        assertEquals("1 узел · 2 источника узлов · 5 правил", contentsLine(null, 1, 2, 5))
        assertEquals("11 узлов · 21 правило", contentsLine(null, 11, 0, 21))
        assertEquals("Узлы и группы", Notices.Channel.Nodes.label)
        assertEquals("через 2 мин", Format.until(120_000, 0))
        assertEquals("https://rivuletnet.github.io/rivulet/ru/", Language.manual)
        Language.select(app, "en")
        assertEquals("Configuration", MorePage.Config.title)
        assertEquals("1 node · 2 rules", contentsLine(null, 1, 0, 2))
        assertEquals("https://rivuletnet.github.io/rivulet/en/", Language.manual)
        Language.select(app, "system")
        assertEquals("配置", MorePage.Config.title)
        assertEquals("https://rivuletnet.github.io/rivulet/", Language.manual)
    }

    @Test
    fun schemaAnnotationsChangeButStreamSelectionsRemainBooleans() {
        val app = ApplicationProvider.getApplicationContext<TestApplication>()
        val catalog = Catalog.of(Repo.configSchema)
        val spec = catalog.spec("tsubasa")!!
        val streams = (spec.primary + spec.more).single { it.name == "streams" }
        val choices = (catalog.input(streams) as FieldInput.Select).choices
        fun checkLabels(language: String, enabled: String, disabled: String, intro: String) {
            Language.select(app, language)
            assertEquals(listOf(enabled, disabled), choices.map { catalog.choiceTitle(streams, it) })
            assertEquals(listOf("true", "false"), choices.map(JsonText::canonical))
            assertEquals("Streams", streams.title)
            org.junit.Assert.assertTrue(streams.description.startsWith(intro))
        }
        checkLabels("zh", "强制使用可靠流", "只用 IP 包", "省略时")
        checkLabels("en", "Require reliable streams", "IP packets only", "By default")
        checkLabels("ru", "Требовать надёжные потоки", "Только IP-пакеты", "По умолчанию")
    }
}
