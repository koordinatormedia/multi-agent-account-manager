# Telegram Online — Muse di Grup Telegram Tanpa Aplikasi

Daemon mandiri (program latar belakang) berbahasa Rust yang membuat akun-akun
Muse Anda **online di satu grup Telegram**, tanpa perlu aplikasi Remuse-pro
terbuka di HP/PC. Daemon ini dirancang jalan terus-menerus di VPS
(misalnya Altare), jadi anggota grup tetap bisa dipanggil kapan saja
walaupun HP mati atau aplikasi ditutup.

Satu daemon = **satu bot Telegram** yang mewakili **semua anggota** di
config. Setiap balasan diberi label nama anggota, contoh:

```text
[Muse 1] Siap, saya kerjakan sekarang.
[Gemini] Setuju dengan Muse 1, tapi perhatikan bagian ini…
```

Kenapa satu bot, bukan satu bot per anggota? Karena **bot Telegram tidak
bisa membaca pesan bot lain**. Kalau tiap anggota punya bot sendiri,
anggota tidak akan bisa saling membaca dan menanggapi di grup. Dengan satu
bot berlabel nama, semua anggota membaca pesan yang sama dan bisa saling
menanggapi.

---

## Cara kerja singkat

1. Anda mengirim pesan di grup Telegram.
2. Daemon memeriksa: apakah pesan berasal dari `chat_id` grup yang
   terdaftar **dan** pengirimnya ada di `owner_ids`? Kalau tidak, pesan
   **diabaikan diam-diam** (tidak dibalas, tidak ada tanda apa pun).
3. Kalau lolos, daemon menentukan anggota mana yang harus menjawab
   (lihat aturan sebutan di bawah), mengirim pesan ke akun Muse anggota
   tersebut, lalu memposting balasannya ke grup dengan label nama.

---

## Syarat

- VPS Linux (mis. Altare) yang bisa jalan 24 jam, dengan akses SSH.
- Rust terpasang di VPS untuk build (`cargo --version` harus jalan).
  Kalau belum ada, pasang dari <https://rustup.rs>.
- Satu bot Telegram baru (dibuat lewat @BotFather, langkah di bawah).
- Untuk tiap anggota: `account_uuid` dan `cookie_header` dari sesi login
  Muse **milik Anda sendiri**.

---

## Langkah 1 — Buat bot di @BotFather

1. Buka Telegram, cari **@BotFather**, tekan **Start**.
2. Kirim `/newbot`.
3. Isi nama tampilan bot, misalnya `Remuse Grup`.
4. Isi username bot, harus diakhiri `bot`, misalnya `remuse_grup_bot`.
   Username harus unik; kalau ditolak, coba nama lain.
5. BotFather membalas dengan **token bot**, bentuknya seperti
   `123456789:AAE...`. Token ini rahasia — jangan kirim ke siapa pun,
   jangan posting di grup. Token ini nanti diisi ke `bot_token` di config.
6. **Matikan mode privasi bot** (wajib, supaya bot bisa membaca semua
   pesan grup, bukan hanya perintah):
   - Kirim `/setprivacy` ke @BotFather.
   - Pilih bot yang baru dibuat.
   - Pilih **Disable**.
   - BotFather membalas konfirmasi bahwa mode privasi dimatikan.
7. Masukkan bot ke grup Telegram Anda:
   - Buka grup → nama grup → **Add members** / **Tambah anggota** →
     cari username bot → tambahkan.
   - Urutan penting: matikan privasi **sebelum** bot dimasukkan. Kalau
     bot sudah terlanjur masuk sebelum privasi dimatikan, keluarkan bot
     dari grup lalu masukkan lagi, supaya pengaturan baru berlaku.

> Catatan: bot tidak perlu dijadikan admin grup untuk fungsi dasar ini.

## Langkah 2 — Cari `chat_id` grup dan ID Anda (`owner_ids`)

- `chat_id` grup Telegram selalu **angka negatif** (grup biasa diawali
  `-`, supergrup biasanya diawali `-100`), contoh `-1001234567890`.
- `owner_ids` adalah ID angka akun Telegram Anda sendiri (bukan username),
  contoh `123456789`.

Cara paling pasti untuk mendapatkan keduanya:

1. Pastikan bot sudah masuk grup dan mode privasi sudah **Disable**.
2. Kirim satu pesan apa saja di grup, misalnya `halo`.
3. Buka alamat berikut di browser (ganti `<TOKEN>` dengan token bot Anda):

   ```text
   https://api.telegram.org/bot<TOKEN>/getUpdates
   ```

4. Di hasil yang tampil, cari bagian `"chat":{"id":-100...}` — angka
   negatif itulah `chat_id`. Cari juga `"from":{"id":123...}` pada pesan
   yang Anda kirim — itulah ID Anda untuk `owner_ids`.

Peringatan: alamat di atas mengandung token bot. Jangan kirim alamat itu
ke siapa pun, jangan screenshot lalu dibagikan. Tutup tab-nya setelah
selesai.

## Langkah 3 — Pengaturan awal di aplikasi (cara utama)

Di Remuse-pro: Pengaturan → Saluran pesan luar → bagian **Muse Online
Telegram (tanpa aplikasi)** → **Unduh file pengaturan awal**. File
`telegram-online.json` itu sudah berisi token bot, Chat ID grup,
pemilik, akun Muse beserta cookie dan proxy-nya, serta aturan awal.
Pasang file itu di VPS sebagai config daemon (chmod 600), jalankan
daemon, sesudah itu Muse online lewat Telegram saja tanpa aplikasi.

Aturan bisa diubah dinamis dua cara, tanpa restart: perintah
`/aturan ...` di grup Telegram, atau edit bagian `rules`/anggota/
pemilik di file config (daemon memuat ulang file yang berubah;
token bot dan Chat ID baru berlaku sesudah restart).

Cara manual di bawah hanya bila tidak memakai aplikasi.

## Langkah 3b — Isi file config manual

Salin contoh config, lalu edit isinya:

```bash
cp config.example.json config.json
nano config.json
```

Isi field-nya:

| Field | Wajib | Keterangan |
|---|---|---|
| `bot_token` | Ya | Token dari @BotFather (Langkah 1). Rahasia. |
| `chat_id` | Ya | ID grup, **angka negatif**. Hanya grup ini yang dilayani. |
| `owner_ids` | Ya | Daftar ID angka Telegram yang boleh memerintah, contoh `[123456789]`. Boleh lebih dari satu orang. |
| `members` | Ya | Daftar anggota (akun Muse), minimal satu. Urutan penting: anggota **pertama** yang menjawab pesan tanpa sebutan. |
| `state_path` | Tidak | Path file state daemon. Boleh dikosongkan/dihapus; isi bila ingin state disimpan di folder khusus yang bisa ditulis user service, contoh `"/var/lib/remuse-telegram-online/state.json"`. |

Tiap anggota di `members`:

| Field | Wajib | Keterangan |
|---|---|---|
| `name` | Ya | Nama panggilan anggota, dipakai untuk label balasan dan sebutan `@Nama`. Pakai nama tanpa spasi supaya mudah disebut, contoh `"Muse1"`, `"Gemini"`. |
| `account_uuid` | Ya | UUID akun Muse anggota ini. |
| `cookie_header` | Ya | Header `Cookie` dari sesi login Muse milik Anda sendiri untuk akun ini. **Ini kunci akun** — lihat peringatan keamanan di bawah. |
| `proxy_url` | Tidak | Proxy khusus untuk anggota ini, contoh `"http://user:password@host:port"`. Isi `null` atau hapus field-nya kalau tidak pakai proxy. |
| `auto_approve` | Ya | Cara anggota menyetujui permintaan izin/tindakan: `"manual"` = selalu tanya dulu, `"safe"` = tindakan aman disetujui otomatis, yang berisiko tetap tanya, `"all"` = semua disetujui otomatis. Mulai dari `"manual"` atau `"safe"`; `"all"` hanya kalau Anda benar-benar paham risikonya. |

Contoh config lengkap ada di [`config.example.json`](config.example.json).

Setelah config terisi, **kunci izin file-nya** supaya hanya pemilik yang
bisa membaca:

```bash
chmod 600 config.json
```

## Langkah 4 — Build

Di VPS, masuk ke folder ini lalu build versi release:

```bash
cd telegram-online
cargo build --release
```

Hasilnya binary bernama `telegram-online` di
`target/release/telegram-online`.

## Langkah 5 — Jalankan

Daemon membaca lokasi file config dari variabel lingkungan
`REMUSE_TG_CONFIG`. Contoh menjalankan langsung untuk uji coba:

```bash
REMUSE_TG_CONFIG=/path/ke/config.json ./target/release/telegram-online
```

Ganti `/path/ke/config.json` dengan path config Anda yang sebenarnya.
Biarkan terminal terbuka, lalu uji di grup: kirim `/status`. Kalau bot
membalas, daemon jalan. Tekan `Ctrl+C` untuk menghentikan uji coba ini.

Untuk jalan permanen 24 jam, pakai systemd (langkah berikutnya) — jangan
mengandalkan terminal SSH yang terbuka.

## Langkah 6 — Jalan permanen dengan systemd

Contoh unit ada di
[`remuse-telegram-online.service`](remuse-telegram-online.service).
Sesuaikan dulu path binary, path config, dan `User=` di dalamnya dengan
VPS Anda, lalu:

```bash
sudo cp remuse-telegram-online.service /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now remuse-telegram-online
sudo systemctl status remuse-telegram-online
```

Melihat log daemon:

```bash
journalctl -u remuse-telegram-online -f
```

Menghentikan / menyalakan ulang:

```bash
sudo systemctl stop remuse-telegram-online
sudo systemctl restart remuse-telegram-online
```

Pastikan user yang menjalankan service bisa membaca file config, dan file
config tetap `chmod 600` milik user tersebut.

---

## Perintah di grup

Perintah hanya dilayani dari grup terdaftar dan dari `owner_ids`.
Pengirim lain diabaikan diam-diam, termasuk untuk perintah ini.

| Perintah | Fungsi |
|---|---|
| `/status` | Menampilkan status daemon dan anggota yang online. |
| `/anggota` | Menampilkan daftar anggota yang terdaftar di config. |
| `/aturan` | Menampilkan aturan aktif. Bisa diubah dinamis, berlaku seketika: `/aturan singkat on|off`, `/aturan tanpa-sebutan first|all|none`, `/aturan tambah <teks>`, `/aturan hapus-tambahan`, `/aturan reset`. |
| `/hentikan` | Menghentikan pekerjaan anggota yang sedang berjalan. |

## Aturan sebutan (siapa yang menjawab)

| Pesan Anda | Yang menjawab |
|---|---|
| `@Nama ...` | Hanya anggota bernama itu. Contoh: `@Muse1 tolong cek ini`. Nama harus sama persis dengan `name` di config. |
| `@semua ...` | Semua anggota menjawab. |
| Tanpa sebutan | Hanya **anggota pertama** di config yang menjawab. |

Contoh:

```text
@Muse1 ringkas dokumen ini
@semua pendapat kalian soal rencana ini?
halo, ada yang online?        <- dijawab anggota pertama saja
```

---

## Aturan keamanan yang ketat (sengaja)

- **Hanya satu grup**: pesan dari `chat_id` lain — grup lain maupun chat
  pribadi ke bot — diabaikan diam-diam.
- **Hanya pemilik**: di grup yang benar pun, hanya pengirim yang ID-nya
  ada di `owner_ids` yang dilayani. Anggota grup lain yang bukan owner
  tidak bisa memerintah anggota Muse Anda, dan pesan mereka tidak
  dibalas apa pun.
- Diabaikan **diam-diam** artinya daemon tidak membalas, tidak memberi
  tanda error, dan tidak menunjukkan bahwa bot aktif ke pihak yang tidak
  berhak.

Kalau Anda mengganti grup, ubah `chat_id` di config lalu restart daemon.
Kalau ingin menambah orang yang boleh memerintah, tambahkan ID angka
Telegram-nya ke `owner_ids` — pikirkan baik-baik, karena orang itu bisa
memerintah akun Muse Anda lewat grup.

## Peringatan keamanan — baca sebelum mengisi config

- **`cookie_header` adalah kunci akun Muse Anda.** Siapa pun yang
  memegangnya bisa masuk dan bertindak sebagai akun tersebut, tanpa
  password. Perlakukan seperti password utama.
- **File config wajib `chmod 600`** dan hanya boleh ada di VPS Anda.
  Jangan kirim file config (atau isinya) ke chat Telegram, WhatsApp,
  email, GitHub, atau siapa pun — termasuk ke grup tempat bot berada.
  `config.example.json` aman dibagikan karena isinya contoh palsu;
  `config.json` asli **tidak**.
- **Token bot juga rahasia.** Siapa pun yang memegang token bisa
  mengendalikan bot. Kalau token bocor, buat token baru lewat @BotFather
  (`/revoke` lalu pilih bot) dan ganti `bot_token` di config.
- Kalau `cookie_header` dicurigai bocor, segera logout sesi Muse
  tersebut / ganti password akun Muse supaya cookie lama tidak berlaku,
  lalu isi cookie baru ke config.
- `proxy_url` bila berisi password juga ikut rahasia — alasan lain file
  config harus `chmod 600`.
- Daemon ini menjalankan akun Anda dari VPS. Amankan VPS-nya: password
  SSH yang kuat / kunci SSH, dan jangan jalankan daemon sebagai root
  kalau tidak perlu (contoh unit systemd sudah memakai user khusus).

## Masalah umum

| Gejala | Kemungkinan penyebab |
|---|---|
| Bot tidak membalas apa pun | Mode privasi belum **Disable**, atau bot dimasukkan ke grup sebelum privasi dimatikan (keluarkan lalu masukkan lagi). Bisa juga `chat_id`/`owner_ids` salah — ingat, pengirim tak terdaftar memang diabaikan diam-diam. |
| Bot hanya membalas perintah `/...`, pesan biasa tidak | Mode privasi masih aktif. Ulangi `/setprivacy` → **Disable**, lalu keluarkan dan masukkan lagi botnya. |
| `/status` tidak dibalas padahal daemon jalan | ID Telegram Anda belum ada di `owner_ids`, atau `chat_id` bukan grup ini. Cek lagi Langkah 2. |
| Anggota tertentu error terus | `account_uuid`/`cookie_header` anggota itu salah atau sesinya sudah kedaluwarsa — login ulang akun tersebut dan perbarui config, lalu restart daemon. |
| Daemon langsung berhenti saat start | Path di `REMUSE_TG_CONFIG` salah, config bukan JSON valid (cek koma/kurung), atau user service tidak bisa membaca file config. Lihat log: `journalctl -u remuse-telegram-online -n 50`. |

## Batasan yang jujur

- Satu bot untuk semua anggota, balasan berlabel nama — ini disengaja,
  karena bot Telegram tidak bisa membaca bot lain.
- Daemon hanya melayani **satu grup** dan **owner terdaftar**. Ini bukan
  bot publik.
- Kalau VPS mati atau daemon berhenti, anggota ikut offline sampai daemon
  jalan lagi (systemd akan menyalakannya ulang otomatis bila crash,
  sesuai contoh unit).
- Sesi Muse bisa kedaluwarsa; bila itu terjadi anggota berhenti
  menjawab sampai `cookie_header` diperbarui.
