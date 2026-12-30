package io.github.dsd1001.mpxfleet

import android.content.Context
import android.os.Handler
import android.os.Looper
import org.json.JSONObject
import java.io.File
import java.io.IOException
import kotlin.concurrent.thread

/**
 * The program that signs in and runs the tunnels. It belongs to the process of
 * the app, not to a screen; FleetService keeps that process alive.
 */
object Core {
    private const val LOG_LINES = 300
    private val main = Handler(Looper.getMainLooper())
    private var process: Process? = null
    private var started = false
    private var lastState: String? = null
    private val log = ArrayDeque<String>()

    /** The screen, and the service. Both are called on the main thread. */
    var screen: ((String) -> Unit)? = null
        set(value) {
            field = value
            if (value != null) {
                log.forEach(value)
                lastState?.let(value)
            }
        }
    var state: JSONObject? = null
        private set

    fun start(context: Context) {
        if (started) return
        started = true
        val app = context.applicationContext
        val command = listOf(
            File(app.applicationInfo.nativeLibraryDir, "libmpxfleet.so").path, "agent",
            "--state", File(app.filesDir, "core").path,
            "--platform", "android",
            "--app-version", app.packageManager.getPackageInfo(app.packageName, 0).versionName ?: "",
        )
        thread(name = "core") {
            var wait = 1L
            while (true) {
                val began = System.currentTimeMillis()
                try {
                    val key = StoreKey.get(app)
                    val p = ProcessBuilder(command).redirectErrorStream(true).apply {
                        // Collecting garbage less often saves a phone a quarter of the work.
                        environment()["GOGC"] = "400"
                        environment()["GOMEMLIMIT"] = "256MiB"
                        environment()["MPX_STORE_KEY"] = key
                    }.start()
                    main.post { process = p }
                    p.inputStream.bufferedReader().forEachLine { line -> main.post { take(app, line) } }
                    p.waitFor()
                } catch (e: Exception) { // no program, or the Keystore does not answer
                    main.post { take(app, JSONObject().put("log", JSONObject().put("at", System.currentTimeMillis() / 1000).put("text", "内核没有启动：${e.message}")).toString()) }
                }
                if (System.currentTimeMillis() - began > 60_000) wait = 1
                Thread.sleep(wait * 1000)
                wait = minOf(30, wait * 2)
            }
        }
    }

    private fun take(app: Context, line: String) {
        if (line.startsWith("{\"state\"")) {
            lastState = line
            state = JSONObject(line).getJSONObject("state")
            FleetService.follow(app)
        } else if (line.startsWith("{\"log\"")) {
            log.addLast(line)
            if (log.size > LOG_LINES) log.removeFirst()
        }
        screen?.invoke(line)
    }

    fun send(line: String) {
        val p = process ?: return
        thread {
            try {
                synchronized(p) {
                    p.outputStream.write((line + "\n").toByteArray())
                    p.outputStream.flush()
                }
            } catch (_: IOException) {
            }
        }
    }
}
