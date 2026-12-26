package com.ride.app

import android.annotation.SuppressLint
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.Color
import android.os.Build
import android.provider.Settings
import android.view.View
import android.webkit.JavascriptInterface
import android.webkit.WebSettings
import android.webkit.WebView
import androidx.activity.SystemBarStyle
import androidx.activity.enableEdgeToEdge
import androidx.appcompat.app.AppCompatActivity
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsAnimationCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import java.io.File
import java.util.Locale
import java.util.concurrent.atomic.AtomicReference
import kotlin.math.round

object RideWebViewSupport {
  private const val REQUEST_ACCESS_LOCAL_NETWORK = 1001

  @SuppressLint("HardwareIds")
  fun resolveMachineIdentifier(context: Context): String {
    val androidId = Settings.Secure.getString(context.contentResolver, Settings.Secure.ANDROID_ID)
    return if (!androidId.isNullOrBlank()) {
      "android-$androidId"
    } else {
      "android-${Build.MODEL}"
    }
  }

  fun persistMachineIdentifier(context: Context) {
    runCatching {
      val dir = File(context.filesDir, ".ride")
      dir.mkdirs()
      File(dir, "machine-id").writeText(resolveMachineIdentifier(context))
    }
  }

  // Android 17 (API 37) blackholes connections to the local network unless the app holds
  // ACCESS_LOCAL_NETWORK, a dangerous runtime permission. Debug builds declare it (via the
  // Tauri library debug manifest) for `tauri android dev`, but `pm grant` from adb shell is
  // rejected on user builds, so debug builds must request it at runtime like any other
  // dangerous permission. Release builds never connect to a LAN dev server, so they neither
  // declare nor request it.
  fun requestLocalNetworkPermissionForDev(activity: AppCompatActivity) {
    if (!BuildConfig.DEBUG || Build.VERSION.SDK_INT < 37) {
      return
    }
    val permission = "android.permission.ACCESS_LOCAL_NETWORK"
    if (activity.checkSelfPermission(permission) != PackageManager.PERMISSION_GRANTED) {
      activity.requestPermissions(arrayOf(permission), REQUEST_ACCESS_LOCAL_NETWORK)
    }
  }

  fun applyTrueEdgeToEdge(activity: AppCompatActivity) {
    val window = activity.window
    activity.enableEdgeToEdge(
      statusBarStyle = SystemBarStyle.auto(Color.TRANSPARENT, Color.TRANSPARENT),
      navigationBarStyle = SystemBarStyle.auto(Color.TRANSPARENT, Color.TRANSPARENT),
    )
    WindowCompat.setDecorFitsSystemWindows(window, false)
    @Suppress("DEPRECATION")
    window.statusBarColor = Color.TRANSPARENT
    @Suppress("DEPRECATION")
    window.navigationBarColor = Color.TRANSPARENT
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
      window.isStatusBarContrastEnforced = false
      window.isNavigationBarContrastEnforced = false
    }
  }
}

class RideWebViewSession(private val activity: AppCompatActivity) {
  var webView: WebView? = null
    private set

  private val cachedInsets = AtomicReference<CachedInsets?>(null)
  @Volatile private var imeAnimationActive = false
  @Volatile private var liveImeDp = 0.0

  private data class CachedInsets(
    val top: Double = 0.0,
    val right: Double = 0.0,
    val bottom: Double = 0.0,
    val left: Double = 0.0,
    val ime: Double = 0.0,
  ) {
    fun toJson(): String = String.format(
      Locale.US,
      """{"top":%.2f,"right":%.2f,"bottom":%.2f,"left":%.2f,"ime":%.2f}""",
      top,
      right,
      bottom,
      left,
      ime,
    )
  }

  private inner class RideAndroidBridge {
    @JavascriptInterface
    fun insetsJson(): String = (cachedInsets.get() ?: CachedInsets()).toJson()

    @JavascriptInterface
    fun requestInsets() {
      requestWebViewInsets()
    }

    @JavascriptInterface
    fun setSystemBarAppearance(mode: String) {
      activity.runOnUiThread {
        if (activity.isDestroyed || activity.isFinishing) return@runOnUiThread
        val lightBars = mode != "dark"
        val controller = WindowInsetsControllerCompat(activity.window, activity.window.decorView)
        controller.isAppearanceLightStatusBars = lightBars
        controller.isAppearanceLightNavigationBars = lightBars
      }
    }
  }

  private fun imeDpFromInsets(view: View, windowInsets: WindowInsetsCompat): Double {
    val density = view.resources.displayMetrics.density.takeIf { it > 0f } ?: 1f
    val systemAndCutout = windowInsets.getInsets(
      WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout(),
    )
    val ime = windowInsets.getInsets(WindowInsetsCompat.Type.ime())
    return round((((ime.bottom - systemAndCutout.bottom).coerceAtLeast(0)) / density) * 100.0) / 100.0
  }

  private fun computeInsets(view: View, windowInsets: WindowInsetsCompat): CachedInsets {
    val density = view.resources.displayMetrics.density.takeIf { it > 0f } ?: 1f
    val systemAndCutout = windowInsets.getInsets(
      WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout(),
    )
    fun toDp(px: Int): Double = round((px / density) * 100.0) / 100.0
    return CachedInsets(
      top = toDp(systemAndCutout.top),
      right = toDp(systemAndCutout.right),
      bottom = toDp(systemAndCutout.bottom),
      left = toDp(systemAndCutout.left),
      ime = imeDpFromInsets(view, windowInsets),
    )
  }

  private fun dispatchKeyboardFrame(target: WebView, imeDp: Double) {
    if (activity.isDestroyed || activity.isFinishing || webView !== target) {
      return
    }
    val url = target.url
    if (url.isNullOrBlank() || url == "about:blank") {
      return
    }
    val js = String.format(
      Locale.US,
      """
      (function() {
        var root = document.documentElement;
        if (!root) return;
        root.style.setProperty('--keyboard-height', '%.2fpx');
        root.setAttribute('data-keyboard-animating', 'true');
      })();
      """.trimIndent(),
      imeDp,
    )
    target.evaluateJavascript(js, null)
  }

  private fun dispatchInsetsToWebView(target: WebView, insets: CachedInsets) {
    val js = String.format(
      Locale.US,
      """
      (function() {
        var root = document.documentElement;
        if (root) {
          root.style.setProperty('--safe-area-top', '%.2fpx');
          root.style.setProperty('--safe-area-right', '%.2fpx');
          root.style.setProperty('--safe-area-bottom', '%.2fpx');
          root.style.setProperty('--safe-area-left', '%.2fpx');
          root.style.setProperty('--keyboard-height', '%.2fpx');
          root.removeAttribute('data-keyboard-animating');
        }
        window.dispatchEvent(new CustomEvent('ride:insets', {
          detail: { top: %.2f, right: %.2f, bottom: %.2f, left: %.2f, ime: %.2f }
        }));
      })();
      """.trimIndent(),
      insets.top,
      insets.right,
      insets.bottom,
      insets.left,
      insets.ime,
      insets.top,
      insets.right,
      insets.bottom,
      insets.left,
      insets.ime,
    )
    target.post {
      if (!activity.isDestroyed && !activity.isFinishing && webView === target) {
        target.evaluateJavascript(js, null)
      }
    }
  }

  fun requestWebViewInsets() {
    val target = webView ?: return
    target.post {
      if (!activity.isDestroyed && !activity.isFinishing && target.isAttachedToWindow) {
        ViewCompat.requestApplyInsets(target)
        cachedInsets.get()?.let { dispatchInsetsToWebView(target, it) }
      }
    }
  }

  @SuppressLint("JavascriptInterface")
  fun attach(target: WebView) {
    webView = target
    target.setBackgroundColor(Color.TRANSPARENT)
    target.settings.mixedContentMode = WebSettings.MIXED_CONTENT_ALWAYS_ALLOW
    target.isVerticalScrollBarEnabled = false
    target.isHorizontalScrollBarEnabled = false

    val bridge = RideAndroidBridge()
    target.addJavascriptInterface(bridge, "RideAndroidBridge")
    target.addJavascriptInterface(bridge, "RideAndroid")

    ViewCompat.setOnApplyWindowInsetsListener(target) { view, windowInsets ->
      val raw = computeInsets(view, windowInsets)
      val next = if (imeAnimationActive) raw.copy(ime = liveImeDp) else raw
      if (!imeAnimationActive) {
        liveImeDp = next.ime
      }
      val prev = cachedInsets.getAndSet(next)
      if (prev != next) {
        (view as? WebView)?.let { wv ->
          dispatchInsetsToWebView(wv, next)
        }
      }
      windowInsets
    }

    ViewCompat.setWindowInsetsAnimationCallback(
      target,
      object : WindowInsetsAnimationCompat.Callback(
        WindowInsetsAnimationCompat.Callback.DISPATCH_MODE_CONTINUE_ON_SUBTREE,
      ) {
        override fun onPrepare(animation: WindowInsetsAnimationCompat) {
          if (animation.typeMask and WindowInsetsCompat.Type.ime() == 0) return
          imeAnimationActive = true
          dispatchKeyboardFrame(target, liveImeDp)
        }

        override fun onStart(
          animation: WindowInsetsAnimationCompat,
          bounds: WindowInsetsAnimationCompat.BoundsCompat,
        ): WindowInsetsAnimationCompat.BoundsCompat {
          if (animation.typeMask and WindowInsetsCompat.Type.ime() != 0) {
            imeAnimationActive = true
          }
          return bounds
        }

        override fun onProgress(
          insets: WindowInsetsCompat,
          runningAnimations: MutableList<WindowInsetsAnimationCompat>,
        ): WindowInsetsCompat {
          val imeRunning = runningAnimations.any {
            it.typeMask and WindowInsetsCompat.Type.ime() != 0
          }
          if (imeRunning) {
            imeAnimationActive = true
            val frameDp = imeDpFromInsets(target, insets)
            if (frameDp != liveImeDp) {
              liveImeDp = frameDp
              dispatchKeyboardFrame(target, frameDp)
            }
          }
          return insets
        }

        override fun onEnd(animation: WindowInsetsAnimationCompat) {
          if (animation.typeMask and WindowInsetsCompat.Type.ime() == 0) return
          imeAnimationActive = false
          val rootInsets = ViewCompat.getRootWindowInsets(target)
          if (rootInsets != null) {
            val settled = computeInsets(target, rootInsets)
            liveImeDp = settled.ime
            val prev = cachedInsets.getAndSet(settled)
            if (prev != settled) {
              dispatchInsetsToWebView(target, settled)
            }
          } else {
            val settled = (cachedInsets.get() ?: CachedInsets()).copy(ime = liveImeDp)
            cachedInsets.set(settled)
            dispatchInsetsToWebView(target, settled)
          }
        }
      },
    )

    target.addOnAttachStateChangeListener(
      object : View.OnAttachStateChangeListener {
        override fun onViewAttachedToWindow(v: View) {
          ViewCompat.getRootWindowInsets(v)?.let { rootInsets ->
            val raw = computeInsets(v, rootInsets)
            val current = if (imeAnimationActive) raw.copy(ime = liveImeDp) else raw
            if (!imeAnimationActive) {
              liveImeDp = current.ime
            }
            val prev = cachedInsets.getAndSet(current)
            if (prev != current) {
              (v as? WebView)?.let { wv ->
                dispatchInsetsToWebView(wv, current)
              }
            }
          }
          ViewCompat.requestApplyInsets(v)
        }

        override fun onViewDetachedFromWindow(v: View) = Unit
      },
    )

    if (target.isAttachedToWindow) {
      ViewCompat.requestApplyInsets(target)
    }
  }

  fun dispatchBackToHost(onUnhandled: () -> Unit) {
    val target = webView
    if (target == null) {
      onUnhandled()
      return
    }
    target.evaluateJavascript(
      "(function(){ return Boolean(window.__rideHandleBack && window.__rideHandleBack()); })()",
    ) { result ->
      if (result?.trim() != "true" && !activity.isDestroyed && !activity.isFinishing) {
        onUnhandled()
      }
    }
  }

  fun destroy() {
    imeAnimationActive = false
    liveImeDp = 0.0
    webView = null
  }
}
