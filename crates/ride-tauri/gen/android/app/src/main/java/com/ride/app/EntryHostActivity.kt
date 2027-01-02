package com.ride.app

import android.annotation.SuppressLint
import android.app.ActivityManager
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.graphics.Color
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.IBinder
import android.os.Looper
import android.os.Message
import android.os.ParcelFileDescriptor
import android.view.ViewGroup
import android.webkit.DownloadListener
import android.webkit.JavascriptInterface
import android.webkit.PermissionRequest
import android.webkit.RenderProcessGoneDetail
import android.webkit.ValueCallback
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.activity.OnBackPressedCallback
import androidx.activity.result.ActivityResultLauncher
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature
import org.json.JSONObject
import java.util.concurrent.CopyOnWriteArrayList
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicReference

abstract class EntryHostActivity : AppCompatActivity() {
  abstract val slotIndex: Int

  private companion object {
    const val RELEASE_SHELL_HOST = "entry.tauri.localhost"
    val suffixInitialized = AtomicBoolean(false)
  }

  private val webViewSession = RideWebViewSession(this)
  private var webView: WebView? = null
  private var centralKey: String = ""
  private var moduleId: String = ""
  private var entryTitle: String = ""
  private var subPath: String = "/"

  private var hostProxy: RideHostIpc.HostProxy? = null
  private val serviceConnectedLatch = AtomicReference(CountDownLatch(1))
  private var isBound = false
  private var initialPageLoaded = false
  private var everConnected = false
  @Volatile private var wantsEventSubscription = false
  @Volatile private var allowedDevOrigin: String? = null
  @Volatile private var shellCsp: String = ""

  private data class PendingRpc(val reqId: Long, val method: String, val argsJson: String)
  private val pendingRpcs = CopyOnWriteArrayList<PendingRpc>()

  private var fileChooserCallback: ValueCallback<Array<Uri>>? = null
  private lateinit var fileChooserLauncher: ActivityResultLauncher<Intent>

  private val clientStub = object : RideHostIpc.ClientStub() {
    override fun onRpcResult(reqId: Long, ok: Boolean, payloadJson: String) {
      val quotedPayload = JSONObject.quote(payloadJson)
      val js = "window.__rideOnEntryRpcResult && window.__rideOnEntryRpcResult($reqId, $ok, $quotedPayload);"
      evaluateJs(js)
    }

    override fun onHostEvent(frameJson: String) {
      val quotedFrame = JSONObject.quote(frameJson)
      val js = "window.__rideOnEntryHostEvent && window.__rideOnEntryHostEvent($quotedFrame);"
      evaluateJs(js)
    }

    override fun onCloseTask() {
      runOnUiThread {
        if (!isFinishing && !isDestroyed) {
          finishAndRemoveTask()
        }
      }
    }
  }

  private val serviceConnection = object : ServiceConnection {
    override fun onServiceConnected(name: ComponentName?, service: IBinder?) {
      val remote = service ?: return
      val proxy = RideHostIpc.HostProxy(remote)
      hostProxy = proxy
      val isReconnect = everConnected
      everConnected = true
      val bootstrap = runCatching {
        proxy.registerClient(slotIndex, centralKey, moduleId, clientStub)
      }.onFailure { err ->
        android.util.Log.e("EntryHostActivity", "registerClient failed", err)
      }.getOrNull()
      serviceConnectedLatch.get().countDown()
      if (bootstrap == null) {
        failPendingCalls("host service registration failed")
        return
      }
      if (bootstrap.error.isNotBlank()) {
        failPendingCalls(bootstrap.error)
        return
      }
      if (bootstrap.centralMismatch) {
        runOnUiThread {
          if (!isFinishing && !isDestroyed) {
            finishAndRemoveTask()
          }
        }
        return
      }
      shellCsp = bootstrap.shellCsp
      if (!bootstrap.shellBaseUrl.startsWith("https://$RELEASE_SHELL_HOST")) {
        allowedDevOrigin = runCatching {
          val u = Uri.parse(bootstrap.shellBaseUrl)
          "${u.scheme}://${u.authority}"
        }.getOrNull()
      }
      flushPendingCalls(proxy)
      if (wantsEventSubscription) {
        runCatching { proxy.subscribeEvents(slotIndex, clientStub) }
      }
      if (!initialPageLoaded) {
        initialPageLoaded = true
        val encodedModule = Uri.encode(moduleId)
        val cleanSub = EntrySlotCoordinator.normalizeSubPath(subPath)
        val suffix = if (cleanSub == "/") "" else cleanSub
        val targetUrl = "${bootstrap.shellBaseUrl}/#/m/$encodedModule$suffix"
        runOnUiThread {
          if (!isFinishing && !isDestroyed) {
            if (
              bootstrap.subframeInitScript.isNotBlank() &&
                WebViewFeature.isFeatureSupported(WebViewFeature.DOCUMENT_START_SCRIPT)
            ) {
              webView?.let { wv ->
                WebViewCompat.addDocumentStartJavaScript(wv, bootstrap.subframeInitScript, setOf("*"))
              }
            }
            webView?.loadUrl(targetUrl)
          }
        }
      } else if (isReconnect) {
        evaluateJs("window.dispatchEvent(new CustomEvent('ride:entry-host-reconnected'));")
      }
    }

    override fun onServiceDisconnected(name: ComponentName?) {
      hostProxy = null
      serviceConnectedLatch.set(CountDownLatch(1))
    }
  }

  private inner class RideAndroidEntryHostBridge {
    @JavascriptInterface
    fun entryContextJson(): String {
      return JSONObject()
        .put("slotIndex", slotIndex)
        .put("centralKey", centralKey)
        .put("moduleId", moduleId)
        .put("initialSubPath", subPath)
        .put("title", entryTitle)
        .toString()
    }

    @JavascriptInterface
    fun invoke(reqId: Double, method: String, argsJson: String) {
      val id = reqId.toLong()
      val proxy = hostProxy
      if (proxy != null) {
        runCatching { proxy.invokeRpc(id, method, argsJson, clientStub) }
          .onFailure { pendingRpcs.add(PendingRpc(id, method, argsJson)) }
      } else {
        pendingRpcs.add(PendingRpc(id, method, argsJson))
      }
    }

    @JavascriptInterface
    fun subscribeHostEvents() {
      wantsEventSubscription = true
      hostProxy?.let { proxy ->
        runCatching { proxy.subscribeEvents(slotIndex, clientStub) }
      }
    }

    @JavascriptInterface
    fun updateTaskTitle(title: String) {
      val clean = title.trim()
      if (clean.isEmpty()) return
      entryTitle = clean
      runOnUiThread { updateRecentsTaskDescription(clean) }
    }

    @JavascriptInterface
    fun openEntryWindow(
      centralKey: String,
      moduleId: String,
      subPath: String,
      title: String,
    ): Boolean {
      val cleanModule = moduleId.trim()
      if (cleanModule.isEmpty()) return false
      val cleanCentral = EntrySlotCoordinator.normalizeCentralKey(centralKey)
      val cleanSub = EntrySlotCoordinator.normalizeSubPath(subPath)
      val cleanTitle = title.trim().ifEmpty { cleanModule }
      val proxy = blockingHostProxy() ?: return false
      val slot = runCatching {
        proxy.allocateEntrySlot(cleanCentral, cleanModule)
      }.getOrDefault(-1)
      if (slot !in 0 until EntrySlotCoordinator.SLOT_COUNT) return false
      val intent = EntrySlotCoordinator.buildEntryIntent(
        this@EntryHostActivity,
        slot,
        cleanCentral,
        cleanModule,
        cleanTitle,
        cleanSub,
      )
      if (Looper.myLooper() == Looper.getMainLooper()) {
        return runCatching {
          startActivity(intent)
          true
        }.getOrDefault(false)
      }
      val launched = AtomicBoolean(false)
      val latch = CountDownLatch(1)
      runOnUiThread {
        try {
          if (!isFinishing && !isDestroyed) {
            startActivity(intent)
            launched.set(true)
          }
        } catch (err: Throwable) {
          android.util.Log.e("EntryHostActivity", "startActivity failed for $cleanModule", err)
        } finally {
          latch.countDown()
        }
      }
      runCatching { latch.await(3, TimeUnit.SECONDS) }
      return launched.get()
    }

    @JavascriptInterface
    fun focusMainActivity(hashRoute: String) {
      runOnUiThread {
        EntrySlotCoordinator.focusMainActivity(this@EntryHostActivity, hashRoute)
      }
    }

    @JavascriptInterface
    fun moveToBack() {
      runOnUiThread { moveTaskToBack(true) }
    }

    @JavascriptInterface
    fun closeEntryTask() {
      runOnUiThread {
        if (!isFinishing && !isDestroyed) {
          finishAndRemoveTask()
        }
      }
    }
  }

  private fun evaluateJs(js: String) {
    val target = webView ?: return
    target.post {
      if (!isDestroyed && !isFinishing && webView === target) {
        target.evaluateJavascript(js, null)
      }
    }
  }

  private fun rejectRpc(reqId: Long, message: String) {
    val errJson = JSONObject()
      .put("code", "transport")
      .put("message", message)
      .toString()
    val quotedPayload = JSONObject.quote(errJson)
    evaluateJs("window.__rideOnEntryRpcResult && window.__rideOnEntryRpcResult($reqId, false, $quotedPayload);")
  }

  private fun failPendingCalls(message: String) {
    val snapshot = pendingRpcs.toList()
    pendingRpcs.clear()
    for (call in snapshot) {
      rejectRpc(call.reqId, message)
    }
  }

  private fun flushPendingCalls(proxy: RideHostIpc.HostProxy) {
    val snapshot = pendingRpcs.toList()
    pendingRpcs.clear()
    for (call in snapshot) {
      runCatching { proxy.invokeRpc(call.reqId, call.method, call.argsJson, clientStub) }
        .onFailure { err ->
          rejectRpc(call.reqId, err.message ?: "entry host RPC dispatch failed")
        }
    }
  }

  private fun ensureDataDirectorySuffix() {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P && suffixInitialized.compareAndSet(false, true)) {
      runCatching {
        WebView.setDataDirectorySuffix("entry_$slotIndex")
      }
    }
  }

  private fun readEntryExtras(state: Bundle?) {
    val dataUri = intent.data
    centralKey = EntrySlotCoordinator.normalizeCentralKey(
      state?.getString(EntrySlotCoordinator.EXTRA_CENTRAL_KEY)
        ?: intent.getStringExtra(EntrySlotCoordinator.EXTRA_CENTRAL_KEY)
        ?: dataUri?.getQueryParameter("central"),
    )
    moduleId = (
      state?.getString(EntrySlotCoordinator.EXTRA_MODULE_ID)
        ?: intent.getStringExtra(EntrySlotCoordinator.EXTRA_MODULE_ID)
        ?: dataUri?.getQueryParameter("module")
        ?: ""
      ).trim()
    entryTitle = (
      state?.getString(EntrySlotCoordinator.EXTRA_MODULE_TITLE)
        ?: intent.getStringExtra(EntrySlotCoordinator.EXTRA_MODULE_TITLE)
        ?: moduleId
      ).trim().ifEmpty { "Ride" }
    subPath = EntrySlotCoordinator.normalizeSubPath(
      state?.getString(EntrySlotCoordinator.EXTRA_SUB_PATH)
        ?: intent.getStringExtra(EntrySlotCoordinator.EXTRA_SUB_PATH),
    )
  }

  private fun updateRecentsTaskDescription(title: String) {
    runCatching {
      val desc = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
        ActivityManager.TaskDescription.Builder().setLabel(title).build()
      } else {
        @Suppress("DEPRECATION")
        ActivityManager.TaskDescription(title)
      }
      setTaskDescription(desc)
    }
  }

  private fun isShellOrigin(uri: Uri?): Boolean {
    if (uri == null) return false
    val scheme = uri.scheme?.lowercase() ?: return false
    val host = uri.host?.lowercase() ?: return false
    if (scheme == "https" && host == RELEASE_SHELL_HOST) return true
    val dev = allowedDevOrigin ?: return false
    return "${scheme}://${uri.authority}" == dev
  }

  private fun openExternalUri(uri: Uri?) {
    if (uri == null) return
    val scheme = uri.scheme?.lowercase() ?: return
    if (scheme != "http" && scheme != "https" && scheme != "mailto" && scheme != "tel") return
    runCatching {
      startActivity(Intent(Intent.ACTION_VIEW, uri))
    }
  }

  private fun blockingHostProxy(): RideHostIpc.HostProxy? {
    hostProxy?.let { return it }
    runCatching { serviceConnectedLatch.get().await(5, TimeUnit.SECONDS) }
    return hostProxy
  }

  @SuppressLint("SetJavaScriptEnabled", "JavascriptInterface")
  override fun onCreate(savedInstanceState: Bundle?) {
    ensureDataDirectorySuffix()
    if (BuildConfig.DEBUG) {
      runCatching { WebView.setWebContentsDebuggingEnabled(true) }
    }
    RideWebViewSupport.applyTrueEdgeToEdge(this)
    super.onCreate(savedInstanceState)
    RideWebViewSupport.applyTrueEdgeToEdge(this)

    readEntryExtras(savedInstanceState)
    updateRecentsTaskDescription(entryTitle)

    fileChooserLauncher = registerForActivityResult(
      ActivityResultContracts.StartActivityForResult(),
    ) { result ->
      val cb = fileChooserCallback
      fileChooserCallback = null
      if (cb == null) return@registerForActivityResult
      val uris = if (result.resultCode == RESULT_OK) {
        val data = result.data
        when {
          data?.clipData != null -> {
            val clip = data.clipData!!
            Array(clip.itemCount) { idx -> clip.getItemAt(idx).uri }
          }
          data?.data != null -> arrayOf(data.data!!)
          else -> null
        }
      } else {
        null
      }
      cb.onReceiveValue(uris)
    }

    val wv = WebView(this).apply {
      layoutParams = ViewGroup.LayoutParams(
        ViewGroup.LayoutParams.MATCH_PARENT,
        ViewGroup.LayoutParams.MATCH_PARENT,
      )
      setBackgroundColor(Color.TRANSPARENT)
      settings.javaScriptEnabled = true
      settings.domStorageEnabled = true
      settings.mediaPlaybackRequiresUserGesture = false
      settings.setSupportMultipleWindows(true)
      settings.javaScriptCanOpenWindowsAutomatically = true
    }
    webView = wv
    setContentView(wv)
    webViewSession.attach(wv)
    wv.addJavascriptInterface(RideAndroidEntryHostBridge(), "RideAndroidEntryHost")

    wv.webViewClient = object : WebViewClient() {
      override fun shouldInterceptRequest(
        view: WebView,
        request: WebResourceRequest,
      ): WebResourceResponse? {
        val uri = request.url ?: return null
        if (uri.scheme?.equals("https", true) != true ||
          uri.host?.equals(RELEASE_SHELL_HOST, true) != true
        ) {
          return null
        }
        val proxy = blockingHostProxy() ?: return null
        val asset = runCatching { proxy.openShellAsset(uri.path ?: "/") }.getOrNull() ?: return null
        val cleanMime = asset.mimeType.substringBefore(';').trim()
        val encoding = if (
          cleanMime.startsWith("text/") ||
          cleanMime.contains("javascript") ||
          cleanMime.contains("json") ||
          cleanMime.contains("svg")
        ) {
          "utf-8"
        } else {
          null
        }
        val headers = mutableMapOf("Cache-Control" to "no-store")
        val csp = shellCsp
        if (cleanMime == "text/html" && csp.isNotBlank()) {
          headers["Content-Security-Policy"] = csp
        }
        return WebResourceResponse(
          cleanMime,
          encoding,
          200,
          "OK",
          headers,
          ParcelFileDescriptor.AutoCloseInputStream(asset.pfd),
        )
      }

      override fun shouldOverrideUrlLoading(
        view: WebView,
        request: WebResourceRequest,
      ): Boolean {
        if (!request.isForMainFrame) return false
        if (isShellOrigin(request.url)) return false
        openExternalUri(request.url)
        return true
      }

      override fun onRenderProcessGone(
        view: WebView,
        detail: RenderProcessGoneDetail,
      ): Boolean {
        (view.parent as? ViewGroup)?.removeView(view)
        view.destroy()
        webView = null
        if (!isFinishing && !isDestroyed) {
          finish()
        }
        return true
      }
    }

    wv.webChromeClient = object : WebChromeClient() {
      override fun onShowFileChooser(
        webView: WebView,
        filePathCallback: ValueCallback<Array<Uri>>,
        fileChooserParams: FileChooserParams,
      ): Boolean {
        fileChooserCallback?.onReceiveValue(null)
        fileChooserCallback = filePathCallback
        val intent = runCatching { fileChooserParams.createIntent() }.getOrElse {
          fileChooserCallback = null
          return false
        }
        return runCatching {
          fileChooserLauncher.launch(intent)
          true
        }.getOrElse {
          fileChooserCallback = null
          false
        }
      }

      override fun onCreateWindow(
        view: WebView,
        isDialog: Boolean,
        isUserGesture: Boolean,
        resultMsg: Message,
      ): Boolean {
        val hit = view.hitTestResult
        if (hit.extra != null) {
          openExternalUri(Uri.parse(hit.extra))
          return false
        }
        val transport = resultMsg.obj as? WebView.WebViewTransport ?: return false
        val tempWebView = WebView(view.context).apply {
          webViewClient = object : WebViewClient() {
            override fun shouldOverrideUrlLoading(
              temp: WebView,
              request: WebResourceRequest,
            ): Boolean {
              openExternalUri(request.url)
              temp.destroy()
              return true
            }
          }
        }
        transport.webView = tempWebView
        resultMsg.sendToTarget()
        return true
      }

      override fun onPermissionRequest(request: PermissionRequest) {
        val safe = request.resources.filter {
          it == PermissionRequest.RESOURCE_PROTECTED_MEDIA_ID
        }.toTypedArray()
        if (safe.isNotEmpty()) {
          request.grant(safe)
        } else {
          request.deny()
        }
      }
    }

    wv.setDownloadListener(DownloadListener { url, _, _, _, _ ->
      openExternalUri(Uri.parse(url))
    })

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

    val serviceIntent = Intent(this, RideHostService::class.java)
    isBound = bindService(
      serviceIntent,
      serviceConnection,
      Context.BIND_AUTO_CREATE or Context.BIND_IMPORTANT,
    )
  }

  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(intent)
    setIntent(intent)
    val prevCentralKey = centralKey
    val prevModuleId = moduleId
    val prevSubPath = subPath
    readEntryExtras(null)
    updateRecentsTaskDescription(entryTitle)
    if (centralKey != prevCentralKey || moduleId != prevModuleId) {
      // Slot was reassigned to a different module/central; recreate cleanly so
      // dedicatedEntry context and host registration match the new identity.
      recreate()
      return
    }
    if (subPath != prevSubPath && moduleId.isNotEmpty()) {
      val quotedModule = JSONObject.quote(moduleId)
      val quotedSub = JSONObject.quote(subPath)
      evaluateJs("window.__rideOnEntryNavigate && window.__rideOnEntryNavigate($quotedModule, $quotedSub);")
    }
  }

  override fun onSaveInstanceState(outState: Bundle) {
    super.onSaveInstanceState(outState)
    outState.putString(EntrySlotCoordinator.EXTRA_CENTRAL_KEY, centralKey)
    outState.putString(EntrySlotCoordinator.EXTRA_MODULE_ID, moduleId)
    outState.putString(EntrySlotCoordinator.EXTRA_MODULE_TITLE, entryTitle)
    outState.putString(EntrySlotCoordinator.EXTRA_SUB_PATH, subPath)
  }

  override fun onResume() {
    super.onResume()
    hostProxy?.let { proxy ->
      runCatching { proxy.notifyResumed(slotIndex) }
    }
    webViewSession.requestWebViewInsets()
  }

  override fun onWindowFocusChanged(hasFocus: Boolean) {
    super.onWindowFocusChanged(hasFocus)
    if (hasFocus) {
      webViewSession.requestWebViewInsets()
    }
  }

  override fun onDestroy() {
    fileChooserCallback?.onReceiveValue(null)
    fileChooserCallback = null
    if (isBound) {
      hostProxy?.let { proxy ->
        runCatching { proxy.unregisterClient(slotIndex, clientStub) }
      }
      runCatching { unbindService(serviceConnection) }
      isBound = false
    }
    hostProxy = null
    webViewSession.destroy()
    webView?.let { wv ->
      (wv.parent as? ViewGroup)?.removeView(wv)
      wv.destroy()
    }
    webView = null
    super.onDestroy()
  }
}

class EntryActivity0 : EntryHostActivity() {
  override val slotIndex: Int = 0
}

class EntryActivity1 : EntryHostActivity() {
  override val slotIndex: Int = 1
}

class EntryActivity2 : EntryHostActivity() {
  override val slotIndex: Int = 2
}

class EntryActivity3 : EntryHostActivity() {
  override val slotIndex: Int = 3
}
