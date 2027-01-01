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
            val strings = builder.parse(file).getElementsByTagName("string")
            for (i in 0 until strings.length) {
                val entry = strings.item(i) as Element
                val id = R.string::class.java.getField(entry.getAttribute("name")).getInt(null)
                put(id, entry.textContent.removeSurrounding("\"").replace("\\n", "\n"))
            }
        }
    }

    override fun get(id: Int) = strings.getValue(id)
}
