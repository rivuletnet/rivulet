package dev.rivulet.app.system

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import android.app.DownloadManager
import android.app.Notification
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Environment
import android.os.ParcelFileDescriptor
import android.provider.MediaStore
import android.provider.OpenableColumns
import android.system.Os
import android.system.OsConstants
import android.webkit.MimeTypeMap
import dev.rivulet.app.R
import dev.rivulet.app.logic.FileTally
import dev.rivulet.app.logic.Format
import dev.rivulet.app.logic.Notices
import dev.rivulet.app.model.TaildropFiles
import dev.rivulet.app.model.TaildropSource
import java.io.File
import java.util.UUID
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/**
 * Received files go into Downloads/Rivulet through MediaStore (no storage permission needed);
 * a file stays pending, invisible to other apps, until the kernel has written all of it.
 * MediaStore renames a file whose name is taken (`photo (1).jpg`). What arrives in a row is one
 * notification without a sound, which opens the file, or the downloads when there are several.
 */
class AndroidTaildropFiles(
    private val context: Context,
    /** The user wants to hear of them. */
    private val told: () -> Boolean = { true },
    private val clock: () -> Long = System::currentTimeMillis,
) : TaildropFiles {
    private val resolver = context.contentResolver
    private var tally = FileTally()

    init {
        NotificationChannels.create(context)
    }

    override fun create(name: String, size: Long): TaildropFiles.Output {
        val values = ContentValues().apply {
            put(MediaStore.Downloads.DISPLAY_NAME, name)
            put(MediaStore.Downloads.RELATIVE_PATH, "${Environment.DIRECTORY_DOWNLOADS}/$FOLDER")
            mimeType(name)?.let { put(MediaStore.Downloads.MIME_TYPE, it) }
            put(MediaStore.Downloads.IS_PENDING, 1)
        }
        val uri = resolver.insert(MediaStore.Downloads.getContentUri(MediaStore.VOLUME_EXTERNAL_PRIMARY), values)
            ?: error(tr(S.can_t_create_file_in_downloads))
        val pfd = try {
            resolver.openFileDescriptor(uri, "w") ?: error(tr(S.can_t_write_to_file_in_downloads))
        } catch (e: Exception) {
            resolver.delete(uri, null, null)
            throw e
        }
        return object : TaildropFiles.Output {
            override val fd = pfd.fileDescriptor

            override fun finish(): TaildropFiles.Saved {
                pfd.close()
                resolver.update(uri, ContentValues().apply { put(MediaStore.Downloads.IS_PENDING, 0) }, null, null)
                val saved = resolver.query(uri, arrayOf(MediaStore.Downloads.DISPLAY_NAME), null, null, null)?.use { c ->
                    if (c.moveToFirst()) c.getString(0) else null
                }
                return TaildropFiles.Saved(saved ?: name, uri.toString())
            }

            override fun discard() {
                runCatching { pfd.close() }
                resolver.delete(uri, null, null)
            }
        }
    }

    override fun announce(saved: TaildropFiles.Saved, from: String?, size: Long) {
        if (!told()) return
        val manager = context.getSystemService(NotificationManager::class.java)
        tally = tally.with(saved.name, from, size, clock())
        val uri = Uri.parse(saved.uri)
        val open = if (tally.count > 1) Intent(DownloadManager.ACTION_VIEW_DOWNLOADS)
        else Intent(Intent.ACTION_VIEW).setDataAndType(uri, resolver.getType(uri) ?: "*/*").addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        // Of its own for each row; the ones before stay until they are opened.
        val id = NOTIFICATION_BASE + (tally.sinceMs.hashCode() and 0xffff)
        val notification = Notification.Builder(context, Notices.Channel.Files.id)
            .setSmallIcon(R.drawable.ic_stat_rivulet)
            .setContentTitle(tally.title)
            .setContentText(tr(S.downloads, tally.body, FOLDER))
            .setContentIntent(PendingIntent.getActivity(context, id, open.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK), PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT))
            .setAutoCancel(true)
            .build()
        runCatching { manager.notify(id, notification) }
    }

    private fun mimeType(name: String): String? =
        name.substringAfterLast('.', "").takeIf { it.isNotEmpty() }?.let { MimeTypeMap.getSingleton().getMimeTypeFromExtension(it.lowercase()) }

    companion object {
        const val FOLDER = "Rivulet"
        private const val NOTIFICATION_BASE = 0x7a000

        /**
         * Opens files picked or shared for sending. The kernel reads a regular file; a source
         * that is not one (a pipe from some providers) is copied into the cache first, and the
         * copy is removed once the kernel has its own descriptor. Opened while the grant to
         * read them lasts: a shared file's grant ends with the activity that received it.
         */
        suspend fun open(context: Context, uris: List<Uri>): Opened = withContext(Dispatchers.IO) {
            val failures = mutableListOf<String>()
            val sources = uris.mapNotNull { uri ->
                runCatching { openOne(context, uri) }.onFailure {
                    android.util.Log.w("Rivulet", "cannot open $uri for sending", it)
                    failures += it.message ?: it.toString()
                }.getOrNull()
            }
            Opened(sources, failures)
        }

        /** Files opened for sending, and why the others could not be. */
        class Opened(val sources: List<TaildropSource>, val failures: List<String>) {
            val error: String? get() = failures.takeIf { it.isNotEmpty() }?.let { tr(S.files_that_can_t_be_opened, it.size, it.first()) }
        }

        private fun openOne(context: Context, uri: Uri): TaildropSource {
            val resolver = context.contentResolver
            var name: String? = null
            var size: Long? = null
            resolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)?.use { c ->
                if (c.moveToFirst()) {
                    name = c.getString(0)
                    size = if (c.isNull(1)) null else c.getLong(1)
                }
            }
            val fileName = name?.takeIf { it.isNotBlank() } ?: uri.lastPathSegment?.substringAfterLast('/') ?: "file"
            val pfd = resolver.openFileDescriptor(uri, "r") ?: error(tr(S.can_t_open, fileName))
            val stat = Os.fstat(pfd.fileDescriptor)
            if (OsConstants.S_ISREG(stat.st_mode)) {
                return TaildropSource(fileName, size ?: stat.st_size, pfd.fileDescriptor) { pfd.close() }
            }
            val dir = File(context.cacheDir, "taildrop/${UUID.randomUUID()}").apply { mkdirs() }
            val copy = File(dir, "file")
            ParcelFileDescriptor.AutoCloseInputStream(pfd).use { input -> copy.outputStream().use { input.copyTo(it) } }
            val local = ParcelFileDescriptor.open(copy, ParcelFileDescriptor.MODE_READ_ONLY)
            return TaildropSource(fileName, copy.length(), local.fileDescriptor) {
                local.close()
                dir.deleteRecursively()
            }
        }

        /** `3 个文件，共 12.4 MB`. */
        fun describe(sources: List<TaildropSource>): String =
            if (sources.size == 1) sources[0].name else tr(S.files_total, sources.size, Format.bytes(sources.sumOf { it.size }))
    }
}
