package dev.rivulet.app.ui

import android.graphics.Bitmap
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.width
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.hasSetTextAction
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onNodeWithTag
import androidx.compose.ui.test.requestFocus
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import dev.rivulet.app.TestApplication
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(application = TestApplication::class, sdk = [36], qualifiers = "w360dp-h800dp-xxhdpi")
class InlineTextTest {
    @get:Rule val compose = createComposeRule()

    /** An address longer than its row is shown from its beginning, until it is written in. */
    @Test
    fun aLongLineShowsHowItBegins() {
        val url = "https://example.com/sub?token=REPLACE_ME_REPLACE_ME"
        compose.setContent {
            Column(Modifier.width(200.dp)) {
                InlineText(url, "", Modifier.testTag("field").background(Color.White), align = TextAlign.Start, color = Color.Black) {}
                Text(
                    url, Modifier.testTag("words").fillMaxWidth().background(Color.White), color = Color.Black, style = MaterialTheme.typography.bodyLarge.copy(textAlign = TextAlign.Start),
                    maxLines = 1, overflow = TextOverflow.Ellipsis,
                )
            }
        }
        fun drawn(tag: String) = compose.onNodeWithTag(tag).captureToImage().asAndroidBitmap().copy(Bitmap.Config.ARGB_8888, false)
        assertTrue("from its beginning", drawn("field").sameAs(drawn("words")))
        compose.onNode(hasSetTextAction()).requestFocus()
        compose.waitForIdle()
        assertFalse("where one writes", drawn("field").sameAs(drawn("words")))
    }
}
