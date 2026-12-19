package ai.opencode.rune

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder

/**
 * Keeps the OpenCode Rune native app and its local `opencode serve --service` daemon
 * alive while switching apps or running long coding turns on Android, with a quick
 * notification shortcut to the zero-root Control Panel.
 */
class OpencodeServerService : Service() {
    companion object {
        private const val CHANNEL_ID = "opencode_server"
        private const val NOTIF_ID = 1001
        const val ACTION_STOP = "ai.opencode.rune.ACTION_STOP_SERVICE"
        const val EXTRA_OPEN_CONTROLS = "ai.opencode.rune.EXTRA_OPEN_CONTROLS"
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onCreate() {
        super.onCreate()
        ensureChannel()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        if (intent?.action == ACTION_STOP) {
            if (Build.VERSION.SDK_INT >= 24) {
                stopForeground(STOP_FOREGROUND_REMOVE)
            } else {
                @Suppress("DEPRECATION")
                stopForeground(true)
            }
            stopSelf()
            return START_NOT_STICKY
        }

        if (Build.VERSION.SDK_INT >= 34) {
            startForeground(
                NOTIF_ID,
                buildNotification(),
                ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE,
            )
        } else {
            startForeground(NOTIF_ID, buildNotification())
        }
        return START_STICKY
    }

    /**
     * Android 15 calls this when a time-limited FGS type (e.g. dataSync) expires.
     * specialUse has no limit; if the system still invokes it, keep the local server alive
     * by re-promoting the notification instead of letting the process be torn down mid-turn.
     */
    override fun onTimeout(startId: Int, fgsType: Int) {
        if (Build.VERSION.SDK_INT >= 34) {
            try {
                startForeground(
                    NOTIF_ID,
                    buildNotification(),
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE,
                )
            } catch (_: Throwable) {
                super.onTimeout(startId, fgsType)
            }
        } else {
            super.onTimeout(startId, fgsType)
        }
    }

    private fun ensureChannel() {
        if (Build.VERSION.SDK_INT >= 26) {
            val nm = getSystemService(NotificationManager::class.java)
            if (nm.getNotificationChannel(CHANNEL_ID) == null) {
                val channel = NotificationChannel(
                    CHANNEL_ID,
                    "OpenCode Local Server",
                    NotificationManager.IMPORTANCE_LOW,
                ).apply {
                    description = "Keeps OpenCode 2.5.1 ARM64 + device control bridge running in the background"
                    setShowBadge(false)
                }
                nm.createNotificationChannel(channel)
            }
        }
    }

    private fun buildNotification(): Notification {
        val openIntent = Intent(this, OpencodeActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
        }
        val ctlIntent = Intent(this, OpencodeActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP
            putExtra(EXTRA_OPEN_CONTROLS, true)
        }
        val piFlags = PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        val openPending = PendingIntent.getActivity(this, 0, openIntent, piFlags)
        val ctlPending = PendingIntent.getActivity(this, 2, ctlIntent, piFlags)

        val stopIntent = Intent(this, OpencodeServerService::class.java).apply {
            action = ACTION_STOP
        }
        val stopPending = PendingIntent.getService(this, 1, stopIntent, piFlags)

        val builder = if (Build.VERSION.SDK_INT >= 26) {
            Notification.Builder(this, CHANNEL_ID)
        } else {
            @Suppress("DEPRECATION")
            Notification.Builder(this)
        }

        return builder
            .setContentTitle("OpenCode Rune 2.5.1")
            .setContentText("Bionic ARM64 server & device bridge active")
            .setSmallIcon(android.R.drawable.stat_notify_sync_noanim)
            .setOngoing(true)
            .setContentIntent(openPending)
            .addAction(
                Notification.Action.Builder(null, "Controls", ctlPending).build(),
            )
            .addAction(
                Notification.Action.Builder(null, "Stop", stopPending).build(),
            )
            .build()
    }
}
