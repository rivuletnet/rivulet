package dev.rivulet.app

import java.io.File
import javax.xml.parsers.DocumentBuilderFactory
import org.junit.Assert.assertEquals
import org.junit.Test
import org.w3c.dom.Element

/** Check the source sets directly, before Android can hide omissions by falling back to English. */
class LocalizedResourcesTest {
    @Test
    fun translatedArgumentsAndPluralForms() {
        val english = signatures("values", setOf("one", "other"))
        for ((folder, forms) in listOf("values-zh" to setOf("other"), "values-ru" to setOf("one", "few", "many", "other"))) {
            val translated = signatures(folder, forms)
            assertEquals("$folder missing keys", emptySet<String>(), english.keys - translated.keys)
            assertEquals("$folder extra keys", emptySet<String>(), translated.keys - english.keys)
            for ((key, arguments) in english) assertEquals("$folder/$key", arguments, translated.getValue(key))
        }
    }

    private fun signatures(folder: String, forms: Set<String>): Map<String, List<String>> = buildMap {
        val dir = File(System.getProperty("rivulet.repo"), "apps/android/app/src/main/res/$folder")
        val parser = DocumentBuilderFactory.newInstance().newDocumentBuilder()
        for (file in dir.listFiles()!!.filter { it.extension == "xml" }) {
            val children = parser.parse(file).documentElement.childNodes
            for (i in 0 until children.length) {
                val entry = children.item(i) as? Element ?: continue
                if (entry.getAttribute("translatable") == "false") continue
                val key = entry.tagName + "/" + entry.getAttribute("name")
                when (entry.tagName) {
                    "string" -> put(key, arguments(entry.textContent))
                    "plurals" -> {
                        val items = entry.getElementsByTagName("item")
                        val branches = (0 until items.length).map { items.item(it) as Element }
                        assertEquals("$folder/$key", forms.sorted(), branches.map { it.getAttribute("quantity") }.sorted())
                        val expected = arguments(branches.first().textContent)
                        for (branch in branches) {
                            assertEquals("$folder/$key ${branch.getAttribute("quantity")}", expected, arguments(branch.textContent))
                        }
                        put(key, expected)
                    }
                }
            }
        }
    }

    // Keep repeated arguments, ignore literal percent signs, and allow explicit positions to move.
    private val placeholder = Regex("""%%|%(?:(\d+)\$)?([-#+ 0,(]*\d*(?:\.\d+)?[a-zA-Z])""")

    private fun arguments(text: String): List<String> {
        var implicit = 0
        return placeholder.findAll(text).filter { it.value != "%%" && it.value != "%n" }.map {
            val index = it.groupValues[1].toIntOrNull() ?: ++implicit
            "$index:${it.groupValues[2]}"
        }.sorted().toList()
    }
}
