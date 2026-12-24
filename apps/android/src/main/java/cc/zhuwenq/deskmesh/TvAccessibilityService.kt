package cc.zhuwenq.deskmesh

import android.accessibilityservice.AccessibilityService
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.graphics.Color
import android.graphics.PixelFormat
import android.view.Gravity
import android.view.InputDevice
import android.view.KeyEvent
import android.view.WindowManager
import android.view.accessibility.AccessibilityEvent
import android.widget.TextView
import android.widget.Toast
import java.lang.ref.WeakReference

internal fun isLocalDirection(deviceId: Int, source: Int, keyCode: Int): Boolean {
    // AOSP's HDMI-CEC stack reports a virtual keyboard ID even for the TV remote.
    return (deviceId > 0 || source == InputDevice.SOURCE_HDMI) &&
        keyCode in KeyEvent.KEYCODE_DPAD_UP..KeyEvent.KEYCODE_DPAD_CENTER
}

class TvAccessibilityService : AccessibilityService() {
    companion object {
        private var instance = WeakReference<TvAccessibilityService>(null)
        internal val connected get() = instance.get()
    }

    internal var session: RemoteSession? = null
        private set
    private var marker: TextView? = null
    private val screenOff = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) = stop()
    }

    override fun onServiceConnected() {
        instance = WeakReference(this)
        registerReceiver(screenOff, IntentFilter(Intent.ACTION_SCREEN_OFF), RECEIVER_NOT_EXPORTED)
    }

    internal fun start(apps: TvApps, allowed: Set<String>) {
        if (session != null || allowed.isEmpty()) return
        val current = RemoteSession(this, apps, allowed)
        session = current
        current.start { error ->
            if (session === current) {
                if (error != null) {
                    stop()
                    Toast.makeText(this, getString(R.string.error, error), Toast.LENGTH_LONG).show()
                } else {
                    showMarker()
                }
            }
        }
    }

    private fun showMarker() {
        val badge = TextView(this).apply {
            setText(R.string.session_marker)
            textSize = 12f
            setTextColor(Color.rgb(108, 244, 204))
            setBackgroundColor(Color.argb(200, 8, 19, 40))
            setPadding(16, 6, 16, 6)
            importantForAccessibility = android.view.View.IMPORTANT_FOR_ACCESSIBILITY_NO
        }
        val params = WindowManager.LayoutParams(
            WindowManager.LayoutParams.WRAP_CONTENT, WindowManager.LayoutParams.WRAP_CONTENT,
            WindowManager.LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
            WindowManager.LayoutParams.FLAG_NOT_TOUCHABLE or WindowManager.LayoutParams.FLAG_NOT_FOCUSABLE,
            PixelFormat.TRANSLUCENT,
        ).apply { gravity = Gravity.TOP or Gravity.END }
        runCatching {
            getSystemService(WindowManager::class.java)!!.addView(badge, params)
            marker = badge
        }.onFailure { stop() }
    }

    internal fun stop() {
        val current = session ?: return
        session = null
        current.close()
        marker?.let { getSystemService(WindowManager::class.java)?.removeView(it) }
        marker = null
    }

    override fun onKeyEvent(event: KeyEvent): Boolean {
        // Leave the event available to the user even when it ends the session.
        if (session != null && event.action == KeyEvent.ACTION_DOWN &&
            isLocalDirection(event.deviceId, event.source, event.keyCode) &&
            rootInActiveWindow?.packageName?.toString() != packageName
        ) {
            stop()
            Toast.makeText(this, R.string.session_ended, Toast.LENGTH_SHORT).show()
        }
        return false
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent?) = Unit
    override fun onInterrupt() = stop()

    override fun onUnbind(intent: Intent?): Boolean {
        if (connected === this) {
            instance.clear()
            unregisterReceiver(screenOff)
        }
        stop()
        return super.onUnbind(intent)
    }
}
