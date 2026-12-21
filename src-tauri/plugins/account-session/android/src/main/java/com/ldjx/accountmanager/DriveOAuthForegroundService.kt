package com.ldjx.accountmanager

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat

/**
 * Foreground service khusus login Google Drive.
 *
 * Login membuka browser sistem, sehingga proses Remuse-pro berada di
 * latar belakang sampai callback loopback diterima dan refresh token
 * selesai disimpan. Service terpisah ini menjaga proses tetap hidup
 * selama jendela singkat itu tanpa bergantung pada service ruang
 * saling chat (yang bisa berhenti sendiri saat grup tidak aktif).
 * Rust menyalakan service sebelum browser dibuka dan mematikannya
 * sesudah token tersimpan atau login gagal/timeout. Batas mandiri
 * enam menit mencegah notifikasi tertinggal bila perintah stop gagal.
 */
class DriveOAuthForegroundService : Service() {
    private val handler = Handler(Looper.getMainLooper())
    private val stopRunnable = Runnable {
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        try {
            ensureChannel(this)
            val notification = buildNotification(this)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                startForeground(
                    NOTIFICATION_ID,
                    notification,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC,
                )
            } else {
                startForeground(NOTIFICATION_ID, notification)
            }
            handler.removeCallbacks(stopRunnable)
            handler.postDelayed(stopRunnable, MAX_RUNTIME_MS)
        } catch (t: Throwable) {
            CrashDiagnostics.logEvent(
                this,
                "ERROR",
                "drive-oauth-service",
                "startForeground gagal, service berhenti: " +
                    CrashDiagnostics.summarize(t),
            )
            try {
                stopForeground(STOP_FOREGROUND_REMOVE)
            } catch (_: Throwable) {
            }
            stopSelf(startId)
        }
        return START_NOT_STICKY
    }

    override fun onTimeout(startId: Int) {
        handler.removeCallbacks(stopRunnable)
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf(startId)
    }

    override fun onDestroy() {
        handler.removeCallbacks(stopRunnable)
        stopForeground(STOP_FOREGROUND_REMOVE)
        super.onDestroy()
    }

    companion object {
        private const val CHANNEL_ID = "remuse_drive_oauth"
        private const val NOTIFICATION_ID = 42018
        private const val MAX_RUNTIME_MS = 6 * 60 * 1000L

        fun ensureChannel(context: Context) {
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
            val manager =
                context.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
            if (manager.getNotificationChannel(CHANNEL_ID) != null) return
            val channel = NotificationChannel(
                CHANNEL_ID,
                "Login Google Drive",
                NotificationManager.IMPORTANCE_LOW,
            ).apply {
                description =
                    "Menjaga Remuse-pro tetap hidup selama login Google Drive"
                setShowBadge(false)
            }
            manager.createNotificationChannel(channel)
        }

        fun buildNotification(context: Context): Notification {
            val launchIntent = context.packageManager
                .getLaunchIntentForPackage(context.packageName)
                ?.apply {
                    flags = Intent.FLAG_ACTIVITY_NEW_TASK or
                        Intent.FLAG_ACTIVITY_CLEAR_TOP or
                        Intent.FLAG_ACTIVITY_SINGLE_TOP
                }
            val contentIntent = launchIntent?.let {
                PendingIntent.getActivity(
                    context,
                    0,
                    it,
                    PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
                )
            }
            return NotificationCompat.Builder(context, CHANNEL_ID)
                .setSmallIcon(android.R.drawable.stat_notify_sync)
                .setContentTitle("Remuse-pro · Login Google Drive")
                .setContentText(
                    "Selesaikan login Google; aplikasi dijaga tetap hidup sampai token tersimpan.",
                )
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setCategory(NotificationCompat.CATEGORY_SERVICE)
                .setPriority(NotificationCompat.PRIORITY_LOW)
                .setContentIntent(contentIntent)
                .build()
        }

        fun start(context: Context) {
            val intent = Intent(context, DriveOAuthForegroundService::class.java)
            ContextCompat.startForegroundService(context, intent)
        }

        fun stop(context: Context) {
            context.stopService(Intent(context, DriveOAuthForegroundService::class.java))
        }
    }
}
