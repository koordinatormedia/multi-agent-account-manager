//! Muse online di grup Telegram tanpa aplikasi Remuse-pro.
//!
//! Daemon mandiri untuk VPS: long-poll Telegram Bot API (cek berkala),
//! dan saat ada tugas berjalan polling jadi intens (timeout pendek +
//! indikator mengetik) supaya perintah /hentikan dan pesan susulan
//! cepat tertangkap. Anggota Muse dijalankan lewat protokol native
//! yang sama dengan aplikasi (protocol_muse.rs dipakai ulang apa
//! adanya), jadi tidak perlu aplikasi/WebView hidup.
//!
//! Aturan ketat:
//! - Hanya chat_id terdaftar dan pengirim di owner_ids yang dilayani;
//!   selain itu diabaikan diam-diam (tidak dibalas, tidak bocor info).
//! - @Nama membangunkan anggota itu saja, @semua semua anggota,
//!   tanpa sebutan hanya anggota pertama (hemat kuota).
//! - /hentikan membatalkan tugas berjalan seketika.
//! - Satu tugas aktif; tugas berikutnya antre (maksimum terbatas).
//! - Jawaban singkat padat jelas, berlabel [Nama], tanpa membuka
//!   cookie/token/rahasia apa pun.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, Notify};

// ---- Shim modul aplikasi agar protocol_*.rs bisa dipakai ulang ----
pub mod storage {
  use serde::{Deserialize, Serialize};

  #[derive(Debug, Clone, Copy, PartialEq, Eq)]
  pub enum EffectiveApprovalMode {
    Manual,
    AutoSafe,
    AutoAll,
  }
  impl EffectiveApprovalMode {
    pub fn is_auto(self) -> bool {
      self != EffectiveApprovalMode::Manual
    }
  }

  #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
  #[serde(rename_all = "camelCase")]
  pub struct DirectApprovalOption {
    pub label: String,
    pub decision: String,
    #[serde(default)]
    pub destructive: bool,
  }

  #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
  #[serde(rename_all = "camelCase")]
  pub struct DirectApprovalRequest {
    pub provider: String,
    pub approval_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_revision: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_always_scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_placeholder: Option<String>,
    pub summary: String,
    #[serde(default)]
    pub options: Vec<DirectApprovalOption>,
  }

  #[derive(Debug, Clone, Serialize, Deserialize)]
  #[serde(rename_all = "camelCase")]
  pub struct GroupMediaAttachment {
    pub kind: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_blob_sha256: Option<String>,
  }

  #[derive(Debug, Clone, Default, Serialize, Deserialize)]
  #[serde(rename_all = "camelCase")]
  pub struct QuotaDetail {
    #[serde(default)]
    pub plan_label: String,
    #[serde(default)]
    pub plan_value: String,
    #[serde(default)]
    pub plan_subtext: Option<String>,
    #[serde(default)]
    pub plan_used_percent: Option<u8>,
    #[serde(default)]
    pub extra_label: Option<String>,
    #[serde(default)]
    pub extra_value: Option<String>,
    #[serde(default)]
    pub extra_subtext: Option<String>,
    #[serde(default)]
    pub extra_used_percent: Option<u8>,
  }
}

pub mod providers {
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct ProviderId(String);
  impl ProviderId {
    pub fn muse() -> Self {
      Self("muse".to_string())
    }
    pub fn as_str(&self) -> &str {
      &self.0
    }
  }
}

pub mod platform {
  pub fn new_reqwest_client_builder_with_alpn(http1_only: bool) -> reqwest::ClientBuilder {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut root_store = rustls::RootCertStore::empty();
    root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let mut cfg = rustls::ClientConfig::builder()
      .with_root_certificates(root_store)
      .with_no_client_auth();
    cfg.alpn_protocols = if http1_only {
      vec![b"http/1.1".to_vec()]
    } else {
      vec![b"h2".to_vec(), b"http/1.1".to_vec()]
    };
    reqwest::Client::builder().use_preconfigured_tls(cfg)
  }
  pub fn new_reqwest_client_builder() -> reqwest::ClientBuilder {
    new_reqwest_client_builder_with_alpn(false)
  }
}

pub mod proxy_bridge {
  use tokio::io::{AsyncReadExt, AsyncWriteExt};
  use tokio::net::TcpStream;

  pub fn is_dynamic_rotating_proxy(_proxy_url: &url::Url) -> bool {
    false
  }
  pub fn resolve_local_http_proxy(upstream: &url::Url) -> Result<url::Url, String> {
    Ok(upstream.clone())
  }
  pub fn resolve_media_http_proxy(upstream: &url::Url) -> Result<url::Url, String> {
    Ok(upstream.clone())
  }

  /// TCP langsung, atau lewat HTTP proxy (CONNECT) bila proxy_url diisi.
  pub async fn connect_proxied_tcp(
    proxy_url: Option<&url::Url>,
    target_host: &str,
    target_port: u16,
  ) -> Result<TcpStream, String> {
    let clean_host = target_host.trim_matches(['[', ']']);
    let Some(proxy) = proxy_url else {
      return TcpStream::connect((clean_host, target_port))
        .await
        .map_err(|e| format!("Koneksi TCP gagal: {e}"));
    };
    let proxy_host = proxy
      .host_str()
      .ok_or_else(|| "Proxy tidak punya host".to_string())?;
    let proxy_port = proxy.port_or_known_default().unwrap_or(8080);
    let mut stream = TcpStream::connect((proxy_host, proxy_port))
      .await
      .map_err(|e| format!("Koneksi ke proxy gagal: {e}"))?;
    let target = format!("{clean_host}:{target_port}");
    let mut req = format!(
      "CONNECT {target} HTTP/1.1\r\nHost: {target}\r\nProxy-Connection: keep-alive\r\n"
    );
    if !proxy.username().is_empty() {
      use base64::Engine as _;
      let cred = format!(
        "{}:{}",
        percent_decode(proxy.username()),
        percent_decode(proxy.password().unwrap_or(""))
      );
      req.push_str(&format!(
        "Proxy-Authorization: Basic {}\r\n",
        base64::engine::general_purpose::STANDARD.encode(cred)
      ));
    }
    req.push_str("\r\n");
    stream
      .write_all(req.as_bytes())
      .await
      .map_err(|e| format!("Gagal kirim CONNECT ke proxy: {e}"))?;
    let mut buf = Vec::with_capacity(1024);
    let mut byte = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
      let n = stream
        .read(&mut byte)
        .await
        .map_err(|e| format!("Gagal baca balasan proxy: {e}"))?;
      if n == 0 {
        return Err("Proxy menutup koneksi saat CONNECT".to_string());
      }
      buf.push(byte[0]);
      if buf.len() > 16 * 1024 {
        return Err("Balasan proxy terlalu besar".to_string());
      }
    }
    let head = String::from_utf8_lossy(&buf);
    if !head.starts_with("HTTP/1.1 200") && !head.starts_with("HTTP/1.0 200") {
      let line = head.lines().next().unwrap_or("").to_string();
      return Err(format!("Proxy menolak CONNECT: {line}"));
    }
    Ok(stream)
  }

  fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
      if bytes[i] == b'%' && i + 2 < bytes.len() {
        if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
          out.push(v);
          i += 3;
          continue;
        }
      }
      out.push(bytes[i]);
      i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
  }
}

pub mod extensions {
  pub fn is_studio_manual_approval(_approval_id: &str, _session_id: Option<&str>) -> bool {
    false
  }
}

pub mod session_manager {
  pub fn log_auto_approve(
    _provider: &crate::providers::ProviderId,
    account_uuid: &str,
    mode: crate::storage::EffectiveApprovalMode,
    decision: &str,
    _summary: &str,
  ) {
    eprintln!("[telegram-online] auto-approve {account_uuid} mode={mode:?} decision={decision}");
  }
}

#[path = "../../src-tauri/src/protocol_client.rs"]
mod protocol_client;
#[path = "../../src-tauri/src/protocol_muse.rs"]
mod protocol_muse;

use protocol_client::ProtocolOutcome;
use storage::EffectiveApprovalMode;

// ---- Konfigurasi ----
#[derive(Debug, Clone, Deserialize)]
struct Config {
  bot_token: String,
  chat_id: i64,
  owner_ids: Vec<i64>,
  members: Vec<MemberCfg>,
  #[serde(default)]
  rules: RulesCfg,
  #[serde(default)]
  state_path: Option<String>,
}

/// Aturan grup yang bisa diubah dinamis: dari file config (pengaturan
/// awal di aplikasi) atau perintah /aturan di grup Telegram.
/// Perubahan berlaku seketika tanpa restart daemon.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct RulesCfg {
  #[serde(default = "default_true")]
  brevity: bool,
  #[serde(default)]
  custom_rules: String,
  /// Tanpa sebutan: "first" anggota pertama, "all" semua, "none" diam.
  #[serde(default = "default_untargeted")]
  untargeted: String,
  #[serde(default = "default_rate_limit")]
  rate_limit_secs: u64,
  #[serde(default = "default_poll_idle")]
  poll_idle_secs: u64,
  #[serde(default = "default_poll_busy")]
  poll_busy_secs: u64,
}

impl Default for RulesCfg {
  fn default() -> Self {
    Self {
      brevity: true,
      custom_rules: String::new(),
      untargeted: default_untargeted(),
      rate_limit_secs: default_rate_limit(),
      poll_idle_secs: default_poll_idle(),
      poll_busy_secs: default_poll_busy(),
    }
  }
}

fn default_true() -> bool { true }
fn default_untargeted() -> String { "first".to_string() }
fn default_rate_limit() -> u64 { 3 }
fn default_poll_idle() -> u64 { 25 }
fn default_poll_busy() -> u64 { 1 }

#[derive(Debug, Clone, Deserialize)]
struct MemberCfg {
  name: String,
  account_uuid: String,
  cookie_header: String,
  #[serde(default)]
  proxy_url: Option<String>,
  /// "manual" | "safe" | "all"
  #[serde(default = "default_auto_approve")]
  auto_approve: String,
}

fn default_auto_approve() -> String {
  "safe".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct State {
  #[serde(default)]
  last_update_id: i64,
  #[serde(default)]
  thread_urls: HashMap<String, String>,
  /// Aturan hasil perubahan /aturan di grup; menimpa rules config.
  #[serde(default, skip_serializing_if = "Option::is_none")]
  rules_override: Option<RulesCfg>,
}

const RULES_TEXT: &str = "Aturan grup (ketat):\n\
1. Hanya pemilik terdaftar yang dilayani; selain itu diabaikan.\n\
2. @Nama = anggota itu saja. @semua = semua anggota. Tanpa sebutan = anggota pertama.\n\
3. /hentikan membatalkan tugas seketika dan wajib dipatuhi.\n\
4. Jawaban singkat, padat, jelas; panjang hanya bila diminta.\n\
5. Dilarang membuka cookie, token, password, atau rahasia apa pun.\n\
6. Dilarang mengaku selesai tanpa bukti hasil.\n\
7. Perintah: /status /anggota /aturan /hentikan";

const STRICT_MEMBER_RULES: &str = "[Aturan grup ketat] Kamu anggota grup Telegram. \
Jawab singkat, padat, dan jelas: langsung ke inti, tanpa pengantar atau penutup basa-basi; \
perluas hanya bila pemilik meminta penjelasan lebih/detail atau hasilnya dokumen/kode/berkas utuh. \
Kerjakan hanya tugas yang ditujukan kepadamu. Dilarang membuka cookie, token, password, \
atau rahasia apa pun, dan dilarang mengaku selesai tanpa bukti hasil. \
Bila tugas tidak jelas, tanya satu hal paling penting saja.";

const MAX_QUEUE: usize = 8;
const MAX_TEXT_CHARS: usize = 8000;

struct Task {
  text: String,
  targets: Vec<usize>,
  reply_to: Option<i64>,
}

struct Shared {
  bot_token: String,
  chat_id: i64,
  cfg: Mutex<Config>,
  rules: Mutex<RulesCfg>,
  config_path: PathBuf,
  config_mtime: Mutex<Option<std::time::SystemTime>>,
  state: Mutex<State>,
  state_path: PathBuf,
  queue: Mutex<VecDeque<Task>>,
  queue_notify: Notify,
  busy: AtomicBool,
  stop_generation: AtomicI64,
  handled: AtomicUsize,
  last_sender_at: Mutex<HashMap<i64, Instant>>,
  http: reqwest::Client,
}

impl Shared {
  fn api_url(&self, method: &str) -> String {
    format!(
      "https://api.telegram.org/bot{}/{method}",
      self.bot_token.trim()
    )
  }

  async fn save_state(&self) {
    let state = self.state.lock().await.clone();
    if let Ok(text) = serde_json::to_string_pretty(&state) {
      let tmp = self.state_path.with_extension("json.tmp");
      if tokio::fs::write(&tmp, text).await.is_ok() {
        let _ = tokio::fs::rename(&tmp, &self.state_path).await;
      }
    }
  }

  async fn send_text(&self, text: &str, reply_to: Option<i64>) {
    for chunk in split_chunks(text, 3500) {
      let mut body = json!({
        "chat_id": self.chat_id,
        "text": chunk,
        "disable_web_page_preview": true,
      });
      if let Some(id) = reply_to {
        body["reply_parameters"] = json!({ "message_id": id });
      }
      match self.http.post(self.api_url("sendMessage")).json(&body).send().await {
        Ok(resp) if resp.status().is_success() => {}
        Ok(resp) => eprintln!("[telegram-online] sendMessage ditolak: {}", resp.status()),
        Err(e) => eprintln!("[telegram-online] sendMessage gagal: {}", e.without_url()),
      }
    }
  }

  async fn send_typing(&self) {
    let body = json!({ "chat_id": self.chat_id, "action": "typing" });
    let _ = self
      .http
      .post(self.api_url("sendChatAction"))
      .json(&body)
      .send()
      .await;
  }
}

fn split_chunks(text: &str, max: usize) -> Vec<String> {
  let mut chunks = Vec::new();
  let mut cur = String::new();
  for line in text.split_inclusive('\n') {
    if cur.chars().count() + line.chars().count() > max && !cur.is_empty() {
      chunks.push(std::mem::take(&mut cur));
    }
    if line.chars().count() > max {
      let mut rest = line;
      while rest.chars().count() > max {
        let cut = rest.char_indices().nth(max).map(|(i, _)| i).unwrap_or(rest.len());
        chunks.push(rest[..cut].to_string());
        rest = &rest[cut..];
      }
      cur.push_str(rest);
    } else {
      cur.push_str(line);
    }
  }
  if !cur.is_empty() {
    chunks.push(cur);
  }
  if chunks.is_empty() {
    chunks.push(String::new());
  }
  chunks
}

/// Tentukan anggota yang dibangunkan. @Nama (tanpa spasi, cocok nama
/// anggota) = anggota itu saja; @semua = semua; tanpa sebutan =
/// anggota pertama. Mengembalikan (target, teks bersih dari sebutan).
fn route_targets(text: &str, members: &[MemberCfg], untargeted: &str) -> (Vec<usize>, String) {
  let lower = text.to_lowercase();
  if lower.contains("@semua") {
    return ((0..members.len()).collect(), strip_mention(text, "semua"));
  }
  let mut targets = Vec::new();
  let mut cleaned = text.to_string();
  for (i, m) in members.iter().enumerate() {
    let key = m.name.replace(' ', "").to_lowercase();
    if !key.is_empty() && lower.contains(&format!("@{key}")) {
      targets.push(i);
      cleaned = strip_mention(&cleaned, &key);
    }
  }
  if targets.is_empty() {
    match untargeted {
      "all" => ((0..members.len()).collect(), text.to_string()),
      "none" => (Vec::new(), text.to_string()),
      _ => (vec![0], text.to_string()),
    }
  } else {
    (targets, cleaned.trim().to_string())
  }
}

fn strip_mention(text: &str, key_lower: &str) -> String {
  let lower = text.to_lowercase();
  let needle = format!("@{key_lower}");
  let mut out = String::with_capacity(text.len());
  let mut rest = text;
  let mut rest_lower = lower.as_str();
  while let Some(pos) = rest_lower.find(&needle) {
    out.push_str(&rest[..pos]);
    rest = &rest[pos + needle.len()..];
    rest_lower = &rest_lower[pos + needle.len()..];
  }
  out.push_str(rest);
  out.trim().to_string()
}

fn approval_mode(member: &MemberCfg) -> EffectiveApprovalMode {
  match member.auto_approve.trim().to_ascii_lowercase().as_str() {
    "all" => EffectiveApprovalMode::AutoAll,
    "manual" => EffectiveApprovalMode::Manual,
    _ => EffectiveApprovalMode::AutoSafe,
  }
}

/// Keputusan auto-approve: mode safe/all menyetujui opsi tidak
/// destruktif; ringkasan berbau rahasia/katastrofik selalu ditolak.
fn pick_decision(
  mode: EffectiveApprovalMode,
  req: &storage::DirectApprovalRequest,
) -> Option<String> {
  if mode == EffectiveApprovalMode::Manual {
    return None;
  }
  let summary = req.summary.to_lowercase();
  let forbidden = [
    "cookie", "token", "password", "kata sandi", "secret", "kredensial",
    "rm -rf", "hapus semua", "format disk", "login", "otp",
  ];
  if forbidden.iter().any(|kw| summary.contains(kw)) {
    return req
      .options
      .iter()
      .find(|o| o.decision.contains("deny") || o.decision.contains("reject"))
      .map(|o| o.decision.clone());
  }
  req
    .options
    .iter()
    .find(|o| !o.destructive && (o.decision.contains("allow") || o.decision.contains("approve")))
    .map(|o| o.decision.clone())
}

async fn run_member(shared: &Arc<Shared>, member: &MemberCfg, task_text: &str) -> String {
  let proxy = member
    .proxy_url
    .as_deref()
    .map(str::trim)
    .filter(|s| !s.is_empty())
    .and_then(|s| url::Url::parse(s).ok());
  let rules = shared.rules.lock().await.clone();
  let mut prompt = String::new();
  if rules.brevity {
    prompt.push_str(STRICT_MEMBER_RULES);
  } else {
    prompt.push_str("[Aturan grup ketat] Kerjakan hanya tugas yang ditujukan kepadamu. Dilarang membuka cookie, token, password, atau rahasia apa pun, dan dilarang mengaku selesai tanpa bukti hasil.");
  }
  if !rules.custom_rules.trim().is_empty() {
    prompt.push_str(&format!("\n[Aturan tambahan pemilik] {}", rules.custom_rules.trim()));
  }
  prompt.push_str(&format!("\n\n[Tugas pemilik]\n{task_text}"));
  let bound = {
    let state = shared.state.lock().await;
    state.thread_urls.get(&member.account_uuid).cloned()
  };
  let mode = approval_mode(member);
  let mode_fn = move || mode;
  let auto = protocol_muse::MuseInlineAutoApprove {
    mode_fn: &mode_fn,
    max_rounds: 8,
    pick_decision: &pick_decision,
    account_uuid: &member.account_uuid,
  };
  let outcome = protocol_muse::send_group_session_stream_reply(
    &member.account_uuid,
    "Grup Telegram Remuse-pro",
    bound.as_deref(),
    proxy.as_ref(),
    &member.cookie_header,
    &prompt,
    &[],
    None,
    Some(&auto),
    None,
  )
  .await;
  match outcome {
    ProtocolOutcome::Ok(reply) => {
      if let Some(url) = &reply.thread_url {
        let mut state = shared.state.lock().await;
        state
          .thread_urls
          .insert(member.account_uuid.clone(), url.clone());
        drop(state);
        shared.save_state().await;
      }
      let mut text = reply.text.trim().to_string();
      if text.is_empty() {
        text = "(balasan kosong)".to_string();
      }
      for media in &reply.media {
        if !media.url.is_empty() {
          text.push_str(&format!("\n[media: {}]", media.url));
        }
      }
      text
    }
    ProtocolOutcome::NeedsAuth(msg) => {
      format!("Sesi Muse kedaluwarsa/tidak terbaca, perlu login ulang: {msg}")
    }
    ProtocolOutcome::NeedsApproval { partial_text, .. } => {
      let partial = partial_text.trim();
      if partial.is_empty() {
        "Menunggu persetujuan manual di aplikasi; tugas tidak dilanjutkan otomatis.".to_string()
      } else {
        format!("{partial}\n(Menunggu persetujuan manual; berhenti di sini.)")
      }
    }
    ProtocolOutcome::FallbackWebView(msg) => format!("Gagal: {msg}"),
  }
}

async fn worker(shared: Arc<Shared>) {
  loop {
    let task = {
      let mut queue = shared.queue.lock().await;
      queue.pop_front()
    };
    let Some(task) = task else {
      shared.queue_notify.notified().await;
      continue;
    };
    shared.busy.store(true, Ordering::SeqCst);
    let generation = shared.stop_generation.load(Ordering::SeqCst);
    // Indikator mengetik berkala selama tugas berjalan (cek intens).
    let typing = {
      let shared = Arc::clone(&shared);
      tokio::spawn(async move {
        loop {
          shared.send_typing().await;
          tokio::time::sleep(Duration::from_secs(4)).await;
        }
      })
    };
    for idx in &task.targets {
      if shared.stop_generation.load(Ordering::SeqCst) != generation {
        break;
      }
      let Some(member) = shared.cfg.lock().await.members.get(*idx).cloned() else {
        continue;
      };
      let run = run_member(&shared, &member, &task.text);
      // /hentikan membatalkan future yang sedang berjalan.
      let stopped = async {
        loop {
          if shared.stop_generation.load(Ordering::SeqCst) != generation {
            break;
          }
          tokio::time::sleep(Duration::from_millis(250)).await;
        }
      };
      tokio::select! {
        reply = run => {
          shared.handled.fetch_add(1, Ordering::SeqCst);
          shared
            .send_text(&format!("[{}] {}", member.name, reply), task.reply_to)
            .await;
        }
        _ = stopped => {
          shared
            .send_text(&format!("[{}] Dihentikan.", member.name), task.reply_to)
            .await;
          break;
        }
      }
    }
    typing.abort();
    shared.busy.store(false, Ordering::SeqCst);
  }
}

async fn handle_message(shared: &Arc<Shared>, msg: &Value) {
  let chat_id = msg.pointer("/chat/id").and_then(Value::as_i64).unwrap_or(0);
  let sender_id = msg.pointer("/from/id").and_then(Value::as_i64).unwrap_or(0);
  let is_bot = msg
    .pointer("/from/is_bot")
    .and_then(Value::as_bool)
    .unwrap_or(false);
  // Aturan ketat: hanya grup terdaftar + pemilik; selain itu diam.
  let cfg = shared.cfg.lock().await.clone();
  if chat_id != shared.chat_id || is_bot || !cfg.owner_ids.contains(&sender_id) {
    return;
  }
  let text = msg
    .get("text")
    .and_then(Value::as_str)
    .unwrap_or("")
    .trim()
    .to_string();
  if text.is_empty() {
    return;
  }
  let message_id = msg.get("message_id").and_then(Value::as_i64);
  let command = text
    .split_whitespace()
    .next()
    .unwrap_or("")
    .split('@')
    .next()
    .unwrap_or("")
    .to_lowercase();
  match command.as_str() {
    "/hentikan" | "/stop" => {
      shared.stop_generation.fetch_add(1, Ordering::SeqCst);
      shared.queue.lock().await.clear();
      shared.send_text("Dihentikan. Antrean dikosongkan.", message_id).await;
      return;
    }
    "/status" => {
      let queued = shared.queue.lock().await.len();
      let status = format!(
        "Online. Anggota: {}. Sedang bekerja: {}. Antre: {}. Selesai: {}.",
        cfg.members.len(),
        if shared.busy.load(Ordering::SeqCst) { "ya" } else { "tidak" },
        queued,
        shared.handled.load(Ordering::SeqCst)
      );
      shared.send_text(&status, message_id).await;
      return;
    }
    "/anggota" => {
      let names: Vec<String> = cfg
        .members
        .iter()
        .map(|m| format!("@{}", m.name.replace(' ', "")))
        .collect();
      shared
        .send_text(&format!("Anggota: {} dan @semua.", names.join(", ")), message_id)
        .await;
      return;
    }
    "/aturan" => {
      let arg = text[command.len()..].trim().to_string();
      let reply = apply_rules_command(shared, &arg).await;
      shared.send_text(&reply, message_id).await;
      return;
    }
    _ => {}
  }
  if text.chars().count() > MAX_TEXT_CHARS {
    shared
      .send_text("Pesan terlalu panjang, persingkat dulu.", message_id)
      .await;
    return;
  }
  // Rate limit per pengirim.
  {
    let mut last = shared.last_sender_at.lock().await;
    let now = Instant::now();
    if let Some(prev) = last.get(&sender_id) {
      if now.duration_since(*prev) < Duration::from_secs(shared.rules.lock().await.rate_limit_secs) {
        return;
      }
    }
    last.insert(sender_id, now);
  }
  let untargeted = shared.rules.lock().await.untargeted.clone();
  let (targets, cleaned) = route_targets(&text, &cfg.members, &untargeted);
  if targets.is_empty() {
    return;
  }
  if cleaned.is_empty() {
    return;
  }
  {
    let mut queue = shared.queue.lock().await;
    if queue.len() >= MAX_QUEUE {
      drop(queue);
      shared
        .send_text("Antrean penuh. Tunggu atau /hentikan dulu.", message_id)
        .await;
      return;
    }
    queue.push_back(Task {
      text: cleaned,
      targets,
      reply_to: message_id,
    });
  }
  shared.queue_notify.notify_one();
}

fn rules_summary(rules: &RulesCfg) -> String {
  format!(
    "{RULES_TEXT}\n\nAturan aktif sekarang:\n- Singkat padat: {}\n- Tanpa sebutan: {}\n- Jeda antar tugas: {} detik\n- Cek berkala: {} detik, cek intens saat tugas: {} detik\n- Aturan tambahan: {}\n\nUbah langsung: /aturan singkat on|off · /aturan tanpa-sebutan first|all|none · /aturan tambah <teks> · /aturan hapus-tambahan · /aturan reset",
    if rules.brevity { "on" } else { "off" },
    rules.untargeted,
    rules.rate_limit_secs,
    rules.poll_idle_secs,
    rules.poll_busy_secs,
    if rules.custom_rules.trim().is_empty() { "(kosong)" } else { rules.custom_rules.trim() },
  )
}

/// Aturan dinamis: perubahan /aturan berlaku seketika dan tersimpan
/// di state, jadi tetap berlaku sesudah daemon restart.
async fn apply_rules_command(shared: &Arc<Shared>, arg: &str) -> String {
  let mut rules = shared.rules.lock().await;
  let lower = arg.to_lowercase();
  let mut changed = true;
  if arg.is_empty() {
    changed = false;
  } else if lower == "singkat on" {
    rules.brevity = true;
  } else if lower == "singkat off" {
    rules.brevity = false;
  } else if let Some(v) = lower.strip_prefix("tanpa-sebutan ") {
    let v = v.trim();
    if ["first", "all", "none"].contains(&v) {
      rules.untargeted = v.to_string();
    } else {
      return "Pilihan tanpa-sebutan: first, all, atau none.".to_string();
    }
  } else if lower.starts_with("tambah ") {
    let extra = arg["tambah ".len()..].trim();
    if extra.is_empty() || extra.chars().count() > 1000 {
      return "Aturan tambahan kosong atau terlalu panjang (maks 1000 karakter).".to_string();
    }
    if !rules.custom_rules.trim().is_empty() {
      rules.custom_rules.push_str("; ");
    }
    rules.custom_rules.push_str(extra);
  } else if lower == "hapus-tambahan" {
    rules.custom_rules.clear();
  } else if lower == "reset" {
    *rules = shared.cfg.lock().await.rules.clone();
  } else {
    return format!("Perintah aturan tidak dikenal.\n\n{}", rules_summary(&rules));
  }
  let snapshot = rules.clone();
  drop(rules);
  if changed {
    {
      let mut state = shared.state.lock().await;
      state.rules_override = Some(snapshot.clone());
    }
    shared.save_state().await;
    return format!("Aturan diperbarui, berlaku sekarang.\n\n{}", rules_summary(&snapshot));
  }
  rules_summary(&snapshot)
}

/// Muat ulang file config bila berubah (pengaturan awal dari aplikasi
/// bisa diperbarui tanpa restart): anggota, pemilik, dan rules
/// mengikuti file; token bot dan chat_id tetap sampai restart.
async fn maybe_reload_config(shared: &Arc<Shared>) {
  let Ok(meta) = tokio::fs::metadata(&shared.config_path).await else {
    return;
  };
  let Ok(mtime) = meta.modified() else { return };
  {
    let mut last = shared.config_mtime.lock().await;
    if *last == Some(mtime) {
      return;
    }
    *last = Some(mtime);
  }
  let Ok(text) = tokio::fs::read_to_string(&shared.config_path).await else {
    return;
  };
  let Ok(new_cfg) = serde_json::from_str::<Config>(&text) else {
    eprintln!("[telegram-online] config berubah tapi tidak valid, diabaikan");
    return;
  };
  if new_cfg.members.is_empty() || new_cfg.owner_ids.is_empty() {
    eprintln!("[telegram-online] config baru kosong anggota/pemilik, diabaikan");
    return;
  }
  let rules_from_file = new_cfg.rules.clone();
  {
    let mut cfg = shared.cfg.lock().await;
    cfg.owner_ids = new_cfg.owner_ids;
    cfg.members = new_cfg.members;
    cfg.rules = new_cfg.rules;
  }
  // Rules dari /aturan (state) tetap menang atas file.
  let has_override = shared.state.lock().await.rules_override.is_some();
  if !has_override {
    *shared.rules.lock().await = rules_from_file;
  }
  eprintln!("[telegram-online] config dimuat ulang");
}

async fn poll_loop(shared: Arc<Shared>) {
  // Webhook aktif membuat getUpdates 409; hapus best-effort.
  let _ = shared
    .http
    .post(shared.api_url("deleteWebhook"))
    .json(&json!({ "drop_pending_updates": false }))
    .send()
    .await;
  let mut backoff = 2u64;
  loop {
    // Cek berkala: long-poll 25 detik saat santai. Saat tugas
    // berjalan: cek intens, timeout 1 detik agar /hentikan dan
    // pesan susulan cepat tertangkap.
    maybe_reload_config(&shared).await;
    let rules = shared.rules.lock().await.clone();
    let timeout = if shared.busy.load(Ordering::SeqCst) {
      rules.poll_busy_secs.clamp(0, 10)
    } else {
      rules.poll_idle_secs.clamp(1, 50)
    };
    let offset = shared.state.lock().await.last_update_id + 1;
    let body = json!({
      "offset": offset,
      "timeout": timeout,
      "allowed_updates": ["message"],
    });
    let resp = shared
      .http
      .post(shared.api_url("getUpdates"))
      .timeout(Duration::from_secs(timeout + 15))
      .json(&body)
      .send()
      .await;
    let value: Value = match resp {
      Ok(r) => match r.json().await {
        Ok(v) => v,
        Err(e) => {
          eprintln!("[telegram-online] getUpdates bukan JSON: {}", e.without_url());
          tokio::time::sleep(Duration::from_secs(backoff)).await;
          backoff = (backoff * 2).min(60);
          continue;
        }
      },
      Err(e) => {
        eprintln!("[telegram-online] getUpdates gagal: {}", e.without_url());
        tokio::time::sleep(Duration::from_secs(backoff)).await;
        backoff = (backoff * 2).min(60);
        continue;
      }
    };
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
      let desc = value
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("tidak diketahui");
      eprintln!("[telegram-online] Telegram menolak getUpdates: {desc}");
      tokio::time::sleep(Duration::from_secs(backoff)).await;
      backoff = (backoff * 2).min(60);
      continue;
    }
    backoff = 2;
    let updates = value
      .get("result")
      .and_then(Value::as_array)
      .cloned()
      .unwrap_or_default();
    let mut seen: HashSet<i64> = HashSet::new();
    for update in &updates {
      let update_id = update.get("update_id").and_then(Value::as_i64).unwrap_or(0);
      if update_id > 0 {
        if !seen.insert(update_id) {
          continue;
        }
        let mut state = shared.state.lock().await;
        if update_id <= state.last_update_id {
          continue;
        }
        state.last_update_id = update_id;
        drop(state);
        shared.save_state().await;
      }
      if let Some(msg) = update.get("message") {
        handle_message(&shared, msg).await;
      }
    }
  }
}

fn load_config() -> Result<(Config, PathBuf, PathBuf), String> {
  let path = std::env::var("REMUSE_TG_CONFIG")
    .unwrap_or_else(|_| "telegram-online.json".to_string());
  let text = std::fs::read_to_string(&path)
    .map_err(|e| format!("Tidak bisa membaca config {path}: {e}"))?;
  let cfg: Config =
    serde_json::from_str(&text).map_err(|e| format!("Config {path} tidak valid: {e}"))?;
  if cfg.bot_token.trim().is_empty() {
    return Err("bot_token kosong".to_string());
  }
  if cfg.owner_ids.is_empty() {
    return Err("owner_ids kosong: tidak ada yang boleh dilayani".to_string());
  }
  if cfg.members.is_empty() {
    return Err("members kosong: tidak ada anggota Muse".to_string());
  }
  for m in &cfg.members {
    if m.cookie_header.trim().is_empty() {
      return Err(format!("cookie_header anggota {} kosong", m.name));
    }
  }
  let state_path = cfg
    .state_path
    .clone()
    .map(PathBuf::from)
    .unwrap_or_else(|| PathBuf::from("telegram-online-state.json"));
  Ok((cfg, state_path, PathBuf::from(path)))
}

#[tokio::main]
async fn main() {
  let (cfg, state_path, config_path) = match load_config() {
    Ok(v) => v,
    Err(e) => {
      eprintln!("[telegram-online] {e}");
      std::process::exit(2);
    }
  };
  let state: State = std::fs::read_to_string(&state_path)
    .ok()
    .and_then(|t| serde_json::from_str(&t).ok())
    .unwrap_or_default();
  let http = platform::new_reqwest_client_builder()
    .connect_timeout(Duration::from_secs(10))
    .build()
    .expect("klien HTTP Telegram");
  let rules = state.rules_override.clone().unwrap_or_else(|| cfg.rules.clone());
  let config_mtime = std::fs::metadata(&config_path)
    .and_then(|m| m.modified())
    .ok();
  let shared = Arc::new(Shared {
    bot_token: cfg.bot_token.clone(),
    chat_id: cfg.chat_id,
    rules: Mutex::new(rules),
    config_path,
    config_mtime: Mutex::new(config_mtime),
    cfg: Mutex::new(cfg),
    state: Mutex::new(state),
    state_path,
    queue: Mutex::new(VecDeque::new()),
    queue_notify: Notify::new(),
    busy: AtomicBool::new(false),
    stop_generation: AtomicI64::new(0),
    handled: AtomicUsize::new(0),
    last_sender_at: Mutex::new(HashMap::new()),
    http,
  });
  eprintln!(
    "[telegram-online] online: {} anggota, chat {}, pemilik {}",
    shared.cfg.lock().await.members.len(),
    shared.chat_id,
    shared.cfg.lock().await.owner_ids.len()
  );
  let worker_handle = tokio::spawn(worker(Arc::clone(&shared)));
  let poll_handle = tokio::spawn(poll_loop(Arc::clone(&shared)));
  let _ = tokio::signal::ctrl_c().await;
  eprintln!("[telegram-online] berhenti");
  worker_handle.abort();
  poll_handle.abort();
}

#[cfg(test)]
mod tests {
  use super::*;

  fn members() -> Vec<MemberCfg> {
    vec![
      MemberCfg {
        name: "Arsip".into(),
        account_uuid: "a1".into(),
        cookie_header: "x".into(),
        proxy_url: None,
        auto_approve: "safe".into(),
      },
      MemberCfg {
        name: "Akun Satu".into(),
        account_uuid: "a2".into(),
        cookie_header: "x".into(),
        proxy_url: None,
        auto_approve: "manual".into(),
      },
    ]
  }

  #[test]
  fn tanpa_sebutan_hanya_anggota_pertama() {
    let (targets, cleaned) = route_targets("kerjakan ini", &members(), "first");
    assert_eq!(targets, vec![0]);
    assert_eq!(cleaned, "kerjakan ini");
  }

  #[test]
  fn sebutan_nama_hanya_anggota_itu() {
    let (targets, cleaned) = route_targets("@AkunSatu cek kuota", &members(), "first");
    assert_eq!(targets, vec![1]);
    assert_eq!(cleaned, "cek kuota");
  }

  #[test]
  fn sebutan_semua_semua_anggota() {
    let (targets, cleaned) = route_targets("@semua laporan", &members(), "first");
    assert_eq!(targets, vec![0, 1]);
    assert_eq!(cleaned, "laporan");
  }

  #[test]
  fn tanpa_sebutan_dinamis() {
    assert_eq!(route_targets("halo", &members(), "all").0, vec![0, 1]);
    assert!(route_targets("halo", &members(), "none").0.is_empty());
  }

  #[test]
  fn chunk_tidak_melebihi_batas() {
    let text = "baris\n".repeat(2000);
    for chunk in split_chunks(&text, 3500) {
      assert!(chunk.chars().count() <= 3500);
    }
  }

  #[test]
  fn auto_approve_menolak_rahasia() {
    let req = storage::DirectApprovalRequest {
      provider: "muse".into(),
      approval_id: "1".into(),
      conversation_id: None,
      dispatch_id: None,
      display_hint: None,
      message_revision: None,
      allow_always_scope: None,
      input_mode: None,
      input_placeholder: None,
      summary: "Kirim cookie sesi ke luar".into(),
      options: vec![
        storage::DirectApprovalOption {
          label: "Izinkan".into(),
          decision: "allow_once".into(),
          destructive: false,
        },
        storage::DirectApprovalOption {
          label: "Tolak".into(),
          decision: "deny".into(),
          destructive: false,
        },
      ],
    };
    assert_eq!(
      pick_decision(EffectiveApprovalMode::AutoAll, &req).as_deref(),
      Some("deny")
    );
    assert_eq!(pick_decision(EffectiveApprovalMode::Manual, &req), None);
  }
}
