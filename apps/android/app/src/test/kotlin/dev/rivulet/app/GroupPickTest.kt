package dev.rivulet.app

import dev.rivulet.app.logic.GroupFilter
import dev.rivulet.app.logic.GroupPick
import dev.rivulet.app.logic.GroupRow
import dev.rivulet.app.logic.GroupRows
import dev.rivulet.app.logic.NamePattern
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonObject
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.jsonObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Test

/** The Apple apps' `LogicTests` for picking a group's members, case for case. */
class GroupPickTest {
    @Test
    fun groupFiltersAsTheKernel() {
        val names = listOf("香港 01", "HK 02", "日本 01", "剩余流量 10G")
        assertEquals(listOf("香港 01", "HK 02"), GroupFilter.passing(names, "香港|HK", ""))
        assertEquals(listOf("香港 01", "HK 02", "日本 01"), GroupFilter.passing(names, "", "剩余"))
        assertNull(GroupFilter.passing(names, "(", ""))
    }

    private fun nodes(source: String) = mapOf("a" to listOf("HK-1", "US (1)", "JP"), "b" to listOf("SG"))[source].orEmpty()

    private fun shown(group: GroupRows) = group.rows.map { if (it is GroupRow.Source) it.name + "/" else (it as GroupRow.Member).name }

    private fun taken(group: GroupRows, name: String) = group.included(::nodes).filterKeys { key -> group.sources.any { it.key == key && it.name == name } }.values.flatten()

    private fun assertGroup(expected: String, group: GroupRows) = assertEquals(json(expected), JsonObject(group.value))

    /** As the kernel writes a group when a provider's configuration becomes the user's own. */
    @Test
    fun subscriptionsAmongMembersAreEditedInPlace() {
        var group = GroupRows(json("""{"members":["auto",{"subscription":"a","sort":"name"},"direct"]}"""))
        assertEquals(listOf("auto", "a/", "direct"), shown(group))
        // One node out, by its name as the kernel would write it.
        group = group.nodes(listOf("US (1)"), "a", false, ::nodes)
        assertEquals("""^(?:US \(1\))$""", group.sources.single().exclude)
        assertEquals(listOf("HK-1", "JP"), taken(group, "a"))
        // Dragged to the top, with what else it says.
        group = group.move(1, 0).members(listOf("new"), true)
        assertGroup("""{"members":[{"subscription":"a","sort":"name","exclude":"^(?:US \\(1\\))$"},"auto","direct","new"]}""", group)
        // Another has its own place and filter; without them only names are left.
        group = group.nodes(listOf("SG"), "b", true, ::nodes)
        assertEquals(listOf("a/", "auto", "direct", "new", "b/"), shown(group))
        assertEquals("", group.sources.last().exclude)
        assertGroup("""{"members":["auto","direct","new"]}""", group.sources.fold(group) { g, s -> g.remove(s) })
        assertEquals(listOf("US-1", "JP"), NamePattern.parse("""^(?:US\-1|JP)$""").names)
    }

    /** Where the provider's order is not that of its nodes, a subscription stands in runs. */
    @Test
    fun oneSubscriptionInSeveralPlacesKeepsThem() {
        var group = GroupRows(json("""{"members":[{"include":"^(?:JP)$","subscription":"a"},"auto",{"include":"^(?:HK\\-1|US \\(1\\))$","subscription":"a"}]}"""))
        assertEquals(listOf("a/", "auto", "a/"), shown(group))
        assertEquals(3, group.rows.map { it.key }.toSet().size)
        assertEquals(listOf(listOf("JP"), listOf("HK-1", "US (1)")), group.included(::nodes).values.toList())
        // One moved past the other is the one that moved.
        assertEquals(listOf("^(?:HK\\-1|US \\(1\\))$", "^(?:JP)$"), group.move(2, 0).sources.map { it.include })
        assertEquals(listOf("^(?:HK\\-1|US \\(1\\))$"), group.remove(group.sources[0]).sources.map { it.include })
        // Another filter for one leaves the other.
        assertEquals(listOf("^(?:JP)$", "HK"), group.filter(group.sources[1], "HK", "").sources.map { it.include })
        // Each node goes where it is, and comes back with the last ones.
        group = group.nodes(listOf("JP", "HK-1"), "a", false, ::nodes)
        assertGroup("""{"members":["auto",{"include":"^(?:US \\(1\\))$","subscription":"a"}]}""", group)
        group = group.nodes(listOf("JP"), "a", true, ::nodes)
        assertEquals(listOf("US (1)", "JP"), taken(group, "a"))
        assertEquals(2, group.rows.size)
        // What an earlier place gives is not counted again.
        val rest = GroupRows(json("""{"members":[{"include":"JP","subscription":"a"},{"sort":"name","subscription":"a"}]}"""))
        assertEquals(listOf(listOf("JP"), listOf("HK-1", "US (1)")), rest.included(::nodes).values.toList())
        assertGroup("""{"members":[{"include":"HK","subscription":"a"}]}""", rest.narrow("a", "HK"))
    }

    /** A filter stays with its member when the order changes. */
    @Test
    fun subscriptionFiltersStayWithTheirMembers() {
        var group = GroupRows(json("""{"members":["direct",{"subscription":"a","include":"^HK|SG"},{"subscription":"b","include":"^HK|SG"}]}"""))
        assertEquals(listOf("direct", "a/", "b/"), shown(group))
        group = group.filter(group.sources[0], "HK|SG", "JP").members(listOf("auto"), true)
        assertGroup("""{"members":["direct",{"exclude":"JP","include":"HK|SG","subscription":"a"},{"include":"^HK|SG","subscription":"b"},"auto"]}""", group)
        group = group.move(3, 1).move(3, 2)
        assertGroup("""{"members":["direct","auto",{"include":"^HK|SG","subscription":"b"},{"exclude":"JP","include":"HK|SG","subscription":"a"}]}""", group)
        group = group.move(2, 1)
        assertGroup("""{"members":["direct",{"include":"^HK|SG","subscription":"b"},"auto",{"exclude":"JP","include":"HK|SG","subscription":"a"}]}""", group)
        group = group.filter(group.sources[0], "", "")
        assertEquals("HK|SG", group.sources[1].include)
        group = GroupRows(group.value + ("default" to JsonPrimitive("a/HK-1"))).let { it.remove(it.sources[1]) }
        assertGroup("""{"members":["direct",{"subscription":"b"},"auto"]}""", group)
    }

    /** Adding and removing a subscription where a group has others among its members. */
    @Test
    fun subscriptionsAmongMembersComeAndGo() {
        val group = GroupRows(json("""{"name":"g","members":["x",{"subscription":"a"}]}"""))
        val both = group.join("b")
        assertGroup("""{"name":"g","members":["x",{"subscription":"a"},{"subscription":"b"}]}""", both)
        assertGroup("""{"name":"g","members":["x",{"subscription":"a"}]}""", GroupRows(json("""{"name":"g","members":["x"]}""")).join("a"))
        assertEquals(group.value, both.leave("b").value)
        assertGroup("""{"name":"g"}""", GroupRows(json("""{"name":"g","members":[{"subscription":"a"}]}""")).leave("a"))
        assertGroup("""{"name":"g","members":["x"]}""", GroupRows(json("""{"name":"g","members":[{"subscription":"a","include":"JP"},"x",{"subscription":"a"}]}""")).leave("a"))
    }

    private fun json(text: String) = Json.parseToJsonElement(text).jsonObject

    @Test
    fun namePatternsKeepPickedNames() {
        val p = NamePattern(custom = "香港|HK", names = listOf("a.b (1)", "c|d"))
        assertEquals(p, NamePattern.parse(p.pattern))
        assertEquals(NamePattern(custom = "香港"), NamePattern.parse("香港"))
        assertEquals(NamePattern(names = listOf("x")), NamePattern.parse("^(?:x)$"))
        assertEquals(listOf("a.b (1)", "c|d", "香港 1"), GroupFilter.passing(listOf("a.b (1)", "axb (1)", "c|d", "香港 1"), p.pattern, ""))
    }

    private fun pick(vararg sources: String, include: String = "", exclude: String = "", nodes: (String) -> List<String>) =
        GroupPick(sources.toList(), NamePattern.parse(include), NamePattern.parse(exclude), nodes)

    @Test
    fun filteredBatchKeepsOtherPicksAndSubscriptionRules() {
        val all = (0 until 1000).map { (if (it % 10 == 0) "HK " else "Other ") + it }
        val visible = all.filter { it.startsWith("HK") }
        val some = pick { all }.setting(visible, "east", true)
        assertEquals(visible, some.passing("east"))
        val removed = some.setting(listOf("Other 1"), "east", true).setting(visible, "east", false)
        assertEquals(listOf("Other 1"), removed.passing("east"))
        val full = removed.setting(all, "east", true)
        assertTrue(full.include.isEmpty && full.exclude.isEmpty)
        assertTrue(full.setting(all, "east", false).sources.isEmpty())

        val shared = pick("east", "west", include = """^(?:HK \d+)$""", exclude = "JP") { listOf("HK 1", "$it A", "JP") }
        val other = shared.setting(listOf("east A"), "east", true)
        assertEquals(listOf("HK 1"), other.passing("west"))
        assertEquals("""^(?:HK \d+)$""", other.include.custom)
        assertTrue(assertThrows(GroupPick.Refused::class.java) { other.setting(listOf("HK 1"), "east", false) }.sharedName)
        assertFalse(assertThrows(GroupPick.Refused::class.java) { shared.setting(listOf("JP"), "east", true) }.sharedName)
    }
}
