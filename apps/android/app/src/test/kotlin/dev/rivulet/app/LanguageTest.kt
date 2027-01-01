package dev.rivulet.app

import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.ComponentChange
import dev.rivulet.app.logic.FieldInput
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.ImportPlan
import dev.rivulet.app.logic.Profile
import dev.rivulet.app.sample.SampleImport
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.logic.PatchChange
import dev.rivulet.app.logic.Phrase
import dev.rivulet.app.logic.RuleText
import dev.rivulet.app.logic.choiceTitle
import dev.rivulet.app.logic.input
import dev.rivulet.app.model.LogsModel
import dev.rivulet.app.ui.contentsLine
import dev.rivulet.app.ui.MorePage
import dev.rivulet.app.ui.Page
import dev.rivulet.control.LogEntry
import dev.rivulet.control.LogLevel
import dev.rivulet.control.RivuletJson
import java.util.Locale
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.jsonArray
import kotlinx.serialization.json.jsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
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
        val revoked = Notices.revoked.title
        val logs = LogsModel(app.store, app.scope)
        val event = LogEventsTest.event("profile_changed", """{"name":"日常"}""")
        val entry = LogEntry(event = event, level = LogLevel.Info, message = "", seq = 1, timeMs = 1)
        assertEquals("切到配置 日常", logs.event(entry).text)
        assertEquals("洞察", Page.Insight.title)
        assertEquals("域名", RuleText.field("domain")?.label)
        assertEquals("节点和组", Notices.Channel.Nodes.label)
        Language.select(app, "ru")
        assertEquals("Выбрана конфигурация 日常", logs.event(entry).text)
        assertNotEquals(revoked, Notices.revoked.title)
        val manager = app.getSystemService(android.app.NotificationManager::class.java)
        assertEquals("Узлы и группы", manager.getNotificationChannel(Notices.Channel.Nodes.id).name.toString())
        assertEquals("Аналитика", Page.Insight.title)
        assertEquals("Узлы", Page.Nodes.title)
        assertEquals("Узел", Phrase.kind("node"))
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
        assertEquals("Nodes", Page.Nodes.title)
        assertEquals("Node", Phrase.kind("node"))
        assertEquals("1 node · 2 rules", contentsLine(null, 1, 0, 2))
        assertEquals("https://rivuletnet.github.io/rivulet/en/", Language.manual)
        Language.select(app, "system")
        assertEquals("配置", MorePage.Config.title)
        assertEquals("https://rivuletnet.github.io/rivulet/", Language.manual)
    }

    @Test
    fun importingLinksKeepsNamesAcrossLanguages() {
        val app = ApplicationProvider.getApplicationContext<TestApplication>()
        val link = "tsubasa://PASSWORD@server.example:15300?obfs=tls&ip=10.9.0.2/24"
        val nodes = ImportPlan.Nodes.List(SampleImport.nodes("$link#Node\n$link#Узел").nodes)
        for (code in listOf("en", "ru", "zh")) {
            Language.select(app, code)
            val group = ImportPlan.groupChoices(nodes, emptyList(), emptySet()).single()
            val saved = ImportPlan.addNodes(JsonObject(emptyMap()), nodes, group, Catalog.empty)
            assertEquals("导入的节点", Profile.final(saved))
            assertEquals(listOf("Node", "Узел"), Profile.members(Profile.group(group, saved)!!))
            assertEquals("导入的配置 2", ImportPlan.profileName("", setOf("导入的配置")))
            assertEquals("Узел", ImportPlan.profileName("Узел.jsonc", emptySet()))
        }
    }

    @Test
    fun schemaAnnotationsChangeButStreamSelectionsRemainBooleans() {
        val app = ApplicationProvider.getApplicationContext<TestApplication>()
        val catalog = Catalog.of(Repo.configSchema)
        val spec = catalog.spec("tsubasa")!!
        val password = (spec.primary + spec.more).single { it.name == "password" }
        val streams = (spec.primary + spec.more).single { it.name == "streams" }
        val choices = (catalog.input(streams) as FieldInput.Select).choices
        fun checkLabels(language: String, passwordTitle: String, enabled: String, disabled: String, intro: String) {
            Language.select(app, language)
            assertEquals(passwordTitle, password.title)
            assertEquals("密码?", password.copy(schemaTitle = "密码?").title)
            assertEquals(listOf(enabled, disabled), choices.map { catalog.choiceTitle(streams, it) })
            val config = JsonObject(emptyMap())
            for ((value, expected) in choices.zip(listOf(true, false))) {
                val node = JsonObject(mapOf("name" to JsonPrimitive("名字"), "type" to JsonPrimitive("tsubasa"), streams.name to value))
                val patch = ComponentChange.save(node, spec.kind, null, emptyMap(), config, catalog)
                val saved = RivuletJson.parseToJsonElement(PatchChange.json(patch)).jsonArray.single().jsonObject.getValue("value")
                assertEquals(JsonPrimitive(expected), saved.jsonObject["streams"])
                assertEquals(node, saved)
            }
            assertEquals("Streams", streams.title)
            assertTrue(streams.description.startsWith(intro))
        }
        checkLabels("zh", "密码", "强制使用可靠流", "只用 IP 包", "省略时")
        checkLabels("en", "Password", "Require reliable streams", "IP packets only", "By default")
        checkLabels("ru", "Пароль", "Требовать надёжные потоки", "Только IP-пакеты", "По умолчанию")
    }
}
