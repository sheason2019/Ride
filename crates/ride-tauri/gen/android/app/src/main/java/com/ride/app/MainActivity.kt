package com.ride.app

import android.annotation.SuppressLint
import android.content.pm.PackageManager
import android.graphics.Color
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.view.View
import android.webkit.JavascriptInterface
import android.webkit.WebSettings
import android.webkit.WebView
import androidx.activity.OnBackPressedCallback
import androidx.activity.SystemBarStyle
import androidx.activity.enableEdgeToEdge
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsAnimationCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import java.io.File
import java.util.Locale
import java.util.concurrent.atomic.AtomicReference
import kotlin.math.round

class MainActivity : TauriActivity() {
  private companion object {
    const val REQUEST_ACCESS_LOCAL_NETWORK = 1001
  }

  private var rideWebView: WebView? = null
  private val cachedInsets = AtomicReference<CachedInsets?>(null)

  // While an IME window-insets animation runs, per-frame keyboard heights are pushed
  // straight to the CSS custom property and must not be overwritten by the settled
  // OnApplyWindowInsets values (which jump directly to the animation end state).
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
      runOnUiThread {
        if (isDestroyed || isFinishing) return@runOnUiThread
        val lightBars = mode != "dark"
        val controller = WindowInsetsControllerCompat(window, window.decorView)
        controller.isAppearanceLightStatusBars = lightBars
        controller.isAppearanceLightNavigationBars = lightBars
      }
    }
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

  // Android 17 (API 37) blackholes connections to the local network unless the app holds
  // ACCESS_LOCAL_NETWORK, a dangerous runtime permission. Debug builds declare it (via the
  // Tauri library debug manifest) for `tauri android dev`, but `pm grant` from adb shell is
  // rejected on user builds, so debug builds must request it at runtime like any other
  // dangerous permission. Release builds never connect to a LAN dev server, so they neither
  // declare nor request it.
  private fun requestLocalNetworkPermissionForDev() {
    if (!BuildConfig.DEBUG || Build.VERSION.SDK_INT < 37) {
      return
    }
    val permission = "android.permission.ACCESS_LOCAL_NETWORK"
    if (checkSelfPermission(permission) != PackageManager.PERMISSION_GRANTED) {
      requestPermissions(arrayOf(permission), REQUEST_ACCESS_LOCAL_NETWORK)
    }
  }

  private fun persistMachineIdentifier() {
    runCatching {
      val dir = File(filesDir, ".ride")
      dir.mkdirs()
      File(dir, "machine-id").writeText(resolveMachineIdentifier())
    }
  }

  private fun applyTrueEdgeToEdge() {
    enableEdgeToEdge(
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

  override fun onCreate(savedInstanceState: Bundle?) {
    persistMachineIdentifier()
    applyTrueEdgeToEdge()
    super.onCreate(savedInstanceState)
    applyTrueEdgeToEdge()
    requestLocalNetworkPermissionForDev()
    registerBackHandling()
  }

  override fun onResume() {
    super.onResume()
    requestWebViewInsets()
  }

  override fun onWindowFocusChanged(hasFocus: Boolean) {
    super.onWindowFocusChanged(hasFocus)
    if (hasFocus) {
      requestWebViewInsets()
    }
  }

  private fun imeDpFromInsets(view: View, windowInsets: WindowInsetsCompat): Double {
    val density = view.resources.displayMetrics.density.takeIf { it > 0f } ?: 1f
    val systemAndCutout = windowInsets.getInsets(
      WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout(),
    )
    val ime = windowInsets.getInsets(WindowInsetsCompat.Type.ime())
    // The IME inset already covers the navigation bar area, so subtract the system
    // bottom inset once here; callers must not add --inset-bottom on top of this again.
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

  // Lightweight per-frame push during the IME animation: only the CSS custom
  // property (plus the animating marker) changes, so no React state update or
  // ride:insets event fires per frame. The settled ride:insets dispatch in onEnd
  // remains the single source that syncs React state.
  private fun dispatchKeyboardFrame(webView: WebView, imeDp: Double) {
    if (isDestroyed || isFinishing || rideWebView !== webView) {
      return
    }
    val url = webView.url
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
    webView.evaluateJavascript(js, null)
  }

  private fun dispatchInsetsToWebView(
    webView: WebView,
    insets: CachedInsets,
  ) {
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
    webView.post {
      if (!isDestroyed && !isFinishing && rideWebView === webView) {
        webView.evaluateJavascript(js, null)
      }
    }
  }

  private fun requestWebViewInsets() {
    val webView = rideWebView ?: return
    webView.post {
      if (!isDestroyed && !isFinishing && webView.isAttachedToWindow) {
        ViewCompat.requestApplyInsets(webView)
        cachedInsets.get()?.let { dispatchInsetsToWebView(webView, it) }
      }
    }
  }

  override fun onWebViewCreate(webView: WebView) {
    super.onWebViewCreate(webView)
    rideWebView = webView
    webView.setBackgroundColor(Color.TRANSPARENT)

    // Release builds serve the shell from https://tauri.localhost while module
    // iframes run on isolated loopback (http://*.localhost:<port>) or LAN HTTP
    // Central origins (http://*.sslip.io:<port>); allow loading those iframes.
    webView.settings.mixedContentMode = WebSettings.MIXED_CONTENT_ALWAYS_ALLOW

    // The fixed app surface never scrolls at the document level (inner
    // regions own scrolling), and CSS ::-webkit-scrollbar rules already
    // zero every classic bar's layout footprint — but this WebView build
    // does not support the standard scrollbar-width property
    // (CSS.supports('scrollbar-width', 'none') is false on device), and
    // neither CSS mechanism reaches the native Android overlay scrollbar
    // paint. That paint flashes over content edges during scrolls and
    // transitions and reads as layout shift, so disable both native
    // scrollbars at the View level; inner-region scrolling is untouched.
    webView.isVerticalScrollBarEnabled = false
    webView.isHorizontalScrollBarEnabled = false

    val bridge = RideAndroidBridge()
    webView.addJavascriptInterface(bridge, "RideAndroidBridge")
    webView.addJavascriptInterface(bridge, "RideAndroid")

    ViewCompat.setOnApplyWindowInsetsListener(webView) { view, windowInsets ->
      val raw = computeInsets(view, windowInsets)
      // During an IME animation the applied insets already describe the end state;
      // keep the live per-frame height until onEnd settles it.
      val next = if (imeAnimationActive) raw.copy(ime = liveImeDp) else raw
      if (!imeAnimationActive) {
        liveImeDp = next.ime
      }
      val prev = cachedInsets.getAndSet(next)
      if (prev != next) {
        (view as? WebView)?.let { target ->
          dispatchInsetsToWebView(target, next)
        }
      }
      windowInsets
    }

    ViewCompat.setWindowInsetsAnimationCallback(
      webView,
      object : WindowInsetsAnimationCompat.Callback(
        WindowInsetsAnimationCompat.Callback.DISPATCH_MODE_CONTINUE_ON_SUBTREE,
      ) {
        override fun onPrepare(animation: WindowInsetsAnimationCompat) {
          if (animation.typeMask and WindowInsetsCompat.Type.ime() == 0) return
          imeAnimationActive = true
          // Root insets may already describe the end state here; keep the last
          // settled height as the animation's first frame.
          dispatchKeyboardFrame(webView, liveImeDp)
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
            val frameDp = imeDpFromInsets(webView, insets)
            if (frameDp != liveImeDp) {
              liveImeDp = frameDp
              dispatchKeyboardFrame(webView, frameDp)
            }
          }
          return insets
        }

        override fun onEnd(animation: WindowInsetsAnimationCompat) {
          if (animation.typeMask and WindowInsetsCompat.Type.ime() == 0) return
          imeAnimationActive = false
          val rootInsets = ViewCompat.getRootWindowInsets(webView)
          if (rootInsets != null) {
            val settled = computeInsets(webView, rootInsets)
            liveImeDp = settled.ime
            val prev = cachedInsets.getAndSet(settled)
            if (prev != settled) {
              dispatchInsetsToWebView(webView, settled)
            }
          } else {
            val settled = (cachedInsets.get() ?: CachedInsets()).copy(ime = liveImeDp)
            cachedInsets.set(settled)
            dispatchInsetsToWebView(webView, settled)
          }
        }
      },
    )

    webView.addOnAttachStateChangeListener(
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
              (v as? WebView)?.let { target ->
                dispatchInsetsToWebView(target, current)
              }
            }
          }
          ViewCompat.requestApplyInsets(v)
        }

        override fun onViewDetachedFromWindow(v: View) = Unit
      },
    )

    if (webView.isAttachedToWindow) {
      ViewCompat.requestApplyInsets(webView)
    }
  }

  // Single AndroidX dispatcher callback: on API 33+ the dispatcher bridges
  // predictive back (the manifest enables OnBackInvokedCallback) into this
  // callback, and on older releases it receives the legacy KEYCODE_BACK path.
  // Registering an additional raw OnBackInvokedCallback would race the
  // dispatcher's own bridge and could consume one press twice. This callback
  // is added after super.onCreate, so it sits above Tauri's AppPlugin
  // callback (disabled unless the WebView can go back in history).
  private fun registerBackHandling() {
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
      "(function(){ return Boolean(window.__rideHandleBack && window.__rideHandleBack()); })()",
    ) { result ->
      if (result?.trim() != "true" && !isDestroyed && !isFinishing) {
        moveTaskToBack(true)
      }
    }
  }

  override fun onDestroy() {
    imeAnimationActive = false
    liveImeDp = 0.0
    rideWebView = null
    super.onDestroy()
  }
}
