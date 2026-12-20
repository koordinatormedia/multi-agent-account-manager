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
    // Atomik: file ini memuat refresh token + peta media terunggah.
    // Tulis ke file sementara (izin 0600 sejak awal di Unix) lalu
    // rename, supaya crash di tengah tulis tidak merusak konfigurasi
    // dan menghilangkan koneksi/peta media.
    std::fs::create_dir_all(app_data_dir)
      .map_err(|e| format!("Gagal menyiapkan folder data: {e}"))?;
    let path = Self::drive_config_path(app_data_dir);
    let json = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    let tmp_path = app_data_dir.join(format!(
      ".google_drive.json.tmp-{}-{}",
      std::process::id(),
      now_ms()
    ));
    let write_tmp = || -> Result<(), String> {
      std::fs::write(&tmp_path, &json)
        .map_err(|e| format!("Gagal menyimpan konfigurasi Drive: {e}"))?;
      #[cfg(unix)]
      {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600));
      }
      std::fs::rename(&tmp_path, &path)
        .map_err(|e| format!("Gagal menyimpan konfigurasi Drive: {e}"))
    };
    let result = write_tmp();
    if result.is_err() {
      let _ = std::fs::remove_file(&tmp_path);
    }
    result
  }

  pub async fn drive_status(&self) -> serde_json::Value {
    let app_data_dir = self.app_data_dir().await;
    let cfg = Self::load_drive_config(&app_data_dir);
    serde_json::json!({
      "mode": if cfg.mode == "drive" { "drive" } else { "local" },
      "connected": !cfg.refresh_token.is_empty(),
      // Email hanya ditampilkan saat terhubung; saat terputus ia
      // dipertahankan di file sebagai penanda pemilik peta `uploaded`.
      "email": if cfg.refresh_token.is_empty() { String::new() } else { cfg.email.clone() },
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
    // email + uploaded sengaja dipertahankan: bila nanti terhubung
    // lagi ke akun yang sama peta media tetap valid; bila akunnya
    // berbeda, drive_connect membersihkan peta itu.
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
    // Tempel dari Console bisa membawa spasi/baris baru tersembunyi di
    // tengah nilai; trim ujung saja tidak cukup dan Google menolaknya
    // sebagai invalid_client. Buang semua whitespace dari kedua nilai.
    let client_id: String = client_id.chars().filter(|c| !c.is_whitespace()).collect();
    let client_secret: String = client_secret.chars().filter(|c| !c.is_whitespace()).collect();
    if client_id.is_empty() {
      return Err("Isi OAuth Client ID dari Google Cloud Console dulu.".to_string());
    }
    if !client_id.ends_with(".apps.googleusercontent.com") {
      let shown: String = client_id.chars().take(12).collect();
      return Err(format!(
        "Client ID tidak berformat Google (terbaca diawali \"{shown}…\", harus berakhiran .apps.googleusercontent.com). Salin ulang dari Google Cloud Console > Google Auth Platform > Clients, atau impor file client_secret.json."
      ));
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
        // Request nyasar ke loopback (favicon.ico, prefetch, probe
        // lokal lain) tidak membawa code/error: abaikan dan tetap
        // menunggu callback asli, jangan batalkan login.
        if got_code.is_empty() && got_error.is_empty() {
          continue;
        }
        if got_state != state {
          return Err("State login Google tidak cocok, coba lagi.".to_string());
        }
        if !got_error.is_empty() {
          return Err(format!("Login Google ditolak: {got_error}"));
        }
        return Ok::<String, String>(got_code);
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
    let new_email = Self::drive_fetch_email(&client, &access_token)
      .await
      .unwrap_or_default();
    // Peta `uploaded` hanya valid untuk akun pemiliknya. Bila akun
    // berganti (atau email baru tidak terbaca sehingga kesamaan akun
    // tidak terbukti), bersihkan peta agar media tidak dianggap sudah
    // terunggah ke Drive akun lain / diunduh dengan fileId akun lama.
    if !cfg.email.is_empty() && cfg.email != new_email {
      cfg.uploaded.clear();
    }
    cfg.client_id = client_id;
    cfg.client_secret = client_secret;
    cfg.refresh_token = refresh_token;
    cfg.folder_id.clear();
    cfg.email = new_email;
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
      // Folder tersimpan bisa sudah dihapus/di-trash pengguna atau
      // milik akun sebelumnya; validasi dulu agar unggahan tidak
      // gagal selamanya memakai id basi.
      let resp = client
        .get(format!(
          "https://www.googleapis.com/drive/v3/files/{}?fields=id,trashed,mimeType",
          cfg.folder_id
        ))
        .bearer_auth(access_token)
        .send()
        .await
        .map_err(|e| e.to_string())?;
      if resp.status().is_success() {
        let json: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
        let trashed = json.get("trashed").and_then(|v| v.as_bool()).unwrap_or(false);
        let is_folder = json.get("mimeType").and_then(|v| v.as_str())
          == Some("application/vnd.google-apps.folder");
        if !trashed && is_folder {
          return Ok(cfg.folder_id.clone());
        }
      }
      cfg.folder_id.clear();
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
    let status = resp.status();
    let json: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
    if !status.is_success() {
      return Err(format!(
        "Drive menolak pencarian folder {DRIVE_FOLDER_NAME} ({status}). Hubungkan ulang akun Drive bila token kedaluwarsa."
      ));
    }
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
    // Multipart Drive dibatasi 5 MB; media video antar akun hampir
    // selalu lebih besar, jadi file besar wajib resumable upload.
    if bytes.len() > 5 * 1024 * 1024 {
      return Self::drive_upload_bytes_resumable(
        client,
        access_token,
        folder_id,
        name,
        mime,
        &bytes,
      )
      .await;
    }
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

  /// Resumable upload Drive untuk file > 5 MB, dikirim per potongan
  /// 8 MiB (kelipatan 256 KiB sesuai protokol Drive). Offset mengikuti
  /// header Range balasan 308 bila server hanya menerima sebagian.
  async fn drive_upload_bytes_resumable(
    client: &reqwest::Client,
    access_token: &str,
    folder_id: &str,
    name: &str,
    mime: &str,
    bytes: &[u8],
  ) -> Result<String, String> {
    let total = bytes.len() as u64;
    let resp = client
      .post("https://www.googleapis.com/upload/drive/v3/files?uploadType=resumable&fields=id")
      .bearer_auth(access_token)
      .header("Content-Type", "application/json; charset=UTF-8")
      .header("X-Upload-Content-Type", mime)
      .header("X-Upload-Content-Length", total.to_string())
      .json(&serde_json::json!({ "name": name, "parents": [folder_id] }))
      .send()
      .await
      .map_err(|e| format!("Gagal memulai unggahan {name} ke Drive: {e}"))?;
    let status = resp.status();
    if !status.is_success() {
      return Err(format!("Drive menolak memulai unggahan {name} ({status})."));
    }
    let session_url = resp
      .headers()
      .get(reqwest::header::LOCATION)
      .and_then(|v| v.to_str().ok())
      .map(|s| s.to_string())
      .ok_or_else(|| "Drive tidak memberi sesi unggahan resumable.".to_string())?;

    const CHUNK: usize = 8 * 1024 * 1024;
    let mut offset = 0usize;
    loop {
      let end = (offset + CHUNK).min(bytes.len());
      let chunk = bytes[offset..end].to_vec();
      let resp = client
        .put(&session_url)
        .header("Content-Length", chunk.len().to_string())
        .header(
          "Content-Range",
          format!("bytes {}-{}/{}", offset, end - 1, total),
        )
        .body(chunk)
        .send()
        .await
        .map_err(|e| format!("Gagal mengunggah {name} ke Drive: {e}"))?;
      let status = resp.status();
      if status.as_u16() == 308 {
        // Server menerima sebagian: lanjut dari byte sesudah Range.
        let next_offset = resp
          .headers()
          .get(reqwest::header::RANGE)
          .and_then(|v| v.to_str().ok())
          .and_then(|range| range.rsplit('-').next())
          .and_then(|last| last.trim().parse::<usize>().ok())
          .map(|last| last + 1)
          .unwrap_or(end);
        if next_offset <= offset || next_offset > bytes.len() {
          return Err(format!("Drive memberi offset unggahan tidak valid untuk {name}."));
        }
        offset = next_offset;
        if offset >= bytes.len() {
          return Err(format!("Unggahan {name} ke Drive tidak terkonfirmasi selesai."));
        }
        continue;
      }
      let json: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
      if !status.is_success() {
        return Err(format!("Drive menolak unggahan {name} ({status})."));
      }
      return json
        .get("id")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| "Drive tidak memberi id file.".to_string());
    }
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
    let mut failures: Vec<String> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&cache_dir) {
      for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().to_string();
        let Ok(meta) = ent.metadata() else { continue };
        if !meta.is_file() {
          continue;
        }
        // File sementara unduhan yang sedang berjalan bukan media utuh.
        if name.contains(".dl-") || Self::validate_media_cache_filename(&name).is_err() {
          continue;
        }
        if cfg.uploaded.contains_key(&name) {
          skipped += 1;
          if delete_local && cfg.mode == "drive" && std::fs::remove_file(ent.path()).is_ok() {
            freed += meta.len();
          }
          continue;
        }
        let bytes = match std::fs::read(ent.path()) {
          Ok(bytes) => bytes,
          Err(err) => {
            failures.push(format!("{name}: {err}"));
            continue;
          }
        };
        let mime = Self::mime_from_cache_filename(&name);
        let file_id = match Self::drive_upload_bytes(
          &client,
          &access_token,
          &folder_id,
          &name,
          mime,
          bytes,
        )
        .await
        {
          Ok(file_id) => file_id,
          Err(err) => {
            // Satu file gagal tidak membatalkan file lain, dan peta
            // file yang sudah berhasil tetap tersimpan di bawah.
            failures.push(err);
            continue;
          }
        };
        cfg.uploaded.insert(name.clone(), file_id);
        uploaded += 1;
        // Simpan peta SEBELUM menghapus file lokal: bila proses mati
        // sesudah hapus, media harus tetap bisa ditemukan di Drive.
        if let Err(err) = Self::save_drive_config(&app_data_dir, &cfg) {
          failures.push(format!("{name}: {err}"));
          continue;
        }
        if delete_local && cfg.mode == "drive" && std::fs::remove_file(ent.path()).is_ok() {
          freed += meta.len();
        }
      }
    }
    Self::save_drive_config(&app_data_dir, &cfg)?;
    if !failures.is_empty() {
      return Err(format!(
        "{uploaded} media terunggah, {} gagal. Pertama: {}",
        failures.len(),
        failures[0]
      ));
    }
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
    let mut failures: Vec<String> = Vec::new();
    for (name, file_id) in &cfg.uploaded {
      let safe = match Self::validate_media_cache_filename(name) {
        Ok(s) => s.to_string(),
        Err(_) => continue,
      };
      let dest = cache_dir.join(&safe);
      if dest.is_file() {
        continue;
      }
      let mut resp = match client
        .get(format!("https://www.googleapis.com/drive/v3/files/{file_id}?alt=media"))
        .bearer_auth(&access_token)
        .send()
        .await
      {
        Ok(resp) => resp,
        Err(err) => {
          failures.push(format!("{safe}: {err}"));
          continue;
        }
      };
      if !resp.status().is_success() {
        failures.push(format!("{safe}: Drive HTTP {}", resp.status().as_u16()));
        continue;
      }
      // Streaming ke file sementara dengan batas ukuran media cache
      // (50 MB): unduhan terputus tidak meninggalkan file setengah
      // yang dianggap utuh pada percobaan berikutnya.
      const MAX_MEDIA_BYTES: u64 = 50 * 1024 * 1024;
      if resp.content_length().is_some_and(|len| len > MAX_MEDIA_BYTES) {
        failures.push(format!("{safe}: file di Drive melebihi 50 MB"));
        continue;
      }
      let tmp_path = cache_dir.join(format!("{safe}.dl-{}", now_ms()));
      let mut written = 0u64;
      let mut write_result: Result<(), String> = Ok(());
      {
        use std::io::Write;
        let mut file = match std::fs::File::create(&tmp_path) {
          Ok(file) => file,
          Err(err) => {
            failures.push(format!("{safe}: {err}"));
            continue;
          }
        };
        loop {
          match resp.chunk().await {
            Ok(Some(chunk)) => {
              written = written.saturating_add(chunk.len() as u64);
              if written > MAX_MEDIA_BYTES {
                write_result = Err("file di Drive melebihi 50 MB".to_string());
                break;
              }
              if let Err(err) = file.write_all(&chunk) {
                write_result = Err(err.to_string());
                break;
              }
            }
            Ok(None) => break,
            Err(err) => {
              write_result = Err(err.to_string());
              break;
            }
          }
        }
        if write_result.is_ok() {
          if let Err(err) = file.flush() {
            write_result = Err(err.to_string());
          }
        }
        drop(file);
      }
      match write_result {
        Ok(()) => match std::fs::rename(&tmp_path, &dest) {
          Ok(()) => downloaded += 1,
          Err(err) => {
            let _ = std::fs::remove_file(&tmp_path);
            failures.push(format!("{safe}: {err}"));
          }
        },
        Err(err) => {
          let _ = std::fs::remove_file(&tmp_path);
          failures.push(format!("{safe}: {err}"));
        }
      }
    }
    if !failures.is_empty() {
      return Err(format!(
        "{downloaded} media terunduh, {} gagal. Pertama: {}",
        failures.len(),
        failures[0]
      ));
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
    // Backup harus bisa memulihkan keadaan penuh: riwayat, proxy,
    // dan konfigurasi aplikasi ikut (semuanya di dalam bundle
    // terenkripsi kata sandi pengguna).
    let (payload, _cookie_count) = self
      .build_sync_bundle_payload(app, true, None, true, true)
      .await?;
    let bundle_json = crate::sync_bundle::encrypt_sync_bundle(&payload, &passphrase)?;
    if bundle_json.len() > crate::sync_bundle::MAX_SYNC_BODY_BYTES {
      return Err(
        "Backup terenkripsi melebihi batas impor 16 MB, jadi tidak diunggah agar tidak menyimpan backup yang tidak bisa dipulihkan. Kurangi riwayat/media atau ekspor per akun."
          .to_string(),
      );
    }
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
