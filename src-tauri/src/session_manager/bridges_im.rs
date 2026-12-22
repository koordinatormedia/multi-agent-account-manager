use super::*;

/// Anggota CLI lokal hanya bisa jalan di desktop; di mobile ditolak dengan
/// pesan jelas, sedangkan jalur grup dan akun biasa tetap jalan.
#[cfg(desktop)]
async fn execute_local_cli_bridge_turn(
  ext: &ExternalAgentRecord,
  prompt: &str,
  progress_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
) -> Result<String, String> {
  crate::group_transport::execute_local_cli_turn(ext, prompt, |partial| {
    if let Some(ref tx) = progress_tx {
      let _ = tx.send(partial);
    }
  })
  .await
}

#[cfg(not(desktop))]
async fn execute_local_cli_bridge_turn(
  _ext: &ExternalAgentRecord,
  _prompt: &str,
  _progress_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
) -> Result<String, String> {
  Err(
    "Anggota CLI lokal hanya bisa dijalankan di desktop, bukan di HP. Pilih akun/anggota API atau target grup."
      .to_string(),
  )
}

/// Gabungkan state internal kanal lama ke kanal yang sedang disimpan.
///
/// Chat ID Telegram yang dikosongkan pengguna sengaja TIDAK dipulihkan dari
/// kanal lama: kosong berarti "belajar ulang dari pesan pertama di grup/chat
/// tujuan baru". Cursor update tetap dipertahankan (kecuali token bot
/// diganti) agar update lama dari grup sebelumnya tidak diputar ulang dan
/// mengajarkan Chat ID lama lagi.
fn merge_existing_im_channel_state(
  channel: &mut crate::storage::ImChannelConfig,
  existing: &crate::storage::ImChannelConfig,
) {
  if channel.wechat_updates_buf.is_empty() && !existing.wechat_updates_buf.is_empty() {
    channel.wechat_updates_buf = existing.wechat_updates_buf.clone();
  }
  // Token diganti = bot lain; update_id bot lama tidak berlaku untuk bot
  // baru, jadi cursor diulang dari awal agar pesan tidak terlewat.
  let token_changed = !existing.telegram_bot_token.trim().is_empty()
    && !channel.telegram_bot_token.is_empty()
    && existing.telegram_bot_token.trim() != channel.telegram_bot_token;
  if token_changed {
    channel.telegram_last_update_id = 0;
  } else if channel.telegram_last_update_id == 0 && existing.telegram_last_update_id != 0 {
    channel.telegram_last_update_id = existing.telegram_last_update_id;
  }
}

/// Terapkan cursor Telegram, pembelajaran Chat ID, dan whitelist pemilik
/// dalam satu mutasi konfigurasi yang sama.
///
/// `claim_owner` berisi `(chat_id, sender_id)` pengirim yang mengajarkan
/// Chat ID baru atau pengirim pertama di grup tujuan yang baru dipindah.
/// Pemilik hanya di-whitelist bila chat yang tersimpan memang chat itu
/// (sesudah pembelajaran) dan pengirim memang berhak mengajarkan/mengklaim:
/// whitelist masih kosong (klaim pemilik pertama), pengirim sudah ada di
/// whitelist, mode izinkan-semua aktif, atau ini DM pemilik. Penjaga ini
/// membuat worker lama yang balapan dengan penyimpanan konfigurasi tidak
/// bisa menimpa tujuan baru atau memasukkan orang asing ke whitelist.
///
/// Mengembalikan `(changed, learned_chat_id, owner_whitelisted)`.
fn apply_telegram_cursor_update(
  channel: &mut crate::storage::ImChannelConfig,
  update_id: i64,
  learn_chat_id: Option<&str>,
  claim_owner: Option<(&str, &str)>,
) -> (bool, bool, bool) {
  let mut changed = false;
  let mut learned_chat_id = false;
  let mut owner_whitelisted = false;
  if update_id > channel.telegram_last_update_id {
    channel.telegram_last_update_id = update_id;
    changed = true;
  }
  if channel.kind != crate::storage::ImChannelKind::Telegram {
    return (changed, learned_chat_id, owner_whitelisted);
  }
  if let Some(chat_id) = learn_chat_id.map(str::trim).filter(|c| !c.is_empty()) {
    if channel.telegram_chat_id.trim().is_empty() {
      channel.telegram_chat_id = chat_id.to_string();
      learned_chat_id = true;
      changed = true;
    }
  }
  if let Some((chat_id, sender_id)) = claim_owner {
    let chat_id = chat_id.trim();
    let sender_id = sender_id.trim();
    if !chat_id.is_empty()
      && !sender_id.is_empty()
      && channel.telegram_chat_id.trim() == chat_id
    {
      let already_allowed = channel
        .allowed_senders
        .iter()
        .any(|allowed| allowed.trim() == sender_id);
      let eligible = already_allowed
        || channel.allowed_senders.is_empty()
        || channel.allow_all_senders
        || channel.telegram_chat_id.trim() == sender_id;
      if eligible {
        owner_whitelisted = true;
        if !already_allowed {
          channel.allowed_senders.push(sender_id.to_string());
          changed = true;
        }
      }
    }
  }
  (changed, learned_chat_id, owner_whitelisted)
}

/// Status Muse Talk sesudah Hubungkan/Tes/Sinkron aturan. Tidak pernah
/// memuat token bot.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MuseTalkStatus {
  pub bot_username: Option<String>,
  pub chat_label: Option<String>,
  pub topic_id: Option<i64>,
  pub mailbox_message_id: Option<i64>,
  pub message: String,
  pub snapshot: ManagerSnapshot,
}

pub const MUSE_TALK_TOPIC_NAME: &str = "Muse Talk Data";
pub const MUSE_TALK_MAILBOX_MARKER: &str = "MUSE-TALK-MAILBOX v1";

/// Isi pesan mailbox terpin di topik Muse Talk Data: aturan anggota yang
/// dinamis + daftar anggota, dalam JSON agar tiap Muse bisa membacanya
/// saat mengecek Telegram. Token bot TIDAK pernah masuk mailbox.
fn muse_talk_mailbox_text(channel: &crate::storage::ImChannelConfig) -> String {
  let members: Vec<&str> = channel
    .muse_talk_members
    .iter()
    .map(|m| m.name.trim())
    .filter(|n| !n.is_empty())
    .collect();
  let payload = serde_json::json!({
    "marker": MUSE_TALK_MAILBOX_MARKER,
    "chatId": channel.telegram_chat_id.trim(),
    "topicId": channel.muse_talk_topic_id,
    "members": members,
    "rules": channel.muse_talk_rules.trim(),
    "checkIdleMinutes": 15,
    "checkBusyMinutes": "1-2",
  });
  format!(
    "{MUSE_TALK_MAILBOX_MARKER}\nMailbox data Muse Talk. Aturan dan daftar anggota di bawah ini yang berlaku; chat terbaca tetap di General.\n{}",
    serde_json::to_string_pretty(&payload).unwrap_or_default()
  )
}

/// Teks instruksi siap diberikan ke satu Muse agar Muse-nya sendiri
/// terjadwal langsung mengecek grup Telegram. Token bot sengaja TIDAK
/// ditulis di teks ini: Alam memberikannya lewat jalur aman terpisah.
fn muse_talk_instruction_text(
  channel: &crate::storage::ImChannelConfig,
  member_name: &str,
) -> String {
  let name = {
    let n = member_name.trim();
    if n.is_empty() { "Muse" } else { n }
  };
  let chat_id = channel.telegram_chat_id.trim();
  let chat_line = if chat_id.is_empty() {
    "Chat ID grup: belum terdeteksi di aplikasi — minta Alam mengirim satu pesan di grup Muse Talk lalu menekan Simpan dan Hubungkan di Remuse-pro sampai Chat ID terdeteksi otomatis.".to_string()
  } else {
    format!("Chat ID grup: {chat_id}")
  };
  let topic_line = match channel.muse_talk_topic_id {
    Some(id) => format!(
      "Topik mailbox: \"{MUSE_TALK_TOPIC_NAME}\" (message_thread_id {id}); pesan terpin di topik itu berisi aturan dan daftar anggota terbaru — baca setiap kali mengecek, aturan di mailbox yang berlaku bila berubah."
    ),
    None => format!(
      "Topik mailbox: \"{MUSE_TALK_TOPIC_NAME}\" — dibuat aplikasi saat Alam menekan Hubungkan; pesan terpin di topik itu berisi aturan dan daftar anggota terbaru."
    ),
  };
  format!(
    "Kamu adalah anggota Muse Talk bernama \"{name}\".\n\
     Token bot Telegram diberikan Alam lewat jalur aman terpisah (token yang sama untuk semua anggota Muse Talk). Simpan token itu di penyimpanan amanmu; jangan pernah menampilkannya di chat, log, atau pesan Telegram.\n\
     {chat_line}\n\
     {topic_line}\n\
     Chat terbaca tetap di General (tanpa message_thread_id); topik Muse Talk Data hanya untuk mailbox data.\n\
     \n\
     Jadwal cek (kamu sendiri yang terjadwal, tanpa aplikasi Remuse-pro dibuka, tanpa server perantara):\n\
     - Santai: cek Telegram berkala ±15 menit sekali (getUpdates dengan offset terakhir yang kamu simpan; jangan memutar ulang update lama).\n\
     - Ada tugas untukmu: cek intens tiap 1–2 menit sampai tugas selesai dan dilaporkan, lalu kembali ke cek santai 15 menit.\n\
     - Balas di General dengan awalan [{name}] agar anggota lain bisa dibedakan.\n\
     \n\
     Aturan ketat anggota:\n\
     {rules}\n\
     \n\
     Lampiran: file/gambar yang dikirim Alam di grup adalah berkas asli untukmu; hasil kerjamu kirim kembali sebagai berkas/pesan di General. Jangan mengaku selesai tanpa bukti hasil.",
    rules = channel.muse_talk_rules.trim()
  )
}

/// Bersihkan daftar anggota Muse Talk: nama tidak kosong, maks 40
/// karakter, tanpa duplikat (tidak peka huruf besar/kecil), maks 20.
fn sanitize_muse_talk_members(
  members: Vec<crate::storage::MuseTalkMember>,
) -> Vec<crate::storage::MuseTalkMember> {
  let mut out: Vec<crate::storage::MuseTalkMember> = Vec::new();
  for m in members {
    let name: String = m.name.trim().chars().take(40).collect();
    if name.is_empty() {
      continue;
    }
    if out.iter().any(|x| x.name.eq_ignore_ascii_case(&name)) {
      continue;
    }
    out.push(crate::storage::MuseTalkMember { name });
    if out.len() >= 20 {
      break;
    }
  }
  out
}

impl SessionManager {
  #[cfg(desktop)]
  pub(crate) async fn list_bridge_accounts(&self) -> Vec<crate::browser_bridge::BridgeAccountItem> {
    let locked = self.inner.lock().await;
    let mut items = Vec::new();
    for acc in &locked.store.accounts {
      if acc.auth_state != AuthState::Authenticated {
        continue;
      }
      if !(acc.provider_id.is_muse()
        || acc.provider_id.is_hark()
        || acc.provider_id.is_cue()
        || acc.provider_id.is_dot()
        || acc.provider_id.is_xiaodou())
      {
        continue;
      }
      let provider_name = resolve_provider(&acc.provider_id)
        .map(|s| s.info.short_name)
        .unwrap_or_else(|| acc.provider_id.as_str().to_string());
      items.push(crate::browser_bridge::BridgeAccountItem {
        provider_id: acc.provider_id.as_str().to_string(),
        provider_name,
        uuid: acc.uuid.clone(),
        alias: acc.alias.clone(),
        is_external: false,
        supports_vision: acc.provider_id.is_muse() || acc.provider_id.is_hark(),
      });
    }
    for ext in &locked.store.external_agents {
      let ak = ext.account_key();
      items.push(crate::browser_bridge::BridgeAccountItem {
        provider_id: ak.provider_id.as_str().to_string(),
        provider_name: "API / CLI".to_string(),
        uuid: ak.uuid,
        alias: ext.name.clone(),
        is_external: true,
        supports_vision: false,
      });
    }
    items
  }

  #[allow(clippy::too_many_arguments)]
  pub(crate) async fn execute_bridge_ai_turn(
    self: &Arc<Self>,
    app: &AppHandle,
    provider_id: &ProviderId,
    raw_uuid: &str,
    prompt: &str,
    attachments: &[crate::protocol_client::DirectUploadAttachment],
    progress_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    cancel_rx: tokio::sync::oneshot::Receiver<()>,
  ) -> Result<String, String> {
    self
      .execute_bridge_ai_turn_with_options(
        app,
        provider_id,
        raw_uuid,
        prompt,
        attachments,
        None,
        progress_tx,
        cancel_rx,
      )
      .await
  }

  #[allow(clippy::too_many_arguments)]
  pub(crate) async fn execute_bridge_ai_turn_with_options(
    self: &Arc<Self>,
    app: &AppHandle,
    provider_id: &ProviderId,
    raw_uuid: &str,
    prompt: &str,
    attachments: &[crate::protocol_client::DirectUploadAttachment],
    muse_side_chat_title: Option<&str>,
    progress_tx: Option<tokio::sync::mpsc::UnboundedSender<String>>,
    mut cancel_rx: tokio::sync::oneshot::Receiver<()>,
  ) -> Result<String, String> {
    let uuid = if provider_id.is_external() {
      let trimmed = raw_uuid.trim();
      if trimmed.is_empty() {
        return Err("无效的外部成员 ID".to_string());
      }
      trimmed.to_string()
    } else {
      normalize_uuid(raw_uuid).ok_or_else(|| "无效的账号 UUID".to_string())?
    };
    let key = AccountKey {
      provider_id: provider_id.clone(),
      uuid: uuid.clone(),
    };

    let (proxy_url, timezone, external_agent, active_cue_agent, dot_profile_dir) = {
      let locked = self.inner.lock().await;
      if provider_id.is_external() {
        let ext = locked
          .store
          .external_agents
          .iter()
          .find(|e| e.account_key() == key)
          .ok_or_else(|| "未找到对应的 API / CLI 成员配置".to_string())?
          .clone();
        (None, None, Some(ext), None, locked.app_data_dir.clone())
      } else {
        let spec =
          resolve_provider(provider_id).ok_or_else(|| "未找到对应的服务配置".to_string())?;
        let acc = locked
          .store
          .accounts
          .iter()
          .find(|a| a.provider_id == key.provider_id && a.uuid == key.uuid)
          .ok_or_else(|| format!("未找到对应的 {} 账号", spec.info.short_name))?
          .clone();
        if acc.auth_state != AuthState::Authenticated {
          return Err(format!("请先完成该 {} 账号的登录授权", spec.info.short_name));
        }
        let proxy_url = Self::resolve_account_effective_proxy(&locked.store, &acc)?;
        let timezone = acc.timezone.clone().or_else(|| {
          acc.proxy_pool_id.as_deref().and_then(|pid| {
            locked
              .store
              .proxy_pools
              .iter()
              .find(|p| p.id == pid)
              .and_then(|p| p.timezone.clone())
          })
        });
        let cue_prof = if key.provider_id.is_cue() {
          acc
            .active_cue_agent_uid
            .as_deref()
            .and_then(|aid| acc.cue_agents.iter().find(|p| p.agent_uid == aid))
            .or_else(|| acc.cue_agents.first())
            .cloned()
        } else {
          None
        };
        let dot_dir = locked.app_data_dir.join("profiles").join(&key.uuid);
        (proxy_url, timezone, None, cue_prof, dot_dir)
      }
    };

    if let Some(ext) = external_agent {
      let res = tokio::select! {
        _ = &mut cancel_rx => Err("__CANCELLED__".to_string()),
        r = async {
          match ext.kind {
            ExternalAgentKind::OpenaiApi => {
              crate::group_transport::execute_openai_api_turn(
                &ext,
                "你是帮助用户分析当前网页并规划下一步操作的助手，请直接清晰回复。",
                prompt,
                |partial| {
                  if let Some(ref tx) = progress_tx {
                    let _ = tx.send(partial);
                  }
                },
              )
              .await
            }
            ExternalAgentKind::LocalCli => {
              execute_local_cli_bridge_turn(&ext, prompt, progress_tx.clone()).await
            }
          }
        } => r,
      };
      return res;
    }

    let cookie_header = self
      .read_protocol_cookie_header_for_key(app, &key)
      .await
      .unwrap_or_default();
    let has_dot_auth = key.provider_id.is_dot()
      && (crate::protocol_dot::has_oauth_credentials(&dot_profile_dir)
        || crate::protocol_dot::has_dot_auth_cookie(&cookie_header));
    let missing_auth = if key.provider_id.is_dot() {
      !has_dot_auth
    } else {
      cookie_header.trim().is_empty()
        || (key.provider_id.is_cue() && crate::protocol_cue::extract_cue_token(&cookie_header).is_none())
        || (key.provider_id.is_xiaodou()
          && crate::protocol_xiaodou::extract_xiaodou_session(&cookie_header).is_none())
        || (key.provider_id.is_gemini()
          && !crate::protocol_gemini::has_gemini_auth_cookie(&cookie_header))
    };
    if missing_auth {
      return Err("该账号登录态缺失或已过期，请先在叠号中重新登录".to_string());
    }

    let outcome = tokio::select! {
      _ = &mut cancel_rx => return Err("__CANCELLED__".to_string()),
      out = async {
        let _channel_guard = self.acquire_account_protocol_channel(&key).await;
        let initial = if key.provider_id.is_hark() {
          crate::protocol_hark::send_and_poll_reply(
            proxy_url.as_ref(),
            &cookie_header,
            timezone.as_deref(),
            prompt,
            attachments,
            None,
            progress_tx.clone(),
            None,
          )
          .await
        } else if key.provider_id.is_muse() {
          if let Some(side_title) = muse_side_chat_title.map(str::trim).filter(|s| !s.is_empty()) {
            self
              .send_muse_side_chat_with_tracking(
                &key,
                side_title,
                proxy_url.as_ref(),
                &cookie_header,
                prompt,
                attachments,
                progress_tx.clone(),
                None,
              )
              .await
          } else {
            self
              .send_muse_protocol_with_tracking(
                &key,
                proxy_url.as_ref(),
                &cookie_header,
                prompt,
                attachments,
                progress_tx.clone(),
                None,
              )
              .await
          }
        } else if key.provider_id.is_xiaodou() {
          crate::protocol_xiaodou::send_and_stream_reply(
            proxy_url.as_ref(),
            &cookie_header,
            prompt,
            true,
            progress_tx.clone(),
            None,
          )
          .await
        } else if key.provider_id.is_gemini() {
          crate::protocol_gemini::send_and_stream_reply(
            &dot_profile_dir,
            &key.uuid,
            proxy_url.as_ref(),
            &cookie_header,
            prompt,
            attachments,
            None,
            progress_tx.clone(),
          )
          .await
        } else if key.provider_id.is_dot() {
          crate::protocol_dot::send_and_stream_reply_with_profile(
            &dot_profile_dir,
            proxy_url.as_ref(),
            &cookie_header,
            prompt,
            None,
            progress_tx.clone(),
          )
          .await
        } else {
          let _cue_guard = self.acquire_cue_ws_turn(&key.uuid).await;
          let cue_prompt = active_cue_agent
            .as_ref()
            .and_then(|prof| Self::format_cue_role_prompt(prof, prompt))
            .unwrap_or_else(|| prompt.to_string());
          crate::protocol_cue::send_and_stream_reply(
            proxy_url.as_ref(),
            &cookie_header,
            timezone.as_deref(),
            &cue_prompt,
            None,
            progress_tx.clone(),
          )
          .await
        };
        auto_resolve_protocol_approvals(
          &key.provider_id,
          proxy_url.as_ref(),
          &cookie_header,
          None,
          self,
          &key,
          true,
          initial,
          progress_tx,
        )
        .await
      } => out,
    };

    match outcome {
      crate::protocol_client::ProtocolOutcome::Ok(reply) => Ok(reply.text),
      crate::protocol_client::ProtocolOutcome::NeedsAuth(msg) => {
        self.invalidate_windows_protocol_cookie_cache(&base_account_key(&key));
        Err(msg)
      }
      crate::protocol_client::ProtocolOutcome::FallbackWebView(msg) => Err(msg),
      crate::protocol_client::ProtocolOutcome::NeedsApproval { approval, .. } => {
        Err(format!("服务端需要高危操作确认：{}", approval.summary))
      }
    }
  }

  #[cfg(desktop)]
  pub async fn get_browser_bridge_status(&self) -> crate::storage::BrowserBridgeStatus {
    self.browser_bridge.status()
  }

  #[cfg(desktop)]
  pub async fn update_browser_bridge_config(
    self: &Arc<Self>,
    app: &AppHandle,
    enabled: bool,
    port: u16,
    max_agent_steps: u8,
    require_approval_for_sensitive: bool,
    regenerate_token: bool,
  ) -> Result<(ManagerSnapshot, crate::storage::BrowserBridgeStatus), String> {
    if port < 1024 {
      return Err("端口号须在 1024 ~ 65535 之间".to_string());
    }
    let clamped_steps = max_agent_steps.clamp(1, 30);
    let (next_cfg, snap) = {
      let mut locked = self.inner.lock().await;
      let mut cfg = locked.store.settings.browser_bridge.clone();
      cfg.enabled = enabled;
      cfg.port = port;
      cfg.max_agent_steps = clamped_steps;
      cfg.require_approval_for_sensitive = require_approval_for_sensitive;
      if regenerate_token || (enabled && cfg.token.trim().is_empty()) {
        cfg.token = crate::browser_bridge::generate_bridge_token();
      }
      locked.store.settings.browser_bridge = cfg.clone();
      locked.persist_metadata()?;
      self.mark_store_dirty();
      let snap = Self::snapshot_from_locked(&locked);
      (cfg, snap)
    };

    self.emit_snapshot(app, &snap);
    self
      .browser_bridge
      .sync_with_config(Arc::clone(self), app.clone(), next_cfg)
      .await;
    let status = self.browser_bridge.status();
    Ok((snap, status))
  }

  #[cfg(desktop)]
  pub async fn open_browser_extension_dir(&self) -> Result<String, String> {
    let app_data_dir = {
      let locked = self.inner.lock().await;
      locked.app_data_dir.clone()
    };
    let dir = crate::browser_bridge::export_bundled_extension(&app_data_dir)?;
    #[cfg(target_os = "macos")]
    {
      if std::process::Command::new("open")
        .arg("-R")
        .arg(&dir)
        .spawn()
        .is_err()
      {
        open::that_detached(&dir).map_err(|e| format!("打开扩展目录失败: {e}"))?;
      }
    }
    #[cfg(target_os = "windows")]
    {
      if std::process::Command::new("explorer")
        .arg(format!("/select,{}", dir.display()))
        .spawn()
        .is_err()
      {
        open::that_detached(&dir).map_err(|e| format!("打开扩展目录失败: {e}"))?;
      }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
      open::that_detached(&dir).map_err(|e| format!("打开扩展目录失败: {e}"))?;
    }
    Ok(dir.to_string_lossy().to_string())
  }

  pub async fn get_im_channel_statuses(&self) -> Vec<crate::storage::ImChannelRuntimeStatus> {
    let configs = {
      let locked = self.inner.lock().await;
      locked.store.settings.im_channels.clone()
    };
    self.im_channels.statuses(&configs)
  }

  /// Saluran Telegram tersimpan untuk Muse Talk: yang aktif diutamakan,
  /// bila tidak ada yang aktif pakai saluran Telegram pertama. Token dan
  /// Chat ID memakai saluran yang sama — tidak ada pengaturan ganda.
  async fn muse_talk_channel(&self) -> Result<crate::storage::ImChannelConfig, String> {
    let locked = self.inner.lock().await;
    let channels: Vec<crate::storage::ImChannelConfig> = locked
      .store
      .settings
      .im_channels
      .iter()
      .filter(|c| c.kind == crate::storage::ImChannelKind::Telegram)
      .cloned()
      .collect();
    channels
      .iter()
      .find(|c| c.enabled)
      .or_else(|| channels.first())
      .cloned()
      .ok_or_else(|| {
        "Belum ada saluran Telegram yang tersimpan. Ikuti panduan Muse Talk: buat bot di @BotFather, tempel tokennya di form saluran Telegram di atas, lalu Simpan dan Hubungkan."
          .to_string()
      })
  }

  fn muse_talk_http_client() -> Result<reqwest::Client, String> {
    // WAJIB builder TLS aplikasi (preconfigured webpki-roots + ring),
    // sama seperti semua jalur Telegram lain. builder reqwest
    // polos memakai rustls-platform-verifier, yang di Android panic
    // ("Expect rustls-platform-verifier to be initialized") karena
    // aplikasi tidak pernah menginisialisasinya — aplikasi langsung
    // keluar saat Simpan/Tes pesan diklik (v1.0.11).
    crate::platform::new_reqwest_client_builder()
      .timeout(std::time::Duration::from_secs(20))
      .build()
      .map_err(|_| "Gagal menyiapkan koneksi ke Telegram. Coba lagi.".to_string())
  }

  /// Simpan kembali field Muse Talk (topik/mailbox) ke saluran tersimpan
  /// dan kembalikan snapshot terbaru untuk UI.
  async fn muse_talk_persist_ids(
    &self,
    app: &AppHandle,
    channel_id: &str,
    topic_id: Option<i64>,
    mailbox_message_id: Option<i64>,
  ) -> Result<ManagerSnapshot, String> {
    let snap = {
      let mut locked = self.inner.lock().await;
      if let Some(ch) = locked
        .store
        .settings
        .im_channels
        .iter_mut()
        .find(|c| c.id == channel_id)
      {
        ch.muse_talk_topic_id = topic_id;
        ch.muse_talk_mailbox_message_id = mailbox_message_id;
        ch.muse_talk_enabled = true;
      }
      locked.persist_metadata()?;
      self.mark_store_dirty();
      Self::snapshot_from_locked(&locked)
    };
    self.emit_snapshot(app, &snap);
    Ok(snap)
  }

  /// Hubungkan Muse Talk: verifikasi token bot (getMe), pastikan grup
  /// Topics aktif dan bot admin (Pin Messages + Manage Topics), buat
  /// topik "Muse Talk Data" bila belum ada, kirim/perbarui pesan mailbox
  /// terpin berisi aturan + anggota. Chat ID kosong = menunggu deteksi
  /// otomatis dari pesan pertama di grup (saluran harus aktif).
  pub async fn muse_talk_connect(
    &self,
    app: &AppHandle,
  ) -> Result<MuseTalkStatus, String> {
    let channel = self.muse_talk_channel().await?;
    let bot_token = channel.telegram_bot_token.trim().to_string();
    if bot_token.is_empty() {
      return Err(
        "Token bot Telegram masih kosong. Buat bot lewat @BotFather (/newbot), tempel tokennya di form saluran Telegram di atas, lalu Simpan dan Hubungkan."
          .to_string(),
      );
    }
    let client = Self::muse_talk_http_client()?;
    let me = crate::im_channel::telegram_bot_api(
      &client,
      &bot_token,
      "getMe",
      serde_json::json!({}),
    )
    .await
    .map_err(|e| format!("Token bot tidak terverifikasi: {e}"))?;
    let bot_username = me
      .get("username")
      .and_then(|v| v.as_str())
      .map(|u| format!("@{}", u.trim_start_matches('@')));
    let bot_id = me.get("id").and_then(|v| v.as_i64());

    let chat_id = channel.telegram_chat_id.trim().to_string();
    if chat_id.is_empty() {
      let snap = {
        let locked = self.inner.lock().await;
        Self::snapshot_from_locked(&locked)
      };
      return Ok(MuseTalkStatus {
        bot_username,
        chat_label: None,
        topic_id: channel.muse_talk_topic_id,
        mailbox_message_id: channel.muse_talk_mailbox_message_id,
        message: "Token bot terverifikasi. Chat ID grup belum terdeteksi: aktifkan saluran Telegram ini, masukkan bot ke grup Muse Talk sebagai admin, kirim satu pesan apa saja di grup itu, lalu tekan Simpan dan Hubungkan lagi — Chat ID terdeteksi otomatis dari pesan itu.".to_string(),
        snapshot: snap,
      });
    }

    let chat = crate::im_channel::telegram_bot_api(
      &client,
      &bot_token,
      "getChat",
      serde_json::json!({ "chat_id": crate::im_channel::telegram_chat_id_json(&chat_id) }),
    )
    .await
    .map_err(|e| {
      format!("Grup Telegram tidak terbaca: {e}. Pastikan bot sudah dimasukkan ke grup Muse Talk.")
    })?;
    let chat_title = chat
      .get("title")
      .and_then(|v| v.as_str())
      .map(str::trim)
      .filter(|t| !t.is_empty())
      .unwrap_or("grup Telegram")
      .to_string();
    let is_forum = chat
      .get("is_forum")
      .and_then(|v| v.as_bool())
      .unwrap_or(false);
    if !is_forum {
      return Err(format!(
        "Grup \"{chat_title}\" belum mengaktifkan Topics. Di Telegram buka Edit grup > Topics, aktifkan, lalu tekan Hubungkan lagi."
      ));
    }

    // Bot harus admin dengan Pin Messages + Manage Topics.
    if let Some(bot_id) = bot_id {
      let member = crate::im_channel::telegram_bot_api(
        &client,
        &bot_token,
        "getChatMember",
        serde_json::json!({
          "chat_id": crate::im_channel::telegram_chat_id_json(&chat_id),
          "user_id": bot_id,
        }),
      )
      .await
      .map_err(|e| format!("Status admin bot tidak terbaca: {e}"))?;
      let status = member
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("");
      let can_pin = member
        .get("can_pin_messages")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
      let can_topics = member
        .get("can_manage_topics")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
      if status != "administrator" && status != "creator" {
        return Err(format!(
          "Bot belum jadi admin di grup \"{chat_title}\". Jadikan bot admin dengan izin Pin Messages dan Manage Topics menyala, lalu tekan Hubungkan lagi."
        ));
      }
      if status == "administrator" && (!can_pin || !can_topics) {
        return Err(format!(
          "Izin admin bot di grup \"{chat_title}\" belum lengkap: Pin Messages {} dan Manage Topics {} harus menyala. Perbaiki izin admin bot, lalu tekan Hubungkan lagi.",
          if can_pin { "sudah" } else { "belum" },
          if can_topics { "sudah" } else { "belum" },
        ));
      }
    }

    // Topik mailbox: pakai yang tersimpan, buat baru bila belum ada.
    let mut topic_id = channel.muse_talk_topic_id;
    if topic_id.is_none() {
      let topic = crate::im_channel::telegram_bot_api(
        &client,
        &bot_token,
        "createForumTopic",
        serde_json::json!({
          "chat_id": crate::im_channel::telegram_chat_id_json(&chat_id),
          "name": MUSE_TALK_TOPIC_NAME,
        }),
      )
      .await
      .map_err(|e| format!("Gagal membuat topik {MUSE_TALK_TOPIC_NAME}: {e}"))?;
      topic_id = topic.get("message_thread_id").and_then(|v| v.as_i64());
      if topic_id.is_none() {
        return Err(
          "Telegram tidak mengembalikan ID topik Muse Talk Data. Coba Hubungkan lagi."
            .to_string(),
        );
      }
    }

    // Mailbox terpin: perbarui pesan lama bila ada, kirim baru bila belum.
    let mut updated = channel.clone();
    updated.muse_talk_topic_id = topic_id;
    let mailbox_text = muse_talk_mailbox_text(&updated);
    if mailbox_text.chars().count() > 4000 {
      return Err(
        "Aturan Muse Talk terlalu panjang untuk satu pesan mailbox Telegram (maks ±4000 karakter termasuk daftar anggota). Pendekkan aturan, lalu coba lagi."
          .to_string(),
      );
    }
    let mut mailbox_message_id = channel.muse_talk_mailbox_message_id;
    let mut mailbox_done = false;
    if let Some(mid) = mailbox_message_id {
      let edited = crate::im_channel::telegram_bot_api(
        &client,
        &bot_token,
        "editMessageText",
        serde_json::json!({
          "chat_id": crate::im_channel::telegram_chat_id_json(&chat_id),
          "message_id": mid,
          "text": mailbox_text,
        }),
      )
      .await;
      match edited {
        Ok(_) => mailbox_done = true,
        Err(e) if e.contains("message is not modified") => mailbox_done = true,
        Err(_) => mailbox_message_id = None,
      }
    }
    if !mailbox_done {
      let sent = crate::im_channel::telegram_bot_api(
        &client,
        &bot_token,
        "sendMessage",
        serde_json::json!({
          "chat_id": crate::im_channel::telegram_chat_id_json(&chat_id),
          "message_thread_id": topic_id,
          "text": mailbox_text,
        }),
      )
      .await
      .map_err(|e| format!("Gagal mengirim mailbox ke topik {MUSE_TALK_TOPIC_NAME}: {e}"))?;
      mailbox_message_id = sent.get("message_id").and_then(|v| v.as_i64());
      if let Some(mid) = mailbox_message_id {
        crate::im_channel::telegram_bot_api(
          &client,
          &bot_token,
          "pinChatMessage",
          serde_json::json!({
            "chat_id": crate::im_channel::telegram_chat_id_json(&chat_id),
            "message_id": mid,
            "disable_notification": true,
          }),
        )
        .await
        .map_err(|e| {
          format!(
            "Mailbox terkirim ke topik {MUSE_TALK_TOPIC_NAME} tetapi gagal dipin: {e}. Pastikan izin Pin Messages bot menyala."
          )
        })?;
      }
    }

    let snapshot = self
      .muse_talk_persist_ids(app, &channel.id, topic_id, mailbox_message_id)
      .await?;
    Ok(MuseTalkStatus {
      bot_username,
      chat_label: Some(chat_title.clone()),
      topic_id,
      mailbox_message_id,
      message: format!(
        "Muse Talk terhubung ke grup \"{chat_title}\": topik {MUSE_TALK_TOPIC_NAME} siap dan mailbox aturan+anggota terpin di sana. Chat terbaca tetap di General. Beri tiap Muse token bot yang sama lewat jalur aman beserta teks instruksi dari tombol Salin instruksi, lalu kirim pesan tes di grup dan tunggu balasannya."
      ),
      snapshot,
    })
  }

  /// Kirim pesan tes Muse Talk ke General grup Telegram tersimpan.
  pub async fn muse_talk_test(&self, app: &AppHandle) -> Result<MuseTalkStatus, String> {
    let channel = self.muse_talk_channel().await?;
    let bot_token = channel.telegram_bot_token.trim().to_string();
    if bot_token.is_empty() {
      return Err("Token bot Telegram masih kosong. Isi token dari @BotFather di form saluran Telegram, simpan, lalu tes lagi.".to_string());
    }
    let chat_id = channel.telegram_chat_id.trim().to_string();
    if chat_id.is_empty() {
      return Err("Chat ID grup belum terdeteksi. Kirim satu pesan di grup Muse Talk, lalu Simpan dan Hubungkan sampai Chat ID terdeteksi otomatis.".to_string());
    }
    let client = Self::muse_talk_http_client()?;
    crate::im_channel::telegram_bot_api(
      &client,
      &bot_token,
      "sendMessage",
      serde_json::json!({
        "chat_id": crate::im_channel::telegram_chat_id_json(&chat_id),
        "text": "Tes Muse Talk dari Remuse-pro. Anggota Muse yang terjadwal mengecek grup ini akan membalas pesan tugas di General.",
      }),
    )
    .await
    .map_err(|e| format!("Pesan tes gagal terkirim: {e}"))?;
    let snap = {
      let locked = self.inner.lock().await;
      Self::snapshot_from_locked(&locked)
    };
    let _ = app;
    Ok(MuseTalkStatus {
      bot_username: None,
      chat_label: None,
      topic_id: channel.muse_talk_topic_id,
      mailbox_message_id: channel.muse_talk_mailbox_message_id,
      message: "Pesan tes terkirim ke General grup Muse Talk. Kirim pesan tugas di grup dan tunggu balasan Muse yang terjadwal mengeceknya.".to_string(),
      snapshot: snap,
    })
  }

  /// Sinkronkan aturan+anggota terbaru ke mailbox terpin (edit pesan yang
  /// sama; bila pesan lama hilang, Hubungkan membuat yang baru).
  pub async fn muse_talk_sync_rules(
    &self,
    app: &AppHandle,
  ) -> Result<MuseTalkStatus, String> {
    let channel = self.muse_talk_channel().await?;
    if channel.muse_talk_topic_id.is_none() || channel.muse_talk_mailbox_message_id.is_none() {
      return self.muse_talk_connect(app).await;
    }
    let bot_token = channel.telegram_bot_token.trim().to_string();
    if bot_token.is_empty() {
      return Err("Token bot Telegram masih kosong, aturan belum bisa disinkronkan.".to_string());
    }
    let mailbox_text = muse_talk_mailbox_text(&channel);
    if mailbox_text.chars().count() > 4000 {
      return Err(
        "Aturan Muse Talk terlalu panjang untuk satu pesan mailbox Telegram (maks ±4000 karakter termasuk daftar anggota). Pendekkan aturan, lalu coba lagi."
          .to_string(),
      );
    }
    let client = Self::muse_talk_http_client()?;
    let edited = crate::im_channel::telegram_bot_api(
      &client,
      &bot_token,
      "editMessageText",
      serde_json::json!({
        "chat_id": crate::im_channel::telegram_chat_id_json(channel.telegram_chat_id.trim()),
        "message_id": channel.muse_talk_mailbox_message_id,
        "text": mailbox_text,
      }),
    )
    .await;
    match edited {
      Ok(_) => {}
      Err(e) if e.contains("message is not modified") => {}
      Err(_) => {
        // Pesan mailbox lama hilang/tidak bisa diedit: buat ulang lewat
        // jalur Hubungkan (topik tetap, pesan baru terpin).
        let mut cleared = channel.clone();
        cleared.muse_talk_mailbox_message_id = None;
        {
          let mut locked = self.inner.lock().await;
          if let Some(ch) = locked
            .store
            .settings
            .im_channels
            .iter_mut()
            .find(|c| c.id == cleared.id)
          {
            ch.muse_talk_mailbox_message_id = None;
          }
          locked.persist_metadata()?;
          self.mark_store_dirty();
        }
        return self.muse_talk_connect(app).await;
      }
    }
    let snap = {
      let locked = self.inner.lock().await;
      Self::snapshot_from_locked(&locked)
    };
    Ok(MuseTalkStatus {
      bot_username: None,
      chat_label: None,
      topic_id: channel.muse_talk_topic_id,
      mailbox_message_id: channel.muse_talk_mailbox_message_id,
      message: "Aturan dan daftar anggota Muse Talk tersinkron ke mailbox terpin di topik Muse Talk Data. Tiap Muse membaca aturan terbaru itu saat mengecek Telegram.".to_string(),
      snapshot: snap,
    })
  }

  /// Teks instruksi untuk satu anggota Muse (tanpa token bot).
  pub async fn muse_talk_instruction(&self, member_name: &str) -> Result<String, String> {
    let channel = self.muse_talk_channel().await?;
    Ok(muse_talk_instruction_text(&channel, member_name))
  }

  pub(crate) async fn get_im_channel_config(
    &self,
    channel_id: &str,
  ) -> Option<crate::storage::ImChannelConfig> {
    let locked = self.inner.lock().await;
    locked
      .store
      .settings
      .im_channels
      .iter()
      .find(|c| c.id == channel_id)
      .cloned()
  }

  pub(crate) async fn lookup_account_display(&self, key: &AccountKey) -> Option<String> {
    let locked = self.inner.lock().await;
    Self::resolve_member_alias_locked(&locked, key)
  }

  pub(crate) async fn list_im_group_summaries(&self) -> Vec<(String, String, &'static str)> {
    let locked = self.inner.lock().await;
    locked
      .store
      .group_chats
      .iter()
      .map(|g| {
        let mode = match g.workflow_mode {
          GroupWorkflowMode::Parallel => "Paralel",
          GroupWorkflowMode::Review => "Review kolaboratif",
          GroupWorkflowMode::A2aRelay => "Relay AI (A2A)",
          GroupWorkflowMode::Commander => "Komandan",
        };
        (g.id.clone(), g.name.clone(), mode)
      })
      .collect()
  }

  pub(crate) async fn update_im_wechat_cursor(&self, channel_id: &str, updates_buf: &str) {
    let mut locked = self.inner.lock().await;
    if let Some(ch) = locked
      .store
      .settings
      .im_channels
      .iter_mut()
      .find(|c| c.id == channel_id)
    {
      if ch.wechat_updates_buf != updates_buf {
        ch.wechat_updates_buf = updates_buf.to_string();
        locked.persist_or_notify(MessageWrites::Unchanged);
      }
    }
  }

  /// Majukan cursor Telegram dan, bila ada, pelajari Chat ID baru sekaligus
  /// whitelist pemiliknya secara atomik. Mengembalikan
  /// `(learned_chat_id, owner_whitelisted)` agar worker menyelaraskan
  /// salinan konfigurasi lokalnya dengan yang benar-benar tersimpan.
  pub(crate) async fn update_im_telegram_cursor(
    &self,
    channel_id: &str,
    update_id: i64,
    learn_chat_id: Option<&str>,
    claim_owner: Option<(&str, &str)>,
  ) -> (bool, bool) {
    let mut locked = self.inner.lock().await;
    let Some(ch) = locked
      .store
      .settings
      .im_channels
      .iter_mut()
      .find(|c| c.id == channel_id)
    else {
      return (false, false);
    };
    let (changed, learned_chat_id, owner_whitelisted) =
      apply_telegram_cursor_update(ch, update_id, learn_chat_id, claim_owner);
    if changed {
      locked.persist_or_notify(MessageWrites::Unchanged);
    }
    (learned_chat_id, owner_whitelisted)
  }

  /// Cerminkan satu teks grup ke kanal IM yang terikat ke grup itu.
  /// Kegagalan kanal tidak menggagalkan operasi grup pemanggilnya.
  pub(crate) async fn mirror_group_text_to_im(&self, group_id: &str, text: &str) {
    self.mirror_group_media_to_im(group_id, text, &[]).await;
  }

  /// Cerminkan satu pesan grup beserta lampiran medianya ke kanal IM yang
  /// terikat ke grup itu. Telegram menerima berkas aslinya, kanal lain
  /// teks + nama lampiran. Kegagalan kanal tidak menggagalkan operasi
  /// grup pemanggilnya.
  pub(crate) async fn mirror_group_media_to_im(
    &self,
    group_id: &str,
    text: &str,
    media: &[crate::im_channel::MirrorMedia],
  ) {
    let configs = {
      let locked = self.inner.lock().await;
      locked.store.settings.im_channels.clone()
    };
    self
      .im_channels
      .push_to_bound_group_channels(&configs, group_id, text, media)
      .await;
  }

  pub(crate) async fn rebind_im_channel_group(
    &self,
    app: &AppHandle,
    channel_id: &str,
    keyword: &str,
  ) -> Result<(String, String), String> {
    let needle = keyword.trim().to_ascii_lowercase();
    let (gid, gname, snap) = {
      let mut locked = self.inner.lock().await;
      let matched = locked
        .store
        .group_chats
        .iter()
        .find(|g| g.name.eq_ignore_ascii_case(keyword.trim()))
        .or_else(|| {
          locked
            .store
            .group_chats
            .iter()
            .find(|g| g.name.to_ascii_lowercase().contains(&needle))
        })
        .map(|g| (g.id.clone(), g.name.clone()))
        .ok_or_else(|| format!("Tidak ada grup yang mengandung \"{}\"", keyword.trim()))?;
      let ch = locked
        .store
        .settings
        .im_channels
        .iter_mut()
        .find(|c| c.id == channel_id)
        .ok_or_else(|| "Kanal pesan tidak ditemukan".to_string())?;
      ch.target_kind = crate::storage::ImChannelTargetKind::Group;
      ch.target_group_id = Some(matched.0.clone());
      locked.persist_metadata()?;
      self.mark_store_dirty();
      (matched.0, matched.1, Self::snapshot_from_locked(&locked))
    };
    self.emit_snapshot(app, &snap);
    Ok((gid, gname))
  }

  pub(crate) async fn list_im_account_summaries(
    &self,
  ) -> Vec<(AccountKey, String, String, bool)> {
    let locked = self.inner.lock().await;
    let mut out = Vec::new();
    for acc in &locked.store.accounts {
      let pname = resolve_provider(&acc.provider_id)
        .map(|s| s.info.short_name)
        .unwrap_or_else(|| acc.provider_id.as_str().to_string());
      out.push((
        AccountKey {
          provider_id: acc.provider_id.clone(),
          uuid: acc.uuid.clone(),
        },
        pname,
        acc.alias.clone(),
        acc.auth_state == AuthState::Authenticated,
      ));
    }
    for ext in &locked.store.external_agents {
      let pname = match ext.kind {
        ExternalAgentKind::OpenaiApi => "API".to_string(),
        ExternalAgentKind::LocalCli => "CLI".to_string(),
      };
      out.push((ext.account_key(), pname, ext.name.clone(), true));
    }
    out
  }

  pub(crate) async fn rebind_im_channel_account(
    &self,
    app: &AppHandle,
    channel_id: &str,
    keyword: &str,
  ) -> Result<(AccountKey, String), String> {
    let raw_kw = keyword.trim();
    let needle = raw_kw.to_ascii_lowercase();
    if needle.is_empty() {
      return Err("Sebutkan alias akun atau nama platform".to_string());
    }
    let (acc_key, display, snap) = {
      let mut locked = self.inner.lock().await;
      let mut candidates: Vec<(AccountKey, String, bool, bool)> = Vec::new();
      for acc in &locked.store.accounts {
        let pname = resolve_provider(&acc.provider_id)
          .map(|s| s.info.short_name)
          .unwrap_or_else(|| acc.provider_id.as_str().to_string());
        let label = format!("{pname} · {}", acc.alias);
        let alias_l = acc.alias.to_ascii_lowercase();
        let pname_l = pname.to_ascii_lowercase();
        let exact = alias_l == needle || label.to_ascii_lowercase() == needle;
        let matched = exact
          || alias_l.contains(&needle)
          || pname_l.contains(&needle)
          || label.to_ascii_lowercase().contains(&needle);
        if matched {
          candidates.push((
            AccountKey {
              provider_id: acc.provider_id.clone(),
              uuid: acc.uuid.clone(),
            },
            label,
            exact,
            acc.auth_state == AuthState::Authenticated,
          ));
        }
      }
      for ext in &locked.store.external_agents {
        let pname = match ext.kind {
          ExternalAgentKind::OpenaiApi => "API",
          ExternalAgentKind::LocalCli => "CLI",
        };
        let label = format!("{pname} · {}", ext.name);
        let name_l = ext.name.to_ascii_lowercase();
        let exact = name_l == needle || label.to_ascii_lowercase() == needle;
        if exact || name_l.contains(&needle) || label.to_ascii_lowercase().contains(&needle) {
          candidates.push((ext.account_key(), label, exact, true));
        }
      }
      candidates.sort_by_key(|c| (!(c.2), !(c.3)));
      let (key, display, _, _) = candidates
        .into_iter()
        .next()
        .ok_or_else(|| format!("Tidak ada akun yang mengandung \"{raw_kw}\""))?;

      let ch = locked
        .store
        .settings
        .im_channels
        .iter_mut()
        .find(|c| c.id == channel_id)
        .ok_or_else(|| "Kanal pesan tidak ditemukan".to_string())?;
      ch.target_kind = crate::storage::ImChannelTargetKind::Direct;
      ch.target_account = Some(key.clone());
      locked.persist_metadata()?;
      self.mark_store_dirty();
      (key, display, Self::snapshot_from_locked(&locked))
    };
    self.emit_snapshot(app, &snap);
    Ok((acc_key, display))
  }

  pub(crate) async fn list_im_group_members(
    &self,
    group_id: &str,
  ) -> Result<(String, GroupWorkflowMode, Vec<(usize, AccountKey, String, String, bool, bool)>), String> {
    let locked = self.inner.lock().await;
    let grp = locked
      .store
      .group_chats
      .iter()
      .find(|g| g.id == group_id)
      .ok_or_else(|| "Grup tujuan tidak ada".to_string())?;
    let mut rows = Vec::with_capacity(grp.members.len());
    for (idx, mk) in grp.members.iter().enumerate() {
      let pname = if mk.provider_id.as_str() == "api" {
        "API".to_string()
      } else if mk.provider_id.as_str() == "cli" {
        "CLI".to_string()
      } else {
        resolve_provider(&mk.provider_id)
          .map(|s| s.info.short_name)
          .unwrap_or_else(|| mk.provider_id.as_str().to_string())
      };
      let alias = Self::resolve_member_alias_locked(&locked, mk)
        .unwrap_or_else(|| mk.uuid.clone());
      let is_cmd = grp.commander.as_ref() == Some(mk);
      let available = if mk.provider_id.is_external() {
        locked
          .store
          .external_agents
          .iter()
          .any(|e| e.account_key() == *mk)
      } else {
        Self::find_group_member_account_locked(&locked, mk)
          .is_some_and(|a| a.auth_state != AuthState::LoggedOut)
      };
      rows.push((idx + 1, mk.clone(), pname, alias, is_cmd, available));
    }
    Ok((grp.name.clone(), grp.workflow_mode, rows))
  }

  pub(crate) async fn set_im_group_workflow(
    &self,
    app: &AppHandle,
    group_id: &str,
    mode: GroupWorkflowMode,
  ) -> Result<(String, &'static str), String> {
    let (gname, hops) = {
      let locked = self.inner.lock().await;
      let grp = locked
        .store
        .group_chats
        .iter()
        .find(|g| g.id == group_id)
        .ok_or_else(|| "Grup tujuan tidak ada".to_string())?;
      (grp.name.clone(), grp.max_relay_hops)
    };
    let snap = self
      .update_group_workflow(group_id.to_string(), mode, hops, None, None, None, None)
      .await?;
    self.emit_snapshot(app, &snap);
    let label = match mode {
      GroupWorkflowMode::Parallel => "Paralel",
      GroupWorkflowMode::Review => "Review kolaboratif",
      GroupWorkflowMode::A2aRelay => "Relay AI (A2A)",
      GroupWorkflowMode::Commander => "Komandan",
    };
    Ok((gname, label))
  }

  pub(crate) async fn set_im_group_commander(
    &self,
    app: &AppHandle,
    group_id: &str,
    selector: &str,
  ) -> Result<(String, String), String> {
    let trimmed = selector.trim();
    if trimmed.is_empty() {
      return Err("Sebutkan nomor atau nama komandan, contoh: `/commander 1`".to_string());
    }
    let (gname, hops, members) = {
      let locked = self.inner.lock().await;
      let grp = locked
        .store
        .group_chats
        .iter()
        .find(|g| g.id == group_id)
        .ok_or_else(|| "Grup tujuan tidak ada".to_string())?;
      let mut list = Vec::with_capacity(grp.members.len());
      for (idx, mk) in grp.members.iter().enumerate() {
        let pname = resolve_provider(&mk.provider_id)
          .map(|s| s.info.short_name)
          .unwrap_or_else(|| mk.provider_id.as_str().to_string());
        let alias = Self::resolve_member_alias_locked(&locked, mk)
          .unwrap_or_else(|| mk.uuid.clone());
        list.push((idx + 1, mk.clone(), pname, alias));
      }
      (grp.name.clone(), grp.max_relay_hops, list)
    };

    let needle = trimmed.to_ascii_lowercase();
    let picked = if let Ok(num) = trimmed.parse::<usize>() {
      members.iter().find(|(n, _, _, _)| *n == num)
    } else {
      members
        .iter()
        .find(|(_, _, _, a)| a.eq_ignore_ascii_case(trimmed))
        .or_else(|| members.iter().find(|(_, _, p, _)| p.eq_ignore_ascii_case(trimmed)))
        .or_else(|| {
          members.iter().find(|(_, _, p, a)| {
            a.to_ascii_lowercase().contains(&needle) || p.to_ascii_lowercase().contains(&needle)
          })
        })
    }
    .ok_or_else(|| format!("Anggota \"{trimmed}\" tidak ada di grup. Kirim `/m` untuk melihat nomor anggota"))?
    .clone();

    let snap = self
      .update_group_workflow(
        group_id.to_string(),
        GroupWorkflowMode::Commander,
        hops,
        Some(picked.1),
        None,
        None,
        None,
      )
      .await?;
    self.emit_snapshot(app, &snap);
    Ok((gname, format!("{} · {}", picked.2, picked.3)))
  }

  #[allow(clippy::too_many_arguments)]
  pub(crate) async fn dispatch_im_inbound_to_group(
    self: &Arc<Self>,
    app: &AppHandle,
    group_id: &str,
    sender_label: &str,
    content: &str,
    target_members: Option<Vec<AccountKey>>,
    reply_mode: crate::storage::ImChannelReplyMode,
    mut cancel_rx: tokio::sync::oneshot::Receiver<()>,
  ) -> Result<String, String> {
    let (_, user_msg_id) = self
      .send_group_message_inner(
        app,
        group_id.to_string(),
        content.to_string(),
        target_members,
        None,
        Some(sender_label.to_string()),
        None,
        None,
        None,
        None,
        None,
        None,
      )
      .await?;

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(180);
    let mut idle_ticks = 0u8;

    loop {
      tokio::select! {
        _ = &mut cancel_rx => return Err("Tugas dibatalkan".to_string()),
        _ = tokio::time::sleep(std::time::Duration::from_millis(400)) => {}
      }

      let (has_active, any_replies, finished_replies, first_err) = {
        let locked = self.inner.lock().await;
        let Some(grp) = locked.store.group_chats.iter().find(|g| g.id == group_id) else {
          return Err("Grup tujuan sudah dihapus".to_string());
        };
        let Some(u_pos) = grp.messages.iter().position(|m| m.id == user_msg_id) else {
          return Err("Pesan grup yang dikirim tidak ditemukan".to_string());
        };
        let tail = &grp.messages[u_pos + 1..];
        let end_idx = tail
          .iter()
          .position(|m| m.role == "user")
          .unwrap_or(tail.len());
        let round_msgs: Vec<&GroupChatMessage> = tail[..end_idx]
          .iter()
          .filter(|m| m.role == "assistant")
          .collect();

        let active = round_msgs.iter().any(|m| {
          matches!(
            m.status,
            GroupReplyStatus::Queued
              | GroupReplyStatus::Sending
              | GroupReplyStatus::Streaming
              | GroupReplyStatus::WaitingApproval
          )
        });
        let done_list: Vec<(String, Option<String>, String)> = round_msgs
          .iter()
          .filter(|m| m.status == GroupReplyStatus::Done && !m.content.trim().is_empty())
          .map(|m| {
            (
              m.sender_name.clone(),
              m.stage_label.clone(),
              m.content.trim().to_string(),
            )
          })
          .collect();
        let err_opt = round_msgs
          .iter()
          .find(|m| matches!(m.status, GroupReplyStatus::Error | GroupReplyStatus::NeedsAuth))
          .and_then(|m| m.error.clone());
        (active, !round_msgs.is_empty(), done_list, err_opt)
      };

      if !has_active && any_replies {
        idle_ticks = idle_ticks.saturating_add(1);
      } else {
        idle_ticks = 0;
      }

      if idle_ticks >= 3 || tokio::time::Instant::now() >= deadline {
        if finished_replies.is_empty() {
          if let Some(err) = first_err {
            return Err(err);
          }
          return Err("Anggota grup belum memberi balasan yang valid".to_string());
        }

        if reply_mode == crate::storage::ImChannelReplyMode::Summary {
          if let Some((speaker, _, text)) = finished_replies.iter().rev().find(|(_, stg, _)| {
            stg
              .as_deref()
              .is_some_and(|s| s.starts_with("指挥汇总") || s == "综合定稿")
          }) {
            return Ok(format!("[{speaker} · ringkasan]\n{text}"));
          }
          if finished_replies.len() == 1 {
            return Ok(finished_replies[0].2.clone());
          }
        } else if finished_replies.len() == 1 {
          return Ok(finished_replies[0].2.clone());
        }

        let formatted = finished_replies
          .into_iter()
          .map(|(speaker, stage, text)| match stage {
            Some(s) if !s.trim().is_empty() => format!("[{speaker} · {s}]\n{text}"),
            _ => format!("[{speaker}]\n{text}"),
          })
          .collect::<Vec<_>>()
          .join("\n\n---\n\n");
        return Ok(formatted);
      }
    }
  }

  pub async fn save_im_channel(
    self: &Arc<Self>,
    app: &AppHandle,
    mut channel: crate::storage::ImChannelConfig,
  ) -> Result<(ManagerSnapshot, Vec<crate::storage::ImChannelRuntimeStatus>), String> {
    channel.name = channel.name.trim().to_string();
    if channel.name.is_empty() {
      channel.name = match channel.kind {
        crate::storage::ImChannelKind::WechatIlink => "WeChat iLink".to_string(),
        crate::storage::ImChannelKind::QqBot => "QQ Bot".to_string(),
        crate::storage::ImChannelKind::Telegram => "Telegram".to_string(),
      };
    }
    if channel.id.trim().is_empty() {
      channel.id = format!("im_{}", Uuid::new_v4().simple());
    } else {
      channel.id = channel.id.trim().to_string();
    }
    if channel.wechat_base_url.trim().is_empty() {
      channel.wechat_base_url = crate::storage::DEFAULT_WECHAT_ILINK_BASE_URL.to_string();
    } else {
      channel.wechat_base_url =
        crate::im_channel::validate_wechat_base_url(&channel.wechat_base_url)?;
    }
    channel.wechat_bot_token = channel.wechat_bot_token.trim().to_string();
    channel.wechat_bot_id = channel.wechat_bot_id.trim().to_string();
    channel.wechat_user_id = channel.wechat_user_id.trim().to_string();
    channel.qq_app_id = channel.qq_app_id.trim().to_string();
    channel.qq_client_secret = channel.qq_client_secret.trim().to_string();
    channel.telegram_bot_token = channel.telegram_bot_token.trim().to_string();
    channel.telegram_chat_id = channel.telegram_chat_id.trim().to_string();
    channel.muse_talk_rules = channel.muse_talk_rules.trim().to_string();
    if channel.muse_talk_rules.is_empty() {
      channel.muse_talk_rules = crate::storage::DEFAULT_MUSE_TALK_RULES.to_string();
    }
    if channel.muse_talk_rules.chars().count() > 3000 {
      return Err(
        "Aturan Muse Talk terlalu panjang (maks 3000 karakter agar muat di mailbox Telegram). Pendekkan aturan, lalu simpan lagi."
          .to_string(),
      );
    }
    channel.muse_talk_members = sanitize_muse_talk_members(channel.muse_talk_members);
    channel.allowed_senders = channel
      .allowed_senders
      .into_iter()
      .map(|s| s.trim().to_string())
      .filter(|s| !s.is_empty())
      .collect();
    if !channel.wechat_user_id.is_empty()
      && !channel.allowed_senders.iter().any(|s| s == &channel.wechat_user_id)
    {
      channel.allowed_senders.push(channel.wechat_user_id.clone());
    }

    if channel.kind == crate::storage::ImChannelKind::Telegram
      && !channel.telegram_chat_id.is_empty()
      && channel.telegram_chat_id.parse::<i64>().is_err()
      && !channel.telegram_chat_id.starts_with('@')
    {
      return Err(
        "Chat ID Telegram harus berupa angka (bisa negatif untuk grup) atau @username kanal"
          .to_string(),
      );
    }
    if channel.enabled {
      match channel.kind {
        crate::storage::ImChannelKind::WechatIlink if channel.wechat_bot_token.is_empty() => {
          return Err(
            "Login dulu lewat QR WeChat iLink sebelum mengaktifkan kanal ini".to_string(),
          );
        }
        crate::storage::ImChannelKind::QqBot
          if channel.qq_app_id.is_empty() || channel.qq_client_secret.is_empty() =>
        {
          return Err(
            "Isi AppID dan AppSecret QQ Bot sebelum mengaktifkan kanal ini".to_string(),
          );
        }
        crate::storage::ImChannelKind::Telegram if channel.telegram_bot_token.is_empty() => {
          return Err(
            "Isi token bot Telegram dari @BotFather sebelum mengaktifkan kanal ini".to_string(),
          );
        }
        _ => {}
      }
    }

    let (all_channels, snap) = {
      let mut locked = self.inner.lock().await;
      let existing = locked
        .store
        .settings
        .im_channels
        .iter()
        .find(|c| c.id == channel.id)
        .cloned();
      if let Some(existing) = existing {
        // Chat ID Telegram kosong dihormati apa adanya (belajar ulang dari
        // grup/chat tujuan baru); lihat merge_existing_im_channel_state.
        merge_existing_im_channel_state(&mut channel, &existing);
        // Topik/mailbox Muse Talk hanya berlaku untuk bot+grup yang sama:
        // token diganti, Chat ID dikosongkan, atau Chat ID berubah berarti
        // topik lama tidak berlaku lagi dan dibuat ulang saat Hubungkan.
        let token_changed = !existing.telegram_bot_token.trim().is_empty()
          && existing.telegram_bot_token.trim() != channel.telegram_bot_token.trim();
        let chat_changed = existing.telegram_chat_id.trim() != channel.telegram_chat_id.trim();
        if token_changed || chat_changed {
          channel.muse_talk_topic_id = None;
          channel.muse_talk_mailbox_message_id = None;
        } else {
          // Pertahankan ID tersimpan bila frontend belum mengirimnya.
          if channel.muse_talk_topic_id.is_none() {
            channel.muse_talk_topic_id = existing.muse_talk_topic_id;
          }
          if channel.muse_talk_mailbox_message_id.is_none() {
            channel.muse_talk_mailbox_message_id = existing.muse_talk_mailbox_message_id;
          }
        }
      }
      if let Some(pos) = locked
        .store
        .settings
        .im_channels
        .iter()
        .position(|c| c.id == channel.id)
      {
        locked.store.settings.im_channels[pos] = channel;
      } else {
        locked.store.settings.im_channels.push(channel);
      }
      locked.persist_metadata()?;
      self.mark_store_dirty();
      let list = locked.store.settings.im_channels.clone();
      let snap = Self::snapshot_from_locked(&locked);
      (list, snap)
    };

    self.emit_snapshot(app, &snap);
    self
      .im_channels
      .sync_channels(Arc::clone(self), app.clone(), all_channels.clone());
    let statuses = self.im_channels.statuses(&all_channels);
    Ok((snap, statuses))
  }

  pub async fn delete_im_channel(
    self: &Arc<Self>,
    app: &AppHandle,
    channel_id: String,
  ) -> Result<(ManagerSnapshot, Vec<crate::storage::ImChannelRuntimeStatus>), String> {
    let trimmed = channel_id.trim().to_string();
    let (all_channels, snap) = {
      let mut locked = self.inner.lock().await;
      let before = locked.store.settings.im_channels.len();
      locked.store.settings.im_channels.retain(|c| c.id != trimmed);
      if locked.store.settings.im_channels.len() == before {
        return Err("Kanal pesan eksternal tidak ditemukan".to_string());
      }
      locked.persist_metadata()?;
      self.mark_store_dirty();
      let list = locked.store.settings.im_channels.clone();
      let snap = Self::snapshot_from_locked(&locked);
      (list, snap)
    };

    self.emit_snapshot(app, &snap);
    self
      .im_channels
      .sync_channels(Arc::clone(self), app.clone(), all_channels.clone());
    let statuses = self.im_channels.statuses(&all_channels);
    Ok((snap, statuses))
  }

  #[cfg(desktop)]
  pub(crate) async fn list_bridge_notes(&self) -> Vec<(String, String, Vec<String>, bool, u64)> {
    let locked = self.inner.lock().await;
    locked
      .store
      .notes
      .iter()
      .take(40)
      .map(|n| {
        (
          n.id.clone(),
          n.title.clone(),
          n.tags.clone(),
          n.pinned,
          n.updated_at_ms,
        )
      })
      .collect()
  }

  #[cfg(desktop)]
  #[allow(clippy::too_many_arguments)]
  pub(crate) async fn save_bridge_note(
    &self,
    app: &AppHandle,
    note_id: Option<&str>,
    title: &str,
    content: &str,
    tags: Vec<String>,
    append: bool,
    source_label: Option<&str>,
  ) -> Result<(String, String), String> {
    if append {
      let body: String = content.trim_end().chars().take(50_000).collect();
      if body.trim().is_empty() {
        return Err("追加内容不能为空".to_string());
      }
      let appended = {
        let mut locked = self.inner.lock().await;
        let target_id = note_agent::resolve_target_note(&locked.store.notes, note_id, Some(title))
          .map(|n| n.id.clone());
        if let Some(tid) = target_id {
          let mut saved_title = String::new();
          if let Some(existing) = locked.store.notes.iter_mut().find(|n| n.id == tid) {
            if existing.content.trim().is_empty() {
              existing.content = body.clone();
            } else {
              let merged = format!("{}\n\n{}", existing.content.trim_end(), body);
              existing.content = merged.chars().take(50_000).collect();
            }
            for raw_tag in &tags {
              let clean: String = raw_tag.trim().chars().take(24).collect();
              if !clean.is_empty()
                && existing.tags.len() < 10
                && !existing.tags.iter().any(|t| t.eq_ignore_ascii_case(&clean))
              {
                existing.tags.push(clean);
              }
            }
            existing.updated_at_ms = now_ms();
            saved_title = existing.title.clone();
          }
          Self::sort_notes_vec(&mut locked.store.notes);
          locked.persist_metadata()?;
          self.mark_store_dirty();
          Some((tid, saved_title, Self::snapshot_from_locked(&locked)))
        } else {
          None
        }
      };
      if let Some((tid, saved_title, snap)) = appended {
        self.emit_snapshot(app, &snap);
        return Ok((tid, saved_title));
      }
    }

    let snap = self
      .upsert_note(app, note_id, title, content, tags, false, source_label)
      .await?;
    let resolved = note_agent::resolve_target_note(&snap.notes, note_id, Some(title))
      .or_else(|| snap.notes.first())
      .map(|n| (n.id.clone(), n.title.clone()))
      .unwrap_or_else(|| (String::new(), title.trim().to_string()));
    Ok(resolved)
  }

  #[cfg(desktop)]
  pub(crate) async fn build_bridge_note_prompt_section(
    &self,
    provider_id: &ProviderId,
  ) -> Option<String> {
    if provider_id.is_hark() {
      return None;
    }
    let locked = self.inner.lock().await;
    if !locked.store.settings.ai_note_access_enabled {
      return None;
    }
    Some(note_agent::build_note_index_prompt(&locked.store.notes))
  }

  #[cfg(desktop)]
  pub(crate) async fn apply_bridge_note_actions(
    &self,
    app: &AppHandle,
    raw_reply: &str,
    orig_prompt: &str,
    source_label: &str,
    allow_read_followup: bool,
  ) -> (Vec<AiNoteActionRecord>, Option<String>) {
    let parsed = note_agent::parse_note_actions(raw_reply);
    if parsed.is_empty() {
      return (Vec::new(), None);
    }
    let (records, followup_opt, snap_opt) = {
      let mut locked = self.inner.lock().await;
      if !locked.store.settings.ai_note_access_enabled {
        return (Vec::new(), None);
      }
      let (records, read_payloads, store_mutated) = Self::apply_parsed_note_actions_locked(
        &mut locked.store,
        parsed,
        source_label,
        allow_read_followup,
      );
      if store_mutated {
        locked.persist_or_notify(MessageWrites::Unchanged);
        self.mark_store_dirty();
      }
      let followup = if read_payloads.is_empty() {
        None
      } else {
        Some(note_agent::build_read_followup_prompt(
          orig_prompt,
          &read_payloads,
        ))
      };
      let snap = if store_mutated {
        Some(Self::snapshot_from_locked(&locked))
      } else {
        None
      };
      (records, followup, snap)
    };
    if let Some(snap) = snap_opt {
      self.emit_snapshot(app, &snap);
    }
    (records, followup_opt)
  }

  #[cfg(desktop)]
  pub(crate) async fn resolve_bridge_note_action(
    &self,
    app: &AppHandle,
    record: &mut AiNoteActionRecord,
    approve: bool,
  ) -> Result<(), String> {
    let snap_opt = {
      let mut locked = self.inner.lock().await;
      let mutated = Self::resolve_single_note_action_locked(&mut locked.store, record, approve)?;
      if mutated {
        locked.persist_metadata()?;
        self.mark_store_dirty();
        Some(Self::snapshot_from_locked(&locked))
      } else {
        None
      }
    };
    if let Some(snap) = snap_opt {
      self.emit_snapshot(app, &snap);
    }
    Ok(())
  }

  #[cfg(desktop)]
  pub(crate) async fn undo_bridge_note_action(
    &self,
    app: &AppHandle,
    record: &mut AiNoteActionRecord,
  ) -> Result<(), String> {
    let snap = {
      let mut locked = self.inner.lock().await;
      Self::undo_single_note_action_locked(&mut locked.store, record)?;
      locked.persist_metadata()?;
      self.mark_store_dirty();
      Self::snapshot_from_locked(&locked)
    };
    self.emit_snapshot(app, &snap);
    Ok(())
  }
}

#[cfg(test)]
mod telegram_channel_state_tests {
  use super::{
    apply_telegram_cursor_update, merge_existing_im_channel_state, muse_talk_instruction_text,
    muse_talk_mailbox_text, sanitize_muse_talk_members,
  };
  use crate::storage::{ImChannelConfig, MuseTalkMember};

  fn telegram_cfg() -> ImChannelConfig {
    serde_json::from_value(serde_json::json!({
      "id": "ch1",
      "name": "Telegram",
      "kind": "telegram",
      "enabled": true,
      "telegramBotToken": "123456:token",
      "telegramChatId": "-100111",
      "telegramLastUpdateId": 500,
      "allowedSenders": ["777"]
    }))
    .expect("konfigurasi Telegram contoh harus terparse")
  }

  #[test]
  fn clearing_telegram_chat_id_is_respected_and_cursor_is_kept() {
    let existing = telegram_cfg();
    let mut channel = existing.clone();
    // Pengguna mengosongkan Chat ID untuk pindah grup: jangan dipulihkan,
    // tetapi cursor dipertahankan agar update grup lama tidak diputar ulang.
    channel.telegram_chat_id = String::new();
    channel.telegram_last_update_id = 0;
    merge_existing_im_channel_state(&mut channel, &existing);
    assert_eq!(channel.telegram_chat_id, "");
    assert_eq!(channel.telegram_last_update_id, 500);

    // Token diganti = bot lain: cursor diulang, Chat ID kosong tetap kosong.
    channel.telegram_bot_token = "999999:token-baru".to_string();
    merge_existing_im_channel_state(&mut channel, &existing);
    assert_eq!(channel.telegram_chat_id, "");
    assert_eq!(channel.telegram_last_update_id, 0);
  }

  #[test]
  fn learning_chat_id_whitelists_owner_atomically() {
    let mut channel = telegram_cfg();
    channel.telegram_chat_id = String::new();
    channel.allowed_senders = Vec::new();
    let (changed, learned, whitelisted) = apply_telegram_cursor_update(
      &mut channel,
      501,
      Some("-100222"),
      Some(("-100222", "12345")),
    );
    assert!(changed && learned && whitelisted);
    assert_eq!(channel.telegram_chat_id, "-100222");
    assert_eq!(channel.allowed_senders, vec!["12345".to_string()]);
    assert_eq!(channel.telegram_last_update_id, 501);

    // Pesan berikutnya dari orang lain di grup yang sama tidak ikut masuk
    // whitelist dan tidak menimpa Chat ID yang sudah dipelajari.
    let (_, learned, whitelisted) = apply_telegram_cursor_update(
      &mut channel,
      502,
      Some("-100333"),
      Some(("-100222", "99999")),
    );
    assert!(!learned && !whitelisted);
    assert_eq!(channel.telegram_chat_id, "-100222");
    assert_eq!(channel.allowed_senders, vec!["12345".to_string()]);
  }

  #[test]
  fn moved_group_first_sender_claims_only_for_the_stored_chat() {
    // Chat ID grup baru diisi manual dan whitelist dikosongkan: pengirim
    // pertama di grup itu menjadi pemilik yang di-whitelist.
    let mut channel = telegram_cfg();
    channel.telegram_chat_id = "-100222".to_string();
    channel.allowed_senders = Vec::new();
    let (_, learned, whitelisted) =
      apply_telegram_cursor_update(&mut channel, 501, None, Some(("-100222", "12345")));
    assert!(!learned && whitelisted);
    assert_eq!(channel.allowed_senders, vec!["12345".to_string()]);

    // Klaim dari chat lain tidak berlaku untuk tujuan yang tersimpan.
    let mut channel = telegram_cfg();
    channel.allowed_senders = Vec::new();
    let (_, _, whitelisted) =
      apply_telegram_cursor_update(&mut channel, 501, None, Some(("-100999", "12345")));
    assert!(!whitelisted);
    assert!(channel.allowed_senders.is_empty());
  }

  #[test]
  fn muse_talk_mailbox_and_instruction_carry_rules_without_token() {
    let mut channel = telegram_cfg();
    channel.muse_talk_topic_id = Some(42);
    channel.muse_talk_members = vec![
      MuseTalkMember { name: "Muse Satu".to_string() },
      MuseTalkMember { name: "Muse Dua".to_string() },
    ];
    let mailbox = muse_talk_mailbox_text(&channel);
    assert!(mailbox.contains("MUSE-TALK-MAILBOX v1"));
    assert!(mailbox.contains("Muse Satu"));
    assert!(mailbox.contains("Hanya Alam yang memberi perintah"));
    // Token bot tidak pernah masuk mailbox maupun instruksi.
    assert!(!mailbox.contains("123456:token"));

    let instruction = muse_talk_instruction_text(&channel, "Muse Satu");
    assert!(instruction.contains("Muse Satu"));
    assert!(instruction.contains("15 menit"));
    assert!(instruction.contains("1–2 menit"));
    assert!(instruction.contains("Hentikan"));
    assert!(instruction.contains("-100111"));
    assert!(!instruction.contains("123456:token"));
  }

  #[test]
  fn muse_talk_members_are_deduped_and_capped() {
    let members = sanitize_muse_talk_members(vec![
      MuseTalkMember { name: " Muse ".to_string() },
      MuseTalkMember { name: "muse".to_string() },
      MuseTalkMember { name: "".to_string() },
      MuseTalkMember { name: "Muse Dua".to_string() },
    ]);
    assert_eq!(members.len(), 2);
    assert_eq!(members[0].name, "Muse");
    assert_eq!(members[1].name, "Muse Dua");
  }

  #[test]
  fn muse_talk_and_drive_clients_use_preconfigured_tls_builder() {
    // Regresi v1.0.11: builder reqwest polos memakai
    // rustls-platform-verifier yang panic di Android (tidak pernah
    // diinisialisasi aplikasi) — aplikasi langsung keluar saat
    // Simpan/Tes pesan Muse Talk diklik, dan mati di tengah login
    // Drive di HP. Kedua jalur wajib builder TLS aplikasi.
    let bridges = include_str!("bridges_im.rs");
    let drive = include_str!("google_drive.rs");
    assert!(!bridges.contains(concat!("reqwest::Client::", "builder()")));
    assert!(!drive.contains(concat!("reqwest::Client::", "builder()")));
    assert!(bridges.contains("new_reqwest_client_builder()"));
    assert!(drive.contains("new_reqwest_client_builder()"));
    // Client Muse Talk benar-benar bisa dibangun.
    assert!(super::SessionManager::muse_talk_http_client().is_ok());
  }
}
