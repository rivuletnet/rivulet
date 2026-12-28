package dev.rivulet.app.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onAllNodesWithText
import androidx.compose.ui.test.onNodeWithText
import androidx.compose.ui.test.performClick
import dev.rivulet.app.Repo
import dev.rivulet.app.TestApplication
import dev.rivulet.app.logic.Catalog
import dev.rivulet.app.logic.EndpointDraft
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

@RunWith(RobolectricTestRunner::class)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w360dp-h800dp-xhdpi")
class SchemaFieldTest {
    @get:Rule val compose = createComposeRule()

    /** A switch has its name, and not what the schema tells of its values. */
    @Test
    fun aSwitchSaysOnlyWhatItIs() {
        val catalog = Catalog.of(Repo.configSchema)
        val field = EndpointDraft.field("accept_routes", "tailscale", catalog)!!
        var value: JsonElement? by mutableStateOf(null)
        compose.setContent { Column { SchemaField(catalog, field, value, emptyList()) { value = it } } }
        assertEquals(0, compose.onAllNodesWithText("false", substring = true).fetchSemanticsNodes().size)
        compose.onNodeWithText("接受子网路由").performClick()
        compose.runOnIdle { assertEquals(JsonPrimitive(true), value) }
    }
}
