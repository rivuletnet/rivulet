package dev.rivulet.app.sample

import dev.rivulet.control.AppRelease
import dev.rivulet.control.AppUpdate
import dev.rivulet.control.Methods
import dev.rivulet.control.Notice
import dev.rivulet.control.UpdatePhase
import dev.rivulet.control.UpdateSettings
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/** A newer version of the app, as the sample kernel tells of it. Without one it is a build that has
 * no source of updates. */
class SampleUpdate(private val scope: CoroutineScope?, private val push: (Notice.Payload) -> Unit) {
    private var status = AppUpdate(daily = false, downloaded = 0, phase = UpdatePhase.NoSource)
    private var work: Job? = null

    fun offer(case: String) {
        work?.cancel()
        val there = AppUpdate(daily = true, downloaded = 0, phase = UpdatePhase.Available, release = RELEASE)
        put(
            when (case) {
                "ready" -> there.copy(phase = UpdatePhase.Ready, downloaded = RELEASE.size, path = "/dev/null")
                "downloading" -> there.copy(phase = UpdatePhase.Downloading, downloaded = RELEASE.size * 42 / 100)
                "failed" -> there.copy(phase = UpdatePhase.Failed, downloaded = RELEASE.size / 3, error = "connection reset")
                "current" -> there.copy(phase = UpdatePhase.Current, release = null)
                "unchecked" -> there.copy(phase = UpdatePhase.Failed, release = null, error = "timed out")
                else -> there
            },
        )
    }

    fun answers(method: String) = METHODS.any { it.name == method }

    fun call(method: String, params: Any?): AppUpdate {
        when (method) {
            Methods.updateSet.name -> put(status.copy(daily = (params as UpdateSettings).daily))
            Methods.updateCancel.name -> {
                work?.cancel()
                if (status.phase == UpdatePhase.Downloading) put(status.copy(phase = UpdatePhase.Available, downloaded = 0))
            }
            Methods.updateCheck.name -> go(UpdatePhase.Checking) {
                delay(STEP_MS * 3)
                put(status.copy(phase = UpdatePhase.Available, release = RELEASE))
            }
            Methods.updateDownload.name -> go(UpdatePhase.Downloading) {
                for (i in 1..20) {
                    delay(STEP_MS)
                    put(status.copy(downloaded = RELEASE.size * i / 20))
                }
                put(status.copy(phase = UpdatePhase.Ready, path = "/dev/null"))
            }
        }
        return status
    }

    private fun go(phase: UpdatePhase, steps: suspend () -> Unit) {
        work?.cancel()
        put(status.copy(phase = phase, downloaded = 0, error = null, path = null))
        work = scope?.launch { steps() }
    }

    private fun put(new: AppUpdate) {
        status = new
        push(Notice.Payload.UpdateChanged(new))
    }

    companion object {
        internal val METHODS = listOf(Methods.updateStatus, Methods.updateCheck, Methods.updateDownload, Methods.updateCancel, Methods.updateSet)
        private const val STEP_MS = 200L

        val RELEASE = AppRelease(
            filename = "Rivulet-9.1.0-android-arm64.apk", minimumOs = "12", published = 1_798_300_000, sha256 = "0".repeat(64), size = 48_300_000, version = "9.1.0",
            summary = "# 新增\n- 规则页可以按应用搜索\n- 节点列表显示最近一次测速的时间\n\n# 修复\n- 切换 Wi-Fi 后偶尔要等几秒才能上网\n- 大字号下选择组的设置显示不全",
        )
    }
}
