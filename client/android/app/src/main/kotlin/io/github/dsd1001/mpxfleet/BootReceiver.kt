package io.github.dsd1001.mpxfleet

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/** Connects again after a restart, or an update, if the user has chosen so. */
class BootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        // The service ends itself when the user had disconnected.
        if (MainActivity.settings(context).getBoolean(MainActivity.AUTOSTART, false)) FleetService.begin(context)
    }
}
