package dev.rivulet.app.model

import android.content.Context
import dev.rivulet.app.system.NsdFinder
import dev.rivulet.embed.Nearby
import dev.rivulet.embed.NearbyListener
import dev.rivulet.embed.OpenedShare
import dev.rivulet.embed.SealedShare
import dev.rivulet.embed.shareOpen
import dev.rivulet.embed.shareSeal

/** Handing configurations to someone, by the embedded kernel; the sample and the tests stand in
 * for it. */
interface Sharing {
    /** Seals a configuration under a new passphrase; blocking. */
    fun seal(name: String, text: String): SealedShare

    /** Opens a sealed one, throwing a `ShareException`; blocking. */
    fun open(text: String, passphrase: String): OpenedShare

    /** This phone on the local network as [name], until ended. [happened] gets each event as
     * `rivulet share nearby` prints it, on a thread of the kernel's. */
    fun nearby(name: String, happened: (String) -> Unit): NearbyLink

    companion object {
        /** A text with this in it has a sealed configuration. */
        const val MARK = "rivulet-share:"
    }
}

interface NearbyLink {
    /** One command, as `rivulet share nearby` reads it. */
    fun command(json: String)

    /** The permission for the local network may have changed. */
    fun recheck()

    /** Leaves the network at once; nothing happens afterwards. */
    fun end()
}

class EmbeddedSharing(
    private val context: Context,
    /** Whether the system lets the app reach the local network. */
    private val allowed: () -> Boolean,
) : Sharing {
    override fun seal(name: String, text: String) = shareSeal(name, text)

    override fun open(text: String, passphrase: String) = shareOpen(text, passphrase)

    override fun nearby(name: String, happened: (String) -> Unit): NearbyLink {
        lateinit var nearby: Nearby
        val finder = NsdFinder(context, allowed, object : NsdFinder.Finds {
            override fun saw(instance: String, addresses: List<String>, port: Int, txt: Map<String, String>) = nearby.saw(instance, addresses, port.toUShort(), txt)

            override fun lost(instance: String) = nearby.lost(instance)

            override fun trouble(why: String?) = nearby.trouble(why)
        })
        val listener = object : NearbyListener {
            override fun happened(eventJson: String) = happened(eventJson)
        }
        // It calls the finder only once told what to do.
        nearby = Nearby(name, listener, finder)
        return object : NearbyLink {
            override fun command(json: String) {
                nearby.command(json)
            }

            override fun recheck() = finder.recheck()

            override fun end() {
                finder.end()
                nearby.end()
                nearby.close()
            }
        }
    }
}
