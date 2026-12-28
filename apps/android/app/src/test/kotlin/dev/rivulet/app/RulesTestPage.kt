package dev.rivulet.app

import dev.rivulet.app.model.KernelStore
import dev.rivulet.app.model.RulesModel
import dev.rivulet.app.sample.SampleKernel
import dev.rivulet.control.Methods
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.test.TestScope
import kotlinx.coroutines.test.UnconfinedTestDispatcher
import kotlinx.coroutines.test.advanceTimeBy
import kotlinx.coroutines.test.runCurrent
import kotlinx.coroutines.test.runTest
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull

/** The rules' model on a kernel that keeps what is written into it. */
@OptIn(ExperimentalCoroutinesApi::class)
class RulesTestPage(private val scope: TestScope, val kernel: SampleKernel, private val store: KernelStore, val rules: RulesModel, private val background: CoroutineScope) {
    /** What was asked of the kernel that changes something. */
    val writes: List<String>
        get() = kernel.sent.map { it.first }.filter { it in listOf(Methods.configWrite.name, Methods.overlayAdd.name, Methods.overlayRemove.name, Methods.configRollback.name) }

    fun settle() {
        scope.advanceTimeBy(500)
        scope.runCurrent()
    }

    fun undo() {
        assertNotNull("can be taken back", rules.said?.undo)
        rules.said!!.undo!!()
        settle()
        assertEquals(null, store.actionError)
    }

    val failure: String? get() = store.actionError

    /** Another page of the same rules, as after the App was started again. */
    fun another() = RulesModel(store, background)
}

/** Runs [body] with the rules of a sample loaded. */
@OptIn(ExperimentalCoroutinesApi::class)
fun rulesTest(case: String, count: Int? = null, body: suspend RulesTestPage.() -> Unit) = runTest(UnconfinedTestDispatcher()) {
    val kernel = SampleKernel(schema = Repo.configSchema)
    kernel.showRules(case, count)
    kernel.setRunning(true)
    val store = KernelStore(kernel, backgroundScope)
    store.start()
    runCurrent()
    val rules = RulesModel(store, backgroundScope)
    val page = RulesTestPage(this, kernel, store, rules, backgroundScope)
    rules.load()
    page.settle()
    page.body()
}
