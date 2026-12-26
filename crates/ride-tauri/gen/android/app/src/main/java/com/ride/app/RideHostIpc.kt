package com.ride.app

import android.os.Binder
import android.os.IBinder
import android.os.Parcel
import android.os.ParcelFileDescriptor

object RideHostIpc {
  const val HOST_DESCRIPTOR = "com.ride.app.IRideHostService"
  const val CLIENT_DESCRIPTOR = "com.ride.app.IRideEntryClient"

  const val TX_REGISTER_CLIENT = IBinder.FIRST_CALL_TRANSACTION + 0
  const val TX_UNREGISTER_CLIENT = IBinder.FIRST_CALL_TRANSACTION + 1
  const val TX_NOTIFY_RESUMED = IBinder.FIRST_CALL_TRANSACTION + 2
  const val TX_INVOKE_RPC = IBinder.FIRST_CALL_TRANSACTION + 3
  const val TX_SUBSCRIBE_EVENTS = IBinder.FIRST_CALL_TRANSACTION + 4
  const val TX_OPEN_SHELL_ASSET = IBinder.FIRST_CALL_TRANSACTION + 5
  const val TX_OPEN_ENTRY_WINDOW = IBinder.FIRST_CALL_TRANSACTION + 6
  const val TX_FOCUS_MAIN_ACTIVITY = IBinder.FIRST_CALL_TRANSACTION + 7

  const val CLIENT_ON_RPC_RESULT = IBinder.FIRST_CALL_TRANSACTION + 0
  const val CLIENT_ON_HOST_EVENT = IBinder.FIRST_CALL_TRANSACTION + 1
  const val CLIENT_CLOSE_TASK = IBinder.FIRST_CALL_TRANSACTION + 2

  data class BootstrapResult(
    val shellBaseUrl: String,
    val shellCsp: String,
    val activeCentralKey: String,
    val centralMismatch: Boolean,
    val error: String = "",
  )

  data class AssetPipe(
    val mimeType: String,
    val pfd: ParcelFileDescriptor,
  )

  class HostProxy(private val remote: IBinder) {
    fun registerClient(
      slotIndex: Int,
      centralKey: String,
      moduleId: String,
      clientBinder: IBinder,
    ): BootstrapResult {
      val data = Parcel.obtain()
      val reply = Parcel.obtain()
      try {
        data.writeInterfaceToken(HOST_DESCRIPTOR)
        data.writeInt(slotIndex)
        data.writeString(centralKey)
        data.writeString(moduleId)
        data.writeStrongBinder(clientBinder)
        remote.transact(TX_REGISTER_CLIENT, data, reply, 0)
        reply.readException()
        val shellBaseUrl = reply.readString() ?: "https://entry.tauri.localhost"
        val shellCsp = reply.readString() ?: ""
        val activeCentralKey = reply.readString() ?: ""
        val centralMismatch = reply.readInt() != 0
        val error = reply.readString() ?: ""
        return BootstrapResult(shellBaseUrl, shellCsp, activeCentralKey, centralMismatch, error)
      } finally {
        reply.recycle()
        data.recycle()
      }
    }

    fun unregisterClient(slotIndex: Int, clientBinder: IBinder) {
      val data = Parcel.obtain()
      try {
        data.writeInterfaceToken(HOST_DESCRIPTOR)
        data.writeInt(slotIndex)
        data.writeStrongBinder(clientBinder)
        remote.transact(TX_UNREGISTER_CLIENT, data, null, IBinder.FLAG_ONEWAY)
      } finally {
        data.recycle()
      }
    }

    fun notifyResumed(slotIndex: Int) {
      val data = Parcel.obtain()
      try {
        data.writeInterfaceToken(HOST_DESCRIPTOR)
        data.writeInt(slotIndex)
        remote.transact(TX_NOTIFY_RESUMED, data, null, IBinder.FLAG_ONEWAY)
      } finally {
        data.recycle()
      }
    }

    fun invokeRpc(reqId: Long, method: String, argsJson: String, clientBinder: IBinder) {
      val data = Parcel.obtain()
      try {
        data.writeInterfaceToken(HOST_DESCRIPTOR)
        data.writeLong(reqId)
        data.writeString(method)
        data.writeString(argsJson)
        data.writeStrongBinder(clientBinder)
        remote.transact(TX_INVOKE_RPC, data, null, IBinder.FLAG_ONEWAY)
      } finally {
        data.recycle()
      }
    }

    fun subscribeEvents(slotIndex: Int, clientBinder: IBinder) {
      val data = Parcel.obtain()
      try {
        data.writeInterfaceToken(HOST_DESCRIPTOR)
        data.writeInt(slotIndex)
        data.writeStrongBinder(clientBinder)
        remote.transact(TX_SUBSCRIBE_EVENTS, data, null, IBinder.FLAG_ONEWAY)
      } finally {
        data.recycle()
      }
    }

    fun openShellAsset(path: String): AssetPipe? {
      val data = Parcel.obtain()
      val reply = Parcel.obtain()
      try {
        data.writeInterfaceToken(HOST_DESCRIPTOR)
        data.writeString(path)
        remote.transact(TX_OPEN_SHELL_ASSET, data, reply, 0)
        reply.readException()
        val found = reply.readInt() != 0
        if (!found) return null
        val mime = reply.readString() ?: "application/octet-stream"
        val pfd = reply.readFileDescriptor() ?: return null
        return AssetPipe(mime, pfd)
      } finally {
        reply.recycle()
        data.recycle()
      }
    }

    fun openEntryWindow(
      centralKey: String,
      moduleId: String,
      subPath: String,
      title: String,
    ): Boolean {
      val data = Parcel.obtain()
      val reply = Parcel.obtain()
      try {
        data.writeInterfaceToken(HOST_DESCRIPTOR)
        data.writeString(centralKey)
        data.writeString(moduleId)
        data.writeString(subPath)
        data.writeString(title)
        remote.transact(TX_OPEN_ENTRY_WINDOW, data, reply, 0)
        reply.readException()
        return reply.readInt() != 0
      } finally {
        reply.recycle()
        data.recycle()
      }
    }

    fun focusMainActivity(hashRoute: String) {
      val data = Parcel.obtain()
      try {
        data.writeInterfaceToken(HOST_DESCRIPTOR)
        data.writeString(hashRoute)
        remote.transact(TX_FOCUS_MAIN_ACTIVITY, data, null, IBinder.FLAG_ONEWAY)
      } finally {
        data.recycle()
      }
    }
  }

  class ClientProxy(private val remote: IBinder) {
    fun onRpcResult(reqId: Long, ok: Boolean, payloadJson: String): Boolean {
      val data = Parcel.obtain()
      return try {
        data.writeInterfaceToken(CLIENT_DESCRIPTOR)
        data.writeLong(reqId)
        data.writeInt(if (ok) 1 else 0)
        data.writeString(payloadJson)
        remote.transact(CLIENT_ON_RPC_RESULT, data, null, IBinder.FLAG_ONEWAY)
      } catch (_: Throwable) {
        false
      } finally {
        data.recycle()
      }
    }

    fun onHostEvent(frameJson: String): Boolean {
      val data = Parcel.obtain()
      return try {
        data.writeInterfaceToken(CLIENT_DESCRIPTOR)
        data.writeString(frameJson)
        remote.transact(CLIENT_ON_HOST_EVENT, data, null, IBinder.FLAG_ONEWAY)
      } catch (_: Throwable) {
        false
      } finally {
        data.recycle()
      }
    }

    fun closeTask(): Boolean {
      val data = Parcel.obtain()
      return try {
        data.writeInterfaceToken(CLIENT_DESCRIPTOR)
        remote.transact(CLIENT_CLOSE_TASK, data, null, IBinder.FLAG_ONEWAY)
      } catch (_: Throwable) {
        false
      } finally {
        data.recycle()
      }
    }
  }

  abstract class ClientStub : Binder() {
    abstract fun onRpcResult(reqId: Long, ok: Boolean, payloadJson: String)
    abstract fun onHostEvent(frameJson: String)
    abstract fun onCloseTask()

    override fun onTransact(code: Int, data: Parcel, reply: Parcel?, flags: Int): Boolean {
      return when (code) {
        INTERFACE_TRANSACTION -> {
          reply?.writeString(CLIENT_DESCRIPTOR)
          true
        }
        CLIENT_ON_RPC_RESULT -> {
          data.enforceInterface(CLIENT_DESCRIPTOR)
          val reqId = data.readLong()
          val ok = data.readInt() != 0
          val payload = data.readString() ?: "null"
          onRpcResult(reqId, ok, payload)
          true
        }
        CLIENT_ON_HOST_EVENT -> {
          data.enforceInterface(CLIENT_DESCRIPTOR)
          val frame = data.readString() ?: "{}"
          onHostEvent(frame)
          true
        }
        CLIENT_CLOSE_TASK -> {
          data.enforceInterface(CLIENT_DESCRIPTOR)
          onCloseTask()
          true
        }
        else -> super.onTransact(code, data, reply, flags)
      }
    }
  }
}
