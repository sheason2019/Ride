package com.ride.app

import android.app.Application
import android.os.Build
import java.io.File

object RideHostJni {
  interface RpcCallback {
    fun onResult(reqId: Long, ok: Boolean, payloadJson: String)
  }

  interface EventListener {
    fun onEvent(frameJson: String)
  }

  interface CentralLifecycleListener {
    fun onCentralLifecycle(noticeJson: String)
  }

  init {
    val procName = currentProcessName()
    check(!procName.contains(":entry")) {
      "RideHostJni must never be loaded inside an isolated entry process ($procName)"
    }
    System.loadLibrary("ride_tauri_lib")
  }

  private fun currentProcessName(): String {
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
      return Application.getProcessName() ?: ""
    }
    return runCatching {
      File("/proc/self/cmdline").readText().substringBefore('\u0000').trim()
    }.getOrDefault("")
  }

  @JvmStatic external fun nativeBootstrapInfo(): String
  @JvmStatic external fun nativeOpenShellAsset(path: String): ByteArray?
  @JvmStatic external fun nativeOnEntryResumed()
  @JvmStatic external fun nativeInvokeAsync(
    reqId: Long,
    method: String,
    argsJson: String,
    callback: RpcCallback,
  )
  @JvmStatic external fun nativeSubscribeHostEvents(listener: EventListener): Long
  @JvmStatic external fun nativeUnsubscribeHostEvents(subId: Long)
  @JvmStatic external fun nativeSubscribeCentralLifecycle(listener: CentralLifecycleListener): Boolean
}
