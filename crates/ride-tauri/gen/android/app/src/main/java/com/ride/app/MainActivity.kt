package com.ride.app

import android.annotation.SuppressLint
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.webkit.JavascriptInterface
import android.webkit.WebView
import androidx.activity.OnBackPressedCallback
import androidx.core.content.FileProvider
import java.io.File
import org.json.JSONObject

class MainActivity : TauriActivity() {
  private val webViewSession = RideWebViewSession(this)
  @Volatile private var pendingHashRoute: String? = null

  private inner class RideAndroidMainBridge {
    @JavascriptInterface
    fun openEntryWindow(
      centralKey: String,
      moduleId: String,
      subPath: String,
      title: String,
    ): Boolean {
      return EntrySlotCoordinator.openOrFocusEntry(
        this@MainActivity,
        centralKey,
        moduleId,
        title,
        subPath,
      )
    }

    @JavascriptInterface
    fun consumeInitialHashRoute(): String {
      val next = pendingHashRoute ?: return ""
      pendingHashRoute = null
      return next
    }

    @JavascriptInterface
    fun installApk(apkPath: String): String {
      val trimmed = apkPath.trim()
      if (trimmed.isEmpty()) return "error:empty apk path"
      val apkFile = try {
        val updatesDir = File(cacheDir, "updates").canonicalFile
        val resolved = File(trimmed).canonicalFile
        val allowedPrefix = updatesDir.path + File.separator
        if (!resolved.path.startsWith(allowedPrefix) || !resolved.isFile || !resolved.name.endsWith(".apk")) {
          return "error:invalid apk path"
        }
        resolved
      } catch (e: Exception) {
        return "error:${e.message ?: e.javaClass.simpleName}"
      }
      if (
        Build.VERSION.SDK_INT >= Build.VERSION_CODES.O &&
          !packageManager.canRequestPackageInstalls()
      ) {
        return try {
          val settingsIntent = Intent(
            Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
            Uri.parse("package:$packageName"),
          ).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
          startActivity(settingsIntent)
          "permission_required"
        } catch (e: Exception) {
          "error:${e.message ?: e.javaClass.simpleName}"
        }
      }
      return try {
        val contentUri = FileProvider.getUriForFile(
          this@MainActivity,
          "$packageName.fileprovider",
          apkFile,
        )
        val installIntent = Intent(Intent.ACTION_VIEW).apply {
          setDataAndType(contentUri, "application/vnd.android.package-archive")
          addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
          addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        }
        startActivity(installIntent)
        "started"
      } catch (e: Exception) {
        "error:${e.message ?: e.javaClass.simpleName}"
      }
    }
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    RideWebViewSupport.persistMachineIdentifier(this)
    RideWebViewSupport.applyTrueEdgeToEdge(this)
    super.onCreate(savedInstanceState)
    RideWebViewSupport.applyTrueEdgeToEdge(this)
    RideWebViewSupport.requestLocalNetworkPermissionForDev(this)
    registerBackHandling()
  }

  override fun onResume() {
    super.onResume()
    webViewSession.requestWebViewInsets()
  }

  override fun onWindowFocusChanged(hasFocus: Boolean) {
    super.onWindowFocusChanged(hasFocus)
    if (hasFocus) {
      webViewSession.requestWebViewInsets()
    }
  }

  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(intent)
    setIntent(intent)
    val route = intent.getStringExtra(EntrySlotCoordinator.EXTRA_MAIN_HASH_ROUTE)
    if (!route.isNullOrBlank()) {
      val cleanHash = if (route.startsWith("#")) route else "#$route"
      val quoted = JSONObject.quote(cleanHash)
      webViewSession.webView?.post {
        webViewSession.webView?.evaluateJavascript(
          "window.location.hash = $quoted;",
          null,
        )
      }
    }
  }

  @SuppressLint("JavascriptInterface")
  override fun onWebViewCreate(webView: WebView) {
    super.onWebViewCreate(webView)
    webViewSession.attach(webView)
    webView.addJavascriptInterface(RideAndroidMainBridge(), "RideAndroidMain")
    val initialRoute = intent?.getStringExtra(EntrySlotCoordinator.EXTRA_MAIN_HASH_ROUTE)
    if (!initialRoute.isNullOrBlank()) {
      pendingHashRoute = if (initialRoute.startsWith("#")) initialRoute else "#$initialRoute"
    }
  }

  private fun registerBackHandling() {
    onBackPressedDispatcher.addCallback(
      this,
      object : OnBackPressedCallback(true) {
        override fun handleOnBackPressed() {
          webViewSession.dispatchBackToHost {
            moveTaskToBack(true)
          }
        }
      },
    )
  }

  override fun onDestroy() {
    webViewSession.destroy()
    super.onDestroy()
  }
}
