package com.ride.app

import android.annotation.SuppressLint
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.webkit.JavascriptInterface
import android.webkit.WebView
import android.window.OnBackInvokedCallback
import android.window.OnBackInvokedDispatcher
import androidx.activity.OnBackPressedCallback
import androidx.activity.enableEdgeToEdge
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import java.util.Locale

class MainActivity : TauriActivity() {
  private var rideWebView: WebView? = null
  private var predictiveBackCallback: OnBackInvokedCallback? = null

  private inner class RideAndroidBridge(private val machineId: String) {
    @JavascriptInterface
    fun machineId(): String = machineId
  }

  @SuppressLint("HardwareIds")
  private fun resolveMachineIdentifier(): String {
    val androidId = Settings.Secure.getString(contentResolver, Settings.Secure.ANDROID_ID)
    return if (!androidId.isNullOrBlank()) {
      "android-$androidId"
    } else {
      "android-${Build.MODEL}"
    }
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    registerBackHandling()
  }

  override fun onWebViewCreate(webView: WebView) {
    super.onWebViewCreate(webView)
    rideWebView = webView

    val machineId = resolveMachineIdentifier()
    webView.addJavascriptInterface(RideAndroidBridge(machineId), "RideAndroidBridge")

    ViewCompat.setOnApplyWindowInsetsListener(webView) { view, windowInsets ->
      val density = view.resources.displayMetrics.density.takeIf { it > 0f } ?: 1f
      val systemAndCutout = windowInsets.getInsets(
        WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
      )
      val ime = windowInsets.getInsets(WindowInsetsCompat.Type.ime())

      val topDp = systemAndCutout.top / density
      val rightDp = systemAndCutout.right / density
      val bottomDp = systemAndCutout.bottom / density
      val leftDp = systemAndCutout.left / density
      val imeDp = (ime.bottom - systemAndCutout.bottom).coerceAtLeast(0) / density

      val js = String.format(
        Locale.US,
        """
        (function() {
          window.__RIDE_ANDROID_MACHINE_ID__ = %s;
          var root = document.documentElement;
          if (!root) return;
          root.style.setProperty('--inset-top', '%.2fpx');
          root.style.setProperty('--inset-right', '%.2fpx');
          root.style.setProperty('--inset-bottom', '%.2fpx');
          root.style.setProperty('--inset-left', '%.2fpx');
          root.style.setProperty('--safe-area-top', '%.2fpx');
          root.style.setProperty('--safe-area-right', '%.2fpx');
          root.style.setProperty('--safe-area-bottom', '%.2fpx');
          root.style.setProperty('--safe-area-left', '%.2fpx');
          root.style.setProperty('--keyboard-height', '%.2fpx');
          window.dispatchEvent(new CustomEvent('ride:insets', {
            detail: { top: %.2f, right: %.2f, bottom: %.2f, left: %.2f, ime: %.2f }
          }));
        })();
        """.trimIndent(),
        org.json.JSONObject.quote(machineId),
        topDp,
        rightDp,
        bottomDp,
        leftDp,
        topDp,
        rightDp,
        bottomDp,
        leftDp,
        imeDp,
        topDp,
        rightDp,
        bottomDp,
        leftDp,
        imeDp,
      )
      view.post {
        (view as? WebView)?.evaluateJavascript(js, null)
      }
      windowInsets
    }
    ViewCompat.requestApplyInsets(webView)
  }

  private fun registerBackHandling() {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
      val callback = OnBackInvokedCallback {
        dispatchBackToHost()
      }
      predictiveBackCallback = callback
      onBackInvokedDispatcher.registerOnBackInvokedCallback(
        OnBackInvokedDispatcher.PRIORITY_DEFAULT,
        callback,
      )
    }

    onBackPressedDispatcher.addCallback(
      this,
      object : OnBackPressedCallback(true) {
        override fun handleOnBackPressed() {
          dispatchBackToHost()
        }
      },
    )
  }

  private fun dispatchBackToHost() {
    val webView = rideWebView
    if (webView == null) {
      moveTaskToBack(true)
      return
    }
    webView.evaluateJavascript(
      "(function(){ return Boolean(window.__RIDE_HANDLE_BACK__ && window.__RIDE_HANDLE_BACK__()); })()",
    ) { result ->
      if (result?.trim() != "true") {
        moveTaskToBack(true)
      }
    }
  }

  override fun onDestroy() {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
      predictiveBackCallback?.let { cb ->
        onBackInvokedDispatcher.unregisterOnBackInvokedCallback(cb)
      }
      predictiveBackCallback = null
    }
    rideWebView = null
    super.onDestroy()
  }
}
