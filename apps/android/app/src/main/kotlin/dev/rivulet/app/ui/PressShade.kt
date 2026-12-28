package dev.rivulet.app.ui

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.tween
import androidx.compose.foundation.IndicationNodeFactory
import androidx.compose.foundation.interaction.FocusInteraction
import androidx.compose.foundation.interaction.HoverInteraction
import androidx.compose.foundation.interaction.Interaction
import androidx.compose.foundation.interaction.InteractionSource
import androidx.compose.foundation.interaction.PressInteraction
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.drawscope.ContentDrawScope
import androidx.compose.ui.node.CompositionLocalConsumerModifierNode
import androidx.compose.ui.node.DelegatableNode
import androidx.compose.ui.node.DrawModifierNode
import androidx.compose.ui.node.currentValueOf
import kotlinx.coroutines.launch

/**
 * What can be tapped darkens evenly under the finger, at once, and clears a little slower. A
 * keyboard's focus and a pointer over it keep a trace of the same shade.
 */
internal object PressShade : IndicationNodeFactory {
    override fun create(interactionSource: InteractionSource): DelegatableNode = Shade(interactionSource)
    override fun equals(other: Any?) = other === this
    override fun hashCode() = 1

    private class Shade(private val source: InteractionSource) : Modifier.Node(), DrawModifierNode, CompositionLocalConsumerModifierNode {
        private val alpha = Animatable(0f, 0.001f)

        override fun onAttach() {
            coroutineScope.launch {
                val held = mutableSetOf<Interaction>()
                source.interactions.collect { now ->
                    when (now) {
                        is PressInteraction.Release -> held -= now.press
                        is PressInteraction.Cancel -> held -= now.press
                        is FocusInteraction.Unfocus -> held -= now.focus
                        is HoverInteraction.Exit -> held -= now.enter
                        is PressInteraction.Press, is FocusInteraction.Focus, is HoverInteraction.Enter -> held += now
                    }
                    val to = when {
                        held.any { it is PressInteraction.Press } -> 0.075f
                        held.any { it is FocusInteraction.Focus } -> 0.09f
                        held.isNotEmpty() -> 0.03f
                        else -> 0f
                    }
                    launch {
                        // A quick tap still shows: the shade comes up before it clears.
                        if (to < alpha.value || to < alpha.targetValue) alpha.animateTo(alpha.targetValue, tween(50))
                        alpha.animateTo(to, tween(if (to > alpha.value) 50 else 180))
                    }
                }
            }
        }

        override fun ContentDrawScope.draw() {
            drawContent()
            if (alpha.value > 0f) drawRect(currentValueOf(LocalPalette).t1, alpha = alpha.value)
        }
    }
}
