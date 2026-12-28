package dev.rivulet.app

import android.app.Application
import android.app.DownloadManager
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.Intent
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.model.TaildropFiles
import dev.rivulet.app.system.AndroidTaildropFiles
import dev.rivulet.app.system.NotificationChannels
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/** What received files say: one notification for a row of them, and no sound. */
@RunWith(RobolectricTestRunner::class)
@Config(application = Application::class, sdk = [36])
class TaildropFilesTest {
    private val context = ApplicationProvider.getApplicationContext<Application>()
    private val manager = context.getSystemService(NotificationManager::class.java)
    private var now = 1_000_000L
    private var told = true
    private val files by lazy { AndroidTaildropFiles(context, { told }) { now } }

    private fun arrive(name: String, from: String? = "mac.tailnet.ts.net") = files.announce(TaildropFiles.Saved(name, "content://downloads/$name"), from, 2_000_000)
    private val shown get() = manager.activeNotifications.map { it.notification }
    private fun Notification.words() = listOf(Notification.EXTRA_TITLE, Notification.EXTRA_TEXT).map { extras.getCharSequence(it).toString() }

    @Test
    fun aRowOfFilesIsOneNotification() {
        arrive("a.jpg")
        assertEquals(listOf("来自 mac 的文件已存好", "a.jpg · 2.00 MB · 下载/Rivulet"), shown.single().words())
        assertEquals(Intent.ACTION_VIEW, shadowOf(shown.single().contentIntent).savedIntent.action)
        now += 59_000
        arrive("b.jpg")
        assertEquals(listOf("来自 mac 的 2 个文件已存好", "b.jpg 等 · 4.00 MB · 下载/Rivulet"), shown.single().words())
        assertEquals(DownloadManager.ACTION_VIEW_DOWNLOADS, shadowOf(shown.single().contentIntent).savedIntent.action)
        arrive("c.jpg", from = "phone")
        assertEquals("3 个文件已存好", shown.single().words().first())
        // A minute later it is another row.
        now += 60_000
        arrive("d.jpg", from = null)
        assertEquals(setOf("3 个文件已存好", "文件已存好"), shown.map { it.words().first() }.toSet())
    }

    @Test
    fun itsChannelHasNoSoundAndStaysOffWhenItWas() {
        files
        val id = Notices.Channel.Files.id
        assertEquals(NotificationManager.IMPORTANCE_LOW, manager.getNotificationChannel(id).importance)
        manager.deleteNotificationChannel(id)
        manager.createNotificationChannel(NotificationChannel(NotificationChannels.LOUD_FILES, "收到的文件", NotificationManager.IMPORTANCE_NONE))
        AndroidTaildropFiles(context)
        assertEquals(NotificationManager.IMPORTANCE_NONE, manager.getNotificationChannel(id).importance)
        assertNull(manager.getNotificationChannel(NotificationChannels.LOUD_FILES))
    }

    @Test
    fun turnedOffTheyArriveUnannounced() {
        told = false
        arrive("a.jpg")
        assertEquals(emptyList<Notification>(), shown)
        told = true
        arrive("b.jpg")
        assertEquals("b.jpg · 2.00 MB · 下载/Rivulet", shown.single().words().last())
    }
}
