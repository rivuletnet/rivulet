package dev.rivulet.app

import android.net.Uri
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.ui.test.assertIsEnabled
import androidx.compose.ui.test.hasClickAction
import androidx.compose.ui.test.hasText
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.model.ConfigImport
import dev.rivulet.app.model.FirstProfile
import dev.rivulet.app.model.ImportFiles
import dev.rivulet.app.model.ImportModel
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.LinkCalls
import dev.rivulet.app.sample.SampleImport
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.app.ui.ImportScreen
import dev.rivulet.app.ui.RivuletTheme
import dev.rivulet.control.ConfigImportInput
import dev.rivulet.embed.EmbedException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.io.File

@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w360dp-h800dp-xxhdpi")
class FirstImportTest {
    @get:Rule val compose = createComposeRule()
    @get:Rule val folder = TemporaryFolder()

    /** A phone without a configuration. */
    private fun empty(scope: CoroutineScope): KernelStore {
        val sample = SampleKernel(schema = Repo.configSchema)
        sample.links.profiles = emptyList()
        return KernelStore(sample, scope).also { it.stopped = LinkCalls(it, sample.links, Dispatchers.Main.immediate) }
    }

    @Test
    fun firstFileCanBeSavedFromThePreviewButton() {
        val app = ApplicationProvider.getApplicationContext<TestApplication>()
        val source = folder.newFile("sample.jsonc").apply { writeText(SampleImport.profileText("sample")) }
        val files = ConfigImport(app.contentResolver, File(folder.root, "config.jsonc"), folder.root, folder.root)
        // Use real file reading, substituting only the native calls.
        val importer = object : ImportFiles by files {
            override fun convert(input: ConfigImportInput) =
                FirstProfile(requireNotNull(input.text), SampleImport.preview(input), nodesOnly = false)
            override fun check(name: String, text: String) = ConfigImport.Checked.Ok(name, text, vpn = true)
        }
        var result: ConfigImport.Result? = null
        compose.setContent {
            val scope = rememberCoroutineScope()
            val model = remember {
                ImportModel(empty(scope), importer, scope, Dispatchers.Main.immediate).also { it.readFile(Uri.fromFile(source)) }
            }
            RivuletTheme { ImportScreen(model, close = {}, follow = {}) }
            result = model.done
        }
        compose.onNodeWithText("sample.jsonc").assertExists()
        compose.onNode(hasText("导入") and hasClickAction()).assertIsEnabled().performClick()
        compose.waitForIdle()
        assertEquals(ConfigImport.Result.Imported("sample", vpn = true), result)
    }

    /** The kernel names the field it does not know; the page keeps its words behind the phrase. */
    @Test
    fun aRefusedConfigurationSaysWhatTheKernelFound() {
        val app = ApplicationProvider.getApplicationContext<TestApplication>()
        val reason = "unknown field"
        val place = """{"line":3,"column":5,"path":"/rules/0/outbound"}"""
        val said = """{"code":-32001,"message":"Invalid configuration","reason_code":"rpc.invalid_config","params":{},"data":{"diagnostics":[""" +
            """{"line":3,"column":5,"path":"/rules/0/outbound","message":"$reason","code":"config.unknown_field","params":$place}]}}"""
        val importer = object : ImportFiles by ConfigImport(app.contentResolver, File(folder.root, "config.jsonc"), folder.root, folder.root) {
            override fun convert(input: ConfigImportInput): FirstProfile = throw EmbedException.Refused(said)
        }
        compose.setContent {
            val scope = rememberCoroutineScope()
            val model = remember {
                ImportModel(empty(scope), importer, scope, Dispatchers.Main.immediate).also {
                    it.edit("{}")
                    it.read()
                }
            }
            RivuletTheme { ImportScreen(model, close = {}, follow = {}) }
        }
        compose.onNodeWithText(reason).assertDoesNotExist()
        compose.onNodeWithText("配置无效：第 3 行 · 不认识的设置 · /rules/0/outbound").performClick()
        compose.onNodeWithText(reason).assertExists()
    }

    /** A file that was moved, or that the sharing app no longer lets us read. */
    @Test
    fun aFileThatCannotBeReadSaysSoInWords() {
        val app = ApplicationProvider.getApplicationContext<TestApplication>()
        val files = ConfigImport(app.contentResolver, File(folder.root, "config.jsonc"), folder.root, folder.root)
        compose.setContent {
            val scope = rememberCoroutineScope()
            val model = remember {
                ImportModel(empty(scope), files, scope, Dispatchers.Main.immediate)
                    .also { it.readFile(Uri.fromFile(File(folder.root, "gone.jsonc"))) }
            }
            RivuletTheme { ImportScreen(model, close = {}, follow = {}) }
        }
        compose.onNodeWithText("Exception", substring = true).assertDoesNotExist()
        compose.onNodeWithText("读不到这个文件").assertExists()
    }
}
