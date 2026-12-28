package dev.rivulet.app.sample

import dev.rivulet.app.logic.ConfigText
import dev.rivulet.app.logic.Phrase
import dev.rivulet.control.ConfigImportFormat
import dev.rivulet.control.ConfigImportFragment
import dev.rivulet.control.ConfigImportGeoRule
import dev.rivulet.control.ConfigImportInput
import dev.rivulet.control.ConfigImportItem
import dev.rivulet.control.ConfigImportPreview
import dev.rivulet.control.ConfigImportReport
import dev.rivulet.control.ConfigImportStatus
import dev.rivulet.control.ErrorCode
import dev.rivulet.control.ReasonCode
import dev.rivulet.control.RpcError
import dev.rivulet.control.RpcException
import dev.rivulet.control.Skip
import dev.rivulet.control.SkipReason
import dev.rivulet.control.SubscriptionImport
import dev.rivulet.control.array
import dev.rivulet.control.get
import dev.rivulet.control.json
import dev.rivulet.control.string
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonPrimitive

/** What the sample kernel answers to importing: a Clash profile with a few items it skips, a
 * list of share links, and the other configurations' text. */
object SampleImport {
    private val shareLink = Regex("""^[a-z0-9+]+://\S+$""")

    /** `config.import`: an address or Clash YAML is the provider's profile; JSON is Rivulet's
     * own; share links are not a configuration. */
    fun preview(input: ConfigImportInput): ConfigImportPreview {
        val text = input.text
        if (text != null) {
            val lines = text.split(Regex("""\s+""")).filter { it.isNotEmpty() }
            if (lines.isNotEmpty() && lines.all { shareLink.matches(it) }) {
                throw invalid("not a configuration: share links")
            }
            if (text.trimStart().startsWith("{")) return rivulet(text)
            if (!text.contains("proxies:")) throw invalid("content is not a Clash, sing-box, Surge or Rivulet configuration")
        }
        return clash
    }

    private fun invalid(message: String) =
        RpcException(RpcError(code = ErrorCode.INVALID_CONFIG, message = message, params = emptyMap(), reasonCode = ReasonCode.ImportInvalidContent))

    /** `subscription.parse`: share links, one node each (separated by lines or spaces); vmess is
     * skipped. */
    fun nodes(text: String): SubscriptionImport {
        val links = text.split(Regex("""\s+""")).filter { shareLink.matches(it) }
        val nodes = mutableListOf<JsonElement>()
        val skipped = mutableListOf<Skip>()
        links.forEachIndexed { i, link ->
            val scheme = link.substringBefore("://")
            val name = link.substringAfterLast('#', "node-${i + 1}")
            if (scheme == "vmess") {
                skipped += Skip(code = ReasonCode.SubscriptionUnsupportedType, example = link.take(24) + "…", index = i + 1L, params = emptyMap(), reason = SkipReason.UnsupportedType)
            } else {
                nodes += json("name" to name, "type" to if (scheme == "ss") "shadowsocks" else scheme, "server" to "${name.lowercase()}.example.net", "port" to 443)
            }
        }
        return SubscriptionImport(nodes = nodes, skipped = skipped)
    }

    /** `profile.read`. */
    fun profileText(name: String): String = when (name) {
        "机场A" -> "{\n  \"managed\": { \"url\": \"https://sub.example.com/clash?token=8f2c1d\" }\n}\n"
        else -> """
            {
              // $name
              "nodes": [
                { "name": "hk-naive", "type": "naive", "server": "hk.example.net", "port": 443 },
                { "name": "jp-naive", "type": "naive", "server": "jp.example.net", "port": 443 }
              ],
              "groups": [{ "name": "proxy", "members": ["hk-naive", "jp-naive"] }],
              "rules": [
                { "name": "private addresses", "ip_is_private": true, "to": "direct" },
                { "name": "example sites", "domain_suffix": ["example.com"], "to": "proxy" }
              ],
              "final": "proxy",
            }
        """.trimIndent() + "\n"
    }

    private fun rivulet(text: String): ConfigImportPreview {
        val c = ConfigText.parse(text) ?: throw RpcException(ErrorCode.INVALID_CONFIG, "line 1: expected a JSON object")
        return ConfigImportPreview(
            format = ConfigImportFormat.Rivulet,
            fragment = ConfigImportFragment(
                dns = c["dns"], final = c["final"].string ?: "direct", groups = c["groups"].array.orEmpty(), nodes = c["nodes"].array.orEmpty(),
                ruleSets = c["rule_sets"].array.orEmpty(), rules = c["rules"].array.orEmpty(), subscriptions = c["subscriptions"].array.orEmpty(),
            ),
            report = ConfigImportReport(geoRules = emptyList(), items = emptyList()),
        )
    }

    val clash: ConfigImportPreview by lazy {
        val nodes = listOf("香港 01", "香港 02", "日本 01", "日本 02", "美国 01", "新加坡 01", "台湾 01").map {
            json("name" to it, "type" to "shadowsocks", "server" to "${it.hashCode().toUInt()}.example.net", "port" to 8388, "method" to "2022-blake3-aes-128-gcm", "password" to "…")
        }
        val names = nodes.map { it["name"].string!! }
        ConfigImportPreview(
            format = ConfigImportFormat.Clash,
            fragment = ConfigImportFragment(
                final = Phrase.pickGroup,
                groups = listOf(
                    json("name" to Phrase.pickGroup, "members" to listOf(Phrase.autoGroup) + names),
                    json("name" to Phrase.autoGroup, "type" to "url_test", "members" to names),
                    json("name" to "流媒体", "members" to listOf(Phrase.pickGroup) + names.filter { "香港" in it || "台湾" in it }),
                ),
                nodes = nodes,
                ruleSets = emptyList(),
                rules = (1..24).map { json("name" to "rule $it", "domain_suffix" to listOf("site$it.example"), "to" to if (it % 3 == 0) "direct" else Phrase.pickGroup) },
                subscriptions = emptyList(),
            ),
            report = ConfigImportReport(
                geoRules = listOf(
                    ConfigImportGeoRule(
                        code = ReasonCode.ImportGeoUnavailable, location = "/rules/26", params = emptyMap(), policy = "DIRECT",
                        reason = "the source's region cannot be matched", rule = "SRC-GEOIP,CN",
                    ),
                ),
                items = listOf(
                    ConfigImportItem(
                        code = ReasonCode.SubscriptionUnsupportedType, kind = "node", location = "/proxies/7", name = "香港 09", params = mapOf("protocol" to JsonPrimitive("ssr")),
                        reason = "unsupported protocol ssr", status = ConfigImportStatus.Skipped,
                    ),
                    ConfigImportItem(
                        code = ReasonCode.ImportUnsupported, kind = "rule", location = "/rules/25", params = emptyMap(),
                        reason = "unsupported rule", status = ConfigImportStatus.Skipped,
                    ),
                    ConfigImportItem(
                        code = ReasonCode.ImportGeoUnavailable, kind = "rule", location = "/rules/26", params = emptyMap(),
                        reason = "the source's region cannot be matched", status = ConfigImportStatus.Skipped,
                    ),
                    ConfigImportItem(kind = "node", location = "/proxies/0", reason = "converted", status = ConfigImportStatus.Converted),
                ),
            ),
        )
    }
}
