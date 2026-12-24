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
  /// Error login terakhir yang sempat dicatat backend. Ditampilkan di
  /// Pengaturan agar kegagalan sebelum token tersimpan tidak hilang
  /// tertimpa pesan lain.
  last_connect_error: String,
  /// Error unggah otomatis terakhir (mode Drive). Ditampilkan di
  /// Pengaturan; dibersihkan sesudah sapuan otomatis berhasil.
  auto_upload_error: String,
  /// Waktu sapuan unggah otomatis terakhir yang berhasil (ms).
  last_auto_upload_at_ms: u64,
  /// nama file cache -> fileId di Drive
  uploaded: HashMap<String, String>,
}

impl SessionManager {
  fn drive_config_path(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join("google_drive.json")
  }

  fn load_drive_config_checked(app_data_dir: &Path) -> Result<DriveConfig, String> {
    match std::fs::read_to_string(Self::drive_config_path(app_data_dir)) {
      Ok(raw) => serde_json::from_str(&raw).map_err(|e| {
        format!(
          "File konfigurasi Google Drive rusak/tidak terbaca ({e}). Impor ulang client_secret.json untuk menggantinya; file rusak akan disimpan sebagai cadangan, tidak ditimpa diam-diam."
        )
      }),
      Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(DriveConfig::default()),
      Err(err) => Err(format!("Gagal membaca konfigurasi Google Drive: {err}")),
    }
  }

  /// Muat konfigurasi untuk tindakan eksplisit pengguna (impor,
  /// hubungkan, putus, ganti mode). File rusak tidak ditimpa diam-diam:
  /// file lama dipindah menjadi cadangan `.corrupt-<waktu>` lebih dulu,
  /// baru konfigurasi kosong dipakai supaya pengguna tidak buntu.
  fn load_drive_config_for_write(app_data_dir: &Path) -> Result<DriveConfig, String> {
    match Self::load_drive_config_checked(app_data_dir) {
      Ok(cfg) => Ok(cfg),
      Err(err) => {
        let path = Self::drive_config_path(app_data_dir);
        if path.exists() {
          let backup = app_data_dir.join(format!("google_drive.json.corrupt-{}", now_ms()));
          std::fs::rename(&path, &backup).map_err(|e| {
            format!("{err} File rusak juga gagal dicadangkan: {e}")
          })?;
        }
        Ok(DriveConfig::default())
      }
    }
  }

  fn load_drive_config(app_data_dir: &Path) -> DriveConfig {
    Self::load_drive_config_checked(app_data_dir).unwrap_or_default()
  }

  fn normalize_drive_client_id(raw: &str) -> Result<String, String> {
    // Tempel dari Console bisa membawa spasi/baris baru tersembunyi di
    // tengah nilai; trim ujung saja tidak cukup dan Google menolaknya
    // sebagai invalid_client. Buang semua whitespace.
    let client_id: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    if client_id.is_empty() {
      return Err("Isi OAuth Client ID dari Google Cloud Console dulu.".to_string());
    }
    if !client_id.ends_with(".apps.googleusercontent.com") {
      let shown: String = client_id.chars().take(12).collect();
      return Err(format!(
        "Client ID tidak berformat Google (terbaca diawali \"{shown}…\", harus berakhiran .apps.googleusercontent.com). Salin ulang dari Google Cloud Console > Google Auth Platform > Clients, atau impor file client_secret.json."
      ));
    }
    Ok(client_id)
  }

  fn normalize_drive_client_secret(raw: &str) -> String {
    raw.chars().filter(|c| !c.is_whitespace()).collect()
  }

  /// Terapkan Client ID/Secret ke konfigurasi. Secret kosong berarti
  /// "pakai yang sudah tersimpan" hanya bila Client ID-nya sama;
  /// mengganti Client ID membatalkan refresh token lama karena token
  /// itu diterbitkan untuk client sebelumnya.
  fn apply_drive_client_config(
    cfg: &mut DriveConfig,
    client_id: String,
    client_secret: String,
  ) {
    if cfg.client_id != client_id {
      if !cfg.refresh_token.is_empty() {
        cfg.refresh_token.clear();
        cfg.folder_id.clear();
        cfg.mode = "local".to_string();
      }
      cfg.client_secret = client_secret;
    } else if !client_secret.is_empty() {
      cfg.client_secret = client_secret;
    }
    cfg.client_id = client_id;
  }

  fn record_drive_connect_error(app_data_dir: &Path, error: &str) {
    // Best effort dan tidak menimpa file rusak: bila konfigurasi tidak
    // terbaca, error aslinya lebih penting daripada catatan ini.
    if let Ok(mut cfg) = Self::load_drive_config_checked(app_data_dir) {
      cfg.last_connect_error = error.to_string();
      let _ = Self::save_drive_config(app_data_dir, &cfg);
    }
  }

  async fn write_drive_callback_page(
    socket: &mut tokio::net::TcpStream,
    success: bool,
    message: &str,
  ) {
    use tokio::io::AsyncWriteExt;
    let escaped = message
      .replace('&', "&amp;")
      .replace('<', "&lt;")
      .replace('>', "&gt;");
    let title = if success { "Login Google selesai" } else { "Login Google belum selesai" };
    let body = format!(
      "<html><body style=\"font-family:sans-serif;text-align:center;padding:40px\"><h2>Remuse-pro</h2><h3>{title}</h3><p>{escaped}</p></body></html>"
    );
    let status = if success { "200 OK" } else { "400 Bad Request" };
    let resp = format!(
      "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
      body.len(),
      body
    );
    let _ = socket.write_all(resp.as_bytes()).await;
    let _ = socket.shutdown().await;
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
    let (cfg, config_error) = match Self::load_drive_config_checked(&app_data_dir) {
      Ok(cfg) => (cfg, String::new()),
      Err(err) => (DriveConfig::default(), err),
    };
    serde_json::json!({
      "mode": if cfg.mode == "drive" { "drive" } else { "local" },
      "connected": !cfg.refresh_token.is_empty(),
      // Email hanya ditampilkan saat terhubung; saat terputus ia
      // dipertahankan di file sebagai penanda pemilik peta `uploaded`.
      "email": if cfg.refresh_token.is_empty() { String::new() } else { cfg.email.clone() },
      "hasClientId": !cfg.client_id.is_empty(),
      // Client ID bukan rahasia dan perlu ditampilkan ulang sesudah
      // aplikasi restart. Secret tidak pernah dikirim ke frontend;
      // cukup penanda bahwa secret tersimpan di backend.
      "clientId": cfg.client_id.clone(),
      "hasClientSecret": !cfg.client_secret.is_empty(),
      "lastConnectError": cfg.last_connect_error.clone(),
      "autoUploadError": cfg.auto_upload_error.clone(),
      "lastAutoUploadAtMs": cfg.last_auto_upload_at_ms,
      "configError": config_error,
      "uploadedCount": cfg.uploaded.len(),
    })
  }

  /// Simpan Client ID/Secret hasil impor client_secret.json (atau
  /// isian manual) ke backend segera, sebelum login dimulai. Dengan
  /// begitu restart/hang sesudah impor tidak mengosongkan kolom dan
  /// pengguna tidak perlu mengimpor ulang.
  pub async fn drive_save_client_config(
    &self,
    client_id: String,
    client_secret: String,
  ) -> Result<serde_json::Value, String> {
    let client_id = Self::normalize_drive_client_id(&client_id)?;
    let client_secret = Self::normalize_drive_client_secret(&client_secret);
    let app_data_dir = self.app_data_dir().await;
    let mut cfg = Self::load_drive_config_for_write(&app_data_dir)?;
    Self::apply_drive_client_config(&mut cfg, client_id, client_secret);
    cfg.last_connect_error.clear();
    Self::save_drive_config(&app_data_dir, &cfg)?;
    Ok(self.drive_status().await)
  }

  pub async fn drive_set_mode(
    self: &Arc<Self>,
    mode: String,
  ) -> Result<serde_json::Value, String> {
    let app_data_dir = self.app_data_dir().await;
    let mut cfg = Self::load_drive_config_for_write(&app_data_dir)?;
    if mode == "drive" && cfg.refresh_token.is_empty() {
      return Err("Hubungkan akun Google Drive dulu sebelum memilih penyimpanan Drive.".to_string());
    }
    cfg.mode = if mode == "drive" { "drive".to_string() } else { "local".to_string() };
    Self::save_drive_config(&app_data_dir, &cfg)?;
    // Baru pindah ke mode Drive: media grup yang sudah ada di cache
    // langsung disapu ke Drive di latar belakang, tanpa menunggu
    // tombol Unggah ditekan.
    if cfg.mode == "drive" {
      self.spawn_drive_auto_upload_media();
    }
    Ok(self.drive_status().await)
  }

  pub async fn drive_disconnect(&self) -> Result<serde_json::Value, String> {
    let app_data_dir = self.app_data_dir().await;
    let mut cfg = Self::load_drive_config_for_write(&app_data_dir)?;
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
    // WAJIB builder TLS aplikasi (preconfigured webpki-roots + ring).
    // builder reqwest polos memakai rustls-platform-verifier,
    // yang di Android panic karena tidak pernah diinisialisasi aplikasi
    // — aplikasi mati di tengah login Drive di HP.
    crate::platform::new_reqwest_client_builder()
      .timeout(std::time::Duration::from_secs(120))
      .build()
      .map_err(|e| e.to_string())
  }

  /// OAuth authorization-code + PKCE lewat loopback. Memblokir sampai pengguna
  /// selesai login di browser sistem (maks 5 menit).
  ///
  /// Urutan yang dijaga:
  /// 1. Client ID/Secret disimpan ke backend sebelum browser dibuka.
  /// 2. Di Android foreground service khusus Drive dinyalakan sebelum
  ///    browser dibuka, supaya proses tidak dibunuh saat di latar.
  /// 3. Halaman callback browser TIDAK menyatakan sukses saat code
  ///    diterima; socket ditahan sampai token ditukar DAN refresh
  ///    token selesai disimpan. Baru sesudah itu browser diberi
  ///    halaman sukses dan service dimatikan.
  pub async fn drive_connect(
    self: &Arc<Self>,
    app: &AppHandle,
    client_id: String,
    client_secret: String,
  ) -> Result<serde_json::Value, String> {
    use base64::Engine as _;
    use rand::RngCore;
    use sha2::Digest;

    static DRIVE_CONNECT_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _connect_guard = DRIVE_CONNECT_LOCK
      .try_lock()
      .map_err(|_| "Login Google Drive sedang berjalan. Selesaikan login itu dulu.".to_string())?;

    let client_id = Self::normalize_drive_client_id(&client_id)?;
    let mut client_secret = Self::normalize_drive_client_secret(&client_secret);
    let app_data_dir = self.app_data_dir().await;

    // Simpan konfigurasi client lebih dulu. Bila aplikasi mati di
    // tengah login, Client ID/Secret hasil impor tetap ada saat
    // Pengaturan dibuka lagi. Secret kosong memakai secret tersimpan
    // untuk Client ID yang sama.
    {
      let mut cfg = Self::load_drive_config_for_write(&app_data_dir)?;
      Self::apply_drive_client_config(&mut cfg, client_id.clone(), client_secret.clone());
      client_secret = cfg.client_secret.clone();
      cfg.last_connect_error.clear();
      Self::save_drive_config(&app_data_dir, &cfg)?;
    }

    // Jaga proses tetap hidup selama browser sistem di depan. Bila
    // service gagal dinyalakan, login dibatalkan sebelum browser
    // dibuka daripada memberi kesan sukses lalu mati di tengah.
    #[cfg(target_os = "android")]
    if let Err(err) = crate::platform::mobile::set_drive_oauth_background(app, true).await {
      let message = format!(
        "Aplikasi belum bisa dijaga tetap hidup selama login Google Drive, login dibatalkan sebelum browser dibuka: {err}"
      );
      Self::record_drive_connect_error(&app_data_dir, &message);
      return Err(message);
    }

    let result: Result<serde_json::Value, String> = async {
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

      // Callback asli mengembalikan code + socket yang belum dijawab.
      // Socket baru dijawab sukses sesudah token tersimpan di bawah.
      let (code, mut callback_socket) =
        tokio::time::timeout(std::time::Duration::from_secs(300), async {
          loop {
            let (mut socket, _) = listener.accept().await.map_err(|e| e.to_string())?;
            use tokio::io::AsyncReadExt;
            let mut buf = vec![0u8; 8192];
            let n = socket.read(&mut buf).await.map_err(|e| e.to_string())?;
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let first_line = req.lines().next().unwrap_or("").to_string();
            let path = first_line.split_whitespace().nth(1).unwrap_or("/").to_string();
            let parsed = Url::parse(&format!("http://127.0.0.1{path}"))
              .map_err(|e| e.to_string())?;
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
            // Request nyasar ke loopback (favicon.ico, prefetch, probe
            // lokal lain) tidak membawa code/error: jawab netral dan
            // tetap menunggu callback asli, jangan batalkan login dan
            // jangan menyatakan sukses.
            if got_code.is_empty() && got_error.is_empty() {
              Self::write_drive_callback_page(
                &mut socket,
                false,
                "Menunggu login Google selesai. Kembali ke browser untuk melanjutkan.",
              )
              .await;
              continue;
            }
            if got_state != state {
              let message = "State login Google tidak cocok, coba lagi.".to_string();
              Self::write_drive_callback_page(&mut socket, false, &message).await;
              return Err(message);
            }
            if !got_error.is_empty() {
              let message = format!("Login Google ditolak: {got_error}");
              Self::write_drive_callback_page(&mut socket, false, &message).await;
              return Err(message);
            }
            return Ok::<(String, tokio::net::TcpStream), String>((got_code, socket));
          }
        })
        .await
        .map_err(|_| "Login Google tidak selesai dalam 5 menit.".to_string())??;

      // Tukar code, ambil email, lalu simpan refresh token. Semua
      // kegagalan di tahap ini dijawab sebagai halaman gagal di
      // browser, bukan halaman sukses.
      let exchange: Result<serde_json::Value, String> = async {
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
            json
              .get("error_description")
              .or_else(|| json.get("error"))
              .and_then(|v| v.as_str())
              .unwrap_or("tidak diketahui")
          ));
        }
        let refresh_token = json
          .get("refresh_token")
          .and_then(|v| v.as_str())
          .unwrap_or("")
          .to_string();
        if refresh_token.is_empty() {
          return Err(
            "Google tidak memberi refresh token. Cabut akses Remuse-pro di akun Google lalu hubungkan lagi."
              .to_string(),
          );
        }
        let access_token = json
          .get("access_token")
          .and_then(|v| v.as_str())
          .unwrap_or("")
          .to_string();

        let mut cfg = Self::load_drive_config_for_write(&app_data_dir)?;
        // Email hanya penanda pemilik peta media; jangan menahan
        // penyimpanan token terlalu lama untuk itu.
        let new_email = tokio::time::timeout(
          std::time::Duration::from_secs(10),
          Self::drive_fetch_email(&client, &access_token),
        )
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
        // Peta `uploaded` hanya valid untuk akun pemiliknya. Bila akun
        // berganti (atau email baru tidak terbaca sehingga kesamaan
        // akun tidak terbukti), bersihkan peta agar media tidak
        // dianggap sudah terunggah ke Drive akun lain.
        if !cfg.email.is_empty() && cfg.email != new_email {
          cfg.uploaded.clear();
        }
        cfg.client_id = client_id.clone();
        cfg.client_secret = client_secret.clone();
        cfg.refresh_token = refresh_token;
        cfg.folder_id.clear();
        cfg.email = new_email;
        cfg.last_connect_error.clear();
        Self::save_drive_config(&app_data_dir, &cfg)?;
        Ok(self.drive_status().await)
      }
      .await;

      match exchange {
        Ok(status) => {
          // Titik ini refresh token sudah tersimpan di file lokal;
          // barulah browser boleh melihat halaman sukses.
          Self::write_drive_callback_page(
            &mut callback_socket,
            true,
            "Token Google Drive sudah tersimpan di aplikasi. Kembali ke Remuse-pro.",
          )
          .await;
          Ok(status)
        }
        Err(err) => {
          Self::write_drive_callback_page(
            &mut callback_socket,
            false,
            &format!("{err} Kembali ke Remuse-pro untuk melihat statusnya."),
          )
          .await;
          Err(err)
        }
      }
    }
    .await;

    #[cfg(target_os = "android")]
    if let Err(err) = crate::platform::mobile::set_drive_oauth_background(app, false).await {
      crate::observability::log_event(
        "WARN",
        "drive-oauth",
        &format!("foreground service login Drive gagal dimatikan: {err}"),
      );
    }

    if let Err(err) = &result {
      Self::record_drive_connect_error(&app_data_dir, err);
    } else if Self::load_drive_config(&app_data_dir).mode == "drive" {
      // Terhubung ulang saat mode Drive masih aktif: sapu media yang
      // tertunda selama token lama tidak bisa dipakai.
      self.spawn_drive_auto_upload_media();
    }
    result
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
  /// Ini jalur manual (tombol di Pengaturan); unggah otomatis memakai
  /// jalur yang sama tanpa menghapus berkas lokal.
  pub async fn drive_upload_media(&self, delete_local: bool) -> Result<serde_json::Value, String> {
    self.drive_upload_media_inner(delete_local, false).await
  }

  /// Picu unggah otomatis media grup ke Drive di latar belakang.
  ///
  /// Hanya bekerja saat mode penyimpanan = Google Drive dan akun
  /// terhubung; selain itu diam saja. Pemicu yang datang beruntun
  /// (banyak media dalam satu putaran grup) dikoalesi menjadi satu
  /// sapuan berjalan + paling banyak satu sapuan susulan, jadi tidak
  /// ada unggahan dobel dan tidak ada antrean tak terbatas. Berkas
  /// lokal TIDAK dihapus: tampilan dan penerusan ke anggota tetap
  /// memakai cache lokal, Drive menerima salinannya. Menghapus lokal
  /// tetap pilihan manual lewat tombol Unggah + centang hapus,
  /// karena jalur ambil-kembali otomatis dari Drive belum ada di
  /// penerusan anggota.
  pub fn spawn_drive_auto_upload_media(self: &Arc<Self>) {
    #[derive(Default)]
    struct AutoState {
      running: bool,
      pending: bool,
    }
    static AUTO_STATE: std::sync::Mutex<AutoState> = std::sync::Mutex::new(AutoState {
      running: false,
      pending: false,
    });
    {
      let mut state = match AUTO_STATE.lock() {
        Ok(state) => state,
        Err(poisoned) => poisoned.into_inner(),
      };
      state.pending = true;
      if state.running {
        return;
      }
      state.running = true;
    }
    let mgr = Arc::clone(self);
    tauri::async_runtime::spawn(async move {
      loop {
        {
          let mut state = match AUTO_STATE.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
          };
          state.pending = false;
        }
        mgr.drive_auto_upload_once().await;
        let mut state = match AUTO_STATE.lock() {
          Ok(state) => state,
          Err(poisoned) => poisoned.into_inner(),
        };
        if !state.pending {
          state.running = false;
          return;
        }
      }
    });
  }

  /// Satu sapuan unggah otomatis. Kegagalan tidak mengganggu grup:
  /// dicatat ke konfigurasi (tampil di Pengaturan) dan log, lalu
  /// dicoba lagi pada pemicu berikutnya sesudah jeda minimum agar
  /// token/jaringan bermasalah tidak dipukul beruntun.
  async fn drive_auto_upload_once(&self) {
    static LAST_AUTO_FAIL_MS: AtomicU64 = AtomicU64::new(0);
    const AUTO_FAIL_COOLDOWN_MS: u64 = 60_000;
    let last_fail = LAST_AUTO_FAIL_MS.load(Ordering::SeqCst);
    let now = now_ms();
    if last_fail > 0 && now.saturating_sub(last_fail) < AUTO_FAIL_COOLDOWN_MS {
      tokio::time::sleep(std::time::Duration::from_millis(
        AUTO_FAIL_COOLDOWN_MS - now.saturating_sub(last_fail),
      ))
      .await;
    }
    let app_data_dir = self.app_data_dir().await;
    let cfg = Self::load_drive_config(&app_data_dir);
    if cfg.mode != "drive" || cfg.refresh_token.is_empty() {
      return;
    }
    match self.drive_upload_media_inner(false, true).await {
      Ok(result) => {
        LAST_AUTO_FAIL_MS.store(0, Ordering::SeqCst);
        let uploaded = result
          .get("uploaded")
          .and_then(|v| v.as_u64())
          .unwrap_or(0);
        if uploaded > 0 {
          crate::observability::log_event(
            "INFO",
            "drive-auto-upload",
            &format!("{uploaded} media grup terunggah otomatis ke Google Drive"),
          );
        }
        // Catat keberhasilan + bersihkan error lama. Muat ulang dulu
        // agar peta `uploaded` hasil sapuan tidak tertimpa salinan
        // konfigurasi dari sebelum sapuan.
        if let Ok(mut cfg) = Self::load_drive_config_checked(&app_data_dir) {
          if !cfg.auto_upload_error.is_empty() || uploaded > 0 {
            cfg.auto_upload_error.clear();
            cfg.last_auto_upload_at_ms = now_ms();
            let _ = Self::save_drive_config(&app_data_dir, &cfg);
          }
        }
      }
      Err(err) => {
        LAST_AUTO_FAIL_MS.store(now_ms(), Ordering::SeqCst);
        crate::observability::log_event(
          "WARN",
          "drive-auto-upload",
          &format!("unggah otomatis media ke Drive gagal: {err}"),
        );
        if let Ok(mut cfg) = Self::load_drive_config_checked(&app_data_dir) {
          cfg.auto_upload_error = err;
          let _ = Self::save_drive_config(&app_data_dir, &cfg);
        }
      }
    }
  }

  /// Nama berkas cache media yang layak diunggah (bukan berkas
  /// sementara unduhan, nama sah). Dipakai sapuan manual maupun
  /// otomatis agar keduanya melihat daftar yang sama.
  fn drive_uploadable_cache_names(cache_dir: &Path) -> Vec<String> {
    let mut names = Vec::new();
    if let Ok(rd) = std::fs::read_dir(cache_dir) {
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
        names.push(name);
      }
    }
    names.sort();
    names
  }

  async fn drive_upload_media_inner(
    &self,
    delete_local: bool,
    auto: bool,
  ) -> Result<serde_json::Value, String> {
    // Satu sapuan unggah pada satu waktu: manual dan otomatis tidak
    // boleh mengunggah berkas yang sama dua kali atau saling menimpa
    // peta `uploaded` di file konfigurasi.
    static DRIVE_UPLOAD_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _upload_guard = DRIVE_UPLOAD_LOCK.lock().await;
    let app_data_dir = self.app_data_dir().await;
    let mut cfg = Self::load_drive_config(&app_data_dir);
    if auto && (cfg.mode != "drive" || cfg.refresh_token.is_empty()) {
      return Ok(serde_json::json!({ "uploaded": 0, "skipped": 0, "freedBytes": 0 }));
    }
    let cache_dir = app_data_dir.join("media_cache");
    let names = Self::drive_uploadable_cache_names(&cache_dir);
    // Tidak ada yang perlu diunggah (dan tidak ada lokal yang diminta
    // dihapus): jangan segarkan token / panggil jaringan sama sekali.
    // Pemicu otomatis datang tiap media grup berubah, jadi jalur
    // kosong ini harus murah.
    let pending: Vec<&String> = names
      .iter()
      .filter(|name| !cfg.uploaded.contains_key(*name))
      .collect();
    if pending.is_empty() && !(delete_local && cfg.mode == "drive") {
      return Ok(serde_json::json!({
        "uploaded": 0,
        "skipped": names.len(),
        "freedBytes": 0
      }));
    }
    let access_token = Self::drive_access_token(&cfg).await?;
    let client = Self::drive_http_client()?;
    let folder_id = Self::drive_ensure_folder(&client, &access_token, &mut cfg).await?;
    let mut uploaded = 0usize;
    let mut skipped = 0usize;
    let mut freed = 0u64;
    let mut failures: Vec<String> = Vec::new();
    for name in &names {
      // Mode diganti ke Lokal / akun diputus di tengah sapuan
      // otomatis: berhenti, sisanya menunggu mode Drive lagi.
      if auto {
        let fresh = Self::load_drive_config(&app_data_dir);
        if fresh.mode != "drive" || fresh.refresh_token.is_empty() {
          break;
        }
      }
      let path = cache_dir.join(name);
      let Ok(meta) = std::fs::metadata(&path) else {
        continue;
      };
      if cfg.uploaded.contains_key(name) {
        skipped += 1;
        if delete_local && cfg.mode == "drive" && std::fs::remove_file(&path).is_ok() {
          freed += meta.len();
        }
        continue;
      }
      let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) => {
          failures.push(format!("{name}: {err}"));
          continue;
        }
      };
      let mime = Self::mime_from_cache_filename(name);
      let file_id = match Self::drive_upload_bytes(
        &client,
        &access_token,
        &folder_id,
        name,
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
      uploaded += 1;
      // Simpan peta SEBELUM menghapus file lokal: bila proses mati
      // sesudah hapus, media harus tetap bisa ditemukan di Drive.
      // Gabungkan ke konfigurasi TERBARU di disk, bukan salinan dari
      // awal sapuan: pengguna bisa saja baru pindah mode ke Lokal,
      // memutus akun, atau mengganti Client ID di tengah unggahan,
      // dan pilihan itu tidak boleh tertimpa hidup lagi oleh sapuan.
      match Self::load_drive_config_checked(&app_data_dir) {
        Ok(mut fresh) => {
          fresh.uploaded.insert(name.clone(), file_id);
          if fresh.folder_id.is_empty() {
            fresh.folder_id = folder_id.clone();
          }
          if let Err(err) = Self::save_drive_config(&app_data_dir, &fresh) {
            failures.push(format!("{name}: {err}"));
            continue;
          }
          cfg = fresh;
        }
        Err(err) => {
          failures.push(format!("{name}: {err}"));
          break;
        }
      }
      if delete_local && cfg.mode == "drive" && std::fs::remove_file(&path).is_ok() {
        freed += meta.len();
      }
    }
    // Simpan akhir juga digabung ke konfigurasi terbaru (alasan sama
    // seperti simpan per berkas di atas).
    {
      let mut fresh = Self::load_drive_config_checked(&app_data_dir)?;
      for (name, file_id) in &cfg.uploaded {
        fresh
          .uploaded
          .entry(name.clone())
          .or_insert_with(|| file_id.clone());
      }
      if fresh.folder_id.is_empty() {
        fresh.folder_id = cfg.folder_id.clone();
      }
      Self::save_drive_config(&app_data_dir, &fresh)?;
    }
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
    // Backup baru: kata sandi minimal 10 karakter. Restore backup
    // lama tidak lewat sini dan tetap menerima kata sandi lama.
    let passphrase = crate::sync_bundle::validate_new_backup_passphrase(&passphrase)?;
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

#[cfg(test)]
mod drive_oauth_tests {
  use super::*;

  #[test]
  fn imported_client_config_is_normalized_and_secret_is_preserved_for_same_client() {
    let client_id = SessionManager::normalize_drive_client_id(
      " 123-abc.apps.googleusercontent.com\n",
    )
    .unwrap();
    assert_eq!(client_id, "123-abc.apps.googleusercontent.com");

    let mut cfg = DriveConfig::default();
    SessionManager::apply_drive_client_config(
      &mut cfg,
      client_id.clone(),
      "secret-1".to_string(),
    );
    // Login berikutnya boleh mengosongkan kolom secret; backend
    // memakai secret tersimpan untuk Client ID yang sama.
    SessionManager::apply_drive_client_config(&mut cfg, client_id, String::new());
    assert_eq!(cfg.client_secret, "secret-1");
  }

  #[test]
  fn auto_upload_only_lists_complete_cache_files() {
    let dir = std::env::temp_dir().join(format!(
      "remuse-drive-auto-test-{}",
      std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("abc123.png"), b"x").unwrap();
    std::fs::write(dir.join("def456.mp4"), b"x").unwrap();
    // Berkas sementara unduhan dan indeks tersembunyi bukan media utuh.
    std::fs::write(dir.join("ghi789.png.dl-123"), b"x").unwrap();
    std::fs::write(dir.join(".shared-files-protected.json"), b"[]").unwrap();
    let names = SessionManager::drive_uploadable_cache_names(&dir);
    assert_eq!(names, vec!["abc123.png".to_string(), "def456.mp4".to_string()]);
    let _ = std::fs::remove_dir_all(&dir);
  }

  #[test]
  fn old_drive_config_without_auto_fields_still_loads() {
    // Konfigurasi lama (sebelum unggah otomatis) tidak punya field
    // auto_upload_*; serde default harus tetap memuatnya.
    let cfg: DriveConfig = serde_json::from_str(
      r#"{"mode":"drive","refreshToken":"token","uploaded":{"a.png":"id1"}}"#,
    )
    .unwrap();
    assert_eq!(cfg.mode, "drive");
    assert!(cfg.auto_upload_error.is_empty());
    assert_eq!(cfg.last_auto_upload_at_ms, 0);
    assert_eq!(cfg.uploaded.len(), 1);
  }

  #[test]
  fn changing_client_id_clears_refresh_token_from_old_client() {
    let mut cfg = DriveConfig {
      mode: "drive".to_string(),
      client_id: "old.apps.googleusercontent.com".to_string(),
      client_secret: "old-secret".to_string(),
      refresh_token: "old-refresh".to_string(),
      folder_id: "folder".to_string(),
      ..DriveConfig::default()
    };
    SessionManager::apply_drive_client_config(
      &mut cfg,
      "new.apps.googleusercontent.com".to_string(),
      "new-secret".to_string(),
    );
    assert_eq!(cfg.mode, "local");
    assert!(cfg.refresh_token.is_empty());
    assert!(cfg.folder_id.is_empty());
    assert_eq!(cfg.client_secret, "new-secret");
  }
}
