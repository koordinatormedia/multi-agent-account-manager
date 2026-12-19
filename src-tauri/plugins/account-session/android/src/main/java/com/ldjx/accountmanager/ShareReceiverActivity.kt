package com.ldjx.accountmanager

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.os.Bundle
import android.widget.Toast

/**
 * Penyimpanan teks hasil Share dari aplikasi lain.
 * Teks disimpan di SharedPreferences privat sampai frontend mengambilnya
 * lewat perintah plugin `takeSharedText` (sekali ambil, lalu dihapus).
 */
object SharedTextStore {
    private const val PREFS_NAME = "maam_shared_text"
    private const val KEY_TEXT = "shared_text"
    private const val KEY_QUEUE = "shared_text_queue"
    private const val KEY_TS = "shared_text_ts"
    private const val MAX_CHARS = 20_000
    private const val MAX_QUEUED = 5

    private fun readQueue(prefs: android.content.SharedPreferences): MutableList<String> {
        val queue = ArrayList<String>()
        // Format lama satu teks tetap dibaca agar share yang menunggu
        // dari versi sebelumnya tidak hilang.
        prefs.getString(KEY_TEXT, null)?.trim()?.takeIf { it.isNotEmpty() }
            ?.let { queue.add(it) }
        val raw = prefs.getString(KEY_QUEUE, null)
        if (!raw.isNullOrEmpty()) {
            runCatching {
                val array = org.json.JSONArray(raw)
                for (i in 0 until array.length()) {
                    array.optString(i).trim().takeIf { it.isNotEmpty() }
                        ?.let { queue.add(it) }
                }
            }
        }
        return queue
    }

    private fun writeQueue(
        prefs: android.content.SharedPreferences,
        queue: List<String>,
    ) {
        val editor = prefs.edit().remove(KEY_TEXT)
        if (queue.isEmpty()) {
            editor.remove(KEY_QUEUE).remove(KEY_TS)
        } else {
            editor.putString(KEY_QUEUE, org.json.JSONArray(queue).toString())
            editor.putLong(KEY_TS, System.currentTimeMillis())
        }
        editor.apply()
    }

    fun save(context: Context, text: String) {
        val clean = text.trim().take(MAX_CHARS)
        if (clean.isEmpty()) return
        val prefs = context.applicationContext
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        synchronized(this) {
            val queue = readQueue(prefs)
            // Share berikutnya tidak menimpa teks yang belum diambil;
            // antrean dibatasi, yang paling lama dibuang bila penuh.
            queue.add(clean)
            while (queue.size > MAX_QUEUED) queue.removeAt(0)
            writeQueue(prefs, queue)
        }
    }

    /** Ambil teks tertua lalu hapus dari antrean. Null bila kosong. */
    fun take(context: Context): String? {
        val prefs = context.applicationContext
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        synchronized(this) {
            val queue = readQueue(prefs)
            if (queue.isEmpty()) return null
            val text = queue.removeAt(0)
            writeQueue(prefs, queue)
            return text
        }
    }
}

/**
 * Penerima Share (ACTION_SEND / ACTION_SEND_MULTIPLE, text/plain).
 * Activity ini satu-satunya activity baru yang exported; ia hanya menyimpan
 * teks/URL lalu membuka aplikasi utama dan langsung selesai.
 */
class ShareReceiverActivity : Activity() {

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        handleShareIntent(intent)
        openMainApp()
        finish()
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        handleShareIntent(intent)
        openMainApp()
        finish()
    }

    private fun handleShareIntent(intent: Intent?) {
        if (intent == null) return
        val action = intent.action ?: return
        if (action != Intent.ACTION_SEND && action != Intent.ACTION_SEND_MULTIPLE) return
        val type = intent.type?.lowercase().orEmpty()
        if (!type.startsWith("text/")) return

        val parts = ArrayList<String>()
        val subject = intent.getStringExtra(Intent.EXTRA_SUBJECT)?.trim().orEmpty()
        when (action) {
            Intent.ACTION_SEND -> {
                intent.getCharSequenceExtra(Intent.EXTRA_TEXT)
                    ?.toString()?.trim()?.takeIf { it.isNotEmpty() }
                    ?.let { parts.add(it) }
            }
            Intent.ACTION_SEND_MULTIPLE -> {
                @Suppress("DEPRECATION")
                val texts = runCatching {
                    intent.getCharSequenceArrayListExtra(Intent.EXTRA_TEXT)
                }.getOrNull()
                if (!texts.isNullOrEmpty()) {
                    texts.mapNotNull { it?.toString()?.trim()?.takeIf { s -> s.isNotEmpty() } }
                        .forEach { parts.add(it) }
                } else {
                    intent.getCharSequenceExtra(Intent.EXTRA_TEXT)
                        ?.toString()?.trim()?.takeIf { it.isNotEmpty() }
                        ?.let { parts.add(it) }
                }
            }
        }
        val body = parts.joinToString("\n").trim()
        val combined = when {
            body.isEmpty() -> subject
            subject.isNotEmpty() && !body.contains(subject) -> "$subject\n$body"
            else -> body
        }
        if (combined.isEmpty()) {
            Toast.makeText(this, "Tidak ada teks yang dibagikan.", Toast.LENGTH_SHORT).show()
            return
        }
        SharedTextStore.save(this, combined)
        // Beri tahu frontend yang sedang berjalan (bila ada) agar segera mengambil teks.
        AccountSessionCoordinator.emitSharedTextReceived()
        Toast.makeText(this, "Teks diterima. Buka aplikasi untuk memakainya.", Toast.LENGTH_SHORT).show()
    }

    private fun openMainApp() {
        val launch = packageManager.getLaunchIntentForPackage(packageName) ?: return
        launch.addFlags(
            Intent.FLAG_ACTIVITY_NEW_TASK or
                Intent.FLAG_ACTIVITY_CLEAR_TOP or
                Intent.FLAG_ACTIVITY_SINGLE_TOP,
        )
        runCatching { startActivity(launch) }
    }
}
