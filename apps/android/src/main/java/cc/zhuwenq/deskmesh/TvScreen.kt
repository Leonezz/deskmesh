package cc.zhuwenq.deskmesh

import android.accessibilityservice.AccessibilityService
import android.accessibilityservice.GestureDescription
import android.app.KeyguardManager
import android.graphics.Bitmap
import android.graphics.Path
import android.graphics.Rect
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.util.Base64
import android.view.WindowManager
import android.view.accessibility.AccessibilityNodeInfo
import androidx.annotation.RequiresApi
import java.io.ByteArrayOutputStream
import java.util.concurrent.CompletableFuture
import java.util.concurrent.TimeUnit
import org.json.JSONArray
import org.json.JSONObject
import kotlin.math.roundToInt

internal fun tvKey(key: String): Int = when (key.lowercase().removePrefix("dpad_")) {
    "up" -> AccessibilityService.GLOBAL_ACTION_DPAD_UP
    "down" -> AccessibilityService.GLOBAL_ACTION_DPAD_DOWN
    "left" -> AccessibilityService.GLOBAL_ACTION_DPAD_LEFT
    "right" -> AccessibilityService.GLOBAL_ACTION_DPAD_RIGHT
    "center", "enter", "ok" -> AccessibilityService.GLOBAL_ACTION_DPAD_CENTER
    "back" -> AccessibilityService.GLOBAL_ACTION_BACK
    "home" -> AccessibilityService.GLOBAL_ACTION_HOME
    else -> throw Denied("invalid_key", "Use one TV direction, center, back or home")
}

internal fun pixel(fraction: Double, size: Int): Float {
    if (fraction !in 0.0..1.0 || size < 1) throw Denied("invalid_coordinate", "Use coordinates between 0 and 1")
    return (fraction * (size - 1)).toFloat()
}

/** Calls are serialized on a worker by the Rust handler. Android delivers
 * gesture and screenshot results on the main thread. */
internal class TvScreen(
    private val service: AccessibilityService,
    private val allowed: Set<String>,
    private val checkActive: () -> Unit,
) {
    private data class Target(val node: AccessibilityNodeInfo, val label: String, val bounds: Rect)
    private val targets = mutableMapOf<Int, Target>()
    private var nextId = 1
    private val display get() = service.getSystemService(WindowManager::class.java)!!.maximumWindowMetrics.bounds

    fun activePackage(): String? = service.rootInActiveWindow?.packageName?.toString()?.takeIf { it in allowed }

    private fun root(): AccessibilityNodeInfo {
        checkActive()
        val root = service.rootInActiveWindow
        if (root == null || root.packageName?.toString() !in allowed ||
            service.getSystemService(KeyguardManager::class.java)!!.isDeviceLocked) {
            throw Denied("window_not_allowed", "Open a selected app with android_device launch_app")
        }
        if (root.findFocus(AccessibilityNodeInfo.FOCUS_INPUT)?.let { sensitive(it) } == true) {
            throw Denied("sensitive_window", "Local interaction required")
        }
        return root
    }

    private fun sensitive(node: AccessibilityNodeInfo) =
        node.isPassword || (Build.VERSION.SDK_INT >= 34 && node.isAccessibilityDataSensitive)

    @Suppress("DEPRECATION")
    private fun checked(node: AccessibilityNodeInfo) = if (Build.VERSION.SDK_INT >= 36) {
        node.checked == AccessibilityNodeInfo.CHECKED_STATE_TRUE
    } else {
        node.isChecked
    }

    private fun label(node: AccessibilityNodeInfo): String =
        (node.text?.takeIf { it.isNotBlank() } ?: node.contentDescription ?: node.hintText ?: "")
            .take(256).toString()

    private fun sameWindow(before: AccessibilityNodeInfo) {
        val now = root()
        if (now.windowId != before.windowId || now.packageName != before.packageName) {
            throw Denied("window_changed", "The app changed. Observe again")
        }
    }

    private fun elements(root: AccessibilityNodeInfo, bounds: Rect): JSONArray {
        val result = JSONArray()
        val queue = ArrayDeque<AccessibilityNodeInfo>()
        queue.add(root)
        val until = SystemClock.uptimeMillis() + 2500
        var visited = 0
        while (queue.isNotEmpty() && visited++ < 768 && result.length() < 256 &&
            SystemClock.uptimeMillis() < until) {
            val node = queue.removeFirst()
            if (node.packageName != root.packageName || sensitive(node)) continue
            for (i in 0 until minOf(node.childCount, 768 - queue.size)) {
                node.getChild(i)?.let(queue::addLast)
            }
            if (!node.isVisibleToUser) continue
            val label = label(node)
            if (label.isBlank() && !node.isClickable && !node.isFocused && !node.isEditable) continue
            val rect = Rect().also(node::getBoundsInScreen)
            if (!rect.intersect(bounds)) continue
            val id = nextId++
            targets[id] = Target(node, label, rect)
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
        val root = root()
        val mode = request.getString("mode")
        val bounds = display
        targets.clear()
        val nodes = if (mode == "image") JSONArray() else elements(root, bounds)
        val observation = JSONObject().put("elements", nodes)
            .put("fallback_to_vision", nodes.length() == 0)
            .put("width", bounds.width()).put("height", bounds.height())
        if (mode != "tree") {
            // On API 33 only whole-display capture exists. Never expose overlays or other apps.
            if (Build.VERSION.SDK_INT >= 34) {
                val maxWidth = request.optInt("max_width", 1280).coerceIn(1, 1920)
                sameWindow(root)
                capture(root.windowId, maxWidth, observation)
            } else if (mode == "image") {
                throw Denied("screenshot_unavailable", "Window capture requires Android 14. Use tree")
            }
        }
        sameWindow(root)
        return response("observation").put("observation", observation)
    }

    @RequiresApi(34)
    private fun capture(window: Int, maxWidth: Int, result: JSONObject) {
        val future = CompletableFuture<AccessibilityService.ScreenshotResult>()
        service.takeScreenshotOfWindow(window, service.mainExecutor, object : AccessibilityService.TakeScreenshotCallback {
            override fun onSuccess(screenshot: AccessibilityService.ScreenshotResult) {
                if (!future.complete(screenshot)) screenshot.hardwareBuffer.close()
            }
            override fun onFailure(code: Int) {
                future.completeExceptionally(Denied("screenshot_unavailable", "Window capture failed ($code). Use tree"))
            }
        })
        val shot = try {
            future.get(4, TimeUnit.SECONDS)
        } catch (e: Exception) {
            future.cancel(false)
            throw e.cause as? Denied ?: Denied("screenshot_timeout", "Window capture timed out")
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

    fun perform(action: JSONObject): JSONObject {
        val root = root()
        val kind = action.getString("action")
        val ok = when (kind) {
            "hotkey" -> {
                val keys = action.getJSONArray("keys")
                if (keys.length() != 1) throw Denied("invalid_key", "Provide exactly one TV key")
                sameWindow(root)
                service.performGlobalAction(tvKey(keys.getString(0)))
            }
            "type_text" -> {
                val text = action.getString("text")
                val input = root.findFocus(AccessibilityNodeInfo.FOCUS_INPUT)
                if (text.length > 4096 || input == null || !input.isEditable || sensitive(input) ||
                    input.packageName != root.packageName || !input.isVisibleToUser) {
                    throw Denied("no_editable_focus", "Focus an editable, non-password field first")
                }
                sameWindow(root)
                input.performAction(AccessibilityNodeInfo.ACTION_SET_TEXT, Bundle().apply {
                    putCharSequence(AccessibilityNodeInfo.ACTION_ARGUMENT_SET_TEXT_CHARSEQUENCE, text)
                })
            }
            "click" -> if (!action.isNull("element_id")) {
                clickElement(root, action.getInt("element_id"))
            } else gesture(root, action, false)
            "drag" -> gesture(root, action, true)
            else -> false
        }
        targets.clear()
        if (!ok) throw Denied("action_failed", "Android did not accept the action")
        return response("ui_action_done").put("ok", true)
    }

    private fun clickElement(root: AccessibilityNodeInfo, id: Int): Boolean {
        val target = targets[id] ?: throw Denied("stale_element", "Observe the app before clicking")
        var node = target.node
        val bounds = Rect()
        if (!node.refresh() || !node.isVisibleToUser || !node.isEnabled || sensitive(node) ||
            node.windowId != root.windowId || node.packageName != root.packageName ||
            label(node) != target.label || !bounds.also(node::getBoundsInScreen).intersect(display) ||
            bounds != target.bounds) {
            throw Denied("stale_element", "The element changed. Observe again")
        }
        // Text labels are often nested in a clickable TV row.
        repeat(8) {
            if (node.windowId != root.windowId || node.packageName != root.packageName || sensitive(node)) return false
            if (node.isClickable && node.isEnabled) {
                sameWindow(root)
                return node.performAction(AccessibilityNodeInfo.ACTION_CLICK)
            }
            node = node.parent ?: return false
        }
        return false
    }

    private fun gesture(root: AccessibilityNodeInfo, action: JSONObject, drag: Boolean): Boolean {
        val display = display
        val path = Path()
        val window = Rect().also(root::getBoundsInScreen)
        val area = Rect()
        fun point(prefix: String, start: Boolean) {
            val x = pixel(action.optDouble(prefix + "x"), display.width())
            val y = pixel(action.optDouble(prefix + "y"), display.height())
            if (!window.contains(x.toInt(), y.toInt())) throw Denied("invalid_coordinate", "Outside the app")
            if (start) area.set(x.toInt(), y.toInt(), x.toInt() + 1, y.toInt() + 1)
            else area.union(x.toInt(), y.toInt(), x.toInt() + 1, y.toInt() + 1)
            if (start) path.moveTo(x, y) else path.lineTo(x, y)
        }
        point(if (drag) "from_" else "", true)
        if (drag) point("to_", false)
        val gesture = GestureDescription.Builder().addStroke(
            GestureDescription.StrokeDescription(path, 0, if (drag) 400 else 60),
        ).build()
        val done = CompletableFuture<Boolean>()
        sameWindow(root)
        // A display gesture could otherwise land on a keyboard or an overlay.
        val windows = service.windows
        val app = windows.firstOrNull { it.id == root.windowId }
            ?: throw Denied("window_changed", "Observe the app again")
        if (windows.any { it.layer > app.layer && Rect.intersects(area, Rect().also(it::getBoundsInScreen)) }) {
            throw Denied("window_covered", "Another window covers this area")
        }
        checkActive()
        val sent = service.dispatchGesture(gesture, object : AccessibilityService.GestureResultCallback() {
            override fun onCompleted(gestureDescription: GestureDescription?) { done.complete(true) }
            override fun onCancelled(gestureDescription: GestureDescription?) { done.complete(false) }
        }, null)
        return sent && done.get(3, TimeUnit.SECONDS)
    }
}
