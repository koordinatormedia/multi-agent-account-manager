package com.ldjx.accountmanager

import android.app.Activity
import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.PersistableBundle
import android.os.SystemClock
import android.provider.Settings
import android.webkit.WebView
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.OnBackPressedCallback
import androidx.activity.result.ActivityResultLauncher
import androidx.activity.result.contract.ActivityResultContracts
import androidx.browser.customtabs.CustomTabsClient
import androidx.browser.customtabs.CustomTabsIntent
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import androidx.webkit.ProfileStore
import androidx.webkit.WebViewFeature
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Channel
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSArray
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.net.HttpURLConnection
import java.net.URL
import java.security.MessageDigest
import java.util.Locale
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger
import kotlin.concurrent.thread

internal object AccountSessionLanguage {
    private const val PREFS_NAME = "maam_ui_prefs"
    private const val PREF_ENGLISH_KEY = "ui_english"
    private const val PREF_LANGUAGE_KEY = "ui_language"

    @Volatile
    var language: String = "id"

    // String native lama hanya zh/en; id memakai jalur non-Mandarin.
    val english: Boolean get() = language != "zh-CN"

    fun init(context: Context) {
        val prefs = context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        language = prefs.getString(PREF_LANGUAGE_KEY, null)
            ?: if (prefs.contains(PREF_ENGLISH_KEY)) {
                if (prefs.getBoolean(PREF_ENGLISH_KEY, true)) "id" else "zh-CN"
            } else {
                "id"
            }
    }

    fun setLanguage(context: Context, value: String) {
        language = when (value) {
            "en", "zh-CN" -> value
            else -> "id"
        }
        context.applicationContext
            .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
            .edit()
            .putString(PREF_LANGUAGE_KEY, language)
            .apply()
    }

    fun text(chinese: String, english: String): String = if (this.english) english else chinese

    /** Pesan tiga bahasa sesuai bahasa aplikasi; jalur update memakai ini. */
    fun localized(indonesian: String, english: String, chinese: String): String = when (language) {
        "en" -> english
        "zh-CN" -> chinese
        else -> indonesian
    }

    fun localizeTitle(raw: String): String {
        // Remuse-pro: bawaan Indonesia; english=true hanya bila UI English.
        // Alias bawaan backend Mandarin tidak boleh tampil mentah.
        return if (language == "en") {
            raw
                .replace("待登录账号", "Account")
                .replace("已登录账号", "Signed-in account")
                .replace("小豆 · 豆包", "Xiaodou · Doubao")
                .replace("小豆", "Xiaodou")
        } else {
            raw
                .replace("待登录账号", "Akun")
                .replace("已登录账号", "Akun sudah login")
                .replace("小豆 · 豆包", "Xiaodou · Doubao")
                .replace("小豆", "Xiaodou")
        }
    }

    fun localizeAlias(raw: String): String = localizeTitle(raw.trim())
}

@InvokeArg
class UiLanguageArgs {
    var language: String = "id"
}

@InvokeArg
class SubscribeEventsArgs {
    lateinit var channel: Channel
}

@InvokeArg
class StripAccountArg {
    var providerId: String = ""
    var uuid: String = ""
    var alias: String = ""
    var avatarUrl: String? = null
    var quotaPercent: Int? = null
    var proxyActive: Boolean? = null
}

@InvokeArg
class OpenSessionArgs {
    var providerId: String = ""
    var providerName: String = ""
    var uuid: String = ""
    var alias: String = ""
    var autoAlias: Boolean = false
    var entryUrl: String = ""
    var allowedHosts: Array<String> = emptyArray()
    var proxyUrl: String? = null
    var timezone: String? = null
    var timezoneInitScript: String? = null
    var switchSeq: Long = 0L
    var viewInstanceId: Long = 0L
    var isColdStart: Boolean = false
    var desktopBridgeScript: String? = null
    // Opsional (toolbar/dock native); payload lama tanpa field ini tetap diterima.
    var avatarUrl: String? = null
    var quotaPercent: Int? = null
    var proxyActive: Boolean? = null
    var stripAccounts: Array<StripAccountArg> = emptyArray()
}

@InvokeArg
class SetAppPinArgs {
    var pin: String = ""
    var biometric: Boolean = false
}

@InvokeArg
class SetGroupRelayBackgroundArgs {
    var enabled: Boolean = false
}

@InvokeArg
class ClearAppPinArgs {
    var pin: String = ""
}

@InvokeArg
class EvalJsArgs {
    var switchSeq: Long = 0L
    var script: String = ""
}

@InvokeArg
class UpdateTitleArgs {
    var switchSeq: Long = 0L
    var title: String = ""
}

@InvokeArg
class CloseSessionArgs {
    var switchSeq: Long = 0L
}

@InvokeArg
class SaveDownloadArgs {
    var source: String = ""
    var filename: String = ""
    var mimeType: String = ""
}

@InvokeArg
class DeleteProfileArgs {
    var uuid: String = ""
}

@InvokeArg
class CopyProfileCookieArgs {
    var uuid: String = ""
    var url: String = ""
    var text: String? = null
}

@InvokeArg
class MobileCookieSpecArg {
    var name: String = ""
    var value: String = ""
    var domain: String = ""
    var path: String = "/"
    var secure: Boolean = true
    var httpOnly: Boolean = false
    var sameSite: String? = null
    var maxAgeSecs: Long? = null
}

@InvokeArg
class ImportProfileCookiesArgs {
    var uuid: String = ""
    var url: String = ""
    var cookies: Array<String> = emptyArray()
    var cookieSpecs: Array<MobileCookieSpecArg> = emptyArray()
    var clearHosts: Array<String> = emptyArray()
}

@InvokeArg
class ExportProfileCookiesArgs {
    var uuid: String = ""
    var allowedHosts: Array<String> = emptyArray()
    var urls: Array<String> = emptyArray()
}

@InvokeArg
class OpenExternalUrlArgs {
    var url: String = ""
}

@InvokeArg
class FetchTextArgs {
    var url: String = ""
    var userAgent: String = ""
    var accept: String? = null
}

@InvokeArg
class HttpRequestArgs {
    var method: String = "GET"
    var url: String = ""
    var headers: Map<String, String>? = null
    var body: String? = null
}

@InvokeArg
class DownloadApkArgs {
    var url: String = ""
    var sha256: String? = null
    var filename: String = ""
    var userAgent: String = ""
}

@TauriPlugin
class AccountSessionPlugin(private val activity: Activity) : Plugin(activity) {
    init {
        // Sedini mungkin: handler crash lokal + catatan alasan keluar
        // sebelumnya (ApplicationExitInfo). Idempoten, tidak melempar.
        CrashDiagnostics.install(activity)
        AccountSessionLanguage.init(activity)
    }

    @Volatile
    private var lastDownloadedUrl: String? = null

    @Volatile
    private var lastDownloadedPath: String? = null

    @Volatile
    private var lastBackPressMs: Long = 0L

    @Volatile
    private var backCallbackInstalled: Boolean = false

    private val localNetPermSeq = AtomicInteger(0)

    private val installPermSeq = AtomicInteger(0)

    /** Satu unduhan/instalasi update saja; juga menahan resume dari load(). */
    private val updateInFlight = AtomicBoolean(false)

    override fun load(webView: WebView) {
        // Sudah dipasang di init; panggilan ini no-op bila sudah jalan,
        // dan menjadi jaring pengaman bila urutan konstruksi berubah.
        CrashDiagnostics.install(activity)
        resumePendingUpdateIfReady()
        AppLock.installLifecycleGuard(activity.application)
        activity.window?.decorView?.post {
            if (!activity.isFinishing && !activity.isDestroyed) {
                AppLock.maybeShowLock(activity) {}
            }
        }
        if (backCallbackInstalled) return
        val compActivity = activity as? ComponentActivity ?: return
        backCallbackInstalled = true
        activity.runOnUiThread {
            compActivity.onBackPressedDispatcher.addCallback(
                compActivity,
                object : OnBackPressedCallback(true) {
                    override fun handleOnBackPressed() {
                        webView.evaluateJavascript(
                            "(function(){ try { return typeof window.__maamHandleAndroidBack === 'function' ? Boolean(window.__maamHandleAndroidBack()) : false; } catch (_) { return false; } })()"
                        ) { result ->
                            if (result != "true") {
                                val now = SystemClock.elapsedRealtime()
                                if (lastBackPressMs > 0L && now - lastBackPressMs <= 2000L) {
                                    lastBackPressMs = 0L
                                    activity.moveTaskToBack(true)
                                } else {
                                    lastBackPressMs = now
                                    Toast.makeText(
                                        activity,
                                        AccountSessionLanguage.text("再按一次返回退出应用", "Press back again to exit"),
                                        Toast.LENGTH_SHORT
                                    ).show()
                                }
                            }
                        }
                    }
                }
            )
        }
    }

    @Command
    fun setUiLanguage(invoke: Invoke) {
        AccountSessionLanguage.setLanguage(activity, invoke.parseArgs(UiLanguageArgs::class.java).language)
        invoke.resolve(JSObject())
    }

    @Command
    fun subscribeEvents(invoke: Invoke) {
        val args = invoke.parseArgs(SubscribeEventsArgs::class.java)
        AccountSessionCoordinator.setEventChannel(activity.applicationContext, args.channel)
        invoke.resolve(JSObject())
    }

    @Command
    fun checkCapabilities(invoke: Invoke) {
        activity.runOnUiThread {
            try {
                val hasMultiProfile = WebViewFeature.isFeatureSupported(WebViewFeature.MULTI_PROFILE)
                val profiles = JSArray()
                if (hasMultiProfile) {
                    for (name in ProfileStore.getInstance().allProfileNames) {
                        profiles.put(name)
                    }
                } else {
                    for (name in LegacyCookieVault.allProfileNames(activity)) {
                        profiles.put(name)
                    }
                }
                val ret = JSObject().apply {
                    put("multiProfileSupported", true)
                    put("profileNames", profiles)
                }
                invoke.resolve(ret)
            } catch (t: Throwable) {
                invoke.reject(t.message ?: AccountSessionLanguage.text("检测 Android WebView 能力异常", "Failed to check Android WebView capabilities"))
            }
        }
    }

    @Command
    fun openAccountSession(invoke: Invoke) {
        try {
            val args = invoke.parseArgs(OpenSessionArgs::class.java)
            activity.runOnUiThread {
                try {
                    val hasMultiProfile = WebViewFeature.isFeatureSupported(WebViewFeature.MULTI_PROFILE)
                    if (hasMultiProfile) {
                        if (args.isColdStart) {
                            val allNames = ProfileStore.getInstance().allProfileNames
                            if (!allNames.contains(args.uuid)) {
                                invoke.reject(AccountSessionLanguage.text("已提交账号的 Profile 不存在", "Account profile does not exist"))
                                return@runOnUiThread
                            }
                        }
                    } else {
                        if (args.isColdStart && !LegacyCookieVault.allProfileNames(activity).contains(args.uuid)) {
                            invoke.reject(AccountSessionLanguage.text("已提交账号的 Profile 不存在", "Account profile does not exist"))
                            return@runOnUiThread
                        }
                        LegacyCookieVault.ensureProfile(activity, args.uuid)
                    }

                    val spec = AndroidAccountSessionSpec(
                        providerId = args.providerId,
                        providerName = args.providerName,
                        uuid = args.uuid,
                        alias = args.alias,
                        autoAlias = args.autoAlias,
                        entryUrl = args.entryUrl,
                        allowedHosts = args.allowedHosts.toList(),
                        timezone = args.timezone,
                        timezoneInitScript = args.timezoneInitScript,
                        proxyUrl = args.proxyUrl,
                        switchSeq = args.switchSeq,
                        viewInstanceId = args.viewInstanceId,
                        isColdStart = args.isColdStart,
                        desktopBridgeScript = args.desktopBridgeScript,
                        avatarUrl = args.avatarUrl?.trim()?.takeIf { it.isNotEmpty() },
                        quotaPercent = args.quotaPercent?.coerceIn(0, 100),
                        proxyActive = args.proxyActive,
                        stripAccounts = args.stripAccounts
                            .filter { it.uuid.isNotBlank() }
                            .map { item ->
                                AndroidStripAccount(
                                    providerId = item.providerId,
                                    uuid = item.uuid,
                                    alias = item.alias,
                                    avatarUrl = item.avatarUrl?.trim()?.takeIf { it.isNotEmpty() },
                                    quotaPercent = item.quotaPercent?.coerceIn(0, 100),
                                    proxyActive = item.proxyActive,
                                )
                            },
                    )

                    val existing = AccountSessionCoordinator.beginSession(spec)
                    if (!AccountSessionCoordinator.isCurrent(spec.switchSeq, spec.viewInstanceId)) {
                        invoke.reject(AccountSessionLanguage.text("切换请求已过期", "Switch request expired"))
                        return@runOnUiThread
                    }
                    if (existing != null && !existing.isFinishing && !existing.isDestroyed) {
                        existing.bindSessionSpec(spec)
                    } else {
                        val intent = Intent(activity, AccountWebActivity::class.java).apply {
                            addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP)
                        }
                        activity.startActivity(intent)
                    }
                    invoke.resolve(JSObject())
                } catch (t: Throwable) {
                    val detail = t.message ?: t.javaClass.simpleName
                    invoke.reject(AccountSessionLanguage.text("打开账号会话失败: $detail", "Failed to open account session: $detail"))
                }
            }
        } catch (t: Throwable) {
            val detail = t.message ?: t.javaClass.simpleName
            invoke.reject(AccountSessionLanguage.text("打开账号会话失败: $detail", "Failed to open account session: $detail"))
        }
    }

    @Command
    fun updateAccountTitle(invoke: Invoke) {
        val args = invoke.parseArgs(UpdateTitleArgs::class.java)
        activity.runOnUiThread {
            AccountSessionCoordinator.markCommittedAndReveal(args.switchSeq, args.title)
            invoke.resolve(JSObject())
        }
    }

    @Command
    fun evalActiveWebviewJs(invoke: Invoke) {
        val args = invoke.parseArgs(EvalJsArgs::class.java)
        activity.runOnUiThread {
            AccountSessionCoordinator.currentActivityIfMatching(args.switchSeq)
                ?.evaluateMainWebViewJs(args.script)
            invoke.resolve(JSObject())
        }
    }

    @Command
    fun closeActiveSession(invoke: Invoke) {
        val args = invoke.parseArgs(CloseSessionArgs::class.java)
        activity.runOnUiThread {
            val previous = AccountSessionCoordinator.currentActiveSpec()
            val act = AccountSessionCoordinator.invalidateAndClose(args.switchSeq)
            act?.closeAndFinishFromManager(keepPage = previous != null && args.switchSeq > previous.switchSeq)
            invoke.resolve(JSObject())
        }
    }

    @Command
    fun deleteProfile(invoke: Invoke) {
        val args = invoke.parseArgs(DeleteProfileArgs::class.java)
        activity.runOnUiThread {
            try {
                if (!WebViewFeature.isFeatureSupported(WebViewFeature.MULTI_PROFILE)) {
                    RecentAccountPages.discardProfile(args.uuid)
                    LegacyCookieVault.deleteProfile(activity, args.uuid)
                    invoke.resolve(JSObject())
                    return@runOnUiThread
                }
                if (AccountSessionCoordinator.isUuidActive(args.uuid)) {
                    invoke.reject(AccountSessionLanguage.text("目标 Profile 视图尚未销毁", "Target profile view is still active"))
                    return@runOnUiThread
                }
                RecentAccountPages.discardProfile(args.uuid)
                val store = ProfileStore.getInstance()
                if (store.allProfileNames.contains(args.uuid)) {
                    val deleted = store.deleteProfile(args.uuid)
                    if (!deleted) {
                        invoke.reject(AccountSessionLanguage.text("系统 Profile 正在被占用，待下次启动重试", "System profile is busy; retry after restart"))
                        return@runOnUiThread
                    }
                }
                invoke.resolve(JSObject())
            } catch (t: Throwable) {
                invoke.reject(t.message ?: AccountSessionLanguage.text("删除 Android Profile 失败", "Failed to delete Android profile"))
            }
        }
    }

    @Command
    fun copyProfileCookie(invoke: Invoke) {
        val args = invoke.parseArgs(CopyProfileCookieArgs::class.java)
        activity.runOnUiThread {
            try {
                val cookies = if (!args.text.isNullOrEmpty()) {
                    args.text!!
                } else if (!WebViewFeature.isFeatureSupported(WebViewFeature.MULTI_PROFILE)) {
                    LegacyCookieVault.getCookieForUrl(activity, args.uuid, args.url)
                } else {
                    ProfileStore.getInstance().getProfile(args.uuid)
                        ?.cookieManager?.getCookie(args.url)
                }
                if (cookies.isNullOrEmpty()) {
                    invoke.reject(AccountSessionLanguage.text("该账号暂无可复制的 Cookie，请先登录", "No cookies to copy yet. Please sign in first."))
                    return@runOnUiThread
                }
                val clipboard = activity.getSystemService(ClipboardManager::class.java)
                if (clipboard == null) {
                    invoke.reject(AccountSessionLanguage.text("无法写入系统剪贴板，请重试", "Failed to write to clipboard. Please retry."))
                    return@runOnUiThread
                }
                val clip = ClipData.newPlainText("Cookie", cookies)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    clip.description.extras = PersistableBundle().apply {
                        putBoolean(ClipDescription.EXTRA_IS_SENSITIVE, true)
                    }
                }
                clipboard.setPrimaryClip(clip)
                invoke.resolve(JSObject())
            } catch (error: Exception) {
                invoke.reject(AccountSessionLanguage.text("复制 Cookie 失败，请稍后重试", "Failed to copy cookies. Please retry later."))
            }
        }
    }

    @Command
    fun importProfileCookies(invoke: Invoke) {
        val args = invoke.parseArgs(ImportProfileCookiesArgs::class.java)
        activity.runOnUiThread {
            try {
                val pairs = ArrayList<Pair<String, String>>()
                if (args.cookieSpecs.isNotEmpty()) {
                    for (spec in args.cookieSpecs) {
                        val name = spec.name.trim()
                        if (name.isEmpty()) continue
                        val rawDom = spec.domain.trim().lowercase()
                        val bareHost = rawDom.trimStart('.')
                        val targetUrl = if (bareHost.isNotEmpty() && !bareHost.contains('/') && !bareHost.contains(' ')) {
                            "https://$bareHost/"
                        } else {
                            args.url
                        }
                        val path = spec.path.ifBlank { "/" }
                        val maxAge = (spec.maxAgeSecs ?: 604800L).coerceIn(60L, 365L * 86400L)
                        val sb = StringBuilder()
                        sb.append(name).append('=').append(spec.value)
                        if (!name.startsWith("__Host-") && rawDom.startsWith(".")) {
                            sb.append("; Domain=").append(rawDom)
                        }
                        sb.append("; Path=").append(path)
                        sb.append("; Max-Age=").append(maxAge)
                        if (spec.secure) sb.append("; Secure")
                        if (spec.httpOnly) sb.append("; HttpOnly")
                        when (spec.sameSite?.trim()?.lowercase()) {
                            "lax" -> sb.append("; SameSite=Lax")
                            "strict" -> sb.append("; SameSite=Strict")
                            "none", "no_restriction" -> sb.append("; SameSite=None")
                        }
                        pairs.add(Pair(targetUrl, sb.toString()))
                    }
                } else {
                    for (header in args.cookies) {
                        if (header.isNotBlank()) {
                            val targetUrl = resolveCookieTargetUrl(header, args.url)
                            pairs.add(Pair(targetUrl, header))
                        }
                    }
                }
                if (pairs.isEmpty()) {
                    invoke.reject(AccountSessionLanguage.text("未生成可写入 Android 容器的 Cookie，请检查格式", "No valid cookies found for Android profile. Check format."))
                    return@runOnUiThread
                }
                RecentAccountPages.discardProfile(args.uuid)
                if (!WebViewFeature.isFeatureSupported(WebViewFeature.MULTI_PROFILE)) {
                    LegacyCookieVault.setCookies(activity, args.uuid, pairs, args.clearHosts.toList()) {
                        invoke.resolve(JSObject())
                    }
                    return@runOnUiThread
                }
                val cookieManager = ProfileStore.getInstance().getOrCreateProfile(args.uuid).cookieManager
                cookieManager.setAcceptCookie(true)
                val clearOps = ArrayList<Pair<String, String>>()
                for (rawHost in args.clearHosts) {
                    val host = rawHost.trim().trimStart('.').lowercase()
                    if (host.isEmpty() || host.contains('/') || host.contains(' ')) continue
                    val hostUrl = "https://$host/"
                    val existing = cookieManager.getCookie(hostUrl)
                    if (!existing.isNullOrBlank()) {
                        for (part in existing.split(';')) {
                            val eq = part.indexOf('=')
                            if (eq <= 0) continue
                            val cname = part.substring(0, eq).trim()
                            if (cname.isEmpty()) continue
                            clearOps.add(Pair(hostUrl, "$cname=; Path=/; Max-Age=0"))
                            if (!cname.startsWith("__Host-")) {
                                clearOps.add(Pair(hostUrl, "$cname=; Domain=.$host; Path=/; Max-Age=0"))
                            }
                        }
                    }
                }
                val writeNewPairs = {
                    val remaining = AtomicInteger(pairs.size)
                    for ((targetUrl, header) in pairs) {
                        cookieManager.setCookie(targetUrl, header) {
                            if (remaining.decrementAndGet() == 0) {
                                cookieManager.flush()
                                invoke.resolve(JSObject())
                            }
                        }
                    }
                }
                if (clearOps.isEmpty()) {
                    writeNewPairs()
                } else {
                    val clearRemaining = AtomicInteger(clearOps.size)
                    for ((clearUrl, clearHeader) in clearOps) {
                        cookieManager.setCookie(clearUrl, clearHeader) {
                            if (clearRemaining.decrementAndGet() == 0) {
                                writeNewPairs()
                            }
                        }
                    }
                }
            } catch (error: Exception) {
                invoke.reject(AccountSessionLanguage.text("导入 Cookie 失败，请检查格式后重试", "Failed to import cookies. Check format and retry."))
            }
        }
    }

    private fun resolveCookieTargetUrl(header: String, fallbackUrl: String): String {
        val parts = header.split(';')
        for (i in 1 until parts.size) {
            val kv = parts[i].trim()
            if (kv.startsWith("domain=", ignoreCase = true)) {
                val rawDomain = kv.substring(7).trim().trim('.', ' ', '"')
                if (rawDomain.isNotEmpty() && !rawDomain.contains('/') && !rawDomain.contains(' ')) {
                    return "https://$rawDomain/"
                }
            }
        }
        return fallbackUrl
    }

    @Command
    fun exportProfileCookies(invoke: Invoke) {
        val args = invoke.parseArgs(ExportProfileCookiesArgs::class.java)
        activity.runOnUiThread {
            try {
                if (!WebViewFeature.isFeatureSupported(WebViewFeature.MULTI_PROFILE)) {
                    val ret = JSObject().apply {
                        put("cookies", LegacyCookieVault.exportCookies(activity, args.uuid, args.urls.toList(), args.allowedHosts.toList()))
                    }
                    invoke.resolve(ret)
                    return@runOnUiThread
                }
                val profileStore = ProfileStore.getInstance()
                val cookieManager = profileStore.getProfile(args.uuid)?.cookieManager
                    ?: if (profileStore.allProfileNames.contains(args.uuid)) {
                        profileStore.getOrCreateProfile(args.uuid).cookieManager
                    } else {
                        null
                    }
                val arr = JSArray()
                val allowedSet = args.allowedHosts
                    .map { it.trim().trimStart('.').lowercase() }
                    .filter { it.isNotEmpty() }
                    .toSet()
                if (cookieManager != null) {
                    val seen = HashSet<String>()
                    for (rawUrl in args.urls) {
                        val u = rawUrl.trim()
                        if (u.isEmpty()) continue
                        val host = try {
                            Uri.parse(u).host?.lowercase()?.trimStart('.') ?: ""
                        } catch (_: Exception) {
                            ""
                        }
                        if (host.isEmpty()) continue
                        val rawCookie = cookieManager.getCookie(u) ?: continue
                        for (pair in rawCookie.split(';')) {
                            val trimmed = pair.trim()
                            val eqIdx = trimmed.indexOf('=')
                            if (eqIdx <= 0) continue
                            val name = trimmed.substring(0, eqIdx).trim()
                            val value = trimmed.substring(eqIdx + 1).trim()
                            if (name.isEmpty()) continue
                            val dedupKey = "$host|$name"
                            if (!seen.add(dedupKey)) continue
                            val exportedDomain = if (!name.startsWith("__Host-") && allowedSet.contains(host)) {
                                ".$host"
                            } else {
                                host
                            }
                            val item = JSObject().apply {
                                put("name", name)
                                put("value", value)
                                put("domain", exportedDomain)
                                put("path", "/")
                                put("secure", u.startsWith("https://", ignoreCase = true))
                                put("httpOnly", false)
                                put("maxAgeSecs", 604800L)
                            }
                            arr.put(item)
                        }
                    }
                }
                val ret = JSObject().apply {
                    put("cookies", arr)
                }
                invoke.resolve(ret)
            } catch (error: Exception) {
                invoke.reject(AccountSessionLanguage.text("导出 Cookie 失败，请稍后重试", "Failed to export cookies. Please retry later."))
            }
        }
    }

    /**
     * Start/stop foreground service ruang saling chat.
     * Balasan: { running: Boolean, notificationGranted: Boolean }.
     * Start hanya sah saat aplikasi di depan (aturan Android 12+);
     * kegagalan di-reject dengan pesan Indonesia, tidak diam-diam.
     */
    @Command
    fun setGroupRelayBackground(invoke: Invoke) {
        val args = invoke.parseArgs(SetGroupRelayBackgroundArgs::class.java)
        activity.runOnUiThread {
            try {
                if (args.enabled) {
                    GroupRelayForegroundService.start(activity)
                } else {
                    GroupRelayForegroundService.stop(activity)
                }
                invoke.resolve(JSObject().apply {
                    put("running", args.enabled)
                    put(
                        "notificationGranted",
                        GroupRelayForegroundService.notificationGranted(activity),
                    )
                })
            } catch (t: Throwable) {
                invoke.reject(
                    t.message
                        ?: "Gagal menjalankan ruang saling chat di latar belakang.",
                )
            }
        }
    }

    /**
     * Start/stop foreground service khusus login Google Drive.
     * Dipanggil Rust sebelum browser sistem dibuka dan sesudah
     * refresh token tersimpan/gagal, supaya Android tidak membunuh
     * proses yang menunggu callback loopback.
     */
    @Command
    fun setDriveOAuthBackground(invoke: Invoke) {
        val args = invoke.parseArgs(SetGroupRelayBackgroundArgs::class.java)
        activity.runOnUiThread {
            try {
                if (args.enabled) {
                    DriveOAuthForegroundService.start(activity)
                } else {
                    DriveOAuthForegroundService.stop(activity)
                }
                invoke.resolve(JSObject().apply {
                    put("running", args.enabled)
                    put(
                        "notificationGranted",
                        GroupRelayForegroundService.notificationGranted(activity),
                    )
                })
            } catch (t: Throwable) {
                invoke.reject(
                    t.message
                        ?: "Gagal menjaga aplikasi tetap hidup selama login Google Drive.",
                )
            }
        }
    }

    @Command
    fun openExternalUrl(invoke: Invoke) {
        val args = invoke.parseArgs(OpenExternalUrlArgs::class.java)
        activity.runOnUiThread {
            try {
                val uri = Uri.parse(args.url)
                val scheme = uri.scheme?.lowercase() ?: ""
                if (scheme != "http" && scheme != "https") {
                    invoke.reject(AccountSessionLanguage.text("仅允许打开 http/https 外部链接", "Only http/https external URLs are allowed"))
                    return@runOnUiThread
                }
                // Gemini/ChatGPT tidak pernah dibuka di browser
                // eksternal; login/impor cookie di dalam aplikasi.
                val host = uri.host?.lowercase() ?: ""
                if (host == "gemini.google.com" || host.endsWith(".gemini.google.com") ||
                    host == "chatgpt.com" || host.endsWith(".chatgpt.com") ||
                    host == "auth.openai.com"
                ) {
                    invoke.reject("Gemini/ChatGPT dibuka di dalam aplikasi, bukan browser eksternal.")
                    return@runOnUiThread
                }
                val intent = Intent(Intent.ACTION_VIEW, uri).apply {
                    addCategory(Intent.CATEGORY_BROWSABLE)
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
                }
                activity.startActivity(intent)
                invoke.resolve(JSObject())
            } catch (t: Throwable) {
                invoke.reject(t.message ?: AccountSessionLanguage.text("无法调用系统浏览器打开链接", "Failed to open URL in system browser"))
            }
        }
    }

    @Command
    fun openAuthTab(invoke: Invoke) {
        val args = invoke.parseArgs(OpenExternalUrlArgs::class.java)
        activity.runOnUiThread {
            try {
                val uri = Uri.parse(args.url)
                val scheme = uri.scheme?.lowercase() ?: ""
                if (scheme != "http" && scheme != "https") {
                    invoke.reject(AccountSessionLanguage.text("仅允许打开 http/https 授权链接", "Only http/https authorization URLs are allowed"))
                    return@runOnUiThread
                }
                val host = uri.host?.lowercase() ?: ""
                if (host == "gemini.google.com" || host.endsWith(".gemini.google.com") ||
                    host == "chatgpt.com" || host.endsWith(".chatgpt.com") ||
                    host == "auth.openai.com"
                ) {
                    invoke.reject("Gemini/ChatGPT dibuka di dalam aplikasi, bukan browser eksternal.")
                    return@runOnUiThread
                }
                val customTabPkg = runCatching {
                    CustomTabsClient.getPackageName(activity, null)
                }.getOrNull()
                val customTabsIntent = CustomTabsIntent.Builder()
                    .setShowTitle(true)
                    .setShareState(CustomTabsIntent.SHARE_STATE_OFF)
                    .setInstantAppsEnabled(false)
                    .build()
                if (!customTabPkg.isNullOrBlank()) {
                    customTabsIntent.intent.`package` = customTabPkg
                }
                try {
                    customTabsIntent.launchUrl(activity, uri)
                } catch (_: Throwable) {
                    val fallback = Intent(Intent.ACTION_VIEW, uri).apply {
                        addCategory(Intent.CATEGORY_BROWSABLE)
                    }
                    activity.startActivity(fallback)
                }
                invoke.resolve(JSObject())
            } catch (t: Throwable) {
                invoke.reject(t.message ?: AccountSessionLanguage.text("无法打开授权弹窗", "Unable to open auth tab"))
            }
        }
    }

    @Command
    fun fetchText(invoke: Invoke) {
        val args = invoke.parseArgs(FetchTextArgs::class.java)
        thread(name = "maam-update-fetch") {
            var conn: HttpURLConnection? = null
            try {
                conn = openHttpConnection(args.url, args.userAgent, args.accept, 20_000)
                val status = conn.responseCode
                val stream = if (status in 200..299) conn.inputStream else conn.errorStream
                val body = if (stream != null) {
                    stream.use { input ->
                        val out = ByteArrayOutputStream()
                        val buf = ByteArray(8192)
                        var totalRead = 0
                        while (true) {
                            val n = input.read(buf)
                            if (n <= 0) break
                            totalRead += n
                            if (totalRead > 2 * 1024 * 1024) {
                                throw IllegalStateException(AccountSessionLanguage.text("响应内容过大", "Response body too large"))
                            }
                            out.write(buf, 0, n)
                        }
                        out.toString(Charsets.UTF_8.name())
                    }
                } else {
                    ""
                }
                val ret = JSObject().apply {
                    put("status", status)
                    put("body", body)
                }
                invoke.resolve(ret)
            } catch (t: Throwable) {
                invoke.reject(t.message ?: AccountSessionLanguage.text("网络请求失败", "Network request failed"))
            } finally {
                conn?.disconnect()
            }
        }
    }

    @Command
    fun httpRequest(invoke: Invoke) {
        val args = invoke.parseArgs(HttpRequestArgs::class.java)
        thread(name = "maam-relay-http") {
            var conn: HttpURLConnection? = null
            try {
                val method = args.method.uppercase()
                if (method !in setOf("GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS")) {
                    throw IllegalArgumentException(AccountSessionLanguage.text("不支持的 HTTP 方法", "Unsupported HTTP method"))
                }
                val parsed = URL(args.url)
                val allowLocalHttp =
                    parsed.protocol.equals("http", ignoreCase = true) && isPrivateOrLocalHost(parsed.host ?: "")
                if (!parsed.protocol.equals("https", ignoreCase = true) && !allowLocalHttp) {
                    throw IllegalArgumentException(AccountSessionLanguage.text("仅允许 HTTPS 或局域网内网 WebDAV 地址", "Only HTTPS or private LAN HTTP URLs are allowed"))
                }
                conn = (parsed.openConnection() as HttpURLConnection).apply {
                    instanceFollowRedirects = false
                    connectTimeout = 15_000
                    readTimeout = 60_000
                    requestMethod = method
                    useCaches = false
                    args.headers?.forEach { (k, v) ->
                        setRequestProperty(k, v)
                    }
                    if (args.body != null && (method == "POST" || method == "PUT" || method == "PATCH")) {
                        doOutput = true
                        val bytes = args.body!!.toByteArray(Charsets.UTF_8)
                        setFixedLengthStreamingMode(bytes.size)
                        outputStream.use { it.write(bytes) }
                    }
                }
                val status = conn.responseCode
                val stream = if (status in 200..299) conn.inputStream else conn.errorStream
                val body = if (stream != null) {
                    stream.use { input ->
                        val out = ByteArrayOutputStream()
                        val buf = ByteArray(8192)
                        var totalRead = 0
                        while (true) {
                            val n = input.read(buf)
                            if (n <= 0) break
                            totalRead += n
                            if (totalRead > 24 * 1024 * 1024) {
                                throw IllegalStateException(AccountSessionLanguage.text("响应内容过大", "Response body too large"))
                            }
                            out.write(buf, 0, n)
                        }
                        out.toString(Charsets.UTF_8.name())
                    }
                } else {
                    ""
                }
                val ret = JSObject().apply {
                    put("status", status)
                    put("body", body)
                }
                invoke.resolve(ret)
            } catch (t: Throwable) {
                invoke.reject(t.message ?: AccountSessionLanguage.text("网络请求失败", "Network request failed"))
            } finally {
                conn?.disconnect()
            }
        }
    }

    private fun isPrivateOrLocalHost(host: String): Boolean {
        val lower = host.trim().lowercase()
        if (lower == "localhost" || lower.endsWith(".local") || lower == "127.0.0.1" || lower == "::1" || lower == "[::1]") {
            return true
        }
        val parts = lower.split(".").mapNotNull { it.toIntOrNull() }
        if (parts.size != 4 || parts.any { it !in 0..255 }) {
            return false
        }
        if (parts[0] == 10 || parts[0] == 127) return true
        if (parts[0] == 192 && parts[1] == 168) return true
        if (parts[0] == 172 && parts[1] in 16..31) return true
        if (parts[0] == 169 && parts[1] == 254) return true
        return false
    }

    // ---- Update APK: izin instal dulu, lalu unduh (bisa resume), lalu installer ----
    // Konfirmasi installer sistem Android untuk sideload tetap wajib dan di luar
    // kendali aplikasi; yang dihilangkan hanya klik kedua di aplikasi setelah
    // kembali dari Pengaturan: ActivityResultLauncher melanjutkan otomatis.

    private data class PendingUpdate(
        val url: String,
        val sha256: String?,
        val filename: String,
        val userAgent: String,
    )

    private fun canInstallPackages(): Boolean =
        Build.VERSION.SDK_INT < Build.VERSION_CODES.O ||
            activity.packageManager.canRequestPackageInstalls()

    private fun pendingUpdatePrefs() =
        activity.getSharedPreferences("maam_pending_update", Context.MODE_PRIVATE)

    private fun savePendingUpdate(args: DownloadApkArgs) {
        pendingUpdatePrefs().edit()
            .putString("url", args.url)
            .putString("sha256", args.sha256)
            .putString("filename", args.filename)
            .putString("userAgent", args.userAgent)
            .putLong("savedAtMs", System.currentTimeMillis())
            .apply()
    }

    private fun clearPendingUpdate() {
        pendingUpdatePrefs().edit().clear().apply()
    }

    private fun loadPendingUpdate(): PendingUpdate? {
        val prefs = pendingUpdatePrefs()
        val url = prefs.getString("url", null)?.takeIf { it.isNotEmpty() } ?: return null
        val savedAtMs = prefs.getLong("savedAtMs", 0L)
        // Tertunda hanya untuk perjalanan singkat ke Pengaturan; yang basi
        // dibuang agar installer tidak terbuka sendiri jauh sesudahnya.
        if (savedAtMs <= 0L || System.currentTimeMillis() - savedAtMs > 30 * 60 * 1000L) {
            clearPendingUpdate()
            return null
        }
        return PendingUpdate(
            url = url,
            sha256 = prefs.getString("sha256", null),
            filename = prefs.getString("filename", "") ?: "",
            userAgent = prefs.getString("userAgent", "") ?: "",
        )
    }

    /**
     * Proses aplikasi bisa mati saat pengguna di Pengaturan. Saat aplikasi
     * dibuka lagi dan izin sudah diberikan, lanjutkan update tertunda tanpa
     * klik apa pun; bila izin belum ada, buang tertunda (klik manual berikutnya
     * tetap memakai cache APK bila valid).
     */
    private fun resumePendingUpdateIfReady() {
        val pending = loadPendingUpdate() ?: return
        if (!canInstallPackages()) {
            clearPendingUpdate()
            return
        }
        if (!updateInFlight.compareAndSet(false, true)) return
        clearPendingUpdate()
        val args = DownloadApkArgs().apply {
            url = pending.url
            sha256 = pending.sha256
            filename = pending.filename
            userAgent = pending.userAgent
        }
        startDownloadAndInstall(args, null)
    }

    private fun completeUpdate(invoke: Invoke?, status: String, message: String) {
        updateInFlight.set(false)
        invoke?.resolve(JSObject().apply {
            put("status", status)
            put("message", message)
        })
    }

    private fun failUpdate(invoke: Invoke?, error: String) {
        updateInFlight.set(false)
        AccountSessionCoordinator.emitUpdateProgress("error", 0L, null, null, error)
        invoke?.reject(error)
    }

    private fun installPermissionIntent(): Intent = Intent(
        Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
        Uri.parse("package:${activity.packageName}"),
    )
    // Tanpa FLAG_ACTIVITY_NEW_TASK: flag itu membuat hasil ActivityResult
    // langsung batal sehingga auto-resume tidak pernah terpanggil.

    /**
     * Buka Pengaturan izin instal dan panggil [onResult] saat pengguna kembali.
     * onResult(granted, awaitingReturn): awaitingReturn=true hanya pada fallback
     * tanpa ComponentActivity, ketika hasil kembali tidak bisa diamati.
     */
    private fun requestInstallPermission(onResult: (granted: Boolean, awaitingReturn: Boolean) -> Unit) {
        activity.runOnUiThread {
            val compActivity = activity as? ComponentActivity
            if (compActivity == null) {
                try {
                    activity.startActivity(installPermissionIntent())
                    onResult(false, true)
                } catch (t: Throwable) {
                    onResult(false, false)
                }
                return@runOnUiThread
            }
            try {
                val key = "maam_install_perm_${installPermSeq.incrementAndGet()}"
                var launcher: ActivityResultLauncher<Intent>? = null
                launcher = compActivity.activityResultRegistry.register(
                    key,
                    ActivityResultContracts.StartActivityForResult(),
                ) {
                    launcher?.unregister()
                    onResult(canInstallPackages(), false)
                }
                launcher.launch(installPermissionIntent())
            } catch (t: Throwable) {
                try {
                    activity.startActivity(installPermissionIntent())
                    onResult(false, true)
                } catch (t2: Throwable) {
                    onResult(false, false)
                }
            }
        }
    }

    private fun emitNeedsPermission(downloaded: Long, total: Long?, percent: Int?, message: String) {
        AccountSessionCoordinator.emitUpdateProgress(
            stage = "needs_permission",
            downloaded = downloaded,
            total = total,
            percent = percent,
            message = message,
        )
    }

    private fun permissionAutoMessage(): String = AccountSessionLanguage.localized(
        "Aktifkan \"Instal aplikasi tidak dikenal\" di Pengaturan, lalu kembali — unduhan dan instalasi lanjut otomatis, tanpa klik lagi.",
        "Enable \"Install unknown apps\" in Settings, then come back — download and install continue automatically, no second tap needed.",
        "请在设置中开启“允许安装未知来源应用”，返回后将自动继续下载并安装，无需再次点击。",
    )

    private fun permissionDeniedMessage(): String = AccountSessionLanguage.localized(
        "Izin instal belum diberikan. Aktifkan \"Instal aplikasi tidak dikenal\" untuk aplikasi ini, lalu coba lagi.",
        "Install permission was not granted. Enable \"Install unknown apps\" for this app, then try again.",
        "尚未授予安装权限。请为本应用开启“允许安装未知来源应用”后重试。",
    )

    private fun permissionManualMessage(): String = AccountSessionLanguage.localized(
        "Aktifkan \"Instal aplikasi tidak dikenal\" di Pengaturan, lalu kembali dan ketuk Instal lagi.",
        "Enable \"Install unknown apps\" in Settings, then return and tap Install again.",
        "请先开启“允许安装未知来源应用”，开启后返回再次点击安装。",
    )

    @Command
    fun downloadAndInstallApk(invoke: Invoke) {
        val args = invoke.parseArgs(DownloadApkArgs::class.java)
        if (!updateInFlight.compareAndSet(false, true)) {
            invoke.reject(
                AccountSessionLanguage.localized(
                    "Update lain sedang berjalan, tunggu sampai selesai.",
                    "Another update is already in progress. Please wait for it to finish.",
                    "已有更新正在进行，请等待完成。",
                ),
            )
            return
        }
        // Izin dicek SEBELUM unduh: bila belum ada, minta dulu dan lanjutkan
        // otomatis saat kembali dari Pengaturan (tanpa klik kedua).
        if (canInstallPackages()) {
            clearPendingUpdate()
            startDownloadAndInstall(args, invoke)
            return
        }
        savePendingUpdate(args)
        emitNeedsPermission(0L, null, null, permissionAutoMessage())
        requestInstallPermission { granted, awaitingReturn ->
            when {
                granted -> {
                    clearPendingUpdate()
                    startDownloadAndInstall(args, invoke)
                }
                awaitingReturn -> completeUpdate(invoke, "needs_permission", permissionManualMessage())
                else -> {
                    clearPendingUpdate()
                    emitNeedsPermission(0L, null, null, permissionDeniedMessage())
                    completeUpdate(invoke, "needs_permission", permissionDeniedMessage())
                }
            }
        }
    }

    private fun contentRangeStart(conn: HttpURLConnection): Long? =
        conn.getHeaderField("Content-Range")?.let {
            Regex("""bytes\s+(\d+)-""").find(it)?.groupValues?.get(1)?.toLongOrNull()
        }

    private fun contentRangeTotal(conn: HttpURLConnection): Long? =
        conn.getHeaderField("Content-Range")?.let {
            Regex("""/(\d+)\s*$""").find(it)?.groupValues?.get(1)?.toLongOrNull()
        }

    private fun startDownloadAndInstall(args: DownloadApkArgs, invoke: Invoke?) {
        thread(name = "maam-update-apk") {
            var conn: HttpURLConnection? = null
            val rawName = args.filename.substringAfterLast('/').substringAfterLast('\\').trim()
            val safeName = rawName
                .replace(Regex("""[^A-Za-z0-9._-]"""), "_")
                .trimStart('.')
                .ifEmpty { "update.apk" }
                .let { if (it.endsWith(".apk", ignoreCase = true)) it else "$it.apk" }
            val updatesDir = File(activity.cacheDir, "updates").apply { mkdirs() }
            val targetFile = File(updatesDir, safeName)
            val partFile = File(updatesDir, "$safeName.part")
            val partMetaFile = File(updatesDir, "$safeName.part.meta")
            val expectedSha = args.sha256?.trim()?.lowercase()?.takeIf { it.isNotEmpty() }

            try {
                val canReuse = targetFile.exists() && targetFile.length() > 0L && (
                    (expectedSha != null && computeSha256Hex(targetFile) == expectedSha) ||
                        (expectedSha == null && lastDownloadedUrl == args.url && lastDownloadedPath == targetFile.absolutePath)
                )

                if (!canReuse) {
                    // Resume .part hanya bila SHA akhir akan diverifikasi dan
                    // meta membuktikan .part berasal dari URL+SHA yang sama.
                    var resumeFrom = 0L
                    if (expectedSha != null && partFile.exists() && partFile.length() > 0L) {
                        val meta = try {
                            partMetaFile.readText()
                        } catch (t: Throwable) {
                            ""
                        }
                        if (meta == "${args.url}\n$expectedSha") {
                            resumeFrom = partFile.length()
                        } else {
                            partFile.delete()
                            partMetaFile.delete()
                        }
                    } else if (partFile.exists()) {
                        partFile.delete()
                        partMetaFile.delete()
                    }

                    var attempt = 0
                    while (true) {
                        attempt++
                        AccountSessionCoordinator.emitUpdateProgress(
                            stage = "downloading",
                            downloaded = resumeFrom,
                            total = null,
                            percent = if (resumeFrom > 0L) null else 0,
                            message = if (resumeFrom > 0L) {
                                AccountSessionLanguage.localized(
                                    "Melanjutkan unduhan installer…",
                                    "Resuming installer download…",
                                    "正在继续下载安装包…",
                                )
                            } else {
                                AccountSessionLanguage.localized(
                                    "Menghubungkan ke server unduhan…",
                                    "Connecting to download server…",
                                    "正在连接下载服务器…",
                                )
                            },
                        )
                        val headers = if (resumeFrom > 0L) {
                            mapOf("Range" to "bytes=$resumeFrom-")
                        } else {
                            emptyMap()
                        }
                        val connection = openHttpConnection(args.url, args.userAgent, null, 60_000, headers)
                        conn = connection
                        val status = connection.responseCode

                        if (status == 416 && resumeFrom > 0L) {
                            // .part mungkin sudah lengkap, atau sudah basi.
                            connection.disconnect()
                            conn = null
                            AccountSessionCoordinator.emitUpdateProgress(
                                stage = "verifying",
                                downloaded = partFile.length(),
                                total = partFile.length(),
                                percent = 100,
                                message = AccountSessionLanguage.localized(
                                    "Memverifikasi keutuhan installer…",
                                    "Verifying installer integrity…",
                                    "正在校验安装包完整性…",
                                ),
                            )
                            if (expectedSha != null && partFile.exists() &&
                                computeSha256Hex(partFile) == expectedSha
                            ) {
                                break
                            }
                            partFile.delete()
                            partMetaFile.delete()
                            resumeFrom = 0L
                            if (attempt >= 2) {
                                throw IllegalStateException(
                                    AccountSessionLanguage.localized(
                                        "Unduhan installer tidak bisa dilanjutkan, coba lagi.",
                                        "Installer download could not be resumed. Please retry.",
                                        "安装包下载无法继续，请重试。",
                                    ),
                                )
                            }
                            continue
                        }
                        if (status !in 200..299) {
                            throw IllegalStateException(
                                AccountSessionLanguage.localized(
                                    "Gagal mengunduh update (HTTP $status)",
                                    "Failed to download update (HTTP $status)",
                                    "下载更新包失败（HTTP $status）",
                                ),
                            )
                        }
                        val appending = status == 206 && resumeFrom > 0L &&
                            contentRangeStart(connection) == resumeFrom
                        if (status == 206 && !appending) {
                            // Server menjawab rentang yang tidak diminta: mulai ulang sekali.
                            connection.disconnect()
                            conn = null
                            partFile.delete()
                            partMetaFile.delete()
                            resumeFrom = 0L
                            if (attempt >= 2) {
                                throw IllegalStateException(
                                    AccountSessionLanguage.localized(
                                        "Server unduhan menjawab rentang yang salah, coba lagi.",
                                        "Download server returned an unexpected range. Please retry.",
                                        "下载服务器返回了错误的范围，请重试。",
                                    ),
                                )
                            }
                            continue
                        }
                        if (!appending) {
                            // HTTP 200: server mengabaikan Range, unduh dari awal.
                            resumeFrom = 0L
                        }
                        val totalBytes = if (appending) {
                            contentRangeTotal(connection)
                                ?: connection.contentLengthLong.takeIf { it > 0L }?.plus(resumeFrom)
                        } else {
                            connection.contentLengthLong.takeIf { it > 0L }
                        }
                        if (expectedSha != null) {
                            partMetaFile.writeText("${args.url}\n$expectedSha")
                        }
                        val digest = MessageDigest.getInstance("SHA-256")
                        if (appending) {
                            FileInputStream(partFile).use { input ->
                                val buf = ByteArray(16 * 1024)
                                while (true) {
                                    val n = input.read(buf)
                                    if (n <= 0) break
                                    digest.update(buf, 0, n)
                                }
                            }
                        }
                        var downloaded = resumeFrom
                        var lastEmitTime = 0L
                        var lastEmitPercent = -1
                        connection.inputStream.use { input ->
                            FileOutputStream(partFile, appending).use { output ->
                                val buf = ByteArray(16 * 1024)
                                while (true) {
                                    val n = input.read(buf)
                                    if (n <= 0) break
                                    output.write(buf, 0, n)
                                    digest.update(buf, 0, n)
                                    downloaded += n
                                    val pct = totalBytes?.let {
                                        ((downloaded * 100L) / it).toInt().coerceIn(0, 100)
                                    }
                                    val now = System.currentTimeMillis()
                                    if (now - lastEmitTime >= 150L || (pct != null && pct != lastEmitPercent)) {
                                        lastEmitTime = now
                                        if (pct != null) lastEmitPercent = pct
                                        AccountSessionCoordinator.emitUpdateProgress(
                                            stage = "downloading",
                                            downloaded = downloaded,
                                            total = totalBytes,
                                            percent = pct,
                                            message = AccountSessionLanguage.localized(
                                                "Mengunduh installer…",
                                                "Downloading installer…",
                                                "正在下载安装包…",
                                            ),
                                        )
                                    }
                                }
                                output.fd.sync()
                            }
                        }
                        connection.disconnect()
                        conn = null

                        if (totalBytes != null && downloaded != totalBytes) {
                            // .part dipertahankan: klik berikutnya melanjutkan.
                            throw IllegalStateException(
                                AccountSessionLanguage.localized(
                                    "Unduhan terputus sebelum selesai. Coba lagi untuk melanjutkan.",
                                    "Download was interrupted before finishing. Retry to resume.",
                                    "下载在完成前中断，请重试以继续。",
                                ),
                            )
                        }
                        AccountSessionCoordinator.emitUpdateProgress(
                            stage = "verifying",
                            downloaded = downloaded,
                            total = totalBytes,
                            percent = 100,
                            message = AccountSessionLanguage.localized(
                                "Memverifikasi keutuhan installer…",
                                "Verifying installer integrity…",
                                "正在校验安装包完整性…",
                            ),
                        )
                        val actualSha = digest.digest().joinToString("") { "%02x".format(it) }
                        if (expectedSha != null && actualSha != expectedSha) {
                            partFile.delete()
                            partMetaFile.delete()
                            throw IllegalStateException(
                                AccountSessionLanguage.localized(
                                    "Verifikasi SHA-256 installer gagal. Silakan coba lagi.",
                                    "Installer SHA-256 verification failed. Please retry.",
                                    "安装包 SHA-256 校验失败，请重试。",
                                ),
                            )
                        }
                        break
                    }

                    if (targetFile.exists()) {
                        targetFile.delete()
                    }
                    if (!partFile.renameTo(targetFile)) {
                        FileInputStream(partFile).use { input ->
                            FileOutputStream(targetFile).use { output ->
                                input.copyTo(output)
                                output.fd.sync()
                            }
                        }
                        partFile.delete()
                    }
                    partMetaFile.delete()
                    updatesDir.listFiles()?.forEach { f ->
                        if (f.name != targetFile.name) {
                            f.delete()
                        }
                    }
                    lastDownloadedUrl = args.url
                    lastDownloadedPath = targetFile.absolutePath
                }

                launchInstallerOrRequestPermission(targetFile, args, invoke)
            } catch (t: Throwable) {
                // .part sengaja dipertahankan agar unduhan berikutnya bisa resume;
                // yang rusak sudah dihapus di jalur SHA/rentang di atas.
                val err = t.message ?: AccountSessionLanguage.localized(
                    "Gagal mengunduh update",
                    "Failed to download update",
                    "下载更新包失败",
                )
                failUpdate(invoke, err)
            } finally {
                conn?.disconnect()
            }
        }
    }

    private fun launchInstallerOrRequestPermission(
        targetFile: File,
        args: DownloadApkArgs,
        invoke: Invoke?,
    ) {
        if (canInstallPackages()) {
            launchInstaller(targetFile, invoke)
            return
        }
        // Izin dicabut selama unduh: APK sudah utuh di cache, minta izin lalu
        // buka installer otomatis saat kembali — tetap tanpa klik kedua.
        savePendingUpdate(args)
        emitNeedsPermission(targetFile.length(), targetFile.length(), 100, permissionAutoMessage())
        requestInstallPermission { granted, awaitingReturn ->
            when {
                granted -> {
                    clearPendingUpdate()
                    verifyCacheAndLaunch(targetFile, args, invoke)
                }
                awaitingReturn -> completeUpdate(invoke, "needs_permission", permissionManualMessage())
                else -> {
                    clearPendingUpdate()
                    emitNeedsPermission(
                        targetFile.length(),
                        targetFile.length(),
                        100,
                        permissionDeniedMessage(),
                    )
                    completeUpdate(invoke, "needs_permission", permissionDeniedMessage())
                }
            }
        }
    }

    private fun verifyCacheAndLaunch(targetFile: File, args: DownloadApkArgs, invoke: Invoke?) {
        val expectedSha = args.sha256?.trim()?.lowercase()?.takeIf { it.isNotEmpty() }
        if (expectedSha == null) {
            launchInstaller(targetFile, invoke)
            return
        }
        thread(name = "maam-update-verify") {
            val valid = targetFile.exists() && targetFile.length() > 0L &&
                computeSha256Hex(targetFile) == expectedSha
            if (valid) {
                launchInstaller(targetFile, invoke)
            } else {
                // Cache berubah/rusak selama di Pengaturan: unduh ulang sekali.
                startDownloadAndInstall(args, invoke)
            }
        }
    }

    private fun launchInstaller(targetFile: File, invoke: Invoke?) {
        activity.runOnUiThread {
            try {
                AccountSessionCoordinator.emitUpdateProgress(
                    stage = "installing",
                    downloaded = targetFile.length(),
                    total = targetFile.length(),
                    percent = 100,
                    message = AccountSessionLanguage.localized(
                        "Membuka installer sistem…",
                        "Opening system installer…",
                        "正在打开系统安装器…",
                    ),
                )
                // ACTION_VIEW + FileProvider dipertahankan (fallback terbukti);
                // PackageInstaller session tidak dipakai agar jalur ini tidak rusak.
                val apkUri = FileProvider.getUriForFile(
                    activity,
                    "${activity.packageName}.downloadprovider",
                    targetFile,
                )
                val installIntent = Intent(Intent.ACTION_VIEW).apply {
                    setDataAndType(apkUri, "application/vnd.android.package-archive")
                    addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_GRANT_READ_URI_PERMISSION)
                }
                activity.startActivity(installIntent)
                val msg = AccountSessionLanguage.localized(
                    "Installer sistem terbuka. Ikuti petunjuk untuk menyelesaikan update.",
                    "System installer opened. Follow prompts to update.",
                    "已调起系统安装器，请按提示完成覆盖更新。",
                )
                AccountSessionCoordinator.emitUpdateProgress(
                    stage = "ready",
                    downloaded = targetFile.length(),
                    total = targetFile.length(),
                    percent = 100,
                    message = msg,
                )
                completeUpdate(invoke, "installer_launched", msg)
            } catch (t: Throwable) {
                val err = t.message ?: AccountSessionLanguage.localized(
                    "Gagal membuka installer sistem",
                    "Failed to open system installer",
                    "调起系统安装器失败",
                )
                failUpdate(invoke, err)
            }
        }
    }

    private fun openHttpConnection(
        rawUrl: String,
        userAgent: String,
        accept: String?,
        readTimeoutMs: Int,
        extraHeaders: Map<String, String> = emptyMap(),
    ): HttpURLConnection {
        var currentUrl = URL(rawUrl)
        if (!currentUrl.protocol.equals("https", ignoreCase = true)) {
            throw IllegalArgumentException(AccountSessionLanguage.localized("Hanya URL update HTTPS yang diizinkan", "Only HTTPS update URLs are allowed", "仅允许 HTTPS 更新地址"))
        }
        for (hop in 0 until 10) {
            val conn = (currentUrl.openConnection() as HttpURLConnection).apply {
                connectTimeout = 15_000
                readTimeout = readTimeoutMs
                instanceFollowRedirects = false
                if (userAgent.isNotEmpty()) {
                    setRequestProperty("User-Agent", userAgent)
                }
                if (!accept.isNullOrEmpty()) {
                    setRequestProperty("Accept", accept)
                }
                // Header ekstra (mis. Range untuk resume) dikirim ulang di
                // setiap hop redirect, bukan hanya request pertama.
                for ((name, value) in extraHeaders) {
                    setRequestProperty(name, value)
                }
            }
            val code = conn.responseCode
            if (code == HttpURLConnection.HTTP_MOVED_PERM ||
                code == HttpURLConnection.HTTP_MOVED_TEMP ||
                code == HttpURLConnection.HTTP_SEE_OTHER ||
                code == 307 ||
                code == 308
            ) {
                val location = conn.getHeaderField("Location")
                conn.disconnect()
                if (location.isNullOrEmpty()) {
                    throw IllegalStateException(AccountSessionLanguage.localized("Redirect tanpa header Location", "Redirect missing Location header", "重定向缺少 Location 头"))
                }
                val nextUrl = URL(currentUrl, location)
                if (!nextUrl.protocol.equals("https", ignoreCase = true)) {
                    throw IllegalStateException(AccountSessionLanguage.localized("Redirect ke URL non-HTTPS ditolak", "Redirect to non-HTTPS URL rejected", "重定向到非 HTTPS 地址已被拒绝"))
                }
                currentUrl = nextUrl
                continue
            }
            return conn
        }
        throw IllegalStateException(AccountSessionLanguage.localized("Terlalu banyak redirect jaringan", "Too many network redirects", "网络重定向次数过多"))
    }

    @Command
    fun saveDownload(invoke: Invoke) {
        val args = invoke.parseArgs(SaveDownloadArgs::class.java)
        val context = activity.applicationContext
        thread {
            try {
                val mediaCache = File(context.applicationInfo.dataDir, "media_cache").canonicalFile
                val staging = File(context.cacheDir, "download_staging").canonicalFile
                val source = File(args.source).canonicalFile
                require((source.parentFile == mediaCache || source.parentFile == staging) && source.isFile) {
                    AccountSessionLanguage.text("缓存文件不存在", "Cached file not found")
                }
                val saved = AndroidDownloads.save(context, args.filename, args.mimeType) { out ->
                    source.inputStream().use { input -> input.copyTo(out) }
                }
                val location = if (saved.publicDownloads) {
                    "Download/${saved.filename}"
                } else {
                    saved.directory?.resolve(saved.filename)?.absolutePath ?: saved.filename
                }
                invoke.resolve(JSObject().apply { put("location", location) })
            } catch (error: Exception) {
                invoke.reject(error.message ?: AccountSessionLanguage.text("保存文件失败", "Could not save file"))
            }
        }
    }

    @Command
    fun getDeviceIdentity(invoke: Invoke) {
        val context = activity.applicationContext
        val rawId = try {
            Settings.Secure.getString(context.contentResolver, Settings.Secure.ANDROID_ID)?.trim().orEmpty()
        } catch (_: Throwable) {
            ""
        }
        val deviceId = if (rawId.isNotEmpty() && !rawId.equals("9774d56d682e549c", ignoreCase = true)) {
            val digest = MessageDigest.getInstance("SHA-256")
                .digest("diehao-dev-v1:android:$rawId".toByteArray(Charsets.UTF_8))
                .joinToString("") { "%02x".format(it) }
            "dev_and_${digest.take(24)}"
        } else {
            ""
        }
        val manufacturer = (Build.MANUFACTURER ?: "").trim()
        val model = (Build.MODEL ?: "").trim()
        val rawName = when {
            manufacturer.isEmpty() -> model
            model.isEmpty() -> manufacturer
            model.startsWith(manufacturer, ignoreCase = true) -> model
            else -> "$manufacturer $model"
        }.trim()
        val deviceName = if (rawName.isNotEmpty()) {
            rawName.replaceFirstChar { if (it.isLowerCase()) it.titlecase(Locale.getDefault()) else it.toString() }
        } else {
            "Android"
        }
        val ret = JSObject().apply {
            put("deviceId", deviceId)
            put("deviceName", deviceName)
        }
        invoke.resolve(ret)
    }

    @Command
    fun ensureLocalNetworkPermission(invoke: Invoke) {
        if (Build.VERSION.SDK_INT < 37) {
            invoke.resolve(JSObject().apply { put("granted", true) })
            return
        }
        val permission = "android.permission.ACCESS_LOCAL_NETWORK"
        if (ContextCompat.checkSelfPermission(activity, permission) == PackageManager.PERMISSION_GRANTED) {
            invoke.resolve(JSObject().apply { put("granted", true) })
            return
        }
        val compActivity = activity as? ComponentActivity
        if (compActivity == null) {
            invoke.resolve(JSObject().apply { put("granted", false) })
            return
        }
        activity.runOnUiThread {
            try {
                val key = "maam_lan_perm_${localNetPermSeq.incrementAndGet()}"
                var launcher: ActivityResultLauncher<String>? = null
                launcher = compActivity.activityResultRegistry.register(
                    key,
                    ActivityResultContracts.RequestPermission(),
                ) { granted ->
                    launcher?.unregister()
                    invoke.resolve(JSObject().apply { put("granted", granted) })
                }
                launcher.launch(permission)
            } catch (t: Throwable) {
                invoke.reject(
                    t.message ?: AccountSessionLanguage.text(
                        "请求本地网络权限失败",
                        "Failed to request local network permission",
                    ),
                )
            }
        }
    }

    @Command
    fun scanQrCode(invoke: Invoke) {
        activity.runOnUiThread {
            try {
                QrScannerBridge.setCallback { content, cancelled, error ->
                    if (error != null) {
                        invoke.reject(error)
                    } else {
                        val ret = JSObject().apply {
                            put("content", content ?: "")
                            put("cancelled", cancelled)
                        }
                        invoke.resolve(ret)
                    }
                }
                val intent = Intent(activity, QrScannerActivity::class.java)
                activity.startActivity(intent)
            } catch (t: Throwable) {
                invoke.reject(t.message ?: AccountSessionLanguage.text("无法打开扫码界面", "Could not open the QR scanner"))
            }
        }
    }

    private fun appPinStatusObject(status: AppLock.Status): JSObject = JSObject().apply {
        put("enabled", status.enabled)
        put("biometric", status.biometric)
        put("biometricAvailable", status.biometricAvailable)
    }

    @Command
    fun appPinStatus(invoke: Invoke) {
        invoke.resolve(appPinStatusObject(AppLock.status(activity)))
    }

    @Command
    fun setAppPin(invoke: Invoke) {
        try {
            val args = invoke.parseArgs(SetAppPinArgs::class.java)
            val status = AppLock.setPin(activity, args.pin, args.biometric)
            invoke.resolve(appPinStatusObject(status))
        } catch (t: Throwable) {
            invoke.reject(t.message ?: "Gagal memasang PIN.")
        }
    }

    @Command
    fun clearAppPin(invoke: Invoke) {
        try {
            val args = invoke.parseArgs(ClearAppPinArgs::class.java)
            val status = AppLock.clearPin(activity, args.pin)
            invoke.resolve(appPinStatusObject(status))
        } catch (t: Throwable) {
            invoke.reject(t.message ?: "Gagal mematikan PIN.")
        }
    }

    /** Ambil teks hasil Share (sekali ambil lalu dihapus). Kosong = tidak ada. */
    @Command
    fun takeSharedText(invoke: Invoke) {
        val text = SharedTextStore.take(activity)
        invoke.resolve(JSObject().apply { put("text", text ?: "") })
    }

    private fun computeSha256Hex(file: File): String {
        val digest = MessageDigest.getInstance("SHA-256")
        FileInputStream(file).use { input ->
            val buf = ByteArray(16 * 1024)
            while (true) {
                val n = input.read(buf)
                if (n <= 0) break
                digest.update(buf, 0, n)
            }
        }
        return digest.digest().joinToString("") { "%02x".format(it) }
    }
}
