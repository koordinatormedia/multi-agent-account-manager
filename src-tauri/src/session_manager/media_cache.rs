use super::*;

/// Lampiran satu giliran grup yang siap diunggah ke anggota, beserta
/// kegagalan yang harus terlihat (bukan dilewati diam-diam).
#[derive(Debug, Default)]
pub(super) struct TurnAttachments {
  pub uploads: Vec<(crate::protocol_client::DirectUploadAttachment, PathBuf)>,
  /// id shared_files yang ikut terkirim; tandai opened_by sesudah
  /// unggahan ke anggota benar-benar berhasil.
  pub shared_file_ids: Vec<String>,
  /// Berkas yang gagal dimuat (cache hilang, terlalu besar, dll).
  pub failures: Vec<String>,
  /// Berkas berizin "owner" yang sengaja tidak diteruskan ke anggota.
  pub blocked_owner: Vec<String>,
}

impl SessionManager {
  pub(super) fn safe_media_cache_ext(mime: Option<&str>, name: Option<&str>, url: &str) -> &'static str {
    for raw in [name.unwrap_or(""), url.split(['?', '#']).next().unwrap_or("")] {
      if let Some((_, ext)) = raw.trim().rsplit_once('.') {
        let e = ext.to_ascii_lowercase();
        let matched = match e.as_str() {
          "png" => Some("png"),
          "jpg" | "jpeg" => Some("jpg"),
          "webp" => Some("webp"),
          "gif" => Some("gif"),
          "svg" => Some("svg"),
          "bmp" => Some("bmp"),
          "avif" => Some("avif"),
          "heic" => Some("heic"),
          "heif" => Some("heif"),
          "ico" => Some("ico"),
          "mp4" | "m4v" => Some("mp4"),
          "webm" => Some("webm"),
          "mov" => Some("mov"),
          "mkv" => Some("mkv"),
          "avi" => Some("avi"),
          "mp3" => Some("mp3"),
          "wav" => Some("wav"),
          "ogg" => Some("ogg"),
          "m4a" => Some("m4a"),
          "flac" => Some("flac"),
          "aac" => Some("aac"),
          "opus" => Some("opus"),
          "txt" => Some("txt"),
          "md" | "markdown" => Some("md"),
          "pdf" => Some("pdf"),
          "doc" => Some("doc"),
          "docx" => Some("docx"),
          "xls" => Some("xls"),
          "xlsx" => Some("xlsx"),
          "ppt" => Some("ppt"),
          "pptx" => Some("pptx"),
          "csv" => Some("csv"),
          "tsv" => Some("tsv"),
          "json" => Some("json"),
          "xml" => Some("xml"),
          "yaml" | "yml" => Some("yaml"),
          "log" => Some("log"),
          "html" | "htm" => Some("html"),
          "css" => Some("css"),
          "sql" => Some("sql"),
          "sh" => Some("sh"),
          "toml" => Some("toml"),
          "ini" => Some("ini"),
          "py" => Some("py"),
          "rs" => Some("rs"),
          "ts" => Some("ts"),
          "tsx" => Some("tsx"),
          "js" => Some("js"),
          "jsx" => Some("jsx"),
          "zip" => Some("zip"),
          "7z" => Some("7z"),
          "tar" => Some("tar"),
          "gz" | "tgz" => Some("gz"),
          "rar" => Some("rar"),
          "dmg" => Some("dmg"),
          "exe" => Some("exe"),
          "apk" => Some("apk"),
          "ipa" => Some("ipa"),
          _ => None,
        };
        if let Some(m) = matched {
          return m;
        }
      }
    }
    if let Some(m) = mime.map(|s| s.to_ascii_lowercase()) {
      if m.contains("png") {
        return "png";
      }
      if m.contains("jpeg") || m.contains("jpg") {
        return "jpg";
      }
      if m.contains("webp") {
        return "webp";
      }
      if m.contains("gif") {
        return "gif";
      }
      if m.contains("svg") {
        return "svg";
      }
      if m.contains("mp4") {
        return "mp4";
      }
      if m.contains("webm") {
        return "webm";
      }
      if m.contains("quicktime") {
        return "mov";
      }
      if m.contains("mpeg") && m.starts_with("audio/") {
        return "mp3";
      }
      if m.contains("wav") {
        return "wav";
      }
      if m.contains("pdf") {
        return "pdf";
      }
      if m.contains("json") {
        return "json";
      }
      if m.contains("markdown") {
        return "md";
      }
      if m.contains("csv") {
        return "csv";
      }
      if m.contains("html") {
        return "html";
      }
      if m.starts_with("text/") {
        return "txt";
      }
    }
    "bin"
  }

  pub(crate) fn mime_from_cache_filename(filename: &str) -> &'static str {
    let ext = filename
      .rsplit_once('.')
      .map(|(_, e)| e.to_ascii_lowercase())
      .unwrap_or_default();
    match ext.as_str() {
      "png" => "image/png",
      "jpg" | "jpeg" => "image/jpeg",
      "webp" => "image/webp",
      "gif" => "image/gif",
      "svg" => "image/svg+xml",
      "bmp" => "image/bmp",
      "avif" => "image/avif",
      "heic" => "image/heic",
      "heif" => "image/heif",
      "ico" => "image/x-icon",
      "mp4" | "m4v" => "video/mp4",
      "webm" => "video/webm",
      "mov" => "video/quicktime",
      "mkv" => "video/x-matroska",
      "avi" => "video/x-msvideo",
      "mp3" => "audio/mpeg",
      "wav" => "audio/wav",
      "ogg" | "opus" => "audio/ogg",
      "m4a" => "audio/mp4",
      "flac" => "audio/flac",
      "aac" => "audio/aac",
      "pdf" => "application/pdf",
      "txt" | "log" | "py" | "rs" | "ts" | "tsx" | "js" | "jsx" | "css" | "sql" | "sh" | "toml" | "ini" | "tsv" => {
        "text/plain; charset=utf-8"
      }
      "md" | "markdown" => "text/markdown; charset=utf-8",
      "csv" => "text/csv; charset=utf-8",
      "json" => "application/json; charset=utf-8",
      "xml" => "application/xml; charset=utf-8",
      "html" | "htm" => "text/html; charset=utf-8",
      "yaml" | "yml" => "text/yaml; charset=utf-8",
      "zip" => "application/zip",
      _ => "application/octet-stream",
    }
  }

  #[cfg(desktop)]
  pub(super) fn resolve_markdown_local_path(raw_target: &str) -> Option<std::path::PathBuf> {
    let trimmed = raw_target
      .trim()
      .trim_matches(['<', '>'])
      .split_whitespace()
      .next()
      .unwrap_or("")
      .trim();
    if trimmed.is_empty() {
      return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://")
      || lower.starts_with("https://")
      || lower.starts_with("mailto:")
      || lower.starts_with("data:")
      || lower.starts_with("javascript:")
      || lower.starts_with('#')
    {
      return None;
    }
    if lower.starts_with("file://") {
      if let Ok(parsed) = url::Url::parse(trimmed) {
        if let Ok(p) = parsed.to_file_path() {
          return Some(p);
        }
      }
      let stripped = trimmed.trim_start_matches("file://");
      return Some(std::path::PathBuf::from(stripped));
    }
    if trimmed == "~" || trimmed.starts_with("~/") || trimmed.starts_with("~\\") {
      let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(std::path::PathBuf::from)?;
      let rest = trimmed.trim_start_matches('~').trim_start_matches(['/', '\\']);
      return Some(if rest.is_empty() { home } else { home.join(rest) });
    }
    let bytes = trimmed.as_bytes();
    let is_win_abs = bytes.len() >= 3
      && bytes[0].is_ascii_alphabetic()
      && bytes[1] == b':'
      && (bytes[2] == b'\\' || bytes[2] == b'/');
    if trimmed.starts_with('/') || is_win_abs {
      return Some(std::path::PathBuf::from(trimmed));
    }
    None
  }

  #[cfg(desktop)]
  pub(super) fn extract_and_cache_local_markdown_media(
    app_data_dir: &std::path::Path,
    text: &str,
  ) -> (String, Vec<GroupMediaAttachment>) {
    const MAX_LOCAL_FILES: usize = 12;
    const MAX_LOCAL_FILE_BYTES: u64 = 50 * 1024 * 1024;
    let cache_dir = app_data_dir.join("media_cache");
    let mut cache_dir_ready = false;
    let mut seen_paths = HashSet::<std::path::PathBuf>::new();
    let mut out_media = Vec::<GroupMediaAttachment>::new();
    let mut cleaned = String::with_capacity(text.len());
    let mut cursor = 0usize;

    while cursor < text.len() {
      let rest = &text[cursor..];
      let Some(open_rel) = rest.find('[') else {
        cleaned.push_str(rest);
        break;
      };
      let bracket_start = cursor + open_rel;
      let is_image = bracket_start > 0 && text.as_bytes()[bracket_start - 1] == b'!';
      let prefix_start = if is_image { bracket_start - 1 } else { bracket_start };
      cleaned.push_str(&text[cursor..prefix_start]);

      let after_open = &text[bracket_start + 1..];
      let Some(close_bracket_rel) = after_open.find("](") else {
        cleaned.push_str(&text[prefix_start..bracket_start + 1]);
        cursor = bracket_start + 1;
        continue;
      };
      let label = &after_open[..close_bracket_rel];
      if label.contains('\n') || label.contains('[') {
        cleaned.push_str(&text[prefix_start..bracket_start + 1]);
        cursor = bracket_start + 1;
        continue;
      }
      let target_start = bracket_start + 1 + close_bracket_rel + 2;
      let after_paren = &text[target_start..];
      let (raw_target, close_paren_end_rel) = if let Some(inner) = after_paren.strip_prefix('<') {
        if let Some(gt_rel) = inner.find(">)") {
          (&inner[..gt_rel], 1 + gt_rel + 1)
        } else {
          let Some(close_paren_rel) = after_paren.find(')') else {
            cleaned.push_str(&text[prefix_start..bracket_start + 1]);
            cursor = bracket_start + 1;
            continue;
          };
          (&after_paren[..close_paren_rel], close_paren_rel)
        }
      } else {
        let Some(close_paren_rel) = after_paren.find(')') else {
          cleaned.push_str(&text[prefix_start..bracket_start + 1]);
          cursor = bracket_start + 1;
          continue;
        };
        (&after_paren[..close_paren_rel], close_paren_rel)
      };
      if raw_target.contains('\n') {
        cleaned.push_str(&text[prefix_start..bracket_start + 1]);
        cursor = bracket_start + 1;
        continue;
      }
      let token_end = target_start + close_paren_end_rel + 1;
      let full_token = &text[prefix_start..token_end];

      if let Some(path) = Self::resolve_markdown_local_path(raw_target) {
        let meta_ok = std::fs::metadata(&path)
          .ok()
          .filter(|m| m.is_file() && m.len() <= MAX_LOCAL_FILE_BYTES);
        if meta_ok.is_some() {
          let canonical = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
          if seen_paths.contains(&canonical) {
            if !is_image {
              cleaned.push_str(label);
            }
            cursor = token_end;
            continue;
          }
          if out_media.len() < MAX_LOCAL_FILES {
            if let Ok(bytes) = std::fs::read(&canonical) {
              if (bytes.len() as u64) <= MAX_LOCAL_FILE_BYTES {
                if !cache_dir_ready {
                  let _ = std::fs::create_dir_all(&cache_dir);
                  cache_dir_ready = true;
                }
                let file_name = canonical
                  .file_name()
                  .map(|s| s.to_string_lossy().to_string())
                  .unwrap_or_else(|| "file.bin".to_string());
                let kind = crate::protocol_client::classify_media_kind("", None, Some(&file_name));
                let ext = Self::safe_media_cache_ext(None, Some(&file_name), "");
                let cache_name = format!("{}.{}", Uuid::new_v4().simple(), ext);
                if std::fs::write(cache_dir.join(&cache_name), &bytes).is_ok() {
                  seen_paths.insert(canonical);
                  let resolved_mime = Self::mime_from_cache_filename(&cache_name).to_string();
                  let text_preview =
                    Self::extract_utf8_text_preview(&bytes, Some(&resolved_mime), Some(&file_name), "");
                  // Tanpa data URL inline: snapshot hanya membawa
                  // metadata + local_path; bytes asli ada di berkas cache.
                  out_media.push(GroupMediaAttachment {
                    kind: kind.to_string(),
                    url: String::new(),
                    mime_type: Some(resolved_mime),
                    name: Some(file_name.clone()),
                    local_path: Some(cache_name),
                    text_preview,
                    size_bytes: Some(bytes.len() as u64),
                    sync_blob_sha256: None,
                  });
                  if !is_image {
                    cleaned.push_str(if label.trim().is_empty() {
                      &file_name
                    } else {
                      label
                    });
                  }
                  cursor = token_end;
                  continue;
                }
              }
            }
          }
        }
      }

      cleaned.push_str(full_token);
      cursor = token_end;
    }

    if !out_media.is_empty() {
      Self::prune_media_cache_dir(&cache_dir);
    }
    let normalized = if out_media.is_empty() {
      text.to_string()
    } else {
      cleaned
        .lines()
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
    };
    (normalized, out_media)
  }

  /// Media yang masih butuh unduh jaringan: belum ada berkas cache
  /// lokal dan URL-nya http(s). Data URL tidak pernah diunduh (bytes
  /// sudah di tangan, langsung ditulis ke cache saat prepare).
  pub(super) fn media_needs_download(item: &GroupMediaAttachment) -> bool {
    item
      .local_path
      .as_deref()
      .map(str::trim)
      .filter(|p| !p.is_empty())
      .is_none()
      && (item.url.starts_with("http://") || item.url.starts_with("https://"))
  }

  /// Buang data URL inline dari media yang akan masuk store/snapshot.
  /// Bytes aslinya tetap ada di berkas cache (local_path) atau, untuk
  /// tautan http(s), di URL jarak jauhnya.
  pub(super) fn strip_inline_data_url(item: &mut GroupMediaAttachment) {
    if item.url.trim_start().starts_with("data:") {
      item.url.clear();
    }
  }

  /// Tulis media data URL ke berkas cache (lokal, tanpa jaringan) lalu
  /// kosongkan URL-nya. Kembalikan (media, berhasil_menulis_berkas).
  pub(super) fn cache_data_url_media(
    app_data_dir: &Path,
    mut item: GroupMediaAttachment,
  ) -> (GroupMediaAttachment, bool) {
    let trimmed_url = item.url.trim().to_string();
    let Some((mime, bytes)) = Self::decode_data_url_bytes(&trimmed_url) else {
      item.url.clear();
      return (item, false);
    };
    item.mime_type = Some(mime.clone());
    item.size_bytes = Some(bytes.len() as u64);
    if bytes.len() > 15 * 1024 * 1024 {
      item.url.clear();
      return (item, false);
    }
    let refined_kind =
      crate::protocol_client::classify_media_kind("", Some(mime.as_str()), item.name.as_deref());
    if item.kind == "file" || refined_kind != "file" {
      item.kind = refined_kind.to_string();
    }
    let cache_dir = app_data_dir.join("media_cache");
    let _ = std::fs::create_dir_all(&cache_dir);
    let ext = Self::safe_media_cache_ext(Some(mime.as_str()), item.name.as_deref(), "");
    let cache_name = format!("{}.{}", Uuid::new_v4().simple(), ext);
    if std::fs::write(cache_dir.join(&cache_name), &bytes).is_err() {
      item.url.clear();
      return (item, false);
    }
    if item.text_preview.is_none() {
      item.text_preview =
        Self::extract_utf8_text_preview(&bytes, Some(mime.as_str()), item.name.as_deref(), "");
    }
    item.local_path = Some(cache_name);
    item.url.clear();
    (item, true)
  }

  /// Siapkan teks + media balasan TANPA unduh jaringan: pesan bisa
  /// langsung Done dengan teks dan placeholder media (metadata +
  /// URL http(s) jarak jauh, tanpa data URL inline). Berkas lokal
  /// markdown dan data URL ditulis ke cache karena bytes-nya sudah
  /// ada di tangan. Unduh http(s) menyusul di latar belakang (grup,
  /// untuk anggota) atau lazy saat anggota penerima membutuhkannya;
  /// tampilan pengguna tidak menunggu unduhan.
  pub(super) async fn prepare_reply_text_and_media(
    &self,
    raw_text: String,
    mut remote_media: Vec<GroupMediaAttachment>,
    _provider_id: &ProviderId,
    _proxy_url: Option<&reqwest::Url>,
    _cookie_header: &str,
  ) -> (String, Vec<GroupMediaAttachment>) {
    let app_data_dir = {
      let locked = self.inner.lock().await;
      locked.app_data_dir.clone()
    };
    #[cfg(desktop)]
    let (clean_text, mut all_media) =
      Self::extract_and_cache_local_markdown_media(&app_data_dir, &raw_text);
    #[cfg(not(desktop))]
    let (clean_text, mut all_media) = (raw_text, Vec::<GroupMediaAttachment>::new());

    for item in crate::protocol_client::extract_markdown_media(&clean_text) {
      if !remote_media.iter().any(|m| m.url == item.url) {
        remote_media.push(item);
      }
    }
    let mut wrote_file = false;
    for item in remote_media.into_iter().take(10) {
      if item
        .local_path
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .is_some()
      {
        let mut item = item;
        Self::strip_inline_data_url(&mut item);
        all_media.push(item);
      } else if item.url.trim_start().starts_with("data:") {
        let (item, wrote) = Self::cache_data_url_media(&app_data_dir, item);
        wrote_file |= wrote;
        all_media.push(item);
      } else {
        // Placeholder http(s): metadata + URL jarak jauh saja.
        all_media.push(item);
      }
    }
    if wrote_file {
      Self::prune_media_cache_dir(&app_data_dir.join("media_cache"));
    }
    (clean_text, all_media)
  }

  /// Klaim unduh media per pesan grup agar unduh latar belakang dan
  /// unduh lazy saat penerusan ke anggota tidak mengunduh berkas yang
  /// sama dua kali. Kunci: "group_id\nmsg_id".
  fn media_download_claims() -> &'static std::sync::Mutex<HashSet<String>> {
    static CLAIMS: std::sync::OnceLock<std::sync::Mutex<HashSet<String>>> =
      std::sync::OnceLock::new();
    CLAIMS.get_or_init(|| std::sync::Mutex::new(HashSet::new()))
  }

  fn media_download_key(group_id: &str, msg_id: &str) -> String {
    format!("{group_id}\n{msg_id}")
  }

  /// true bila klaim berhasil diambil pemanggil ini.
  pub(super) fn try_claim_media_download(group_id: &str, msg_id: &str) -> bool {
    let key = Self::media_download_key(group_id, msg_id);
    match Self::media_download_claims().lock() {
      Ok(mut set) => set.insert(key),
      Err(poisoned) => poisoned.into_inner().insert(key),
    }
  }

  pub(super) fn release_media_download(group_id: &str, msg_id: &str) {
    let key = Self::media_download_key(group_id, msg_id);
    match Self::media_download_claims().lock() {
      Ok(mut set) => {
        set.remove(&key);
      }
      Err(poisoned) => {
        poisoned.into_inner().remove(&key);
      }
    }
  }

  pub(super) fn media_download_in_flight(group_id: &str, msg_id: &str) -> bool {
    let key = Self::media_download_key(group_id, msg_id);
    match Self::media_download_claims().lock() {
      Ok(set) => set.contains(&key),
      Err(poisoned) => poisoned.into_inner().contains(&key),
    }
  }

  /// Tunggu unduh latar belakang pesan ini selesai (terbatas), dipakai
  /// jalur lazy penerusan ke anggota agar tidak mengunduh ulang.
  pub(super) async fn wait_media_download(group_id: &str, msg_id: &str) {
    for _ in 0..160 {
      if !Self::media_download_in_flight(group_id, msg_id) {
        return;
      }
      tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
  }

  /// Unduh media http(s) satu pesan grup di latar belakang (paralel
  /// terbatas maks 3 di cache_group_media_attachments), lalu perbarui
  /// pesan + shared_files. Dipanggil SESUDAH pesan Done dengan teks,
  /// hanya untuk grup (anggota lain yang membutuhkan berkasnya);
  /// tampilan pengguna tidak menunggu ini.
  #[allow(clippy::too_many_arguments)]
  pub(super) fn spawn_group_media_background_cache(
    self: &Arc<Self>,
    app: &AppHandle,
    group_id: &str,
    msg_id: &str,
    provider_id: ProviderId,
    proxy_url: Option<Url>,
    cookie_header: String,
    media: Vec<GroupMediaAttachment>,
  ) {
    let pending: Vec<GroupMediaAttachment> =
      media.into_iter().filter(Self::media_needs_download).collect();
    if pending.is_empty() {
      return;
    }
    if !Self::try_claim_media_download(group_id, msg_id) {
      return;
    }
    let mgr = Arc::clone(self);
    let app = app.clone();
    let group_id = group_id.to_string();
    let msg_id = msg_id.to_string();
    tauri::async_runtime::spawn(async move {
      let app_data_dir = {
        let locked = mgr.inner.lock().await;
        locked.app_data_dir.clone()
      };
      let cached = Self::cache_group_media_attachments(
        &app_data_dir,
        &provider_id,
        proxy_url.as_ref(),
        &cookie_header,
        pending,
      )
      .await;
      mgr
        .update_group_message_media(&app, &group_id, &msg_id, cached)
        .await;
      Self::release_media_download(&group_id, &msg_id);
    });
  }

  /// Bangun MirrorMedia dari media pesan anggota untuk cermin IM.
  /// Berkas berizin "owner" di shared_files tidak ikut ke Telegram.
  /// Sumber berkas: local_path cache bila ada, data URL lama bila
  /// masih tersisa, atau URL http(s) jarak jauh.
  pub(super) fn mirror_media_for_group_message(
    app_data_dir: &Path,
    group: &GroupChatRecord,
    media: &[GroupMediaAttachment],
  ) -> Vec<crate::im_channel::MirrorMedia> {
    let owner_locals: HashSet<&str> = group
      .shared_files
      .iter()
      .filter(|f| f.permission == "owner")
      .filter_map(|f| f.local_path.as_deref().map(str::trim))
      .filter(|p| !p.is_empty())
      .collect();
    let owner_name_urls: HashSet<(&str, &str)> = group
      .shared_files
      .iter()
      .filter(|f| f.permission == "owner" && !f.url.trim().is_empty())
      .map(|f| (f.name.as_str(), f.url.trim()))
      .collect();
    let mut out = Vec::new();
    for item in media {
      let local_name = item
        .local_path
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty());
      if local_name.is_some_and(|lp| owner_locals.contains(lp)) {
        continue;
      }
      let name = item
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or(if item.kind.trim().is_empty() {
          "berkas"
        } else {
          item.kind.trim()
        })
        .to_string();
      if owner_name_urls.contains(&(name.as_str(), item.url.trim())) {
        continue;
      }
      let local_path = local_name
        .filter(|lp| Self::validate_media_cache_filename(lp).is_ok())
        .map(|lp| app_data_dir.join("media_cache").join(lp))
        .filter(|path| path.is_file());
      let data = if local_path.is_none() && item.url.trim_start().starts_with("data:") {
        Self::decode_data_url_bytes(item.url.trim()).map(|(_, bytes)| bytes)
      } else {
        None
      };
      let remote_url = if local_path.is_none()
        && data.is_none()
        && (item.url.starts_with("http://") || item.url.starts_with("https://"))
      {
        Some(item.url.trim().to_string())
      } else {
        None
      };
      if local_path.is_none() && data.is_none() && remote_url.is_none() {
        continue;
      }
      let mime_type = item
        .mime_type
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| Self::mime_from_cache_filename(&name).to_string());
      let kind = if item.kind.trim().is_empty() {
        crate::protocol_client::classify_media_kind(
          item.url.trim(),
          Some(mime_type.as_str()),
          Some(name.as_str()),
        )
        .to_string()
      } else {
        item.kind.clone()
      };
      out.push(crate::im_channel::MirrorMedia {
        name,
        mime_type: Some(mime_type),
        kind,
        local_path,
        data,
        remote_url,
      });
    }
    out
  }

  /// Bangun MirrorMedia dari lampiran pengguna (data_base64 dan/atau
  /// local_path) untuk cermin IM pesan pengguna.
  pub(super) fn mirror_media_from_uploads(
    atts: &[crate::protocol_client::DirectUploadAttachment],
  ) -> Vec<crate::im_channel::MirrorMedia> {
    use base64::Engine as _;
    let mut out = Vec::new();
    for att in atts {
      let local_path = att
        .local_path
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_file());
      let data = if local_path.is_none() && !att.data_base64.trim().is_empty() {
        base64::engine::general_purpose::STANDARD
          .decode(att.data_base64.trim())
          .ok()
      } else {
        None
      };
      if local_path.is_none() && data.is_none() {
        continue;
      }
      let mime_type = if att.mime_type.trim().is_empty() {
        Self::mime_from_cache_filename(&att.name).to_string()
      } else {
        att.mime_type.trim().to_string()
      };
      let kind = crate::protocol_client::classify_media_kind(
        "",
        Some(mime_type.as_str()),
        Some(att.name.as_str()),
      )
      .to_string();
      out.push(crate::im_channel::MirrorMedia {
        name: att.name.clone(),
        mime_type: Some(mime_type),
        kind,
        local_path,
        data,
        remote_url: None,
      });
    }
    out
  }

  pub(super) fn decode_data_url_bytes(raw_url: &str) -> Option<(String, Vec<u8>)> {
    use base64::Engine as _;
    let rest = raw_url.trim().strip_prefix("data:")?;
    let (meta, payload) = rest.split_once(',')?;
    if !meta.to_ascii_lowercase().contains(";base64") {
      return None;
    }
    let mime = meta
      .split(';')
      .next()
      .map(str::trim)
      .filter(|s| !s.is_empty())
      .unwrap_or("application/octet-stream")
      .to_string();
    if payload.len() > 70_000_000 {
      return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
      .decode(payload.trim())
      .ok()?;
    Some((mime, bytes))
  }

  pub(super) fn extract_utf8_text_preview(
    bytes: &[u8],
    mime: Option<&str>,
    name: Option<&str>,
    url: &str,
  ) -> Option<String> {
    if !crate::protocol_client::is_text_previewable(mime, name, url) {
      return None;
    }
    let slice = if bytes.len() > 32 * 1024 {
      &bytes[..32 * 1024]
    } else {
      bytes
    };
    let text = String::from_utf8_lossy(slice);
    let ctrl_count = text
      .chars()
      .take(512)
      .filter(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
      .count();
    if ctrl_count > 6 {
      return None;
    }
    let clipped: String = text.chars().take(16 * 1024).collect();
    if clipped.trim().is_empty() {
      None
    } else {
      Some(clipped)
    }
  }

  #[cfg(test)]
  pub(super) fn should_send_cookie_for_media_url(provider_id: &ProviderId, target_url: &str) -> bool {
    crate::protocol_client::is_provider_first_party_media_url(provider_id, target_url)
  }

  /// Indeks samping nama cache yang dirujuk shared_files grup.
  /// Prune tidak boleh menghapus berkas bersama yang masih dirujuk,
  /// walau pemanggil prune tidak memegang store.
  fn shared_cache_index_path(cache_dir: &Path) -> PathBuf {
    cache_dir.join(".shared-files-protected.json")
  }

  pub(super) fn read_protected_shared_cache_names(cache_dir: &Path) -> HashSet<String> {
    let Ok(raw) = std::fs::read_to_string(Self::shared_cache_index_path(cache_dir)) else {
      return HashSet::new();
    };
    serde_json::from_str::<Vec<String>>(&raw)
      .unwrap_or_default()
      .into_iter()
      .collect()
  }

  pub(super) fn protect_shared_cache_names(cache_dir: &Path, names: &[String]) {
    if names.is_empty() {
      return;
    }
    let mut protected = Self::read_protected_shared_cache_names(cache_dir);
    let before = protected.len();
    for name in names {
      let base = name.trim().rsplit(['/', '\\']).next().unwrap_or("").trim();
      if !base.is_empty() {
        protected.insert(base.to_string());
      }
    }
    if protected.len() == before {
      return;
    }
    let _ = std::fs::create_dir_all(cache_dir);
    let mut list: Vec<String> = protected.into_iter().collect();
    list.sort();
    if let Ok(raw) = serde_json::to_string(&list) {
      let _ = std::fs::write(Self::shared_cache_index_path(cache_dir), raw);
    }
  }

  /// Sinkronkan indeks terlindungi dari seluruh shared_files di store.
  pub(super) fn sync_protected_shared_cache(&self, locked: &InnerState) {
    let names: Vec<String> = locked
      .store
      .group_chats
      .iter()
      .flat_map(|g| g.shared_files.iter())
      .filter_map(|f| f.local_path.clone())
      .collect();
    Self::protect_shared_cache_names(&locked.app_data_dir.join("media_cache"), &names);
  }

  pub(super) fn prune_media_cache_dir(cache_dir: &Path) {
    let protected = Self::read_protected_shared_cache_names(cache_dir);
    let Ok(rd) = std::fs::read_dir(cache_dir) else {
      return;
    };
    let mut entries: Vec<(std::path::PathBuf, u64, std::time::SystemTime)> = Vec::new();
    let mut total_bytes: u64 = 0;
    for ent in rd.flatten() {
      let path = ent.path();
      // Berkas yang dirujuk shared_files dan indeksnya sendiri tidak
      // pernah di-prune.
      if ent.file_name().to_string_lossy().starts_with('.')
        || protected.contains(&ent.file_name().to_string_lossy().to_string())
      {
        continue;
      }
      let Ok(meta) = ent.metadata() else {
        continue;
      };
      if !meta.is_file() {
        continue;
      }
      let len = meta.len();
      let modified = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
      total_bytes = total_bytes.saturating_add(len);
      entries.push((path, len, modified));
    }
    if entries.len() <= 400 && total_bytes <= 300 * 1024 * 1024 {
      return;
    }
    entries.sort_by_key(|(_, _, modified)| *modified);
    let recent_cutoff = std::time::SystemTime::now()
      .checked_sub(std::time::Duration::from_secs(10 * 60))
      .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
    let mut remaining_count = entries.len();
    for (path, len, modified) in entries {
      if remaining_count <= 300 && total_bytes <= 200 * 1024 * 1024 {
        break;
      }
      if modified > recent_cutoff {
        continue;
      }
      if std::fs::remove_file(&path).is_ok() {
        remaining_count = remaining_count.saturating_sub(1);
        total_bytes = total_bytes.saturating_sub(len);
      }
    }
  }

  /// Unduh + cache media http(s) secara paralel terbatas (maks 3
  /// bersamaan), hasil per berkas: satu berkas gagal tidak menggagalkan
  /// berkas lain dan placeholder-nya dipertahankan agar bisa dicoba
  /// lagi lazy saat anggota penerima membutuhkannya. Urutan hasil sama
  /// dengan urutan masukan (maks 10). Data URL ditulis lokal tanpa
  /// jaringan; URL hasil tidak pernah berupa data URL inline.
  pub(super) async fn cache_group_media_attachments(
    app_data_dir: &Path,
    provider_id: &ProviderId,
    proxy_url: Option<&Url>,
    cookie_header: &str,
    items: Vec<GroupMediaAttachment>,
  ) -> Vec<GroupMediaAttachment> {
    if items.is_empty() {
      return items;
    }
    let cache_dir = app_data_dir.join("media_cache");
    let _ = std::fs::create_dir_all(&cache_dir);
    let semaphore = Arc::new(tokio::sync::Semaphore::new(3));
    let jobs = items
      .into_iter()
      .take(10)
      .map(|item| {
        let semaphore = Arc::clone(&semaphore);
        let cache_dir = cache_dir.clone();
        let app_data_dir = app_data_dir.to_path_buf();
        let provider_id = provider_id.clone();
        let proxy_url = proxy_url.cloned();
        let cookie_header = cookie_header.to_string();
        async move {
          // Permit hanya untuk unduh jaringan; berkas yang sudah lokal
          // atau data URL tidak menahan antrean unduhan.
          let _permit = if Self::media_needs_download(&item) {
            semaphore.acquire_owned().await.ok()
          } else {
            None
          };
          Self::cache_one_group_media_attachment(
            &app_data_dir,
            &cache_dir,
            &provider_id,
            proxy_url.as_ref(),
            &cookie_header,
            item,
          )
          .await
        }
      })
      .collect::<Vec<_>>();
    let results = futures_util::future::join_all(jobs).await;
    let mut wrote_file = false;
    let mut out = Vec::with_capacity(results.len());
    for (item, wrote) in results {
      wrote_file |= wrote;
      out.push(item);
    }
    if wrote_file {
      Self::prune_media_cache_dir(&cache_dir);
    }
    out
  }

  /// Cache satu berkas media. Kembalikan (media, menulis_berkas_baru).
  async fn cache_one_group_media_attachment(
    app_data_dir: &Path,
    cache_dir: &Path,
    provider_id: &ProviderId,
    proxy_url: Option<&Url>,
    cookie_header: &str,
    mut item: GroupMediaAttachment,
  ) -> (GroupMediaAttachment, bool) {
    if item
      .local_path
      .as_deref()
      .map(str::trim)
      .filter(|p| !p.is_empty())
      .is_some()
    {
      Self::strip_inline_data_url(&mut item);
      return (item, false);
    }
    let trimmed_url = item.url.trim().to_string();
    if trimmed_url.starts_with("data:") {
      return Self::cache_data_url_media(app_data_dir, item);
    }
    if !trimmed_url.starts_with("http://") && !trimmed_url.starts_with("https://") {
      return (item, false);
    }
    let mut fetched_mime = item.mime_type.clone();
    let mut bytes_opt: Option<Vec<u8>> = None;
    if let Some(mut response) = crate::protocol_client::fetch_media_response(
      proxy_url,
      provider_id,
      cookie_header,
      &trimmed_url,
    )
    .await
    {
      if let Some(content_type) = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.split(';').next().unwrap_or(value).trim().to_string())
        .filter(|value| !value.is_empty())
      {
        fetched_mime = Some(content_type);
      }
      if item.name.is_none() {
        if let Some(disposition) = response
          .headers()
          .get(reqwest::header::CONTENT_DISPOSITION)
          .and_then(|value| value.to_str().ok())
        {
          if let Some(index) = disposition.to_ascii_lowercase().find("filename=") {
            let name = disposition[index + 9..]
              .split(';')
              .next()
              .unwrap_or("")
              .trim()
              .trim_matches(['"', '\''])
              .trim();
            if !name.is_empty() {
              item.name = Some(name.to_string());
            }
          }
        }
      }
      let max_bytes = if item.kind == "image" { 10 } else { 25 } * 1024 * 1024;
      bytes_opt = crate::protocol_client::read_media_bytes(&mut response, max_bytes).await;
    }
    let Some(bytes) = bytes_opt else {
      // Gagal unduh: placeholder metadata + URL jarak jauh tetap ada.
      return (item, false);
    };
    let refined_kind = crate::protocol_client::classify_media_kind(
      &trimmed_url,
      fetched_mime.as_deref(),
      item.name.as_deref(),
    );
    if item.kind == "file" || refined_kind != "file" {
      item.kind = refined_kind.to_string();
    }
    let ext = Self::safe_media_cache_ext(fetched_mime.as_deref(), item.name.as_deref(), &trimmed_url);
    let cache_name = format!("{}.{}", Uuid::new_v4().simple(), ext);
    if std::fs::write(cache_dir.join(&cache_name), &bytes).is_err() {
      return (item, false);
    }
    item.local_path = Some(cache_name);
    item.size_bytes = Some(bytes.len() as u64);
    item.mime_type = fetched_mime.clone();
    if item.text_preview.is_none() {
      item.text_preview = Self::extract_utf8_text_preview(
        &bytes,
        fetched_mime.as_deref(),
        item.name.as_deref(),
        &trimmed_url,
      );
    }
    // url tetap tautan http(s) jarak jauh (bukan data URL inline):
    // snapshot membawa metadata + local_path + tautan itu saja.
    item.url = trimmed_url;
    (item, true)
  }

  #[cfg(desktop)]
  pub(super) fn format_cached_attachment_paths(
    app_data_dir: &std::path::Path,
    media: &[GroupMediaAttachment],
    include_cached: bool,
  ) -> Option<String> {
    if media.is_empty() {
      return None;
    }
    let cache_dir = app_data_dir.join("media_cache");
    let lines: Vec<String> = media
      .iter()
      .filter_map(|m| {
        let disp_name = m.name.as_deref().unwrap_or("附件");
        let mime = m.mime_type.as_deref().unwrap_or("application/octet-stream");
        if let Some(abs_path) = m
          .text_preview
          .as_deref()
          .and_then(|s| s.strip_prefix("本地大文件路径："))
          .map(str::trim)
          .filter(|s| !s.is_empty())
        {
          return Some(format!(
            "- {} ({}, {}, 未经 Base64 上传，请使用本地工具读取) => {}",
            disp_name, m.kind, mime, abs_path
          ));
        }
        if !include_cached {
          return None;
        }
        let local_name = m.local_path.as_deref()?.trim();
        if local_name.is_empty() {
          return None;
        }
        let abs = cache_dir.join(local_name);
        Some(format!(
          "- {} ({}, {}) => {}",
          disp_name,
          m.kind,
          mime,
          abs.display()
        ))
      })
      .collect();
    if lines.is_empty() {
      None
    } else {
      Some(format!("[本地附件文件路径]\n{}", lines.join("\n")))
    }
  }

  pub(super) fn cache_user_upload_attachments(
    app_data_dir: &std::path::Path,
    atts: &[crate::protocol_client::DirectUploadAttachment],
  ) -> Result<Vec<GroupMediaAttachment>, String> {
    use base64::Engine as _;
    let cache_dir = app_data_dir.join("media_cache");
    let _ = std::fs::create_dir_all(&cache_dir);
    let mut out = Vec::with_capacity(atts.len());
    for att in atts {
      let raw_mime = att.mime_type.trim();
      let mime_opt = if raw_mime.is_empty() {
        None
      } else {
        Some(raw_mime)
      };
      let kind = crate::protocol_client::classify_media_kind("", mime_opt, Some(&att.name));
      if att.data_base64.trim().is_empty() {
        if let Some(ref abs_path) = att.local_path.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
          let fallback_ext = Self::safe_media_cache_ext(mime_opt, Some(&att.name), &att.name);
          let resolved_mime = mime_opt
            .map(ToString::to_string)
            .unwrap_or_else(|| Self::mime_from_cache_filename(&format!("file.{fallback_ext}")).to_string());
          out.push(GroupMediaAttachment {
            kind: kind.to_string(),
            url: String::new(),
            mime_type: Some(resolved_mime),
            name: Some(att.name.clone()),
            local_path: None,
            text_preview: Some(format!("本地大文件路径：{abs_path}")),
            size_bytes: Some(att.size as u64),
            sync_blob_sha256: None,
          });
          continue;
        }
      }
      let bytes = base64::engine::general_purpose::STANDARD
        .decode(att.data_base64.trim())
        .map_err(|e| format!("解析上传附件「{}」失败: {e}", att.name))?;
      let ext = Self::safe_media_cache_ext(mime_opt, Some(&att.name), &att.name);
      let cache_name = format!("{}.{}", Uuid::new_v4().simple(), ext);
      let cache_path = cache_dir.join(&cache_name);
      std::fs::write(&cache_path, &bytes).map_err(|e| format!("缓存上传附件「{}」失败: {e}", att.name))?;
      let text_preview = att
        .extracted_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(1_500).collect::<String>())
        .or_else(|| Self::extract_utf8_text_preview(&bytes, mime_opt, Some(&att.name), &att.name))
        .or_else(|| crate::doc_extract::extract_attachment_text(att))
        .map(|s| s.chars().take(1_500).collect::<String>());
      let resolved_mime = mime_opt
        .map(ToString::to_string)
        .unwrap_or_else(|| Self::mime_from_cache_filename(&cache_name).to_string());
      // Tanpa data URL inline (lihat extract_and_cache di atas).
      out.push(GroupMediaAttachment {
        kind: kind.to_string(),
        url: String::new(),
        mime_type: Some(resolved_mime),
        name: Some(att.name.clone()),
        local_path: Some(cache_name),
        text_preview,
        size_bytes: Some(bytes.len() as u64),
        sync_blob_sha256: None,
      });
    }
    if out.iter().any(|m| m.local_path.is_some()) {
      Self::prune_media_cache_dir(&cache_dir);
    }
    Ok(out)
  }

  pub(super) async fn should_attach_user_uploads_for_msg(
    &self,
    group_id: &str,
    msg_id: &str,
    hop_depth: u8,
    has_handoff_attachment: bool,
  ) -> bool {
    if has_handoff_attachment {
      return false;
    }
    // Ruang saling chat: lampiran pengguna DAN media gambar/video hasil
    // akun sebelumnya diteruskan ke giliran berikutnya (semua hop).
    let _ = hop_depth;
    if true {
      return true;
    }
    if hop_depth == 1 {
      let locked = self.inner.lock().await;
      return locked
        .store
        .group_chats
        .iter()
        .find(|g| g.id == group_id)
        .and_then(|g| g.messages.iter().find(|m| m.id == msg_id))
        .and_then(|m| m.stage_label.as_deref())
        .is_some_and(|lbl| lbl.starts_with("指挥派单 · R1"));
    }
    false
  }

  pub(super) fn load_cached_attachments_from_media(
    app_data_dir: &std::path::Path,
    items: &[GroupMediaAttachment],
  ) -> Vec<(crate::protocol_client::DirectUploadAttachment, std::path::PathBuf)> {
    Self::load_cached_attachments_report(app_data_dir, items).0
  }

  /// Sama seperti load_cached_attachments_from_media, tetapi kegagalan
  /// (cache hilang, nama tidak valid, terlalu besar, belum ter-cache)
  /// dilaporkan, bukan dilewati diam-diam.
  pub(super) fn load_cached_attachments_report(
    app_data_dir: &std::path::Path,
    items: &[GroupMediaAttachment],
  ) -> (
    Vec<(crate::protocol_client::DirectUploadAttachment, std::path::PathBuf)>,
    Vec<String>,
  ) {
    use base64::Engine as _;
    let mut failures: Vec<String> = Vec::new();
    if items.is_empty() {
      return (Vec::new(), failures);
    }
    let cache_dir = app_data_dir.join("media_cache");
    let mut out = Vec::new();
    for item in items {
      let disp_name = item
        .name
        .clone()
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "berkas".to_string());
      let Some(ref local_name) = item.local_path else {
        let raw_abs = item
          .text_preview
          .as_deref()
          .and_then(|s| s.strip_prefix("本地大文件路径："))
          .map(str::trim)
          .filter(|s| !s.is_empty());
        match raw_abs {
          Some(raw_abs) => {
            #[cfg(desktop)]
            {
              let abs_path = std::path::PathBuf::from(raw_abs);
              match std::fs::metadata(&abs_path) {
                Ok(meta) if meta.is_file() => {
                  let name = item
                    .name
                    .clone()
                    .or_else(|| {
                      abs_path
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                    })
                    .unwrap_or_else(|| "file.bin".to_string());
                  let mime_type = item
                    .mime_type
                    .clone()
                    .unwrap_or_else(|| Self::mime_from_cache_filename(&name).to_string());
                  let mut att = crate::protocol_client::DirectUploadAttachment {
                    name,
                    mime_type,
                    size: meta.len() as usize,
                    data_base64: String::new(),
                    local_path: Some(raw_abs.to_string()),
                    extracted_text: None,
                  };
                  att.extracted_text = crate::doc_extract::extract_attachment_text(&att);
                  out.push((att, abs_path));
                }
                _ => failures.push(format!(
                  "{disp_name}: berkas lokal {raw_abs} tidak ditemukan, tidak terkirim"
                )),
              }
            }
            #[cfg(not(desktop))]
            failures.push(format!(
              "{disp_name}: berkas path-only desktop tidak bisa dibaca di perangkat ini, tidak terkirim"
            ));
          }
          None => failures.push(format!(
            "{disp_name}: belum ter-cache lokal (hanya tautan), tidak terkirim sebagai berkas"
          )),
        }
        continue;
      };
      if Self::validate_media_cache_filename(local_name).is_err() {
        failures.push(format!("{disp_name}: nama cache tidak valid, tidak terkirim"));
        continue;
      }
      let path = cache_dir.join(local_name);
      let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) => {
          failures.push(format!(
            "{disp_name}: cache berkas hilang/tidak terbaca ({err}), tidak terkirim"
          ));
          continue;
        }
      };
      if bytes.len() > 50 * 1024 * 1024 {
        failures.push(format!(
          "{disp_name}: berkas melebihi 50MB, tidak terkirim sebagai lampiran"
        ));
        continue;
      }
      let name = item.name.clone().unwrap_or_else(|| local_name.clone());
      let mime_type = item
        .mime_type
        .clone()
        .unwrap_or_else(|| Self::mime_from_cache_filename(local_name).to_string());
      let mut att = crate::protocol_client::DirectUploadAttachment {
        name,
        mime_type,
        size: bytes.len(),
        data_base64: base64::engine::general_purpose::STANDARD.encode(&bytes),
        local_path: Some(path.to_string_lossy().to_string()),
        extracted_text: None,
      };
      // Teks ekstrak penuh diekstrak ulang dari bytes cache; pratinjau
      // UI 1.500 char (text_preview) hanya cadangan terakhir.
      att.extracted_text = crate::doc_extract::extract_attachment_text(&att).or_else(|| {
        item
          .text_preview
          .as_deref()
          .map(str::trim)
          .filter(|s| !s.is_empty() && !s.starts_with("本地大文件路径："))
          .map(ToString::to_string)
      });
      out.push((att, path));
    }
    (out, failures)
  }

  /// Segarkan item placeholder dari media pesan di store (hasil unduh
  /// latar belakang), dicocokkan per URL jarak jauh.
  async fn refresh_media_items_from_store(
    &self,
    group_id: &str,
    msg_id: &str,
    items: &mut [GroupMediaAttachment],
    indices: &[usize],
  ) {
    if indices.is_empty() {
      return;
    }
    let stored_media = {
      let locked = self.inner.lock().await;
      locked
        .store
        .group_chats
        .iter()
        .find(|g| g.id == group_id)
        .and_then(|g| g.messages.iter().find(|m| m.id == msg_id))
        .map(|m| m.media.clone())
        .unwrap_or_default()
    };
    for idx in indices {
      let Some(item) = items.get_mut(*idx) else {
        continue;
      };
      if let Some(stored) = stored_media
        .iter()
        .find(|m| !m.url.is_empty() && m.url.trim() == item.url.trim())
      {
        *item = stored.clone();
      }
    }
  }

  /// Normalisasi teks untuk pencocokan penyebutan nama berkas:
  /// huruf kecil, pemisah `_`/`-` menjadi spasi (pengguna sering
  /// menulis "laporan akhir" untuk `laporan_akhir.pdf`).
  fn normalize_attachment_mention_text(raw: &str) -> String {
    raw.trim()
      .to_lowercase()
      .chars()
      .map(|c| if c == '_' || c == '-' { ' ' } else { c })
      .collect()
  }

  /// Apakah `needle` muncul di `haystack` sebagai kata/frasa utuh
  /// (bukan potongan kata lain, mis. "data" di dalam "database").
  fn mention_contains_word(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
      return false;
    }
    let mut start = 0usize;
    while let Some(pos) = haystack[start..].find(needle) {
      let begin = start + pos;
      let end = begin + needle.len();
      let before_ok = haystack[..begin]
        .chars()
        .next_back()
        .is_none_or(|c| !c.is_alphanumeric());
      let after_ok = haystack[end..]
        .chars()
        .next()
        .is_none_or(|c| !c.is_alphanumeric());
      if before_ok && after_ok {
        return true;
      }
      start = begin + needle.chars().next().map_or(1, |c| c.len_utf8());
    }
    false
  }

  /// Berkas bersama lama hanya relevan bila namanya disebut di utas
  /// sekarang: nama penuh (dengan ekstensi) atau nama tanpa ekstensi
  /// yang cukup khas (minimal 4 karakter) disebut sebagai kata utuh.
  pub(super) fn shared_file_mentioned_in(name: &str, texts: &[&str]) -> bool {
    let normalized_name = Self::normalize_attachment_mention_text(name);
    if normalized_name.is_empty() {
      return false;
    }
    let stem = normalized_name
      .rsplit_once('.')
      .map(|(stem, _)| stem.trim())
      .filter(|stem| stem.chars().count() >= 4);
    texts.iter().any(|text| {
      let normalized_text = Self::normalize_attachment_mention_text(text);
      Self::mention_contains_word(&normalized_text, &normalized_name)
        || stem.is_some_and(|stem| Self::mention_contains_word(&normalized_text, stem))
    })
  }

  /// shared_files versi terakhir per nama yang namanya disebut di
  /// utas sekarang, urut waktu dibuat. Berkas lama yang tidak
  /// disebut tidak ikut lampiran otomatis. Izin "owner" tetap
  /// dikembalikan agar pemanggil bisa melaporkan penahanannya.
  pub(super) fn mentioned_shared_files<'a>(
    shared_files: &'a [GroupSharedFile],
    texts: &[&str],
  ) -> Vec<&'a GroupSharedFile> {
    let mut latest_by_name: HashMap<&str, &GroupSharedFile> = HashMap::new();
    for f in shared_files {
      let replace = latest_by_name
        .get(f.name.as_str())
        .is_none_or(|cur| f.version >= cur.version);
      if replace {
        latest_by_name.insert(f.name.as_str(), f);
      }
    }
    let mut mentioned: Vec<&GroupSharedFile> = latest_by_name
      .into_values()
      .filter(|f| Self::shared_file_mentioned_in(&f.name, texts))
      .collect();
    mentioned.sort_by_key(|f| f.created_at_ms);
    mentioned
  }

  /// Isi catatan sistem lampiran: peringatan batas/kegagalan
  /// lampiran berdiri sendiri, bukan ditempel ke balasan anggota
  /// (yang ikut dicerminkan ke Telegram). Baris dobel dibuang.
  pub(super) fn attachment_system_note_content(notices: &[String]) -> Option<String> {
    let mut lines: Vec<&str> = Vec::new();
    for notice in notices {
      for line in notice.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if !lines.contains(&line) {
          lines.push(line);
        }
      }
    }
    if lines.is_empty() {
      None
    } else {
      Some(format!("Catatan sistem lampiran:\n{}", lines.join("\n")))
    }
  }

  pub(super) fn is_attachment_system_note(
    message: &GroupChatMessage,
    user_msg_id: &str,
    content: &str,
  ) -> bool {
    message.role == "system"
      && message.reply_to_id.as_deref() == Some(user_msg_id)
      && message.content == content
  }

  /// Tempel peringatan lampiran sebagai pesan sistem terpisah di
  /// grup (role "system", tanpa pengirim anggota): terlihat di
  /// aplikasi, tidak menjadi balasan anggota, dan tidak dicerminkan
  /// ke Telegram (cermin hanya untuk pesan assistant yang Done).
  /// Isi yang sama untuk putaran yang sama hanya dicatat sekali,
  /// walau beberapa anggota memuat lampiran yang sama.
  pub(super) async fn append_group_attachment_system_note(
    &self,
    app: &AppHandle,
    group_id: &str,
    user_msg_id: &str,
    notices: &[String],
  ) {
    let Some(content) = Self::attachment_system_note_content(notices) else {
      return;
    };
    let snap = {
      let mut locked = self.inner.lock().await;
      let Some(g_idx) = locked.store.group_chats.iter().position(|g| g.id == group_id) else {
        return;
      };
      if locked.store.group_chats[g_idx]
        .messages
        .iter()
        .any(|m| Self::is_attachment_system_note(m, user_msg_id, &content))
      {
        return;
      }
      let topic_id = locked.store.group_chats[g_idx]
        .messages
        .iter()
        .find(|m| m.id == user_msg_id)
        .and_then(|m| m.topic_id.clone());
      let note_id = Uuid::new_v4().hyphenated().to_string();
      locked.store.group_chats[g_idx].messages.push(GroupChatMessage {
        id: note_id.clone(),
        role: "system".to_string(),
        sender: None,
        sender_name: "Sistem".to_string(),
        content,
        created_at_ms: now_ms(),
        status: GroupReplyStatus::Done,
        reply_to_id: Some(user_msg_id.to_string()),
        kind: GroupMessageKind::Announcement,
        topic_id,
        ..Default::default()
      });
      if locked.persist_message(&note_id).is_err() {
        locked.store.group_chats[g_idx]
          .messages
          .retain(|m| m.id != note_id);
        return;
      }
      Self::snapshot_from_locked(&locked)
    };
    self.emit_snapshot(app, &snap);
  }

  /// Lampiran otomatis untuk satu giliran anggota, dibatasi pada
  /// media pesan/utas sekarang. Sumber, berurutan:
  /// 1. media pesan pengguna giliran ini,
  /// 2. media pesan yang dikutip pengguna dan pesan pemicu giliran
  ///    anggota ini (reply_to placeholder-nya),
  /// 3. media hasil AI (semua jenis, bukan hanya visual) dari
  ///    putaran yang sama (task.user_msg_id sama),
  /// 4. shared_files lama versi terakhir per nama HANYA bila namanya
  ///    disebut di utas sekarang (pesan pengguna, kutipan, pemicu,
  ///    atau balasan anggota putaran yang sama).
  /// Berkas bersama lama yang tidak disebut tidak diunggah otomatis.
  /// Berkas berizin "owner" tidak diteruskan (dilaporkan). Dedup
  /// opened_by hanya untuk sumber otomatis putaran yang sama;
  /// lampiran yang ditunjuk/disebut secara eksplisit dikirim lagi
  /// karena memang dibutuhkan pada giliran ini.
  pub(super) async fn load_user_turn_attachments(
    self: &Arc<Self>,
    app: &AppHandle,
    group_id: &str,
    user_msg_id: &str,
    member_msg_id: &str,
    member_key: &AccountKey,
  ) -> TurnAttachments {
    let (app_data_dir, items, item_sources, shared_ids, blocked_owner, mut failures) = {
      let locked = self.inner.lock().await;
      self.sync_protected_shared_cache(&locked);
      let Some(grp) = locked.store.group_chats.iter().find(|g| g.id == group_id) else {
        return TurnAttachments::default();
      };
      // Peta local_path -> shared file (versi tertinggi bila dobel).
      let shared_by_path: HashMap<&str, &GroupSharedFile> = {
        let mut map: HashMap<&str, &GroupSharedFile> = HashMap::new();
        for f in &grp.shared_files {
          if let Some(lp) = f
            .local_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
          {
            let replace = map.get(lp).is_none_or(|cur| f.version >= cur.version);
            if replace {
              map.insert(lp, f);
            }
          }
        }
        map
      };
      let mut items: Vec<GroupMediaAttachment> = Vec::new();
      // Sumber tiap item (id pesan + pengirim) untuk unduh lazy:
      // placeholder http(s) baru diunduh saat anggota penerima ini
      // benar-benar membutuhkannya, dengan kredensial pengirimnya.
      let mut item_sources: Vec<Option<(String, Option<AccountKey>)>> = Vec::new();
      let mut shared_ids: Vec<(String, String)> = Vec::new();
      let mut blocked_owner: Vec<String> = Vec::new();
      let mut failures: Vec<String> = Vec::new();
      let mut seen_paths: HashSet<String> = HashSet::new();
      let mut seen_remote_urls: HashSet<String> = HashSet::new();

      // Teks utas sekarang untuk menentukan berkas bersama lama yang
      // disebut: pesan pengguna, pesan yang dikutipnya, pesan
      // pemicu giliran anggota ini, dan balasan anggota lain pada
      // putaran yang sama.
      let user_msg = grp
        .messages
        .iter()
        .find(|m| m.id == user_msg_id && m.role == "user");
      let quoted_msg = user_msg
        .and_then(|um| um.reply_to_id.as_deref())
        .and_then(|rid| grp.messages.iter().find(|m| m.id == rid));
      let trigger_msg = grp
        .messages
        .iter()
        .find(|m| m.id == member_msg_id)
        .and_then(|m| m.reply_to_id.as_deref())
        .filter(|rid| *rid != user_msg_id)
        .and_then(|rid| grp.messages.iter().find(|m| m.id == rid));
      let mut thread_texts: Vec<&str> = Vec::new();
      if let Some(um) = user_msg {
        thread_texts.push(um.content.as_str());
      }
      if let Some(qm) = quoted_msg {
        thread_texts.push(qm.content.as_str());
      }
      if let Some(tm) = trigger_msg {
        thread_texts.push(tm.content.as_str());
      }
      for m in grp.messages.iter().filter(|m| {
        m.role == "assistant"
          && m.task
            .as_ref()
            .is_some_and(|t| t.user_msg_id == user_msg_id)
          && !m.content.trim().is_empty()
      }) {
        thread_texts.push(m.content.as_str());
      }

      // 1+2+3: media pesan pengguna, kutipan/pemicu (eksplisit), dan
      // media AI putaran yang sama. Bendera terakhir menandai sumber
      // eksplisit yang melewati dedup opened_by.
      let mut candidates: Vec<(GroupMediaAttachment, String, Option<AccountKey>, bool)> =
        Vec::new();
      if let Some(um) = user_msg {
        candidates.extend(
          um.media
            .iter()
            .cloned()
            .map(|att| (att, um.id.clone(), um.sender.clone(), true)),
        );
      }
      for explicit_msg in [quoted_msg, trigger_msg].into_iter().flatten() {
        candidates.extend(
          explicit_msg
            .media
            .iter()
            .cloned()
            .map(|att| (att, explicit_msg.id.clone(), explicit_msg.sender.clone(), true)),
        );
      }
      for m in grp.messages.iter().filter(|m| {
        m.role != "user"
          && m.role != "system"
          && m.task
            .as_ref()
            .is_some_and(|t| t.user_msg_id == user_msg_id)
          && !m.media.is_empty()
          // Hasil anggota ini sendiri tidak diunggah balik kepadanya.
          && m.sender.as_ref() != Some(member_key)
      }) {
        candidates.extend(
          m.media
            .iter()
            .cloned()
            .map(|att| (att, m.id.clone(), m.sender.clone(), false)),
        );
      }
      for (att, source_msg_id, source_sender, explicit) in candidates {
        if Self::media_needs_download(&att) && !seen_remote_urls.insert(att.url.trim().to_string())
        {
          continue;
        }
        let path_key = att
          .local_path
          .as_deref()
          .map(str::trim)
          .filter(|s| !s.is_empty())
          .map(ToString::to_string);
        if let Some(ref pk) = path_key {
          if !seen_paths.insert(pk.clone()) {
            continue;
          }
          if let Some(shared) = shared_by_path.get(pk.as_str()) {
            if shared.permission == "owner" {
              blocked_owner.push(shared.name.clone());
              continue;
            }
            if !explicit && shared.opened_by.contains(member_key) {
              // Versi ini sudah diterima anggota pada giliran lalu;
              // sumber eksplisit (ditunjuk/dikutip) tetap dikirim.
              continue;
            }
            if !shared_ids.iter().any(|(id, _)| id == &shared.id) {
              shared_ids.push((shared.id.clone(), pk.clone()));
            }
          }
        }
        items.push(att);
        item_sources.push(Some((source_msg_id, source_sender)));
      }

      // 4: shared_files lama hanya bila namanya disebut di utas
      // sekarang. Penyebutan eksplisit melewati dedup opened_by;
      // berkas owner yang disebut tetap ditahan dan dilaporkan.
      // Berkas yang disebut tetapi belum ter-cache lokal tetap masuk
      // daftar agar kegagalannya dilaporkan, bukan dilewati diam-diam.
      for f in Self::mentioned_shared_files(&grp.shared_files, &thread_texts) {
        let lp = f
          .local_path
          .as_deref()
          .map(str::trim)
          .filter(|s| !s.is_empty());
        if let Some(lp) = lp {
          if seen_paths.contains(lp) {
            continue;
          }
        }
        if f.permission == "owner" {
          if !blocked_owner.contains(&f.name) {
            blocked_owner.push(f.name.clone());
          }
          continue;
        }
        if let Some(lp) = lp {
          seen_paths.insert(lp.to_string());
          if !shared_ids.iter().any(|(id, _)| id == &f.id) {
            shared_ids.push((f.id.clone(), lp.to_string()));
          }
        }
        items.push(GroupMediaAttachment {
          kind: if f.kind.trim().is_empty() {
            "file".to_string()
          } else {
            f.kind.clone()
          },
          url: f.url.clone(),
          mime_type: f.mime_type.clone(),
          name: Some(f.name.clone()),
          local_path: lp.map(ToString::to_string),
          text_preview: None,
          size_bytes: f.size_bytes,
          sync_blob_sha256: None,
        });
        item_sources.push(None);
      }

      if items.len() > 8 {
        for extra in items.drain(8..) {
          failures.push(format!(
            "{}: melebihi batas 8 lampiran per giliran, tidak terkirim",
            extra.name.as_deref().unwrap_or("berkas")
          ));
        }
        item_sources.truncate(8);
        // shared_ids untuk berkas yang terpotong tidak ditandai dibuka.
        let kept_paths: HashSet<&str> = items
          .iter()
          .filter_map(|i| i.local_path.as_deref())
          .collect();
        shared_ids.retain(|(_, lp)| kept_paths.contains(lp.as_str()));
      }
      (
        locked.app_data_dir.clone(),
        items,
        item_sources,
        shared_ids,
        blocked_owner,
        failures,
      )
    };
    let mut items = items;
    let mut item_sources = item_sources;
    let mut shared_ids = shared_ids;
    let mut blocked_owner = blocked_owner;
    // Unduh lazy per pesan sumber, hanya berkas yang lolos batas dan
    // benar-benar akan diteruskan ke anggota penerima ini. Bila unduh
    // latar belakang pesan itu sedang berjalan, tunggu hasilnya dan
    // pakai cache-nya; bila belum/tidak berjalan, unduh di sini
    // (paralel maks 3, hasil dibangun ulang per berkas) lalu perbarui
    // pesan + shared_files agar giliran berikutnya tinggal memakai
    // cache. Kegagalan per berkas membiarkan placeholder-nya, yang
    // kemudian dilaporkan load_cached_attachments_report.
    let mut source_msg_ids: Vec<String> = Vec::new();
    for source in item_sources.iter().flatten() {
      if !source_msg_ids.contains(&source.0) {
        source_msg_ids.push(source.0.clone());
      }
    }
    for source_msg_id in source_msg_ids {
      let pending_idx = |items: &[GroupMediaAttachment],
                         sources: &[Option<(String, Option<AccountKey>)>]|
       -> Vec<usize> {
        items
          .iter()
          .enumerate()
          .filter(|(idx, item)| {
            Self::media_needs_download(item)
              && sources
                .get(*idx)
                .and_then(|s| s.as_ref())
                .is_some_and(|(mid, _)| mid == &source_msg_id)
          })
          .map(|(idx, _)| idx)
          .collect()
      };
      if pending_idx(&items, &item_sources).is_empty() {
        continue;
      }
      if Self::media_download_in_flight(group_id, &source_msg_id) {
        Self::wait_media_download(group_id, &source_msg_id).await;
        let refresh_idx = pending_idx(&items, &item_sources);
        self
          .refresh_media_items_from_store(
            group_id,
            &source_msg_id,
            &mut items,
            &refresh_idx,
          )
          .await;
      }
      let pending = pending_idx(&items, &item_sources);
      if pending.is_empty() {
        continue;
      }
      if !Self::try_claim_media_download(group_id, &source_msg_id) {
        // Unduh lain baru saja mulai; tunggu lalu ambil hasil cache-nya.
        Self::wait_media_download(group_id, &source_msg_id).await;
        self
          .refresh_media_items_from_store(group_id, &source_msg_id, &mut items, &pending)
          .await;
        continue;
      }
      let sender = pending
        .first()
        .and_then(|idx| item_sources.get(*idx))
        .and_then(|s| s.as_ref())
        .and_then(|(_, sender)| sender.clone());
      let (provider_id, proxy_url) = match &sender {
        Some(sender_key) => {
          let locked = self.inner.lock().await;
          let proxy = Self::find_group_member_account_locked(&locked, sender_key)
            .and_then(|acc| {
              Self::resolve_account_effective_proxy(&locked.store, acc)
                .ok()
                .flatten()
            });
          (sender_key.provider_id.clone(), proxy)
        }
        None => (ProviderId::muse(), None),
      };
      let cookie_header = match &sender {
        Some(sender_key) if !sender_key.provider_id.is_external() => self
          .read_protocol_cookie_header_for_key(app, &base_account_key(sender_key))
          .await
          .unwrap_or_default(),
        _ => String::new(),
      };
      let pending_items: Vec<GroupMediaAttachment> =
        pending.iter().map(|idx| items[*idx].clone()).collect();
      let cached = Self::cache_group_media_attachments(
        &app_data_dir,
        &provider_id,
        proxy_url.as_ref(),
        &cookie_header,
        pending_items,
      )
      .await;
      self
        .update_group_message_media(app, group_id, &source_msg_id, cached.clone())
        .await;
      for (idx, cached_item) in pending.iter().zip(cached) {
        items[*idx] = cached_item;
      }
      Self::release_media_download(group_id, &source_msg_id);
    }
    // Berkas yang baru ter-cache (latar belakang/lazy) kini punya
    // shared_files: catat id-nya agar opened_by ditandai sesudah
    // unggah berhasil, dan tahan yang ternyata berizin owner.
    {
      let locked = self.inner.lock().await;
      if let Some(grp) = locked.store.group_chats.iter().find(|g| g.id == group_id) {
        let mut blocked_idx: Vec<usize> = Vec::new();
        for (idx, item) in items.iter().enumerate() {
          let Some(lp) = item
            .local_path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
          else {
            continue;
          };
          let Some(shared) = grp
            .shared_files
            .iter()
            .filter(|f| f.local_path.as_deref().map(str::trim) == Some(lp))
            .max_by_key(|f| f.version)
          else {
            continue;
          };
          if shared.permission == "owner" {
            blocked_owner.push(shared.name.clone());
            blocked_idx.push(idx);
          } else if !shared.opened_by.contains(member_key)
            && !shared_ids.iter().any(|(id, _)| id == &shared.id)
          {
            shared_ids.push((shared.id.clone(), lp.to_string()));
          }
        }
        for idx in blocked_idx.into_iter().rev() {
          items.remove(idx);
          if idx < item_sources.len() {
            item_sources.remove(idx);
          }
        }
      }
    }
    let _ = &item_sources;
    let (uploads, load_failures) =
      Self::load_cached_attachments_report(&app_data_dir, &items);
    failures.extend(load_failures);
    // Berkas yang gagal dimuat tidak boleh ditandai sudah dibuka:
    // hanya id yang nama cache-nya benar-benar termuat yang dipertahankan.
    let loaded_basenames: HashSet<String> = uploads
      .iter()
      .filter_map(|(_, path)| path.file_name().map(|n| n.to_string_lossy().to_string()))
      .collect();
    let shared_file_ids: Vec<String> = shared_ids
      .into_iter()
      .filter(|(_, lp)| loaded_basenames.contains(lp))
      .map(|(id, _)| id)
      .collect();
    TurnAttachments {
      uploads,
      shared_file_ids,
      failures,
      blocked_owner,
    }
  }

  /// Tandai shared_files sudah diterima anggota (opened_by) sesudah
  /// unggahan ke anggota berhasil; juga jadi catatan dedup versi.
  pub(super) async fn mark_shared_files_opened(
    &self,
    app: &AppHandle,
    group_id: &str,
    member_key: &AccountKey,
    shared_file_ids: &[String],
  ) {
    if shared_file_ids.is_empty() {
      return;
    }
    let snap = {
      let mut locked = self.inner.lock().await;
      self.sync_protected_shared_cache(&locked);
      let Some(grp) = locked
        .store
        .group_chats
        .iter_mut()
        .find(|g| g.id == group_id)
      else {
        return;
      };
      let mut newly = 0u64;
      for f in grp
        .shared_files
        .iter_mut()
        .filter(|f| shared_file_ids.contains(&f.id))
      {
        if !f.opened_by.contains(member_key) {
          f.opened_by.push(member_key.clone());
          newly += 1;
        }
      }
      if newly == 0 {
        return;
      }
      grp.metrics.attachments_opened += newly;
      // Jalur media: hanya metadata grup yang berubah, tidak ada pesan
      // yang perlu ditulis ulang.
      let no_messages: Vec<String> = Vec::new();
      locked.persist_or_notify(MessageWrites::OnlyMany(&no_messages));
      Self::snapshot_from_locked(&locked)
    };
    self.emit_snapshot(app, &snap);
  }

  /// Penanda terlihat untuk kegagalan/penolakan lampiran. Hasilnya
  /// dicatat sebagai catatan sistem terpisah (lihat
  /// append_group_attachment_system_note), bukan ditempel ke
  /// balasan anggota, agar tidak terkesan berkas ikut terkirim dan
  /// tidak ikut dicerminkan ke Telegram.
  pub(super) fn attachment_notice(
    failures: &[String],
    blocked_owner: &[String],
  ) -> Option<String> {
    let dedup = |items: &[String]| -> Vec<String> {
      let mut out: Vec<String> = Vec::new();
      for item in items {
        if !out.contains(item) {
          out.push(item.clone());
        }
      }
      out
    };
    let failures = dedup(failures);
    let blocked_owner = dedup(blocked_owner);
    let mut parts: Vec<String> = Vec::new();
    if !failures.is_empty() {
      parts.push(format!(
        "⚠️ Lampiran tidak terkirim sebagai berkas: {}",
        failures.join("; ")
      ));
    }
    if !blocked_owner.is_empty() {
      parts.push(format!(
        "🔒 Berkas berizin owner tidak diteruskan ke anggota: {}",
        blocked_owner.join(", ")
      ));
    }
    if parts.is_empty() {
      None
    } else {
      Some(parts.join("\n"))
    }
  }

  pub(super) fn validate_media_cache_filename(raw: &str) -> Result<&str, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
      || trimmed.contains('/')
      || trimmed.contains('\\')
      || trimmed.contains("..")
      || trimmed.starts_with('.')
    {
      return Err("无效的缓存文件名".to_string());
    }
    Ok(trimmed)
  }

  pub(super) async fn ensure_media_cache_file_local(
    &self,
    app: &AppHandle,
    safe_name: &str,
  ) -> Result<PathBuf, String> {
    let (app_data_dir, blob_sha_opt, sh_cfg) = {
      let locked = self.inner.lock().await;
      let path = locked.app_data_dir.join("media_cache").join(safe_name);
      if path.exists() {
        return Ok(path);
      }
      let find_sha = |msgs: &[GroupChatMessage]| -> Option<String> {
        msgs.iter().find_map(|msg| {
          msg.media.iter().find_map(|m| {
            if m.local_path.as_deref().map(str::trim) == Some(safe_name) {
              m.sync_blob_sha256.clone()
            } else {
              None
            }
          })
        })
      };
      let sha = locked
        .store
        .group_chats
        .iter()
        .find_map(|g| find_sha(&g.messages))
        .or_else(|| {
          locked.store.cue_direct_chats.iter().find_map(|dc| {
            find_sha(&dc.messages)
              .or_else(|| dc.archived_topics.iter().find_map(|t| find_sha(&t.messages)))
          })
        })
        .or_else(|| locked.storage.find_sync_blob_sha256(safe_name));
      (
        locked.app_data_dir.clone(),
        sha,
        locked.store.settings.webdav.clone(),
      )
    };

    let path = app_data_dir.join("media_cache").join(safe_name);
    let Some(sha256) = blob_sha_opt else {
      return Err("缓存媒体文件不存在".to_string());
    };
    if sh_cfg.provider != CloudSyncProvider::SelfHosted
      || sh_cfg.url.trim().is_empty()
      || sh_cfg.auth_token.trim().is_empty()
      || sh_cfg.sync_passphrase.trim().chars().count() < 4
    {
      return Err("缓存媒体文件不存在".to_string());
    }

    let bytes = crate::self_hosted_sync::download_encrypted_blob(
      app,
      &sh_cfg.url,
      &sh_cfg.auth_token,
      &sh_cfg.sync_passphrase,
      &sha256,
    )
    .await?;
    let cache_dir = app_data_dir.join("media_cache");
    std::fs::create_dir_all(&cache_dir).map_err(|e| format!("创建媒体缓存目录失败: {e}"))?;
    let tmp_path = cache_dir.join(format!("{safe_name}.dl-{}", Uuid::new_v4().simple()));
    std::fs::write(&tmp_path, &bytes).map_err(|e| format!("写入下载媒体失败: {e}"))?;
    if std::fs::rename(&tmp_path, &path).is_err() {
      let _ = std::fs::copy(&tmp_path, &path);
      let _ = std::fs::remove_file(&tmp_path);
    }
    Self::prune_media_cache_dir(&cache_dir);
    Ok(path)
  }

  pub async fn load_cached_media(
    &self,
    app: &AppHandle,
    cache_file: String,
  ) -> Result<CachedMediaPayload, String> {
    use base64::Engine as _;
    let safe_name = Self::validate_media_cache_filename(&cache_file)?.to_string();
    let path = self.ensure_media_cache_file_local(app, &safe_name).await?;
    let meta = std::fs::metadata(&path).map_err(|_| "缓存媒体文件不存在".to_string())?;
    if meta.len() > 26 * 1024 * 1024 {
      return Err("缓存文件体积过大，请使用保存功能到本地查看".to_string());
    }
    let bytes = std::fs::read(&path).map_err(|e| format!("读取缓存媒体失败: {e}"))?;
    let mime_type = Self::mime_from_cache_filename(&safe_name).to_string();
    let text_content = Self::extract_utf8_text_preview(
      &bytes,
      Some(mime_type.as_str()),
      Some(safe_name.as_str()),
      &safe_name,
    )
    .or_else(|| {
      let tmp_att = crate::protocol_client::DirectUploadAttachment {
        name: safe_name.clone(),
        mime_type: mime_type.clone(),
        data_base64: String::new(),
        size: bytes.len(),
        local_path: Some(path.to_string_lossy().into_owned()),
        extracted_text: None,
      };
      crate::doc_extract::extract_attachment_text(&tmp_att)
    });
    Ok(CachedMediaPayload {
      filename: safe_name,
      mime_type,
      size_bytes: bytes.len() as u64,
      data_base64: base64::engine::general_purpose::STANDARD.encode(&bytes),
      text_content,
    })
  }


  fn dir_stats(dir: &Path) -> (u64, usize) {
    let mut bytes = 0u64; let mut count = 0usize;
    if let Ok(rd) = std::fs::read_dir(dir) {
      for ent in rd.flatten() {
        if let Ok(m) = ent.metadata() { if m.is_file() { bytes += m.len(); count += 1; } }
      }
    }
    (bytes, count)
  }

  pub async fn storage_report(&self) -> serde_json::Value {
    let (app_data_dir, referenced, msg_count, old_count, complete) = {
      let locked = self.inner.lock().await;
      let cutoff = crate::storage::now_ms().saturating_sub(90 * 24 * 3600 * 1000);
      // Rujukan media + hitungan pesan mencakup riwayat dingin DB
      // dan direct chat, bukan hanya jendela grup di memori.
      self.sync_protected_shared_cache(&locked);
      let (referenced, msg_count, old_count, complete) = locked
        .storage
        .referenced_media_and_group_stats(&locked.store, cutoff);
      (locked.app_data_dir.clone(), referenced, msg_count, old_count, complete)
    };
    let cache_dir = app_data_dir.join("media_cache");
    let protected = Self::read_protected_shared_cache_names(&cache_dir);
    let (media_bytes, media_count) = Self::dir_stats(&cache_dir);
    let mut unref_bytes = 0u64; let mut unref_count = 0usize;
    if complete {
    if let Ok(rd) = std::fs::read_dir(&cache_dir) {
      for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        if name.contains(".dl-") || name.starts_with('.') || protected.contains(&name) { continue; }
        if !referenced.contains(&name) {
          if let Ok(m) = ent.metadata() { if m.is_file() { unref_bytes += m.len(); unref_count += 1; } }
        }
      }
    }
    }
    let log_bytes: u64 = ["diagnostics.log", "diagnostics.log.1"].iter()
      .filter_map(|n| std::fs::metadata(app_data_dir.join(n)).ok()).map(|m| m.len()).sum();
    serde_json::json!({
      "mediaCacheBytes": media_bytes, "mediaCacheCount": media_count,
      "unreferencedBytes": unref_bytes, "unreferencedCount": unref_count,
      "logBytes": log_bytes, "groupMessageCount": msg_count, "oldGroupMessageCount": old_count,
      "referencedComplete": complete
    })
  }

  /// Pembersihan terpilih pengguna. Tidak menyentuh akun/sesi/profil.
  pub async fn cleanup_storage(
    &self,
    unreferenced_media: bool,
    all_media: bool,
    logs: bool,
    old_group_messages: bool,
  ) -> Result<serde_json::Value, String> {
    let (app_data_dir, referenced, referenced_complete, removed_messages) = {
      let mut locked = self.inner.lock().await;
      let cutoff = crate::storage::now_ms().saturating_sub(90 * 24 * 3600 * 1000);
      let mut removed_messages = 0usize;
      self.sync_protected_shared_cache(&locked);
      if old_group_messages {
        // Cek kelengkapan rujukan SEBELUM prune pesan lama.
        let (_, _, _, complete_before) = locked
          .storage
          .referenced_media_and_group_stats(&locked.store, cutoff);
        if !complete_before {
          return Err("Daftar media yang masih dipakai tidak bisa dibaca lengkap, jadi penghapusan pesan lama dibatalkan agar tidak menghapus media yang masih dirujuk.".to_string());
        }
        // Hapus juga riwayat dingin DB; store dimuat ulang dari DB
        // oleh prune agar posisi thread tetap konsisten.
        let InnerState { storage, store, .. } = &mut *locked;
        removed_messages = storage.prune_old_group_messages(store, cutoff)?;
        locked.notice = None;
      }
      let (referenced, _msg_count, _old_count, complete) = locked
        .storage
        .referenced_media_and_group_stats(&locked.store, cutoff);
      (locked.app_data_dir.clone(), referenced, complete, removed_messages)
    };
    if unreferenced_media && !all_media && !referenced_complete {
      return Err(
        "Daftar media yang masih dipakai tidak bisa dibaca lengkap, jadi pembersihan media tak terpakai dibatalkan agar tidak menghapus media yang masih dirujuk."
          .to_string(),
      );
    }
    let mut freed = 0u64; let mut removed = 0usize;
    let cache_dir = app_data_dir.join("media_cache");
    if all_media || unreferenced_media {
      // Bersihkan cache tidak menghapus shared_files + indeks pelindung,
      // termasuk mode semua cache.
      let protected = Self::read_protected_shared_cache_names(&cache_dir);
      if let Ok(rd) = std::fs::read_dir(&cache_dir) {
        for ent in rd.flatten() {
          let name = ent.file_name().to_string_lossy().to_string();
          if name.contains(".dl-") || name.starts_with('.') || protected.contains(&name) { continue; }
          if referenced.contains(&name) { continue; }
          if let Ok(m) = ent.metadata() {
            if m.is_file() && std::fs::remove_file(ent.path()).is_ok() {
              freed += m.len(); removed += 1;
            }
          }
        }
      }
    }
    if logs {
      for n in ["diagnostics.log", "diagnostics.log.1"] {
        let path = app_data_dir.join(n);
        if let Ok(m) = std::fs::metadata(&path) {
          if std::fs::remove_file(&path).is_ok() { freed += m.len(); removed += 1; }
        }
      }
    }
    Ok(serde_json::json!({
      "freedBytes": freed, "removedCount": removed,
      "removedMessages": removed_messages
    }))
  }

  pub async fn save_cached_media_to_downloads(
    &self,
    app: &AppHandle,
    cache_file: String,
    suggested_name: Option<String>,
  ) -> Result<String, String> {
    let safe_cache = Self::validate_media_cache_filename(&cache_file)?;
    let src_path = self.ensure_media_cache_file_local(app, safe_cache).await?;
    let ext = safe_cache.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("bin");
    let desired_name = suggested_name
      .as_deref()
      .map(str::trim)
      .filter(|name| !name.is_empty())
      .unwrap_or(safe_cache);
    let mut filename = Self::sanitize_download_filename(desired_name);
    if !filename.contains('.') {
      filename.push('.');
      filename.push_str(ext);
    }

    #[cfg(mobile)]
    {
      let mime_type = Self::mime_from_cache_filename(safe_cache);
      Self::save_mobile_download(app, src_path, &filename, mime_type).await
    }

    #[cfg(desktop)]
    {
      let directory = self
        .configured_download_directory()
        .or_else(|| app.path().download_dir().ok().filter(|path| path.is_dir()))
        .or_else(|| app.path().desktop_dir().ok())
        .or_else(|| app.path().app_data_dir().ok())
        .ok_or_else(|| "无法获取下载目录".to_string())?;
      let dest = tauri::async_runtime::spawn_blocking(move || {
        Self::copy_download_file(&src_path, &directory, &filename)
      })
      .await
      .map_err(|err| err.to_string())?
      .map_err(|err| format!("保存文件失败: {err}"))?;
      let _ = platform::reveal_path_in_file_manager(&dest);
      Ok(dest.to_string_lossy().into_owned())
    }
  }

  #[cfg(mobile)]
  pub(super) async fn save_mobile_export(
    app: &AppHandle,
    filename: &str,
    content: &[u8],
    mime_type: &str,
  ) -> Result<String, String> {
    let directory = app
      .path()
      .app_cache_dir()
      .map_err(|err| err.to_string())?
      .join("download_staging");
    std::fs::create_dir_all(&directory).map_err(|err| format!("无法创建临时下载目录: {err}"))?;
    let source = directory.join(Uuid::new_v4().to_string());
    let result = match std::fs::write(&source, content) {
      Ok(()) => Self::save_mobile_download(app, source.clone(), filename, mime_type).await,
      Err(err) => Err(format!("保存文件失败: {err}")),
    };
    let _ = std::fs::remove_file(source);
    result
  }

  #[cfg(mobile)]
  pub(super) async fn save_mobile_download(
    app: &AppHandle,
    source: PathBuf,
    filename: &str,
    mime_type: &str,
  ) -> Result<String, String> {
    #[cfg(target_os = "android")]
    {
      platform::mobile::save_download(app, &source, filename, mime_type).await
    }
    #[cfg(target_os = "ios")]
    {
      let _ = mime_type;
      let directory = app
        .path()
        .document_dir()
        .map_err(|err| err.to_string())?
        .join("Downloads");
      let filename = filename.to_string();
      let destination = tauri::async_runtime::spawn_blocking(move || {
        Self::copy_download_file(&source, &directory, &filename)
      })
      .await
      .map_err(|err| err.to_string())?
      .map_err(|err| format!("保存文件失败: {err}"))?;
      let name = destination.file_name().unwrap_or_default().to_string_lossy();
      Ok(format!("Remuse-pro/Downloads/{name}"))
    }
  }

  #[cfg(any(desktop, target_os = "ios"))]
  pub(super) fn copy_download_file(source: &Path, directory: &Path, filename: &str) -> std::io::Result<PathBuf> {
    let mut input = std::fs::File::open(source)?;
    Self::write_download_file(directory, filename, |output| {
      std::io::copy(&mut input, output).map(|_| ())
    })
  }

  #[cfg(any(desktop, target_os = "ios"))]
  pub(super) fn write_download_file(
    directory: &Path,
    filename: &str,
    write_contents: impl FnOnce(&mut std::fs::File) -> std::io::Result<()>,
  ) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(directory)?;
    let stem = Path::new(filename)
      .file_stem()
      .and_then(|stem| stem.to_str())
      .unwrap_or(filename);
    let suffix = Path::new(filename)
      .extension()
      .and_then(|ext| ext.to_str())
      .map_or(String::new(), |ext| format!(".{ext}"));
    let mut counter = 0;
    loop {
      let destination = if counter == 0 {
        directory.join(filename)
      } else {
        directory.join(format!("{stem} ({counter}){suffix}"))
      };
      match std::fs::OpenOptions::new().write(true).create_new(true).open(&destination) {
        Ok(mut output) => {
          if let Err(err) = write_contents(&mut output) {
            drop(output);
            let _ = std::fs::remove_file(&destination);
            return Err(err);
          }
          return Ok(destination);
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => counter += 1,
        Err(err) => return Err(err),
      }
    }
  }

  pub(super) fn cancel_dot_watcher(&self, key: &str) {
    if let Ok(mut map) = self.dot_followup_watchers.lock() {
      if let Some((_, tx)) = map.remove(key) {
        let _ = tx.send(true);
      }
    }
  }

  pub(super) fn cancel_group_dot_watchers_for_group(&self, group_id: &str) {
    if let Ok(mut map) = self.dot_followup_watchers.lock() {
      let keys_to_remove: Vec<String> = map
        .iter()
        .filter_map(|(k, (scope, _))| if scope == group_id { Some(k.clone()) } else { None })
        .collect();
      for k in keys_to_remove {
        if let Some((_, tx)) = map.remove(&k) {
          let _ = tx.send(true);
        }
      }
    }
  }

  pub(super) fn cancel_dot_watchers_for_account(&self, uuid: &str) {
    if let Ok(mut map) = self.dot_followup_watchers.lock() {
      let suffix = format!(":{uuid}");
      let direct_key = format!("direct:{uuid}");
      let keys_to_remove: Vec<String> = map
        .iter()
        .filter_map(|(k, _)| {
          if k == &direct_key || k.ends_with(&suffix) {
            Some(k.clone())
          } else {
            None
          }
        })
        .collect();
      for k in keys_to_remove {
        if let Some((_, tx)) = map.remove(&k) {
          let _ = tx.send(true);
        }
      }
    }
  }

  #[allow(clippy::too_many_arguments)]
  pub(super) fn spawn_direct_dot_followup_watcher(
    self: &Arc<Self>,
    app: &AppHandle,
    key: AccountKey,
    initial_msg_id: String,
    dot_profile_dir: PathBuf,
    proxy_url: Option<Url>,
    cookie_header: String,
    timezone: Option<String>,
    orig_content: String,
    meta: crate::protocol_dot::DotFollowupMeta,
  ) {
    let watcher_key = format!("direct:{}", key.uuid);
    let (cancel_tx, mut cancel_rx) = tokio::sync::watch::channel(false);
    if let Ok(mut map) = self.dot_followup_watchers.lock() {
      if let Some((_, old_tx)) = map.insert(watcher_key.clone(), (watcher_key.clone(), cancel_tx.clone())) {
        let _ = old_tx.send(true);
      }
    }

    let mgr = Arc::clone(self);
    let app_h = app.clone();
    tauri::async_runtime::spawn(async move {
      let hard_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(600);
      let mut idle_deadline =
        (tokio::time::Instant::now() + std::time::Duration::from_secs(180)).min(hard_deadline);
      let initial_id_set: HashSet<String> = meta.initial_remote_ids.iter().cloned().collect();
      let single_initial = meta.initial_remote_ids.len() == 1;

      let mut seen_texts: HashMap<String, String> = HashMap::new();
      let mut desktop_handled_ids: HashSet<String> = HashSet::new();
      let mut note_handled_ids: HashSet<String> = HashSet::new();
      let mut deferred_action_msgs: Vec<(String, String)> = Vec::new();

      loop {
        if *cancel_rx.borrow() {
          break;
        }
        let now = tokio::time::Instant::now();
        if now >= hard_deadline || now >= idle_deadline {
          break;
        }
        let sleep_until = (now + std::time::Duration::from_millis(2500))
          .min(idle_deadline)
          .min(hard_deadline);
        tokio::select! {
          _ = tokio::time::sleep_until(sleep_until) => {}
          _ = cancel_rx.changed() => {
            if *cancel_rx.borrow() {
              break;
            }
          }
        }
        if *cancel_rx.borrow() {
          break;
        }

        let snap = match crate::protocol_dot::poll_room_dot_messages(
          &dot_profile_dir,
          proxy_url.as_ref(),
          &cookie_header,
          &meta,
          false,
        )
        .await
        {
          crate::protocol_client::ProtocolOutcome::Ok(s) => s,
          crate::protocol_client::ProtocolOutcome::NeedsAuth(_) => break,
          _ => continue,
        };

        if snap.in_progress {
          idle_deadline = (tokio::time::Instant::now() + std::time::Duration::from_secs(180)).min(hard_deadline);
        }

        let mut any_new_or_grown = false;
        let mut should_stop = false;
        let mut emitted_snap: Option<ManagerSnapshot> = None;
        let mut push_events: Vec<(String, crate::self_hosted_sync::SyncEventPayload)> = Vec::new();
        let mut notify_info: Option<(String, String)> = None;
        let mut updated_action_msgs: Vec<(String, String)> = Vec::new();

        let processed = {
          let mut out = Vec::with_capacity(snap.messages.len());
          for m in snap.messages {
            if seen_texts.get(&m.id).is_some_and(|prev| prev == &m.text) {
              continue;
            }
            let raw_text = m.text.clone();
            let (clean_text, _) = mgr
              .prepare_reply_text_and_media(
                m.text,
                Vec::new(),
                &key.provider_id,
                proxy_url.as_ref(),
                &cookie_header,
              )
              .await;
            seen_texts.insert(m.id.clone(), raw_text);
            if !clean_text.trim().is_empty() {
              out.push((m.id, clean_text, m.created_at_ms));
            }
          }
          out
        };

        if !processed.is_empty() {
          let mut locked = mgr.inner.lock().await;
          let app_data_dir = locked.app_data_dir.clone();
          let webdav_cfg = locked.store.settings.webdav.clone();
          let alias = Self::resolve_member_alias_locked(&locked, &key)
            .unwrap_or_else(|| "Dot".to_string());
          if let Some(chat) = locked.store.cue_direct_chats.iter_mut().find(|c| {
            c.provider_id.as_ref().unwrap_or(&ProviderId::cue()) == &key.provider_id
              && c.account_uuid == key.uuid
          }) {
            if !chat.messages.iter().any(|lm| lm.id == initial_msg_id) {
              should_stop = true;
            } else {
              let mut mutated = false;
              let mut sync_meta: Option<String> = chat.thread_url.clone();
              for (rid, clean_text, created_ms) in processed {
                let is_init = initial_id_set.contains(&rid);
                if is_init && !single_initial {
                  continue;
                }
                if let Some(existing) = chat
                  .messages
                  .iter_mut()
                  .find(|lm| lm.remote_id.as_deref() == Some(rid.as_str()))
                {
                  if clean_text.trim().chars().count() > existing.content.trim().chars().count() {
                    existing.content = clean_text.clone();
                    mutated = true;
                    any_new_or_grown = true;
                    updated_action_msgs.push((existing.id.clone(), clean_text.clone()));
                    push_events.push((
                      existing.id.clone(),
                      crate::self_hosted_sync::SyncEventPayload::DirectMessageUpsert {
                        provider_id: key.provider_id.clone(),
                        account_uuid: key.uuid.clone(),
                        thread_url: sync_meta.clone(),
                        message: Self::sanitize_sync_message_for_event(existing),
                      },
                    ));
                  }
                  continue;
                }
                if is_init {
                  continue;
                }
                let msg_id = format!("dot-{rid}");
                if chat.messages.iter().any(|lm| lm.id == msg_id) {
                  continue;
                }
                let created_at_ms = if created_ms > 0 { created_ms } else { now_ms() };
                let new_msg = GroupChatMessage {
                  id: msg_id.clone(),
                  role: "assistant".to_string(),
                  sender: Some(key.clone()),
                  sender_name: alias.clone(),
                  content: clean_text.clone(),
                  created_at_ms,
                  status: GroupReplyStatus::Done,
                  targets: Vec::new(),
                  error: None,
                  stage_label: None,
                  hop_depth: 0,
                  auto_routed_channel: None,
                  media: Vec::new(),
                  pending_approval: None,
                  remote_id: Some(rid),
                  note_actions: Vec::new(),
                  reply_to_id: None,
                  task: None,

                                ..Default::default()
                              };
                updated_action_msgs.push((msg_id.clone(), clean_text.clone()));
                if notify_info.is_none() {
                  let preview = Self::format_notification_preview(
                    &clean_text,
                    false,
                    mgr.ui_english.load(Ordering::Relaxed),
                  );
                  notify_info = Some((format!("Dot · {alias}"), preview));
                }
                push_events.push((
                  msg_id,
                  crate::self_hosted_sync::SyncEventPayload::DirectMessageUpsert {
                    provider_id: key.provider_id.clone(),
                    account_uuid: key.uuid.clone(),
                    thread_url: sync_meta.take(),
                    message: Self::sanitize_sync_message_for_event(&new_msg),
                  },
                ));
                chat.messages.push(new_msg);
                mutated = true;
                any_new_or_grown = true;
              }
              if mutated {
                let changed_ids: Vec<String> =
                  push_events.iter().map(|(mid, _)| mid.clone()).collect();
                let save_result = {
                  let InnerState { storage, store, .. } = &mut *locked;
                  storage.save(store, MessageWrites::OnlyMany(&changed_ids))
                };
                if save_result.is_ok() {
                  mgr.mark_store_dirty();
                  for (mid, payload) in push_events {
                    Self::spawn_self_hosted_event_push_with_media(
                      &app_h,
                      &webdav_cfg,
                      &mgr.self_hosted_rt,
                      Some(app_data_dir.clone()),
                      "direct_message_upsert",
                      format!("{}:{}:{}", key.provider_id.as_str(), key.uuid, mid),
                      payload,
                    );
                  }
                  emitted_snap = Some(Self::snapshot_from_locked(&locked));
                }
              }
            }
          } else {
            should_stop = true;
          }
        }

        if any_new_or_grown {
          idle_deadline = (tokio::time::Instant::now() + std::time::Duration::from_secs(180)).min(hard_deadline);
        }
        if let Some(snap_out) = emitted_snap {
          mgr.emit_snapshot(&app_h, &snap_out);
        }
        if let Some((title, body)) = notify_info {
          mgr
            .notify_ai_reply(
              &app_h,
              "direct",
              title,
              body,
              Some(key.provider_id.as_str().to_string()),
              Some(key.uuid.clone()),
              None,
            )
            .await;
        }
        for (mid, txt) in updated_action_msgs {
          if let Some(pos) = deferred_action_msgs.iter().position(|(id, _)| id == &mid) {
            deferred_action_msgs[pos].1 = txt;
          } else {
            deferred_action_msgs.push((mid, txt));
          }
        }
        if !deferred_action_msgs.is_empty() {
          let mut remaining = Vec::new();
          let batch = std::mem::take(&mut deferred_action_msgs);
          for (mid, txt) in batch {
            let fence_count = txt.matches("```").count();
            let has_closed_fence = fence_count >= 2 && fence_count % 2 == 0;
            if snap.in_progress && !has_closed_fence {
              remaining.push((mid, txt));
              continue;
            }
            let has_desktop_actions =
              !desktop_handled_ids.contains(&mid) && !crate::desktop_tools::parse_desktop_action_blocks(&txt).is_empty();
            if !note_handled_ids.contains(&mid)
              && !crate::note_agent::parse_note_actions(&txt).is_empty()
            {
              note_handled_ids.insert(mid.clone());
              mgr
                .handle_direct_reply_note_actions(
                  &app_h,
                  &key,
                  &proxy_url,
                  &timezone,
                  &None,
                  &orig_content,
                  &mid,
                  &txt,
                  !has_desktop_actions,
                )
                .await;
            }
            if has_desktop_actions {
              desktop_handled_ids.insert(mid.clone());
              mgr
                .handle_direct_reply_desktop_actions(
                  &app_h,
                  &key,
                  &proxy_url,
                  &timezone,
                  &orig_content,
                  &mid,
                  &txt,
                )
                .await;
              should_stop = true;
              break;
            }
          }
          if !should_stop {
            deferred_action_msgs = remaining;
          }
        }
        if should_stop {
          break;
        }
      }

      if let Ok(mut map) = mgr.dot_followup_watchers.lock() {
        if let Some((_, cur_tx)) = map.get(&watcher_key) {
          if cur_tx.same_channel(&cancel_tx) {
            map.remove(&watcher_key);
          }
        }
      }
    });
  }

  #[allow(clippy::too_many_arguments)]
  pub(super) fn spawn_group_dot_followup_watcher(
    self: &Arc<Self>,
    app: &AppHandle,
    group_id: String,
    member_key: AccountKey,
    account_uuid: String,
    initial_msg_id: String,
    user_msg_id: String,
    raw_user_content: String,
    dot_profile_dir: PathBuf,
    proxy_url: Option<Url>,
    cookie_header: String,
    hop_depth: u8,
    meta: crate::protocol_dot::DotFollowupMeta,
  ) {
    let watcher_key = format!("group:{group_id}:{initial_msg_id}:{account_uuid}");
    let (cancel_tx, mut cancel_rx) = tokio::sync::watch::channel(false);
    if let Ok(mut map) = self.dot_followup_watchers.lock() {
      if let Some((_, old_tx)) = map.insert(watcher_key.clone(), (group_id.clone(), cancel_tx.clone())) {
        let _ = old_tx.send(true);
      }
    }

    let mgr = Arc::clone(self);
    let app_h = app.clone();
    tauri::async_runtime::spawn(async move {
      let hard_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(600);
      let mut idle_deadline =
        (tokio::time::Instant::now() + std::time::Duration::from_secs(180)).min(hard_deadline);
      let initial_id_set: HashSet<String> = meta.initial_remote_ids.iter().cloned().collect();
      let single_initial = meta.initial_remote_ids.len() == 1;

      let mut seen_texts: HashMap<String, String> = HashMap::new();
      let mut desktop_handled_ids: HashSet<String> = HashSet::new();
      let mut deferred_action_msgs: Vec<(String, String)> = Vec::new();

      loop {
        if *cancel_rx.borrow() {
          break;
        }
        let now = tokio::time::Instant::now();
        if now >= hard_deadline || now >= idle_deadline {
          break;
        }
        let sleep_until = (now + std::time::Duration::from_millis(2500))
          .min(idle_deadline)
          .min(hard_deadline);
        tokio::select! {
          _ = tokio::time::sleep_until(sleep_until) => {}
          _ = cancel_rx.changed() => {
            if *cancel_rx.borrow() {
              break;
            }
          }
        }
        if *cancel_rx.borrow() {
          break;
        }

        let snap = match crate::protocol_dot::poll_room_dot_messages(
          &dot_profile_dir,
          proxy_url.as_ref(),
          &cookie_header,
          &meta,
          true,
        )
        .await
        {
          crate::protocol_client::ProtocolOutcome::Ok(s) => s,
          crate::protocol_client::ProtocolOutcome::NeedsAuth(_) => break,
          _ => continue,
        };
        if *cancel_rx.borrow() {
          break;
        }

        if snap.in_progress {
          idle_deadline = (tokio::time::Instant::now() + std::time::Duration::from_secs(180)).min(hard_deadline);
        }

        let mut any_new_or_grown = false;
        let mut should_stop = false;
        let mut emitted_snap: Option<ManagerSnapshot> = None;
        let mut push_events: Vec<(String, crate::self_hosted_sync::SyncEventPayload)> = Vec::new();
        let mut updated_action_msgs: Vec<(String, String)> = Vec::new();
        let mut media_background_jobs: Vec<(String, Vec<GroupMediaAttachment>)> = Vec::new();

        let processed = {
          let mut out = Vec::with_capacity(snap.messages.len());
          for m in snap.messages {
            let media_urls = m
              .media
              .iter()
              .map(|x| x.url.as_str())
              .collect::<Vec<_>>()
              .join(",");
            let sig = format!("{}|m:{}", m.text, media_urls);
            if seen_texts.get(&m.id).is_some_and(|prev| prev == &sig) {
              continue;
            }
            let raw_media_empty = m.media.is_empty();
            let (clean_text, cached_media) = mgr
              .prepare_reply_text_and_media(
                m.text,
                m.media,
                &member_key.provider_id,
                proxy_url.as_ref(),
                &cookie_header,
              )
              .await;
            if raw_media_empty || !cached_media.is_empty() {
              seen_texts.insert(m.id.clone(), sig);
            }
            if !clean_text.trim().is_empty() || !cached_media.is_empty() {
              out.push((m.id, clean_text, cached_media, m.created_at_ms));
            }
          }
          out
        };

        if !processed.is_empty() {
          let mut locked = mgr.inner.lock().await;
          let app_data_dir = locked.app_data_dir.clone();
          let webdav_cfg = locked.store.settings.webdav.clone();
          let alias = Self::resolve_member_alias_locked(&locked, &member_key)
            .unwrap_or_else(|| member_key.uuid.chars().take(6).collect());
          if let Some(g) = locked.store.group_chats.iter_mut().find(|g| g.id == group_id) {
            if !g.messages.iter().any(|gm| gm.id == initial_msg_id) {
              should_stop = true;
            } else {
              let mut mutated = false;
              for (rid, clean_text, cached_media, created_ms) in processed {
                let is_init = initial_id_set.contains(&rid);
                let target_idx = g
                  .messages
                  .iter()
                  .position(|gm| {
                    gm.remote_id.as_deref() == Some(rid.as_str())
                      && (gm.id == initial_msg_id
                        || gm.reply_to_id.as_deref() == Some(initial_msg_id.as_str()))
                  })
                  .or_else(|| {
                    if is_init && !single_initial {
                      g.messages.iter().position(|gm| gm.id == initial_msg_id)
                    } else {
                      None
                    }
                  });
                if let Some(idx) = target_idx {
                  let existing = &mut g.messages[idx];
                  let trimmed_clean = clean_text.trim();
                  let text_grew = !trimmed_clean.is_empty()
                    && !existing.content.contains(trimmed_clean)
                    && trimmed_clean.chars().count() > existing.content.trim().chars().count();
                  let mut new_media_added = false;
                  let mut added_media: Vec<GroupMediaAttachment> = Vec::new();
                  for item in cached_media {
                    let dup = existing.media.iter().any(|em| {
                      (!item.url.is_empty() && em.url == item.url)
                        || em
                          .local_path
                          .as_ref()
                          .zip(item.local_path.as_ref())
                          .is_some_and(|(a, b)| a == b)
                    });
                    if !dup {
                      added_media.push(item.clone());
                      existing.media.push(item);
                      new_media_added = true;
                    }
                  }
                  if !added_media.is_empty() {
                    media_background_jobs.push((existing.id.clone(), added_media));
                  }
                  if text_grew || new_media_added {
                    if text_grew {
                      existing.content = clean_text.clone();
                    }
                    mutated = true;
                    any_new_or_grown = true;
                    if !existing.content.trim().is_empty() {
                      updated_action_msgs.push((existing.id.clone(), existing.content.clone()));
                    }
                    push_events.push((
                      existing.id.clone(),
                      crate::self_hosted_sync::SyncEventPayload::GroupMessageUpsert {
                        group_id: group_id.clone(),
                        message: Self::sanitize_sync_message_for_event(existing),
                      },
                    ));
                  }
                  continue;
                }
                if is_init {
                  continue;
                }
                let msg_id = format!("dot-grp-{initial_msg_id}-{rid}");
                if g.messages.iter().any(|gm| gm.id == msg_id) {
                  continue;
                }
                let created_at_ms = if created_ms > 0 { created_ms } else { now_ms() };
                if !cached_media.is_empty() {
                  media_background_jobs.push((msg_id.clone(), cached_media.clone()));
                }
                let new_msg = GroupChatMessage {
                  id: msg_id.clone(),
                  role: "assistant".to_string(),
                  sender: Some(member_key.clone()),
                  sender_name: alias.clone(),
                  content: clean_text.clone(),
                  created_at_ms,
                  status: GroupReplyStatus::Done,
                  targets: Vec::new(),
                  error: None,
                  stage_label: None,
                  hop_depth,
                  auto_routed_channel: None,
                  media: cached_media,
                  pending_approval: None,
                  remote_id: Some(rid),
                  note_actions: Vec::new(),
                  reply_to_id: Some(initial_msg_id.clone()),
                  task: None,

                                ..Default::default()
                              };
                if !clean_text.trim().is_empty() {
                  updated_action_msgs.push((msg_id.clone(), clean_text));
                }
                push_events.push((
                  msg_id,
                  crate::self_hosted_sync::SyncEventPayload::GroupMessageUpsert {
                    group_id: group_id.clone(),
                    message: Self::sanitize_sync_message_for_event(&new_msg),
                  },
                ));
                g.messages.push(new_msg);
                mutated = true;
                any_new_or_grown = true;
              }
              if mutated {
                let changed_ids: Vec<String> =
                  push_events.iter().map(|(mid, _)| mid.clone()).collect();
                let save_result = {
                  let InnerState { storage, store, .. } = &mut *locked;
                  storage.save(store, MessageWrites::OnlyMany(&changed_ids))
                };
                if save_result.is_ok() {
                  mgr.mark_store_dirty();
                  for (mid, payload) in push_events {
                    Self::spawn_self_hosted_event_push_with_media(
                      &app_h,
                      &webdav_cfg,
                      &mgr.self_hosted_rt,
                      Some(app_data_dir.clone()),
                      "group_message_upsert",
                      format!("{group_id}:{mid}"),
                      payload,
                    );
                  }
                  emitted_snap = Some(Self::snapshot_from_locked(&locked));
                }
              }
            }
          } else {
            should_stop = true;
          }
        }

        if any_new_or_grown {
          idle_deadline = (tokio::time::Instant::now() + std::time::Duration::from_secs(180)).min(hard_deadline);
        }
        if let Some(snap_out) = emitted_snap {
          mgr.emit_snapshot(&app_h, &snap_out);
        }
        // Pesan sudah tampil Done dengan teks + placeholder; unduh
        // media menyusul di latar belakang untuk anggota lain.
        for (mid, media) in media_background_jobs {
          mgr.spawn_group_media_background_cache(
            &app_h,
            &group_id,
            &mid,
            member_key.provider_id.clone(),
            proxy_url.clone(),
            cookie_header.clone(),
            media,
          );
        }
        for (mid, txt) in updated_action_msgs {
          if let Some(pos) = deferred_action_msgs.iter().position(|(id, _)| id == &mid) {
            deferred_action_msgs[pos].1 = txt;
          } else {
            deferred_action_msgs.push((mid, txt));
          }
        }
        if !deferred_action_msgs.is_empty() {
          let mut remaining = Vec::new();
          let batch = std::mem::take(&mut deferred_action_msgs);
          for (mid, txt) in batch {
            let fence_count = txt.matches("```").count();
            let has_closed_fence = fence_count >= 2 && fence_count % 2 == 0;
            if snap.in_progress && !has_closed_fence {
              remaining.push((mid, txt));
              continue;
            }
            if !desktop_handled_ids.contains(&mid)
              && !crate::desktop_tools::parse_desktop_action_blocks(&txt).is_empty()
            {
              desktop_handled_ids.insert(mid.clone());
              if let Some((followup_prompt, followup_atts, aborted)) = mgr
                .process_desktop_actions_for_group(&app_h, &group_id, &member_key, &mid, &txt)
                .await
              {
                if aborted {
                  let combined = format!("{txt}\n\n---\n{followup_prompt}");
                  mgr
                    .update_group_message_state(
                      &app_h,
                      &group_id,
                      &mid,
                      GroupReplyStatus::Done,
                      Some(combined),
                      Some(None),
                      true,
                    )
                    .await;
                } else if let Some(followup_msg_id) = mgr
                  .append_group_desktop_followup_message(
                    &app_h,
                    &group_id,
                    &mid,
                    &member_key,
                    hop_depth,
                    "已执行桌面操作，等待继续…",
                  )
                  .await
                {
                  crate::desktop_tools::push_group_followup_attachments(
                    followup_msg_id.clone(),
                    followup_atts,
                  );
                  let mgr_next = Arc::clone(&mgr);
                  let app_next = app_h.clone();
                  let gid_next = group_id.clone();
                  let mkey_next = member_key.clone();
                  let umid_next = user_msg_id.clone();
                  let raw_next = raw_user_content.clone();
                  tauri::async_runtime::spawn(async move {
                    let _ = mgr_next.run_group_member_turn_inner(
                      &app_next,
                      &gid_next,
                      &mkey_next,
                      &followup_msg_id,
                      &umid_next,
                      &raw_next,
                      Some(followup_prompt.as_str()),
                      None,
                      None,
                      hop_depth,
                      false,
                    )
                    .await;
                  });
                }
                should_stop = true;
                break;
              }
            }
          }
          if !should_stop {
            deferred_action_msgs = remaining;
          }
        }
        if should_stop {
          break;
        }
      }

      if let Ok(mut map) = mgr.dot_followup_watchers.lock() {
        if let Some((_, cur_tx)) = map.get(&watcher_key) {
          if cur_tx.same_channel(&cancel_tx) {
            map.remove(&watcher_key);
          }
        }
      }
    });
  }

  pub(super) fn cancel_group_cue_watcher_for_account(&self, cue_uuid: &str) -> bool {
    if let Ok(mut map) = self.group_cue_watchers.lock() {
      let keys_to_remove: Vec<(String, String)> = map
        .keys()
        .filter(|(u, _)| u == cue_uuid)
        .cloned()
        .collect();
      let mut removed = false;
      for k in keys_to_remove {
        if let Some(tx) = map.remove(&k) {
          let _ = tx.send(true);
          removed = true;
        }
      }
      return removed;
    }
    false
  }

  pub(super) fn cancel_group_cue_watchers_for_group(&self, group_id: &str) {
    if let Ok(mut map) = self.group_cue_watchers.lock() {
      let keys_to_remove: Vec<(String, String)> = map
        .keys()
        .filter(|(_, gid)| gid == group_id)
        .cloned()
        .collect();
      for k in keys_to_remove {
        if let Some(tx) = map.remove(&k) {
          let _ = tx.send(true);
        }
      }
    }
  }

  #[allow(clippy::too_many_arguments)]
  pub(super) fn spawn_group_cue_followup_watcher(
    self: &Arc<Self>,
    app: &AppHandle,
    group_id: String,
    member_key: AccountKey,
    cue_uuid: String,
    initial_msg_id: String,
    bound_thread_url: Option<String>,
    initial_last_event_id: Option<String>,
    initial_assistant_remote_id: Option<String>,
    turn_started_ms: u64,
    proxy_url: Option<Url>,
    cookie_header: String,
    timezone: Option<String>,
    hop_depth: u8,
  ) {
    let stopped_listener = self.stop_cue_realtime_listener(&cue_uuid);
    let (cancel_tx, mut cancel_rx) = tokio::sync::watch::channel(false);
    let watcher_key = (cue_uuid.clone(), group_id.clone());
    if let Ok(mut map) = self.group_cue_watchers.lock() {
      if let Some(old_tx) = map.insert(watcher_key.clone(), cancel_tx.clone()) {
        let _ = old_tx.send(true);
      }
    }

    let mgr = Arc::clone(self);
    let app_h = app.clone();
    tauri::async_runtime::spawn(async move {
      if stopped_listener {
        tokio::time::sleep(std::time::Duration::from_millis(220)).await;
      }
      let hard_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(600);
      let mut idle_deadline =
        (tokio::time::Instant::now() + std::time::Duration::from_secs(180)).min(hard_deadline);
      let mut current_last_id = initial_last_event_id;
      let mut current_thread_url = bound_thread_url;
      let mut reconnects = 0usize;

      'outer: loop {
        if *cancel_rx.borrow() {
          break;
        }
        let now = tokio::time::Instant::now();
        if now >= hard_deadline || now >= idle_deadline {
          break;
        }

        let (ev_tx, mut ev_rx) = tokio::sync::mpsc::unbounded_channel();
        let (run_cancel_tx, run_cancel_rx) = tokio::sync::watch::channel(false);
        let p_px = proxy_url.clone();
        let p_ck = cookie_header.clone();
        let p_tz = timezone.clone();
        let p_th = current_thread_url.clone();
        let p_id = current_last_id.clone();
        let listener_handle = tauri::async_runtime::spawn(async move {
          crate::protocol_cue::run_cue_session_listener(
            p_px.as_ref(),
            &p_ck,
            p_tz.as_deref(),
            p_th.as_deref(),
            p_id.as_deref(),
            run_cancel_rx,
            ev_tx,
          )
          .await
        });

        let mut cancelled_or_expired = false;
        loop {
          let deadline = idle_deadline.min(hard_deadline);
          tokio::select! {
            maybe_batch = ev_rx.recv() => {
              let Some((t_url, latest_id, batch)) = maybe_batch else {
                break;
              };
              if !t_url.trim().is_empty() {
                current_thread_url = Some(t_url);
              }
              if latest_id.as_ref().is_some_and(|s| !s.trim().is_empty()) {
                current_last_id = latest_id;
              }
              idle_deadline = (tokio::time::Instant::now() + std::time::Duration::from_secs(180)).min(hard_deadline);

              for m in batch {
                if m.role != "assistant" {
                  continue;
                }
                if m.created_at_ms > 0 && m.created_at_ms + 3_000 < turn_started_ms {
                  continue;
                }
                // Tanpa unduh di jalur tampil: lampiran Cue menjadi
                // placeholder metadata + URL, unduhnya latar belakang
                // sesudah pesan Done (convert lama mengunduh gambar
                // menjadi data URL berurutan sebelum pesan tampil).
                let placeholder_media: Vec<GroupMediaAttachment> = m
                  .attachments
                  .into_iter()
                  .filter(|(url, _, _)| !url.trim().is_empty())
                  .map(|(url, mime_type, name)| {
                    let kind = crate::protocol_client::classify_media_kind(
                      url.trim(),
                      mime_type.as_deref(),
                      name.as_deref(),
                    );
                    GroupMediaAttachment {
                      kind: kind.to_string(),
                      url: url.trim().to_string(),
                      mime_type,
                      name,
                      local_path: None,
                      text_preview: None,
                      size_bytes: None,
                      sync_blob_sha256: None,
                    }
                  })
                  .collect();
                let (clean_text, cached_media) = mgr
                  .prepare_reply_text_and_media(
                    m.content.trim().to_string(),
                    placeholder_media,
                    &ProviderId::cue(),
                    proxy_url.as_ref(),
                    &cookie_header,
                  )
                  .await;
                if clean_text.is_empty() && cached_media.is_empty() {
                  continue;
                }
                let media_job = cached_media.clone();
                let mut media_target_msg_id: Option<String> = None;

                let mut should_stop = false;
                let mut emitted_snap: Option<ManagerSnapshot> = None;
                {
                  let mut locked = mgr.inner.lock().await;
                  let alias = Self::resolve_member_alias_locked(&locked, &member_key)
                    .unwrap_or_else(|| member_key.uuid.chars().take(6).collect());
                  if let Some(g) = locked.store.group_chats.iter_mut().find(|g| g.id == group_id) {
                    if !g.messages.iter().any(|gm| gm.id == initial_msg_id) {
                      should_stop = true;
                    } else {
                      let mut mutated = false;
                      let existing_idx = g
                        .messages
                        .iter()
                        .position(|gm| gm.remote_id.as_deref() == Some(m.id.as_str()))
                        .or_else(|| {
                          if initial_assistant_remote_id.as_deref() == Some(m.id.as_str()) {
                            g.messages.iter().position(|gm| gm.id == initial_msg_id)
                          } else {
                            None
                          }
                        });
                      if let Some(idx) = existing_idx {
                        media_target_msg_id = Some(g.messages[idx].id.clone());
                        let existing = &mut g.messages[idx];
                        if existing.remote_id.is_none() {
                          existing.remote_id = Some(m.id.clone());
                          mutated = true;
                        }
                        if clean_text.len() > existing.content.trim().len() {
                          existing.content = clean_text.clone();
                          mutated = true;
                        }
                        for new_item in cached_media {
                          let dup = existing.media.iter().any(|em| {
                            em.local_path
                              .as_ref()
                              .zip(new_item.local_path.as_ref())
                              .is_some_and(|(a, b)| a == b)
                              || (!em.url.is_empty() && em.url == new_item.url)
                          });
                          if !dup {
                            existing.media.push(new_item);
                            mutated = true;
                          }
                        }
                      } else {
                        let created_at_ms = if m.created_at_ms > 0 { m.created_at_ms } else { now_ms() };
                        media_target_msg_id = Some(format!("cue-grp-{}", m.id));
                        g.messages.push(GroupChatMessage {
                          id: format!("cue-grp-{}", m.id),
                          role: "assistant".to_string(),
                          sender: Some(member_key.clone()),
                          sender_name: alias,
                          content: clean_text,
                          created_at_ms,
                          status: GroupReplyStatus::Done,
                          targets: Vec::new(),
                          error: None,
                          stage_label: None,
                          hop_depth,
                          auto_routed_channel: None,
                          media: cached_media,
                          pending_approval: None,
                          remote_id: Some(m.id.clone()),
                          note_actions: Vec::new(),
                          reply_to_id: None,
                          task: None,

                                          ..Default::default()
                                        });
                        mutated = true;
                      }
                      if mutated {
                        let changed_ids: Vec<String> =
                          media_target_msg_id.clone().into_iter().collect();
                        locked.persist_or_notify(MessageWrites::OnlyMany(&changed_ids));
                        emitted_snap = Some(Self::snapshot_from_locked(&locked));
                      }
                    }
                  } else {
                    should_stop = true;
                  }
                }
                if let Some(snap) = emitted_snap {
                  mgr.emit_snapshot(&app_h, &snap);
                }
                if !should_stop {
                  if let Some(target_msg_id) = media_target_msg_id {
                    mgr.spawn_group_media_background_cache(
                      &app_h,
                      &group_id,
                      &target_msg_id,
                      ProviderId::cue(),
                      proxy_url.clone(),
                      cookie_header.clone(),
                      media_job,
                    );
                  }
                }
                if should_stop {
                  cancelled_or_expired = true;
                  let _ = run_cancel_tx.send(true);
                  break;
                }
              }
            }
            _ = cancel_rx.changed() => {
              if *cancel_rx.borrow() {
                cancelled_or_expired = true;
                let _ = run_cancel_tx.send(true);
                break;
              }
            }
            _ = tokio::time::sleep_until(deadline) => {
              cancelled_or_expired = true;
              let _ = run_cancel_tx.send(true);
              break;
            }
          }
        }

        let outcome = listener_handle.await;
        if cancelled_or_expired || *cancel_rx.borrow() {
          break 'outer;
        }
        let now2 = tokio::time::Instant::now();
        if now2 >= hard_deadline || now2 >= idle_deadline || reconnects >= 2 {
          break 'outer;
        }
        match outcome {
          Ok(crate::protocol_cue::CueListenerOutcome::Stopped)
          | Ok(crate::protocol_cue::CueListenerOutcome::NeedsAuth(_)) => break 'outer,
          Ok(crate::protocol_cue::CueListenerOutcome::Disconnected(_)) | Err(_) => {
            reconnects += 1;
            tokio::select! {
              _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {}
              _ = cancel_rx.changed() => {
                if *cancel_rx.borrow() {
                  break 'outer;
                }
              }
            }
          }
        }
      }

      if let Ok(mut map) = mgr.group_cue_watchers.lock() {
        if let Some(cur_tx) = map.get(&watcher_key) {
          if cur_tx.same_channel(&cancel_tx) {
            map.remove(&watcher_key);
          }
        }
      }
    });
  }

  pub(super) async fn update_group_message_media(
    self: &Arc<Self>,
    app: &AppHandle,
    group_id: &str,
    msg_id: &str,
    media: Vec<crate::storage::GroupMediaAttachment>,
  ) {
    if media.is_empty() {
      return;
    }
    // Data URL yang masih tersisa ditulis ke cache di luar lock agar
    // store/snapshot tidak pernah membawa data URL inline.
    let app_data_dir_pre = {
      let locked = self.inner.lock().await;
      locked.app_data_dir.clone()
    };
    let media: Vec<GroupMediaAttachment> = media
      .into_iter()
      .map(|mut item| {
        if item.url.trim_start().starts_with("data:") {
          if item
            .local_path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .is_some()
          {
            Self::strip_inline_data_url(&mut item);
            item
          } else {
            Self::cache_data_url_media(&app_data_dir_pre, item).0
          }
        } else {
          item
        }
      })
      .collect();
    let snap = {
      let mut locked = self.inner.lock().await;
      let app_data_dir = locked.app_data_dir.clone();
      let Some(g) = locked.store.group_chats.iter_mut().find(|g| g.id == group_id) else {
        return;
      };
      let Some(m_idx) = g.messages.iter().position(|m| m.id == msg_id) else {
        return;
      };
      let sender = g.messages[m_idx].sender.clone();
      let sender_name = g.messages[m_idx].sender_name.clone();
      // Gabung per berkas, bukan ganti seluruh vec: placeholder yang
      // sudah tampil diperbarui hasil unduhnya, media lain di pesan
      // yang sama (mis. dari watcher) tidak hilang/terdobel.
      for item in &media {
        let existing_idx = g.messages[m_idx].media.iter().position(|em| {
          em.local_path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .is_some_and(|lp| item.local_path.as_deref().map(str::trim) == Some(lp))
            || (!em.url.is_empty() && em.url.trim() == item.url.trim())
        });
        match existing_idx {
          Some(idx) => {
            let existing = &mut g.messages[m_idx].media[idx];
            // Hasil gagal unduh (placeholder) tidak menimpa berkas
            // yang sudah ter-cache.
            if !(Self::media_needs_download(item)
              && existing
                .local_path
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .is_some())
            {
              *existing = item.clone();
            }
          }
          None => g.messages[m_idx].media.push(item.clone()),
        }
      }
      // Media hasil AI yang sudah ter-cache (semua jenis: gambar,
      // video, audio, dokumen, berkas lain) menjadi berkas bersama
      // berversi agar diteruskan ke anggota berikutnya/balasan
      // berikutnya lewat shared_files, bukan hanya putaran yang sama.
      // Penghasilnya dicatat sudah membuka agar tidak diunggah balik.
      let mut protected_names: Vec<String> = Vec::new();
      for item in &media {
        let Some(lp) = item
          .local_path
          .as_deref()
          .map(str::trim)
          .filter(|s| !s.is_empty())
        else {
          continue;
        };
        protected_names.push(lp.to_string());
        if g.shared_files
          .iter()
          .any(|f| f.local_path.as_deref().map(str::trim) == Some(lp))
        {
          continue;
        }
        let name = item
          .name
          .clone()
          .filter(|n| !n.trim().is_empty())
          .unwrap_or_else(|| lp.to_string());
        let version = g
          .shared_files
          .iter()
          .filter(|f| f.name == name)
          .map(|f| f.version)
          .max()
          .unwrap_or(0)
          + 1;
        g.shared_files.push(GroupSharedFile {
          id: Uuid::new_v4().hyphenated().to_string(),
          name,
          kind: item.kind.clone(),
          mime_type: item.mime_type.clone(),
          // Hanya tautan http(s); data URL inline tidak disimpan agar
          // tidak membanjiri papan grup/prompt.
          url: if item.url.starts_with("http://") || item.url.starts_with("https://") {
            item.url.clone()
          } else {
            String::new()
          },
          local_path: Some(lp.to_string()),
          size_bytes: item.size_bytes,
          version,
          uploaded_by_name: if sender_name.trim().is_empty() {
            "AI".to_string()
          } else {
            sender_name.clone()
          },
          permission: "group".to_string(),
          opened_by: sender.clone().into_iter().collect(),
          created_at_ms: now_ms(),
        });
      }
      Self::protect_shared_cache_names(&app_data_dir.join("media_cache"), &protected_names);
      // Jalur media: tulis hanya pesan ini, bukan seluruh riwayat di
      // bawah lock (penyebab hang snapshot/persist sebelumnya).
      let changed_ids = vec![msg_id.to_string()];
      locked.persist_or_notify(MessageWrites::OnlyMany(&changed_ids));
      Self::snapshot_from_locked(&locked)
    };
    self.emit_snapshot(app, &snap);
    // Media grup yang baru ter-cache lokal (hasil AI, unduh latar
    // belakang, unduh lazy penerusan) langsung disapu ke Google
    // Drive bila mode penyimpanan Drive. Di luar mode Drive pemicu
    // ini diam saja; berkas lokal tidak dihapus.
    if media.iter().any(|item| {
      item
        .local_path
        .as_deref()
        .map(str::trim)
        .is_some_and(|lp| !lp.is_empty())
    }) {
      self.spawn_drive_auto_upload_media();
    }
  }
}
