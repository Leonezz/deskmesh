package cc.zhuwenq.deskmesh

import android.accessibilityservice.AccessibilityService
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.graphics.Color
import android.graphics.PixelFormat
import android.net.ConnectivityManager
import android.net.Network
import android.view.Gravity
import android.view.WindowManager
import android.view.accessibility.AccessibilityEvent
import android.widget.TextView
import android.widget.Toast
import java.lang.ref.WeakReference

class TvAccessibilityService : AccessibilityService() {
    companion object {
        private var instance = WeakReference<TvAccessibilityService>(null)
        internal val connected get() = instance.get()
    }

    internal var session: RemoteSession? = null
        private set
    private var marker: TextView? = null
    private var networkCallbackRegistered = false
    private val screenReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context, intent: Intent) {
            when (intent.action) {
                Intent.ACTION_SCREEN_OFF -> {
                    if (!TvApps(this@TvAccessibilityService).alwaysOn) stop()
                }
                Intent.ACTION_SCREEN_ON -> ensurePersistentSession()
            }
        }
    }
    private val networkCallback = object : ConnectivityManager.NetworkCallback() {
        override fun onAvailable(network: Network) {
            mainExecutor.execute {
                if (connected !== this@TvAccessibilityService) return@execute
                val apps = TvApps(this@TvAccessibilityService)
                if (!apps.alwaysOn || !apps.sessionWanted) return@execute
                val current = session
                if (current == null) {
                    ensurePersistentSession()
                } else if (current.discoveryFailed) {
                    stop()
                    ensurePersistentSession()
                }
            }
        }
    }

    override fun onServiceConnected() {
        instance = WeakReference(this)
        val filter = IntentFilter().apply {
            addAction(Intent.ACTION_SCREEN_OFF)
            addAction(Intent.ACTION_SCREEN_ON)
        }
        registerReceiver(screenReceiver, filter, RECEIVER_NOT_EXPORTED)
        val cm = getSystemService(ConnectivityManager::class.java)
        if (cm != null && !networkCallbackRegistered) {
            runCatching {
                cm.registerDefaultNetworkCallback(networkCallback)
                networkCallbackRegistered = true
            }
        }
        ensurePersistentSession()
    }

    internal fun ensurePersistentSession() {
        val apps = TvApps(this)
        if (!apps.alwaysOn || !apps.sessionWanted || session != null) return
        start(apps)
    }

    internal fun syncKeepAlive() {
        val apps = TvApps(this)
        KeepAliveService.sync(this, session != null && apps.alwaysOn && apps.sessionWanted)
    }

    internal fun start(apps: TvApps) {
        if (session != null) return
        val current = RemoteSession(this, apps)
        session = current
        current.start { error ->
            if (session === current) {
                if (error != null) {
                    stop()
                    Toast.makeText(this, getString(R.string.error, error), Toast.LENGTH_LONG).show()
                } else {
                    showMarker()
                    KeepAliveService.sync(this, apps.alwaysOn)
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
        KeepAliveService.sync(this, false)
        val current = session ?: return
        session = null
        current.close()
        marker?.let { runCatching { getSystemService(WindowManager::class.java)?.removeView(it) } }
        marker = null
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent?) = Unit
    override fun onInterrupt() = stop()

    override fun onUnbind(intent: Intent?): Boolean {
        if (connected === this) {
            instance.clear()
            runCatching { unregisterReceiver(screenReceiver) }
            if (networkCallbackRegistered) {
                runCatching {
                    getSystemService(ConnectivityManager::class.java)?.unregisterNetworkCallback(networkCallback)
                }
                networkCallbackRegistered = false
            }
        }
        stop()
        return super.onUnbind(intent)
    }
}
