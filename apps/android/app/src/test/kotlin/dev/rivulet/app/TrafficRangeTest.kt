package dev.rivulet.app

import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.logic.TrafficRange
import dev.rivulet.app.model.AppSettings
import dev.rivulet.app.model.HomeModel
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.sample.SampleKernel
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/** The home chart's range stays when the page, or the app, is left and opened again. */
@RunWith(RobolectricTestRunner::class)
@Config(application = android.app.Application::class)
class TrafficRangeTest {
    @Test
    fun theRangeIsKeptForTheNextPage() = runTest {
        val context = ApplicationProvider.getApplicationContext<android.content.Context>()
        val store = KernelStore(SampleKernel(schema = Repo.configSchema), backgroundScope)
        val home = HomeModel(store, backgroundScope, settings = AppSettings(context))
        assertEquals(TrafficRange.Minute, home.range)
        home.range = TrafficRange.Day
        // The page left and shown again, in an app started again: new settings read the same file.
        val again = HomeModel(store, backgroundScope, settings = AppSettings(context))
        assertEquals(TrafficRange.Day, again.range)
    }
}
