use super::*;

// Penyimpanan media Google Drive (pilihan pengguna, lokal tetap bawaan).
//
// Akun Drive melekat ke akun Google yang dihubungkan pengguna sendiri di
// Pengaturan > Penyimpanan, bukan ke akun Muse/Gemini/ChatGPT mana pun.
// Scope hanya `drive.file`: aplikasi hanya bisa melihat/mengelola file yang
// dibuatnya sendiri di folder khusus "Remuse-pro".
//
// Batas jujur OAuth: aplikasi ini tidak membawa Client ID bawaan. Pengguna
// membuat OAuth Client ID sendiri (tipe Desktop app) di Google Cloud Console,
// mengaktifkan Google Drive API, lalu menempel Client ID + Client Secret di
// sini. Login membuka browser sistem dan kembali lewat loopback
// http://127.0.0.1:<port> dengan PKCE; di Android aplikasi harus tetap hidup
// selama login. Refresh token disimpan hanya di file lokal aplikasi.

const DRIVE_SCOPE: &str = "https://www.googleapis.com/auth/drive.file";
const DRIVE_FOLDER_NAME: &str = "Remuse-pro";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct DriveConfig {
  /// "local" (bawaan) atau "drive"
  mode: String,
  client_id: String,
  client_secret: String,
  refresh_token: String,
  email: String,
  folder_id: String,
  /// nama file cache -> fileId di Drive
  uploaded: HashMap<String, String>,
}

impl SessionManager {
  fn drive_config_path(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join("google_drive.json")
  }

  fn load_drive_config(app_data_dir: &Path) -> DriveConfig {
    std::fs::read_to_string(Self::drive_config_path(app_data_dir))
      .ok()
      .and_then(|s| serde_json::from_str(&s).ok())
      .unwrap_or_default()
  }

  fn save_drive_config(app_data_dir: &Path, cfg: &DriveConfig) -> Result<(), String> {
    let path = Self::drive_config_path(app_data_dir);
    let json = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    std::fs::write(&path, json).map_err(|e| format!("Gagal menyimpan konfigurasi Drive: {e}"))?;
    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt;
      let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
  }

  pub async fn drive_status(&self) -> serde_json::Value {
    let app_data_dir = self.app_data_dir().await;
    let cfg = Self::load_drive_config(&app_data_dir);
    serde_json::json!({
      "mode": if cfg.mode == "drive" { "drive" } else { "local" },
      "connected": !cfg.refresh_token.is_empty(),
      "email": cfg.email,
      "hasClientId": !cfg.client_id.is_empty(),
      "uploadedCount": cfg.uploaded.len(),
    })
  }

  pub async fn drive_set_mode(&self, mode: String) -> Result<serde_json::Value, String> {
    let app_data_dir = self.app_data_dir().await;
    let mut cfg = Self::load_drive_config(&app_data_dir);
    if mode == "drive" && cfg.refresh_token.is_empty() {
      return Err("Hubungkan akun Google Drive dulu sebelum memilih penyimpanan Drive.".to_string());
    }
    cfg.mode = if mode == "drive" { "drive".to_string() } else { "local".to_string() };
    Self::save_drive_config(&app_data_dir, &cfg)?;
    Ok(self.drive_status().await)
  }

  pub async fn drive_disconnect(&self) -> Result<serde_json::Value, String> {
    let app_data_dir = self.app_data_dir().await;
    let mut cfg = Self::load_drive_config(&app_data_dir);
    cfg.refresh_token.clear();
    cfg.email.clear();
    cfg.folder_id.clear();
    cfg.mode = "local".to_string();
    Self::save_drive_config(&app_data_dir, &cfg)?;
    Ok(self.drive_status().await)
  }

  fn drive_http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
      .timeout(std::time::Duration::from_secs(120))
      .build()
      .map_err(|e| e.to_string())
  }

  /// OAuth authorization-code + PKCE lewat loopback. Memblokir sampai pengguna
  /// selesai login di browser sistem (maks 5 menit).
  pub async fn drive_connect(
    &self,
    app: &AppHandle,
    client_id: String,
    client_secret: String,
  ) -> Result<serde_json::Value, String> {
    use base64::Engine as _;
    use rand::RngCore;
    use sha2::Digest;
    let client_id = client_id.trim().to_string();
    let client_secret = client_secret.trim().to_string();
    if client_id.is_empty() {
      return Err("Isi OAuth Client ID dari Google Cloud Console dulu.".to_string());
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
      .await
      .map_err(|e| format!("Gagal membuka port lokal untuk login Google: {e}"))?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect_uri = format!("http://127.0.0.1:{port}/");

    let mut verifier_bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut verifier_bytes);
    let verifier = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(verifier_bytes);
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
      .encode(sha2::Sha256::digest(verifier.as_bytes()));
    let mut state_bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut state_bytes);
    let state = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(state_bytes);

    let auth_url = format!(
      "https://accounts.google.com/o/oauth2/v2/auth?client_id={}&redirect_uri={}&response_type=code&scope={}&access_type=offline&prompt=consent&code_challenge={}&code_challenge_method=S256&state={}",
      urlencoding(&client_id),
      urlencoding(&redirect_uri),
      urlencoding(DRIVE_SCOPE),
      challenge,
      state,
    );
    crate::updater::open_external_url(app, &auth_url).await?;

    let code = tokio::time::timeout(std::time::Duration::from_secs(300), async {
      loop {
        let (mut socket, _) = listener.accept().await.map_err(|e| e.to_string())?;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut buf = vec![0u8; 8192];
        let n = socket.read(&mut buf).await.map_err(|e| e.to_string())?;
        let req = String::from_utf8_lossy(&buf[..n]).to_string();
        let first_line = req.lines().next().unwrap_or("").to_string();
        let path = first_line.split_whitespace().nth(1).unwrap_or("/").to_string();
        let parsed = Url::parse(&format!("http://127.0.0.1{path}")).map_err(|e| e.to_string())?;
        let mut got_code = String::new();
        let mut got_state = String::new();
        let mut got_error = String::new();
        for (k, v) in parsed.query_pairs() {
          match k.as_ref() {
            "code" => got_code = v.to_string(),
            "state" => got_state = v.to_string(),
            "error" => got_error = v.to_string(),
            _ => {}
          }
        }
        let body = "<html><body style=\"font-family:sans-serif;text-align:center;padding:40px\"><h2>Remuse-pro</h2><p>Login Google selesai. Kembali ke aplikasi Remuse-pro.</p></body></html>";
        let resp = format!(
          "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
          body.len(),
          body
        );
        let _ = socket.write_all(resp.as_bytes()).await;
        if !got_error.is_empty() {
          return Err(format!("Login Google ditolak: {got_error}"));
        }
        if got_state != state {
          return Err("State login Google tidak cocok, coba lagi.".to_string());
        }
        if !got_code.is_empty() {
          return Ok::<String, String>(got_code);
        }
      }
    })
    .await
    .map_err(|_| "Login Google tidak selesai dalam 5 menit.".to_string())??;

    let client = Self::drive_http_client()?;
    let mut form = vec![
      ("code", code.as_str()),
      ("client_id", client_id.as_str()),
      ("redirect_uri", redirect_uri.as_str()),
      ("grant_type", "authorization_code"),
      ("code_verifier", verifier.as_str()),
    ];
    if !client_secret.is_empty() {
      form.push(("client_secret", client_secret.as_str()));
    }
    let resp = client
      .post("https://oauth2.googleapis.com/token")
      .form(&form)
      .send()
      .await
      .map_err(|e| format!("Gagal menukar kode login Google: {e}"))?;
    let status = resp.status();
    let json: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
      return Err(format!(
        "Google menolak login ({}): {}",
        status,
        json.get("error_description").or_else(|| json.get("error")).and_then(|v| v.as_str()).unwrap_or("tidak diketahui")
      ));
    }
    let refresh_token = json
      .get("refresh_token")
      .and_then(|v| v.as_str())
      .unwrap_or("")
      .to_string();
    if refresh_token.is_empty() {
      return Err("Google tidak memberi refresh token. Cabut akses Remuse-pro di akun Google lalu hubungkan lagi.".to_string());
    }
    let access_token = json.get("access_token").and_then(|v| v.as_str()).unwrap_or("").to_string();

    let app_data_dir = self.app_data_dir().await;
    let mut cfg = Self::load_drive_config(&app_data_dir);
    cfg.client_id = client_id;
    cfg.client_secret = client_secret;
    cfg.refresh_token = refresh_token;
    cfg.folder_id.clear();
    cfg.email = Self::drive_fetch_email(&client, &access_token).await.unwrap_or_default();
    Self::save_drive_config(&app_data_dir, &cfg)?;
    Ok(self.drive_status().await)
  }

  async fn drive_fetch_email(client: &reqwest::Client, access_token: &str) -> Option<String> {
    let resp = client
      .get("https://www.googleapis.com/drive/v3/about?fields=user(emailAddress)")
      .bearer_auth(access_token)
      .send()
      .await
      .ok()?;
    let json: serde_json::Value = resp.json().await.ok()?;
    json.pointer("/user/emailAddress").and_then(|v| v.as_str()).map(|s| s.to_string())
  }

  async fn drive_access_token(cfg: &DriveConfig) -> Result<String, String> {
    if cfg.refresh_token.is_empty() {
      return Err("Akun Google Drive belum terhubung.".to_string());
    }
    let client = Self::drive_http_client()?;
    let mut form = vec![
      ("client_id", cfg.client_id.as_str()),
      ("refresh_token", cfg.refresh_token.as_str()),
      ("grant_type", "refresh_token"),
    ];
    if !cfg.client_secret.is_empty() {
      form.push(("client_secret", cfg.client_secret.as_str()));
    }
    let resp = client
      .post("https://oauth2.googleapis.com/token")
      .form(&form)
      .send()
      .await
      .map_err(|e| format!("Gagal menyegarkan token Google: {e}"))?;
    let status = resp.status();
    let json: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
      return Err(format!(
        "Token Google ditolak ({}). Hubungkan ulang akun Drive.",
        status
      ));
    }
    json.get("access_token")
      .and_then(|v| v.as_str())
      .map(|s| s.to_string())
      .ok_or_else(|| "Google tidak memberi access token.".to_string())
  }

  async fn drive_ensure_folder(
    client: &reqwest::Client,
    access_token: &str,
    cfg: &mut DriveConfig,
  ) -> Result<String, String> {
    if !cfg.folder_id.is_empty() {
      return Ok(cfg.folder_id.clone());
    }
    let query = format!(
      "name='{}' and mimeType='application/vnd.google-apps.folder' and trashed=false",
      DRIVE_FOLDER_NAME
    );
    let resp = client
      .get("https://www.googleapis.com/drive/v3/files")
      .query(&[("q", query.as_str()), ("fields", "files(id,name)"), ("spaces", "drive")])
      .bearer_auth(access_token)
      .send()
      .await
      .map_err(|e| e.to_string())?;
    let json: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
    if let Some(id) = json.pointer("/files/0/id").and_then(|v| v.as_str()) {
      cfg.folder_id = id.to_string();
      return Ok(cfg.folder_id.clone());
    }
    let resp = client
      .post("https://www.googleapis.com/drive/v3/files?fields=id")
      .bearer_auth(access_token)
      .json(&serde_json::json!({
        "name": DRIVE_FOLDER_NAME,
        "mimeType": "application/vnd.google-apps.folder"
      }))
      .send()
      .await
      .map_err(|e| e.to_string())?;
    let status = resp.status();
    let json: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
      return Err(format!("Gagal membuat folder {DRIVE_FOLDER_NAME} di Drive ({status})."));
    }
    let id = json.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if id.is_empty() {
      return Err("Drive tidak memberi id folder.".to_string());
    }
    cfg.folder_id = id.clone();
    Ok(id)
  }

  async fn drive_upload_bytes(
    client: &reqwest::Client,
    access_token: &str,
    folder_id: &str,
    name: &str,
    mime: &str,
    bytes: Vec<u8>,
  ) -> Result<String, String> {
    let boundary = format!("remusepro{}", now_ms());
    let metadata = serde_json::json!({ "name": name, "parents": [folder_id] }).to_string();
    let mut body = Vec::new();
    body.extend_from_slice(format!("--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{metadata}\r\n--{boundary}\r\nContent-Type: {mime}\r\n\r\n").as_bytes());
    body.extend_from_slice(&bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--").as_bytes());
    let resp = client
      .post("https://www.googleapis.com/upload/drive/v3/files?uploadType=multipart&fields=id")
      .bearer_auth(access_token)
      .header("Content-Type", format!("multipart/related; boundary={boundary}"))
      .body(body)
      .send()
      .await
      .map_err(|e| format!("Gagal mengunggah {name} ke Drive: {e}"))?;
    let status = resp.status();
    let json: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
      return Err(format!("Drive menolak unggahan {name} ({status})."));
    }
    json.get("id")
      .and_then(|v| v.as_str())
      .map(|s| s.to_string())
      .ok_or_else(|| "Drive tidak memberi id file.".to_string())
  }

  /// Unggah media cache (gambar/video antar akun) yang belum ada di Drive.
  /// Bila `delete_local` dan mode Drive, file lokal yang berhasil diunggah
  /// dihapus supaya memori HP ringan; media bisa diunduh kembali dari Drive.
  pub async fn drive_upload_media(&self, delete_local: bool) -> Result<serde_json::Value, String> {
    let app_data_dir = self.app_data_dir().await;
    let mut cfg = Self::load_drive_config(&app_data_dir);
    let access_token = Self::drive_access_token(&cfg).await?;
    let client = Self::drive_http_client()?;
    let folder_id = Self::drive_ensure_folder(&client, &access_token, &mut cfg).await?;
    let cache_dir = app_data_dir.join("media_cache");
    let mut uploaded = 0usize;
    let mut skipped = 0usize;
    let mut freed = 0u64;
    if let Ok(rd) = std::fs::read_dir(&cache_dir) {
      for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        let Ok(meta) = ent.metadata() else { continue };
        if !meta.is_file() {
          continue;
        }
        if cfg.uploaded.contains_key(&name) {
          skipped += 1;
          if delete_local && cfg.mode == "drive" && std::fs::remove_file(ent.path()).is_ok() {
            freed += meta.len();
          }
          continue;
        }
        let bytes = std::fs::read(ent.path()).map_err(|e| e.to_string())?;
        let mime = Self::mime_from_cache_filename(&name);
        let file_id =
          Self::drive_upload_bytes(&client, &access_token, &folder_id, &name, mime, bytes).await?;
        cfg.uploaded.insert(name, file_id);
        uploaded += 1;
        if delete_local && cfg.mode == "drive" && std::fs::remove_file(ent.path()).is_ok() {
          freed += meta.len();
        }
      }
    }
    Self::save_drive_config(&app_data_dir, &cfg)?;
    Ok(serde_json::json!({ "uploaded": uploaded, "skipped": skipped, "freedBytes": freed }))
  }

  /// Unduh kembali media yang ada di Drive tapi hilang dari cache lokal.
  pub async fn drive_download_media(&self) -> Result<serde_json::Value, String> {
    let app_data_dir = self.app_data_dir().await;
    let cfg = Self::load_drive_config(&app_data_dir);
    let access_token = Self::drive_access_token(&cfg).await?;
    let client = Self::drive_http_client()?;
    let cache_dir = app_data_dir.join("media_cache");
    std::fs::create_dir_all(&cache_dir).map_err(|e| e.to_string())?;
    let mut downloaded = 0usize;
    for (name, file_id) in &cfg.uploaded {
      let safe = match Self::validate_media_cache_filename(name) {
        Ok(s) => s.to_string(),
        Err(_) => continue,
      };
      let dest = cache_dir.join(&safe);
      if dest.is_file() {
        continue;
      }
      let resp = client
        .get(format!("https://www.googleapis.com/drive/v3/files/{file_id}?alt=media"))
        .bearer_auth(&access_token)
        .send()
        .await
        .map_err(|e| e.to_string())?;
      if !resp.status().is_success() {
        continue;
      }
      let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
      std::fs::write(&dest, &bytes).map_err(|e| e.to_string())?;
      downloaded += 1;
    }
    Ok(serde_json::json!({ "downloaded": downloaded }))
  }

  /// Backup terenkripsi .maam langsung ke folder Remuse-pro di Drive.
  pub async fn drive_upload_backup(
    &self,
    app: &AppHandle,
    passphrase: String,
  ) -> Result<serde_json::Value, String> {
    if passphrase.trim().is_empty() {
      return Err("Isi kata sandi backup dulu.".to_string());
    }
    let (payload, _cookie_count) = self
      .build_sync_bundle_payload(app, false, None, true, false)
      .await?;
    let bundle_json = crate::sync_bundle::encrypt_sync_bundle(&payload, &passphrase)?;
    let app_data_dir = self.app_data_dir().await;
    let mut cfg = Self::load_drive_config(&app_data_dir);
    let access_token = Self::drive_access_token(&cfg).await?;
    let client = Self::drive_http_client()?;
    let folder_id = Self::drive_ensure_folder(&client, &access_token, &mut cfg).await?;
    let name = format!("remuse-pro-backup-{}.maam", now_ms() / 1000);
    let file_id = Self::drive_upload_bytes(
      &client,
      &access_token,
      &folder_id,
      &name,
      "application/octet-stream",
      bundle_json.into_bytes(),
    )
    .await?;
    Self::save_drive_config(&app_data_dir, &cfg)?;
    Ok(serde_json::json!({ "name": name, "fileId": file_id }))
  }
}

fn urlencoding(raw: &str) -> String {
  let mut out = String::new();
  for b in raw.bytes() {
    match b {
      b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
      _ => out.push_str(&format!("%{b:02X}")),
    }
  }
  out
}
