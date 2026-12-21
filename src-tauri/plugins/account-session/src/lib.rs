#[cfg(mobile)]
use serde::{Deserialize, Serialize};
#[cfg(mobile)]
use tauri::{
  ipc::Channel,
  plugin::{Builder, PluginHandle, TauriPlugin},
  AppHandle, Manager, Runtime,
};

#[cfg(target_os = "ios")]
tauri::ios_plugin_binding!(init_plugin_account_session);

#[cfg(mobile)]
pub struct MobileSessionBridge<R: Runtime>(pub PluginHandle<R>);

#[cfg(mobile)]
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenMobileAccountPayload {
  pub provider_id: String,
  pub provider_name: String,
  pub uuid: String,
  pub alias: String,
  pub auto_alias: bool,
  pub entry_url: String,
  pub allowed_hosts: Vec<String>,
  pub proxy_url: Option<String>,
  pub timezone: Option<String>,
  pub timezone_init_script: Option<String>,
  pub switch_seq: u64,
  pub view_instance_id: u64,
  pub is_cold_start: bool,
  #[serde(default)]
  pub desktop_bridge_script: Option<String>,
  /// Avatar akun aktif untuk bar native (opsional, klien lama mengabaikan).
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub avatar_url: Option<String>,
  /// Persen kuota akun aktif 0-100 bila diketahui.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub quota_percent: Option<u8>,
  /// True bila sesi ini memakai proxy per akun.
  #[serde(default)]
  pub proxy_active: bool,
  /// Akun Muse/Gemini/ChatGPT (+ akun aktif) untuk strip pindah cepat native.
  #[serde(default, skip_serializing_if = "Vec::is_empty")]
  pub strip_accounts: Vec<MobileStripAccount>,
}

/// Satu entri strip avatar pindah cepat di bar native mobile.
#[cfg(mobile)]
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileStripAccount {
  pub provider_id: String,
  pub uuid: String,
  pub alias: String,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub avatar_url: Option<String>,
  #[serde(default, skip_serializing_if = "Option::is_none")]
  pub quota_percent: Option<u8>,
  #[serde(default)]
  pub proxy_active: bool,
}

#[cfg(mobile)]
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileCapabilitiesResponse {
  pub multi_profile_supported: bool,
  pub profile_names: Vec<String>,
}

#[cfg(mobile)]
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum MobileSessionEvent {
  #[serde(rename_all = "camelCase")]
  PageCommitVisible {
    provider_id: String,
    uuid: String,
    switch_seq: u64,
    view_instance_id: u64,
    url: String,
  },
  #[serde(rename_all = "camelCase")]
  IdentityDetected {
    provider_id: String,
    uuid: String,
    switch_seq: u64,
    view_instance_id: u64,
    identity: String,
    #[serde(default)]
    avatar_url: Option<String>,
    #[serde(default)]
    quota_text: Option<String>,
    #[serde(default)]
    quota_percent: Option<u8>,
    #[serde(default)]
    quota_detail_json: Option<String>,
  },
  #[serde(rename_all = "camelCase")]
  SessionFailed {
    switch_seq: u64,
    view_instance_id: u64,
    reason: String,
  },
  #[serde(rename_all = "camelCase")]
  ActivityClosed {
    switch_seq: u64,
    view_instance_id: u64,
  },
  #[serde(rename_all = "camelCase")]
  ExternalAuthUnavailable {
    switch_seq: u64,
    view_instance_id: u64,
    reason: String,
    #[serde(default)]
    url: Option<String>,
  },
  #[serde(rename_all = "camelCase")]
  OAuthCallback {
    url: String,
  },
  #[serde(rename_all = "camelCase")]
  RecreateRequested {
    previous_switch_seq: u64,
  },
  #[serde(rename_all = "camelCase")]
  AppForegrounded {},
  #[serde(rename_all = "camelCase")]
  UpdateProgress {
    stage: String,
    downloaded: u64,
    #[serde(default)]
    total: Option<u64>,
    #[serde(default)]
    percent: Option<u8>,
    message: String,
  },
  #[serde(rename_all = "camelCase")]
  SessionLoggedOut {
    provider_id: String,
    uuid: String,
    switch_seq: u64,
    view_instance_id: u64,
  },
  #[serde(rename_all = "camelCase")]
  DesktopActionRequested {
    switch_seq: u64,
    view_instance_id: u64,
    request_id: String,
    raw_json: String,
    approved_by_user: bool,
  },
  #[serde(rename_all = "camelCase")]
  SwitchAccountRequested {
    provider_id: String,
    uuid: String,
    #[serde(default)]
    from_provider_id: Option<String>,
    #[serde(default)]
    from_uuid: Option<String>,
    #[serde(default)]
    switch_seq: u64,
    #[serde(default)]
    view_instance_id: u64,
  },
  #[serde(rename_all = "camelCase")]
  SharedTextReceived {},
}

#[cfg(mobile)]
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileFetchTextResponse {
  pub status: u16,
  pub body: String,
}

#[cfg(target_os = "android")]
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AndroidInstallApkResponse {
  pub status: String,
  pub message: String,
}

#[cfg(mobile)]
pub fn init<R: Runtime>() -> TauriPlugin<R> {
  Builder::new("account-session")
    .invoke_handler(tauri::generate_handler![
      commands::set_app_pin,
      commands::clear_app_pin,
      commands::app_pin_status,
      commands::take_shared_text,
    ])
    .setup(|app, api| {
      #[cfg(target_os = "android")]
      let handle =
        api.register_android_plugin("com.ldjx.accountmanager", "AccountSessionPlugin")?;
      #[cfg(target_os = "ios")]
      let handle = api.register_ios_plugin(init_plugin_account_session)?;
      app.manage(MobileSessionBridge(handle));
      Ok(())
    })
    .build()
}

#[cfg(mobile)]
pub async fn subscribe_events(
  app: &AppHandle,
  channel: Channel<serde_json::Value>,
) -> Result<(), String> {
  let bridge = app.state::<MobileSessionBridge<tauri::Wry>>();
  bridge
    .0
    .run_mobile_plugin_async::<serde_json::Value>(
      "subscribeEvents",
      serde_json::json!({ "channel": channel }),
    )
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

/// Start/stop Android foreground service ruang saling chat.
/// Ok(notification_granted). Di iOS tidak ada service: Ok(true).
#[cfg(mobile)]
pub async fn set_group_relay_background(
  app: &AppHandle,
  enabled: bool,
) -> Result<bool, String> {
  #[cfg(target_os = "android")]
  {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Resp {
      #[serde(default)]
      notification_granted: bool,
    }
    let bridge = app.state::<MobileSessionBridge<tauri::Wry>>();
    let resp: Resp = bridge
      .0
      .run_mobile_plugin_async(
        "setGroupRelayBackground",
        serde_json::json!({ "enabled": enabled }),
      )
      .await
      .map_err(|e| e.to_string())?;
    Ok(resp.notification_granted)
  }
  #[cfg(target_os = "ios")]
  {
    let _ = (app, enabled);
    Ok(true)
  }
}

/// Start/stop Android foreground service khusus login Google Drive.
/// Dipakai hanya selama OAuth loopback menunggu callback dan token
/// disimpan. Di iOS tidak ada service: Ok(true).
#[cfg(mobile)]
pub async fn set_drive_oauth_background(
  app: &AppHandle,
  enabled: bool,
) -> Result<bool, String> {
  #[cfg(target_os = "android")]
  {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Resp {
      #[serde(default)]
      notification_granted: bool,
    }
    let bridge = app.state::<MobileSessionBridge<tauri::Wry>>();
    let resp: Resp = bridge
      .0
      .run_mobile_plugin_async(
        "setDriveOAuthBackground",
        serde_json::json!({ "enabled": enabled }),
      )
      .await
      .map_err(|e| e.to_string())?;
    Ok(resp.notification_granted)
  }
  #[cfg(target_os = "ios")]
  {
    let _ = (app, enabled);
    Ok(true)
  }
}

#[cfg(mobile)]
pub async fn set_ui_language(app: &AppHandle, language: &str) -> Result<(), String> {
  let bridge = app.state::<MobileSessionBridge<tauri::Wry>>();
  bridge
    .0
    .run_mobile_plugin_async::<serde_json::Value>(
      "setUiLanguage",
      serde_json::json!({ "language": language }),
    )
    .await
    .map(|_| ())
    .map_err(|err| err.to_string())
}

#[cfg(mobile)]
pub async fn check_capabilities(app: &AppHandle) -> Result<MobileCapabilitiesResponse, String> {
  let bridge = app.state::<MobileSessionBridge<tauri::Wry>>();
  bridge
    .0
    .run_mobile_plugin_async("checkCapabilities", serde_json::json!({}))
    .await
    .map_err(|e| e.to_string())
}

#[cfg(mobile)]
pub async fn open_account_session(
  app: &AppHandle,
  payload: OpenMobileAccountPayload,
) -> Result<(), String> {
  let bridge = app.state::<MobileSessionBridge<tauri::Wry>>();
  bridge
    .0
    .run_mobile_plugin_async::<serde_json::Value>("openAccountSession", payload)
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

#[cfg(mobile)]
pub async fn update_account_title(
  app: &AppHandle,
  switch_seq: u64,
  title: &str,
) -> Result<(), String> {
  let bridge = app.state::<MobileSessionBridge<tauri::Wry>>();
  bridge
    .0
    .run_mobile_plugin_async::<serde_json::Value>(
      "updateAccountTitle",
      serde_json::json!({ "switchSeq": switch_seq, "title": title }),
    )
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

#[cfg(mobile)]
pub async fn eval_active_webview_js(
  app: &AppHandle,
  switch_seq: u64,
  script: &str,
) -> Result<(), String> {
  let bridge = app.state::<MobileSessionBridge<tauri::Wry>>();
  bridge
    .0
    .run_mobile_plugin_async::<serde_json::Value>(
      "evalActiveWebviewJs",
      serde_json::json!({ "switchSeq": switch_seq, "script": script }),
    )
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

#[cfg(mobile)]
pub async fn close_active_session(app: &AppHandle, switch_seq: u64) -> Result<(), String> {
  let bridge = app.state::<MobileSessionBridge<tauri::Wry>>();
  bridge
    .0
    .run_mobile_plugin_async::<serde_json::Value>(
      "closeActiveSession",
      serde_json::json!({ "switchSeq": switch_seq }),
    )
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

#[cfg(mobile)]
pub async fn delete_profile(app: &AppHandle, uuid: &str) -> Result<(), String> {
  let bridge = app.state::<MobileSessionBridge<tauri::Wry>>();
  bridge
    .0
    .run_mobile_plugin_async::<serde_json::Value>(
      "deleteProfile",
      serde_json::json!({ "uuid": uuid }),
    )
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

#[cfg(mobile)]
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileImportedCookie {
  pub name: String,
  pub value: String,
  pub domain: String,
  pub path: String,
  pub secure: bool,
  pub http_only: bool,
  pub same_site: Option<String>,
  pub max_age_secs: Option<i64>,
}

#[cfg(mobile)]
pub async fn copy_profile_cookie(
  app: &AppHandle,
  uuid: &str,
  url: &str,
  text: Option<String>,
) -> Result<(), String> {
  let bridge = app.state::<MobileSessionBridge<tauri::Wry>>();
  bridge
    .0
    .run_mobile_plugin_async::<serde_json::Value>(
      "copyProfileCookie",
      serde_json::json!({ "uuid": uuid, "url": url, "text": text }),
    )
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

#[cfg(mobile)]
pub async fn import_profile_cookies(
  app: &AppHandle,
  uuid: &str,
  url: &str,
  cookies: Vec<String>,
  cookie_specs: Vec<MobileImportedCookie>,
  clear_hosts: Vec<String>,
) -> Result<(), String> {
  let bridge = app.state::<MobileSessionBridge<tauri::Wry>>();
  bridge
    .0
    .run_mobile_plugin_async::<serde_json::Value>(
      "importProfileCookies",
      serde_json::json!({
        "uuid": uuid,
        "url": url,
        "cookies": cookies,
        "cookieSpecs": cookie_specs,
        "clearHosts": clear_hosts,
      }),
    )
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

#[cfg(mobile)]
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileExportedCookie {
  pub name: String,
  pub value: String,
  pub domain: String,
  pub path: String,
  pub secure: bool,
  pub http_only: bool,
  pub same_site: Option<String>,
  pub max_age_secs: Option<i64>,
}

#[cfg(mobile)]
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MobileExportCookiesResponse {
  cookies: Vec<MobileExportedCookie>,
}

#[cfg(mobile)]
pub async fn export_profile_cookies(
  app: &AppHandle,
  uuid: &str,
  allowed_hosts: Vec<String>,
  urls: Vec<String>,
) -> Result<Vec<MobileExportedCookie>, String> {
  let bridge = app.state::<MobileSessionBridge<tauri::Wry>>();
  let resp: MobileExportCookiesResponse = bridge
    .0
    .run_mobile_plugin_async(
      "exportProfileCookies",
      serde_json::json!({ "uuid": uuid, "allowedHosts": allowed_hosts, "urls": urls }),
    )
    .await
    .map_err(|e| e.to_string())?;
  Ok(resp.cookies)
}

#[cfg(mobile)]
pub async fn open_external_url(app: &AppHandle, url: &str) -> Result<(), String> {
  let bridge = app.state::<MobileSessionBridge<tauri::Wry>>();
  bridge
    .0
    .run_mobile_plugin_async::<serde_json::Value>(
      "openExternalUrl",
      serde_json::json!({ "url": url }),
    )
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

#[cfg(target_os = "android")]
pub async fn open_auth_tab(app: &AppHandle, url: &str) -> Result<(), String> {
  let bridge = app.state::<MobileSessionBridge<tauri::Wry>>();
  bridge
    .0
    .run_mobile_plugin_async::<serde_json::Value>(
      "openAuthTab",
      serde_json::json!({ "url": url }),
    )
    .await
    .map(|_| ())
    .map_err(|e| e.to_string())
}

#[cfg(target_os = "ios")]
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MobileWebAuthResponse {
  callback_url: String,
}

#[cfg(target_os = "ios")]
pub async fn authenticate_web_session(
  app: &AppHandle,
  url: &str,
  callback_scheme: &str,
  ephemeral: bool,
) -> Result<String, String> {
  let bridge = app.state::<MobileSessionBridge<tauri::Wry>>();
  let resp: MobileWebAuthResponse = bridge
    .0
    .run_mobile_plugin_async(
      "authenticateWebSession",
      serde_json::json!({
        "url": url,
        "callbackScheme": callback_scheme,
        "ephemeral": ephemeral,
      }),
    )
    .await
    .map_err(|e| e.to_string())?;
  Ok(resp.callback_url)
}

#[cfg(mobile)]
pub async fn fetch_text(
  app: &AppHandle,
  url: &str,
  user_agent: &str,
  accept: Option<&str>,
) -> Result<MobileFetchTextResponse, String> {
  let bridge = app.state::<MobileSessionBridge<tauri::Wry>>();
  bridge
    .0
    .run_mobile_plugin_async(
      "fetchText",
      serde_json::json!({
        "url": url,
        "userAgent": user_agent,
        "accept": accept,
      }),
    )
    .await
    .map_err(|e| e.to_string())
}

#[cfg(mobile)]
pub async fn http_request(
  app: &AppHandle,
  method: &str,
  url: &str,
  headers: std::collections::HashMap<String, String>,
  body: Option<String>,
) -> Result<MobileFetchTextResponse, String> {
  let bridge = app.state::<MobileSessionBridge<tauri::Wry>>();
  bridge
    .0
    .run_mobile_plugin_async(
      "httpRequest",
      serde_json::json!({
        "method": method,
        "url": url,
        "headers": headers,
        "body": body,
      }),
    )
    .await
    .map_err(|e| e.to_string())
}

#[cfg(mobile)]
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileDeviceIdentity {
  pub device_id: String,
  pub device_name: String,
}

#[cfg(mobile)]
pub async fn get_device_identity(app: &AppHandle) -> Result<MobileDeviceIdentity, String> {
  let bridge = app.state::<MobileSessionBridge<tauri::Wry>>();
  bridge
    .0
    .run_mobile_plugin_async("getDeviceIdentity", serde_json::json!({}))
    .await
    .map_err(|e| e.to_string())
}

#[cfg(mobile)]
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileScanQrResponse {
  pub content: String,
  pub cancelled: bool,
}

#[cfg(target_os = "android")]
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LocalNetworkPermissionResponse {
  granted: bool,
}

#[cfg(mobile)]
pub async fn ensure_local_network_permission(app: &AppHandle) -> Result<bool, String> {
  #[cfg(target_os = "android")]
  {
    let bridge = app.state::<MobileSessionBridge<tauri::Wry>>();
    let resp: LocalNetworkPermissionResponse = bridge
      .0
      .run_mobile_plugin_async("ensureLocalNetworkPermission", serde_json::json!({}))
      .await
      .map_err(|e| e.to_string())?;
    Ok(resp.granted)
  }
  #[cfg(target_os = "ios")]
  {
    let _ = app;
    Ok(true)
  }
}

#[cfg(mobile)]
pub async fn scan_qr_code(app: &AppHandle) -> Result<MobileScanQrResponse, String> {
  let bridge = app.state::<MobileSessionBridge<tauri::Wry>>();
  bridge
    .0
    .run_mobile_plugin_async("scanQrCode", serde_json::json!({}))
    .await
    .map_err(|e| e.to_string())
}

#[cfg(target_os = "android")]
pub async fn save_download(
  app: &AppHandle,
  source: &std::path::Path,
  filename: &str,
  mime_type: &str,
) -> Result<String, String> {
  #[derive(Deserialize)]
  struct SavedDownload {
    location: String,
  }

  let bridge = app.state::<MobileSessionBridge<tauri::Wry>>();
  let saved: SavedDownload = bridge
    .0
    .run_mobile_plugin_async(
      "saveDownload",
      serde_json::json!({ "source": source, "filename": filename, "mimeType": mime_type }),
    )
    .await
    .map_err(|err| err.to_string())?;
  Ok(saved.location)
}

#[cfg(target_os = "android")]
pub async fn download_and_install_apk(
  app: &AppHandle,
  url: &str,
  sha256: Option<&str>,
  filename: &str,
  user_agent: &str,
) -> Result<AndroidInstallApkResponse, String> {
  let bridge = app.state::<MobileSessionBridge<tauri::Wry>>();
  bridge
    .0
    .run_mobile_plugin_async(
      "downloadAndInstallApk",
      serde_json::json!({
        "url": url,
        "sha256": sha256,
        "filename": filename,
        "userAgent": user_agent,
      }),
    )
    .await
    .map_err(|e| e.to_string())
}

/// Status PIN aplikasi dari sisi native.
/// Kontrak frontend: `{ hasPin, biometric, biometricAvailable }`
/// (native Android mengirim `enabled` untuk hasPin).
#[cfg(mobile)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppPinStatus {
  pub has_pin: bool,
  #[serde(default)]
  pub biometric: bool,
  #[serde(default)]
  pub biometric_available: bool,
}

#[cfg(mobile)]
fn parse_app_pin_status(value: &serde_json::Value, fallback: bool) -> AppPinStatus {
  let (has_pin, biometric, biometric_available) = match value {
    serde_json::Value::Bool(b) => (*b, false, false),
    serde_json::Value::Object(map) => (
      ["hasPin", "enabled", "isSet", "set"]
        .iter()
        .find_map(|key| map.get(*key).and_then(serde_json::Value::as_bool))
        .unwrap_or(fallback),
      map
        .get("biometric")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false),
      map
        .get("biometricAvailable")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false),
    ),
    _ => (fallback, false, false),
  };
  AppPinStatus {
    has_pin,
    biometric,
    biometric_available,
  }
}

#[cfg(mobile)]
fn validate_app_pin(pin: &str) -> Result<(), String> {
  if !(4..=12).contains(&pin.len()) || !pin.bytes().all(|b| b.is_ascii_digit()) {
    return Err("PIN harus 4-12 digit angka".to_string());
  }
  Ok(())
}

/// Pasang/ganti PIN aplikasi.
/// Meneruskan ke perintah native `setAppPin { pin, biometric }`.
#[cfg(mobile)]
pub async fn set_app_pin<R: Runtime>(
  app: &AppHandle<R>,
  pin: &str,
  biometric: bool,
) -> Result<AppPinStatus, String> {
  validate_app_pin(pin)?;
  let bridge = app.state::<MobileSessionBridge<R>>();
  let resp: serde_json::Value = bridge
    .0
    .run_mobile_plugin_async(
      "setAppPin",
      serde_json::json!({ "pin": pin, "biometric": biometric }),
    )
    .await
    .map_err(|e| e.to_string())?;
  Ok(parse_app_pin_status(&resp, true))
}

/// Hapus PIN aplikasi (wajib PIN saat ini).
/// Meneruskan ke perintah native `clearAppPin { pin }`.
#[cfg(mobile)]
pub async fn clear_app_pin<R: Runtime>(
  app: &AppHandle<R>,
  pin: &str,
) -> Result<AppPinStatus, String> {
  let bridge = app.state::<MobileSessionBridge<R>>();
  let resp: serde_json::Value = bridge
    .0
    .run_mobile_plugin_async("clearAppPin", serde_json::json!({ "pin": pin }))
    .await
    .map_err(|e| e.to_string())?;
  Ok(parse_app_pin_status(&resp, false))
}

/// Status PIN aplikasi. Meneruskan ke perintah native `appPinStatus {}`.
#[cfg(mobile)]
pub async fn app_pin_status<R: Runtime>(app: &AppHandle<R>) -> Result<AppPinStatus, String> {
  let bridge = app.state::<MobileSessionBridge<R>>();
  let resp: serde_json::Value = bridge
    .0
    .run_mobile_plugin_async("appPinStatus", serde_json::json!({}))
    .await
    .map_err(|e| e.to_string())?;
  Ok(parse_app_pin_status(&resp, false))
}

/// Ambil teks hasil Share yang menunggu (sekali ambil, lalu kosong di native).
/// Meneruskan ke perintah native `takeSharedText {}`; menerima balasan
/// `string | { text: string | null } | null`.
#[cfg(mobile)]
pub async fn take_shared_text<R: Runtime>(app: &AppHandle<R>) -> Result<Option<String>, String> {
  let bridge = app.state::<MobileSessionBridge<R>>();
  let resp: serde_json::Value = bridge
    .0
    .run_mobile_plugin_async("takeSharedText", serde_json::json!({}))
    .await
    .map_err(|e| e.to_string())?;
  let text = match &resp {
    serde_json::Value::String(t) => Some(t.clone()),
    serde_json::Value::Object(map) => map
      .get("text")
      .and_then(serde_json::Value::as_str)
      .map(str::to_string),
    _ => None,
  };
  Ok(text.filter(|t| !t.trim().is_empty()))
}

/// Perintah plugin untuk frontend:
/// `invoke("plugin:account-session|set_app_pin", { pin, biometric })` dst.
#[cfg(mobile)]
mod commands {
  use super::AppPinStatus;
  use tauri::{AppHandle, Runtime};

  #[tauri::command]
  pub async fn set_app_pin<R: Runtime>(
    app: AppHandle<R>,
    pin: String,
    biometric: Option<bool>,
  ) -> Result<AppPinStatus, String> {
    super::set_app_pin(&app, &pin, biometric.unwrap_or(false)).await
  }

  #[tauri::command]
  pub async fn clear_app_pin<R: Runtime>(
    app: AppHandle<R>,
    pin: String,
  ) -> Result<AppPinStatus, String> {
    super::clear_app_pin(&app, &pin).await
  }

  #[tauri::command]
  pub async fn app_pin_status<R: Runtime>(app: AppHandle<R>) -> Result<AppPinStatus, String> {
    super::app_pin_status(&app).await
  }

  /// Balasan frontend: `{ text: string | null }`.
  #[tauri::command]
  pub async fn take_shared_text<R: Runtime>(
    app: AppHandle<R>,
  ) -> Result<serde_json::Value, String> {
    let text = super::take_shared_text(&app).await?;
    Ok(serde_json::json!({ "text": text }))
  }
}
