use crate::session_manager::SessionManager;
use crate::storage::{
    AccountKey, GroupWorkflowMode, ImChannelConfig, ImChannelKind, ImChannelReplyMode,
    ImChannelRuntimeStatus, ImChannelTargetKind, ImWechatQrPollResult, ImWechatQrStartResult,
    DEFAULT_WECHAT_ILINK_BASE_URL,
};
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use qrcode::render::svg as qr_svg;
use qrcode::QrCode;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, CONTENT_TYPE};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::AppHandle;
use tokio::sync::{oneshot, watch, Mutex as AsyncMutex, Semaphore};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use uuid::Uuid;

fn clip_err_body(raw: &str) -> String {
    raw.trim().chars().take(240).collect()
}

const QQ_AUTH_URL: &str = "https://bots.qq.com/app/getAppAccessToken";
const QQ_API_PROD: &str = "https://api.sgroup.qq.com";
const QQ_API_SANDBOX: &str = "https://sandbox.api.sgroup.qq.com";
const QQ_INTENT_GROUP_AND_C2C: u64 = 1 << 25; // 33554432

fn current_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn current_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn validate_wechat_base_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    let candidate = if trimmed.is_empty() {
        DEFAULT_WECHAT_ILINK_BASE_URL
    } else {
        trimmed
    };
    if !crate::protocol_client::is_safe_public_url(candidate, true) {
        return Err("微信 iLink 服务地址必须为公开可访问的 HTTPS 地址".to_string());
    }
    Ok(candidate.to_string())
}

fn normalize_wechat_base_url(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        DEFAULT_WECHAT_ILINK_BASE_URL.to_string()
    } else {
        trimmed.to_string()
    }
}

fn generate_wechat_uin_header() -> String {
    let num: u32 = rand::random();
    BASE64.encode(num.to_string().as_bytes())
}

fn build_wechat_headers(bot_token: Option<&str>) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if let Ok(uin_val) = HeaderValue::from_str(&generate_wechat_uin_header()) {
        headers.insert(HeaderName::from_static("x-wechat-uin"), uin_val);
    }
    if let Some(tok) = bot_token.map(str::trim).filter(|s| !s.is_empty()) {
        headers.insert(
            HeaderName::from_static("authorizationtype"),
            HeaderValue::from_static("ilink_bot_token"),
        );
        if let Ok(auth_val) = HeaderValue::from_str(&format!("Bearer {tok}")) {
            headers.insert(HeaderName::from_static("authorization"), auth_val);
        }
    }
    headers
}

fn render_qr_svg_data_url(content: &str) -> Result<String, String> {
    let trimmed = content.trim();
    let low = trimmed.to_ascii_lowercase();
    if low.starts_with("data:image/png;base64,")
        || low.starts_with("data:image/jpeg;base64,")
        || low.starts_with("data:image/webp;base64,")
    {
        if trimmed.len() <= 512 * 1024 {
            return Ok(trimmed.to_string());
        }
        return Err("微信二维码图片体积超出限制".to_string());
    }
    if low.starts_with("data:image/") {
        return Err("不支持非位图格式的二维码图片".to_string());
    }
    let code =
        QrCode::new(content.as_bytes()).map_err(|e| format!("生成微信登录二维码失败: {e}"))?;
    let svg_xml = code
        .render::<qr_svg::Color>()
        .min_dimensions(220, 220)
        .quiet_zone(true)
        .dark_color(qr_svg::Color("#0f172a"))
        .light_color(qr_svg::Color("#ffffff"))
        .build();
    Ok(format!(
        "data:image/svg+xml;base64,{}",
        BASE64.encode(svg_xml.as_bytes())
    ))
}

pub fn strip_note_action_blocks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("```") {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + 3..];
        let Some(nl_idx) = after_open.find('\n') else {
            out.push_str(&rest[start..]);
            return out.trim().to_string();
        };
        let lang = after_open[..nl_idx].trim().to_ascii_lowercase();
        let body_and_tail = &after_open[nl_idx + 1..];
        let (_close_idx, next_off) =
            if let Some((ls, le)) = crate::note_agent::find_closing_fence_line(body_and_tail) {
                (ls, le)
            } else if let Some(idx) = body_and_tail.find("```") {
                (idx, idx + 3)
            } else {
                out.push_str(&rest[start..]);
                return out.trim().to_string();
            };
        if lang == "note_action" || lang == "note-action" || lang == "noteaction" {
            rest = &body_and_tail[next_off..];
        } else {
            let consumed = 3 + nl_idx + 1 + next_off;
            out.push_str(&rest[start..start + consumed]);
            rest = &body_and_tail[next_off..];
        }
    }
    out.push_str(rest);
    out.trim().to_string()
}

pub fn split_text_chunks(text: &str, max_chars: usize, max_chunks: usize) -> Vec<String> {
    let cleaned = text.trim();
    if cleaned.is_empty() {
        return Vec::new();
    }
    let limit = max_chars.max(200);
    let cap = max_chunks.max(1);
    let chars: Vec<char> = cleaned.chars().collect();
    if chars.len() <= limit {
        return vec![cleaned.to_string()];
    }
    let mut chunks = Vec::new();
    let mut idx = 0usize;
    while idx < chars.len() && chunks.len() < cap {
        let remaining = chars.len() - idx;
        if remaining <= limit {
            chunks.push(chars[idx..].iter().collect());
            break;
        }
        if chunks.len() + 1 == cap {
            let suffix = "\n…（balasan terlalu panjang dan dipotong, lihat teks lengkap di aplikasi Remuse-pro）";
            let take_len = limit.saturating_sub(suffix.chars().count()).max(80);
            let mut s: String = chars[idx..(idx + take_len).min(chars.len())]
                .iter()
                .collect();
            s.push_str(suffix);
            chunks.push(s);
            break;
        }
        let window_end = (idx + limit).min(chars.len());
        let mut split_at = window_end;
        let search_floor = idx + limit / 2;
        for pos in (search_floor..window_end).rev() {
            if chars[pos] == '\n' {
                split_at = pos + 1;
                break;
            }
        }
        chunks.push(
            chars[idx..split_at]
                .iter()
                .collect::<String>()
                .trim_end()
                .to_string(),
        );
        idx = split_at;
        while idx < chars.len() && chars[idx] == '\n' {
            idx += 1;
        }
    }
    chunks
        .into_iter()
        .filter(|c| !c.trim().is_empty())
        .collect()
}

pub fn is_sender_allowed(cfg: &ImChannelConfig, sender_id: &str) -> bool {
    if cfg.allow_all_senders {
        return true;
    }
    let target = sender_id.trim();
    if target.is_empty() {
        return false;
    }
    if cfg.kind == ImChannelKind::WechatIlink
        && !cfg.wechat_user_id.trim().is_empty()
        && cfg.wechat_user_id.trim() == target
    {
        return true;
    }
    // DM Telegram pemilik: chat_id DM sama dengan id pengirimnya sendiri.
    if cfg.kind == ImChannelKind::Telegram
        && !cfg.telegram_chat_id.trim().is_empty()
        && cfg.telegram_chat_id.trim() == target
    {
        return true;
    }
    cfg.allowed_senders
        .iter()
        .any(|allowed| allowed.trim() == target)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboundMessage {
    pub channel_id: String,
    pub channel_name: String,
    pub kind: ImChannelKind,
    pub sender_id: String,
    pub sender_label: String,
    pub peer_id: String,
    pub is_group_peer: bool,
    pub reply_token: String,
    pub text: String,
}

/// Satu lampiran media grup yang dicerminkan ke kanal IM.
///
/// Kanal Telegram mengunggah berkas aslinya (byte dari `data`, atau dibaca
/// dari `local_path`); bila hanya `remote_url` yang tersedia, Telegram
/// menerima catatan terlihat berisi nama + tautannya, bukan diam-diam
/// dilewati. Kanal non-Telegram menerima teks + nama lampiran seperti
/// sebelumnya. `kind` memakai kosakata media grup yang sudah ada
/// ("image", "video", "audio", "document", "file", dan sejenisnya);
/// pemetaan ke metode Bot API juga mempertimbangkan `mime_type` dan
/// ekstensi `name`.
#[derive(Clone, Default)]
pub struct MirrorMedia {
    pub name: String,
    pub mime_type: Option<String>,
    pub kind: String,
    pub local_path: Option<std::path::PathBuf>,
    pub data: Option<Vec<u8>>,
    pub remote_url: Option<String>,
}

#[derive(Debug, Clone)]
struct QqTokenState {
    access_token: String,
    expires_at_secs: u64,
}

#[derive(Clone)]
pub struct QqTokenCache {
    app_id: String,
    client_secret: String,
    client: reqwest::Client,
    inner: Arc<AsyncMutex<Option<QqTokenState>>>,
}

impl QqTokenCache {
    pub fn new(app_id: String, client_secret: String, client: reqwest::Client) -> Self {
        Self {
            app_id,
            client_secret,
            client,
            inner: Arc::new(AsyncMutex::new(None)),
        }
    }

    pub async fn get_token(&self, force_refresh: bool) -> Result<String, String> {
        let now = current_epoch_secs();
        {
            let guard = self.inner.lock().await;
            if !force_refresh {
                if let Some(ref st) = *guard {
                    if st.expires_at_secs > now + 120 {
                        return Ok(st.access_token.clone());
                    }
                }
            }
        }

        let resp = self
            .client
            .post(QQ_AUTH_URL)
            .json(&json!({
              "appId": self.app_id.trim(),
              "clientSecret": self.client_secret.trim(),
            }))
            .send()
            .await
            .map_err(|e| format!("获取 QQ Bot Token 失败: {e}"))?;
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(format!(
                "获取 QQ Bot Token 失败 (HTTP {status}): {body_text}"
            ));
        }
        let val: Value = serde_json::from_str(&body_text)
            .map_err(|e| format!("解析 QQ Bot Token 响应失败: {e}"))?;
        let token = val
            .get("access_token")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("QQ Bot Token 响应缺少 access_token: {body_text}"))?
            .to_string();
        let expires_in = val
            .get("expires_in")
            .and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
            })
            .unwrap_or(7200);

        let mut guard = self.inner.lock().await;
        *guard = Some(QqTokenState {
            access_token: token.clone(),
            expires_at_secs: current_epoch_secs().saturating_add(expires_in),
        });
        Ok(token)
    }
}

#[derive(Clone)]
pub enum OutboundSink {
    Wechat {
        client: reqwest::Client,
        base_url: String,
        bot_token: String,
        to_user_id: String,
        context_token: String,
    },
    Qq {
        client: reqwest::Client,
        api_base: String,
        token_cache: QqTokenCache,
        peer_id: String,
        is_group_peer: bool,
        msg_id: String,
    },
    Telegram {
        client: reqwest::Client,
        bot_token: String,
        chat_id: String,
    },
}

/// Token bot Telegram tidak boleh pernah muncul di log/error/status:
/// pesan error reqwest memuat URL lengkap (yang berisi token), jadi URL
/// dibuang dan sisa teks dibersihkan dari token bila masih tersisa.
fn redact_telegram_token(text: &str, bot_token: &str) -> String {
    let token = bot_token.trim();
    if token.is_empty() {
        return text.to_string();
    }
    text.replace(token, "***")
}

fn telegram_request_error(err: reqwest::Error, bot_token: &str) -> String {
    redact_telegram_token(&err.without_url().to_string(), bot_token)
}

fn telegram_api_url(bot_token: &str, method: &str) -> String {
    format!("https://api.telegram.org/bot{}/{method}", bot_token.trim())
}

fn telegram_chat_id_value(chat_id: &str) -> Value {
    let trimmed = chat_id.trim();
    match trimmed.parse::<i64>() {
        Ok(n) => json!(n),
        Err(_) => json!(trimmed),
    }
}

fn telegram_chat_type_label(chat_type: &str) -> String {
    match chat_type.trim() {
        "private" => "Chat pribadi".to_string(),
        "group" => "Grup".to_string(),
        "supergroup" => "Supergrup".to_string(),
        "channel" => "Kanal".to_string(),
        other if !other.is_empty() => format!("Chat {other}"),
        _ => "Chat".to_string(),
    }
}

/// Label tujuan Telegram dari respons `getChat`, misalnya
/// `Supergrup “Grup Keluarga” (-100123)` atau `Chat pribadi “Alam” (12345)`.
/// Mengembalikan None bila respons tidak memuat jenis chat atau id-nya tidak
/// cocok dengan Chat ID numerik yang terkonfigurasi, agar status tidak
/// menampilkan tujuan yang salah.
fn telegram_destination_label(chat: &Value, configured_chat_id: &str) -> Option<String> {
    let chat_type = chat.get("type").and_then(|v| v.as_str())?.trim();
    if chat_type.is_empty() {
        return None;
    }
    let returned_id = chat.get("id").and_then(|v| v.as_i64());
    let configured = configured_chat_id.trim();
    if let Ok(configured_id) = configured.parse::<i64>() {
        if returned_id != Some(configured_id) {
            return None;
        }
    }
    let title = chat
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let person_name = {
        let first = chat
            .get("first_name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        let last = chat
            .get("last_name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        let joined = format!("{first} {last}").trim().to_string();
        if joined.is_empty() {
            None
        } else {
            Some(joined)
        }
    };
    let username = chat
        .get("username")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("@{}", s.trim_start_matches('@')));
    let name = title
        .or(person_name)
        .or_else(|| username.clone())
        .or_else(|| returned_id.map(|id| id.to_string()))
        .unwrap_or_else(|| configured.to_string());
    let name: String = name.chars().take(80).collect();
    let id_suffix = match (returned_id, username.as_deref()) {
        (Some(id), Some(user)) if configured.starts_with('@') => format!(" ({user} / {id})"),
        (Some(id), _) => format!(" ({id})"),
        (None, Some(user)) => format!(" ({user})"),
        (None, None) => String::new(),
    };
    Some(format!(
        "{} “{}”{}",
        telegram_chat_type_label(chat_type),
        name,
        id_suffix
    ))
}

const TELEGRAM_CAPTION_LIMIT: usize = 1024;
const TELEGRAM_PHOTO_LIMIT_BYTES: usize = 10 * 1024 * 1024;
const TELEGRAM_UPLOAD_LIMIT_BYTES: usize = 50 * 1024 * 1024;

/// Teks keluar yang sama untuk semua kanal: blok aksi catatan internal
/// dibuang, dan pesan yang isinya hanya blok itu diganti kalimat selesai.
fn clean_outbound_text(raw_text: &str) -> String {
    let cleaned = strip_note_action_blocks(raw_text);
    if cleaned.is_empty() {
        let low = raw_text.to_ascii_lowercase();
        if low.contains("```note_action")
            || low.contains("```note-action")
            || low.contains("```noteaction")
        {
            "Operasi catatan selesai.".to_string()
        } else {
            raw_text.trim().to_string()
        }
    } else {
        cleaned
    }
}

/// Bagi teks menjadi caption Telegram (maks 1024 karakter) + sisa teks yang
/// dikirim menyusul lewat sendMessage. Teks yang muat seluruhnya menjadi
/// caption tanpa sisa; teks kosong tidak menghasilkan caption.
fn split_telegram_caption(text: &str) -> (Option<String>, String) {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return (None, String::new());
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= TELEGRAM_CAPTION_LIMIT {
        return (Some(trimmed.to_string()), String::new());
    }
    // Potong di batas baris/kata terdekat bila ada di paruh kedua jendela
    // caption, supaya caption tidak berhenti di tengah kata.
    let floor = TELEGRAM_CAPTION_LIMIT / 2;
    let split_at = (floor..TELEGRAM_CAPTION_LIMIT)
        .rev()
        .find(|&i| chars[i] == '\n')
        .or_else(|| {
            (floor..TELEGRAM_CAPTION_LIMIT)
                .rev()
                .find(|&i| chars[i].is_whitespace())
        })
        .unwrap_or(TELEGRAM_CAPTION_LIMIT);
    let caption: String = chars[..split_at]
        .iter()
        .collect::<String>()
        .trim_end()
        .to_string();
    let remainder: String = chars[split_at..]
        .iter()
        .collect::<String>()
        .trim_start()
        .to_string();
    (Some(caption), remainder)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TelegramMediaMethod {
    Photo,
    Animation,
    Video,
    Audio,
    Voice,
    Document,
}

impl TelegramMediaMethod {
    fn api_method(self) -> &'static str {
        match self {
            TelegramMediaMethod::Photo => "sendPhoto",
            TelegramMediaMethod::Animation => "sendAnimation",
            TelegramMediaMethod::Video => "sendVideo",
            TelegramMediaMethod::Audio => "sendAudio",
            TelegramMediaMethod::Voice => "sendVoice",
            TelegramMediaMethod::Document => "sendDocument",
        }
    }

    fn field_name(self) -> &'static str {
        match self {
            TelegramMediaMethod::Photo => "photo",
            TelegramMediaMethod::Animation => "animation",
            TelegramMediaMethod::Video => "video",
            TelegramMediaMethod::Audio => "audio",
            TelegramMediaMethod::Voice => "voice",
            TelegramMediaMethod::Document => "document",
        }
    }
}

fn mirror_media_extension(name: &str) -> String {
    let base = name.trim().split(['?', '#']).next().unwrap_or("");
    let file = base.rsplit(['/', '\\']).next().unwrap_or(base);
    match file.rsplit_once('.') {
        Some((stem, ext)) if !stem.trim().is_empty() => ext
            .trim()
            .to_ascii_lowercase()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect(),
        _ => String::new(),
    }
}

/// Petakan kind/mime/ekstensi lampiran ke metode Bot API Telegram.
/// GIF selalu animasi, opus selalu pesan suara, foto di atas 10 MB turun
/// menjadi dokumen (batas sendPhoto), sisanya dokumen.
fn telegram_media_method(
    kind: &str,
    mime_type: Option<&str>,
    name: &str,
    size_bytes: usize,
) -> TelegramMediaMethod {
    let kind_norm = kind.trim().to_ascii_lowercase().replace(['-', ' '], "_");
    let mime_full = mime_type
        .map(|m| m.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let mime = mime_full.split(';').next().unwrap_or("").trim().to_string();
    let ext = mirror_media_extension(name);

    if matches!(kind_norm.as_str(), "gif" | "animation" | "animated_image")
        || mime == "image/gif"
        || ext == "gif"
    {
        return TelegramMediaMethod::Animation;
    }
    if matches!(
        kind_norm.as_str(),
        "voice" | "voice_note" | "voicenote" | "audio_note"
    ) || mime == "audio/opus"
        || (mime == "audio/ogg" && mime_full.contains("opus"))
        || ext == "opus"
    {
        return TelegramMediaMethod::Voice;
    }

    // sendPhoto hanya aman untuk JPEG/PNG/WebP; gambar lain (SVG, HEIC, BMP,
    // TIFF, AVIF) dikirim sebagai dokumen agar berkas aslinya tetap sampai.
    let photo_mime = matches!(mime.as_str(), "image/jpeg" | "image/png" | "image/webp");
    let non_photo_image = mime.starts_with("image/")
        || matches!(
            ext.as_str(),
            "svg" | "heic" | "heif" | "bmp" | "tif" | "tiff" | "avif" | "ico"
        );

    let method = match kind_norm.as_str() {
        "image" | "photo" | "picture" => {
            if photo_mime || !non_photo_image {
                TelegramMediaMethod::Photo
            } else {
                TelegramMediaMethod::Document
            }
        }
        "video" | "movie" => TelegramMediaMethod::Video,
        "audio" | "music" | "song" | "sound" => TelegramMediaMethod::Audio,
        "document" | "doc" | "pdf" | "text" => TelegramMediaMethod::Document,
        _ => {
            if photo_mime {
                TelegramMediaMethod::Photo
            } else if mime.starts_with("video/") {
                TelegramMediaMethod::Video
            } else if mime.starts_with("audio/") {
                TelegramMediaMethod::Audio
            } else {
                match ext.as_str() {
                    "jpg" | "jpeg" | "png" | "webp" => TelegramMediaMethod::Photo,
                    "mp4" | "m4v" | "mov" | "mkv" | "webm" | "avi" => TelegramMediaMethod::Video,
                    "mp3" | "m4a" | "ogg" | "wav" | "flac" | "aac" => TelegramMediaMethod::Audio,
                    _ => TelegramMediaMethod::Document,
                }
            }
        }
    };

    if method == TelegramMediaMethod::Photo && size_bytes > TELEGRAM_PHOTO_LIMIT_BYTES {
        TelegramMediaMethod::Document
    } else {
        method
    }
}

fn mirror_media_display_name(media: &MirrorMedia) -> String {
    let raw = if !media.name.trim().is_empty() {
        media.name.trim().to_string()
    } else if let Some(file_name) = media
        .local_path
        .as_ref()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().to_string())
    {
        file_name
    } else {
        String::new()
    };
    let component = raw.rsplit(['/', '\\']).next().unwrap_or(&raw).trim();
    let cleaned: String = component
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        "lampiran".to_string()
    } else {
        cleaned.chars().take(160).collect()
    }
}

/// URL jarak jauh yang aman ditampilkan di catatan Telegram. Hanya
/// http/https yang ditampilkan; `data:` atau jalur lokal tidak dibocorkan
/// ke chat.
fn mirror_media_remote_url(media: &MirrorMedia) -> Option<&str> {
    media.remote_url.as_deref().map(str::trim).filter(|u| {
        (u.starts_with("https://") || u.starts_with("http://"))
            && u.len() <= 2048
            && !u.chars().any(|c| c.is_control() || c.is_whitespace())
    })
}

fn mirror_media_remote_suffix(media: &MirrorMedia) -> String {
    match mirror_media_remote_url(media) {
        Some(url) => format!(" Tautan aslinya: {url}"),
        None => String::new(),
    }
}

fn mirror_media_too_big_note(media: &MirrorMedia, display_name: &str, size_bytes: u64) -> String {
    format!(
    "[lampiran: {display_name}] tidak diunggah ke Telegram karena ukurannya {:.1} MB, melebihi batas unggah bot Telegram 50 MB.{}",
    size_bytes as f64 / (1024.0 * 1024.0),
    mirror_media_remote_suffix(media)
  )
}

/// Ambil byte lampiran untuk diunggah ke Telegram. Err berisi catatan
/// terlihat yang siap dikirim ke chat Telegram (bukan untuk log saja),
/// supaya berkas yang gagal tidak pernah hilang diam-diam.
async fn load_mirror_media_bytes(
    media: &MirrorMedia,
    display_name: &str,
    bot_token: &str,
) -> Result<Vec<u8>, String> {
    let remote_suffix = mirror_media_remote_suffix(media);
    if let Some(data) = media.data.as_ref().filter(|d| !d.is_empty()) {
        if data.len() > TELEGRAM_UPLOAD_LIMIT_BYTES {
            return Err(mirror_media_too_big_note(
                media,
                display_name,
                data.len() as u64,
            ));
        }
        return Ok(data.clone());
    }

    if let Some(path) = media.local_path.as_ref() {
        let metadata = tokio::fs::metadata(path).await.map_err(|e| {
      format!(
        "[lampiran: {display_name}] gagal dibaca dari penyimpanan lokal ({}), jadi tidak diunggah ke Telegram.{remote_suffix}",
        redact_telegram_token(&clip_err_body(&e.to_string()), bot_token)
      )
    })?;
        if !metadata.is_file() {
            return Err(format!(
        "[lampiran: {display_name}] tidak diunggah ke Telegram karena jalur lokalnya bukan berkas.{remote_suffix}"
      ));
        }
        if metadata.len() > TELEGRAM_UPLOAD_LIMIT_BYTES as u64 {
            return Err(mirror_media_too_big_note(
                media,
                display_name,
                metadata.len(),
            ));
        }
        if metadata.len() == 0 {
            return Err(format!(
        "[lampiran: {display_name}] tidak diunggah ke Telegram karena berkasnya kosong (0 byte).{remote_suffix}"
      ));
        }
        let bytes = tokio::fs::read(path).await.map_err(|e| {
      format!(
        "[lampiran: {display_name}] gagal dibaca dari penyimpanan lokal ({}), jadi tidak diunggah ke Telegram.{remote_suffix}",
        redact_telegram_token(&clip_err_body(&e.to_string()), bot_token)
      )
    })?;
        if bytes.is_empty() {
            return Err(format!(
        "[lampiran: {display_name}] tidak diunggah ke Telegram karena berkasnya kosong (0 byte).{remote_suffix}"
      ));
        }
        if bytes.len() > TELEGRAM_UPLOAD_LIMIT_BYTES {
            return Err(mirror_media_too_big_note(
                media,
                display_name,
                bytes.len() as u64,
            ));
        }
        return Ok(bytes);
    }

    if media.data.as_ref().is_some_and(|d| d.is_empty()) {
        return Err(format!(
      "[lampiran: {display_name}] tidak diunggah ke Telegram karena berkasnya kosong (0 byte).{remote_suffix}"
    ));
    }
    if let Some(url) = mirror_media_remote_url(media) {
        return Err(format!(
      "[lampiran: {display_name}] tidak diunggah ke Telegram karena hanya tersedia sebagai tautan jarak jauh: {url}"
    ));
    }
    if media
        .remote_url
        .as_deref()
        .is_some_and(|u| !u.trim().is_empty())
    {
        return Err(format!(
      "[lampiran: {display_name}] tidak diunggah ke Telegram karena hanya tersedia sebagai tautan jarak jauh (tautannya tidak ditampilkan karena bukan URL http/https)."
    ));
    }
    Err(format!(
    "[lampiran: {display_name}] tidak diunggah ke Telegram karena byte berkasnya tidak tersedia."
  ))
}

fn mirror_media_part_mime(media: &MirrorMedia) -> String {
    if let Some(mime) = media
        .mime_type
        .as_deref()
        .map(|m| {
            m.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        })
        .filter(|m| {
            m.matches('/').count() == 1
                && !m.starts_with('/')
                && !m.ends_with('/')
                && m.chars().all(|c| {
                    c.is_ascii_alphanumeric()
                        || matches!(c, '!' | '#' | '$' | '&' | '^' | '_' | '.' | '+' | '-' | '/')
                })
        })
    {
        return mime;
    }
    match mirror_media_extension(&media.name).as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "avi" => "video/x-msvideo",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "ogg" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "aac" => "audio/aac",
        "pdf" => "application/pdf",
        "txt" | "md" | "log" => "text/plain",
        "json" => "application/json",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
    .to_string()
}

enum TelegramUploadError {
    /// Telegram menjawab dan menolak unggahan; aman dicoba ulang sebagai
    /// dokumen karena berkasnya pasti belum terkirim.
    Rejected(String),
    /// Kegagalan transport; status pengiriman tidak pasti, jangan diulang
    /// agar berkas tidak dobel.
    Transport(String),
}

impl TelegramUploadError {
    fn message(&self) -> &str {
        match self {
            TelegramUploadError::Rejected(msg) | TelegramUploadError::Transport(msg) => msg,
        }
    }
}

async fn telegram_send_message(
    client: &reqwest::Client,
    bot_token: &str,
    chat_id: &str,
    text: &str,
) -> Result<(), String> {
    if text.trim().is_empty() {
        return Ok(());
    }
    let url = telegram_api_url(bot_token, "sendMessage");
    // Batas Telegram 4096 karakter per pesan; 3500 memberi ruang aman.
    for chunk in split_text_chunks(text, 3500, 8) {
        let resp = client
            .post(&url)
            .json(&json!({
              "chat_id": telegram_chat_id_value(chat_id),
              "text": chunk,
            }))
            .send()
            .await
            .map_err(|e| {
                format!(
                    "Gagal mengirim pesan Telegram: {}",
                    telegram_request_error(e, bot_token)
                )
            })?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        let parsed = serde_json::from_str::<Value>(&body).ok();
        let ok = parsed
            .as_ref()
            .and_then(|v| v.get("ok"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !status.is_success() || !ok {
            let description = parsed
                .as_ref()
                .and_then(|v| v.get("description"))
                .and_then(|v| v.as_str())
                .map(|d| clip_err_body(&redact_telegram_token(d, bot_token)))
                .unwrap_or_else(|| format!("HTTP {status}"));
            return Err(format!("Telegram menolak pesan: {description}"));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn telegram_upload_media_once(
    client: &reqwest::Client,
    bot_token: &str,
    chat_id: &str,
    method: TelegramMediaMethod,
    display_name: &str,
    mime_type: &str,
    bytes: &[u8],
    caption: Option<&str>,
) -> Result<(), TelegramUploadError> {
    let part = reqwest::multipart::Part::bytes(bytes.to_vec()).file_name(display_name.to_string());
    let part = match part.mime_str(mime_type) {
        Ok(part) => part,
        Err(_) => {
            reqwest::multipart::Part::bytes(bytes.to_vec()).file_name(display_name.to_string())
        }
    };
    let mut form = reqwest::multipart::Form::new()
        .text("chat_id", chat_id.trim().to_string())
        .part(method.field_name(), part);
    if let Some(caption) = caption.filter(|c| !c.trim().is_empty()) {
        form = form.text("caption", caption.to_string());
    }
    let resp = client
        .post(telegram_api_url(bot_token, method.api_method()))
        // Unggahan sampai 50 MB butuh waktu lebih lama dari timeout klien
        // bawaan kanal (30-40 detik).
        .timeout(Duration::from_secs(180))
        .multipart(form)
        .send()
        .await
        .map_err(|e| TelegramUploadError::Transport(telegram_request_error(e, bot_token)))?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    let parsed = serde_json::from_str::<Value>(&body).ok();
    let ok = parsed
        .as_ref()
        .and_then(|v| v.get("ok"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !status.is_success() || !ok {
        let description = parsed
            .as_ref()
            .and_then(|v| v.get("description"))
            .and_then(|v| v.as_str())
            .map(|d| clip_err_body(&redact_telegram_token(d, bot_token)))
            .unwrap_or_else(|| format!("HTTP {status}"));
        return Err(TelegramUploadError::Rejected(description));
    }
    Ok(())
}

/// Cerminkan teks + media grup ke Telegram: berkas asli diunggah satu per
/// satu, caption menempel di berkas pertama yang berhasil, sisa teks
/// menyusul lewat sendMessage. Kegagalan per berkas menjadi catatan
/// terlihat di chat dan tidak memblokir berkas/teks berikutnya; bila tidak
/// ada berkas yang berhasil, teks utuh tetap dikirim sebagai pesan biasa.
async fn send_telegram_mirror(
    client: &reqwest::Client,
    bot_token: &str,
    chat_id: &str,
    text: &str,
    media: &[MirrorMedia],
) -> Result<(), String> {
    if chat_id.trim().is_empty() {
        return Err(
            "Chat ID Telegram belum diketahui, kirim pesan ke bot dulu agar terdeteksi".to_string(),
        );
    }
    let cleaned = clean_outbound_text(text);
    if media.is_empty() {
        return telegram_send_message(client, bot_token, chat_id, &cleaned).await;
    }

    let (caption, remainder) = split_telegram_caption(&cleaned);
    let mut caption_pending = caption;
    let mut caption_delivered = false;
    let mut first_note_error: Option<String> = None;

    for item in media {
        let display_name = mirror_media_display_name(item);
        let bytes = match load_mirror_media_bytes(item, &display_name, bot_token).await {
            Ok(bytes) => bytes,
            Err(note) => {
                if let Err(err) = telegram_send_message(client, bot_token, chat_id, &note).await {
                    if first_note_error.is_none() {
                        first_note_error = Some(err);
                    }
                }
                continue;
            }
        };
        let method = telegram_media_method(
            &item.kind,
            item.mime_type.as_deref(),
            &display_name,
            bytes.len(),
        );
        let mime_type = mirror_media_part_mime(item);
        let caption_for_file = caption_pending.as_deref();
        let upload_result = telegram_upload_media_once(
            client,
            bot_token,
            chat_id,
            method,
            &display_name,
            &mime_type,
            &bytes,
            caption_for_file,
        )
        .await;
        // Metode khusus yang ditolak Telegram (format/dimensi tidak diterima)
        // dicoba sekali lagi sebagai dokumen supaya berkas aslinya tetap
        // sampai; kegagalan transport tidak diulang.
        let upload_result = match upload_result {
            Err(TelegramUploadError::Rejected(_)) if method != TelegramMediaMethod::Document => {
                telegram_upload_media_once(
                    client,
                    bot_token,
                    chat_id,
                    TelegramMediaMethod::Document,
                    &display_name,
                    &mime_type,
                    &bytes,
                    caption_for_file,
                )
                .await
            }
            other => other,
        };
        match upload_result {
            Ok(()) => {
                if caption_pending.take().is_some() {
                    caption_delivered = true;
                }
            }
            Err(err) => {
                let note = format!(
                    "[lampiran: {display_name}] gagal diunggah ke Telegram ({}).{}",
                    clip_err_body(&redact_telegram_token(err.message(), bot_token)),
                    mirror_media_remote_suffix(item)
                );
                if let Err(note_err) =
                    telegram_send_message(client, bot_token, chat_id, &note).await
                {
                    if first_note_error.is_none() {
                        first_note_error = Some(note_err);
                    }
                }
            }
        }
    }

    if caption_delivered {
        if !remainder.trim().is_empty() {
            telegram_send_message(client, bot_token, chat_id, &remainder).await?;
        }
    } else if !cleaned.trim().is_empty() {
        telegram_send_message(client, bot_token, chat_id, &cleaned).await?;
    }
    if let Some(err) = first_note_error {
        return Err(err);
    }
    Ok(())
}

/// Teks cermin untuk kanal non-Telegram: teks + nama lampiran, seperti
/// format cermin yang sudah berjalan.
fn non_telegram_mirror_text(text: &str, media: &[MirrorMedia]) -> String {
    let mut out = text.trim_end().to_string();
    for item in media {
        let line = format!("[lampiran: {}]", mirror_media_display_name(item));
        if out.lines().any(|l| l.trim() == line) {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&line);
    }
    out
}

impl OutboundSink {
    pub async fn send_typing(&self) {
        match self {
            OutboundSink::Wechat {
                client,
                base_url,
                bot_token,
                to_user_id,
                context_token,
            } => {
                let url = format!(
                    "{}/ilink/bot/sendtyping",
                    normalize_wechat_base_url(base_url)
                );
                let _ = client
                    .post(&url)
                    .headers(build_wechat_headers(Some(bot_token)))
                    .json(&json!({
                      "ilink_user_id": to_user_id,
                      "typing_ticket": "",
                      "status": 1,
                      "context_token": context_token,
                      "base_info": { "channel_version": "1.0.3" }
                    }))
                    .send()
                    .await;
            }
            OutboundSink::Telegram {
                client,
                bot_token,
                chat_id,
            } => {
                // Best-effort saja: kegagalan indikator mengetik tidak menggagalkan balasan.
                let _ = client
                    .post(telegram_api_url(bot_token, "sendChatAction"))
                    .json(&json!({
                      "chat_id": telegram_chat_id_value(chat_id),
                      "action": "typing",
                    }))
                    .send()
                    .await;
            }
            OutboundSink::Qq { .. } => {}
        }
    }

    pub async fn send_text(&self, raw_text: &str) -> Result<(), String> {
        let final_text = clean_outbound_text(raw_text);
        if final_text.is_empty() {
            return Ok(());
        }

        match self {
            OutboundSink::Wechat {
                client,
                base_url,
                bot_token,
                to_user_id,
                context_token,
            } => {
                let url = format!(
                    "{}/ilink/bot/sendmessage",
                    normalize_wechat_base_url(base_url)
                );
                let chunks = split_text_chunks(&final_text, 1800, 4);
                for chunk in chunks {
                    let payload = build_wechat_send_payload(to_user_id, context_token, &chunk);
                    let resp = client
                        .post(&url)
                        .headers(build_wechat_headers(Some(bot_token)))
                        .json(&payload)
                        .send()
                        .await
                        .map_err(|e| format!("微信发送消息失败: {e}"))?;
                    let status = resp.status();
                    let body = resp.text().await.unwrap_or_default();
                    if !status.is_success() {
                        return Err(format!(
                            "微信发送消息异常 (HTTP {status}): {}",
                            clip_err_body(&body)
                        ));
                    }
                    if let Ok(v) = serde_json::from_str::<Value>(&body) {
                        if let Some(ret) = v.get("ret").and_then(|r| r.as_i64()) {
                            if ret != 0 {
                                let err_msg = v
                                    .get("errmsg")
                                    .and_then(|m| m.as_str())
                                    .unwrap_or("unknown");
                                return Err(format!("微信发送消息返回错误 ret={ret}: {err_msg}"));
                            }
                        }
                    }
                }
                Ok(())
            }
            OutboundSink::Qq {
                client,
                api_base,
                token_cache,
                peer_id,
                is_group_peer,
                msg_id,
            } => {
                let url = if *is_group_peer {
                    format!(
                        "{}/v2/groups/{peer_id}/messages",
                        api_base.trim_end_matches('/')
                    )
                } else {
                    format!(
                        "{}/v2/users/{peer_id}/messages",
                        api_base.trim_end_matches('/')
                    )
                };
                let chunks = split_text_chunks(&final_text, 1400, 3);
                for (idx, chunk) in chunks.into_iter().enumerate() {
                    let seq = (idx as u32) + 1;
                    let token = token_cache.get_token(false).await?;
                    let mut body_json = json!({
                      "content": chunk,
                      "msg_type": 0,
                      "msg_seq": seq,
                    });
                    if !msg_id.trim().is_empty() {
                        body_json["msg_id"] = json!(msg_id);
                    }
                    let mut resp = client
                        .post(&url)
                        .header("Authorization", format!("QQBot {token}"))
                        .json(&body_json)
                        .send()
                        .await
                        .map_err(|e| format!("QQ 发送消息失败: {e}"))?;
                    if resp.status().as_u16() == 401 {
                        let fresh = token_cache.get_token(true).await?;
                        resp = client
                            .post(&url)
                            .header("Authorization", format!("QQBot {fresh}"))
                            .json(&body_json)
                            .send()
                            .await
                            .map_err(|e| format!("QQ 重试发送失败: {e}"))?;
                    }
                    let status = resp.status();
                    if !status.is_success() {
                        let body = resp.text().await.unwrap_or_default();
                        return Err(format!(
                            "QQ 发送消息异常 (HTTP {status}): {}",
                            clip_err_body(&body)
                        ));
                    }
                }
                Ok(())
            }
            OutboundSink::Telegram {
                client,
                bot_token,
                chat_id,
            } => {
                if chat_id.trim().is_empty() {
                    return Err(
                        "Chat ID Telegram belum diketahui, kirim pesan ke bot dulu agar terdeteksi"
                            .to_string(),
                    );
                }
                telegram_send_message(client, bot_token, chat_id, &final_text).await
            }
        }
    }

    /// Cerminkan satu pesan grup (teks + lampiran) ke kanal ini. Telegram
    /// menerima berkas aslinya; kanal lain menerima teks + nama lampiran
    /// seperti sebelumnya.
    pub async fn send_mirror(&self, text: &str, media: &[MirrorMedia]) -> Result<(), String> {
        match self {
            OutboundSink::Telegram {
                client,
                bot_token,
                chat_id,
            } => send_telegram_mirror(client, bot_token, chat_id, text, media).await,
            _ => {
                if media.is_empty() {
                    self.send_text(text).await
                } else {
                    self.send_text(&non_telegram_mirror_text(text, media)).await
                }
            }
        }
    }
}

/// Penanda akhir jawaban yang dikirim langsung dari aplikasi (bukan
/// jalur terjadwal anggota itu sendiri). Anggota terjadwal memeriksa
/// penanda ini pada pesan botnya sendiri sebelum menjawab tugas yang
/// sama, agar tidak dobel.
pub const TELEGRAM_DIRECT_MARKER: &str = "— langsung via aplikasi";

/// Tambahkan penanda langsung di baris terakhir (idempoten).
pub fn append_direct_marker(text: &str) -> String {
    let trimmed = text.trim_end();
    if trimmed.is_empty() {
        return TELEGRAM_DIRECT_MARKER.to_string();
    }
    if trimmed
        .lines()
        .last()
        .is_some_and(|line| line.trim() == TELEGRAM_DIRECT_MARKER)
    {
        return trimmed.to_string();
    }
    format!("{trimmed}\n{TELEGRAM_DIRECT_MARKER}")
}

/// Nama anggota/koordinator yang terpasang ke akun pengirim, TANPA
/// peduli token botnya ada atau kosong. Inilah penentu "terpasang":
/// akun terpasang tidak pernah boleh dicerminkan lewat bot lain.
pub fn telegram_bound_member_name(
    cfg: &ImChannelConfig,
    sender: Option<&AccountKey>,
) -> Option<String> {
    let sender = &crate::storage::base_account_key(sender?);
    if cfg.muse_talk_coordinator_account.as_ref() == Some(sender) {
        return Some("Koordinator".to_string());
    }
    cfg.muse_talk_members
        .iter()
        .find(|m| m.account_key.as_ref() == Some(sender))
        .map(|m| {
            let name = m.name.trim();
            if name.is_empty() {
                "Anggota".to_string()
            } else {
                name.to_string()
            }
        })
}

/// Akun pengirim terpasang ke bot anggota/koordinator saluran ini
/// (token boleh kosong; lihat `telegram_mirror_route`).
pub fn telegram_sender_is_bound(cfg: &ImChannelConfig, sender: Option<&AccountKey>) -> bool {
    telegram_bound_member_name(cfg, sender).is_some()
}

/// Rute cermin Telegram untuk satu jawaban grup. Tidak ada rute
/// cadangan menyamar: jawaban akun terpasang hanya boleh keluar
/// sebagai bot pasangannya sendiri.
pub enum TelegramMirrorRoute {
    /// Kirim memakai token bot pasangan akun itu sendiri (bot anggota
    /// untuk anggota, bot koordinator hanya untuk akun koordinator).
    OwnBot { token: String, member_name: String },
    /// Akun belum terpasang ke bot mana pun: bot koordinator boleh
    /// mengirim agregat, tetapi teks wajib atribusi jelas (bukan
    /// awalan "[AkunN]" yang tampak seperti bot koordinator bicara).
    CoordinatorAggregate,
    /// Pesan pemilik akun sendiri dari grup aplikasi (sender None,
    /// label "[Saya]"). Pemilik bukan koordinator: cermin ini wajib
    /// atribusi eksplisit pemilik akun agar tidak tampak koordinator
    /// yang bicara. Bot koordinator hanya kurirnya karena pemilik
    /// tidak punya bot; jawaban anggota tetap bot masing-masing.
    OwnerAttribution,
    /// Akun terpasang tetapi token bot pasangannya kosong/belum
    /// terambil: JANGAN kirim lewat koordinator. Error ini dicatat ke
    /// status saluran; jalur terjadwal anggota itu yang menjawab di
    /// Telegram (satu jawaban, sebagai botnya sendiri).
    BlockedBound { member_name: String, reason: String },
}

pub fn telegram_mirror_route(
    cfg: &ImChannelConfig,
    sender: Option<&AccountKey>,
) -> TelegramMirrorRoute {
    let Some(sender) = sender else {
        return TelegramMirrorRoute::OwnerAttribution;
    };
    let Some(member_name) = telegram_bound_member_name(cfg, Some(sender)) else {
        return TelegramMirrorRoute::CoordinatorAggregate;
    };
    match telegram_bound_bot_token(cfg, Some(sender)) {
        Some(token) => TelegramMirrorRoute::OwnBot { token, member_name },
        None => {
            let reason = if member_name == "Koordinator" {
                "Token bot koordinator belum diisi, jawaban akun koordinator tidak dicerminkan ke Telegram".to_string()
            } else {
                format!(
                    "Token bot {member_name} belum ada/belum terambil di aplikasi, jawaban {member_name} tidak dicerminkan lewat bot koordinator (anti menyamar). Tekan Sinkronkan di Grup Telegram atau masukkan token bot {member_name} sekali manual pada kartunya; sementara itu jalur terjadwal {member_name} yang menjawab di Telegram"
                )
            };
            TelegramMirrorRoute::BlockedBound {
                member_name,
                reason,
            }
        }
    }
}

/// Teks cermin sesuai rute. None = jangan kirim (rute terblokir).
/// - Bot sendiri: label "[Nama]" dibuang (identitas bot sudah jelas),
///   penanda langsung ditambah.
/// - Agregat koordinator: label "[Nama]" diubah jadi atribusi jelas
///   "(dari Nama di aplikasi, belum terpasang ke bot anggota)".
/// - Polos (pesan pemilik/status): apa adanya.
pub fn telegram_mirror_text(route: &TelegramMirrorRoute, text: &str) -> Option<String> {
    match route {
        TelegramMirrorRoute::OwnBot { .. } => {
            Some(append_direct_marker(&strip_mirror_sender_label(text)))
        }
        TelegramMirrorRoute::CoordinatorAggregate => {
            let stripped = strip_mirror_sender_label(text);
            let label = text
                .trim_start()
                .strip_prefix('[')
                .and_then(|rest| rest.split_once(']'))
                .map(|(label, _)| label.trim().to_string())
                .filter(|label| !label.is_empty() && !label.contains('\n'));
            let attribution = match label {
                Some(label) => {
                    format!("(dari {label} di aplikasi, belum terpasang ke bot anggota)")
                }
                None => "(dari akun di aplikasi, belum terpasang ke bot anggota)".to_string(),
            };
            let body = stripped.trim();
            let combined = if body.is_empty() {
                attribution
            } else {
                format!("{attribution}\n{body}")
            };
            Some(append_direct_marker(&combined))
        }
        TelegramMirrorRoute::OwnerAttribution => {
            // "[Saya]" dari aplikasi = pemilik akun, bukan
            // koordinator. Atribusi eksplisit di baris pertama;
            // anggota terjadwal tahu tugas ini sedang dijalankan
            // langsung di aplikasi (lihat teks instruksi anggota).
            let body = strip_mirror_sender_label(text);
            let body = body.trim();
            if body.is_empty() {
                Some("(pemilik akun, via aplikasi — bukan koordinator)".to_string())
            } else {
                Some(format!(
                    "(pemilik akun, via aplikasi — bukan koordinator)\n{body}"
                ))
            }
        }
        TelegramMirrorRoute::BlockedBound { .. } => None,
    }
}

/// Atribusi agregat koordinator untuk jawaban akun yang belum
/// terpasang (dipakai jalur dispatch agregat juga, agar formatnya
/// sama persis dengan cermin).
pub fn coordinator_aggregate_text(speaker: &str, stage: Option<&str>, text: &str) -> String {
    let speaker = speaker.trim();
    let who = if speaker.is_empty() { "akun" } else { speaker };
    let stage_suffix = match stage.map(str::trim).filter(|s| !s.is_empty()) {
        Some(stage) => format!(" · {stage}"),
        None => String::new(),
    };
    append_direct_marker(&format!(
        "(dari {who}{stage_suffix} di aplikasi, belum terpasang ke bot anggota)\n{}",
        text.trim()
    ))
}

/// Batas daftar kunci pesan Telegram yang sudah diproses.
pub const TELEGRAM_PROCESSED_MESSAGE_CAP: usize = 500;

/// Kunci dedupe satu pesan Telegram masuk: chat + message_id.
pub fn telegram_message_dedupe_key(chat_id: &str, message_id: i64) -> String {
    format!("{}:{}", chat_id.trim(), message_id)
}

/// Klaim satu pesan masuk untuk diproses. Mengembalikan true bila
/// pesan ini SUDAH pernah diklaim (duplikat: lewati, jangan jawab
/// lagi). Klaim dicatat sebelum pemrosesan dimulai dan dibatasi
/// `TELEGRAM_PROCESSED_MESSAGE_CAP` kunci terakhir.
pub fn claim_telegram_message(cfg: &mut ImChannelConfig, chat_id: &str, message_id: i64) -> bool {
    let key = telegram_message_dedupe_key(chat_id, message_id);
    if cfg.telegram_processed_message_ids.iter().any(|k| k == &key) {
        return true;
    }
    cfg.telegram_processed_message_ids.push(key);
    let len = cfg.telegram_processed_message_ids.len();
    if len > TELEGRAM_PROCESSED_MESSAGE_CAP {
        cfg.telegram_processed_message_ids
            .drain(..len - TELEGRAM_PROCESSED_MESSAGE_CAP);
    }
    false
}

/// Token bot Telegram pasangan akun pengirim (sinkron langsung):
/// akun terikat ke bot anggota memakai token bot anggota itu, akun
/// koordinator memakai token bot koordinator saluran. None = akun
/// belum terikat ATAU token bot pasangannya kosong; pemanggil wajib
/// membedakan keduanya lewat `telegram_mirror_route` dan tidak boleh
/// jatuh diam-diam ke bot koordinator. Token hanya dipakai untuk
/// Bot API, tidak pernah ditampilkan atau dicatat.
pub fn telegram_bound_bot_token(
    cfg: &ImChannelConfig,
    sender: Option<&AccountKey>,
) -> Option<String> {
    let sender = &crate::storage::base_account_key(sender?);
    if cfg.muse_talk_coordinator_account.as_ref() == Some(sender) {
        let token = cfg.telegram_bot_token.trim();
        return (!token.is_empty()).then(|| token.to_string());
    }
    cfg.muse_talk_members
        .iter()
        .find(|m| m.account_key.as_ref() == Some(sender))
        .map(|m| m.bot_token.trim().to_string())
        .filter(|t| !t.is_empty())
}

/// Buang label "[Nama]" di baris pertama teks cermin bila pesan
/// dikirim bot pasangan anggota sendiri: identitas bot di Telegram
/// sudah menunjukkan pengirimnya, label ganda tidak perlu.
pub fn strip_mirror_sender_label(text: &str) -> String {
    let trimmed = text.trim_start();
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some((label, remainder)) = rest.split_once(']') {
            if !label.trim().is_empty() && !label.contains('\n') {
                return remainder.trim_start_matches('\n').to_string();
            }
        }
    }
    text.to_string()
}

pub fn build_wechat_send_payload(to_user_id: &str, context_token: &str, text: &str) -> Value {
    let client_id = format!("dh-{}", Uuid::new_v4().simple());
    json!({
      "msg": {
        "from_user_id": "",
        "to_user_id": to_user_id,
        "client_id": client_id,
        "message_type": 2,
        "message_state": 2,
        "context_token": context_token,
        "item_list": [{
          "type": 1,
          "text_item": {
            "text": text
          }
        }]
      },
      "base_info": {
        "channel_version": "1.0.3"
      }
    })
}

#[cfg_attr(not(desktop), allow(dead_code))]
pub async fn start_wechat_qr_login(raw_base_url: &str) -> Result<ImWechatQrStartResult, String> {
    let base_url = validate_wechat_base_url(raw_base_url)?;
    let client = crate::platform::new_reqwest_client_builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| format!("初始化 HTTP 客户端失败: {e}"))?;
    let url = format!("{base_url}/ilink/bot/get_bot_qrcode?bot_type=3");
    let resp = client
        .get(&url)
        .headers(build_wechat_headers(None))
        .send()
        .await
        .map_err(|e| format!("请求微信 iLink 二维码失败: {e}"))?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!(
            "获取微信登录二维码失败 (HTTP {status}): {}",
            clip_err_body(&body)
        ));
    }
    let val: Value =
        serde_json::from_str(&body).map_err(|e| format!("解析微信二维码响应失败: {e}"))?;
    let qrcode = val
        .get("qrcode")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("微信二维码响应缺少 qrcode: {}", clip_err_body(&body)))?
        .to_string();
    let qrcode_url = val
        .get("qrcode_img_content")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&qrcode)
        .to_string();
    let qr_svg_data_url = render_qr_svg_data_url(&qrcode_url)?;
    Ok(ImWechatQrStartResult {
        qrcode,
        qr_svg_data_url,
        qrcode_url,
        base_url,
    })
}

#[cfg_attr(not(desktop), allow(dead_code))]
pub async fn poll_wechat_qr_login(
    raw_base_url: &str,
    qrcode: &str,
) -> Result<ImWechatQrPollResult, String> {
    let base_url = validate_wechat_base_url(raw_base_url)?;
    let trimmed_qr = qrcode.trim();
    if trimmed_qr.is_empty() {
        return Err("缺少二维码标识".to_string());
    }
    let client = crate::platform::new_reqwest_client_builder()
        .timeout(Duration::from_secs(38))
        .build()
        .map_err(|e| format!("初始化 HTTP 客户端失败: {e}"))?;
    let mut url = reqwest::Url::parse(&format!("{base_url}/ilink/bot/get_qrcode_status"))
        .map_err(|e| format!("无效的服务地址: {e}"))?;
    url.query_pairs_mut().append_pair("qrcode", trimmed_qr);

    let mut headers = build_wechat_headers(None);
    headers.insert(
        HeaderName::from_static("ilink-app-clientversion"),
        HeaderValue::from_static("1"),
    );
    let resp = match client.get(url).headers(headers).send().await {
        Ok(r) => r,
        Err(e) if e.is_timeout() => {
            return Ok(ImWechatQrPollResult {
                status: "wait".to_string(),
                bot_token: None,
                bot_id: None,
                user_id: None,
                base_url: Some(base_url),
                message: Some("等待手机微信扫码...".to_string()),
            });
        }
        Err(e) => return Err(format!("轮询扫码状态失败: {e}")),
    };

    let http_status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !http_status.is_success() {
        return Err(format!(
            "轮询扫码状态失败 (HTTP {http_status}): {}",
            clip_err_body(&body)
        ));
    }
    let val: Value = serde_json::from_str(&body).map_err(|e| format!("解析扫码状态失败: {e}"))?;
    let status = val
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("wait")
        .trim()
        .to_string();
    let str_field = |key: &str| -> Option<String> {
        val.get(key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };
    let bot_token = str_field("bot_token");
    let bot_id = str_field("ilink_bot_id");
    let user_id = str_field("ilink_user_id");
    let resolved_base = str_field("baseurl").and_then(|u| validate_wechat_base_url(&u).ok());
    let message = match status.as_str() {
        "wait" => Some("请使用微信扫描上方二维码".to_string()),
        "scaned" => Some("已扫码，请在微信点击确认登录".to_string()),
        "confirmed" => Some("微信登录成功".to_string()),
        "expired" => Some("二维码已过期，请重新生成".to_string()),
        _ => None,
    };
    Ok(ImWechatQrPollResult {
        status,
        bot_token,
        bot_id,
        user_id,
        base_url: resolved_base,
        message,
    })
}

pub fn parse_wechat_inbound_msgs(
    channel_id: &str,
    channel_name: &str,
    val: &Value,
) -> Vec<(String, InboundMessage)> {
    let Some(msgs) = val.get("msgs").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for m in msgs {
        let mtype = m.get("message_type").and_then(|v| v.as_i64()).unwrap_or(1);
        if mtype != 1 {
            continue;
        }
        let sender_id = m
            .get("from_user_id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        if sender_id.is_empty() {
            continue;
        }
        let context_token = m
            .get("context_token")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("")
            .to_string();
        let dedup_id = m
            .get("client_id")
            .or_else(|| m.get("msg_id"))
            .and_then(|v| {
                v.as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .or_else(|| v.as_i64().map(|n| n.to_string()))
                    .or_else(|| v.as_u64().map(|n| n.to_string()))
            })
            .unwrap_or_else(|| {
                let ct = m.get("create_time").and_then(|v| v.as_i64()).unwrap_or(0);
                format!("{sender_id}:{ct}:{context_token}")
            });

        let mut parts = Vec::new();
        if let Some(items) = m.get("item_list").and_then(|v| v.as_array()) {
            for item in items {
                let itype = item.get("type").and_then(|v| v.as_i64()).unwrap_or(0);
                if itype == 1 {
                    if let Some(t) = item
                        .get("text_item")
                        .and_then(|ti| ti.get("text"))
                        .and_then(|v| v.as_str())
                    {
                        if !t.trim().is_empty() {
                            parts.push(t.trim().to_string());
                        }
                    }
                } else if itype == 3 {
                    if let Some(t) = item
                        .get("voice_item")
                        .and_then(|vi| vi.get("text"))
                        .and_then(|v| v.as_str())
                    {
                        if !t.trim().is_empty() {
                            parts.push(t.trim().to_string());
                        }
                    }
                }
            }
        }
        if parts.is_empty() {
            if let Some(raw_text) = m.get("content").and_then(|v| v.as_str()) {
                let trimmed = raw_text.trim();
                if !trimmed.is_empty() {
                    parts.push(trimmed.to_string());
                }
            }
        }
        let text = parts.join("\n").trim().to_string();
        if text.is_empty() {
            continue;
        }

        let short_sender: String = sender_id.chars().take(16).collect();
        out.push((
            dedup_id,
            InboundMessage {
                channel_id: channel_id.to_string(),
                channel_name: channel_name.to_string(),
                kind: ImChannelKind::WechatIlink,
                sender_id: sender_id.clone(),
                sender_label: format!("微信 · {short_sender}"),
                peer_id: sender_id,
                is_group_peer: false,
                reply_token: context_token,
                text,
            },
        ));
    }
    out
}

fn clean_qq_at_prefix(raw: &str) -> String {
    let mut rest = raw.trim();
    loop {
        if let Some(after) = rest.strip_prefix("<@!") {
            if let Some(end) = after.find('>') {
                rest = after[end + 1..].trim_start();
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix("<@") {
            if let Some(end) = after.find('>') {
                rest = after[end + 1..].trim_start();
                continue;
            }
        }
        break;
    }
    rest.trim().to_string()
}

pub fn parse_qq_dispatch_event(
    channel_id: &str,
    channel_name: &str,
    event_type: &str,
    data: &Value,
) -> Option<InboundMessage> {
    match event_type {
        "C2C_MESSAGE_CREATE" => {
            let msg_id = data
                .get("id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            let content =
                clean_qq_at_prefix(data.get("content").and_then(|v| v.as_str()).unwrap_or(""));
            let author = data.get("author")?;
            let sender_id = author
                .get("user_openid")
                .or_else(|| author.get("id"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())?
                .to_string();
            if content.is_empty() {
                return None;
            }
            let short_id: String = sender_id.chars().take(12).collect();
            Some(InboundMessage {
                channel_id: channel_id.to_string(),
                channel_name: channel_name.to_string(),
                kind: ImChannelKind::QqBot,
                sender_id: sender_id.clone(),
                sender_label: format!("QQ · {short_id}"),
                peer_id: sender_id,
                is_group_peer: false,
                reply_token: msg_id,
                text: content,
            })
        }
        "GROUP_AT_MESSAGE_CREATE" => {
            let msg_id = data
                .get("id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            let group_openid = data
                .get("group_openid")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())?
                .to_string();
            let content =
                clean_qq_at_prefix(data.get("content").and_then(|v| v.as_str()).unwrap_or(""));
            if content.is_empty() {
                return None;
            }
            let author = data.get("author");
            let sender_id = author
                .and_then(|a| a.get("member_openid").or_else(|| a.get("id")))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&group_openid)
                .to_string();
            let short_id: String = sender_id.chars().take(12).collect();
            Some(InboundMessage {
                channel_id: channel_id.to_string(),
                channel_name: channel_name.to_string(),
                kind: ImChannelKind::QqBot,
                sender_id,
                sender_label: format!("QQ群 · {short_id}"),
                peer_id: group_openid,
                is_group_peer: true,
                reply_token: msg_id,
                text: content,
            })
        }
        _ => None,
    }
}

/// Satu update Telegram hasil parse. `message` None berarti update diabaikan
/// (tanpa teks, dari bot, perintah untuk bot lain), tetapi `update_id` tetap
/// dikembalikan agar offset long-poll bisa dimajukan dan update yang sama
/// tidak diambil berulang-ulang.
#[derive(Debug, Clone)]
pub struct TelegramParsedUpdate {
    pub update_id: i64,
    /// message_id pesan di chat itu (dedupe chat+message_id persisten).
    pub message_id: Option<i64>,
    pub chat_id: String,
    pub chat_type: String,
    pub message: Option<InboundMessage>,
    /// Bot pengirim pesan grup ini (anggota tidak wajib admin);
    /// dicatat worker sebagai anggota yang terlihat.
    pub sender_bot: Option<(i64, String, String)>,
}

/// Update managed_bot: bot anggota baru selesai dibuat di bawah bot
/// koordinator (manager). Hanya ID + username bot baru yang diambil;
/// token diambil terpisah lewat getManagedBotToken dan tidak pernah
/// lewat update ini.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramManagedBotUpdate {
    pub update_id: i64,
    pub creator_id: Option<i64>,
    pub bot_id: i64,
    pub bot_username: String,
}

/// Ambil semua update managed_bot dari hasil getUpdates mentah.
/// Fungsi murni agar bisa dites tanpa Telegram asli.
pub fn parse_managed_bot_updates(updates: &Value) -> Vec<TelegramManagedBotUpdate> {
    let Some(list) = updates.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for update in list {
        let Some(managed) = update.get("managed_bot") else {
            continue;
        };
        let (Some(update_id), Some(bot)) = (
            update.get("update_id").and_then(|v| v.as_i64()),
            managed.get("bot"),
        ) else {
            continue;
        };
        let Some(bot_id) = bot.get("id").and_then(|v| v.as_i64()) else {
            continue;
        };
        out.push(TelegramManagedBotUpdate {
            update_id,
            creator_id: managed
                .get("user")
                .and_then(|u| u.get("id"))
                .and_then(|v| v.as_i64()),
            bot_id,
            bot_username: bot
                .get("username")
                .and_then(|v| v.as_str())
                .map(|u| u.trim().trim_start_matches('@').to_string())
                .unwrap_or_default(),
        });
    }
    out
}

pub fn parse_telegram_updates(
    val: &Value,
    cfg: &ImChannelConfig,
    bot_username: &str,
) -> Vec<TelegramParsedUpdate> {
    let Some(updates) = val.get("result").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let own_username = bot_username.trim().trim_start_matches('@');
    let mut out = Vec::with_capacity(updates.len());
    for update in updates {
        let Some(update_id) = update.get("update_id").and_then(|v| v.as_i64()) else {
            continue;
        };
        let message = update.get("message");
        // Grup bisa terdeteksi dari update apa pun yang membawa chat:
        // pesan (termasuk dari bot anggota), bot dimasukkan/dijadikan
        // admin (my_chat_member), atau perubahan anggota (chat_member).
        // Deteksi tidak lagi bergantung pesan manusia yang belum
        // dikonsumsi polling.
        let chat = message
            .and_then(|m| m.get("chat"))
            .or_else(|| update.get("my_chat_member").and_then(|m| m.get("chat")))
            .or_else(|| update.get("chat_member").and_then(|m| m.get("chat")))
            .or_else(|| update.get("edited_message").and_then(|m| m.get("chat")));
        let chat_id = chat
            .and_then(|c| c.get("id"))
            .and_then(|v| v.as_i64())
            .map(|n| n.to_string())
            .unwrap_or_default();
        let chat_type = chat
            .and_then(|c| c.get("type"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let parsed = (|| -> Option<InboundMessage> {
            let message = message?;
            let text = message.get("text")?.as_str()?.trim().to_string();
            if text.is_empty() {
                return None;
            }
            let from = message.get("from")?;
            if from
                .get("is_bot")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                return None;
            }
            // Anti-loop sinkron langsung: pesan bot koordinator/anggota
            // sendiri tidak pernah diteruskan balik ke grup aplikasi,
            // walau penanda is_bot tidak terbaca.
            if let Some(from_id) = from.get("id").and_then(|v| v.as_i64()) {
                if cfg.muse_talk_coordinator_bot_id == Some(from_id)
                    || cfg
                        .muse_talk_members
                        .iter()
                        .any(|m| m.bot_id == Some(from_id))
                {
                    return None;
                }
            }
            let sender_id = from.get("id")?.as_i64()?.to_string();
            if chat_id.is_empty() {
                return None;
            }
            // Perintah grup Telegram berbentuk /m@NamaBot. Perintah yang ditujukan
            // ke bot lain bukan untuk kita.
            if let Some(first_token) = text.split_whitespace().next() {
                if first_token.starts_with('/') {
                    if let Some((_, mentioned)) = first_token.split_once('@') {
                        if !mentioned.eq_ignore_ascii_case(own_username) {
                            return None;
                        }
                    }
                }
            }
            let display_name = from
                .get("first_name")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    from.get("username")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or(&sender_id)
                .to_string();
            let chat_type = chat
                .and_then(|c| c.get("type"))
                .and_then(|v| v.as_str())
                .unwrap_or("private");
            Some(InboundMessage {
                channel_id: cfg.id.clone(),
                channel_name: cfg.name.clone(),
                kind: ImChannelKind::Telegram,
                sender_id,
                sender_label: format!("Telegram · {display_name}"),
                peer_id: chat_id.clone(),
                is_group_peer: chat_type != "private",
                reply_token: String::new(),
                text,
            })
        })();
        let sender_bot = (|| {
            let from = message.and_then(|m| m.get("from"))
                .or_else(|| update.get("edited_message").and_then(|m| m.get("from")))
                .or_else(|| update.get("chat_member").and_then(|m| m.get("new_chat_member")).and_then(|m| m.get("user")))?;
            if from.get("is_bot").and_then(|v| v.as_bool()) != Some(true) { return None; }
            let id = from.get("id")?.as_i64()?;
            Some((id,
                from.get("username").and_then(|v| v.as_str()).unwrap_or("").trim().trim_start_matches('@').to_string(),
                from.get("first_name").and_then(|v| v.as_str()).unwrap_or("").trim().to_string()))
        })();
        out.push(TelegramParsedUpdate {
            update_id,
            message_id: message
                .and_then(|m| m.get("message_id"))
                .and_then(|v| v.as_i64()),
            chat_id,
            chat_type,
            message: parsed,
            sender_bot,
        });
    }
    out
}

/// Keputusan belajar Chat ID / klaim pemilik untuk satu pesan Telegram.
///
/// Mengembalikan `(learn_chat_id, claim_owner)`; `claim_owner` berisi
/// `(chat_id, sender_id)` yang harus di-whitelist bersamaan dengan
/// pembelajaran/pindah grup itu.
///
/// - Chat ID kosong (baru dibuat atau sengaja dikosongkan untuk pindah
///   grup): pesan pertama mengajarkan Chat ID sekaligus pemiliknya, tetapi
///   hanya bila whitelist masih kosong atau pengirim memang sudah
///   diizinkan, agar orang asing tidak merebut tujuan cermin.
/// - Chat ID sudah terisi (termasuk grup baru yang diisi manual) dan
///   whitelist masih kosong: pengirim pertama di chat tujuan itu menjadi
///   pemilik yang di-whitelist. Pesan dari chat lain tidak pernah mengklaim.
fn telegram_learn_decision(
    cfg: &ImChannelConfig,
    known_chat_id: &str,
    parsed: &TelegramParsedUpdate,
) -> (Option<String>, Option<(String, String)>) {
    let known = known_chat_id.trim();
    // Saluran Grup Telegram (Muse Talk): grup terdeteksi dari update
    // grup apa pun, termasuk pesan bot anggota dan my_chat_member,
    // tanpa menunggu pesan pancingan manusia. Chat pribadi tidak
    // pernah dipelajari sebagai grup. Klaim pemilik tetap hanya dari
    // pesan manusia.
    if known.is_empty()
        && cfg.muse_talk_enabled
        && (parsed.chat_type == "group" || parsed.chat_type == "supergroup")
        && !parsed.chat_id.is_empty()
    {
        let claim = parsed.message.as_ref().and_then(|inbound| {
            if cfg.allowed_senders.is_empty() || is_sender_allowed(cfg, &inbound.sender_id) {
                Some((parsed.chat_id.clone(), inbound.sender_id.clone()))
            } else {
                None
            }
        });
        return (Some(parsed.chat_id.clone()), claim);
    }
    let Some(inbound) = parsed.message.as_ref() else {
        return (None, None);
    };
    if known.is_empty() {
        if !parsed.chat_id.is_empty()
            && (cfg.allowed_senders.is_empty() || is_sender_allowed(cfg, &inbound.sender_id))
        {
            return (
                Some(parsed.chat_id.clone()),
                Some((parsed.chat_id.clone(), inbound.sender_id.clone())),
            );
        }
        return (None, None);
    }
    if parsed.chat_id == known && cfg.allowed_senders.is_empty() {
        return (
            None,
            Some((parsed.chat_id.clone(), inbound.sender_id.clone())),
        );
    }
    (None, None)
}

pub enum ImCommand {
    Help,
    ListGroups,
    ListMembers,
    ListAccounts,
    Status,
    Mode(String),
    Commander(String),
    UseTarget(String),
    UseGroup(String),
    UseAccount(String),
    Unknown(String),
}

pub fn parse_workflow_mode_arg(raw: &str) -> Option<GroupWorkflowMode> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "paralel" | "并行" | "并发" | "并发问答" | "parallel" => {
            Some(GroupWorkflowMode::Parallel)
        }
        "2" | "评审" | "协作评审" | "review" => Some(GroupWorkflowMode::Review),
        "3" | "接力" | "互传" | "ai互传接力" | "a2a" | "relay" => {
            Some(GroupWorkflowMode::A2aRelay)
        }
        "4" | "komandan" | "指挥官" | "统筹" | "指挥官统筹" | "commander" => {
            Some(GroupWorkflowMode::Commander)
        }
        _ => None,
    }
}

pub fn workflow_mode_label(mode: GroupWorkflowMode) -> &'static str {
    match mode {
        GroupWorkflowMode::Parallel => "Paralel",
        GroupWorkflowMode::Review => "Review kolaboratif",
        GroupWorkflowMode::A2aRelay => "Relay AI (A2A)",
        GroupWorkflowMode::Commander => "Komandan",
    }
}

pub fn resolve_im_group_mentions(
    content: &str,
    members: &[(usize, AccountKey, String, String, bool, bool)],
) -> (bool, Vec<AccountKey>) {
    let mut picked: Vec<AccountKey> = Vec::new();
    let chars: Vec<(usize, char)> = content.char_indices().collect();
    for pos in 0..chars.len() {
        let ch = chars[pos].1;
        if ch != '@' && ch != '＠' {
            continue;
        }
        if pos > 0 && chars[pos - 1].1.is_ascii_alphanumeric() {
            continue;
        }
        let after_start = if pos + 1 < chars.len() {
            chars[pos + 1].0
        } else {
            break;
        };
        let rest = &content[after_start..];
        let tok_len = rest
            .find(|c: char| {
                c.is_whitespace()
                    || matches!(c, ',' | '，' | '。' | ':' | '：' | ';' | '；' | '@' | '＠')
            })
            .unwrap_or(rest.len());
        let token = rest[..tok_len].trim();
        if token.is_empty() {
            continue;
        }
        let token_l = token.to_ascii_lowercase();
        if matches!(token_l.as_str(), "全体" | "全体成员" | "所有人" | "all") {
            return (true, Vec::new());
        }

        let matched_key = if let Ok(num) = token.parse::<usize>() {
            members
                .iter()
                .find(|(idx, _, _, _, _, avail)| *idx == num && *avail)
                .or_else(|| members.iter().find(|(idx, _, _, _, _, _)| *idx == num))
                .map(|(_, k, _, _, _, _)| k.clone())
        } else {
            members
                .iter()
                .find(|(_, _, _, alias, _, _)| alias.eq_ignore_ascii_case(token))
                .or_else(|| {
                    members.iter().find(|(_, _, _, alias, _, _)| {
                        alias.to_ascii_lowercase().starts_with(&token_l)
                    })
                })
                .or_else(|| {
                    members.iter().find(|(_, k, pname, _, _, _)| {
                        pname.eq_ignore_ascii_case(token)
                            || k.provider_id.as_str().eq_ignore_ascii_case(token)
                    })
                })
                .or_else(|| {
                    members.iter().find(|(_, _, pname, alias, _, _)| {
                        alias.to_ascii_lowercase().contains(&token_l)
                            || pname.to_ascii_lowercase().contains(&token_l)
                    })
                })
                .map(|(_, k, _, _, _, _)| k.clone())
        };

        if let Some(key) = matched_key {
            if !picked.contains(&key) {
                picked.push(key);
            }
        }
    }
    (false, picked)
}

pub fn parse_im_command(raw_text: &str) -> Option<ImCommand> {
    let trimmed = raw_text.trim();
    let normalized = if let Some(rest) = trimmed.strip_prefix('／') {
        format!("/{rest}")
    } else if trimmed.starts_with('/') {
        trimmed.to_string()
    } else {
        return None;
    };
    let mut split = normalized.splitn(2, char::is_whitespace);
    // Di grup Telegram perintah berbentuk /m@NamaBot; akhiran @... dibuang.
    let cmd_token = split.next().unwrap_or("");
    let cmd = cmd_token
        .split('@')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let arg = split.next().unwrap_or("").trim().to_string();
    Some(match cmd.as_str() {
        "/help" | "/h" | "/?" | "/start" => ImCommand::Help,
        "/groups" | "/group" | "/g" => {
            if arg.is_empty() {
                ImCommand::ListGroups
            } else {
                ImCommand::UseGroup(arg)
            }
        }
        "/m" | "/members" | "/member" => ImCommand::ListMembers,
        "/accounts" | "/account" | "/a" => {
            if arg.is_empty() {
                ImCommand::ListAccounts
            } else {
                ImCommand::UseAccount(arg)
            }
        }
        "/chat" => ImCommand::UseAccount(arg),
        "/mode" => ImCommand::Mode(arg),
        "/commander" | "/cmd" => ImCommand::Commander(arg),
        "/use" | "/switch" => ImCommand::UseTarget(arg),
        "/status" | "/st" => ImCommand::Status,
        _ => ImCommand::Unknown(cmd),
    })
}

pub fn is_im_admin(cfg: &ImChannelConfig, sender_id: &str) -> bool {
    if !cfg.allow_all_senders {
        return true;
    }
    let clean_sender = sender_id.trim();
    if clean_sender.is_empty() {
        return false;
    }
    let owner = cfg.wechat_user_id.trim();
    if !owner.is_empty() && clean_sender == owner {
        return true;
    }
    if cfg.kind == ImChannelKind::Telegram {
        let chat_id = cfg.telegram_chat_id.trim();
        if !chat_id.is_empty() && clean_sender == chat_id {
            return true;
        }
    }
    cfg.allowed_senders.iter().any(|s| s.trim() == clean_sender)
}

/// Detail status khusus Telegram yang disimpan terpisah dari status worker
/// biasa: hasil validasi tujuan `getChat` dan error cermin grup terakhir.
/// Keduanya tidak boleh hilang hanya karena polling `getUpdates` berikutnya
/// berhasil (worker mengosongkan `last_error` setiap polling sukses), jadi
/// keduanya digabungkan ke status yang ditampilkan di `statuses()`.
/// `chat_id`/`mirror_chat_id` mencatat tujuan saat detail itu dicatat agar
/// detail tujuan lama tidak tampil sesudah pengguna pindah grup.
#[derive(Debug, Clone, Default)]
struct TelegramStatusDetails {
    chat_id: String,
    destination_label: Option<String>,
    destination_error: Option<String>,
    mirror_chat_id: String,
    mirror_error: Option<String>,
}

/// Gabungkan detail Telegram ke status kanal yang ditampilkan frontend
/// lewat field yang sudah ada (`state_label` + `last_error`).
fn merge_telegram_status_details(
    status: &mut ImChannelRuntimeStatus,
    cfg: &ImChannelConfig,
    details: Option<&TelegramStatusDetails>,
) {
    if cfg.kind != ImChannelKind::Telegram {
        return;
    }
    let configured_chat_id = cfg.telegram_chat_id.trim();
    if status.connected && configured_chat_id.is_empty() {
        let waiting = "Chat ID belum terdeteksi — kirim pesan ke bot dari grup/chat tujuan";
        if !status.state_label.contains(waiting) {
            status.state_label = format!("{} · {waiting}", status.state_label);
        }
    }
    let Some(details) = details else {
        if status.connected && !configured_chat_id.is_empty() {
            status.state_label = format!(
                "{} · Tujuan: {configured_chat_id} (memvalidasi…)",
                status.state_label
            );
        }
        return;
    };
    if status.running && !configured_chat_id.is_empty() {
        if details.chat_id == configured_chat_id {
            if let Some(label) = details.destination_label.as_deref() {
                if !status.state_label.contains(label) {
                    status.state_label = format!("{} · Tujuan: {label}", status.state_label);
                }
            } else if status.connected {
                let suffix = if details.destination_error.is_some() {
                    format!("Tujuan: {configured_chat_id} (belum terverifikasi)")
                } else {
                    format!("Tujuan: {configured_chat_id} (memvalidasi…)")
                };
                if !status.state_label.contains(&suffix) {
                    status.state_label = format!("{} · {suffix}", status.state_label);
                }
            }
        } else if status.connected {
            // Detail masih milik tujuan lama sesudah pindah grup; tujuan baru
            // sedang divalidasi worker.
            let suffix = format!("Tujuan: {configured_chat_id} (memvalidasi…)");
            if !status.state_label.contains(&suffix) {
                status.state_label = format!("{} · {suffix}", status.state_label);
            }
        }
    }
    let mut errors: Vec<String> = Vec::new();
    if let Some(err) = status.last_error.take().filter(|e| !e.trim().is_empty()) {
        errors.push(err);
    }
    if details.chat_id == configured_chat_id {
        if let Some(err) = details.destination_error.as_deref() {
            if !errors.iter().any(|e| e == err) {
                errors.push(err.to_string());
            }
        }
    }
    if details.mirror_chat_id == configured_chat_id {
        if let Some(err) = details.mirror_error.as_deref() {
            if !errors.iter().any(|e| e == err) {
                errors.push(err.to_string());
            }
        }
    }
    status.last_error = if errors.is_empty() {
        None
    } else {
        Some(errors.join(" | "))
    };
}

pub struct ImChannelRuntime {
    statuses: StdMutex<HashMap<String, ImChannelRuntimeStatus>>,
    telegram_details: StdMutex<HashMap<String, TelegramStatusDetails>>,
    workers: StdMutex<HashMap<String, watch::Sender<bool>>>,
    last_sinks: StdMutex<HashMap<String, OutboundSink>>,
    generation: AtomicU64,
    inbound_sem: Arc<Semaphore>,
}

impl ImChannelRuntime {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            statuses: StdMutex::new(HashMap::new()),
            telegram_details: StdMutex::new(HashMap::new()),
            workers: StdMutex::new(HashMap::new()),
            last_sinks: StdMutex::new(HashMap::new()),
            generation: AtomicU64::new(0),
            inbound_sem: Arc::new(Semaphore::new(8)),
        })
    }

    fn record_telegram_destination(
        &self,
        channel_id: &str,
        chat_id: &str,
        destination_label: Option<String>,
        destination_error: Option<String>,
    ) {
        if let Ok(mut map) = self.telegram_details.lock() {
            let details = map.entry(channel_id.to_string()).or_default();
            details.chat_id = chat_id.trim().to_string();
            details.destination_label = destination_label;
            details.destination_error = destination_error;
        }
    }

    fn telegram_destination_needs_validation(&self, channel_id: &str, chat_id: &str) -> bool {
        let chat_id = chat_id.trim();
        if chat_id.is_empty() {
            return false;
        }
        match self.telegram_details.lock() {
            Ok(map) => match map.get(channel_id) {
                Some(details) => details.chat_id != chat_id || details.destination_label.is_none(),
                None => true,
            },
            Err(_) => false,
        }
    }

    /// Catat hasil cermin grup terakhir ke Telegram. Kegagalan tampil di
    /// status saluran sampai cermin berikutnya ke tujuan yang sama berhasil;
    /// keberhasilan juga membersihkan error validasi tujuan karena tujuan itu
    /// terbukti bisa dikirimi.
    fn record_telegram_mirror_result(
        &self,
        channel_id: &str,
        chat_id: &str,
        result: Result<(), String>,
    ) {
        if let Ok(mut map) = self.telegram_details.lock() {
            let details = map.entry(channel_id.to_string()).or_default();
            details.mirror_chat_id = chat_id.trim().to_string();
            match result {
                Ok(()) => {
                    details.mirror_error = None;
                    if details.chat_id == details.mirror_chat_id {
                        details.destination_error = None;
                    }
                }
                Err(err) => {
                    details.mirror_error = Some(format!(
                        "Cermin grup terakhir ke Telegram gagal: {}",
                        clip_err_body(&err)
                    ));
                }
            }
        }
    }

    fn update_status_for_gen<F>(&self, gen_id: u64, id: &str, f: F)
    where
        F: FnOnce(&mut ImChannelRuntimeStatus),
    {
        if self.generation.load(Ordering::SeqCst) != gen_id {
            return;
        }
        if let Ok(mut map) = self.statuses.lock() {
            if let Some(entry) = map.get_mut(id) {
                f(entry);
            }
        }
    }

    pub fn statuses(&self, configs: &[ImChannelConfig]) -> Vec<ImChannelRuntimeStatus> {
        let map = self.statuses.lock().ok();
        let details_map = self.telegram_details.lock().ok();
        configs
            .iter()
            .map(|cfg| {
                let mut status = if let Some(st) = map.as_ref().and_then(|m| m.get(&cfg.id)) {
                    st.clone()
                } else {
                    ImChannelRuntimeStatus {
                        id: cfg.id.clone(),
                        running: false,
                        connected: false,
                        state_label: if cfg.enabled {
                            "Menunggu start".to_string()
                        } else {
                            "Tidak aktif".to_string()
                        },
                        last_error: None,
                        last_inbound_at_ms: None,
                        last_sender_id: None,
                        handled_count: 0,
                    }
                };
                merge_telegram_status_details(
                    &mut status,
                    cfg,
                    details_map.as_ref().and_then(|m| m.get(&cfg.id)),
                );
                status
            })
            .collect()
    }

    pub fn stop_all(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut map) = self.workers.lock() {
            for (_, tx) in map.drain() {
                let _ = tx.send(true);
            }
        }
        if let Ok(mut st_map) = self.statuses.lock() {
            for st in st_map.values_mut() {
                st.running = false;
                st.connected = false;
                st.state_label = "Berhenti".to_string();
            }
        }
        if let Ok(mut sinks) = self.last_sinks.lock() {
            sinks.clear();
        }
    }

    pub async fn push_to_bound_group_channels(
        &self,
        configs: &[ImChannelConfig],
        group_id: &str,
        text: &str,
        media: &[MirrorMedia],
        sender: Option<&AccountKey>,
    ) {
        // Setiap target membawa id kanal + Chat ID tujuannya agar hasil cermin
        // Telegram (termasuk gagal persiapan) bisa dicatat ke status saluran
        // itu, bukan hanya ke log.
        struct MirrorTarget {
            channel_id: String,
            kind: ImChannelKind,
            telegram_chat_id: String,
            sink: Option<OutboundSink>,
            setup_error: Option<String>,
            text: String,
        }
        let targets: Vec<MirrorTarget> = {
            let Ok(map) = self.last_sinks.lock() else {
                return;
            };
            configs
        .iter()
        .filter(|cfg| {
          cfg.enabled
            && cfg.target_kind == ImChannelTargetKind::Group
            && cfg.target_group_id.as_deref() == Some(group_id)
        })
        .map(|cfg| {
          // Telegram cukup token + chat_id dari konfigurasi, jadi cermin grup
          // jalan walau belum pernah ada pesan masuk. WeChat/QQ butuh sink
          // dari pesan masuk terakhir (context token / msg id).
          if cfg.kind == ImChannelKind::Telegram {
            let chat_id = cfg.telegram_chat_id.trim().to_string();
            // Anti-menyamar/anti-dobel: jawaban akun terpasang hanya
            // keluar sebagai bot pasangannya sendiri. Token pasangan
            // kosong/gagal TIDAK jatuh ke bot koordinator; errornya
            // dicatat ke status saluran dan jalur terjadwal anggota
            // itu yang menjawab. Koordinator hanya mengirim jawaban
            // akun koordinator, agregat teratribusi akun belum
            // terpasang, dan pesan pemilik/status.
            let route = telegram_mirror_route(cfg, sender);
            let (bot_token, target_text, blocked_error) = match &route {
              TelegramMirrorRoute::OwnBot { token, .. } => (
                token.clone(),
                telegram_mirror_text(&route, text).unwrap_or_default(),
                None,
              ),
              TelegramMirrorRoute::CoordinatorAggregate
              | TelegramMirrorRoute::OwnerAttribution => (
                cfg.telegram_bot_token.trim().to_string(),
                telegram_mirror_text(&route, text).unwrap_or_default(),
                None,
              ),
              TelegramMirrorRoute::BlockedBound { reason, .. } => {
                (String::new(), String::new(), Some(reason.clone()))
              }
            };
            // Chat ID yang sengaja dikosongkan tidak boleh jatuh ke sink
            // pesan masuk terakhir: itu tujuan grup lama.
            let (sink, setup_error) = if let Some(err) = blocked_error {
              (None, Some(err))
            } else if bot_token.is_empty() {
              (
                None,
                Some(
                  "Token bot Telegram belum diisi, cermin grup tidak terkirim".to_string(),
                ),
              )
            } else if chat_id.is_empty() {
              (
                None,
                Some(
                  "Chat ID Telegram belum terdeteksi — kirim pesan ke bot dari grup tujuan agar belajar ulang, lalu cermin berikutnya terkirim ke sana"
                    .to_string(),
                ),
              )
            } else {
              match crate::platform::new_reqwest_client_builder()
                .timeout(Duration::from_secs(30))
                .build()
              {
                Ok(client) => (
                  Some(OutboundSink::Telegram {
                    client,
                    bot_token,
                    chat_id: chat_id.clone(),
                  }),
                  None,
                ),
                Err(err) => (
                  None,
                  Some(format!("Gagal membuat klien Telegram untuk cermin grup: {err}")),
                ),
              }
            };
            return MirrorTarget {
              channel_id: cfg.id.clone(),
              kind: cfg.kind,
              telegram_chat_id: chat_id,
              sink,
              setup_error,
              text: target_text,
            };
          }
          MirrorTarget {
            channel_id: cfg.id.clone(),
            kind: cfg.kind,
            telegram_chat_id: String::new(),
            sink: map.get(&cfg.id).cloned(),
            setup_error: None,
            text: text.to_string(),
          }
        })
        .collect()
        };
        for target in targets {
            // Tanpa cadangan menyamar: kegagalan bot pasangan dicatat
            // sebagai error status saluran, bukan dikirim ulang lewat
            // bot koordinator (yang juga berisiko dobel bila kiriman
            // pertama sebenarnya sampai tetapi responsnya gagal).
            let result = match (target.sink, target.setup_error) {
                (Some(sink), _) => sink.send_mirror(&target.text, media).await,
                (None, Some(err)) => Err(err),
                (None, None) => continue,
            };
            if let Err(err) = &result {
                eprintln!(
                    "[im_channel] Gagal mencerminkan pesan grup ke kanal IM ({group_id}): {err}"
                );
            }
            if target.kind == ImChannelKind::Telegram {
                self.record_telegram_mirror_result(
                    &target.channel_id,
                    &target.telegram_chat_id,
                    result,
                );
            }
        }
    }

    pub fn sync_channels(
        self: &Arc<Self>,
        mgr: Arc<SessionManager>,
        app: AppHandle,
        channels: Vec<ImChannelConfig>,
    ) {
        self.stop_all();
        let gen_id = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(mut details_map) = self.telegram_details.lock() {
            // Detail tujuan/error cermin kanal yang masih ada dipertahankan
            // (penjaga chat_id di merge menyembunyikan detail tujuan lama sesudah
            // pindah grup); kanal yang dihapus dibersihkan.
            details_map.retain(|id, _| channels.iter().any(|ch| &ch.id == id));
        }
        if let Ok(mut st_map) = self.statuses.lock() {
            st_map.clear();
            for ch in &channels {
                st_map.insert(
                    ch.id.clone(),
                    ImChannelRuntimeStatus {
                        id: ch.id.clone(),
                        running: ch.enabled,
                        connected: false,
                        state_label: if ch.enabled {
                            "Menghubungkan...".to_string()
                        } else {
                            "Tidak aktif".to_string()
                        },
                        last_error: None,
                        last_inbound_at_ms: None,
                        last_sender_id: None,
                        handled_count: 0,
                    },
                );
            }
        }

        for ch in channels {
            if !ch.enabled {
                continue;
            }
            let (stop_tx, stop_rx) = watch::channel(false);
            if let Ok(mut map) = self.workers.lock() {
                map.insert(ch.id.clone(), stop_tx);
            }
            let runtime = Arc::clone(self);
            let mgr_clone = Arc::clone(&mgr);
            let app_clone = app.clone();
            match ch.kind {
                ImChannelKind::WechatIlink => {
                    tauri::async_runtime::spawn(async move {
                        run_wechat_ilink_worker(runtime, mgr_clone, app_clone, ch, gen_id, stop_rx)
                            .await;
                    });
                }
                ImChannelKind::QqBot => {
                    tauri::async_runtime::spawn(async move {
                        run_qq_bot_worker(runtime, mgr_clone, app_clone, ch, gen_id, stop_rx).await;
                    });
                }
                ImChannelKind::Telegram => {
                    tauri::async_runtime::spawn(async move {
                        run_telegram_worker(runtime, mgr_clone, app_clone, ch, gen_id, stop_rx)
                            .await;
                    });
                }
            }
        }
    }
}

async fn handle_inbound_message(
    runtime: Arc<ImChannelRuntime>,
    mgr: Arc<SessionManager>,
    app: AppHandle,
    channel_id: String,
    gen_id: u64,
    mut stop_rx: watch::Receiver<bool>,
    msg: InboundMessage,
    sink: OutboundSink,
) {
    let permit = tokio::select! {
      _ = stop_rx.changed() => return,
      res = runtime.inbound_sem.acquire() => match res {
        Ok(p) => p,
        Err(_) => return,
      }
    };
    let _permit = permit;
    if *stop_rx.borrow() || runtime.generation.load(Ordering::SeqCst) != gen_id {
        return;
    }

    runtime.update_status_for_gen(gen_id, &channel_id, |st| {
        st.last_inbound_at_ms = Some(current_epoch_ms());
        st.last_sender_id = Some(msg.sender_id.clone());
    });

    let Some(cfg) = mgr.get_im_channel_config(&channel_id).await else {
        return;
    };
    if !cfg.enabled || *stop_rx.borrow() {
        return;
    }

    if !is_sender_allowed(&cfg, &msg.sender_id) {
        // Di grup tidak membalas penolakan (spam grup, termasuk klaim
        // pending/ditolak); penjelasan hanya lewat DM.
        if !msg.is_group_peer {
            let reject = format!(
                "Akses belum diizinkan (ID pengirim kamu: {}).\nKonfirmasi klaim pemilik di aplikasi Remuse-pro (menu Grup Telegram) atau tambahkan ID itu ke daftar putih.",
                msg.sender_id
            );
            let _ = sink.send_text(&reject).await;
        }
        return;
    }

    if let Ok(mut map) = runtime.last_sinks.lock() {
        map.insert(channel_id.clone(), sink.clone());
    }

    if let Some(cmd) = parse_im_command(&msg.text) {
        let help_text = "Perintah kontrol Remuse-pro:\n• /m — lihat anggota grup dan nomornya (pakai @1 atau @nama untuk menyebut anggota)\n• /mode [paralel|review|relay|komandan] — lihat atau ganti mode grup\n• /commander <nomor/nama> — tentukan komandan grup\n• /group [nama grup] — lihat semua grup / pindah grup tujuan\n• /accounts — lihat semua akun; /chat <nama akun> — pindah ke chat langsung\n• /status — lihat tujuan dan mode saat ini\n• @1 @3 pertanyaan atau @muse pertanyaan — minta anggota tertentu menjawab";
        let needs_admin = matches!(
            cmd,
            ImCommand::ListMembers
                | ImCommand::Mode(_)
                | ImCommand::Commander(_)
                | ImCommand::ListGroups
                | ImCommand::ListAccounts
                | ImCommand::UseGroup(_)
                | ImCommand::UseAccount(_)
                | ImCommand::UseTarget(_)
        );
        let reply = if needs_admin && !is_im_admin(&cfg, &msg.sender_id) {
            "Hanya pengirim di daftar putih admin yang bisa memakai perintah pengelolaan (bila \"izinkan semua\" aktif, anggota biasa hanya bisa bertanya seperti biasa).".to_string()
        } else {
            match cmd {
                ImCommand::Help => help_text.to_string(),
                ImCommand::Unknown(raw_cmd) => {
                    format!("Perintah tidak dikenal: {raw_cmd}\n(Pesan diawali `/` adalah perintah kontrol Remuse-pro dan tidak diteruskan ke AI)\n\n{help_text}")
                }
                ImCommand::ListMembers => {
                    if cfg.target_kind != ImChannelTargetKind::Group
                        || cfg.target_group_id.is_none()
                    {
                        "Saat ini mode chat langsung. Kirim `/group <nama grup>` dulu untuk pindah ke grup.".to_string()
                    } else {
                        let gid = cfg.target_group_id.as_deref().unwrap_or("");
                        match mgr.list_im_group_members(gid).await {
                            Ok((gname, gmode, members)) => {
                                let lines = members
                                    .into_iter()
                                    .map(|(num, _, pname, alias, is_cmd, avail)| {
                                        let mut tags = Vec::new();
                                        if is_cmd {
                                            tags.push("komandan");
                                        }
                                        if !avail {
                                            tags.push("belum login");
                                        }
                                        let tag_str = if tags.is_empty() {
                                            String::new()
                                        } else {
                                            format!(" [{}]", tags.join("·"))
                                        };
                                        format!("{num}. {pname} · {alias}{tag_str}")
                                    })
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                format!(
                "Grup \"{gname}\" (mode: {}):\n{lines}\n\nKirim `@1 @2 pertanyaan` atau `@muse pertanyaan` untuk meminta anggota tertentu menjawab.",
                workflow_mode_label(gmode)
              )
                            }
                            Err(err) => err,
                        }
                    }
                }
                ImCommand::Mode(arg) => {
                    if cfg.target_kind != ImChannelTargetKind::Group
                        || cfg.target_group_id.is_none()
                    {
                        "Saat ini mode chat langsung. Kirim `/group <nama grup>` dulu, baru ganti mode.".to_string()
                    } else {
                        let gid = cfg.target_group_id.as_deref().unwrap_or("");
                        if arg.is_empty() {
                            match mgr.list_im_group_members(gid).await {
              Ok((gname, gmode, _)) => format!(
                "Mode grup \"{gname}\" saat ini: {}\n\nKirim `/mode <mode>` untuk mengganti:\n1. paralel\n2. review\n3. relay\n4. komandan",
                workflow_mode_label(gmode)
              ),
              Err(err) => err,
            }
                        } else if let Some(next_mode) = parse_workflow_mode_arg(&arg) {
                            match mgr.set_im_group_workflow(&app, gid, next_mode).await {
                                Ok((gname, label)) => {
                                    format!("Mode grup \"{gname}\" diganti menjadi: {label}")
                                }
                                Err(err) => err,
                            }
                        } else {
                            "Mode tidak dikenal: \"".to_string()
              + &arg
              + "\". Pilihan: paralel / review / relay / komandan (atau angka 1-4)."
                        }
                    }
                }
                ImCommand::Commander(arg) => {
                    if cfg.target_kind != ImChannelTargetKind::Group
                        || cfg.target_group_id.is_none()
                    {
                        "Saat ini mode chat langsung. Kirim `/group <nama grup>` dulu untuk pindah ke grup.".to_string()
                    } else {
                        let gid = cfg.target_group_id.as_deref().unwrap_or("");
                        match mgr.set_im_group_commander(&app, gid, &arg).await {
                            Ok((gname, label)) => {
                                format!("Grup \"{gname}\" kini mode komandan, komandannya: {label}")
                            }
                            Err(err) => err,
                        }
                    }
                }
                ImCommand::ListGroups => {
                    let groups = mgr.list_im_group_summaries().await;
                    if groups.is_empty() {
                        "Belum ada grup di Remuse-pro. Buat grup dulu di aplikasi.".to_string()
                    } else {
                        let lines = groups
                            .into_iter()
                            .map(|(gid, name, mode)| {
                                let active_mark = if cfg.target_kind == ImChannelTargetKind::Group
                                    && cfg.target_group_id.as_deref() == Some(gid.as_str())
                                {
                                    " [aktif]"
                                } else {
                                    ""
                                };
                                format!("• {name} ({mode}){active_mark}")
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        format!("Grup yang tersedia:\n{lines}\n\nKirim `/group <nama grup>` atau `/use <nama grup>` untuk pindah grup tujuan.")
                    }
                }
                ImCommand::ListAccounts => {
                    let accounts = mgr.list_im_account_summaries().await;
                    if accounts.is_empty() {
                        "Belum ada akun di Remuse-pro. Tambahkan atau login akun dulu di aplikasi."
                            .to_string()
                    } else {
                        let lines = accounts
                            .into_iter()
                            .map(|(key, pname, alias, authed)| {
                                let active_mark = if cfg.target_kind == ImChannelTargetKind::Direct
                                    && cfg.target_account.as_ref() == Some(&key)
                                {
                                    " [aktif]"
                                } else {
                                    ""
                                };
                                let auth_tag = if authed { "" } else { " (belum login)" };
                                format!("• {pname} · {alias}{auth_tag}{active_mark}")
                            })
                            .collect::<Vec<_>>()
                            .join("\n");
                        format!("Akun yang tersedia:\n{lines}\n\nKirim `/chat <nama akun>` untuk pindah ke chat langsung akun itu.")
                    }
                }
                ImCommand::Status => {
                    let mode_label = match cfg.reply_mode {
                        ImChannelReplyMode::Summary => "Ringkasan cerdas",
                        ImChannelReplyMode::All => "Semua balasan anggota",
                    };
                    let target_desc = match cfg.target_kind {
                        ImChannelTargetKind::Group => {
                            let gname = match cfg.target_group_id.as_deref() {
                                Some(gid) => mgr
                                    .list_im_group_summaries()
                                    .await
                                    .into_iter()
                                    .find(|(id, _, _)| id == gid)
                                    .map(|(_, n, _)| n)
                                    .unwrap_or_else(|| "grup tidak ditemukan".to_string()),
                                None => "belum terikat ke grup".to_string(),
                            };
                            format!("Grup \"{gname}\"")
                        }
                        ImChannelTargetKind::Direct => {
                            if let Some(ref key) = cfg.target_account {
                                let alias =
                                    mgr.lookup_account_display(key).await.unwrap_or_else(|| {
                                        format!("{}::{}", key.provider_id.as_str(), key.uuid)
                                    });
                                format!("Chat langsung \"{alias}\"")
                            } else {
                                "belum terikat ke akun chat langsung".to_string()
                            }
                        }
                    };
                    format!(
                        "Kanal: {} ({})\nTujuan: {}\nMode balasan: {}",
                        cfg.name,
                        match cfg.kind {
                            ImChannelKind::WechatIlink => "WeChat iLink",
                            ImChannelKind::QqBot => "QQ Bot",
                            ImChannelKind::Telegram => "Telegram",
                        },
                        target_desc,
                        mode_label
                    )
                }
                ImCommand::UseGroup(keyword) => {
                    if keyword.is_empty() {
                        "Sebutkan kata kunci nama grup, contoh: `/group Grup Saya`".to_string()
                    } else {
                        match mgr
                            .rebind_im_channel_group(&app, &channel_id, &keyword)
                            .await
                        {
                            Ok((_gid, name)) => format!("Grup tujuan diganti menjadi: \"{name}\""),
                            Err(err) => err,
                        }
                    }
                }
                ImCommand::UseAccount(keyword) => {
                    if keyword.is_empty() {
                        "Sebutkan kata kunci nama akun, contoh: `/chat muse`".to_string()
                    } else {
                        match mgr
                            .rebind_im_channel_account(&app, &channel_id, &keyword)
                            .await
                        {
                            Ok((_key, label)) => {
                                format!("Akun chat langsung diganti menjadi: \"{label}\"")
                            }
                            Err(err) => err,
                        }
                    }
                }
                ImCommand::UseTarget(keyword) => {
                    if keyword.is_empty() {
                        "Sebutkan kata kunci grup atau akun tujuan, contoh: `/use Grup 1` atau `/use muse`".to_string()
                    } else {
                        match mgr
            .rebind_im_channel_group(&app, &channel_id, &keyword)
            .await
          {
            Ok((_gid, name)) => format!("Grup tujuan diganti menjadi: \"{name}\""),
            Err(_) => match mgr
              .rebind_im_channel_account(&app, &channel_id, &keyword)
              .await
            {
              Ok((_key, label)) => format!("Akun chat langsung diganti menjadi: \"{label}\""),
              Err(_) => format!("Tidak ada grup atau akun yang mengandung \"{keyword}\". Kirim `/groups` atau `/accounts` untuk melihat daftar."),
            },
          }
                    }
                }
            }
        };
        if !*stop_rx.borrow() {
            let _ = sink.send_text(&reply).await;
        }
        return;
    }

    sink.send_typing().await;
    let (cancel_tx, cancel_rx) = oneshot::channel::<()>();
    let mut stop_fwd_rx = stop_rx.clone();
    let cancel_fwd = tauri::async_runtime::spawn(async move {
        while !*stop_fwd_rx.borrow() {
            if stop_fwd_rx.changed().await.is_err() {
                break;
            }
        }
        let _ = cancel_tx.send(());
    });
    let result = match cfg.target_kind {
        ImChannelTargetKind::Group => {
            let Some(ref gid) = cfg.target_group_id else {
                cancel_fwd.abort();
                if !*stop_rx.borrow() {
                    let _ = sink
            .send_text("Kanal ini belum terikat ke grup tujuan. Atur di pengaturan Remuse-pro atau kirim `/group <nama grup>`.")
            .await;
                }
                return;
            };
            let target_members = match mgr.list_im_group_members(gid).await {
                Ok((_, _, members)) => {
                    let (mention_all, mut picked) =
                        resolve_im_group_mentions(&msg.text, &members);
                    // Sinkron langsung: @username bot anggota mengarah
                    // ke akun pasangan bot itu di aplikasi. Mention bot
                    // terjadwal/tak terikat tidak membuat semua akun
                    // aplikasi menjawab.
                    let mut mentioned_member_bot = false;
                    for member in &cfg.muse_talk_members {
                        let username =
                            member.bot_username.trim().trim_start_matches('@');
                        if username.is_empty() {
                            continue;
                        }
                        let needle = format!("@{username}");
                        let mentioned = msg
                            .text
                            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '@' || c == '_'))
                            .any(|tok| tok.eq_ignore_ascii_case(&needle));
                        if mentioned {
                            mentioned_member_bot = true;
                            if let Some(key) = &member.account_key {
                                if members.iter().any(|(_, k, ..)| k == key)
                                    && !picked.contains(key)
                                {
                                    picked.push(key.clone());
                                }
                            }
                        }
                    }
                    if mention_all {
                        Some(None)
                    } else if picked.is_empty() && mentioned_member_bot {
                        // Hanya bot terjadwal yang disebut: akun
                        // aplikasi diam, anggota terjadwal menjawab.
                        None
                    } else if picked.is_empty() {
                        Some(None)
                    } else {
                        Some(Some(picked))
                    }
                }
                Err(_) => Some(None),
            };
            let Some(target_members) = target_members else {
                cancel_fwd.abort();
                return;
            };
            mgr.dispatch_im_inbound_to_group(
                &app,
                gid,
                &msg.sender_label,
                &msg.text,
                target_members,
                cfg.reply_mode,
                cancel_rx,
            )
            .await
        }
        ImChannelTargetKind::Direct => {
            let Some(ref key) = cfg.target_account else {
                cancel_fwd.abort();
                if !*stop_rx.borrow() {
                    let _ = sink
            .send_text("Kanal ini belum terikat ke akun chat langsung. Pilih akun tujuan di Remuse-pro (Pengaturan → Kanal pesan eksternal).")
            .await;
                }
                return;
            };
            mgr.execute_bridge_ai_turn(
                &app,
                &key.provider_id,
                &key.uuid,
                &msg.text,
                &[],
                None,
                cancel_rx,
            )
            .await
        }
    };
    cancel_fwd.abort();

    if *stop_rx.borrow() || runtime.generation.load(Ordering::SeqCst) != gen_id {
        return;
    }

    match result {
        Ok(reply) => {
            runtime.update_status_for_gen(gen_id, &channel_id, |st| {
                st.handled_count = st.handled_count.saturating_add(1);
                st.last_error = None;
            });
            // Balasan kosong = jawaban sudah dikirim bot pasangan
            // anggota masing-masing; jangan kirim agregat kosong.
            if !reply.trim().is_empty() {
                if let Err(err) = sink.send_text(&reply).await {
                    runtime.update_status_for_gen(gen_id, &channel_id, |st| {
                        st.last_error = Some(clip_err_body(&err));
                    });
                }
            }
        }
        Err(err) => {
            runtime.update_status_for_gen(gen_id, &channel_id, |st| {
                st.last_error = Some(clip_err_body(&err));
            });
            let _ = sink
        .send_text("Gagal menjalankan permintaan. Coba lagi nanti atau periksa status kanal di aplikasi Remuse-pro.")
        .await;
        }
    }
}

async fn run_wechat_ilink_worker(
    runtime: Arc<ImChannelRuntime>,
    mgr: Arc<SessionManager>,
    app: AppHandle,
    cfg: ImChannelConfig,
    gen_id: u64,
    mut stop_rx: watch::Receiver<bool>,
) {
    let channel_id = cfg.id.clone();
    let bot_token = cfg.wechat_bot_token.trim().to_string();
    if bot_token.is_empty() {
        runtime.update_status_for_gen(gen_id, &channel_id, |st| {
            st.running = false;
            st.connected = false;
            st.state_label = "未登录微信".to_string();
            st.last_error = Some("请先点击「微信扫码绑定」获取授权令牌".to_string());
        });
        return;
    }

    let base_url = match validate_wechat_base_url(&cfg.wechat_base_url) {
        Ok(u) => u,
        Err(err) => {
            runtime.update_status_for_gen(gen_id, &channel_id, |st| {
                st.running = false;
                st.connected = false;
                st.state_label = "配置无效".to_string();
                st.last_error = Some(err);
            });
            return;
        }
    };
    let updates_url = format!("{base_url}/ilink/bot/getupdates");
    let client = match crate::platform::new_reqwest_client_builder()
        .timeout(Duration::from_secs(48))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            runtime.update_status_for_gen(gen_id, &channel_id, |st| {
                st.running = false;
                st.connected = false;
                st.state_label = "启动失败".to_string();
                st.last_error = Some(format!("初始化 HTTP 客户端失败: {e}"));
            });
            return;
        }
    };

    let mut cursor = cfg.wechat_updates_buf.clone();
    let mut backoff_secs = 2u64;
    let mut seen_ids: VecDeque<String> = VecDeque::with_capacity(200);
    let mut seen_set: HashSet<String> = HashSet::with_capacity(200);
    let bot_id_self = cfg.wechat_bot_id.trim().to_string();

    runtime.update_status_for_gen(gen_id, &channel_id, |st| {
        st.running = true;
        st.connected = true;
        st.state_label = "长轮询在线".to_string();
        st.last_error = None;
    });

    loop {
        if *stop_rx.borrow() || runtime.generation.load(Ordering::SeqCst) != gen_id {
            break;
        }

        let req_fut = client
            .post(&updates_url)
            .headers(build_wechat_headers(Some(&bot_token)))
            .json(&json!({
              "get_updates_buf": cursor,
              "base_info": { "channel_version": "1.0.3" }
            }))
            .send();

        let resp_res = tokio::select! {
          _ = stop_rx.changed() => break,
          res = req_fut => res,
        };

        match resp_res {
            Ok(resp) => {
                let status = resp.status();
                let body_fut = resp.text();
                let body = tokio::select! {
                  _ = stop_rx.changed() => break,
                  txt = body_fut => txt.unwrap_or_default(),
                };
                if !status.is_success() {
                    runtime.update_status_for_gen(gen_id, &channel_id, |st| {
                        st.connected = false;
                        st.state_label = "轮询异常，重连中".to_string();
                        st.last_error = Some(format!(
                            "getupdates HTTP {status}: {}",
                            clip_err_body(&body)
                        ));
                    });
                    let sleep_secs = backoff_secs;
                    backoff_secs = (backoff_secs * 2).min(30);
                    tokio::select! {
                      _ = stop_rx.changed() => break,
                      _ = tokio::time::sleep(Duration::from_secs(sleep_secs)) => {}
                    }
                    continue;
                }

                let Ok(val) = serde_json::from_str::<Value>(&body) else {
                    tokio::select! {
                      _ = stop_rx.changed() => break,
                      _ = tokio::time::sleep(Duration::from_secs(2)) => {}
                    }
                    continue;
                };

                let ret = val.get("ret").and_then(|v| v.as_i64()).unwrap_or(0);
                if ret != 0 {
                    let err_msg = val
                        .get("errmsg")
                        .and_then(|v| v.as_str())
                        .unwrap_or("iLink 服务返回异常")
                        .to_string();
                    if ret == -14 {
                        runtime.update_status_for_gen(gen_id, &channel_id, |st| {
                            st.running = false;
                            st.connected = false;
                            st.state_label = "登录已失效".to_string();
                            st.last_error =
                                Some("微信 iLink 会话已过期，请重新扫码绑定".to_string());
                        });
                        break;
                    }
                    runtime.update_status_for_gen(gen_id, &channel_id, |st| {
                        st.connected = false;
                        st.state_label = "重连中".to_string();
                        st.last_error =
                            Some(format!("getupdates ret={ret}: {}", clip_err_body(&err_msg)));
                    });
                    let sleep_secs = backoff_secs;
                    backoff_secs = (backoff_secs * 2).min(30);
                    tokio::select! {
                      _ = stop_rx.changed() => break,
                      _ = tokio::time::sleep(Duration::from_secs(sleep_secs)) => {}
                    }
                    continue;
                }

                backoff_secs = 2;
                runtime.update_status_for_gen(gen_id, &channel_id, |st| {
                    st.running = true;
                    st.connected = true;
                    st.state_label = "长轮询在线".to_string();
                    st.last_error = None;
                });

                if let Some(next_buf) = val
                    .get("get_updates_buf")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty() && *s != cursor.as_str())
                {
                    cursor = next_buf.to_string();
                    tokio::select! {
                      _ = stop_rx.changed() => break,
                      _ = mgr.update_im_wechat_cursor(&channel_id, &cursor) => {}
                    }
                }

                for (dedup_id, inbound) in parse_wechat_inbound_msgs(&channel_id, &cfg.name, &val) {
                    if !bot_id_self.is_empty() && inbound.sender_id == bot_id_self {
                        continue;
                    }
                    if !seen_set.insert(dedup_id.clone()) {
                        continue;
                    }
                    seen_ids.push_back(dedup_id);
                    if seen_ids.len() > 200 {
                        if let Some(old) = seen_ids.pop_front() {
                            seen_set.remove(&old);
                        }
                    }
                    let sink = OutboundSink::Wechat {
                        client: client.clone(),
                        base_url: base_url.clone(),
                        bot_token: bot_token.clone(),
                        to_user_id: inbound.peer_id.clone(),
                        context_token: inbound.reply_token.clone(),
                    };
                    let rt = Arc::clone(&runtime);
                    let mgr_task = Arc::clone(&mgr);
                    let app_task = app.clone();
                    let ch_id = channel_id.clone();
                    let stop_child = stop_rx.clone();
                    tauri::async_runtime::spawn(async move {
                        handle_inbound_message(
                            rt, mgr_task, app_task, ch_id, gen_id, stop_child, inbound, sink,
                        )
                        .await;
                    });
                }
            }
            Err(err) if err.is_timeout() => {
                backoff_secs = 2;
                runtime.update_status_for_gen(gen_id, &channel_id, |st| {
                    st.running = true;
                    st.connected = true;
                    st.state_label = "长轮询在线".to_string();
                    st.last_error = None;
                });
            }
            Err(err) => {
                runtime.update_status_for_gen(gen_id, &channel_id, |st| {
                    st.connected = false;
                    st.state_label = "网络重连中".to_string();
                    st.last_error = Some(format!("微信长轮询错误: {err}"));
                });
                let sleep_secs = backoff_secs;
                backoff_secs = (backoff_secs * 2).min(30);
                tokio::select! {
                  _ = stop_rx.changed() => break,
                  _ = tokio::time::sleep(Duration::from_secs(sleep_secs)) => {}
                }
            }
        }
    }

    runtime.update_status_for_gen(gen_id, &channel_id, |st| {
        st.running = false;
        st.connected = false;
    });
}

async fn run_qq_bot_worker(
    runtime: Arc<ImChannelRuntime>,
    mgr: Arc<SessionManager>,
    app: AppHandle,
    cfg: ImChannelConfig,
    gen_id: u64,
    mut stop_rx: watch::Receiver<bool>,
) {
    let channel_id = cfg.id.clone();
    let app_id = cfg.qq_app_id.trim().to_string();
    let secret = cfg.qq_client_secret.trim().to_string();
    if app_id.is_empty() || secret.is_empty() {
        runtime.update_status_for_gen(gen_id, &channel_id, |st| {
            st.running = false;
            st.connected = false;
            st.state_label = "配置不完整".to_string();
            st.last_error = Some("请填写 QQ 机器人的 AppID 与 AppSecret".to_string());
        });
        return;
    }

    let api_base = if cfg.qq_sandbox {
        QQ_API_SANDBOX
    } else {
        QQ_API_PROD
    }
    .to_string();
    let client = match crate::platform::new_reqwest_client_builder()
        .timeout(Duration::from_secs(20))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            runtime.update_status_for_gen(gen_id, &channel_id, |st| {
                st.running = false;
                st.connected = false;
                st.state_label = "启动失败".to_string();
                st.last_error = Some(format!("初始化 HTTP 客户端失败: {e}"));
            });
            return;
        }
    };
    let token_cache = QqTokenCache::new(app_id, secret, client.clone());

    let mut session_id: Option<String> = None;
    let mut last_seq: Option<u64> = None;
    let mut backoff_secs = 2u64;
    let mut seen_msg_ids: VecDeque<String> = VecDeque::with_capacity(500);
    let mut seen_msg_set: HashSet<String> = HashSet::with_capacity(500);

    loop {
        if *stop_rx.borrow() || runtime.generation.load(Ordering::SeqCst) != gen_id {
            break;
        }

        let token = match tokio::select! {
          _ = stop_rx.changed() => break,
          res = token_cache.get_token(false) => res,
        } {
            Ok(t) => t,
            Err(err) => {
                runtime.update_status_for_gen(gen_id, &channel_id, |st| {
                    st.connected = false;
                    st.state_label = "鉴权重试中".to_string();
                    st.last_error = Some(clip_err_body(&err));
                });
                let wait = backoff_secs;
                backoff_secs = (backoff_secs * 2).min(30);
                tokio::select! {
                  _ = stop_rx.changed() => break,
                  _ = tokio::time::sleep(Duration::from_secs(wait)) => {}
                }
                continue;
            }
        };

        let gw_url = format!("{api_base}/gateway");
        let gw_res = tokio::select! {
          _ = stop_rx.changed() => break,
          res = client.get(&gw_url).header("Authorization", format!("QQBot {token}")).send() => res,
        };
        let ws_url = match gw_res {
            Ok(r) if r.status().is_success() => {
                let body = tokio::select! {
                  _ = stop_rx.changed() => break,
                  txt = r.text() => txt.unwrap_or_default(),
                };
                serde_json::from_str::<Value>(&body)
                    .ok()
                    .and_then(|v| {
                        v.get("url")
                            .and_then(|u| u.as_str())
                            .map(ToString::to_string)
                    })
                    .unwrap_or_default()
            }
            Ok(r) => {
                let st_code = r.status();
                let body = tokio::select! {
                  _ = stop_rx.changed() => break,
                  txt = r.text() => txt.unwrap_or_default(),
                };
                if st_code.as_u16() == 401 {
                    tokio::select! {
                      _ = stop_rx.changed() => break,
                      _ = token_cache.get_token(true) => {}
                    }
                }
                runtime.update_status_for_gen(gen_id, &channel_id, |st| {
                    st.connected = false;
                    st.state_label = "网关获取失败".to_string();
                    st.last_error = Some(format!(
                        "QQ Gateway HTTP {st_code}: {}",
                        clip_err_body(&body)
                    ));
                });
                let wait = backoff_secs;
                backoff_secs = (backoff_secs * 2).min(30);
                tokio::select! {
                  _ = stop_rx.changed() => break,
                  _ = tokio::time::sleep(Duration::from_secs(wait)) => {}
                }
                continue;
            }
            Err(err) => {
                runtime.update_status_for_gen(gen_id, &channel_id, |st| {
                    st.connected = false;
                    st.state_label = "网络重连中".to_string();
                    st.last_error = Some(format!("获取 QQ Gateway 失败: {err}"));
                });
                let wait = backoff_secs;
                backoff_secs = (backoff_secs * 2).min(30);
                tokio::select! {
                  _ = stop_rx.changed() => break,
                  _ = tokio::time::sleep(Duration::from_secs(wait)) => {}
                }
                continue;
            }
        };

        let ws_trimmed = ws_url.trim();
        let ws_safe = ws_trimmed
            .strip_prefix("wss://")
            .map(|rest| format!("https://{rest}"))
            .is_some_and(|https_equiv| {
                crate::protocol_client::is_safe_public_url(&https_equiv, true)
            });
        if ws_trimmed.is_empty() || !ws_safe {
            runtime.update_status_for_gen(gen_id, &channel_id, |st| {
                st.connected = false;
                st.state_label = "网关地址无效".to_string();
                st.last_error = Some("QQ Gateway 未返回安全的 wss:// 网关地址".to_string());
            });
            let wait = backoff_secs;
            backoff_secs = (backoff_secs * 2).min(30);
            tokio::select! {
              _ = stop_rx.changed() => break,
              _ = tokio::time::sleep(Duration::from_secs(wait)) => {}
            }
            continue;
        }

        let ws_stream = match tokio::select! {
          _ = stop_rx.changed() => break,
          res = tokio_tungstenite::connect_async(ws_trimmed) => res,
        } {
            Ok((stream, _)) => stream,
            Err(err) => {
                runtime.update_status_for_gen(gen_id, &channel_id, |st| {
                    st.connected = false;
                    st.state_label = "WebSocket 重连中".to_string();
                    st.last_error = Some(format!("连接 QQ WebSocket 失败: {err}"));
                });
                let wait = backoff_secs;
                backoff_secs = (backoff_secs * 2).min(30);
                tokio::select! {
                  _ = stop_rx.changed() => break,
                  _ = tokio::time::sleep(Duration::from_secs(wait)) => {}
                }
                continue;
            }
        };

        let (mut write, mut read) = ws_stream.split();
        let mut hb_interval = tokio::time::interval(Duration::from_secs(41));
        hb_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut hb_started = false;
        let mut should_stop = false;

        loop {
            tokio::select! {
              _ = stop_rx.changed() => {
                let _ = tokio::time::timeout(Duration::from_secs(1), write.send(WsMessage::Close(None))).await;
                should_stop = true;
                break;
              }
              _ = hb_interval.tick(), if hb_started => {
                let hb = json!({ "op": 1, "d": last_seq });
                if write.send(WsMessage::Text(hb.to_string().into())).await.is_err() {
                  break;
                }
              }
              frame = read.next() => {
                let Some(Ok(msg)) = frame else {
                  break;
                };
                let WsMessage::Text(txt) = msg else {
                  if matches!(msg, WsMessage::Close(_)) {
                    break;
                  }
                  continue;
                };
                let Ok(payload) = serde_json::from_str::<Value>(&txt) else {
                  continue;
                };
                if let Some(s) = payload.get("s").and_then(|v| v.as_u64()) {
                  last_seq = Some(s);
                }
                let op = payload.get("op").and_then(|v| v.as_u64()).unwrap_or(999);
                match op {
                  10 => {
                    let ms = payload
                      .get("d")
                      .and_then(|d| d.get("heartbeat_interval"))
                      .and_then(|v| v.as_u64())
                      .unwrap_or(41250)
                      .clamp(5000, 120000);
                    hb_interval = tokio::time::interval(Duration::from_millis(ms));
                    hb_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                    hb_interval.tick().await;
                    hb_started = true;

                    let fresh_token = tokio::select! {
                      _ = stop_rx.changed() => {
                        should_stop = true;
                        break;
                      }
                      res = token_cache.get_token(false) => res.unwrap_or_else(|_| token.clone()),
                    };
                    let auth_pkt = if let (Some(ref sid), Some(seq)) = (&session_id, last_seq) {
                      json!({
                        "op": 6,
                        "d": {
                          "token": format!("QQBot {fresh_token}"),
                          "session_id": sid,
                          "seq": seq,
                        }
                      })
                    } else {
                      json!({
                        "op": 2,
                        "d": {
                          "token": format!("QQBot {fresh_token}"),
                          "intents": QQ_INTENT_GROUP_AND_C2C,
                          "shard": [0, 1],
                          "properties": {
                            "$os": std::env::consts::OS,
                            "$browser": "diehao",
                            "$device": "diehao",
                          }
                        }
                      })
                    };
                    if write.send(WsMessage::Text(auth_pkt.to_string().into())).await.is_err() {
                      break;
                    }
                  }
                  11 => {}
                  7 => {
                    break;
                  }
                  9 => {
                    session_id = None;
                    last_seq = None;
                    runtime.update_status_for_gen(gen_id, &channel_id, |st| {
                      st.connected = false;
                      st.state_label = "鉴权失效，重连中".to_string();
                      st.last_error = Some("QQ Gateway Invalid Session，请检查 AppID/Secret 与权限".to_string());
                    });
                    break;
                  }
                  0 => {
                    let ev_type = payload.get("t").and_then(|v| v.as_str()).unwrap_or("");
                    let data = payload.get("d").unwrap_or(&Value::Null);
                    if ev_type == "READY" {
                      if let Some(sid) = data.get("session_id").and_then(|v| v.as_str()) {
                        session_id = Some(sid.to_string());
                      }
                      backoff_secs = 2;
                      runtime.update_status_for_gen(gen_id, &channel_id, |st| {
                        st.running = true;
                        st.connected = true;
                        st.state_label = "WebSocket 已连接".to_string();
                        st.last_error = None;
                      });
                    } else if ev_type == "RESUMED" {
                      backoff_secs = 2;
                      runtime.update_status_for_gen(gen_id, &channel_id, |st| {
                        st.running = true;
                        st.connected = true;
                        st.state_label = "WebSocket 已恢复".to_string();
                        st.last_error = None;
                      });
                    } else if let Some(inbound) =
                      parse_qq_dispatch_event(&channel_id, &cfg.name, ev_type, data)
                    {
                      let dedup_id = inbound.reply_token.trim().to_string();
                      if !dedup_id.is_empty() {
                        if !seen_msg_set.insert(dedup_id.clone()) {
                          continue;
                        }
                        seen_msg_ids.push_back(dedup_id);
                        if seen_msg_ids.len() > 500 {
                          if let Some(old) = seen_msg_ids.pop_front() {
                            seen_msg_set.remove(&old);
                          }
                        }
                      }
                      let sink = OutboundSink::Qq {
                        client: client.clone(),
                        api_base: api_base.clone(),
                        token_cache: token_cache.clone(),
                        peer_id: inbound.peer_id.clone(),
                        is_group_peer: inbound.is_group_peer,
                        msg_id: inbound.reply_token.clone(),
                      };
                      let rt = Arc::clone(&runtime);
                      let mgr_task = Arc::clone(&mgr);
                      let app_task = app.clone();
                      let ch_id = channel_id.clone();
                      let stop_child = stop_rx.clone();
                      tauri::async_runtime::spawn(async move {
                        handle_inbound_message(
                          rt,
                          mgr_task,
                          app_task,
                          ch_id,
                          gen_id,
                          stop_child,
                          inbound,
                          sink,
                        )
                        .await;
                      });
                    }
                  }
                  _ => {}
                }
              }
            }
        }

        if should_stop || *stop_rx.borrow() {
            break;
        }

        runtime.update_status_for_gen(gen_id, &channel_id, |st| {
            st.connected = false;
            st.state_label = "已断开，重连中".to_string();
        });
        let wait = backoff_secs;
        backoff_secs = (backoff_secs * 2).min(30);
        tokio::select! {
          _ = stop_rx.changed() => break,
          _ = tokio::time::sleep(Duration::from_secs(wait)) => {}
        }
    }

    runtime.update_status_for_gen(gen_id, &channel_id, |st| {
        st.running = false;
        st.connected = false;
    });
}

struct TelegramApiFailure {
    code: i64,
    message: String,
}

/// Panggil Bot API Telegram. Error yang dikembalikan tidak pernah memuat
/// token: URL reqwest dibuang dan description dibersihkan.
async fn telegram_api_call(
    client: &reqwest::Client,
    bot_token: &str,
    method: &str,
    payload: Value,
) -> Result<Value, TelegramApiFailure> {
    let resp = client
        .post(telegram_api_url(bot_token, method))
        .json(&payload)
        .send()
        .await
        .map_err(|e| TelegramApiFailure {
            code: 0,
            message: format!(
                "Gagal menghubungi Telegram: {}",
                telegram_request_error(e, bot_token)
            ),
        })?;
    let http_status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    let parsed = serde_json::from_str::<Value>(&body).ok();
    let ok = parsed
        .as_ref()
        .and_then(|v| v.get("ok"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if http_status.is_success() && ok {
        return Ok(parsed
            .and_then(|v| v.get("result").cloned())
            .unwrap_or(Value::Null));
    }
    let code = parsed
        .as_ref()
        .and_then(|v| v.get("error_code"))
        .and_then(|v| v.as_i64())
        .unwrap_or_else(|| http_status.as_u16() as i64);
    let description = parsed
        .as_ref()
        .and_then(|v| v.get("description"))
        .and_then(|v| v.as_str())
        .map(|d| redact_telegram_token(d, bot_token))
        .unwrap_or_else(|| format!("HTTP {http_status}"));
    Err(TelegramApiFailure {
        code,
        message: description,
    })
}

/// Panggilan Bot API Telegram untuk Muse Talk (getMe/getChat/
/// sendMessage dan baca admin grup; tanpa menulis tatanan grup).
/// Error tidak pernah memuat token bot.
pub async fn telegram_bot_api(
    client: &reqwest::Client,
    bot_token: &str,
    method: &str,
    payload: Value,
) -> Result<Value, String> {
    telegram_api_call(client, bot_token, method, payload)
        .await
        .map_err(|f| {
            if f.code > 0 {
                format!(
                    "Telegram menolak {method} ({}): {}",
                    f.code,
                    clip_err_body(&f.message)
                )
            } else {
                f.message
            }
        })
}

pub fn telegram_chat_id_json(chat_id: &str) -> Value {
    telegram_chat_id_value(chat_id)
}

/// Validasi tujuan Telegram lewat `getChat` di latar belakang dan catat
/// nama/jenis tujuan (atau errornya) ke detail status saluran. Tidak
/// memblokir polling/pesan masuk; kegagalan tidak menghentikan worker
/// karena pesan masuk tetap bisa jalan dan validasi dicoba lagi berkala.
fn spawn_telegram_destination_validation(
    runtime: Arc<ImChannelRuntime>,
    gen_id: u64,
    channel_id: String,
    client: reqwest::Client,
    bot_token: String,
    chat_id: String,
    mut stop_rx: watch::Receiver<bool>,
) {
    if chat_id.trim().is_empty() {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let call = telegram_api_call(
            &client,
            &bot_token,
            "getChat",
            json!({ "chat_id": telegram_chat_id_value(&chat_id) }),
        );
        let result = tokio::select! {
          _ = stop_rx.changed() => return,
          res = tokio::time::timeout(Duration::from_secs(10), call) => res,
        };
        if runtime.generation.load(Ordering::SeqCst) != gen_id {
            return;
        }
        let (label, error) = match result {
      Ok(Ok(chat)) => match telegram_destination_label(&chat, &chat_id) {
        Some(label) => (Some(label), None),
        None => (
          None,
          Some(format!(
            "Validasi tujuan Telegram gagal (getChat): respons tujuan tidak cocok dengan Chat ID {chat_id}. Periksa Chat ID dan pastikan bot sudah ditambahkan ke grup/kanal tujuan."
          )),
        ),
      },
      Ok(Err(failure)) => (
        None,
        Some(format!(
          "Validasi tujuan Telegram gagal (getChat {}): {}. Periksa Chat ID dan pastikan bot sudah ditambahkan ke grup/kanal tujuan.",
          failure.code,
          clip_err_body(&failure.message)
        )),
      ),
      Err(_) => (
        None,
        Some(
          "Validasi tujuan Telegram gagal (getChat): Telegram tidak menjawab dalam 10 detik."
            .to_string(),
        ),
      ),
    };
        runtime.record_telegram_destination(&channel_id, &chat_id, label, error);
    });
}

/// Minta validasi tujuan bila perlu: `force` untuk tujuan yang baru
/// terkonfigurasi/dipelajari, selain itu hanya bila label tujuan belum ada
/// dan percobaan terakhir untuk chat yang sama sudah lewat 60 detik.
#[allow(clippy::too_many_arguments)]
fn request_telegram_destination_validation(
    runtime: &Arc<ImChannelRuntime>,
    gen_id: u64,
    channel_id: &str,
    client: &reqwest::Client,
    bot_token: &str,
    chat_id: &str,
    stop_rx: &watch::Receiver<bool>,
    last_validation_chat: &mut String,
    last_validation_at: &mut Option<Instant>,
    force: bool,
) {
    let chat_id = chat_id.trim();
    if chat_id.is_empty() {
        return;
    }
    if !force {
        if !runtime.telegram_destination_needs_validation(channel_id, chat_id) {
            return;
        }
        if last_validation_chat == chat_id {
            if let Some(at) = *last_validation_at {
                if at.elapsed() < Duration::from_secs(60) {
                    return;
                }
            }
        }
    }
    *last_validation_chat = chat_id.to_string();
    *last_validation_at = Some(Instant::now());
    spawn_telegram_destination_validation(
        Arc::clone(runtime),
        gen_id,
        channel_id.to_string(),
        client.clone(),
        bot_token.to_string(),
        chat_id.to_string(),
        stop_rx.clone(),
    );
}

async fn run_telegram_worker(
    runtime: Arc<ImChannelRuntime>,
    mgr: Arc<SessionManager>,
    app: AppHandle,
    mut cfg: ImChannelConfig,
    gen_id: u64,
    mut stop_rx: watch::Receiver<bool>,
) {
    let channel_id = cfg.id.clone();
    let bot_token = cfg.telegram_bot_token.trim().to_string();
    if bot_token.is_empty() {
        runtime.update_status_for_gen(gen_id, &channel_id, |st| {
            st.running = false;
            st.connected = false;
            st.state_label = "Token Telegram belum diisi".to_string();
            st.last_error =
                Some("Isi token bot Telegram dari @BotFather lalu simpan kanal ini.".to_string());
        });
        return;
    }

    // Long-poll getUpdates 25 detik, jadi timeout HTTP harus lebih lama.
    let client = match crate::platform::new_reqwest_client_builder()
        .timeout(Duration::from_secs(40))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            runtime.update_status_for_gen(gen_id, &channel_id, |st| {
                st.running = false;
                st.connected = false;
                st.state_label = "Gagal memulai Telegram".to_string();
                st.last_error = Some(format!("Gagal membuat klien HTTP: {e}"));
            });
            return;
        }
    };

    let mut backoff_secs = 3u64;

    // Validasi token lewat getMe; kegagalan jaringan dicoba lagi dengan
    // backoff (mis. HP sedang offline saat aplikasi dibuka), token yang
    // ditolak Telegram menghentikan worker dengan pesan yang jelas.
    let bot_username = loop {
        if *stop_rx.borrow() || runtime.generation.load(Ordering::SeqCst) != gen_id {
            return;
        }
        let call = telegram_api_call(&client, &bot_token, "getMe", json!({}));
        let result = tokio::select! {
          _ = stop_rx.changed() => return,
          res = call => res,
        };
        match result {
            Ok(me) => {
                break me
                    .get("username")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string();
            }
            Err(failure) if failure.code == 401 || failure.code == 404 => {
                runtime.record_telegram_destination(
                    &channel_id,
                    cfg.telegram_chat_id.trim(),
                    None,
                    None,
                );
                runtime.update_status_for_gen(gen_id, &channel_id, |st| {
          st.running = false;
          st.connected = false;
          st.state_label = "Token Telegram tidak valid".to_string();
          st.last_error = Some(format!(
            "Token bot Telegram ditolak Telegram ({}). Periksa token dari @BotFather lalu simpan lagi.",
            failure.code
          ));
        });
                return;
            }
            Err(failure) => {
                runtime.update_status_for_gen(gen_id, &channel_id, |st| {
                    st.running = true;
                    st.connected = false;
                    st.state_label = "Menghubungkan ulang ke Telegram".to_string();
                    st.last_error = Some(clip_err_body(&failure.message));
                });
                let wait = backoff_secs;
                backoff_secs = (backoff_secs * 2).min(30);
                tokio::select! {
                  _ = stop_rx.changed() => return,
                  _ = tokio::time::sleep(Duration::from_secs(wait)) => {}
                }
            }
        }
    };
    backoff_secs = 3;

    let connected_label = if bot_username.is_empty() {
        "Telegram terhubung".to_string()
    } else {
        format!("Telegram terhubung (@{bot_username})")
    };
    runtime.update_status_for_gen(gen_id, &channel_id, |st| {
        st.running = true;
        st.connected = true;
        st.state_label = connected_label.clone();
        st.last_error = None;
    });

    // Webhook tidak dihapus diam-diam: tatanan bot yang sudah ada
    // tidak diubah aplikasi.

    let mut last_update_id = cfg.telegram_last_update_id;
    let mut known_chat_id = cfg.telegram_chat_id.trim().to_string();
    let mut destination_validation_chat = String::new();
    let mut destination_validation_at: Option<Instant> = None;
    // Tujuan yang sudah terkonfigurasi langsung divalidasi agar status
    // menampilkan nama/jenis grup/chat tujuan, bukan hanya Chat ID.
    request_telegram_destination_validation(
        &runtime,
        gen_id,
        &channel_id,
        &client,
        &bot_token,
        &known_chat_id,
        &stop_rx,
        &mut destination_validation_chat,
        &mut destination_validation_at,
        true,
    );

    loop {
        if *stop_rx.borrow() || runtime.generation.load(Ordering::SeqCst) != gen_id {
            break;
        }
        // Baca ulang konfigurasi tiap putaran: Chat ID hasil
        // sinkron/hubungkan, whitelist, dan anggota terbaru langsung
        // berlaku tanpa restart worker. Token berubah = worker baru
        // dari sync_channels, worker lama berhenti.
        if let Some(fresh) = mgr.get_im_channel_config(&channel_id).await {
            if fresh.telegram_bot_token.trim() != bot_token.trim() || !fresh.enabled {
                break;
            }
            let fresh_chat = fresh.telegram_chat_id.trim().to_string();
            if fresh_chat != known_chat_id {
                known_chat_id = fresh_chat;
                request_telegram_destination_validation(
                    &runtime, gen_id, &channel_id, &client, &bot_token,
                    &known_chat_id, &stop_rx,
                    &mut destination_validation_chat,
                    &mut destination_validation_at, true,
                );
            }
            if fresh.telegram_last_update_id > last_update_id {
                last_update_id = fresh.telegram_last_update_id;
            }
            cfg = fresh;
        }

        let call = telegram_api_call(
            &client,
            &bot_token,
            "getUpdates",
            json!({
              "offset": last_update_id + 1,
              "timeout": 25,
              "allowed_updates": ["message", "edited_message", "my_chat_member", "chat_member", "managed_bot"],
            }),
        );
        let result = tokio::select! {
          _ = stop_rx.changed() => break,
          res = call => res,
        };

        match result {
            Ok(updates_val) => {
                backoff_secs = 3;
                runtime.update_status_for_gen(gen_id, &channel_id, |st| {
                    st.running = true;
                    st.connected = true;
                    st.state_label = connected_label.clone();
                    st.last_error = None;
                });
                // Validasi tujuan yang sebelumnya gagal (mis. jaringan) dicoba lagi
                // berkala; label/error tujuan dan error cermin terakhir tetap
                // tampil lewat detail status walau polling ini sukses.
                request_telegram_destination_validation(
                    &runtime,
                    gen_id,
                    &channel_id,
                    &client,
                    &bot_token,
                    &known_chat_id,
                    &stop_rx,
                    &mut destination_validation_chat,
                    &mut destination_validation_at,
                    false,
                );

                // Update managed_bot (bot anggota Muse Talk baru selesai
                // dibuat) ditangkap polling koordinator yang sama ini; tidak
                // ada polling kedua yang berebut antrean update.
                let managed_bot_updates = parse_managed_bot_updates(&updates_val);
                // telegram_api_call mengembalikan field "result"; bungkus lagi agar
                // parse_telegram_updates menerima bentuk respons Bot API utuh.
                let wrapped = json!({ "result": updates_val });
                for parsed in parse_telegram_updates(&wrapped, &cfg, &bot_username) {
                    if *stop_rx.borrow() || runtime.generation.load(Ordering::SeqCst) != gen_id {
                        break;
                    }
                    if parsed.update_id > last_update_id {
                        last_update_id = parsed.update_id;
                    }
                    // Chat ID kosong dipelajari dari pesan pertama di grup/chat tujuan
                    // baru sekaligus me-whitelist pemiliknya; grup tujuan yang baru
                    // dipindah dengan whitelist kosong juga mengklaim pemilik dari
                    // pengirim pertamanya. Lihat telegram_learn_decision.
                    let (learn_chat_id, claim_owner) =
                        telegram_learn_decision(&cfg, &known_chat_id, &parsed);
                    let claim_owner_ref = claim_owner
                        .as_ref()
                        .map(|(chat_id, sender_id)| (chat_id.as_str(), sender_id.as_str()));
                    // Klaim dedupe chat+message_id bersamaan dengan
                    // cursor, sebelum pemrosesan: update sama yang
                    // diterima lagi (restart/ganti generasi worker)
                    // tidak dijawab dua kali.
                    let message_key = match (&parsed.message, parsed.message_id) {
                        (Some(_), Some(message_id)) => {
                            Some((parsed.chat_id.as_str(), message_id))
                        }
                        _ => None,
                    };
                    let (learned_chat_id, owner_whitelisted, already_processed) = mgr
                        .update_im_telegram_cursor(
                            &channel_id,
                            parsed.update_id,
                            learn_chat_id.as_deref(),
                            claim_owner_ref,
                            message_key,
                        )
                        .await;
                    // Bot anggota yang mengirim pesan di grup ini
                    // dicatat permanen sebagai anggota terlihat; bot
                    // anggota tidak wajib admin.
                    if cfg.muse_talk_enabled
                        && (parsed.chat_type == "group" || parsed.chat_type == "supergroup")
                    {
                        if let Some((bid, buname, bname)) = &parsed.sender_bot {
                            if cfg.muse_talk_coordinator_bot_id != Some(*bid)
                                && mgr.muse_talk_record_seen_bot(
                                    &channel_id, &parsed.chat_id, *bid, buname, bname,
                                ).await
                            {
                                mgr.emit_current_snapshot(&app).await;
                            }
                        }
                    }
                    if learned_chat_id {
                        known_chat_id = parsed.chat_id.clone();
                        cfg.telegram_chat_id = known_chat_id.clone();
                        request_telegram_destination_validation(
                            &runtime,
                            gen_id,
                            &channel_id,
                            &client,
                            &bot_token,
                            &known_chat_id,
                            &stop_rx,
                            &mut destination_validation_chat,
                            &mut destination_validation_at,
                            true,
                        );
                    }
                    let mut owner_newly_whitelisted = false;
                    if owner_whitelisted {
                        if let Some((_, sender_id)) = claim_owner.as_ref() {
                            if !cfg
                                .allowed_senders
                                .iter()
                                .any(|allowed| allowed.trim() == sender_id)
                            {
                                cfg.allowed_senders.push(sender_id.clone());
                                owner_newly_whitelisted = true;
                            }
                        }
                    }
                    // Bot anggota baru: pasangkan ke anggota yang pending,
                    // ambil tokennya, dan verifikasi. Ditunggu di sini agar
                    // cursor yang sudah dimajukan tidak kehilangan bot barunya.
                    if let Some(managed) = managed_bot_updates
                        .iter()
                        .find(|m| m.update_id == parsed.update_id)
                    {
                        mgr.muse_talk_handle_managed_bot(
                            &app,
                            &channel_id,
                            managed.bot_id,
                            &managed.bot_username,
                        )
                        .await;
                        continue;
                    }
                    if learned_chat_id || owner_newly_whitelisted {
                        // Chat ID hasil belajar + whitelist pemilik langsung terlihat
                        // di pengaturan, bukan hanya sesudah aplikasi dimuat ulang.
                        mgr.emit_current_snapshot(&app).await;
                    }
                    // Pembelajaran ditolak penjaga penyimpanan berarti konfigurasi
                    // tujuan berubah di tengah jalan; pesan ini jangan diproses
                    // sebagai pesan dari tujuan baru.
                    if learn_chat_id.is_some() && !learned_chat_id {
                        continue;
                    }

                    if already_processed {
                        // Pesan yang sama sudah diklaim/diproses
                        // sebelumnya: lewati agar tugas tidak dijawab
                        // dua kali oleh aplikasi.
                        continue;
                    }
                    let Some(inbound) = parsed.message else {
                        continue;
                    };
                    // Pesan dari chat lain selain yang terkonfigurasi diabaikan tanpa
                    // balasan (offset tetap dimajukan di atas), agar bot tidak bisa
                    // dipakai orang lain di grup/chat lain.
                    if !known_chat_id.is_empty() && parsed.chat_id != known_chat_id {
                        continue;
                    }
                    let sink = OutboundSink::Telegram {
                        client: client.clone(),
                        bot_token: bot_token.clone(),
                        chat_id: inbound.peer_id.clone(),
                    };
                    let rt = Arc::clone(&runtime);
                    let mgr_task = Arc::clone(&mgr);
                    let app_task = app.clone();
                    let ch_id = channel_id.clone();
                    let stop_child = stop_rx.clone();
                    tauri::async_runtime::spawn(async move {
                        handle_inbound_message(
                            rt, mgr_task, app_task, ch_id, gen_id, stop_child, inbound, sink,
                        )
                        .await;
                    });
                }
            }
            Err(failure) if failure.code == 401 || failure.code == 404 => {
                runtime.record_telegram_destination(&channel_id, &known_chat_id, None, None);
                runtime.update_status_for_gen(gen_id, &channel_id, |st| {
          st.running = false;
          st.connected = false;
          st.state_label = "Token Telegram tidak valid".to_string();
          st.last_error = Some(format!(
            "Token bot Telegram ditolak Telegram ({}). Periksa token dari @BotFather lalu simpan lagi.",
            failure.code
          ));
        });
                return;
            }
            Err(failure) => {
                let (label, message) = if failure.code == 409 {
                    (
            "Konflik polling Telegram".to_string(),
            "Bot Telegram sedang di-polling proses lain atau webhook masih aktif (409). Aplikasi tidak menghapus webhook; tutup proses lain atau matikan webhook manual bila memang mau.".to_string(),
          )
                } else {
                    (
                        "Menghubungkan ulang ke Telegram".to_string(),
                        clip_err_body(&failure.message),
                    )
                };
                runtime.update_status_for_gen(gen_id, &channel_id, |st| {
                    st.running = true;
                    st.connected = false;
                    st.state_label = label;
                    st.last_error = Some(message);
                });
                let wait = backoff_secs;
                backoff_secs = (backoff_secs * 2).min(30);
                tokio::select! {
                  _ = stop_rx.changed() => break,
                  _ = tokio::time::sleep(Duration::from_secs(wait)) => {}
                }
            }
        }
    }

    runtime.update_status_for_gen(gen_id, &channel_id, |st| {
        st.running = false;
        st.connected = false;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::{ImChannelReplyMode, ImChannelTargetKind, DEFAULT_WECHAT_ILINK_BASE_URL};

    fn sample_cfg(kind: ImChannelKind) -> ImChannelConfig {
        ImChannelConfig {
            id: "ch1".to_string(),
            name: "测试通道".to_string(),
            kind,
            enabled: true,
            target_kind: ImChannelTargetKind::Group,
            target_group_id: Some("g1".to_string()),
            target_account: None,
            reply_mode: ImChannelReplyMode::Summary,
            allow_all_senders: false,
            allowed_senders: vec!["user_ok".to_string()],
            wechat_base_url: DEFAULT_WECHAT_ILINK_BASE_URL.to_string(),
            wechat_bot_token: "tok_123".to_string(),
            wechat_bot_id: "bot_1".to_string(),
            wechat_user_id: "owner_wx".to_string(),
            wechat_updates_buf: String::new(),
            qq_app_id: "1001".to_string(),
            qq_client_secret: "sec".to_string(),
            qq_sandbox: false,
            telegram_bot_token: "123456:token-rahasia".to_string(),
            telegram_chat_id: String::new(),
            telegram_last_update_id: 0,
            telegram_processed_message_ids: Vec::new(),
            muse_talk_enabled: false,
            muse_talk_rules: crate::storage::DEFAULT_MUSE_TALK_RULES.to_string(),
            muse_talk_members: Vec::new(),
            muse_talk_topic_id: None,
            muse_talk_mailbox_message_id: None,
            muse_talk_coordinator_username: String::new(),
            muse_talk_coordinator_bot_id: None,
            muse_talk_coordinator_account: None,
            muse_talk_coordinator_manual_unbound: false,
            pending_owner_sender_id: String::new(),
            pending_owner_chat_id: String::new(),
            rejected_owner_claims: Vec::new(),
        }
    }

    #[test]
    #[test]
    fn learn_group_from_bot_message_and_my_chat_member_not_private() {
        let mut cfg = sample_cfg(ImChannelKind::Telegram);
        cfg.muse_talk_enabled = true;
        cfg.allowed_senders.clear();
        // Pesan bot anggota di grup: message None, grup tetap terdeteksi.
        let bot_msg = TelegramParsedUpdate {
            update_id: 1,
            message_id: Some(10),
            chat_id: "-1005907753082".to_string(),
            chat_type: "supergroup".to_string(),
            message: None,
            sender_bot: None,
        };
        let (learn, claim) = telegram_learn_decision(&cfg, "", &bot_msg);
        assert_eq!(learn.as_deref(), Some("-1005907753082"));
        assert!(claim.is_none());
        // Chat pribadi tidak dipelajari sebagai grup.
        let dm = TelegramParsedUpdate {
            update_id: 2,
            message_id: Some(11),
            chat_id: "12345".to_string(),
            chat_type: "private".to_string(),
            message: None,
            sender_bot: None,
        };
        assert_eq!(telegram_learn_decision(&cfg, "", &dm), (None, None));
        // Parse my_chat_member membawa chat grupnya.
        let payload = json!({"ok": true, "result": [{
            "update_id": 3,
            "my_chat_member": {"chat": {"id": -1005907753082i64, "type": "supergroup", "title": "ArsipNuswantoro"}}
        }]});
        let parsed = parse_telegram_updates(&payload, &cfg, "KoordBot");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].chat_id, "-1005907753082");
        assert_eq!(parsed[0].chat_type, "supergroup");
    }

    #[test]
    fn parse_wechat_inbound_handles_item_list_and_filters_bot_echo() {
        let payload = json!({
          "ret": 0,
          "msgs": [
            {
              "from_user_id": "bot_1@im.bot",
              "message_type": 2,
              "content": "echo",
              "context_token": "ct0"
            },
            {
              "from_user_id": "o9cq809L_user@im.wechat",
              "client_id": "c100",
              "message_type": 1,
              "context_token": "ct1",
              "item_list": [
                { "type": 1, "text_item": { "text": "帮我总结今日热点" } }
              ]
            },
            {
              "from_user_id": "o9cq809L_voice@im.wechat",
              "client_id": "c101",
              "message_type": 1,
              "context_token": "ct2",
              "content": "备选正文"
            }
          ]
        });
        let parsed = parse_wechat_inbound_msgs("ch1", "微信", &payload);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].0, "c100");
        assert_eq!(parsed[0].1.sender_id, "o9cq809L_user@im.wechat");
        assert_eq!(parsed[0].1.reply_token, "ct1");
        assert_eq!(parsed[0].1.text, "帮我总结今日热点");
        assert_eq!(parsed[1].1.text, "备选正文");

        let send_body = build_wechat_send_payload("u1", "ct1", "回复内容");
        assert_eq!(send_body["msg"]["to_user_id"], "u1");
        assert_eq!(send_body["msg"]["context_token"], "ct1");
        assert_eq!(
            send_body["msg"]["item_list"][0]["text_item"]["text"],
            "回复内容"
        );
    }

    #[test]
    fn parse_qq_dispatch_handles_c2c_and_group_at() {
        let c2c = json!({
          "id": "m_c2c",
          "content": "你好 QQ",
          "author": { "user_openid": "USER_OPENID_1" }
        });
        let m1 = parse_qq_dispatch_event("q1", "QQ", "C2C_MESSAGE_CREATE", &c2c).unwrap();
        assert!(!m1.is_group_peer);
        assert_eq!(m1.peer_id, "USER_OPENID_1");
        assert_eq!(m1.reply_token, "m_c2c");
        assert_eq!(m1.text, "你好 QQ");

        let grp = json!({
          "id": "m_grp",
          "group_openid": "GRP_OPENID_9",
          "content": "<@!102870204>  @Muse 帮我看下日志",
          "author": { "member_openid": "MEM_7" }
        });
        let m2 = parse_qq_dispatch_event("q1", "QQ", "GROUP_AT_MESSAGE_CREATE", &grp).unwrap();
        assert!(m2.is_group_peer);
        assert_eq!(m2.peer_id, "GRP_OPENID_9");
        assert_eq!(m2.sender_id, "MEM_7");
        assert_eq!(m2.text, "@Muse 帮我看下日志");
    }

    #[test]
    fn whitelist_chunking_command_and_note_strip_work() {
        let mut cfg = sample_cfg(ImChannelKind::WechatIlink);
        assert!(is_sender_allowed(&cfg, "user_ok"));
        assert!(is_sender_allowed(&cfg, "owner_wx"));
        assert!(!is_sender_allowed(&cfg, "stranger"));
        cfg.allow_all_senders = true;
        assert!(is_sender_allowed(&cfg, "stranger"));

        let stripped = strip_note_action_blocks(
            "完成结论。\n```note_action\n{\"action\":\"create\"}\n```\n补充说明",
        );
        assert!(!stripped.contains("note_action"));
        assert!(stripped.contains("完成结论。"));
        assert!(stripped.contains("补充说明"));

        let long_txt: String = "段落\n".repeat(650);
        let chunks = split_text_chunks(&long_txt, 500, 3);
        assert_eq!(chunks.len(), 3);
        assert!(chunks.last().unwrap().contains("dipotong"));

        assert!(matches!(parse_im_command("/help"), Some(ImCommand::Help)));
        assert!(matches!(parse_im_command("／help"), Some(ImCommand::Help)));
        assert!(matches!(
            parse_im_command("/m"),
            Some(ImCommand::ListMembers)
        ));
        assert!(matches!(
            parse_im_command("/members"),
            Some(ImCommand::ListMembers)
        ));
        assert!(matches!(
            parse_im_command("/group"),
            Some(ImCommand::ListGroups)
        ));
        assert!(matches!(
            parse_im_command("/groups"),
            Some(ImCommand::ListGroups)
        ));
        assert!(matches!(
            parse_im_command("/accounts"),
            Some(ImCommand::ListAccounts)
        ));
        match parse_im_command("/mode 指挥官") {
            Some(ImCommand::Mode(m)) => assert_eq!(
                parse_workflow_mode_arg(&m),
                Some(GroupWorkflowMode::Commander)
            ),
            _ => panic!("expected /mode"),
        }
        assert_eq!(
            parse_workflow_mode_arg("2"),
            Some(GroupWorkflowMode::Review)
        );
        match parse_im_command("/commander 1") {
            Some(ImCommand::Commander(c)) => assert_eq!(c, "1"),
            _ => panic!("expected /commander"),
        }
        match parse_im_command("/group 研发群") {
            Some(ImCommand::UseGroup(k)) => assert_eq!(k, "研发群"),
            _ => panic!("expected /group use"),
        }
        match parse_im_command("/chat muse") {
            Some(ImCommand::UseAccount(k)) => assert_eq!(k, "muse"),
            _ => panic!("expected /chat use"),
        }
        match parse_im_command("/use 研发群") {
            Some(ImCommand::UseTarget(k)) => assert_eq!(k, "研发群"),
            _ => panic!("expected /use"),
        }
        match parse_im_command("/unknowncmd") {
            Some(ImCommand::Unknown(c)) => assert_eq!(c, "/unknowncmd"),
            _ => panic!("expected unknown slash command to be intercepted"),
        }
        assert!(parse_im_command("普通问题").is_none());

        let k1 = AccountKey {
            provider_id: crate::providers::ProviderId::muse(),
            uuid: "u1".to_string(),
        };
        let k2 = AccountKey {
            provider_id: crate::providers::ProviderId::hark(),
            uuid: "u2".to_string(),
        };
        let k3 = AccountKey {
            provider_id: crate::providers::ProviderId::cue(),
            uuid: "u3".to_string(),
        };
        let members = vec![
            (
                1,
                k1.clone(),
                "Muse".to_string(),
                "brave@gmail.com".to_string(),
                true,
                true,
            ),
            (
                2,
                k2.clone(),
                "Hark".to_string(),
                "ldjx@gmail.com".to_string(),
                false,
                true,
            ),
            (
                3,
                k3.clone(),
                "Cue".to_string(),
                "cue主号".to_string(),
                false,
                true,
            ),
        ];
        assert_eq!(
            resolve_im_group_mentions("@1 @3 请回答", &members),
            (false, vec![k1.clone(), k3.clone()])
        );
        assert_eq!(
            resolve_im_group_mentions("@muse @cue 对比", &members),
            (false, vec![k1, k3])
        );
        assert_eq!(
            resolve_im_group_mentions("@全体 讨论一下", &members),
            (true, vec![])
        );
        assert_eq!(
            resolve_im_group_mentions("联系 test@muse.com", &members),
            (false, vec![])
        );
    }

    #[test]
    fn parse_managed_bot_updates_extracts_new_member_bot() {
        let updates = json!([
          {
            "update_id": 201,
            "message": {
              "message_id": 5,
              "from": { "id": 777, "is_bot": false, "first_name": "Alam" },
              "chat": { "id": -100111, "type": "supergroup" },
              "text": "halo"
            }
          },
          {
            "update_id": 202,
            "managed_bot": {
              "user": { "id": 777, "is_bot": false, "first_name": "Alam" },
              "bot": { "id": 222, "is_bot": true, "first_name": "Muse Satu", "username": "MuseSatuBot" }
            }
          },
          { "update_id": 203, "managed_bot": { "user": { "id": 777 } } }
        ]);
        let parsed = parse_managed_bot_updates(&updates);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].update_id, 202);
        assert_eq!(parsed[0].creator_id, Some(777));
        assert_eq!(parsed[0].bot_id, 222);
        assert_eq!(parsed[0].bot_username, "MuseSatuBot");
        assert!(parse_managed_bot_updates(&json!([])).is_empty());
        assert!(parse_managed_bot_updates(&json!({})).is_empty());
    }

    #[test]
    fn parse_telegram_updates_handles_dm_group_and_ignored_updates() {
        let mut cfg = sample_cfg(ImChannelKind::Telegram);
        cfg.telegram_chat_id = "12345".to_string();
        let payload = json!({
          "ok": true,
          "result": [
            {
              "update_id": 101,
              "message": {
                "message_id": 1,
                "from": { "id": 12345, "is_bot": false, "first_name": "Alam", "username": "alam" },
                "chat": { "id": 12345, "type": "private" },
                "text": "halo grup"
              }
            },
            {
              "update_id": 102,
              "message": {
                "message_id": 2,
                "from": { "id": 777, "is_bot": false, "username": "teman" },
                "chat": { "id": -1009876543210_i64, "type": "supergroup" },
                "text": "/m@RemuseBot"
              }
            },
            {
              "update_id": 103,
              "message": {
                "message_id": 3,
                "from": { "id": 999, "is_bot": true, "first_name": "BotLain" },
                "chat": { "id": -1009876543210_i64, "type": "supergroup" },
                "text": "pesan dari bot lain"
              }
            },
            {
              "update_id": 104,
              "message": {
                "message_id": 4,
                "from": { "id": 777, "is_bot": false, "first_name": "Teman" },
                "chat": { "id": -1009876543210_i64, "type": "supergroup" },
                "text": "/m@BotLain"
              }
            },
            {
              "update_id": 105,
              "message": {
                "message_id": 5,
                "from": { "id": 12345, "is_bot": false, "first_name": "Alam" },
                "chat": { "id": 12345, "type": "private" },
                "photo": [{ "file_id": "abc" }]
              }
            }
          ]
        });
        let parsed = parse_telegram_updates(&payload, &cfg, "RemuseBot");
        // Semua update dikembalikan agar offset bisa dimajukan, yang diabaikan
        // message-nya None.
        assert_eq!(parsed.len(), 5);
        assert_eq!(parsed[0].update_id, 101);
        let dm = parsed[0].message.as_ref().expect("DM harus terparse");
        assert_eq!(dm.kind, ImChannelKind::Telegram);
        assert_eq!(dm.sender_id, "12345");
        assert_eq!(dm.sender_label, "Telegram · Alam");
        assert_eq!(dm.peer_id, "12345");
        assert!(!dm.is_group_peer);
        assert_eq!(dm.reply_token, "");
        assert_eq!(dm.text, "halo grup");
        assert_eq!(parsed[0].chat_id, "12345");

        let grp = parsed[1]
            .message
            .as_ref()
            .expect("perintah grup untuk bot kita harus terparse");
        assert_eq!(grp.peer_id, "-1009876543210");
        assert!(grp.is_group_peer);
        assert_eq!(grp.sender_label, "Telegram · teman");
        assert_eq!(parsed[1].chat_id, "-1009876543210");

        assert!(
            parsed[2].message.is_none(),
            "pesan dari bot harus diabaikan"
        );
        assert_eq!(parsed[2].update_id, 103);
        assert!(
            parsed[3].message.is_none(),
            "perintah untuk bot lain harus diabaikan"
        );
        assert_eq!(parsed[3].update_id, 104);
        assert!(
            parsed[4].message.is_none(),
            "update tanpa teks harus diabaikan"
        );
        assert_eq!(parsed[4].update_id, 105);
        assert_eq!(parsed[4].chat_id, "12345");
    }


    #[test]
    fn telegram_bound_bot_token_and_label_strip() {
        let mut cfg = sample_cfg(ImChannelKind::Telegram);
        cfg.telegram_bot_token = "111:koordinator".to_string();
        let member_key = AccountKey {
            provider_id: crate::providers::ProviderId::muse(),
            uuid: "u1".to_string(),
        };
        let coord_key = AccountKey {
            provider_id: crate::providers::ProviderId::muse(),
            uuid: "u2".to_string(),
        };
        cfg.muse_talk_coordinator_account = Some(coord_key.clone());
        cfg.muse_talk_members = vec![crate::storage::MuseTalkMember {
            name: "Anggota 1".to_string(),
            bot_token: "222:anggota".to_string(),
            bot_id: Some(222),
            bot_username: "Anggota1Bot".to_string(),
            account_key: Some(member_key.clone()),
            ..Default::default()
        }];
        assert_eq!(
            telegram_bound_bot_token(&cfg, Some(&member_key)).as_deref(),
            Some("222:anggota")
        );
        assert_eq!(
            telegram_bound_bot_token(&cfg, Some(&coord_key)).as_deref(),
            Some("111:koordinator")
        );
        let other = AccountKey {
            provider_id: crate::providers::ProviderId::muse(),
            uuid: "u9".to_string(),
        };
        assert!(telegram_bound_bot_token(&cfg, Some(&other)).is_none());
        assert!(telegram_bound_bot_token(&cfg, None).is_none());
        assert_eq!(strip_mirror_sender_label("[Anggota 1]\nhalo"), "halo");
        assert_eq!(strip_mirror_sender_label("[Anggota 1]"), "");
        assert_eq!(strip_mirror_sender_label("halo [bukan label]"), "halo [bukan label]");
    }

    #[test]
    fn telegram_mirror_route_coordinator_and_members_one_path_each() {
        // Alur utuh grup ArsipNuswantoro: Koordinator + Anggota 1-6.
        // Anggota 1-2 terpasang + token, 3-4 terpasang tanpa token,
        // 5-6 akunnya tidak terpasang ke bot anggota mana pun.
        let mut cfg = sample_cfg(ImChannelKind::Telegram);
        cfg.telegram_bot_token = "100:koordinator".to_string();
        cfg.telegram_chat_id = "-1005907753082".to_string();
        let key = |uuid: &str| AccountKey {
            provider_id: crate::providers::ProviderId::muse(),
            uuid: uuid.to_string(),
        };
        cfg.muse_talk_coordinator_account = Some(key("u0"));
        let member = |name: &str, token: &str, account: Option<AccountKey>| {
            crate::storage::MuseTalkMember {
                name: name.to_string(),
                bot_token: token.to_string(),
                account_key: account,
                ..Default::default()
            }
        };
        cfg.muse_talk_members = vec![
            member("Anggota 1", "101:anggota1", Some(key("u1"))),
            member("Anggota 2", "102:anggota2", Some(key("u2"))),
            member("Anggota 3", "", Some(key("u3"))),
            member("Anggota 4", "  ", Some(key("u4"))),
            member("Anggota 5", "105:anggota5", None),
            member("Anggota 6", "106:anggota6", None),
        ];

        // Simulasikan keputusan kirim cermin tiap penjawab: tepat satu
        // jalur (bot, teks) atau tidak kirim sama sekali (terblokir).
        let mut sends: Vec<(String, String)> = Vec::new();
        let mut blocked: Vec<String> = Vec::new();
        for n in 0..=6 {
            let sender = key(&format!("u{n}"));
            let label = if n == 0 {
                "Koordinator".to_string()
            } else {
                format!("Akun{n}")
            };
            let text = format!("[{label}]\njawaban {n}");
            let route = telegram_mirror_route(&cfg, Some(&sender));
            match &route {
                TelegramMirrorRoute::OwnBot { token, member_name } => {
                    // Token botnya sendiri, bukan token koordinator
                    // (kecuali penjawabnya memang akun koordinator).
                    assert_eq!(token, &format!("10{n}:{}", if n == 0 { "koordinator".to_string() } else { format!("anggota{n}") }));
                    let out = telegram_mirror_text(&route, &text).unwrap();
                    assert!(!out.contains(&format!("[{label}]")), "{out}");
                    assert!(out.ends_with(TELEGRAM_DIRECT_MARKER), "{out}");
                    sends.push((member_name.clone(), out));
                }
                TelegramMirrorRoute::CoordinatorAggregate => {
                    assert!(n == 5 || n == 6, "hanya tak terpasang yang agregat");
                    let out = telegram_mirror_text(&route, &text).unwrap();
                    assert!(
                        out.starts_with(&format!(
                            "(dari Akun{n} di aplikasi, belum terpasang ke bot anggota)"
                        )),
                        "{out}"
                    );
                    assert!(!out.contains(&format!("[Akun{n}]")), "{out}");
                    assert!(out.ends_with(TELEGRAM_DIRECT_MARKER), "{out}");
                    sends.push(("Koordinator-agregat".to_string(), out));
                }
                TelegramMirrorRoute::BlockedBound { member_name, reason } => {
                    assert!(n == 3 || n == 4, "hanya terpasang tanpa token yang terblokir");
                    assert_eq!(member_name, &format!("Anggota {n}"));
                    assert!(reason.contains(&format!("Anggota {n}")), "{reason}");
                    assert!(reason.contains("tidak dicerminkan lewat bot koordinator"), "{reason}");
                    assert!(telegram_mirror_text(&route, &text).is_none());
                    blocked.push(member_name.clone());
                }
                TelegramMirrorRoute::OwnerAttribution => {
                    panic!("jawaban akun tidak boleh rute pesan pemilik")
                }
            }
        }
        // Koordinator + Anggota 1,2 (bot sendiri) + agregat 5,6 = 5
        // kiriman; Anggota 3,4 tidak dikirim aplikasi (terjadwal yang
        // menjawab). Tidak ada kiriman berawalan label "[AkunN]".
        assert_eq!(sends.len(), 5);
        assert_eq!(blocked, vec!["Anggota 3".to_string(), "Anggota 4".to_string()]);
        for (bot, out) in &sends {
            assert!(
                !out.starts_with("[Akun"),
                "bot {bot} mengirim label menyamar: {out}"
            );
        }
        // Koordinator hanya mengirim jawaban koordinator + agregat
        // teratribusi, tidak pernah jawaban anggota terpasang.
        let coord_sends: Vec<&String> = sends
            .iter()
            .filter(|(bot, _)| bot.starts_with("Koordinator"))
            .map(|(_, out)| out)
            .collect();
        assert_eq!(coord_sends.len(), 3);
        assert!(coord_sends.iter().all(|out| !out.contains("jawaban 1")
            && !out.contains("jawaban 2")
            && !out.contains("jawaban 3")
            && !out.contains("jawaban 4")));

        // Pesan pemilik di aplikasi: atribusi eksplisit pemilik
        // akun, bukan identitas koordinator, tanpa label "[Saya]".
        let owner = telegram_mirror_route(&cfg, None);
        assert_eq!(
            telegram_mirror_text(&owner, "[Saya]\ntugas untuk semua").as_deref(),
            Some("(pemilik akun, via aplikasi — bukan koordinator)\ntugas untuk semua")
        );
        assert_eq!(
            telegram_mirror_text(&owner, "[Saya]").as_deref(),
            Some("(pemilik akun, via aplikasi — bukan koordinator)")
        );
        // Penanda idempoten.
        assert_eq!(
            append_direct_marker(&format!("halo\n{TELEGRAM_DIRECT_MARKER}")),
            format!("halo\n{TELEGRAM_DIRECT_MARKER}")
        );
        // Agregat dispatch formatnya sama: atribusi + penanda.
        let agg = coordinator_aggregate_text("Akun2", None, "isi jawaban");
        assert!(agg.starts_with("(dari Akun2 di aplikasi, belum terpasang ke bot anggota)"));
        assert!(!agg.contains("[Akun2]"));
        assert!(agg.ends_with(TELEGRAM_DIRECT_MARKER));
    }

    #[test]
    fn telegram_processed_message_dedupe_persistent_and_capped() {
        let mut cfg = sample_cfg(ImChannelKind::Telegram);
        // Klaim pertama diproses, klaim yang sama duplikat.
        assert!(!claim_telegram_message(&mut cfg, "-1001", 42));
        assert!(claim_telegram_message(&mut cfg, "-1001", 42));
        // message_id sama di chat lain bukan duplikat.
        assert!(!claim_telegram_message(&mut cfg, "-1002", 42));
        // Bertahan lewat serialisasi konfigurasi (persisten).
        let json = serde_json::to_string(&cfg).unwrap();
        let mut restored: ImChannelConfig = serde_json::from_str(&json).unwrap();
        assert!(claim_telegram_message(&mut restored, "-1001", 42));
        // Data lama tanpa field ini tetap terbaca (serde default).
        let legacy: ImChannelConfig = serde_json::from_value(serde_json::json!({
            "id": "ch1", "name": "Telegram", "kind": "telegram"
        }))
        .unwrap();
        assert!(legacy.telegram_processed_message_ids.is_empty());
        // Daftar dibatasi: kunci terlama terbuang, terbaru bertahan.
        for id in 0..(TELEGRAM_PROCESSED_MESSAGE_CAP as i64 + 5) {
            claim_telegram_message(&mut cfg, "-1009", id);
        }
        assert_eq!(
            cfg.telegram_processed_message_ids.len(),
            TELEGRAM_PROCESSED_MESSAGE_CAP
        );
        assert!(claim_telegram_message(
            &mut cfg,
            "-1009",
            TELEGRAM_PROCESSED_MESSAGE_CAP as i64 + 4
        ));
    }

    #[test]
    fn telegram_own_member_bot_messages_are_ignored() {
        let mut cfg = sample_cfg(ImChannelKind::Telegram);
        cfg.muse_talk_coordinator_bot_id = Some(111);
        cfg.muse_talk_members = vec![crate::storage::MuseTalkMember {
            name: "Anggota 1".to_string(),
            bot_id: Some(222),
            ..Default::default()
        }];
        let payload = json!({
          "result": [
            { "update_id": 201, "message": { "message_id": 1,
              "from": { "id": 222, "is_bot": false, "first_name": "Anggota1Bot" },
              "chat": { "id": -1001, "type": "supergroup" }, "text": "jawaban sendiri" } },
            { "update_id": 202, "message": { "message_id": 2,
              "from": { "id": 111, "is_bot": false, "first_name": "KoordinatorBot" },
              "chat": { "id": -1001, "type": "supergroup" }, "text": "cermin sendiri" } },
            { "update_id": 203, "message": { "message_id": 3,
              "from": { "id": 12345, "is_bot": false, "first_name": "Alam" },
              "chat": { "id": -1001, "type": "supergroup" }, "text": "perintah pemilik" } }
          ]
        });
        let parsed = parse_telegram_updates(&payload, &cfg, "KoordinatorBot");
        assert!(parsed[0].message.is_none());
        assert!(parsed[1].message.is_none());
        assert_eq!(parsed[2].message.as_ref().unwrap().text, "perintah pemilik");
    }

    #[test]
    fn telegram_command_suffix_and_dm_whitelist_work() {
        assert!(matches!(
            parse_im_command("/m@RemuseBot"),
            Some(ImCommand::ListMembers)
        ));
        assert!(matches!(
            parse_im_command("/status@RemuseBot"),
            Some(ImCommand::Status)
        ));
        match parse_im_command("/group@RemuseBot Grup Saya") {
            Some(ImCommand::UseGroup(k)) => assert_eq!(k, "Grup Saya"),
            _ => panic!("expected /group@Bot use"),
        }

        let mut cfg = sample_cfg(ImChannelKind::Telegram);
        cfg.allowed_senders = Vec::new();
        cfg.telegram_chat_id = "12345".to_string();
        // DM pemilik: chat_id sama dengan id pengirim -> diizinkan tanpa whitelist.
        assert!(is_sender_allowed(&cfg, "12345"));
        assert!(!is_sender_allowed(&cfg, "777"));
        // Chat grup (id negatif) tidak mengizinkan anggotanya begitu saja.
        cfg.telegram_chat_id = "-1009876543210".to_string();
        assert!(!is_sender_allowed(&cfg, "12345"));
        cfg.allowed_senders = vec!["12345".to_string()];
        assert!(is_sender_allowed(&cfg, "12345"));
    }

    #[test]
    fn telegram_destination_label_shows_name_and_type() {
        let supergroup = json!({
          "id": -1009876543210_i64,
          "type": "supergroup",
          "title": "Grup Keluarga"
        });
        assert_eq!(
            telegram_destination_label(&supergroup, "-1009876543210").as_deref(),
            Some("Supergrup “Grup Keluarga” (-1009876543210)")
        );
        let private = json!({
          "id": 12345,
          "type": "private",
          "first_name": "Alam",
          "last_name": "Contoh",
          "username": "alam"
        });
        assert_eq!(
            telegram_destination_label(&private, "12345").as_deref(),
            Some("Chat pribadi “Alam Contoh” (12345)")
        );
        let channel = json!({
          "id": -100555,
          "type": "channel",
          "title": "Pengumuman",
          "username": "pengumuman"
        });
        assert_eq!(
            telegram_destination_label(&channel, "@pengumuman").as_deref(),
            Some("Kanal “Pengumuman” (@pengumuman / -100555)")
        );
        // Id respons yang tidak cocok dengan konfigurasi tidak ditampilkan.
        assert_eq!(telegram_destination_label(&supergroup, "-100111"), None);
        assert_eq!(telegram_destination_label(&json!({ "id": 1 }), "1"), None);
    }

    #[test]
    fn telegram_chat_id_json_numeric_id_sent_as_number() {
        // Chat ID grup forum ArsipNuswantoro dikirim sebagai angka
        // JSON (bukan string) ke getChatAdministrators/getChat;
        // username kanal tetap string.
        assert_eq!(
            telegram_chat_id_json("-1005907753082"),
            json!(-1005907753082_i64)
        );
        assert!(telegram_chat_id_json("-1005907753082").is_number());
        assert_eq!(telegram_chat_id_json(" @pengumuman "), json!("@pengumuman"));
    }

    #[test]
    fn telegram_learn_decision_claims_owner_on_learn_and_group_move() {
        fn parsed(chat_id: &str, sender_id: &str) -> TelegramParsedUpdate {
            TelegramParsedUpdate {
                update_id: 1,
                message_id: Some(10),
                chat_id: chat_id.to_string(),
                chat_type: if chat_id.starts_with('-') { "supergroup".to_string() } else { "private".to_string() },
                message: Some(InboundMessage {
                    channel_id: "ch1".to_string(),
                    channel_name: "Telegram".to_string(),
                    kind: ImChannelKind::Telegram,
                    sender_id: sender_id.to_string(),
                    sender_label: "Telegram · Alam".to_string(),
                    peer_id: chat_id.to_string(),
                    is_group_peer: chat_id.starts_with('-'),
                    reply_token: String::new(),
                    text: "halo".to_string(),
                }),
                sender_bot: None,
            }
        }

        // Chat ID dikosongkan untuk pindah grup + whitelist kosong: pesan
        // pertama di grup baru mengajarkan Chat ID dan pemiliknya.
        let mut cfg = sample_cfg(ImChannelKind::Telegram);
        cfg.allowed_senders = Vec::new();
        let (learn, claim) = telegram_learn_decision(&cfg, "", &parsed("-100222", "12345"));
        assert_eq!(learn.as_deref(), Some("-100222"));
        assert_eq!(claim, Some(("-100222".to_string(), "12345".to_string())));

        // Whitelist terisi: orang asing tidak boleh mengajarkan tujuan baru,
        // pengirim yang sudah diizinkan boleh.
        cfg.allowed_senders = vec!["777".to_string()];
        assert_eq!(
            telegram_learn_decision(&cfg, "", &parsed("-100222", "99999")),
            (None, None)
        );
        let (learn, claim) = telegram_learn_decision(&cfg, "", &parsed("-100222", "777"));
        assert_eq!(learn.as_deref(), Some("-100222"));
        assert_eq!(claim, Some(("-100222".to_string(), "777".to_string())));

        // Grup tujuan baru diisi manual + whitelist kosong: pengirim pertama
        // di grup itu menjadi pemilik; pesan dari chat lain tidak mengklaim.
        cfg.allowed_senders = Vec::new();
        assert_eq!(
            telegram_learn_decision(&cfg, "-100222", &parsed("-100222", "12345")),
            (None, Some(("-100222".to_string(), "12345".to_string())))
        );
        assert_eq!(
            telegram_learn_decision(&cfg, "-100222", &parsed("-100999", "12345")),
            (None, None)
        );
    }

    #[test]
    fn telegram_status_details_keep_destination_and_last_mirror_error() {
        let runtime = ImChannelRuntime::new();
        let mut cfg = sample_cfg(ImChannelKind::Telegram);
        cfg.telegram_chat_id = "-100222".to_string();
        runtime.statuses.lock().unwrap().insert(
            cfg.id.clone(),
            ImChannelRuntimeStatus {
                id: cfg.id.clone(),
                running: true,
                connected: true,
                state_label: "Telegram terhubung (@RemuseBot)".to_string(),
                // Polling getUpdates sukses mengosongkan last_error worker; error
                // cermin dan tujuan harus tetap tampil dari detail status.
                last_error: None,
                last_inbound_at_ms: None,
                last_sender_id: None,
                handled_count: 0,
            },
        );
        runtime.record_telegram_destination(
            &cfg.id,
            "-100222",
            Some("Supergrup “Grup Baru” (-100222)".to_string()),
            None,
        );
        runtime.record_telegram_mirror_result(
            &cfg.id,
            "-100222",
            Err("chat not found".to_string()),
        );
        let statuses = runtime.statuses(std::slice::from_ref(&cfg));
        assert!(
            statuses[0]
                .state_label
                .contains("Tujuan: Supergrup “Grup Baru” (-100222)"),
            "label status: {}",
            statuses[0].state_label
        );
        assert_eq!(
            statuses[0].last_error.as_deref(),
            Some("Cermin grup terakhir ke Telegram gagal: chat not found")
        );

        // Chat ID sengaja dikosongkan: detail tujuan/error grup lama tidak
        // tampil lagi, status menunjukkan menunggu deteksi ulang.
        cfg.telegram_chat_id = String::new();
        let statuses = runtime.statuses(std::slice::from_ref(&cfg));
        assert!(statuses[0].state_label.contains("Chat ID belum terdeteksi"));
        assert!(!statuses[0].state_label.contains("Grup Baru"));
        assert_eq!(statuses[0].last_error, None);

        // Cermin berikutnya ke tujuan yang sama berhasil: error cermin hilang,
        // label tujuan tetap tampil.
        cfg.telegram_chat_id = "-100222".to_string();
        runtime.record_telegram_mirror_result(&cfg.id, "-100222", Ok(()));
        let statuses = runtime.statuses(std::slice::from_ref(&cfg));
        assert_eq!(statuses[0].last_error, None);
        assert!(statuses[0].state_label.contains("Grup Baru"));
    }

    #[test]
    fn telegram_media_method_maps_kind_mime_and_size() {
        use TelegramMediaMethod::*;
        let cases: [(&str, Option<&str>, &str, usize, TelegramMediaMethod); 18] = [
            ("image", Some("image/png"), "foto.png", 1024, Photo),
            ("image", Some("image/gif"), "animasi.gif", 1024, Animation),
            ("file", Some("image/gif"), "animasi", 1024, Animation),
            ("gif", None, "animasi", 1024, Animation),
            ("image", Some("image/svg+xml"), "logo.svg", 1024, Document),
            (
                "image",
                Some("image/jpeg"),
                "besar.jpg",
                TELEGRAM_PHOTO_LIMIT_BYTES + 1,
                Document,
            ),
            (
                "image",
                Some("image/jpeg"),
                "pas.jpg",
                TELEGRAM_PHOTO_LIMIT_BYTES,
                Photo,
            ),
            ("video", Some("video/mp4"), "klip.mp4", 1024, Video),
            ("file", Some("video/quicktime"), "klip", 1024, Video),
            ("audio", Some("audio/mpeg"), "lagu.mp3", 1024, Audio),
            ("voice", Some("audio/ogg"), "suara.ogg", 1024, Voice),
            (
                "audio",
                Some("audio/ogg; codecs=opus"),
                "suara.ogg",
                1024,
                Voice,
            ),
            ("file", Some("audio/opus"), "suara", 1024, Voice),
            (
                "document",
                Some("application/pdf"),
                "laporan.pdf",
                1024,
                Document,
            ),
            ("file", None, "arsip.zip", 1024, Document),
            ("", None, "foto.webp", 1024, Photo),
            ("", None, "klip.webm", 1024, Video),
            ("", None, "lagu.flac", 1024, Audio),
        ];
        for (kind, mime, name, size, expected) in cases {
            assert_eq!(
                telegram_media_method(kind, mime, name, size),
                expected,
                "kind={kind} mime={mime:?} name={name} size={size}"
            );
        }
        assert_eq!(Photo.api_method(), "sendPhoto");
        assert_eq!(Animation.api_method(), "sendAnimation");
        assert_eq!(Video.api_method(), "sendVideo");
        assert_eq!(Audio.api_method(), "sendAudio");
        assert_eq!(Voice.api_method(), "sendVoice");
        assert_eq!(Document.api_method(), "sendDocument");
        assert_eq!(Photo.field_name(), "photo");
        assert_eq!(Animation.field_name(), "animation");
        assert_eq!(Video.field_name(), "video");
        assert_eq!(Audio.field_name(), "audio");
        assert_eq!(Voice.field_name(), "voice");
        assert_eq!(Document.field_name(), "document");
    }

    #[test]
    fn telegram_caption_split_fits_limit_and_keeps_remainder() {
        assert_eq!(split_telegram_caption(""), (None, String::new()));
        assert_eq!(split_telegram_caption("  \n "), (None, String::new()));
        assert_eq!(
            split_telegram_caption("  halo grup  "),
            (Some("halo grup".to_string()), String::new())
        );

        // Tepat 1024 karakter (unicode) muat seluruhnya sebagai caption.
        let exact = "é".repeat(TELEGRAM_CAPTION_LIMIT);
        let (caption, remainder) = split_telegram_caption(&exact);
        assert_eq!(caption.as_deref(), Some(exact.as_str()));
        assert!(remainder.is_empty());

        // Teks panjang dipotong di batas baris; sisanya untuk sendMessage.
        let long = format!("{}\n{}", "a".repeat(900), "b".repeat(300));
        let (caption, remainder) = split_telegram_caption(&long);
        assert_eq!(caption.as_deref(), Some("a".repeat(900).as_str()));
        assert_eq!(remainder, "b".repeat(300));

        // Tanpa baris baru, potong di batas kata dan tidak ada kata yang hilang.
        let words = "kata ".repeat(300);
        let trimmed = words.trim();
        let (caption, remainder) = split_telegram_caption(&words);
        let caption = caption.expect("caption harus ada");
        assert!(caption.chars().count() <= TELEGRAM_CAPTION_LIMIT);
        assert!(!remainder.is_empty());
        assert_eq!(format!("{caption} {remainder}"), trimmed);

        // Tanpa spasi sama sekali, potong tepat di batas caption.
        let solid = "a".repeat(1500);
        let (caption, remainder) = split_telegram_caption(&solid);
        assert_eq!(
            caption.expect("caption harus ada").chars().count(),
            TELEGRAM_CAPTION_LIMIT
        );
        assert_eq!(remainder.chars().count(), 1500 - TELEGRAM_CAPTION_LIMIT);
    }

    #[test]
    fn non_telegram_mirror_text_appends_attachment_names() {
        let media = vec![
            MirrorMedia {
                name: "foto.png".to_string(),
                kind: "image".to_string(),
                ..Default::default()
            },
            MirrorMedia {
                name: "laporan.pdf".to_string(),
                kind: "document".to_string(),
                ..Default::default()
            },
        ];
        assert_eq!(
            non_telegram_mirror_text("[Saya]\nhalo", &media),
            "[Saya]\nhalo\n[lampiran: foto.png]\n[lampiran: laporan.pdf]"
        );
        assert_eq!(
            non_telegram_mirror_text("", &media),
            "[lampiran: foto.png]\n[lampiran: laporan.pdf]"
        );
        // Nama yang sudah tertulis di teks tidak didobelkan.
        assert_eq!(
            non_telegram_mirror_text("[Saya]\nhalo\n[lampiran: foto.png]", &media),
            "[Saya]\nhalo\n[lampiran: foto.png]\n[lampiran: laporan.pdf]"
        );
    }
}
