package com.ride.app

import android.app.Activity
import android.app.ActivityManager
import android.content.Context
import android.content.Intent
import android.net.Uri

object EntrySlotCoordinator {
  const val SLOT_COUNT = 4
  const val EXTRA_SLOT_INDEX = "ride.entry.slotIndex"
  const val EXTRA_CENTRAL_KEY = "ride.entry.centralKey"
  const val EXTRA_MODULE_ID = "ride.entry.moduleId"
  const val EXTRA_MODULE_TITLE = "ride.entry.title"
  const val EXTRA_SUB_PATH = "ride.entry.subPath"
  const val EXTRA_MAIN_HASH_ROUTE = "ride.main.hashRoute"

  private const val PREFS_NAME = "ride_entry_slots"
  private const val KEY_PREFIX_LRU = "slot_lru_"

  val SLOT_CLASSES: Array<Class<out EntryHostActivity>> = arrayOf(
    EntryActivity0::class.java,
    EntryActivity1::class.java,
    EntryActivity2::class.java,
    EntryActivity3::class.java,
  )

  data class ActiveTaskEntry(
    val slotIndex: Int,
    val centralKey: String,
    val moduleId: String,
    val appTask: ActivityManager.AppTask,
  )

  fun normalizeCentralKey(raw: String?): String = raw?.trim().orEmpty()

  fun normalizeSubPath(raw: String?): String {
    val trimmed = raw?.trim().orEmpty()
    if (trimmed.isEmpty() || trimmed == "/") return "/"
    return if (trimmed.startsWith("/")) trimmed else "/$trimmed"
  }

  private fun prefs(context: Context) =
    context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

  fun touchSlot(context: Context, slotIndex: Int) {
    if (slotIndex !in 0 until SLOT_COUNT) return
    prefs(context).edit().putLong("$KEY_PREFIX_LRU$slotIndex", System.currentTimeMillis()).apply()
  }

  private fun lastUsedAt(context: Context, slotIndex: Int): Long =
    prefs(context).getLong("$KEY_PREFIX_LRU$slotIndex", 0L)

  private fun slotIndexForComponent(className: String?): Int? {
    if (className == null) return null
    val idx = SLOT_CLASSES.indexOfFirst { it.name == className }
    return if (idx >= 0) idx else null
  }

  private fun activeEntryTasks(context: Context): List<ActiveTaskEntry> {
    val am = context.getSystemService(Context.ACTIVITY_SERVICE) as? ActivityManager ?: return emptyList()
    val result = mutableListOf<ActiveTaskEntry>()
    for (task in am.appTasks) {
      val info = runCatching { task.taskInfo }.getOrNull() ?: continue
      val baseIntent = info.baseIntent ?: continue
      val componentName = baseIntent.component?.className ?: continue
      val slot = slotIndexForComponent(componentName) ?: continue
      val dataUri = baseIntent.data
      val central = normalizeCentralKey(
        dataUri?.getQueryParameter("central") ?: baseIntent.getStringExtra(EXTRA_CENTRAL_KEY),
      )
      val moduleId = (
        dataUri?.getQueryParameter("module") ?: baseIntent.getStringExtra(EXTRA_MODULE_ID)
      )?.trim().orEmpty()
      result.add(ActiveTaskEntry(slot, central, moduleId, task))
    }
    return result
  }

  fun buildEntryIntent(
    context: Context,
    slotIndex: Int,
    centralKey: String,
    moduleId: String,
    title: String,
    subPath: String,
  ): Intent {
    val uri = Uri.Builder()
      .scheme("ride-entry")
      .authority("slot")
      .appendPath(slotIndex.toString())
      .appendQueryParameter("central", centralKey)
      .appendQueryParameter("module", moduleId)
      .build()
    var flags = Intent.FLAG_ACTIVITY_NEW_DOCUMENT
    if (context !is Activity) {
      flags = flags or Intent.FLAG_ACTIVITY_NEW_TASK
    }
    return Intent(context, SLOT_CLASSES[slotIndex]).apply {
      action = Intent.ACTION_VIEW
      data = uri
      this.flags = flags
      putExtra(EXTRA_SLOT_INDEX, slotIndex)
      putExtra(EXTRA_CENTRAL_KEY, centralKey)
      putExtra(EXTRA_MODULE_ID, moduleId)
      putExtra(EXTRA_MODULE_TITLE, title)
      putExtra(EXTRA_SUB_PATH, subPath)
    }
  }

  fun allocateSlot(
    context: Context,
    rawCentralKey: String,
    rawModuleId: String,
    notifyClientClose: ((Int, String, String) -> Unit)? = null,
  ): Int {
    val moduleId = rawModuleId.trim()
    if (moduleId.isEmpty()) return -1
    val centralKey = normalizeCentralKey(rawCentralKey)

    val tasks = activeEntryTasks(context)
    val existing = tasks.firstOrNull {
      it.centralKey == centralKey && it.moduleId == moduleId
    }
    val chosenSlot = if (existing != null) {
      existing.slotIndex
    } else {
      val occupiedSlots = tasks.map { it.slotIndex }.toSet()
      val freeSlot = (0 until SLOT_COUNT).firstOrNull { it !in occupiedSlots }
      if (freeSlot != null) {
        freeSlot
      } else {
        val victim = tasks.minByOrNull { lastUsedAt(context, it.slotIndex) } ?: return -1
        notifyClientClose?.invoke(victim.slotIndex, victim.centralKey, victim.moduleId)
        runCatching { victim.appTask.finishAndRemoveTask() }
        victim.slotIndex
      }
    }

    touchSlot(context, chosenSlot)
    return chosenSlot
  }

  fun openOrFocusEntry(
    context: Context,
    rawCentralKey: String,
    rawModuleId: String,
    rawTitle: String,
    rawSubPath: String,
    notifyClientClose: ((Int, String, String) -> Unit)? = null,
  ): Boolean {
    val moduleId = rawModuleId.trim()
    if (moduleId.isEmpty()) return false
    val centralKey = normalizeCentralKey(rawCentralKey)
    val subPath = normalizeSubPath(rawSubPath)
    val title = rawTitle.trim().ifEmpty { moduleId }
    val chosenSlot = allocateSlot(context, centralKey, moduleId, notifyClientClose)
    if (chosenSlot !in 0 until SLOT_COUNT) return false
    val intent = buildEntryIntent(context, chosenSlot, centralKey, moduleId, title, subPath)
    return runCatching {
      context.startActivity(intent)
      true
    }.getOrDefault(false)
  }

  fun closeMismatchedTasks(
    context: Context,
    activeCentralKey: String?,
    forgottenUrl: String?,
    notifyClientClose: (Int, String, String) -> Unit,
  ) {
    val normalizedActive = activeCentralKey?.let { normalizeCentralKey(it) }
    val normalizedForgotten = forgottenUrl?.let { normalizeCentralKey(it) }
    for (entry in activeEntryTasks(context)) {
      val matchesForgotten = normalizedForgotten != null && entry.centralKey == normalizedForgotten
      val mismatchedActive = normalizedActive != null && entry.centralKey != normalizedActive
      if (matchesForgotten || mismatchedActive) {
        notifyClientClose(entry.slotIndex, entry.centralKey, entry.moduleId)
        runCatching { entry.appTask.finishAndRemoveTask() }
      }
    }
  }

  fun focusMainActivity(context: Context, hashRoute: String) {
    val intent = Intent(context, MainActivity::class.java).apply {
      flags = Intent.FLAG_ACTIVITY_NEW_TASK or
        Intent.FLAG_ACTIVITY_REORDER_TO_FRONT or
        Intent.FLAG_ACTIVITY_SINGLE_TOP
      putExtra(EXTRA_MAIN_HASH_ROUTE, hashRoute)
    }
    runCatching { context.startActivity(intent) }
  }
}
