package dev.rivulet.app.ui

import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Cloud
import androidx.compose.material.icons.outlined.Description
import androidx.compose.material.icons.outlined.Devices
import androidx.compose.material.icons.outlined.Language
import androidx.compose.material.icons.outlined.Settings
import androidx.compose.material.icons.outlined.Visibility
import androidx.compose.ui.graphics.vector.ImageVector
import dev.rivulet.app.logic.EndpointKind
import dev.rivulet.control.ProfileInfo

/**
 * What each kind of thing looks like: the same shape wherever it shows, and on every platform
 * (the Mac's sidebar). Nothing else picks a symbol for one of these; `ObjectIconsTest` watches
 * over it.
 */
internal object ObjectIcons {
    val Home: ImageVector = RivuletIcons.Waves
    val Node: ImageVector = RivuletIcons.Nodes
    val Group: ImageVector = RivuletIcons.Group
    val Rule: ImageVector = RivuletIcons.Rules
    val RuleSet: ImageVector = RivuletIcons.RuleSet
    val Subscription: ImageVector = Icons.Outlined.Cloud
    val Profile: ImageVector = Icons.Outlined.Description

    /** Several devices, and a configuration that follows another one's. */
    val Devices: ImageVector = Icons.Outlined.Devices

    /** A device that looks at this one. */
    val Looking: ImageVector = Icons.Outlined.Visibility
    val Insight: ImageVector = RivuletIcons.Insight
    val Log: ImageVector = RivuletIcons.Log
    val Tailscale: ImageVector = RivuletIcons.Tailscale
    val WireGuard: ImageVector = RivuletIcons.WireGuard

    /** Endpoints of any type together. */
    val Endpoint: ImageVector = Tailscale
    val Dns: ImageVector = RivuletIcons.Dns

    /** A site, and the device of a tailnet that is the way out to them. */
    val Site: ImageVector = Icons.Outlined.Language
    val Settings: ImageVector = Icons.Outlined.Settings
    val Diagnose: ImageVector = RivuletIcons.Diagnose
    val LocalProxy: ImageVector = RivuletIcons.LocalProxy

    /** An endpoint by its type. */
    fun endpoint(type: String): ImageVector = when (type) {
        EndpointKind.TAILSCALE -> Tailscale
        EndpointKind.WIREGUARD -> WireGuard
        else -> UnknownNetwork
    }

    /** A configuration by where it comes from; none before it is known. */
    fun profile(p: ProfileInfo?): ImageVector = when {
        p?.follows != null -> Devices
        p?.source != null -> Subscription
        else -> Profile
    }
}
