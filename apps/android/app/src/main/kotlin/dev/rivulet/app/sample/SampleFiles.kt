package dev.rivulet.app.sample

import dev.rivulet.app.model.ConfigImport
import dev.rivulet.app.model.FirstProfile
import dev.rivulet.app.model.ImportFiles
import dev.rivulet.control.ConfigImportInput
import dev.rivulet.control.ReasonCode
import dev.rivulet.control.RivuletJson
import dev.rivulet.control.RpcError
import dev.rivulet.control.RpcException
import dev.rivulet.embed.EmbedException

/** Bringing a configuration in while the sample kernel is stopped; files are read as they are. */
class SampleFiles(private val real: ImportFiles, private val sample: SampleKernel) : ImportFiles by real {
    override fun check(name: String, text: String) = ConfigImport.Checked.Ok(name, text, vpn = true)

    override fun convert(input: ConfigImportInput): FirstProfile {
        val url = input.url
        if (url != null) {
            if ("fail" in url) throw refused("configuration download failed: connect: connection refused", ReasonCode.ImportDownload)
            return FirstProfile("{ \"managed\": { \"url\": \"$url\" } }", SampleImport.preview(input), nodesOnly = false, name = "机场B")
        }
        val text = input.text.orEmpty()
        return try {
            FirstProfile(text, SampleImport.preview(input), nodesOnly = false)
        } catch (e: RpcException) {
            val nodes = SampleImport.nodes(text).nodes.ifEmpty { throw refused(e.error.message, ReasonCode.ImportInvalidContent) }
            val p = SampleImport.preview(ConfigImportInput(url = "https://sub.example.com"))
            FirstProfile(text, p.copy(fragment = p.fragment.copy(nodes = nodes, groups = emptyList(), rules = emptyList())), nodesOnly = true)
        }
    }

    private fun refused(message: String, why: ReasonCode) = EmbedException.Refused(
        RivuletJson.encodeToString(RpcError.serializer(), RpcError(code = -32602, message = message, params = emptyMap(), reasonCode = why)),
    )
}
