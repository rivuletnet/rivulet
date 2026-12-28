package dev.rivulet.app

import android.app.Application
import android.content.Intent
import android.content.IntentFilter
import android.content.ComponentName
import android.content.pm.ApplicationInfo
import android.content.pm.PackageInfo
import android.content.pm.ServiceInfo
import androidx.test.core.app.ApplicationProvider
import dev.rivulet.app.logic.ChineseApps
import dev.rivulet.app.logic.ChineseApps.Sdk
import dev.rivulet.app.logic.InstalledApp
import dev.rivulet.app.model.AppIdentities
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.Shadows.shadowOf
import org.robolectric.annotation.Config

/** Which installed apps the VPN's list takes for ones made for mainland China. */
class ChineseAppsTest {
    private fun named(value: Boolean?, vararg packages: String) = packages.forEach { assertEquals(it, value, ChineseApps.named(it)) }

    @Test
    fun aKnownNameDecides() {
        named(
            true, "com.tencent.mm", "com.eg.android.AlipayGphone", "com.taobao.taobao", "com.xunmeng.pinduoduo", "com.ss.android.ugc.aweme",
            "tv.danmaku.bili", "com.MobileTicket", "cmb.pb", "com.android.bankabc", "ctrip.android.view", "cn.gov.tax.its", "com.xiaomi.smarthome",
            "com.miHoYo.Yuanshen", "com.lemon.lv",
        )
        named(
            false, "com.android.chrome", "com.google.android.youtube", "com.google.android.gms", "org.telegram.messenger", "org.telegram.messenger.web",
            "org.mozilla.firefox", "com.twitter.android", "com.whatsapp", "com.openai.chatgpt", "com.airbnb.android", "jp.naver.line.android",
        )
        named(null, "com.example.app", "dev.rivulet.app", "com.github.android", "nekox.messenger")
    }

    @Test
    fun theEditionForAbroadIsNot() {
        named(
            false, "com.ss.android.ugc.trill", "com.zhiliaoapp.musically", "com.lemon.lvoverseas", "com.tencent.ig", "com.tencent.mobileqqi", "com.alibaba.aliexpresshd",
            "com.miHoYo.GenshinImpact", "ctrip.english", "com.alibaba.intl.android.apps.poseidon", "com.iqiyi.i18n", "com.mi.global.shop", "com.taptap.global",
        )
        named(true, "com.weico.international")
    }

    @Test
    fun aNameCountsByWholeParts() = named(null, "cnet.news", "com.mirror.app", "com.jdownloader", "com.sinatra.jukebox", "communicate")

    private fun app(pkg: String, system: Boolean = false, vararg shared: String) = InstalledApp(pkg, pkg, system, shared.map { InstalledApp(it, it) })

    private fun among(vararg apps: InstalledApp, browsers: Set<String> = emptySet(), components: Map<String, List<String>> = emptyMap()) =
        ChineseApps.among(apps.toList(), browsers) { components[it].orEmpty() }

    @Test
    fun anUnknownNameNeedsTwoSdksAndOneOfThemLocal() {
        val account = listOf("com.example.wxapi.WXEntryActivity", "com.alipay.sdk.app.H5PayActivity")
        val maps = listOf("com.amap.api.location.APSService")
        fun taken(vararg classes: List<String>) = among(app("com.example"), components = mapOf("com.example" to classes.toList().flatten())).isNotEmpty()
        assertEquals(true, taken(listOf("cn.jpush.android.service.PushService"), listOf("com.vivo.push.sdk.service.CommandClientService")))
        assertEquals(true, taken(listOf("com.igexin.sdk.PushService"), account))
        assertEquals("a foreign app that takes payments and shows maps in China", false, taken(account, maps))
        assertEquals("two classes of one SDK", false, taken(listOf("com.umeng.message.UmengService", "com.taobao.accs.ChannelService")))
        assertEquals("Huawei's push comes in many foreign apps", false, taken(account, listOf("com.huawei.hms.support.api.push.service.HmsMsgService")))
        assertEquals(false, taken(listOf("com.google.firebase.messaging.FirebaseMessagingService")))
        assertEquals(setOf(Sdk.Account), Sdk.of(account))
    }

    @Test
    fun aKnownForeignOneIsNotTakenForItsSdks() = assertEquals(
        emptyList<String>(),
        among(app("com.airbnb.android"), components = mapOf("com.airbnb.android" to listOf("cn.jpush.android.service.PushService", "com.alipay.sdk.app.H5PayActivity"))),
    )

    @Test
    fun browsersAndTheSystemsOwnStayOut() = assertEquals(
        listOf("com.miui.gallery", "com.tencent.mm"),
        among(
            app("com.UCMobile"), app("com.android.browser"), app("com.miui.gallery"), app("com.miui.daemon", system = true), app("com.tencent.mm"),
            browsers = setOf("com.UCMobile", "com.android.browser"),
        ),
    )

    /** The system takes the ones that share a user together. */
    @Test
    fun aSharedUserGoesWholeOrNotAtAll() {
        assertEquals(emptyList<String>(), among(app("com.miui.securitycenter", false, "android"), app("android", true, "com.miui.securitycenter")))
        assertEquals(listOf("com.baidu.a", "com.baidu.b"), among(app("com.baidu.a", false, "com.baidu.b"), app("com.baidu.b", false, "com.baidu.a")))
        assertEquals(emptyList<String>(), among(app("com.miui.a", false, "com.miui.b"), app("com.miui.b", true, "com.miui.a")))
    }

    @Test
    fun aDecidedNameIsNotReadInto() {
        val read = mutableListOf<String>()
        ChineseApps.among(listOf(app("com.tencent.mm"), app("com.google.android.youtube"), app("com.example"), app("com.provider", system = true)), emptySet()) { read += it; emptyList() }
        assertEquals(listOf("com.example"), read)
        assertNull(ChineseApps.named(""))
    }
}

@RunWith(RobolectricTestRunner::class)
@Config(application = Application::class, sdk = [36])
class ChineseAppsOnThePhoneTest {
    private val context = ApplicationProvider.getApplicationContext<Application>()

    private fun install(pkg: String, uid: Int, vararg services: String) = shadowOf(context.packageManager).installPackage(PackageInfo().apply {
        packageName = pkg
        applicationInfo = ApplicationInfo().apply { packageName = pkg; nonLocalizedLabel = pkg; this.uid = uid; flags = ApplicationInfo.FLAG_INSTALLED }
        this.services = services.map { ServiceInfo().apply { packageName = pkg; name = it; enabled = false } }.toTypedArray()
    })

    @Test
    fun readsTheBrowsersAndTheSdksThatAreOff() = runBlocking {
        install("com.small.shop", 10101, "com.igexin.sdk.PushService", "com.xiaomi.push.service.XMPushService")
        install("com.small.tool", 10102)
        install("com.UCMobile", 10103)
        install("com.tencent.mm", 10104)
        fun opens(pkg: String, host: String?) {
            val pm = shadowOf(context.packageManager)
            val page = ComponentName(pkg, "$pkg.Main")
            pm.addActivityIfNotPresent(page)
            pm.addIntentFilterForActivity(page, IntentFilter(Intent.ACTION_VIEW).apply {
                addCategory(Intent.CATEGORY_BROWSABLE)
                addCategory(Intent.CATEGORY_DEFAULT)
                addDataScheme("https")
                host?.let { addDataAuthority(it, null) }
            })
        }
        opens("com.UCMobile", null)
        opens("com.tencent.mm", "support.weixin.qq.com")
        assertEquals(listOf("com.small.shop", "com.tencent.mm"), AppIdentities.chinese(context, AppIdentities.list(context)))
    }
}
