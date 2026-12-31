package io.github.dsd1001.mpxfleet

import android.Manifest
import android.annotation.SuppressLint
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.PowerManager
import android.provider.Settings
import android.view.View
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.EventChannel
import io.flutter.plugin.common.MethodChannel

class MainActivity : FlutterActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // Or Android draws a frame around the whole page while keys are used.
        if (Build.VERSION.SDK_INT >= 26) findViewById<View>(FLUTTER_VIEW_ID)?.defaultFocusHighlightEnabled = false
    }

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        Core.start(this)
        val messenger = flutterEngine.dartExecutor.binaryMessenger
        EventChannel(messenger, "mpx/core").setStreamHandler(object : EventChannel.StreamHandler {
            override fun onListen(arguments: Any?, events: EventChannel.EventSink) {
                Core.screen = events::success
            }

            override fun onCancel(arguments: Any?) {
                Core.screen = null
            }
        })
        MethodChannel(messenger, "mpx/app").setMethodCallHandler { call, result ->
            when (call.method) {
                "send" -> {
                    val line = call.arguments as String
                    if ("\"do\":\"connect\"" in line && Build.VERSION.SDK_INT >= 33) requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 1)
                    Core.send(line)
                    result.success(null)
                }
                "autostart" -> result.success(settings(this).getBoolean(AUTOSTART, false))
                "setAutostart" -> {
                    settings(this).edit().putBoolean(AUTOSTART, call.arguments as Boolean).apply()
                    result.success(null)
                }
                "unrestricted" -> result.success(getSystemService(PowerManager::class.java).isIgnoringBatteryOptimizations(packageName))
                "askUnrestricted" -> {
                    askUnrestricted()
                    result.success(null)
                }
                else -> result.notImplemented()
            }
        }
    }

    @SuppressLint("BatteryLife")
    private fun askUnrestricted() {
        try {
            startActivity(Intent(Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS, Uri.parse("package:$packageName")))
        } catch (_: ActivityNotFoundException) {
            startActivity(Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS))
        }
    }

    override fun cleanUpFlutterEngine(flutterEngine: FlutterEngine) {
        Core.screen = null
        super.cleanUpFlutterEngine(flutterEngine)
    }

    companion object {
        const val AUTOSTART = "autostart"
        fun settings(context: Context) = context.getSharedPreferences("app", Context.MODE_PRIVATE)
    }
}
