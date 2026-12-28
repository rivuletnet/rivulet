package dev.rivulet.app.vpn

import android.app.Service
import android.content.Context
import android.content.Intent
import android.os.IBinder
import dev.rivulet.app.RivuletApplication

/**
 * Brings the VPN back after its process was killed. [RivuletVpnService] is sticky, but the
 * system does not restart it: the interface goes with the process, so the system unbinds from
 * the service first, finds no process behind it and detaches it, and when it then handles the
 * process's death there is nothing left to restart. Nobody binds to this service, so it is
 * restarted, later each time the process keeps dying. It runs exactly while the VPN does.
 */
class VpnKeeper : Service() {
    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        // Only the system's restart comes without an intent.
        if (intent != null || (application as RivuletApplication).side.vpn.resume()) return START_STICKY
        stopSelf()
        return START_NOT_STICKY
    }

    companion object {
        fun start(context: Context) {
            context.startService(Intent(context, VpnKeeper::class.java))
        }

        fun stop(context: Context) {
            context.stopService(Intent(context, VpnKeeper::class.java))
        }
    }
}
