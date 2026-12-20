package com.ldjx.accountmanager

import android.app.ActivityManager
import android.content.Context
import android.os.Build
import android.os.Process
import android.annotation.SuppressLint
import java.io.File
import java.io.FileOutputStream
import java.io.PrintWriter
import java.io.StringWriter
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.TimeZone
import kotlin.concurrent.thread

/**
 * Pencatat crash lokal (tanpa layanan luar).
 *
 * Tujuan: bila aplikasi tiba-tiba terhenti (termasuk dialog Android
 * "aplikasi terus berhenti / hapus simpanan karena bug"), ada bukti
 * tertulis di perangkat untuk diagnosis berikutnya:
 *
 * 1. Uncaught exception Java/Kotlin ditulis sebagai `crash-*.log`
 *    (stack trace lengkap) di direktori app data yang sama dengan
 *    `diagnostics.log` milik Rust; hanya 3 berkas terakhir disimpan.
 *    Sesudah menulis, handler bawaan tetap diteruskan supaya perilaku
 *    crash Android tidak berubah.
 * 2. Saat plugin dimuat, alasan keluar proses sebelumnya dibaca dari
 *    ApplicationExitInfo (Android 11 / API 30+) dan dicatat satu baris
 *    ke `diagnostics.log`. Ini menutup kasus yang tidak tertangkap
 *    handler Java: crash native, ANR, dibunuh sistem (low memory),
 *    dsb. Trace sistem (bila ada) disimpan ke `last-exit-trace.log`.
 *
 * Semua jalur di sini dibungkus try/catch: pencatat tidak boleh
 * menjadi penyebab crash baru.
 */
internal object CrashDiagnostics {

    private const val DIAGNOSTICS_LOG = "diagnostics.log"
    private const val EXIT_TRACE_LOG = "last-exit-trace.log"
    private const val MAX_CRASH_LOGS = 3
    private const val MAX_TRACE_BYTES = 256 * 1024
    private const val PREFS_NAME = "crash_diagnostics"
    private const val PREF_LAST_EXIT_TS = "last_recorded_exit_timestamp"

    private val lock = Any()

    @Volatile
    private var installed = false

    /**
     * Pasang handler crash + catat alasan keluar sebelumnya.
     * Idempoten: panggilan berikutnya tidak memasang ulang.
     */
    fun install(context: Context) {
        val appContext = try {
            context.applicationContext ?: context
        } catch (_: Throwable) {
            return
        }
        synchronized(lock) {
            if (installed) return
            installed = true
            try {
                val previous = Thread.getDefaultUncaughtExceptionHandler()
                Thread.setDefaultUncaughtExceptionHandler { thread, throwable ->
                    try {
                        writeCrashLog(appContext, thread, throwable)
                    } catch (_: Throwable) {
                        // Handler tidak boleh ikut crash.
                    }
                    var forwarded = false
                    try {
                        if (previous != null) {
                            previous.uncaughtException(thread, throwable)
                            forwarded = true
                        }
                    } catch (_: Throwable) {
                        forwarded = false
                    }
                    if (!forwarded) {
                        // Tidak ada handler bawaan (atau ia gagal):
                        // akhiri proses seperti perilaku crash normal,
                        // jangan biarkan proses menggantung tanpa UI.
                        try {
                            Process.killProcess(Process.myPid())
                        } catch (_: Throwable) {
                        }
                        System.exit(10)
                    }
                }
            } catch (_: Throwable) {
                // Gagal memasang handler bukan alasan menggagalkan plugin.
            }
        }
        // Baca ApplicationExitInfo di latar: ada IO berkas di dalamnya.
        try {
            thread(name = "crash-diagnostics-exit-info", isDaemon = true) {
                try {
                    recordPreviousExit(appContext)
                } catch (_: Throwable) {
                }
            }
        } catch (_: Throwable) {
        }
    }

    /**
     * Tambah satu baris ke diagnostics.log dengan format yang sama
     * seperti penulis Rust: `[yyyy-MM-dd HH:mm:ss.SSS] [LEVEL] [cat] msg`
     * (UTC), supaya ikut terbaca paket diagnostik yang sudah ada.
     */
    fun logEvent(context: Context, level: String, category: String, message: String) {
        try {
            val dir = resolveAppDataDir(context) ?: return
            val flat = message.replace(Regex("\\s+"), " ").trim().take(1500)
            val line = "[${utcTimestamp(System.currentTimeMillis())}] " +
                "[${level.uppercase(Locale.US)}] [$category] $flat\n"
            synchronized(lock) {
                FileOutputStream(File(dir, DIAGNOSTICS_LOG), true).use { out ->
                    out.write(line.toByteArray(Charsets.UTF_8))
                    out.flush()
                }
            }
        } catch (_: Throwable) {
        }
    }

    /** Ringkasan satu baris dari throwable, untuk logEvent. */
    fun summarize(throwable: Throwable): String {
        return try {
            val writer = StringWriter()
            throwable.printStackTrace(PrintWriter(writer))
            writer.toString()
        } catch (_: Throwable) {
            throwable.javaClass.name + ": " + (throwable.message ?: "")
        }
    }

    private fun writeCrashLog(context: Context, thread: Thread, throwable: Throwable) {
        val dir = resolveAppDataDir(context) ?: return
        val now = System.currentTimeMillis()
        val stamp = SimpleDateFormat("yyyyMMdd-HHmmss-SSS", Locale.US)
            .apply { timeZone = TimeZone.getTimeZone("UTC") }
            .format(Date(now))
        val file = File(dir, "crash-$stamp-${Process.myPid()}.log")
        val stack = StringWriter().also { writer ->
            throwable.printStackTrace(PrintWriter(writer))
        }.toString()
        val body = buildString {
            append("timeUtc=").append(utcTimestamp(now)).append('\n')
            append("thread=").append(thread.name)
                .append(" (id=").append(thread.id).append(")\n")
            append("pid=").append(Process.myPid()).append('\n')
            append("package=").append(context.packageName).append('\n')
            append("version=").append(appVersion(context)).append('\n')
            append("androidSdk=").append(Build.VERSION.SDK_INT)
                .append(" release=").append(Build.VERSION.RELEASE ?: "?").append('\n')
            append("device=").append(Build.MANUFACTURER ?: "?")
                .append(' ').append(Build.MODEL ?: "?").append('\n')
            append('\n').append(stack)
        }
        FileOutputStream(file).use { out ->
            out.write(body.toByteArray(Charsets.UTF_8))
            out.flush()
            try {
                out.fd.sync()
            } catch (_: Throwable) {
            }
        }
        pruneCrashLogs(dir)
    }

    /** Simpan hanya [MAX_CRASH_LOGS] berkas crash-*.log terbaru. */
    private fun pruneCrashLogs(dir: File) {
        try {
            val crashes = dir.listFiles { file ->
                file.isFile && file.name.startsWith("crash-") && file.name.endsWith(".log")
            } ?: return
            crashes
                .sortedWith(
                    compareByDescending<File> { it.lastModified() }
                        .thenByDescending { it.name }
                )
                .drop(MAX_CRASH_LOGS)
                .forEach { old ->
                    try {
                        old.delete()
                    } catch (_: Throwable) {
                    }
                }
        } catch (_: Throwable) {
        }
    }

    private fun recordPreviousExit(context: Context) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) return
        recordPreviousExitApi30(context)
    }

    // Hanya dipanggil sesudah guard SDK >= R di recordPreviousExit().
    @SuppressLint("NewApi")
    private fun recordPreviousExitApi30(context: Context) {
        val manager = context.getSystemService(Context.ACTIVITY_SERVICE)
            as? ActivityManager ?: return
        // Paling baru di urutan pertama; cukup ambil beberapa teratas.
        val exits = manager.getHistoricalProcessExitReasons(context.packageName, 0, 5)
        val latest = exits.firstOrNull() ?: return
        val prefs = context.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        if (latest.timestamp <= prefs.getLong(PREF_LAST_EXIT_TS, 0L)) {
            // Keluar yang sama sudah dicatat pada start sebelumnya.
            return
        }
        prefs.edit().putLong(PREF_LAST_EXIT_TS, latest.timestamp).apply()

        val description = (latest.description ?: "")
            .replace(Regex("\\s+"), " ").trim().take(300)
        logEvent(
            context,
            "WARN",
            "android-exit",
            "previous exit: reason=${exitReasonName(latest.reason)}(${latest.reason}) " +
                "status=${latest.status} importance=${latest.importance} " +
                "pid=${latest.pid} process=${latest.processName ?: "?"} " +
                "pssKb=${latest.pss} rssKb=${latest.rss} " +
                "exitTimeUtc=${utcTimestamp(latest.timestamp)} " +
                "description=$description",
        )

        // Trace dari sistem (crash native / ANR) bila disediakan.
        try {
            val dir = resolveAppDataDir(context) ?: return
            latest.traceInputStream?.use { input ->
                FileOutputStream(File(dir, EXIT_TRACE_LOG)).use { out ->
                    val buffer = ByteArray(8192)
                    var remaining = MAX_TRACE_BYTES
                    while (remaining > 0) {
                        val read = input.read(buffer, 0, minOf(buffer.size, remaining))
                        if (read <= 0) break
                        out.write(buffer, 0, read)
                        remaining -= read
                    }
                    out.flush()
                }
            }
        } catch (_: Throwable) {
        }
    }

    private fun exitReasonName(reason: Int): String = when (reason) {
        0 -> "REASON_UNKNOWN"
        1 -> "REASON_EXIT_SELF"
        2 -> "REASON_SIGNALED"
        3 -> "REASON_LOW_MEMORY"
        4 -> "REASON_CRASH"
        5 -> "REASON_CRASH_NATIVE"
        6 -> "REASON_ANR"
        7 -> "REASON_INITIALIZATION_FAILURE"
        8 -> "REASON_PERMISSION_CHANGE"
        9 -> "REASON_EXCESSIVE_RESOURCE_USAGE"
        10 -> "REASON_USER_REQUESTED"
        11 -> "REASON_USER_STOPPED"
        12 -> "REASON_DEPENDENCY_DIED"
        13 -> "REASON_OTHER"
        else -> "REASON_$reason"
    }

    /**
     * Direktori app data yang sama/sejajar diagnostics.log.
     *
     * Rust menulis diagnostics.log di app_data_dir Tauri; kode Kotlin
     * yang sudah ada (saveDownload) memetakan direktori itu ke
     * applicationInfo.dataDir (media_cache ada di sana). Agar tetap
     * tepat bila pemetaan berubah, direktori yang benar-benar berisi
     * diagnostics.log diprioritaskan; fallback-nya dataDir.
     */
    private fun resolveAppDataDir(context: Context): File? {
        val candidates = mutableListOf<File>()
        try {
            context.applicationInfo?.dataDir?.let { candidates.add(File(it)) }
        } catch (_: Throwable) {
        }
        try {
            context.filesDir?.let { candidates.add(it) }
        } catch (_: Throwable) {
        }
        val distinct = candidates.distinctBy { it.absolutePath }
        val chosen = distinct.firstOrNull { File(it, DIAGNOSTICS_LOG).isFile }
            ?: distinct.firstOrNull()
            ?: return null
        return try {
            if (!chosen.exists()) chosen.mkdirs()
            if (chosen.isDirectory) chosen else null
        } catch (_: Throwable) {
            null
        }
    }

    private fun appVersion(context: Context): String {
        return try {
            @Suppress("DEPRECATION")
            val info = context.packageManager.getPackageInfo(context.packageName, 0)
            val code = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                info.longVersionCode
            } else {
                @Suppress("DEPRECATION")
                info.versionCode.toLong()
            }
            "${info.versionName ?: "?"} ($code)"
        } catch (_: Throwable) {
            "?"
        }
    }

    private fun utcTimestamp(ms: Long): String =
        SimpleDateFormat("yyyy-MM-dd HH:mm:ss.SSS", Locale.US)
            .apply { timeZone = TimeZone.getTimeZone("UTC") }
            .format(Date(ms))
}
