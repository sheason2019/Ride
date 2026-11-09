package dev.ride.ride_gui

import android.provider.Settings
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel

class MainActivity : FlutterActivity() {
    override fun configureFlutterEngine(engine: FlutterEngine) {
        super.configureFlutterEngine(engine)
        MethodChannel(engine.dartExecutor.binaryMessenger, "dev.ride/machine").setMethodCallHandler { call, result ->
            when (call.method) {
                // The machine this device answers as, stable for as long as
                // this app stays installed: what the Rust side folds into
                // the machine code a call's URL names. No file holds it, so
                // the shell reads it here and hands it over.
                "getMachineId" -> result.success(
                    Settings.Secure.getString(contentResolver, Settings.Secure.ANDROID_ID)
                )
                else -> result.notImplemented()
            }
        }
    }
}
