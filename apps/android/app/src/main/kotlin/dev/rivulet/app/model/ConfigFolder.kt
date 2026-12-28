package dev.rivulet.app.model

import java.io.File

/** Files kept beside a configuration, which is where the kernel reads them. */
interface ConfigFolder {
    /** Keeps [bytes] beside the configuration [base] under [name], or one like it that is not taken,
     * and says which; blocking. */
    fun keep(base: String, name: String, bytes: ByteArray): String

    fun drop(base: String, name: String)

    /** The files themselves. */
    object Files : ConfigFolder {
        override fun keep(base: String, name: String, bytes: ByteArray): String {
            val folder = folder(base).apply { mkdirs() }
            val whole = name.replace(Regex("[/\\\\\\p{Cntrl}]"), "_").trimStart('.').ifEmpty { "rule-set" }
            val (stem, extension) = whole.substringBeforeLast('.') to whole.substringAfterLast('.', "").let { if (it.isEmpty()) "" else ".$it" }
            val target = generateSequence(1) { it + 1 }.map { File(folder, if (it == 1) whole else "$stem-$it$extension") }.first { !it.exists() }
            target.writeBytes(bytes)
            return target.name
        }

        override fun drop(base: String, name: String) {
            File(folder(base), File(name).name).delete()
        }

        private fun folder(base: String) = File(requireNotNull(File(base).parentFile), RULE_SETS)
    }

    companion object {
        const val RULE_SETS = "rule-sets"
    }
}
