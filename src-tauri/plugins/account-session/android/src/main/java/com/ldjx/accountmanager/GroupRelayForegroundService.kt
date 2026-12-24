package com.ldjx.accountmanager

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat

/**
 * Foreground service grup latar belakang (semua workflow, termasuk menunggu persetujuan).
 *
 * Hanya jalan bila pengguna memilih "Tetap jalan di latar belakang"
 * di Pengaturan > Notifikasi DAN ada grup a2a yang sedang aktif
 * (pesan queued/sending/streaming). Start/stop dikendalikan Rust
 * (sync_group_relay_background) lewat perintah plugin
 * setGroupRelayBackground; service ini sendiri tidak menjalankan
 * logika grup apa pun, tugasnya hanya menjaga proses aplikasi tetap
 * hidup di latar belakang dengan notifikasi tetap yang terlihat.
 */
class GroupRelayForegroundService : Service() {

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        try {
            ensureChannel(this)
            val notification = buildNotification(this)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                startForeground(
                    NOTIFICATION_ID,
                    notification,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC,
                )
            } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                startForeground(
                    NOTIFICATION_ID,
                    notification,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC,
                )
            } else {
                startForeground(NOTIFICATION_ID, notification)
            }
        } catch (t: Throwable) {
            // startForeground bisa ditolak sistem (mis. batas foreground
            // service Android 14/15, izin, atau tipe tidak cocok).
            // Kegagalan ini tidak boleh menjatuhkan seluruh aplikasi:
            // catat ke diagnostics.log lalu berhenti sendiri. Rust akan
            // mencoba lagi dari snapshot berikutnya bila masih perlu.
            CrashDiagnostics.logEvent(
                this,
                "ERROR",
                "group-relay-service",
                "startForeground gagal, service berhenti: " +
                    CrashDiagnostics.summarize(t),
            )
            try {
                stopForeground(STOP_FOREGROUND_REMOVE)
            } catch (_: Throwable) {
            }
            stopSelf(startId)
        }
        // Jangan hidup lagi sendiri bila sistem membunuh proses;
        // Rust yang memutuskan start/stop dari snapshot berikutnya.
        return START_NOT_STICKY
    }

    /**
     * Android 15+ membatasi foreground service dataSync (maks ~6 jam
     * per 24 jam); sistem memanggil ini sebelum menghentikan paksa.
     * Berhenti sendiri dengan bersih; Rust akan menyalakan lagi dari
     * snapshot berikutnya bila grup masih aktif dan batas sistem
     * mengizinkan.
     */
    override fun onTimeout(startId: Int) {
        stopForeground(STOP_FOREGROUND_REMOVE)
        stopSelf(startId)
    }

    override fun onDestroy() {
        stopForeground(STOP_FOREGROUND_REMOVE)
        super.onDestroy()
    }

    companion object {
        private const val CHANNEL_ID = "remuse_group_relay"
        private const val NOTIFICATION_ID = 42017

        fun ensureChannel(context: Context) {
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
            val manager =
                context.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
            if (manager.getNotificationChannel(CHANNEL_ID) != null) return
            val channel = NotificationChannel(
                CHANNEL_ID,
                "Grup latar belakang",
                NotificationManager.IMPORTANCE_LOW,
            ).apply {
                description =
                    "Menunjukkan grup AI yang tetap berjalan di latar belakang"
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
                .setSmallIcon(android.R.drawable.stat_notify_chat)
                .setContentTitle("Remuse-pro · Grup berjalan di latar belakang")
                .setContentText(
                    "Grup AI tetap berjalan di latar belakang. Ketuk untuk membuka.",
                )
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setCategory(NotificationCompat.CATEGORY_SERVICE)
                .setPriority(NotificationCompat.PRIORITY_LOW)
                .setContentIntent(contentIntent)
                .build()
        }

        /** True bila izin notifikasi granted (atau Android < 13). */
        fun notificationGranted(context: Context): Boolean {
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return true
            return ContextCompat.checkSelfPermission(
                context,
                android.Manifest.permission.POST_NOTIFICATIONS,
            ) == PackageManager.PERMISSION_GRANTED
        }

        fun start(context: Context) {
            val intent = Intent(context, GroupRelayForegroundService::class.java)
            ContextCompat.startForegroundService(context, intent)
        }

        fun stop(context: Context) {
            context.stopService(Intent(context, GroupRelayForegroundService::class.java))
        }
    }
}
