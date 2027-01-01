package dev.rivulet.app

import java.io.File
import javax.xml.parsers.DocumentBuilderFactory
import org.w3c.dom.Element

/** Plain JVM tests exercise the same Chinese fixtures as the Compose tests, without an
 * Android context. Use the source resources and the variant's IDs, never a second text table. */
internal class TestMessages : Messages {
    private val strings = buildMap {
        val dir = File(System.getProperty("rivulet.repo"), "apps/android/app/src/main/res/values-zh")
        val builder = DocumentBuilderFactory.newInstance().newDocumentBuilder()
        for (file in dir.listFiles().orEmpty().filter { it.extension == "xml" }) {
            val document = builder.parse(file)
            val plurals = document.getElementsByTagName("plurals")
            for (i in 0 until plurals.length) {
                val entry = plurals.item(i) as Element
                val id = R.plurals::class.java.getField(entry.getAttribute("name")).getInt(null)
                put(id, entry.getElementsByTagName("item").item(0).textContent)
            }
            val strings = document.getElementsByTagName("string")
            for (i in 0 until strings.length) {
                val entry = strings.item(i) as Element
                val id = R.string::class.java.getField(entry.getAttribute("name")).getInt(null)
                put(id, entry.textContent.removeSurrounding("\"").replace("\\n", "\n"))
            }
        }
    }

    override fun get(id: Int) = strings.getValue(id)
    override fun plural(id: Int, count: Int) = String.format(java.util.Locale.CHINA, strings.getValue(id), count)
}
