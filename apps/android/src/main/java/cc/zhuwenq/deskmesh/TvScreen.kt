package cc.zhuwenq.deskmesh

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.graphics.Bitmap
import android.graphics.Path
import android.graphics.Rect
import android.os.Bundle
import android.os.SystemClock
import android.util.Base64
import android.view.Display
import android.view.WindowManager
import android.view.accessibility.AccessibilityNodeInfo
import android.view.accessibility.AccessibilityWindowInfo
import java.io.ByteArrayOutputStream
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import kotlin.math.roundToInt
import org.json.JSONArray
import org.json.JSONObject

internal fun tvKey(key: String): Int = when (key.lowercase().removePrefix("dpad_")) {
    "up" -> AccessibilityService.GLOBAL_ACTION_DPAD_UP
    "down" -> AccessibilityService.GLOBAL_ACTION_DPAD_DOWN
    "left" -> AccessibilityService.GLOBAL_ACTION_DPAD_LEFT
    "right" -> AccessibilityService.GLOBAL_ACTION_DPAD_RIGHT
    "center", "enter", "ok", "select" -> AccessibilityService.GLOBAL_ACTION_DPAD_CENTER
    "back", "escape", "esc" -> AccessibilityService.GLOBAL_ACTION_BACK
    "home" -> AccessibilityService.GLOBAL_ACTION_HOME
    "recents", "recent", "app_switch" -> AccessibilityService.GLOBAL_ACTION_RECENTS
    "notifications" -> AccessibilityService.GLOBAL_ACTION_NOTIFICATIONS
    "quick_settings" -> AccessibilityService.GLOBAL_ACTION_QUICK_SETTINGS
    "power_dialog" -> AccessibilityService.GLOBAL_ACTION_POWER_DIALOG
    "lock_screen" -> AccessibilityService.GLOBAL_ACTION_LOCK_SCREEN
    "all_apps", "apps" -> AccessibilityService.GLOBAL_ACTION_ACCESSIBILITY_ALL_APPS
    else -> throw Denied(
        "invalid_key",
        "Use up, down, left, right, center, back, home, recents, notifications, quick_settings, power_dialog, lock_screen or all_apps",
    )
}

internal fun pixel(fraction: Double, size: Int): Float {
    if (fraction !in 0.0..1.0 || size < 1) throw Denied("invalid_coordinate", "Use coordinates between 0 and 1")
    return (fraction * (size - 1)).toFloat()
}

/** Global multi-window accessibility observer and input dispatcher for Android 13+.
 * Calls are serialized on a worker by the Rust handler; Android delivers gesture
 * and screenshot results on the main thread. */
internal class TvScreen(
    private val service: AccessibilityService,
    private val checkActive: () -> Unit,
) {
    private data class Target(val node: AccessibilityNodeInfo, val bounds: Rect)
    private val targets = mutableMapOf<Int, Target>()
    private var nextId = 1
    private val display get() = service.getSystemService(WindowManager::class.java)!!.maximumWindowMetrics.bounds

    fun activePackage(): String? = service.rootInActiveWindow?.packageName?.toString()

    private fun interactiveRoots(): List<AccessibilityNodeInfo> {
        val roots = service.windows.orEmpty()
            .sortedByDescending { it.layer }
            .mapNotNull { win ->
                val node = win.root ?: return@mapNotNull null
                if (win.type == AccessibilityWindowInfo.TYPE_ACCESSIBILITY_OVERLAY &&
                    node.packageName?.toString() == service.packageName
                ) {
                    null
                } else {
                    node
                }
            }
        return if (roots.isNotEmpty()) roots else listOfNotNull(service.rootInActiveWindow)
    }

    private fun checked(node: AccessibilityNodeInfo) = if (android.os.Build.VERSION.SDK_INT >= 36) {
        node.checked == AccessibilityNodeInfo.CHECKED_STATE_TRUE
    } else {
        @Suppress("DEPRECATION")
        node.isChecked
    }

    private fun label(node: AccessibilityNodeInfo): String = if (node.isPassword) {
        (node.contentDescription ?: node.hintText ?: "").take(256).toString()
    } else {
        (node.text?.takeIf { it.isNotBlank() } ?: node.contentDescription ?: node.hintText ?: "")
            .take(256).toString()
    }

    private fun elements(roots: List<AccessibilityNodeInfo>, bounds: Rect): JSONArray {
        val result = JSONArray()
        val queue = ArrayDeque<AccessibilityNodeInfo>()
        for (root in roots) queue.addLast(root)
        val until = SystemClock.uptimeMillis() + 2500
        var visited = 0
        while (queue.isNotEmpty() && visited++ < 1024 && result.length() < 320 &&
            SystemClock.uptimeMillis() < until) {
            val node = queue.removeFirst()
            for (i in 0 until minOf(node.childCount, 1024 - queue.size)) {
                node.getChild(i)?.let(queue::addLast)
            }
            if (!node.isVisibleToUser) continue
            val label = label(node)
            if (label.isBlank() && !node.isClickable && !node.isFocused && !node.isEditable) continue
            val rect = Rect().also(node::getBoundsInScreen)
            if (!rect.intersect(bounds)) continue
            val id = nextId++
            targets[id] = Target(node, rect)
            val normalized = JSONObject()
                .put("x", rect.left.toDouble() / bounds.width())
                .put("y", rect.top.toDouble() / bounds.height())
                .put("width", rect.width().toDouble() / bounds.width())
                .put("height", rect.height().toDouble() / bounds.height())
            result.put(JSONObject()
                .put("id", id).put("rect", normalized)
                .put("role", node.className?.toString()?.substringAfterLast('.') ?: "View")
                .put("label", label).put("enabled", node.isEnabled)
                .put("focused", node.isFocused).put("selected", node.isSelected || checked(node)))
        }
        return result
    }

    fun observe(request: JSONObject): JSONObject {
        checkActive()
        val mode = request.getString("mode")
        val bounds = display
        targets.clear()
        val nodes = if (mode == "image") JSONArray() else elements(interactiveRoots(), bounds)
        val observation = JSONObject().put("elements", nodes)
            .put("fallback_to_vision", nodes.length() == 0)
            .put("width", bounds.width()).put("height", bounds.height())
        if (mode != "tree") {
            val maxWidth = if (request.isNull("max_width")) 1280 else request.optInt("max_width", 1280).coerceIn(1, 1920)
            checkActive()
            captureDisplay(maxWidth, observation)
        }
        checkActive()
        return response("observation").put("observation", observation)
    }

    private fun captureDisplay(maxWidth: Int, result: JSONObject) {
        val future = CompletableFuture<AccessibilityService.ScreenshotResult>()
        service.takeScreenshot(
            Display.DEFAULT_DISPLAY,
            service.mainExecutor,
            object : AccessibilityService.TakeScreenshotCallback {
                override fun onSuccess(screenshot: AccessibilityService.ScreenshotResult) {
                    if (!future.complete(screenshot)) screenshot.hardwareBuffer.close()
                }
                override fun onFailure(code: Int) {
                    future.completeExceptionally(Denied("screenshot_unavailable", "Display capture failed ($code). Use tree"))
                }
            },
        )
        val shot = try {
            future.get(4, TimeUnit.SECONDS)
        } catch (e: Exception) {
            future.cancel(false)
            throw e.cause as? Denied ?: Denied("screenshot_timeout", "Display capture timed out")
        }
        val image = shot.hardwareBuffer.use {
            Bitmap.wrapHardwareBuffer(it, shot.colorSpace)?.copy(Bitmap.Config.ARGB_8888, false)
                ?: throw Denied("screenshot_unavailable", "Missing screenshot buffer")
        }
        val width = minOf(maxWidth, image.width)
        val height = (image.height.toDouble() * width / image.width).roundToInt().coerceAtLeast(1)
        val scaled = Bitmap.createScaledBitmap(image, width, height, true)
        try {
            val output = ByteArrayOutputStream()
            check(scaled.compress(Bitmap.CompressFormat.PNG, 100, output))
            if (output.size() > 9 * 1024 * 1024) throw Denied("image_too_large", "Request a smaller max_width")
            result.put("image_base64", Base64.encodeToString(output.toByteArray(), Base64.NO_WRAP))
                .put("width", width).put("height", height)
        } finally {
            if (scaled !== image) scaled.recycle()
            image.recycle()
        }
    }

    private fun findEditableFocus(): AccessibilityNodeInfo? {
        val activeFocus = service.rootInActiveWindow?.findFocus(AccessibilityNodeInfo.FOCUS_INPUT)
        if (activeFocus != null && activeFocus.isEditable) return activeFocus
        val roots = interactiveRoots()
        for (root in roots) {
            val focused = root.findFocus(AccessibilityNodeInfo.FOCUS_INPUT)
            if (focused != null && focused.isEditable) return focused
        }
        val queue = ArrayDeque<AccessibilityNodeInfo>()
        for (root in roots) queue.addLast(root)
        var visited = 0
        while (queue.isNotEmpty() && visited++ < 512) {
            val node = queue.removeFirst()
            if (node.isVisibleToUser && node.isFocused && node.isEditable) return node
            for (i in 0 until minOf(node.childCount, 512 - queue.size)) {
                node.getChild(i)?.let(queue::addLast)
            }
        }
        return null
    }

    fun perform(action: JSONObject): JSONObject {
        checkActive()
        val kind = action.getString("action")
        val ok = when (kind) {
            "hotkey" -> {
                val keys = action.getJSONArray("keys")
                if (keys.length() !in 1..16) {
                    throw Denied("invalid_key", "Provide 1 to 16 Android keys")
                }
                var allOk = true
                for (i in 0 until keys.length()) {
                    checkActive()
                    if (!service.performGlobalAction(tvKey(keys.getString(i)))) allOk = false
                    if (i + 1 < keys.length()) SystemClock.sleep(80)
                }
                allOk
            }
            "type_text" -> {
                val text = action.getString("text")
                if (text.length > 8192) {
                    throw Denied("text_too_long", "Text exceeds 8192 characters")
                }
                val input = findEditableFocus()
                    ?: throw Denied("no_editable_focus", "Focus an editable input field first")
                checkActive()
                input.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, Bundle().apply {
                    putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, text)
                })
            }
            "click" -> if (!action.isNull("element_id")) {
                clickElement(action.getInt("element_id"))
            } else gesture(action, false)
            "drag" -> gesture(action, true)
            else -> false
        }
        targets.clear()
        if (!ok) throw Denied("action_failed", "Android did not accept the action")
        return response("ui_action_done").put("ok", true)
    }

    private fun clickElement(id: Int): Boolean {
        val target = targets[id] ?: throw Denied("stale_element", "Observe the screen before clicking")
        val root = target.node
        if (root.refresh() && root.isVisibleToUser && root.isEnabled) {
            var current: AccessibilityNodeInfo? = root
            var depth = 0
            while (current != null && depth++ < 8) {
                if (current.isClickable && current.isEnabled) {
                    checkActive()
                    if (current.performAction(AccessibilityNodeInfo.ACTION_CLICK)) return true
                    break
                }
                current = current.parent
            }
        }
        return dispatchTap(target.bounds.exactCenterX(), target.bounds.exactCenterY())
    }

    private fun dispatchTap(rawX: Float, rawY: Float): Boolean {
        val bounds = display
        val maxX = (bounds.width() - 1).coerceAtLeast(0).toFloat()
        val maxY = (bounds.height() - 1).coerceAtLeast(0).toFloat()
        val x = rawX.coerceIn(0f, maxX)
        val y = rawY.coerceIn(0f, maxY)
        val path = Path().apply { moveTo(x, y) }
        return dispatchPath(path, 60)
    }

    private fun gesture(action: JSONObject, drag: Boolean): Boolean {
        val bounds = display
        val path = Path()
        fun point(prefix: String, start: Boolean) {
            val x = pixel(action.optDouble(prefix + "x"), bounds.width())
            val y = pixel(action.optDouble(prefix + "y"), bounds.height())
            if (start) path.moveTo(x, y) else path.lineTo(x, y)
        }
        point(if (drag) "from_" else "", true)
        if (drag) point("to_", false)
        return dispatchPath(path, if (drag) 400 else 60)
    }

    private fun dispatchPath(path: Path, durationMs: Long): Boolean {
        val gesture = GestureDescription.Builder().addStroke(
            GestureDescription.StrokeDescription(path, 0, durationMs),
        ).build()
        val done = CompletableFuture<Boolean>()
        checkActive()
        val sent = service.dispatchGesture(gesture, object : AccessibilityService.GestureResultCallback() {
            override fun onCompleted(gestureDescription: GestureDescription?) { done.complete(true) }
            override fun onCancelled(gestureDescription: GestureDescription?) { done.complete(false) }
        }, null)
        return sent && done.get(3, TimeUnit.SECONDS)
    }
}
