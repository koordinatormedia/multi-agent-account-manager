package com.ldjx.accountmanager

import android.app.Activity
import android.app.Application
import android.content.Context
import android.os.Bundle
import android.os.SystemClock
import android.text.InputType
import android.util.Base64
import android.view.Gravity
import android.view.KeyEvent
import android.view.ViewGroup
import android.view.WindowManager
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import androidx.appcompat.app.AlertDialog
import androidx.biometric.BiometricManager
import androidx.biometric.BiometricPrompt
import androidx.core.content.ContextCompat
import androidx.fragment.app.FragmentActivity
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.Collections
import java.util.WeakHashMap
import javax.crypto.SecretKeyFactory
import javax.crypto.spec.PBEKeySpec

/**
 * Kunci aplikasi PIN + biometrik (native).
 *
 * PIN tidak pernah disimpan mentah: yang disimpan hanya salt acak + hash
 * PBKDF2-HmacSHA256 di SharedPreferences privat aplikasi. Status terbuka
 * hanya hidup di memori proses; aplikasi yang berada di latar lebih dari
 * [RELOCK_AFTER_BACKGROUND_MS] akan terkunci lagi saat dibuka kembali.
 */
object AppLock {
    private const val PREFS_NAME = "maam_app_lock"
    private const val KEY_SALT = "pin_salt_b64"
    private const val KEY_HASH = "pin_hash_b64"
    private const val KEY_ITERATIONS = "pin_iterations"
    private const val KEY_BIOMETRIC = "pin_biometric"
    private const val ITERATIONS = 120_000
    private const val KEY_LENGTH_BITS = 256
    private const val SALT_BYTES = 16
    private const val RELOCK_AFTER_BACKGROUND_MS = 30_000L
    private const val MAX_FAILED_ATTEMPTS = 5
    private const val LOCKOUT_MS = 30_000L

    @Volatile
    private var unlockedInProcess: Boolean = false

    @Volatile
    private var lifecycleGuardInstalled: Boolean = false

    private var startedActivityCount: Int = 0
    private var backgroundedAtElapsedMs: Long = 0L
    private var failedAttempts: Int = 0
    private var lockoutUntilElapsedMs: Long = 0L
    private val lockShowingFor: MutableSet<Activity> =
        Collections.newSetFromMap(WeakHashMap<Activity, Boolean>())
    private val pendingUnlockCallbacks =
        WeakHashMap<Activity, MutableList<() -> Unit>>()

    data class Status(val enabled: Boolean, val biometric: Boolean, val biometricAvailable: Boolean)

    private fun prefs(context: Context) =
        context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    fun isEnabled(context: Context): Boolean {
        val p = prefs(context)
        return !p.getString(KEY_HASH, null).isNullOrEmpty() &&
            !p.getString(KEY_SALT, null).isNullOrEmpty()
    }

    fun biometricAvailable(context: Context): Boolean {
        return runCatching {
            BiometricManager.from(context.applicationContext)
                .canAuthenticate(BiometricManager.Authenticators.BIOMETRIC_WEAK) ==
                BiometricManager.BIOMETRIC_SUCCESS
        }.getOrDefault(false)
    }

    fun status(context: Context): Status {
        val enabled = isEnabled(context)
        return Status(
            enabled = enabled,
            biometric = enabled && prefs(context).getBoolean(KEY_BIOMETRIC, false),
            biometricAvailable = biometricAvailable(context),
        )
    }

    /** True bila layar kunci harus ditampilkan sebelum isi aplikasi dipakai. */
    fun needsUnlock(context: Context): Boolean = isEnabled(context) && !unlockedInProcess

    fun markUnlocked() {
        unlockedInProcess = true
        failedAttempts = 0
        lockoutUntilElapsedMs = 0L
    }

    private fun derive(pin: String, salt: ByteArray, iterations: Int): ByteArray {
        val spec = PBEKeySpec(pin.toCharArray(), salt, iterations, KEY_LENGTH_BITS)
        return try {
            SecretKeyFactory.getInstance("PBKDF2WithHmacSHA256").generateSecret(spec).encoded
        } finally {
            spec.clearPassword()
        }
    }

    private fun validatePinFormat(pin: String) {
        require(pin.length in 4..12 && pin.all { it.isDigit() }) {
            "PIN harus 4–12 digit angka."
        }
    }

    /**
     * Pasang/ganti PIN. Mengganti PIN yang sudah aktif hanya boleh dari sesi
     * yang sudah terbuka (pengguna sudah melewati layar kunci / baru memasang),
     * supaya jalur pengaturan tidak bisa melewati kunci yang sedang aktif.
     */
    fun setPin(context: Context, pin: String, biometric: Boolean): Status {
        validatePinFormat(pin)
        if (isEnabled(context) && !unlockedInProcess) {
            throw IllegalStateException("Buka kunci aplikasi dulu sebelum mengganti PIN.")
        }
        val salt = ByteArray(SALT_BYTES).also { SecureRandom().nextBytes(it) }
        val hash = derive(pin, salt, ITERATIONS)
        prefs(context).edit()
            .putString(KEY_SALT, Base64.encodeToString(salt, Base64.NO_WRAP))
            .putString(KEY_HASH, Base64.encodeToString(hash, Base64.NO_WRAP))
            .putInt(KEY_ITERATIONS, ITERATIONS)
            .putBoolean(KEY_BIOMETRIC, biometric)
            .apply()
        markUnlocked()
        return status(context)
    }

    fun verifyPin(context: Context, pin: String): Boolean {
        val p = prefs(context)
        val saltB64 = p.getString(KEY_SALT, null) ?: return false
        val hashB64 = p.getString(KEY_HASH, null) ?: return false
        // Batas atas agar nilai prefs yang rusak/diubah tidak membuat
        // verifikasi PIN menggantung sangat lama.
        val iterations = p.getInt(KEY_ITERATIONS, ITERATIONS).coerceIn(1, 1_000_000)
        val salt = runCatching { Base64.decode(saltB64, Base64.NO_WRAP) }.getOrNull() ?: return false
        val expected = runCatching { Base64.decode(hashB64, Base64.NO_WRAP) }.getOrNull() ?: return false
        val actual = derive(pin, salt, iterations)
        return MessageDigest.isEqual(expected, actual)
    }

    fun clearPin(context: Context, pin: String): Status {
        if (!isEnabled(context)) return status(context)
        // Jalur perintah ini ikut lockout yang sama dengan layar kunci,
        // supaya PIN tidak bisa ditebak berulang lewat invoke.
        val now = SystemClock.elapsedRealtime()
        if (now < lockoutUntilElapsedMs) {
            val waitSec = ((lockoutUntilElapsedMs - now) + 999) / 1000
            throw IllegalStateException(
                "Terlalu banyak percobaan. Coba lagi dalam $waitSec detik.",
            )
        }
        if (!verifyPin(context, pin)) {
            failedAttempts += 1
            if (failedAttempts >= MAX_FAILED_ATTEMPTS) {
                failedAttempts = 0
                lockoutUntilElapsedMs = now + LOCKOUT_MS
            }
            throw IllegalStateException("PIN salah. Kunci aplikasi belum dimatikan.")
        }
        prefs(context).edit().clear().apply()
        markUnlocked()
        return status(context)
    }

    /**
     * Pasang penjaga siklus hidup sekali per proses: catat saat aplikasi
     * sepenuhnya ke latar, kunci lagi bila kembali setelah jeda cukup lama.
     */
    fun installLifecycleGuard(application: Application) {
        synchronized(this) {
            if (lifecycleGuardInstalled) return
            lifecycleGuardInstalled = true
        }
        application.registerActivityLifecycleCallbacks(object : Application.ActivityLifecycleCallbacks {
            override fun onActivityCreated(activity: Activity, savedInstanceState: Bundle?) = Unit
            override fun onActivityStarted(activity: Activity) {
                if (startedActivityCount == 0 && backgroundedAtElapsedMs > 0L) {
                    val awayMs = SystemClock.elapsedRealtime() - backgroundedAtElapsedMs
                    if (awayMs >= RELOCK_AFTER_BACKGROUND_MS) {
                        unlockedInProcess = false
                    }
                    backgroundedAtElapsedMs = 0L
                }
                startedActivityCount += 1
                if (activity is ShareReceiverActivity) return
                activity.window?.decorView?.post {
                    if (!activity.isFinishing && !activity.isDestroyed) {
                        maybeShowLock(activity) {}
                    }
                }
            }

            override fun onActivityResumed(activity: Activity) = Unit
            override fun onActivityPaused(activity: Activity) = Unit
            override fun onActivityStopped(activity: Activity) {
                startedActivityCount = (startedActivityCount - 1).coerceAtLeast(0)
                if (startedActivityCount == 0) {
                    backgroundedAtElapsedMs = SystemClock.elapsedRealtime()
                }
            }

            override fun onActivitySaveInstanceState(activity: Activity, outState: Bundle) = Unit
            override fun onActivityDestroyed(activity: Activity) {
                synchronized(lockShowingFor) {
                    lockShowingFor.remove(activity)
                    pendingUnlockCallbacks.remove(activity)
                }
            }
        })
    }

    /**
     * Tampilkan layar kunci bila PIN aktif dan sesi belum terbuka.
     * [onUnlocked] dipanggil segera bila tidak perlu kunci, atau setelah
     * PIN/biometrik benar. Aman dipanggil berulang untuk activity yang sama.
     */
    fun maybeShowLock(activity: Activity, onUnlocked: () -> Unit) {
        if (!needsUnlock(activity)) {
            onUnlocked()
            return
        }
        synchronized(lockShowingFor) {
            pendingUnlockCallbacks.getOrPut(activity) { ArrayList() }.add(onUnlocked)
            if (!lockShowingFor.add(activity)) return
        }
        val finishUnlock: () -> Unit = {
            val callbacks: List<() -> Unit>
            synchronized(lockShowingFor) {
                lockShowingFor.remove(activity)
                callbacks = pendingUnlockCallbacks.remove(activity).orEmpty()
            }
            runCatching {
                activity.window?.clearFlags(WindowManager.LayoutParams.FLAG_SECURE)
            }
            markUnlocked()
            callbacks.forEach { runCatching { it() } }
        }
        // Sembunyikan isi dari screenshot/recents selama layar kunci tampil.
        runCatching { activity.window?.addFlags(WindowManager.LayoutParams.FLAG_SECURE) }

        val density = activity.resources.displayMetrics.density
        fun dp(value: Int): Int = (value * density).toInt()

        val container = LinearLayout(activity).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(24), dp(8), dp(24), dp(4))
        }
        val message = TextView(activity).apply {
            text = "Masukkan PIN untuk membuka aplikasi."
            textSize = 14f
        }
        val errorView = TextView(activity).apply {
            text = ""
            textSize = 13f
            setTextColor(0xFFB3261E.toInt())
            visibility = android.view.View.GONE
            setPadding(0, dp(8), 0, 0)
        }
        val pinInput = EditText(activity).apply {
            hint = "PIN"
            inputType = InputType.TYPE_CLASS_NUMBER or InputType.TYPE_NUMBER_VARIATION_PASSWORD
            gravity = Gravity.CENTER
            textSize = 20f
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT,
            ).apply { topMargin = dp(16) }
        }
        container.addView(message)
        container.addView(pinInput)
        container.addView(errorView)

        val statusNow = status(activity)
        val canUseBiometric = statusNow.biometric && statusNow.biometricAvailable &&
            activity is FragmentActivity

        lateinit var dialog: AlertDialog
        fun showError(text: String) {
            errorView.text = text
            errorView.visibility = android.view.View.VISIBLE
        }

        fun tryPin() {
            val now = SystemClock.elapsedRealtime()
            if (now < lockoutUntilElapsedMs) {
                val waitSec = ((lockoutUntilElapsedMs - now) + 999) / 1000
                showError("Terlalu banyak percobaan. Coba lagi dalam $waitSec detik.")
                return
            }
            val pin = pinInput.text?.toString().orEmpty()
            if (verifyPin(activity, pin)) {
                pinInput.setText("")
                dialog.dismiss()
                finishUnlock()
            } else {
                failedAttempts += 1
                pinInput.setText("")
                if (failedAttempts >= MAX_FAILED_ATTEMPTS) {
                    failedAttempts = 0
                    lockoutUntilElapsedMs = now + LOCKOUT_MS
                    showError("PIN salah berkali-kali. Tunggu 30 detik, lalu coba lagi.")
                } else {
                    showError("PIN salah. Coba lagi.")
                }
            }
        }

        val builder = AlertDialog.Builder(activity)
            .setTitle("Aplikasi terkunci")
            .setView(container)
            .setCancelable(false)
            .setPositiveButton("Buka") { _, _ -> }
        if (canUseBiometric) {
            builder.setNeutralButton("Sidik jari / wajah") { _, _ -> }
        }
        dialog = builder.create()
        dialog.setOnKeyListener { _, keyCode, event ->
            if (keyCode == KeyEvent.KEYCODE_BACK && event.action == KeyEvent.ACTION_UP) {
                activity.moveTaskToBack(true)
                true
            } else {
                false
            }
        }
        dialog.setOnShowListener {
            dialog.getButton(AlertDialog.BUTTON_POSITIVE)?.setOnClickListener { tryPin() }
            if (canUseBiometric) {
                dialog.getButton(AlertDialog.BUTTON_NEUTRAL)?.setOnClickListener {
                    promptBiometric(activity as FragmentActivity) {
                        if (dialog.isShowing) dialog.dismiss()
                        finishUnlock()
                    }
                }
                // Langsung tawarkan biometrik; PIN tetap tersedia bila dibatalkan/gagal.
                promptBiometric(activity as FragmentActivity) {
                    if (dialog.isShowing) dialog.dismiss()
                    finishUnlock()
                }
            }
            pinInput.requestFocus()
        }
        pinInput.setOnEditorActionListener { _, _, _ ->
            tryPin()
            true
        }
        runCatching { dialog.show() }.onFailure {
            synchronized(lockShowingFor) {
                lockShowingFor.remove(activity)
                pendingUnlockCallbacks.remove(activity)
            }
            runCatching {
                activity.window?.clearFlags(WindowManager.LayoutParams.FLAG_SECURE)
            }
            Toast.makeText(activity, "Layar kunci gagal ditampilkan.", Toast.LENGTH_SHORT).show()
        }
    }

    private fun promptBiometric(activity: FragmentActivity, onSuccess: () -> Unit) {
        val executor = ContextCompat.getMainExecutor(activity)
        val prompt = BiometricPrompt(
            activity,
            executor,
            object : BiometricPrompt.AuthenticationCallback() {
                override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) {
                    onSuccess()
                }

                override fun onAuthenticationError(errorCode: Int, errString: CharSequence) {
                    // Dibatalkan / tidak tersedia: tetap di layar PIN, jangan putar ulang.
                    if (errorCode != BiometricPrompt.ERROR_USER_CANCELED &&
                        errorCode != BiometricPrompt.ERROR_NEGATIVE_BUTTON &&
                        errorCode != BiometricPrompt.ERROR_CANCELED
                    ) {
                        Toast.makeText(
                            activity,
                            "Biometrik tidak bisa dipakai. Gunakan PIN.",
                            Toast.LENGTH_SHORT,
                        ).show()
                    }
                }

                override fun onAuthenticationFailed() = Unit
            },
        )
        val info = BiometricPrompt.PromptInfo.Builder()
            .setTitle("Buka kunci aplikasi")
            .setSubtitle("Gunakan sidik jari atau wajah")
            .setNegativeButtonText("Gunakan PIN")
            .setAllowedAuthenticators(BiometricManager.Authenticators.BIOMETRIC_WEAK)
            .build()
        runCatching { prompt.authenticate(info) }
    }
}
