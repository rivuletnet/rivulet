package dev.rivulet.app.model

import dev.rivulet.app.vpn.KernelPaths
import dev.rivulet.app.vpn.VpnLink
import dev.rivulet.embed.tunPlan

/** What there is while the kernel is not running: read here, answered and changed by the VPN's process. */
class EmbeddedLinks(private val paths: KernelPaths, private val importer: ConfigImport, private val link: VpnLink) : OfflineLinks {
    override fun answer(method: String, params: String): String = link.answer(method, params)

    override fun names(): List<String> = importer.names()

    override fun text(name: String): String = importer.text(name)

    override fun vpn(): Boolean = runCatching { tunPlan(paths.config.path, paths.state.path) != null }.getOrDefault(true)
}
