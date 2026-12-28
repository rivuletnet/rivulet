package dev.rivulet.app.sample

import dev.rivulet.app.model.NearbyLink
import dev.rivulet.app.model.Sharing
import dev.rivulet.embed.OpenedShare
import dev.rivulet.embed.SealedShare
import dev.rivulet.embed.ShareException

/** Sharing without the kernel: nothing is sealed, and nearby is only what [happen] says. */
class SampleSharing : Sharing {
    /** What was asked for nearby, oldest first; `end` for leaving it. */
    val commands = mutableListOf<String>()

    /** The name this phone is seen under. */
    var shownAs: String? = null
        private set
    private var happened: ((String) -> Unit)? = null

    override fun seal(name: String, text: String) = SealedShare(PASSPHRASE, "${Sharing.MARK}$name|$text.")

    override fun open(text: String, passphrase: String): OpenedShare {
        val sealed = text.substringAfter(Sharing.MARK)
        if (!sealed.endsWith('.')) throw ShareException.Incomplete("incomplete")
        if (passphrase.lowercase().filter(Char::isLetterOrDigit) != PASSPHRASE.filter(Char::isLetterOrDigit)) throw ShareException.Passphrase("passphrase")
        return OpenedShare(sealed.substringBefore('|'), sealed.substringAfter('|').dropLast(1))
    }

    override fun nearby(name: String, happened: (String) -> Unit): NearbyLink {
        shownAs = name
        this.happened = happened
        return object : NearbyLink {
            override fun command(json: String) {
                commands += json
            }

            override fun recheck() {}

            override fun end() {
                commands += "end"
            }
        }
    }

    fun happen(event: String) {
        happened?.invoke(event)
    }

    companion object {
        const val PASSPHRASE = "k7mp-3xqd-9rwt"
    }
}
