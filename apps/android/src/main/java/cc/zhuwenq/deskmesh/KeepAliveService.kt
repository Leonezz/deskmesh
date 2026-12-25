package cc.zhuwenq.deskmesh

import android.annotation.SuppressLint
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.wifi.WifiManager
import android.os.IBinder
import android.os.PowerManager

/** Lightweight foreground service keeping the persistent DeskMesh TV session alive
 * when the screen sleeps or the OS trims idle background apps. */
class KeepAliveService : Service() {
    companion object {
        private const val CHANNEL_ID = "deskmesh_keepalive"
        private const val NOTIFICATION_ID = 1

        fun sync(context: Context, active: Boolean) {
            val intent = Intent(context, KeepAliveService::class.java)
            runCatching {
                if (active) {
                    context.startForegroundService(intent)
                } else {
                    context.stopService(intent)
                }
            }
        }
    }

    private var wakeLock: PowerManager.WakeLock? = null
    private var wifiLock: WifiManager.WifiLock? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val apps = TvApps(this)
        if (!apps.alwaysOn || !apps.sessionWanted) {
            stopSelf()
            return START_NOT_STICKY
        }
        val manager = getSystemService(NotificationManager::class.java)
        manager?.createNotificationChannel(
            NotificationChannel(
                CHANNEL_ID,
                getString(R.string.keepalive_channel),
                NotificationManager.IMPORTANCE_LOW,
            ),
        )
        val openIntent = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val notification = Notification.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_stat_deskmesh)
            .setContentTitle(getString(R.string.app_name))
            .setContentText(getString(R.string.keepalive_notification))
            .setOngoing(true)
            .setContentIntent(openIntent)
            .build()

        val started = runCatching {
            startForeground(
                NOTIFICATION_ID,
                notification,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE,
            )
        }
        if (started.isFailure) {
            stopSelf()
            return START_NOT_STICKY
        }
        acquireLocks()
        return START_STICKY
    }

    @SuppressLint("WakelockTimeout")
    private fun acquireLocks() {
        if (wakeLock?.isHeld != true) {
            val pm = getSystemService(PowerManager::class.java)
            wakeLock = pm?.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "deskmesh:keepalive")?.apply {
                setReferenceCounted(false)
                runCatching { acquire() }
            }
        }
        if (wifiLock?.isHeld != true) {
            val wm = applicationContext.getSystemService(WifiManager::class.java)
            wifiLock = wm?.createWifiLock(WifiManager.WIFI_MODE_FULL_LOW_LATENCY, "deskmesh:wifi")?.apply {
                setReferenceCounted(false)
                runCatching { acquire() }
            }
        }
    }

    override fun onDestroy() {
        runCatching { if (wakeLock?.isHeld == true) wakeLock?.release() }
        wakeLock = null
        runCatching { if (wifiLock?.isHeld == true) wifiLock?.release() }
        wifiLock = null
        super.onDestroy()
    }
}
