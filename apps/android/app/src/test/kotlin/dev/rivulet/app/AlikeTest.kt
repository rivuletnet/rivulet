package dev.rivulet.app

import dev.rivulet.app.logic.Alike
import dev.rivulet.app.logic.FlowRow
import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.SampleController
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.control.FlowPage
import dev.rivulet.control.flows
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Test

/** The connections kept are many, and much alike. */
@OptIn(ExperimentalCoroutinesApi::class)
class AlikeTest {
    @Test
    fun whatConnectionsHaveInCommonIsHeldOnce() = runTest(UnconfinedTestDispatcher()) {
        val sample = SampleKernel(schema = Repo.configSchema, now = 1_800_000_000_000L)
        val store = KernelStore(sample, backgroundScope)
        SampleController(sample).start()
        store.start()
        advanceTimeBy(1000)
        val list = store.connection.flows(FlowPage(limit = 100)).flows
        val alike = Alike()
        val rows = list.map { FlowRow.of(it).sharing(alike) }
        assertEquals("the same rows", list.map(FlowRow::of), rows)
        val again = rows.groupBy { it.outbound }.values.first { it.size > 1 }
        assertSame(again[0].outbound, again[1].outbound)
        val origins = rows.mapNotNull { it.origin }.groupBy { it }.values.first { it.size > 1 }
        assertSame(origins[0], origins[1])
    }
}
