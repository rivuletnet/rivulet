package dev.rivulet.app

import dev.rivulet.app.logic.RuleLayout
import dev.rivulet.app.logic.RuleLayout.Line
import dev.rivulet.app.logic.RuleLayout.Place
import dev.rivulet.app.logic.RuleLayout.Seam
import dev.rivulet.app.logic.RuleNoting.Side
import dev.rivulet.app.model.discardAndLeave
import dev.rivulet.app.model.discardNote
import dev.rivulet.app.model.leave
import dev.rivulet.app.model.move
import dev.rivulet.app.model.notable
import dev.rivulet.app.model.notableOver
import dev.rivulet.app.model.note
import dev.rivulet.app.model.noteOver
import dev.rivulet.app.model.pack
import dev.rivulet.app.model.saveNote
import dev.rivulet.app.model.stay
import dev.rivulet.app.model.unpack
import dev.rivulet.app.model.unsaved
import dev.rivulet.app.model.write
import dev.rivulet.control.Methods
import dev.rivulet.control.RuleBlock
import dev.rivulet.control.WritePatch
import dev.rivulet.control.call
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** What is written around rules (the macOS App's `RuleNotesTests`): where a dragged one lands,
 * that lines stay the same lines, and that a comment is changed only when it is saved. */
class RuleNotesTest {
    /** Rules 0 and 1 under a title, 2 and 3 after a space, 4 with a line below it. */
    private val layout = RuleLayout(
        5, listOf(RuleBlock(above = "一", first = 0), RuleBlock(first = 2, spaced = true), RuleBlock(above = "三", below = "完", first = 4, spaced = true)), emptyList(),
    )

    /** Only what a pair of backticks is around is code; every other mark stays as it was written. */
    @Test
    fun whatBackticksAreAroundIsCode() {
        for ((text, parts) in listOf(
            "`rivulet mode direct`：全部直连" to listOf("<rivulet mode direct>", "：全部直连"),
            "先 `a` 再 `b`" to listOf("先 ", "<a>", " 再 ", "<b>"),
            "只有一个 ` 的" to listOf("只有一个 ` 的"), "`a` 和 `" to listOf("<a>", " 和 `"),
            "**粗** [链接](x) ``" to listOf("**粗** [链接](x) ``"), "```sh" to listOf("```sh"), "" to emptyList(),
        )) assertEquals(parts, RuleLayout.words(text).map { if (it.code) "<${it.text}>" else it.text })
    }

    @Test
    fun aDropBetweenTwoBlocksJoinsTheOneItIsNextTo() {
        // title 0 1 space 2 3 space+title 4 below
        assertEquals(9, layout.lines.size)
        assertEquals("the last of its own block", Place(1, true), layout.place(0, 3))
        assertEquals("the first of the next", Place(1, false), layout.place(0, 4))
        assertEquals(Place(2, true), layout.place(4, 3))
        assertEquals(Place(2, false), layout.place(4, 4))
        assertEquals("over the first title is under it", Place(0, false), layout.place(2, 0))
        assertEquals(Place(0, false), layout.place(2, 1))
        assertEquals(Place(4, true), layout.place(0, 9))
    }

    @Test
    fun aDropWhereItIsIsNone() {
        assertNull(layout.place(1, 2))
        assertNull(layout.place(1, 3))
        assertEquals("over the space it changes sides", Place(1, false), layout.place(1, 4))
        assertEquals(Place(2, true), layout.place(2, 3))
        assertNull(layout.place(2, 4))
        assertNull(layout.place(2, 5))
        val bare = RuleLayout(3, emptyList(), emptyList())
        assertNull(bare.place(1, 1))
        assertNull(bare.place(1, 2))
        assertEquals(Place(2, true), bare.place(0, 3))
        assertEquals(Place(0, false), bare.place(2, 0))
    }

    /** Any other rule keeps what is above and below it. */
    /** What a move did is told from the list before and after, with what is written beside a rule. */
    @Test
    fun aMoveIsToldFromBothLists() = rulesTest("notes") {
        val was = rules.layout
        for (from in was.ids.indices) for (at in was.ids.indices) for (under in listOf(true, false)) {
            val to = RuleLayout.Place(at, under)
            val now = was.moving(from, to)
            if (now.rows == was.rows) assertNull(was.moved(now))
            else assertEquals("$from $to", now.rows, was.moved(now, was.ids[from])?.let { (i, place) -> was.moving(i, place).rows })
        }
        assertNull("one more", was.moved(RuleLayout(was.ids.size + 1, emptyList(), emptyList())))
    }

    @Test
    fun onlySomeCanStandApart() {
        fun can(rules: IntRange) = layout.parts(rules)
        assertTrue(can(0..1) && can(1..1))
        assertFalse("the title would go with the first ones only", can(0..0))
        assertTrue(can(2..2) && can(3..3) && can(2..3) && can(0..3) && can(1..2))
        assertTrue(can(4..4))
        assertFalse("a title is between them", can(3..4))
        val long = RuleLayout(4, listOf(RuleBlock(below = "完", first = 0)), emptyList())
        assertTrue(long.parts(0..1) && long.parts(0..3))
        assertFalse(long.parts(2..3) || long.parts(1..2))
    }

    @Test
    fun aCommentHalfWrittenIsAskedAbout() = rulesTest("notes") {
        rules.note(Side.Above, 2)
        assertFalse("only opened", rules.unsaved)
        rules.write("广告和统计")
        assertTrue(rules.unsaved)
        var gone = 0
        rules.leave { gone++ }
        assertTrue(gone == 0 && rules.leaving != null)
        rules.stay()
        assertEquals("广告和统计", rules.noting?.text)
        rules.leave { gone++ }
        rules.discardAndLeave()
        assertTrue(gone == 1 && !rules.unsaved && writes.isEmpty())
    }

    @Test
    fun movedTheOtherLinesStayTheSame() = rulesTest("notes") {
        val before = rules.layout.rows.map { it.id }
        val hits = rules.list.map { rules.hit(it)?.hits }
        // The first under 广告 becomes the last of the block above it.
        rules.move(2, Place(2, true))
        settle()
        assertEquals(Line.Rule(2), rules.layout.lines[3])
        assertEquals(Line.Between(Seam(3, spaced = true, above = "广告")), rules.layout.lines[4])
        assertEquals(before.toSet(), rules.layout.rows.map { it.id }.toSet())
        assertEquals("the counts stay with their rules", hits, rules.list.map { rules.hit(it)?.hits })
        undo()
        assertEquals(before, rules.layout.rows.map { it.id })
    }

    /** The list shows a dropped rule where it lies before the kernel has said so, and as it says. */
    @Test
    fun aMoveIsShownAsTheKernelSaysItLater() = rulesTest("notes") {
        for (from in rules.list.indices) for (offset in 0..rules.layout.rows.size) {
            val to = rules.layout.place(from, offset) ?: continue
            val shown = rules.layout.moving(from, to)
            rules.move(from, to)
            settle()
            assertEquals("$from to $to", shown.lines, rules.layout.lines)
            undo()
        }
    }

    /** Of two under a title the lower is put first: the title stays above both, though the kernel
     * takes one above a single rule for that rule's own. */
    @Test
    fun aTitleStaysAboveTheFirst() = rulesTest("notes") {
        assertTrue(rules.layout.titled(3, Place(2, false)) && rules.layout.titled(2, Place(6, false)).not())
        assertFalse("behind it no title is in the way", rules.layout.titled(2, Place(2, true)))
        rules.move(3, Place(2, false))
        settle()
        assertEquals(Line.Between(Seam(2, spaced = true, above = "广告")), rules.layout.lines[3])
        assertEquals(listOf("统计", null), rules.list.slice(2..3).map { it.name })
        assertEquals(2..3, rules.layout.block(2))
    }

    @Test
    fun aTitleIsChangedOnlyWhenSaved() = rulesTest("notes") {
        rules.note(Side.Above, 2)
        assertEquals("广告", rules.noting?.text)
        rules.write("广告和统计")
        rules.discardNote()
        assertTrue(rules.noting == null && rules.layout.seam(2)?.above == "广告" && writes.isEmpty())
        rules.note(Side.Above, 2)
        rules.write("广告和统计")
        rules.saveNote()
        settle()
        assertNull(rules.noting)
        assertEquals("广告和统计", rules.layout.seam(2)?.above)
        undo()
        assertEquals("广告", rules.layout.seam(2)?.above)
        assertEquals(listOf(Methods.configWrite.name, Methods.configRollback.name), writes)
    }

    @Test
    fun emptiedItIsGoneAndTheSpaceStays() = rulesTest("notes") {
        fun say(side: Side, at: Int, text: String): String? {
            rules.note(side, at)
            rules.write(text)
            rules.saveNote()
            settle()
            assertNull(rules.noting?.error, rules.noting)
            return rules.said?.text
        }
        assertEquals("已去掉注释", say(Side.Above, 2, " \n"))
        assertEquals(Seam(2, spaced = true), rules.layout.seam(2))
        assertEquals("已加注释", say(Side.Above, 2, "又有了"))
        assertEquals("又有了", rules.layout.seam(2)?.above)
        say(Side.Below, 8, "每周看一次")
        assertEquals("每周看一次", rules.layout.seam(8)?.below)
    }

    @Test
    fun aRuleAmongOthersBeginsABlockWithATitle() = rulesTest("bare") {
        val bare = rules.layout.lines
        assertTrue(rules.notableOver(2))
        rules.noteOver(2)
        assertTrue(rules.noting?.parts == true && rules.layout.lines == bare)
        rules.write("国内")
        rules.saveNote()
        settle()
        assertEquals(Line.Between(Seam(2, spaced = true, above = "国内")), rules.layout.lines[2])
        assertEquals(bare.size + 1, rules.layout.lines.size)
        undo()
        assertEquals(bare, rules.layout.lines)
    }

    @Test
    fun aRefusedOneKeepsWhatWasWritten() = rulesTest("notes") {
        rules.note(Side.Above, 2)
        rules.write("广告和统计")
        // Someone else changes the configuration first.
        elsewhere("""[{"op":"remove_rule","section":"rules","rule":0}]""")
        rules.saveNote()
        settle()
        assertNotNull(rules.noting?.error)
        assertEquals("广告和统计", rules.noting?.text)
        assertEquals("it goes with its rules", 1, rules.noting?.at)
        rules.saveNote()
        settle()
        assertEquals("广告和统计", rules.layout.seam(1)?.above)
        assertNull(rules.noting)
    }

    @Test
    fun whatIsNotInTheFileHasNone() = rulesTest("temporary") {
        assertFalse(rules.notable(rules.list.first { it.overlay != null }.index))
    }

    /** The system took the App away with a comment half written. */
    @Test
    fun aCommentHalfWrittenComesBack() = rulesTest("notes") {
        rules.note(Side.Above, 2)
        rules.write("广告和统计")
        val kept = rules.pack()!!
        val again = another()
        again.unpack(kept)
        settle()
        assertEquals("广告和统计", again.noting?.text)
        assertEquals(2, again.noting?.at)
        assertTrue(again.unsaved)
        again.saveNote()
        settle()
        assertEquals("广告和统计", again.layout.seam(2)?.above)
    }

    @Test
    fun inOneLine() {
        assertEquals("一 二", RuleLayout.line("一\n  \n 二 "))
        assertNull(RuleLayout.line(" \n"))
    }

    private suspend fun RulesTestPage.elsewhere(patch: String) {
        val generation = kernel.call(Methods.configGet).generation
        kernel.call(Methods.configWrite, WritePatch(actor = "agent", baseGeneration = generation, patch = patch))
    }
}
