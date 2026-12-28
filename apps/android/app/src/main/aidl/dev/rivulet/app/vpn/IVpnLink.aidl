package dev.rivulet.app.vpn;

import android.os.ParcelFileDescriptor;
import dev.rivulet.app.vpn.IVpnWatcher;

/** What the pages ask of the VPN's process. What can be long goes through pipes: a transaction
 * between processes holds about a megabyte. */
oneway interface IVpnLink {
    /** Tells [watcher] the state now, and at each change until its process ends. */
    void watch(IVpnWatcher watcher);

    /** Whether the app is in use, on the screen and in front. */
    void used(boolean inUse);

    /** A permission may have changed. */
    void recheck();

    /** Has the watcher told what this process uses of memory. */
    void weigh();

    void set(String setting, boolean on);

    /** The kernel's answer to [method] while it does not run. */
    void answer(String method, in ParcelFileDescriptor params, in ParcelFileDescriptor answer);

    /** Keeps [content] beside the configuration [base], and says under which name. */
    void keep(String base, String name, in ParcelFileDescriptor content, in ParcelFileDescriptor kept);

    void drop(String base, String name);
}
