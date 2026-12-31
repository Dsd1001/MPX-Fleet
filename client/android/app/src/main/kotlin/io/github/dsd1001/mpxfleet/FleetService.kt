package io.github.dsd1001.mpxfleet

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.SystemClock
import org.json.JSONObject

/** Runs while the user wants to be connected, and shows how it goes. */
class FleetService : Service() {
    private var shown = ""
    private var bytes = LongArray(2)
    private var at = 0L
    private var foreground = false

    override fun onBind(intent: Intent?) = null

    override fun onCreate() {
        super.onCreate()
        running = this
        getSystemService(NotificationManager::class.java).createNotificationChannel(
            NotificationChannel(CHANNEL, "连接状态", NotificationManager.IMPORTANCE_LOW).apply { setShowBadge(false) })
    }

    override fun onStartCommand(intent: Intent?, flags: Int, id: Int): Int {
        val n = notification("正在连接", "")
        if (Build.VERSION.SDK_INT >= 34) startForeground(1, n, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE) else startForeground(1, n)
        foreground = true
        shown = ""
        if (intent?.action == DISCONNECT) Core.send("{\"do\":\"disconnect\"}")
        Core.start(this)
        Core.state?.let(::show)
        return START_STICKY
    }

    override fun onDestroy() {
        running = null
        super.onDestroy()
    }

    private fun show(state: JSONObject) {
        if (!foreground) return // onStartCommand is still to come
        if (!state.optBoolean("connect")) {
            stopForeground(STOP_FOREGROUND_REMOVE)
            stopSelf()
            return
        }
        val tunnels = state.getJSONArray("tunnels")
        val list = (0 until tunnels.length()).map { tunnels.getJSONObject(it) }
        val up = list.count { it.optString("state") == "connected" }
        val title = when {
            state.optString("notice") != "" -> state.optString("notice")
            up > 0 && up == list.size -> "已连接"
            up > 0 -> "已连接 $up/${list.size} 条隧道"
            else -> "正在连接"
        }
        val now = LongArray(2)
        for (t in list) {
            val entries = t.getJSONArray("entries")
            for (i in 0 until entries.length()) {
                now[0] += entries.getJSONObject(i).optLong("received")
                now[1] += entries.getJSONObject(i).optLong("sent")
            }
        }
        val time = SystemClock.elapsedRealtime()
        if (time - at < 900 && title == shown.substringBefore('\n')) return
        val seconds = ((time - at) / 1000.0).coerceIn(1.0, 2.0)
        val speed = LongArray(2) { if (at == 0L || now[it] < bytes[it]) 0 else ((now[it] - bytes[it]) / seconds).toLong() }
        at = time
        bytes = now
        val text = if (up > 0) "↓ ${size(speed[0])}/s   ↑ ${size(speed[1])}/s" else ""
        if ("$title\n$text" == shown) return
        shown = "$title\n$text"
        getSystemService(NotificationManager::class.java).notify(1, notification(title, text))
    }

    private fun notification(title: String, text: String): Notification {
        val open = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        val stop = PendingIntent.getService(this, 1, Intent(this, FleetService::class.java).setAction(DISCONNECT), PendingIntent.FLAG_IMMUTABLE)
        return Notification.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_status)
            .setContentTitle(title)
            .setContentText(text)
            .setContentIntent(open)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setShowWhen(false)
            .addAction(Notification.Action.Builder(null, "断开", stop).build())
            .build()
    }

    companion object {
        private const val CHANNEL = "status"
        private const val DISCONNECT = "disconnect"
        private var running: FleetService? = null

        /** Starts, updates or ends the service after a new state of the core. */
        fun follow(context: Context) {
            val state = Core.state ?: return
            val service = running
            if (service != null) service.show(state) else if (state.optBoolean("connect")) begin(context)
        }

        fun begin(context: Context) {
            try {
                context.startForegroundService(Intent(context, FleetService::class.java))
            } catch (_: IllegalStateException) {
                // Not allowed from the background now; the next state tries again.
            }
        }

        private fun size(n: Long): String {
            var v = n.toDouble()
            for (unit in listOf("B", "KB", "MB")) {
                if (v < 1024) return if (unit == "B") "${n} B" else "%.1f %s".format(v, unit)
                v /= 1024
            }
            return "%.1f GB".format(v)
        }
    }
}
