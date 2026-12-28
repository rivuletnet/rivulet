package dev.rivulet.app.model

import dev.rivulet.control.Conclusion
import dev.rivulet.control.ConclusionEnded

/** Receives the kernel's conclusions as the store learns them: the app turns them into
 * notifications. */
interface ConclusionSink {
    fun started(c: Conclusion)

    fun updated(c: Conclusion)

    fun ended(e: ConclusionEnded)

    /** All that hold (`conclusions.list`), read each time the store connects. */
    fun reconcile(held: List<Conclusion>)
}
