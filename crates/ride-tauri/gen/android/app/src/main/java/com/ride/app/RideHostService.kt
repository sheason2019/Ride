package com.ride.app

import android.app.Service
import android.content.Intent
import android.os.Binder
import android.os.IBinder
import android.os.Parcel
import android.os.ParcelFileDescriptor
import android.util.Log
import org.json.JSONObject
import java.io.IOException
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors

class RideHostService : Service() {
  private companion object {
    const val TAG = "RideHostService"
    const val RELEASE_SHELL_BASE_URL = "https://entry.tauri.localhost"
    val assetPipeExecutor = Executors.newCachedThreadPool()
  }

  private data class ClientRecord(
    val slotIndex: Int,
    val centralKey: String,
    val moduleId: String,
    val binder: IBinder,
    val proxy: RideHostIpc.ClientProxy,
    var eventSubId: Long = 0L,
    val deathRecipient: IBinder.DeathRecipient,
  )

  private val clients = ConcurrentHashMap<IBinder, ClientRecord>()
  @Volatile private var lifecycleSubscribed = false

  override fun onCreate() {
    super.onCreate()
    RideWebViewSupport.persistMachineIdentifier(this)
    ensureCentralLifecycleSubscribed()
  }

  private fun ensureCentralLifecycleSubscribed() {
    if (lifecycleSubscribed) return
    val ok = runCatching {
      RideHostJni.nativeSubscribeCentralLifecycle(
        object : RideHostJni.CentralLifecycleListener {
          override fun onCentralLifecycle(noticeJson: String) {
            handleCentralLifecycle(noticeJson)
          }
        },
      )
    }.onFailure { err ->
      Log.e(TAG, "failed to subscribe central lifecycle", err)
    }.getOrDefault(false)
    if (ok) {
      lifecycleSubscribed = true
    } else {
      Log.e(TAG, "nativeSubscribeCentralLifecycle returned false")
    }
  }

  private fun handleCentralLifecycle(noticeJson: String) {
    val parsed = runCatching { JSONObject(noticeJson) }.onFailure { err ->
      Log.e(TAG, "malformed central lifecycle notice: $noticeJson", err)
    }.getOrNull() ?: return
    val kind = parsed.optString("kind")
    val activeKey = if (parsed.has("active_central_key") && !parsed.isNull("active_central_key")) {
      EntrySlotCoordinator.normalizeCentralKey(parsed.optString("active_central_key"))
    } else {
      null
    }
    val forgottenUrl = if (kind == "forgotten" && parsed.has("forgotten_url")) {
      EntrySlotCoordinator.normalizeCentralKey(parsed.optString("forgotten_url"))
    } else {
      null
    }
    closeClientsForCentral(activeKey, forgottenUrl)
    EntrySlotCoordinator.closeMismatchedTasks(
      this,
      activeCentralKey = activeKey,
      forgottenUrl = forgottenUrl,
      notifyClientClose = { slot, central, mod -> closeClientTarget(slot, central, mod) },
    )
  }

  private fun closeClientsForCentral(activeKey: String?, forgottenUrl: String?) {
    for (record in clients.values) {
      val matchesForgotten = forgottenUrl != null && record.centralKey == forgottenUrl
      val mismatchedActive = activeKey != null && record.centralKey != activeKey
      if (matchesForgotten || mismatchedActive) {
        record.proxy.closeTask()
      }
    }
  }

  private fun closeClientTarget(slotIndex: Int, centralKey: String, moduleId: String) {
    val normalizedCentral = EntrySlotCoordinator.normalizeCentralKey(centralKey)
    val normalizedModule = moduleId.trim()
    for (record in clients.values) {
      if (
        record.slotIndex == slotIndex &&
        record.centralKey == normalizedCentral &&
        record.moduleId == normalizedModule
      ) {
        record.proxy.closeTask()
      }
    }
  }

  private fun cleanupClient(binder: IBinder) {
    val removed = clients.remove(binder) ?: return
    val subId: Long
    synchronized(removed) {
      subId = removed.eventSubId
      removed.eventSubId = 0L
    }
    if (subId > 0L) {
      runCatching { RideHostJni.nativeUnsubscribeHostEvents(subId) }
    }
    runCatching { binder.unlinkToDeath(removed.deathRecipient, 0) }
  }

  private fun resolveBootstrap(centralKey: String): RideHostIpc.BootstrapResult {
    val infoRaw = RideHostJni.nativeBootstrapInfo()
    val info = runCatching { JSONObject(infoRaw) }.onFailure { err ->
      Log.e(TAG, "malformed nativeBootstrapInfo payload: $infoRaw", err)
    }.getOrNull()
    if (info == null) {
      return RideHostIpc.BootstrapResult(
        shellBaseUrl = RELEASE_SHELL_BASE_URL,
        shellCsp = "",
        activeCentralKey = "",
        centralMismatch = false,
        error = "invalid bootstrap metadata",
      )
    }
    if (info.has("error") && !info.isNull("error")) {
      val errObj = info.optJSONObject("error")
      val msg = errObj?.optString("message").orEmpty().ifEmpty { info.optString("error") }
      Log.e(TAG, "bootstrap error: $msg")
      return RideHostIpc.BootstrapResult(
        shellBaseUrl = RELEASE_SHELL_BASE_URL,
        shellCsp = "",
        activeCentralKey = "",
        centralMismatch = false,
        error = msg,
      )
    }
    val devUrl = info.optString("devUrl").takeIf { it.isNotBlank() && it != "null" }
    val csp = info.optString("csp").takeIf { it.isNotBlank() && it != "null" }.orEmpty()
    val activeKey = EntrySlotCoordinator.normalizeCentralKey(info.optString("activeCentralKey"))
    val shellBaseUrl = (devUrl ?: RELEASE_SHELL_BASE_URL).trimEnd('/')
    val mismatch = activeKey != EntrySlotCoordinator.normalizeCentralKey(centralKey)
    return RideHostIpc.BootstrapResult(
      shellBaseUrl = shellBaseUrl,
      shellCsp = csp,
      activeCentralKey = activeKey,
      centralMismatch = mismatch,
    )
  }

  private fun openShellAssetPipe(path: String): RideHostIpc.AssetPipe? {
    val packed = RideHostJni.nativeOpenShellAsset(path) ?: return null
    if (packed.size < 2) return null
    val mimeLen = ((packed[0].toInt() and 0xff) shl 8) or (packed[1].toInt() and 0xff)
    if (packed.size < 2 + mimeLen) return null
    val mime = String(packed, 2, mimeLen, Charsets.UTF_8)
    val bodyOffset = 2 + mimeLen
    val bodyLen = packed.size - bodyOffset
    val pipe = try {
      ParcelFileDescriptor.createPipe()
    } catch (err: IOException) {
      Log.e(TAG, "failed to create asset pipe for $path", err)
      return null
    }
    val readEnd = pipe[0]
    val writeEnd = pipe[1]
    assetPipeExecutor.execute {
      try {
        ParcelFileDescriptor.AutoCloseOutputStream(writeEnd).use { out ->
          out.write(packed, bodyOffset, bodyLen)
          out.flush()
        }
      } catch (_: IOException) {
        // WebView may abort loading early; ignore broken pipe.
      }
    }
    return RideHostIpc.AssetPipe(mime, readEnd)
  }

  private val binder = object : Binder() {
    override fun onTransact(code: Int, data: Parcel, reply: Parcel?, flags: Int): Boolean {
      return when (code) {
        INTERFACE_TRANSACTION -> {
          reply?.writeString(RideHostIpc.HOST_DESCRIPTOR)
          true
        }
        RideHostIpc.TX_REGISTER_CLIENT -> {
          data.enforceInterface(RideHostIpc.HOST_DESCRIPTOR)
          ensureCentralLifecycleSubscribed()
          val slotIndex = data.readInt()
          val centralKey = EntrySlotCoordinator.normalizeCentralKey(data.readString())
          val moduleId = data.readString().orEmpty().trim()
          val clientBinder = data.readStrongBinder()
          if (clientBinder != null) {
            cleanupClient(clientBinder)
            val deathRecipient = IBinder.DeathRecipient { cleanupClient(clientBinder) }
            val record = ClientRecord(
              slotIndex = slotIndex,
              centralKey = centralKey,
              moduleId = moduleId,
              binder = clientBinder,
              proxy = RideHostIpc.ClientProxy(clientBinder),
              deathRecipient = deathRecipient,
            )
            clients[clientBinder] = record
            runCatching { clientBinder.linkToDeath(deathRecipient, 0) }
          }
          val bootstrap = resolveBootstrap(centralKey)
          reply?.writeNoException()
          reply?.writeString(bootstrap.shellBaseUrl)
          reply?.writeString(bootstrap.shellCsp)
          reply?.writeString(bootstrap.activeCentralKey)
          reply?.writeInt(if (bootstrap.centralMismatch) 1 else 0)
          reply?.writeString(bootstrap.error)
          true
        }
        RideHostIpc.TX_UNREGISTER_CLIENT -> {
          data.enforceInterface(RideHostIpc.HOST_DESCRIPTOR)
          data.readInt() // slotIndex
          val clientBinder = data.readStrongBinder()
          if (clientBinder != null) {
            cleanupClient(clientBinder)
          }
          true
        }
        RideHostIpc.TX_NOTIFY_RESUMED -> {
          data.enforceInterface(RideHostIpc.HOST_DESCRIPTOR)
          val slotIndex = data.readInt()
          EntrySlotCoordinator.touchSlot(this@RideHostService, slotIndex)
          RideHostJni.nativeOnEntryResumed()
          true
        }
        RideHostIpc.TX_INVOKE_RPC -> {
          data.enforceInterface(RideHostIpc.HOST_DESCRIPTOR)
          val reqId = data.readLong()
          val method = data.readString().orEmpty()
          val argsJson = data.readString().orEmpty()
          val clientBinder = data.readStrongBinder()
          if (clientBinder != null) {
            val proxy = clients[clientBinder]?.proxy ?: RideHostIpc.ClientProxy(clientBinder)
            RideHostJni.nativeInvokeAsync(
              reqId,
              method,
              argsJson,
              object : RideHostJni.RpcCallback {
                override fun onResult(reqId: Long, ok: Boolean, payloadJson: String) {
                  proxy.onRpcResult(reqId, ok, payloadJson)
                }
              },
            )
          }
          true
        }
        RideHostIpc.TX_SUBSCRIBE_EVENTS -> {
          data.enforceInterface(RideHostIpc.HOST_DESCRIPTOR)
          data.readInt() // slotIndex
          val clientBinder = data.readStrongBinder()
          val record = clientBinder?.let { clients[it] }
          if (record != null) {
            val subId = RideHostJni.nativeSubscribeHostEvents(
              object : RideHostJni.EventListener {
                override fun onEvent(frameJson: String) {
                  if (!record.proxy.onHostEvent(frameJson)) {
                    cleanupClient(record.binder)
                  }
                }
              },
            )
            var staleSub = 0L
            synchronized(record) {
              if (clients[record.binder] !== record) {
                staleSub = subId
              } else {
                staleSub = record.eventSubId
                record.eventSubId = subId
              }
            }
            if (staleSub > 0L) {
              runCatching { RideHostJni.nativeUnsubscribeHostEvents(staleSub) }
            }
          }
          true
        }
        RideHostIpc.TX_OPEN_SHELL_ASSET -> {
          data.enforceInterface(RideHostIpc.HOST_DESCRIPTOR)
          val path = data.readString().orEmpty()
          val asset = openShellAssetPipe(path)
          reply?.writeNoException()
          if (asset == null) {
            reply?.writeInt(0)
          } else {
            reply?.writeInt(1)
            reply?.writeString(asset.mimeType)
            try {
              reply?.writeFileDescriptor(asset.pfd.fileDescriptor)
            } finally {
              runCatching { asset.pfd.close() }
            }
          }
          true
        }
        RideHostIpc.TX_OPEN_ENTRY_WINDOW -> {
          data.enforceInterface(RideHostIpc.HOST_DESCRIPTOR)
          val centralKey = data.readString().orEmpty()
          val moduleId = data.readString().orEmpty()
          val subPath = data.readString().orEmpty()
          val title = data.readString().orEmpty()
          val ok = EntrySlotCoordinator.openOrFocusEntry(
            this@RideHostService,
            centralKey,
            moduleId,
            title,
            subPath,
            notifyClientClose = { slot, central, mod -> closeClientTarget(slot, central, mod) },
          )
          reply?.writeNoException()
          reply?.writeInt(if (ok) 1 else 0)
          true
        }
        RideHostIpc.TX_FOCUS_MAIN_ACTIVITY -> {
          data.enforceInterface(RideHostIpc.HOST_DESCRIPTOR)
          val hashRoute = data.readString().orEmpty()
          EntrySlotCoordinator.focusMainActivity(this@RideHostService, hashRoute)
          true
        }
        else -> super.onTransact(code, data, reply, flags)
      }
    }
  }

  override fun onBind(intent: Intent?): IBinder = binder

  override fun onDestroy() {
    for (binderKey in clients.keys().toList()) {
      cleanupClient(binderKey)
    }
    super.onDestroy()
  }
}
