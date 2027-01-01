package dev.rivulet.app.system

import dev.rivulet.app.R.string as S
import dev.rivulet.app.tr
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.IntentSender
import android.content.pm.PackageInfo
import android.content.pm.PackageInstaller
import android.content.pm.PackageInstaller.SessionParams
import android.content.pm.PackageManager
import android.net.Uri
import android.provider.Settings
import androidx.core.content.ContextCompat
import androidx.core.content.IntentCompat
import dev.rivulet.app.model.AppPackages
import dev.rivulet.control.AppRelease
import java.io.File
import java.io.IOException
import java.security.MessageDigest
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.withContext

/** Updates the app with the system's installer, from the pages' process. The new version starts the
 * VPN again, if it was on ([dev.rivulet.app.vpn.BootReceiver]). */
class SystemPackages(private val context: Context) : AppPackages {
    private val manager get() = context.packageManager

    override val allowed: Boolean get() = runCatching { manager.canRequestPackageInstalls() }.getOrDefault(false)

    override suspend fun install(file: File, release: AppRelease, confirm: suspend (Intent) -> Unit) {
        withContext(Dispatchers.IO) { check(file, release) }
        val installer = manager.packageInstaller
        // Of a try that was left, with its copy of the package.
        installer.mySessions.forEach { runCatching { installer.abandonSession(it.sessionId) } }
        var session: Int? = null
        val answers = Channel<Intent>(Channel.UNLIMITED)
        val receiver = object : BroadcastReceiver() {
            override fun onReceive(context: Context, intent: Intent) {
                answers.trySend(intent)
            }
        }
        try {
            val id = withContext(Dispatchers.IO) {
                try {
                    installer.createSession(
                        SessionParams(SessionParams.MODE_FULL_INSTALL).apply {
                            setAppPackageName(context.packageName)
                            setSize(release.size)
                            setInstallReason(PackageManager.INSTALL_REASON_USER)
                            setRequireUserAction(SessionParams.USER_ACTION_NOT_REQUIRED)
                        },
                    ).also { id ->
                        session = id
                        installer.openSession(id).use { copy(file, release, it) }
                    }
                } catch (e: IOException) {
                    throw AppPackages.Refused(if (file.usableSpace < release.size) NO_SPACE else BROKEN)
                }
            }
            val action = "${context.packageName}.INSTALL.$id"
            ContextCompat.registerReceiver(context, receiver, IntentFilter(action), ContextCompat.RECEIVER_NOT_EXPORTED)
            installer.openSession(id).use { it.commit(answerTo(action, id)) }
            for (answer in answers) {
                when (val status = answer.getIntExtra(PackageInstaller.EXTRA_STATUS, PackageInstaller.STATUS_FAILURE)) {
                    PackageInstaller.STATUS_PENDING_USER_ACTION -> {
                        val prompt = IntentCompat.getParcelableExtra(answer, Intent.EXTRA_INTENT, Intent::class.java)
                            ?: throw AppPackages.Refused(tr(S.system_didn_t_finish_installation))
                        confirm(prompt)
                    }
                    PackageInstaller.STATUS_SUCCESS, PackageInstaller.STATUS_FAILURE_ABORTED -> return
                    else -> throw AppPackages.Refused(reason(status))
                }
            }
        } finally {
            runCatching { context.unregisterReceiver(receiver) }
            session?.let { runCatching { installer.abandonSession(it) } }
        }
    }

    /** Where the system answers: it adds what it has to say. */
    private fun answerTo(action: String, id: Int): IntentSender = PendingIntent.getBroadcast(
        context, id, Intent(action).setPackage(context.packageName), PendingIntent.FLAG_MUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
    ).intentSender

    /** Hands over the very bytes that are looked at. */
    private fun copy(file: File, release: AppRelease, session: PackageInstaller.Session) {
        val sha = MessageDigest.getInstance("SHA-256")
        var size = 0L
        session.openWrite("Rivulet.apk", 0, release.size).use { out ->
            file.inputStream().use { input ->
                val part = ByteArray(1 shl 16)
                while (true) {
                    val n = input.read(part)
                    if (n < 0) break
                    size += n
                    if (size > release.size) throw AppPackages.Refused(BROKEN)
                    sha.update(part, 0, n)
                    out.write(part, 0, n)
                }
            }
            session.fsync(out)
        }
        if (size != release.size || sha.digest().toHexString() != release.sha256) throw AppPackages.Refused(BROKEN)
    }

    /** What the system would refuse only after it asked the user, or not at all. */
    @Suppress("DEPRECATION")
    private fun check(file: File, release: AppRelease) {
        if (file.length() != release.size) throw AppPackages.Refused(BROKEN)
        // Some systems leave the newer field out of a file's.
        val flags = PackageManager.GET_SIGNING_CERTIFICATES or PackageManager.GET_SIGNATURES
        val new = manager.getPackageArchiveInfo(file.path, flags) ?: throw AppPackages.Refused(BROKEN)
        val own = manager.getPackageInfo(context.packageName, flags)
        if (new.packageName != own.packageName || new.longVersionCode <= own.longVersionCode || new.versionName != release.version || signers(new).let { it.isEmpty() || it != signers(own) }) {
            throw AppPackages.Refused(tr(S.package_signature_or_version_mismatch))
        }
    }

    @Suppress("DEPRECATION")
    private fun signers(p: PackageInfo) = (p.signingInfo?.apkContentsSigners ?: p.signatures).orEmpty().toSet()

    companion object {
        private val BROKEN: String get() = tr(S.package_verification_failed)
        private val NO_SPACE: String get() = tr(S.insufficient_storage)

        internal fun reason(status: Int): String = when (status) {
            PackageInstaller.STATUS_FAILURE_BLOCKED -> tr(S.installation_blocked_by_system)
            PackageInstaller.STATUS_FAILURE_CONFLICT -> tr(S.package_signature_or_version_mismatch)
            PackageInstaller.STATUS_FAILURE_INCOMPATIBLE -> tr(S.new_version_doesn_t_support_this_phone)
            PackageInstaller.STATUS_FAILURE_INVALID -> BROKEN
            PackageInstaller.STATUS_FAILURE_STORAGE -> NO_SPACE
            else -> tr(S.system_didn_t_finish_installation)
        }

        /** Where the user lets this app install. */
        fun permission(context: Context) = Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:${context.packageName}"))
    }
}
