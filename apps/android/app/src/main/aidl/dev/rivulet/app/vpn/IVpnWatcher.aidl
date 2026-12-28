package dev.rivulet.app.vpn;

oneway interface IVpnWatcher {
    /** [state] is a `VpnState` in JSON. */
    void changed(String state);

    void weighed(long bytes);
}
