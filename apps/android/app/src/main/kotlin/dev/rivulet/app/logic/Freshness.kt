package dev.rivulet.app.logic

import dev.rivulet.control.FollowStatus
import dev.rivulet.control.ManagedFailure
import dev.rivulet.control.ManagedStatus
import dev.rivulet.control.ProfileInfo
import dev.rivulet.control.ReasonCode
import dev.rivulet.control.SubscriptionStatus

// When something was last as its provider has it. A check that brought nothing new counts:
// whoever asked for it sees that it was done.

private val ReasonCode?.isRefusal: Boolean get() = this == ReasonCode.DownloadRefused || this == ReasonCode.DownloadNotFound

fun cachedDownload(code: ReasonCode?, updated: Long?, now: Long): String? =
    if (updated != null && code.isRefusal)
        Phrase.message("download.cached", "time" to Format.ago(updated, now))
    else null

fun SubscriptionStatus.cachedDownload(now: Long): String? = cachedDownload(code, updatedMs, now)

/** Whether the subscription's last update failed. */
val SubscriptionStatus?.failed: Boolean get() = this != null && !usingCache && (category != null || code != null || !error.isNullOrEmpty())

val SubscriptionStatus.usingCache: Boolean get() = updatedMs != null && code.isRefusal

/** Why it failed, in full. */
val SubscriptionStatus.failure: String get() = RuleSetText.failure(code, params, category, error)

val ManagedFailure.failure: String get() = RuleSetText.failure(code, params, category, error)

val SubscriptionStatus.currentMs: Long? get() = if (failed || usingCache) updatedMs else checkedMs ?: updatedMs

val ManagedStatus.currentMs: Long? get() = if (failure == null) checkedAtMs ?: updatedAtMs else updatedAtMs

val ProfileInfo.currentMs: Long? get() = checkedAtMs ?: updatedAtMs

/** When the configuration last changed. Of one that follows another device only [follow] tells, for
 * the one in use: its file is of the additions made here. */
fun ProfileInfo.changedMs(follow: FollowStatus?): Long? = when {
    follows != null -> if (current) follow?.version?.let { it.modifiedAtMs ?: it.receivedAtMs } else null
    source != null -> currentMs ?: modifiedAtMs
    else -> modifiedAtMs
}
