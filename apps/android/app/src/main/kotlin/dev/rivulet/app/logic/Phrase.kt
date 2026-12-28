package dev.rivulet.app.logic

import dev.rivulet.control.TextTable

/**
 * The text table's phrases by family and key (apps/text.toml, apps/text.toml): a word the
 * table has is read from it, never written again here. The key when the table lacks it.
 */
object Phrase {
    /** A record past what is kept. */
    val expired: String get() = TextTable.conclusionEnd.getValue("expired")

    fun word(key: String): String = TextTable.word[key] ?: key

    /** What an inference says is wrong, by the kernel's word for it. */
    fun state(raw: String): String = TextTable.word["insight_state.$raw"] ?: raw

    fun reason(key: String): String = TextTable.reason[key] ?: key

    fun stage(key: String): String = TextTable.stage[key] ?: key

    fun kind(key: String): String = TextTable.objectKind[key] ?: key

    fun conclusion(key: String): String = TextTable.conclusion[key] ?: key

    fun button(key: String): String = TextTable.button[key] ?: key

    /** The app's own messages, filled: `「测试」已在使用`. */
    fun message(key: String, vararg args: Pair<String, String>): String = TextTable.fill(TextTable.message[key] ?: key, args.toMap())

    /** A phrase without its values: the parts that need them left out. */
    fun bare(phrase: String): String = TextTable.fill(phrase, emptyMap())

    /** The part of [phrase] that holds `{name}`, filled with [value]: `新增 3` of a
     * subscription's update. */
    fun part(phrase: String?, name: String, value: String): String {
        val part = phrase?.split(" · ")?.firstOrNull { "{$name}" in it } ?: return value
        return TextTable.fill(part, mapOf(name to value))
    }


    /** Traffic, as a title. */
    val traffic: String get() = bare(TextTable.event["traffic"] ?: "traffic")

    /** The modes, which name the ways too: `规则`, `全局`, `直连`. */
    val rule: String get() = word("mode.rule")
    val global: String get() = word("mode.global")
    val pickGroup: String get() = word("group_name.pick")
    val autoGroup: String get() = word("group_name.auto")
    val direct: String get() = word("mode.direct")

    val upload: String get() = word("side.upload")
    val download: String get() = word("side.download")

    /** A latency test. */
    val test: String get() = word("group_switch_reason.probe")
    val timeout: String get() = word("io_kind.timed out")
}
