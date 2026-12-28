package dev.rivulet.app.logic

/**
 * Which apps of this phone are made for mainland China, for the VPN's list to take them in one
 * tap. It only goes by what the phone itself says of an app, and only marks: a wrong one is a tap
 * away from right.
 *
 * In this order, the first that says something decides:
 *  1. what came with the phone and has no icon, and a browser of whatever make: no;
 *  2. the package's name, by the longest of [names] it starts with; within a Chinese company's
 *     name, a part that says "international" makes it the edition for abroad;
 *  3. the SDKs in it, for the many small ones no table has: at least two, one of them of use
 *     only on phones sold in mainland China.
 * An app that shares its user with others goes with them or not at all: the system cannot part them.
 */
object ChineseApps {
    /** Kinds of SDK, as an app's components name them. */
    enum class Sdk(
        /** Of use only to an app on phones sold in mainland China, where Google's push does not
         * arrive. The rest also come in foreign apps that take payments or show maps there. */
        val local: Boolean,
        private vararg val classes: String,
    ) {
        JPush(true, "cn.jpush.android.", "cn.jiguang."),
        Getui(true, "com.igexin.sdk.", "com.getui."),
        Umeng(true, "com.umeng.", "com.taobao.accs.", "com.taobao.agoo.", "org.android.agoo."),
        TencentPush(true, "com.tencent.android.tpush."),
        XiaomiPush(true, "com.xiaomi.push.", "com.xiaomi.mipush."),
        OppoPush(true, "com.heytap.msp.push.", "com.heytap.mcssdk.", "com.coloros.mcssdk."),
        VivoPush(true, "com.vivo.push."),
        MeizuPush(true, "com.meizu.cloud."),
        HonorPush(true, "com.hihonor.push."),
        TencentAds(true, "com.qq.e."),
        KuaishouAds(true, "com.kwad."),

        /** Signing in with the SIM card's number. */
        Carrier(true, "com.cmic.", "com.mobile.auth.gatewayauth.", "com.sdk.mobile."),
        Account(false, "com.alipay.sdk.", "com.tencent.tauth.", "com.sina.weibo.sdk.", "com.unionpay.") {
            // WeChat calls back a class of the app's own.
            override fun has(c: String) = super.has(c) || c.endsWith(".wxapi.WXEntryActivity") || c.endsWith(".wxapi.WXPayEntryActivity")
        },
        Maps(false, "com.amap.api.", "com.baidu.location.", "com.tencent.map.geolocation.");

        open fun has(c: String): Boolean = classes.any(c::startsWith)

        companion object {
            fun of(components: Collection<String>): Set<Sdk> = entries.filterTo(HashSet()) { sdk -> components.any(sdk::has) }
        }
    }

    /**
     * The packages of [apps] to mark, in their order. [browsers] are the ones that open any
     * website; [components] are the class names of what an app declares, read only for the ones
     * their name does not decide.
     */
    fun among(apps: List<InstalledApp>, browsers: Set<String>, components: (String) -> Collection<String>): List<String> {
        val chinese = apps.filter { !it.system && it.pkg !in browsers && (named(it.pkg) ?: local(Sdk.of(components(it.pkg)))) }
            .mapTo(LinkedHashSet()) { it.pkg }
        return apps.filter { a -> a.pkg in chinese && a.shared.all { it.pkg in chinese } }.map { it.pkg }
    }

    private fun local(sdks: Set<Sdk>) = sdks.size >= 2 && sdks.any { it.local }

    /** What the package's name alone says; null when it says nothing. */
    fun named(pkg: String): Boolean? {
        var end = pkg.length
        while (end > 0) {
            val known = names[pkg.substring(0, end)]
            if (known != null) return known && pkg.substring(end).split('.').none { it.lowercase() in ABROAD }
            end = pkg.lastIndexOf('.', end - 1)
        }
        return null
    }

    private val ABROAD = setOf("intl", "international", "global", "overseas", "oversea", "i18n")

    /** Whole leading parts of a package's name, and whether it is an app for mainland China. The
     * packages are the apps' public ones, collected for this list. */
    private val names: Map<String, Boolean> = buildMap {
        fun put(chinese: Boolean, text: String) = text.split(Regex("\\s+")).filter { it.isNotEmpty() }.forEach { put(it, chinese) }
        put(
            true,
            """
            cn
            com.tencent com.qq com.tencentmusic
            com.alibaba com.taobao com.tmall com.eg.android.AlipayGphone com.alipay com.antfortune com.mybank com.aliyun com.alicloud
            com.autonavi com.amap com.cainiao com.youku me.ele com.wudaokou com.shuqi com.umeng com.wandoujia
            com.baidu com.duxiaoman com.netease com.youdao com.kaola com.sina com.weibo com.weico com.weico.international com.sohu com.sogou com.ifeng
            com.ss.android com.bytedance com.dragon.read com.lemon.lv com.larus.nova com.xs.fm com.phoenix.read
            com.smile.gifmaker com.kuaishou tv.danmaku com.bilibili com.xingin com.zhihu com.douban com.coolapk com.hupu
            com.sankuai com.meituan com.dianping com.jingdong com.jd com.xunmeng com.achievo.vipshop com.suning com.gome com.smzdm com.shizhuang com.mogujie
            com.qiyi com.iqiyi com.hunantv com.mgtv com.pplive com.letv com.cctv com.duowan com.huya air.tv.douyu
            com.ximalaya com.kugou com.changba fm.qingting com.xunlei com.qidian com.zhangyue com.chaozh com.duokan com.luojilab
            com.sdu.didi com.didapinche com.jingyao.easybike com.Qunar com.qunar ctrip.android com.tongcheng com.tuniu com.mfw.roadbook com.MobileTicket com.umetrip
            com.wuba com.anjuke com.ganji com.homelink com.lianjia com.cubic.autohome com.yiche com.tmri
            com.hpbr com.zhaopin com.job.android com.lietou com.immomo com.p1.mobile.putong com.gotokeep com.xiachufang com.lingan com.babytree com.codoon
            com.moji.mjweather com.nowcasting com.mt.mtxx com.meitu com.iflytek com.chaoxing com.fenbi com.zuoyebang com.jiongji com.baicizhan
            com.moonshot com.deepseek com.miHoYo com.mihoyo com.hypergryph com.happyelements com.taptap
            com.qihoo com.qihoo360 com.ijinshan com.snda.wifilocating com.kuaidi100 com.tianyancha com.hicorenational com.bokecc com.jifen.qukan
            com.unionpay com.icbc com.chinamworld com.android.bankabc com.bankcomm cmb.pb com.ecitic com.cebbank com.cmbc.cc com.cib.cibmb com.cgbchina com.pingan com.paic com.yitong.mbank
            com.ct.client com.chinatelecom com.sinovatech.unicom com.greenpoint.android.mc10086 com.chinamobile com.cmcc com.sgcc com.csg.palmhall com.sf.activity
            com.eastmoney com.hexin.plat com.xueqiu
            com.lucky.luckyclient com.mcdonalds.gma.cn com.starbucks.cn com.yek.android.kfc
            com.xiaomi com.miui com.mi com.mipay com.huawei com.hihonor com.vmall com.oppo com.heytap com.coloros com.oplus com.nearme com.vivo com.bbk com.iqoo com.meizu
            """,
        )
        // The Chinese companies' own apps for abroad, and foreign ones that may carry Chinese SDKs.
        put(
            false,
            """
            com.tencent.ig com.tencent.iglite com.tencent.ibg com.tencent.mobileqqi com.tencent.qqlivei18n
            com.alibaba.aliexpresshd com.lazada com.einnovation com.zzkko com.larksuite com.didiglobal ctrip.english
            com.ss.android.ugc.trill com.zhiliaoapp com.lemon.lvoverseas com.bstar com.miHoYo.GenshinImpact com.miHoYo.bh3global com.miHoYo.bh3oversea com.HoYoverse
            hk mo tw jp kr
            android com.android com.google com.microsoft com.skype com.facebook com.instagram com.whatsapp com.twitter
            org.telegram org.thunderdog org.mozilla com.openai com.anthropic com.apple com.amazon com.netflix com.spotify com.discord com.reddit com.linkedin com.paypal com.adobe
            com.samsung com.sec com.sony com.valvesoftware com.airbnb com.booking com.agoda com.expedia com.tripadvisor com.ubercab com.nike com.adidas com.ikea com.marriott com.hilton
            """,
        )
    }
}
