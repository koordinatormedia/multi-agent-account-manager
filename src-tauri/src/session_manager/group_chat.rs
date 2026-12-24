use super::*;

// Satu bagian balasan bebas/terarah sesudah [[PESAN_BARU]] dipecah:
// teks substantif menjadi pesan sendiri, penanda menjadi reaksi saja.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum GroupFreeReplyPart {
  Text(String),
  Reaction(String),
}

impl SessionManager {
  pub(crate) fn normalize_group_member_key(raw: &AccountKey) -> Option<AccountKey> {
    if raw.provider_id.is_cue() {
      let (base, role) = parse_cue_role_uuid(&raw.uuid)?;
      let uuid = match role {
        Some(uid) => format_cue_role_uuid(&base, &uid),
        None => base,
      };
      Some(AccountKey {
        provider_id: raw.provider_id.clone(),
        uuid,
      })
    } else {
      normalize_uuid(&raw.uuid).map(|uuid| AccountKey {
        provider_id: raw.provider_id.clone(),
        uuid,
      })
    }
  }

  pub(super) fn find_group_member_account_locked<'a>(
    locked: &'a InnerState,
    key: &AccountKey,
  ) -> Option<&'a AccountRecord> {
    let base = base_account_key(key);
    locked
      .store
      .accounts
      .iter()
      .find(|a| a.provider_id == base.provider_id && a.uuid == base.uuid)
  }

  pub(crate) fn resolve_member_alias_locked(locked: &InnerState, key: &AccountKey) -> Option<String> {
    if key.provider_id.is_external() {
      locked
        .store
        .external_agents
        .iter()
        .find(|e| e.account_key() == *key)
        .map(|e| e.name.clone())
    } else {
      let acc = Self::find_group_member_account_locked(locked, key)?;
      if let Some(role_uid) = cue_role_uid_from_key(key) {
        if let Some(prof) = acc.cue_agents.iter().find(|p| p.agent_uid == role_uid) {
          let role_name = prof.name.trim();
          if !role_name.is_empty() {
            return Some(format!("{}·{}", role_name, acc.alias.trim()));
          }
        }
      }
      let alias = acc.alias.trim();
      if alias.is_empty()
        || matches!(alias, "待登录账号" | "已登录账号" | "Akun" | "内置大脑")
      {
        // Placeholder generik tampil "Akun N" sesuai urutan daftar,
        // sama seperti permukaan lain.
        let idx = locked
          .store
          .accounts
          .iter()
          .position(|a| a.provider_id == acc.provider_id && a.uuid == acc.uuid)
          .unwrap_or(0);
        return Some(format!("Akun {}", idx + 1));
      }
      Some(acc.alias.clone())
    }
  }

  pub(super) fn is_account_group_eligible(acc: &AccountRecord, now: u64) -> bool {
    resolve_provider(&acc.provider_id).is_some_and(|s| s.info.enabled)
      && acc.auth_state == AuthState::Authenticated
      && acc.cookie_expires_at_ms.is_none_or(|exp| exp > now)
  }

  pub(super) fn normalize_group_members(
    locked: &InnerState,
    raw_members: Vec<AccountKey>,
    allowed_existing: Option<&[AccountKey]>,
  ) -> Result<Vec<AccountKey>, String> {
    let now = now_ms();
    let mut members = Vec::new();
    for raw in raw_members {
      let Some(key) = Self::normalize_group_member_key(&raw) else {
        continue;
      };
      if members.contains(&key) {
        continue;
      }
      if key.provider_id.is_external() {
        if !locked
          .store
          .external_agents
          .iter()
          .any(|e| e.account_key() == key)
        {
          return Err("Anggota API/CLI terpilih tidak ada atau sudah dihapus".to_string());
        }
        members.push(key);
        continue;
      }
      let Some(acc) = Self::find_group_member_account_locked(locked, &key) else {
        return Err("Akun terpilih tidak ada atau sudah dihapus".to_string());
      };
      if acc.auth_state == AuthState::LoggedOut {
        return Err(format!("Akun “{}” sudah keluar, tidak bisa masuk grup", acc.alias));
      }
      let already_member = allowed_existing.is_some_and(|ex| ex.contains(&key));
      if !already_member && !Self::is_account_group_eligible(acc, now) {
        return Err(format!(
          "Akun “{}” belum login valid atau sesi kedaluwarsa",
          acc.alias
        ));
      }
      if let Some(role_uid) = cue_role_uid_from_key(&key) {
        if !already_member && !acc.cue_agents.iter().any(|p| p.agent_uid == role_uid) {
          return Err(format!("Peran Cue terpilih tidak ditemukan di akun “{}”", acc.alias));
        }
      }
      members.push(key);
    }

    if members.is_empty() {
      return Err("Pilih minimal 1 anggota yang tersedia".to_string());
    }
    if members.len() > MAX_GROUP_MEMBERS {
      return Err(format!("Satu grup maksimal {} anggota", MAX_GROUP_MEMBERS));
    }
    Ok(members)
  }

  pub(super) fn set_group_window_title(app: &AppHandle, group_name: Option<&str>) {
    #[cfg(desktop)]
    if let Some(main_win) = app.get_window("main") {
      let title = match group_name {
        Some(name) if !name.trim().is_empty() => format!("{APP_TITLE} · Grup · {}", name.trim()),
        _ => format!("{APP_TITLE} · Grup"),
      };
      let _ = main_win.set_title(&title);
    }
    #[cfg(not(desktop))]
    let _ = (app, group_name);
  }

  pub(super) fn starts_with_ignore_case(haystack: &str, needle: &str) -> Option<usize> {
    let n_chars: Vec<char> = needle.chars().flat_map(|c| c.to_lowercase()).collect();
    if n_chars.is_empty() {
      return None;
    }
    let mut matched_idx = 0usize;
    for (byte_idx, ch) in haystack.char_indices() {
      for lc in ch.to_lowercase() {
        if matched_idx >= n_chars.len() || lc != n_chars[matched_idx] {
          return None;
        }
        matched_idx += 1;
      }
      if matched_idx == n_chars.len() {
        return Some(byte_idx + ch.len_utf8());
      }
    }
    None
  }

  pub(super) fn member_mention_provider_tag(provider_id: &ProviderId) -> &'static str {
    if provider_id.is_muse() {
      "Muse"
    } else if provider_id.is_hark() {
      "Hark"
    } else if provider_id.is_cue() {
      "Cue"
    } else if provider_id.is_xiaodou() {
      "小豆"
    } else if provider_id.is_dot() {
      "Dot"
    } else if provider_id.is_gemini() {
      "Gemini"
    } else if provider_id.is_api() {
      "API"
    } else if provider_id.is_cli() {
      "CLI"
    } else {
      "AI"
    }
  }

  pub(super) fn build_member_mention_tokens(members: &[(AccountKey, String)]) -> Vec<(&AccountKey, String)> {
    let mut out = Vec::with_capacity(members.len() * 5);
    for (k, alias) in members {
      let trimmed = alias.trim();
      if trimmed.is_empty() {
        continue;
      }
      let tag = Self::member_mention_provider_tag(&k.provider_id);
      let short_id: String = k.uuid.chars().take(6).collect();
      if !short_id.is_empty() {
        out.push((k, format!("{trimmed}({tag}#{short_id})")));
        out.push((k, format!("{trimmed}#{short_id}")));
      }
      out.push((k, format!("{trimmed}({tag})")));
      out.push((k, format!("{tag}:{trimmed}")));
      out.push((k, trimmed.to_string()));
    }
    out.sort_by_key(|(_, token)| std::cmp::Reverse(token.chars().count()));
    out
  }

  pub(super) fn format_disambiguated_member_mention_token(
    member: &AccountKey,
    alias: &str,
    members: &[(AccountKey, String)],
  ) -> String {
    let trimmed = alias.trim();
    if trimmed.is_empty() {
      return member.uuid.chars().take(6).collect();
    }
    let alias_count = members
      .iter()
      .filter(|(_, a)| a.trim().eq_ignore_ascii_case(trimmed))
      .count();
    if alias_count <= 1 {
      return trimmed.to_string();
    }
    let tag = Self::member_mention_provider_tag(&member.provider_id);
    let same_provider_alias_count = members
      .iter()
      .filter(|(k, a)| {
        a.trim().eq_ignore_ascii_case(trimmed)
          && Self::member_mention_provider_tag(&k.provider_id) == tag
      })
      .count();
    if same_provider_alias_count <= 1 {
      format!("{trimmed}({tag})")
    } else {
      let short_id: String = member.uuid.chars().take(6).collect();
      format!("{trimmed}({tag}#{short_id})")
    }
  }

  #[cfg_attr(not(desktop), allow(dead_code))]
  pub(super) fn parse_at_mentions(
    content: &str,
    members: &[(AccountKey, String)],
  ) -> (bool, Vec<AccountKey>) {
    let sorted_aliases = Self::build_member_mention_tokens(members);

    let mut mentioned = Vec::new();
    for (idx, ch) in content.char_indices() {
      if ch != '@' {
        continue;
      }
      if idx > 0
        && content[..idx]
          .chars()
          .next_back()
          .is_some_and(|prev| prev.is_ascii_alphanumeric())
      {
        continue;
      }
      let after = &content[idx + 1..];
      if let Some((open_ch, close_ch)) = after
        .chars()
        .next()
        .and_then(|c| match c {
          '「' => Some(('「', '」')),
          '『' => Some(('『', '』')),
          _ => None,
        })
      {
        let open_len = open_ch.len_utf8();
        if let Some(close_rel) = after[open_len..].find(close_ch) {
          let inner = &after[open_len..open_len + close_rel];
          if !inner.is_empty() && inner.chars().count() <= 80 && !inner.contains('\n') {
            if inner == "全体成员"
              || inner == "全体"
              || inner == "所有人"
              || inner.eq_ignore_ascii_case("all")
            {
              return (true, Vec::new());
            }
            for (key, alias) in &sorted_aliases {
              if inner.eq_ignore_ascii_case(alias) {
                if !mentioned.contains(*key) {
                  mentioned.push((*key).clone());
                }
                break;
              }
            }
            continue;
          }
        }
      }
      if after.starts_with("全体成员")
        || after.starts_with("全体")
        || after.starts_with("所有人")
      {
        return (true, Vec::new());
      }
      if let Some(end) = Self::starts_with_ignore_case(after, "all") {
        if !after[end..]
          .chars()
          .next()
          .is_some_and(|next| next.is_ascii_alphanumeric() || next == '_' || next == '-')
        {
          return (true, Vec::new());
        }
      }
      for (key, alias) in &sorted_aliases {
        if let Some(end) = Self::starts_with_ignore_case(after, alias) {
          let needs_ascii_boundary = alias
            .chars()
            .last()
            .is_some_and(|c| c.is_ascii_alphanumeric());
          if needs_ascii_boundary
            && after[end..]
              .chars()
              .next()
              .is_some_and(|next| next.is_ascii_alphanumeric())
          {
            continue;
          }
          if !mentioned.contains(*key) {
            mentioned.push((*key).clone());
          }
          break;
        }
      }
    }
    (false, mentioned)
  }

  #[cfg_attr(not(desktop), allow(dead_code))]
  pub(super) fn strip_routing_mentions(content: &str, members: &[(AccountKey, String)]) -> String {
    let sorted_aliases: Vec<String> = Self::build_member_mention_tokens(members)
      .into_iter()
      .map(|(_, tok)| tok)
      .collect();

    let mut out = String::with_capacity(content.len());
    let mut cursor = 0usize;
    while cursor < content.len() {
      let rest = &content[cursor..];
      let Some(ch) = rest.chars().next() else {
        break;
      };
      if ch != '@' {
        out.push(ch);
        cursor += ch.len_utf8();
        continue;
      }
      let preceded_by_alnum = cursor > 0
        && content[..cursor]
          .chars()
          .next_back()
          .is_some_and(|prev| prev.is_ascii_alphanumeric());
      if preceded_by_alnum {
        out.push(ch);
        cursor += ch.len_utf8();
        continue;
      }

      let after = &content[cursor + 1..];
      let mut matched_len: Option<usize> = None;
      if let Some((open_ch, close_ch)) = after
        .chars()
        .next()
        .and_then(|c| match c {
          '「' => Some(('「', '」')),
          '『' => Some(('『', '』')),
          _ => None,
        })
      {
        let open_len = open_ch.len_utf8();
        if let Some(close_rel) = after[open_len..].find(close_ch) {
          let inner = &after[open_len..open_len + close_rel];
          if !inner.is_empty() && inner.chars().count() <= 80 && !inner.contains('\n') {
            let is_known = inner == "全体成员"
              || inner == "所有人"
              || inner == "全体"
              || inner.eq_ignore_ascii_case("all")
              || sorted_aliases.iter().any(|alias| inner.eq_ignore_ascii_case(alias));
            if is_known {
              matched_len = Some(open_len + close_rel + close_ch.len_utf8());
            }
          }
        }
      }
      if matched_len.is_none() {
        for kw in ["全体成员", "所有人", "全体"] {
          if after.starts_with(kw) {
            matched_len = Some(kw.len());
            break;
          }
        }
      }
      if matched_len.is_none() {
        if let Some(end) = Self::starts_with_ignore_case(after, "all") {
          if !after[end..]
            .chars()
            .next()
            .is_some_and(|next| next.is_ascii_alphanumeric() || next == '_' || next == '-')
          {
            matched_len = Some(end);
          }
        }
      }
      if matched_len.is_none() {
        for alias in &sorted_aliases {
          if let Some(end) = Self::starts_with_ignore_case(after, alias) {
            let needs_ascii_boundary = alias
              .chars()
              .last()
              .is_some_and(|c| c.is_ascii_alphanumeric());
            if needs_ascii_boundary
              && after[end..]
                .chars()
                .next()
                .is_some_and(|next| next.is_ascii_alphanumeric())
            {
              continue;
            }
            matched_len = Some(end);
            break;
          }
        }
      }

      if let Some(m_len) = matched_len {
        cursor += 1 + m_len;
        while let Some(sep) = content[cursor..].chars().next() {
          if sep == ' ' || sep == '\t' || sep == '、' {
            cursor += sep.len_utf8();
          } else {
            break;
          }
        }
      } else {
        out.push(ch);
        cursor += ch.len_utf8();
      }
    }

    let cleaned = out
      .trim_start_matches(|c: char| {
        c.is_whitespace() || matches!(c, '，' | ',' | '、' | '：' | ':')
      })
      .trim()
      .to_string();
    if cleaned.is_empty() {
      content.trim().to_string()
    } else {
      cleaned
    }
  }

  // Instruksi kejadian grup bebas/terarah. Bergiliran hanya untuk rapat;
  // di luar rapat tidak ada giliran yang habis karena diam, dan anggota
  // hanya dibangunkan oleh kejadian yang relevan untuknya.
  pub(super) const GROUP_FREE_EVENT_INSTRUCTION: &'static str = "Obrolan grup bebas berbasis kejadian, bukan bergiliran. Jawab substantif hanya bila kamu memang punya tambahan, koreksi, atau sudut pandang baru; jangan mengulang jawaban anggota lain. Sebut @Nama anggota lain hanya bila kamu benar-benar butuh jawabannya, karena sebutan itu membangunkan dia untuk menjawab pesanmu; tanpa sebutan, pembahasan berhenti alami sesudah pesanmu. Kamu boleh mengirim dua pesan berurutan dengan menulis [[PESAN_BARU]] sebagai baris tersendiri di antara keduanya. Bila setuju tanpa tambahan, balas persis [[SETUJU]]; bila topik ini tidak relevan untukmu, balas persis [[LEWATI]]; untuk reaksi singkat saja, balas persis [[REAKSI:👍]] dengan emoji pilihanmu. Ketiganya menjadi reaksi pada pesan pemicu, bukan pesan baru.";


  // Aturan gaya bersama semua mode grup (bebas/terarah, paralel,
  // rapat bergiliran, tinjauan, komandan): disisipkan sekali saja di
  // choke point build_turn_prompt_for_member lewat
  // with_group_brevity_rule, bukan di tiap instruksi tahap.
  pub(super) const GROUP_BREVITY_RULE: &'static str = "[Aturan grup] Jawab singkat, padat, dan jelas: langsung ke inti, tanpa pengantar, pengulangan, atau penutup basa-basi. Perluas hanya bila pengguna meminta penjelasan lebih/detail, atau bila hasilnya memang dokumen/kode/berkas yang harus utuh. Format wajib tahap (mis. baris dispatch @Nama: tugas dan penanda khusus) tetap diikuti persis; aturan singkat berlaku untuk isi di luar format itu.";

  // Sisipkan GROUP_BREVITY_RULE tepat sekali: di awal system_section
  // (jalur API eksternal) dan di awal full_prompt (jalur protokol/
  // WebView/CLI). user_section tidak diubah agar pertanyaan dan
  // format dispatch komandan tetap persis.
  pub(super) fn with_group_brevity_rule(
    system_section: String,
    user_section: String,
    full_prompt: String,
    fingerprint: u64,
    context_ids: Vec<String>,
  ) -> (String, String, String, u64, Vec<String>) {
    let system_section = if system_section.contains(Self::GROUP_BREVITY_RULE) {
      system_section
    } else if system_section.trim().is_empty() {
      Self::GROUP_BREVITY_RULE.to_string()
    } else {
      format!("{}\n\n{system_section}", Self::GROUP_BREVITY_RULE)
    };
    let full_prompt = if full_prompt.contains(Self::GROUP_BREVITY_RULE) {
      full_prompt
    } else if full_prompt.trim().is_empty() {
      Self::GROUP_BREVITY_RULE.to_string()
    } else {
      format!("{}\n\n{full_prompt}", Self::GROUP_BREVITY_RULE)
    };
    (system_section, user_section, full_prompt, fingerprint, context_ids)
  }

  pub(super) fn group_message_in_thread(message: &GroupChatMessage, topic_id: Option<&str>) -> bool {
    match topic_id {
      // Pesan lama tanpa topic hanya milik utas umum, bukan semua utas.
      Some(topic) => message.topic_id.as_deref() == Some(topic),
      None => message.topic_id.is_none(),
    }
  }

  // Pecah balasan bebas menjadi bagian-bagian kejadian. [[PESAN_BARU]]
  // harus baris tersendiri; [[SETUJU]]/[[LEWATI]]/[[REAKSI:emoji]] hanya
  // menjadi reaksi bila seluruh bagian itu persis penanda tersebut.
  pub(super) fn parse_group_free_reply_parts(content: &str) -> Vec<GroupFreeReplyPart> {
    let mut raw_parts: Vec<String> = vec![String::new()];
    for line in content.lines() {
      if line.trim() == "[[PESAN_BARU]]" && raw_parts.len() < 2 {
        raw_parts.push(String::new());
      } else if line.trim() == "[[PESAN_BARU]]" {
        // Instruksi hanya mengizinkan dua pesan; penanda berlebih
        // digabung ke bagian terakhir, bukan fan-out kejadian baru.
        continue;
      } else {
        let current = raw_parts.last_mut().expect("raw_parts tidak pernah kosong");
        if !current.is_empty() {
          current.push('\n');
        }
        current.push_str(line);
      }
    }
    let mut parts = Vec::new();
    for raw in raw_parts {
      let trimmed = raw.trim();
      if trimmed.is_empty() {
        continue;
      }
      if trimmed == "[[SETUJU]]" {
        parts.push(GroupFreeReplyPart::Reaction("👍".to_string()));
      } else if trimmed == "[[LEWATI]]" {
        parts.push(GroupFreeReplyPart::Reaction("⏭️".to_string()));
      } else if let Some(emoji) = trimmed
        .strip_prefix("[[REAKSI:")
        .and_then(|rest| rest.strip_suffix("]]"))
        .map(str::trim)
        .filter(|emoji| {
          !emoji.is_empty()
            && emoji.chars().count() <= 16
            && !emoji.chars().any(|c| c.is_alphanumeric() || c.is_whitespace())
        })
      {
        parts.push(GroupFreeReplyPart::Reaction(emoji.to_string()));
      } else {
        parts.push(GroupFreeReplyPart::Text(trimmed.to_string()));
      }
    }
    parts
  }

  fn apply_group_participant_state(
    participants: &mut Vec<AccountKey>,
    declined: &mut Vec<AccountKey>,
    member: &AccountKey,
    is_participant: bool,
  ) {
    if is_participant {
      declined.retain(|k| k != member);
      if !participants.contains(member) {
        participants.push(member.clone());
      }
    } else {
      participants.retain(|k| k != member);
      if !declined.contains(member) {
        declined.push(member.clone());
      }
    }
  }

  // Peserta/penolak utas: diturunkan dari riwayat (data lama) lalu
  // ditimpa daftar tersimpan (data baru). Keadaan terakhir menang:
  // substantif/setuju/reaksi menjadikan peserta, [[LEWATI]] menjadikan
  // bukan peserta sampai disebut/dibalas/ditugaskan lagi dan menjawab.
  pub(super) fn derive_group_thread_participants(
    messages: &[GroupChatMessage],
    topic_id: Option<&str>,
    stored_participants: &[AccountKey],
    stored_declined: &[AccountKey],
  ) -> (Vec<AccountKey>, Vec<AccountKey>) {
    let mut participants: Vec<AccountKey> = Vec::new();
    let mut declined: Vec<AccountKey> = Vec::new();
    for message in messages
      .iter()
      .filter(|m| Self::group_message_in_thread(m, topic_id))
    {
      if message.role == "assistant" && message.status == GroupReplyStatus::Done {
        if let Some(sender) = &message.sender {
          let trimmed = message.content.trim();
          if message.duplicate_of.is_some() || trimmed == "Setuju." {
            Self::apply_group_participant_state(&mut participants, &mut declined, sender, true);
          } else if trimmed == "Lewati." {
            Self::apply_group_participant_state(&mut participants, &mut declined, sender, false);
          } else if !trimmed.is_empty() && !trimmed.contains("[[") {
            Self::apply_group_participant_state(&mut participants, &mut declined, sender, true);
          } else {
            for part in Self::parse_group_free_reply_parts(&message.content) {
              match part {
                GroupFreeReplyPart::Text(_) => Self::apply_group_participant_state(
                  &mut participants,
                  &mut declined,
                  sender,
                  true,
                ),
                GroupFreeReplyPart::Reaction(emoji) => Self::apply_group_participant_state(
                  &mut participants,
                  &mut declined,
                  sender,
                  emoji != "⏭️",
                ),
              }
            }
          }
        }
      }
      for reaction in &message.reactions {
        if let Some(member) = &reaction.member {
          Self::apply_group_participant_state(
            &mut participants,
            &mut declined,
            member,
            reaction.emoji != "⏭️",
          );
        }
      }
    }
    for member in stored_participants {
      Self::apply_group_participant_state(&mut participants, &mut declined, member, true);
    }
    for member in stored_declined {
      Self::apply_group_participant_state(&mut participants, &mut declined, member, false);
    }
    (participants, declined)
  }

  // Router kejadian bebas/terarah/pengumuman (murni, tanpa AppHandle).
  // - Pengumuman: tidak ada yang dibangunkan.
  // - Terarah: hanya yang disebut/ditarget/dibalas (@all = semua).
  // - Bebas + sebutan/target/reply: hanya itu.
  // - Bebas tanpa sebutan: peserta utas + koordinator (yang belum
  //   [[LEWATI]]); bila belum ada peserta maupun penolak (utas/umum
  //   baru), semua eligible dibangunkan sekali sebagai undangan ikut.
  #[allow(clippy::too_many_arguments)]
  pub(super) fn route_group_event_targets(
    kind: GroupMessageKind,
    eligible: &[AccountKey],
    explicit: &[AccountKey],
    mention_all: bool,
    reply_author: Option<&AccountKey>,
    participants: &[AccountKey],
    declined: &[AccountKey],
    coordinator: Option<&AccountKey>,
  ) -> Vec<AccountKey> {
    let mut out: Vec<AccountKey> = Vec::new();
    let mut push = |key: &AccountKey, out: &mut Vec<AccountKey>| {
      if eligible.contains(key) && !out.contains(key) {
        out.push(key.clone());
      }
    };
    match kind {
      GroupMessageKind::Announcement => Vec::new(),
      GroupMessageKind::Directed | GroupMessageKind::Free => {
        if mention_all {
          return eligible.to_vec();
        }
        for key in explicit {
          push(key, &mut out);
        }
        if let Some(author) = reply_author {
          push(author, &mut out);
        }
        if !out.is_empty() || kind == GroupMessageKind::Directed {
          return out;
        }
        if participants.is_empty() && declined.is_empty() {
          // Undangan ikut sekali untuk utas/umum yang benar-benar baru.
          return eligible.to_vec();
        }
        for key in participants {
          if !declined.contains(key) {
            push(key, &mut out);
          }
        }
        if let Some(coord) = coordinator {
          if !declined.contains(coord) {
            push(coord, &mut out);
          }
        }
        out
      }
      // Rapat memakai rantai bergiliran, bukan router kejadian.
      GroupMessageKind::Meeting => {
        for key in explicit {
          push(key, &mut out);
        }
        if let Some(author) = reply_author {
          push(author, &mut out);
        }
        out
      }
    }
  }

  // Kejadian AI: sebutan @anggota lain dalam satu bagian pesan substantif
  // membangunkan yang disebut (bukan pengirim); @all = semua kecuali
  // pengirim; tanpa sebutan = berhenti alami.
  pub(super) fn ai_event_targets_for_part(
    part_text: &str,
    eligible_members: &[(AccountKey, String)],
    sender: &AccountKey,
  ) -> Vec<AccountKey> {
    let (mention_all, mentioned) = Self::parse_at_mentions(part_text, eligible_members);
    let candidates: Vec<AccountKey> = if mention_all {
      eligible_members.iter().map(|(k, _)| k.clone()).collect()
    } else {
      mentioned
    };
    let mut out: Vec<AccountKey> = Vec::new();
    for key in candidates {
      if &key != sender
        && eligible_members.iter().any(|(k, _)| k == &key)
        && !out.contains(&key)
      {
        out.push(key);
      }
    }
    out
  }

  // Idempoten per (pesan pemicu, anggota): placeholder/balasan yang
  // reply_to pemicu itu, atau reaksi anggota itu pada pemicu (balasan
  // reaksi saja yang placeholder-nya sudah dihapus), berarti anggota
  // itu sudah dibangunkan untuk pemicu ini.
  pub(super) fn group_event_already_woken(
    messages: &[GroupChatMessage],
    trigger_id: &str,
    member: &AccountKey,
  ) -> bool {
    messages.iter().any(|m| {
      (m.role == "assistant"
        && m.sender.as_ref() == Some(member)
        && m.reply_to_id.as_deref() == Some(trigger_id))
        || (m.id == trigger_id
          && m.reactions
            .iter()
            .any(|r| r.member.as_ref() == Some(member)))
    })
  }

  pub(super) fn compute_group_knowledge_fingerprint(group: &GroupChatRecord, member: &AccountKey) -> u64 {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    group.shared_context.hash(&mut hasher);
    for skill in &group.shared_skills {
      if skill.enabled {
        skill.id.hash(&mut hasher);
        skill.name.hash(&mut hasher);
        skill.content.hash(&mut hasher);
      }
    }
    if let Some(role_entry) = group.member_roles.iter().find(|r| &r.member == member) {
      role_entry.role.hash(&mut hasher);
      role_entry.work_note.hash(&mut hasher);
    }
    hasher.finish()
  }

  pub async fn select_group_chat(
    self: &Arc<Self>,
    app: &AppHandle,
    group_id: Option<String>,
  ) -> Result<ManagerSnapshot, String> {
    let next_seq = self.current_seq.fetch_add(1, Ordering::SeqCst) + 1;
    let (snap, group_name) = {
      let mut locked = self.inner.lock().await;
      let cleaned_id = group_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
      let resolved = match cleaned_id {
        Some(ref gid) => {
          let found = locked
            .store
            .group_chats
            .iter()
            .find(|g| &g.id == gid)
            .cloned()
            .ok_or_else(|| "Grup tidak ditemukan".to_string())?;
          Some(found)
        }
        None => locked.store.group_chats.first().cloned(),
      };

      self.hide_foreground_slot(app, next_seq, &mut locked).await;
      locked.notice = None;
      locked.active_group_id = resolved.as_ref().map(|g| g.id.clone());
      #[cfg(desktop)]
      Self::apply_desktop_layout_locked(app, &locked);
      (Self::snapshot_from_locked(&locked), resolved.map(|g| g.name))
    };

    Self::set_group_window_title(app, group_name.as_deref());
    Ok(snap)
  }

  pub async fn create_group_chat(
    self: &Arc<Self>,
    app: &AppHandle,
    name: String,
    members: Vec<AccountKey>,
  ) -> Result<ManagerSnapshot, String> {
    let clean_name = name.trim();
    if clean_name.is_empty() {
      return Err("Nama grup tidak boleh kosong".to_string());
    }
    if clean_name.chars().count() > 32 {
      return Err("Nama grup maksimal 32 karakter".to_string());
    }

    let next_seq = self.current_seq.fetch_add(1, Ordering::SeqCst) + 1;
    let (snap, final_name) = {
      let mut locked = self.inner.lock().await;
      let valid_members = Self::normalize_group_members(&locked, members, None)?;
      // Batas giliran awal = jumlah anggota agar semua kebagian sekali;
      // pengguna bisa menurunkannya lewat pemilih batas giliran di UI.
      let default_turn_cap =
        valid_members.len().clamp(1, MAX_GROUP_RELAY_HOPS as usize) as u8;
      let record = GroupChatRecord {
        id: Uuid::new_v4().hyphenated().to_string(),
        name: clean_name.to_string(),
        members: valid_members,
        created_at_ms: now_ms(),
        messages: Vec::new(),
        shared_context: String::new(),
        shared_skills: Vec::new(),
        member_roles: Vec::new(),
        workflow_mode: GroupWorkflowMode::A2aRelay,
        max_relay_hops: default_turn_cap,
        commander: None,
        thread_bindings: Vec::new(),
        cross_member_context: true,
        allow_relay_return: true,
        max_revisits_per_member: 3,
        task_cards: Vec::new(),
        relay_templates: Vec::new(),
        automation: Default::default(),

                     ..Default::default()
                   };
      let new_id = record.id.clone();
      let group_payload = Self::group_metadata_event_payload(&record);
      locked.store.group_chats.push(record);
      if let Err(err) = locked.persist_metadata() {
        locked.store.group_chats.pop();
        return Err(err);
      }
      self.mark_store_dirty();
      Self::spawn_self_hosted_event_push(
        app,
        &locked.store.settings.webdav,
        &self.self_hosted_rt,
        "group_upsert",
        new_id.clone(),
        group_payload,
      );

      self.hide_foreground_slot(app, next_seq, &mut locked).await;
      locked.active_group_id = Some(new_id);
      locked.notice = None;
      #[cfg(desktop)]
      Self::apply_desktop_layout_locked(app, &locked);
      (Self::snapshot_from_locked(&locked), clean_name.to_string())
    };

    Self::set_group_window_title(app, Some(&final_name));
    Ok(snap)
  }

  pub async fn update_group_chat(
    self: &Arc<Self>,
    app: &AppHandle,
    group_id: String,
    name: String,
    members: Vec<AccountKey>,
  ) -> Result<ManagerSnapshot, String> {
    let clean_name = name.trim();
    if clean_name.is_empty() {
      return Err("Nama grup tidak boleh kosong".to_string());
    }
    if clean_name.chars().count() > 32 {
      return Err("Nama grup maksimal 32 karakter".to_string());
    }

    let (snap, active_name) = {
      let mut locked = self.inner.lock().await;
      let idx = locked
        .store
        .group_chats
        .iter()
        .position(|g| g.id == group_id)
        .ok_or_else(|| "Grup tidak ditemukan".to_string())?;
      let existing_members = locked.store.group_chats[idx].members.clone();
      let valid_members =
        Self::normalize_group_members(&locked, members, Some(&existing_members))?;

      let prev_name = locked.store.group_chats[idx].name.clone();
      let prev_roles = locked.store.group_chats[idx].member_roles.clone();
      let prev_bindings = locked.store.group_chats[idx].thread_bindings.clone();
      let prev_commander = locked.store.group_chats[idx].commander.clone();
      locked.store.group_chats[idx].name = clean_name.to_string();
      locked.store.group_chats[idx].members = valid_members.clone();
      locked.store.group_chats[idx]
        .member_roles
        .retain(|mr| valid_members.contains(&mr.member));
      locked.store.group_chats[idx]
        .thread_bindings
        .retain(|tb| valid_members.contains(&tb.member));
      if locked.store.group_chats[idx]
        .commander
        .as_ref()
        .is_some_and(|c| !valid_members.contains(c))
      {
        locked.store.group_chats[idx].commander = valid_members.first().cloned();
      }
      if let Err(err) = locked.persist_metadata() {
        locked.store.group_chats[idx].name = prev_name;
        locked.store.group_chats[idx].members = existing_members;
        locked.store.group_chats[idx].member_roles = prev_roles;
        locked.store.group_chats[idx].thread_bindings = prev_bindings;
        locked.store.group_chats[idx].commander = prev_commander;
        return Err(err);
      }

      #[cfg(desktop)]
      locked
        .group_context_synced
        .retain(|(gid, k), _| gid != &group_id || valid_members.contains(k));
      locked
        .group_member_context_ids
        .retain(|(gid, k), _| gid != &group_id || valid_members.contains(k));

      Self::spawn_self_hosted_event_push(
        app,
        &locked.store.settings.webdav,
        &self.self_hosted_rt,
        "group_upsert",
        group_id.clone(),
        Self::group_metadata_event_payload(&locked.store.group_chats[idx]),
      );

      let is_active = locked.active_group_id.as_deref() == Some(group_id.as_str());
      (
        Self::snapshot_from_locked(&locked),
        if is_active {
          Some(clean_name.to_string())
        } else {
          None
        },
      )
    };

    if let Some(active_name) = active_name {
      Self::set_group_window_title(app, Some(&active_name));
    }
    Ok(snap)
  }

  pub async fn update_group_knowledge(
    &self,
    group_id: String,
    shared_context: String,
    shared_skills: Vec<GroupSharedSkill>,
    member_roles: Vec<GroupMemberRole>,
  ) -> Result<ManagerSnapshot, String> {
    let clean_context: String = shared_context.trim().chars().take(8000).collect();

    let mut clean_skills = Vec::new();
    let mut seen_ids = HashSet::new();
    for sk in shared_skills {
      let name: String = sk.name.trim().chars().take(40).collect();
      let content: String = sk.content.trim().chars().take(2000).collect();
      if name.is_empty() || content.is_empty() {
        continue;
      }
      if clean_skills.len() >= 30 {
        return Err("Satu grup maksimal 30 skill bersama".to_string());
      }
      let id = if sk.id.trim().is_empty() || seen_ids.contains(sk.id.trim()) {
        Uuid::new_v4().hyphenated().to_string()
      } else {
        sk.id.trim().to_string()
      };
      seen_ids.insert(id.clone());
      clean_skills.push(GroupSharedSkill {
        id,
        name,
        description: sk.description.trim().chars().take(120).collect(),
        content,
        enabled: sk.enabled,

                          ..Default::default()
                        });
    }

    let mut locked = self.inner.lock().await;
    let idx = locked
      .store
      .group_chats
      .iter()
      .position(|g| g.id == group_id)
      .ok_or_else(|| "Grup tidak ditemukan".to_string())?;
    let members = locked.store.group_chats[idx].members.clone();

    let prev_ctx = locked.store.group_chats[idx].shared_context.clone();
    let prev_skills = locked.store.group_chats[idx].shared_skills.clone();
    let prev_roles = locked.store.group_chats[idx].member_roles.clone();

    let role_update_ts = now_ms();
    let mut clean_roles: Vec<GroupMemberRole> = Vec::new();
    for mr in member_roles {
      let Some(key) = Self::normalize_group_member_key(&mr.member) else {
        continue;
      };
      let role_str: String = mr.role.trim().chars().take(120).collect();
      let cue_agent_uid = mr
        .cue_agent_uid
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
      let work_note: String = mr.work_note.trim().chars().take(4000).collect();
      if (role_str.is_empty() && cue_agent_uid.is_none() && work_note.is_empty())
        || !members.contains(&key)
        || clean_roles.iter().any(|existing| existing.member == key)
      {
        continue;
      }
      let prev_entry = prev_roles.iter().find(|p| p.member == key);
      let work_note_updated_at_ms = if work_note.is_empty() {
        0
      } else if prev_entry.map(|p| p.work_note.as_str()) != Some(work_note.as_str()) {
        role_update_ts
      } else {
        prev_entry.map(|p| p.work_note_updated_at_ms).filter(|t| *t > 0).unwrap_or(role_update_ts)
      };
      clean_roles.push(GroupMemberRole {
        member: key,
        role: role_str,
        cue_agent_uid,
        work_note,
        work_note_updated_at_ms,
      });
    }
    let mut changed_cue_role_members: HashSet<(ProviderId, String)> = HashSet::new();
    for mr in &clean_roles {
      let prev_uid = prev_roles
        .iter()
        .find(|p| p.member == mr.member)
        .and_then(|p| p.cue_agent_uid.as_deref());
      if mr.cue_agent_uid.as_deref() != prev_uid {
        changed_cue_role_members.insert((mr.member.provider_id.clone(), mr.member.uuid.clone()));
      }
    }
    locked.store.group_chats[idx].shared_context = clean_context;
    locked.store.group_chats[idx].shared_skills = clean_skills;
    locked.store.group_chats[idx].member_roles = clean_roles;
    if !changed_cue_role_members.is_empty() {
      locked.store.group_chats[idx].thread_bindings.retain(|tb| {
        !changed_cue_role_members.contains(&(tb.member.provider_id.clone(), tb.member.uuid.clone()))
      });
    }
    if let Err(err) = locked.persist_metadata() {
      locked.store.group_chats[idx].shared_context = prev_ctx;
      locked.store.group_chats[idx].shared_skills = prev_skills;
      locked.store.group_chats[idx].member_roles = prev_roles;
      return Err(err);
    }

    locked
      .group_context_synced
      .retain(|(gid, _), _| gid != &group_id);
    locked
      .group_member_context_ids
      .retain(|(gid, _), _| gid != &group_id);

    Ok(Self::snapshot_from_locked(&locked))
  }

  pub async fn append_group_shared_context(
    &self,
    group_id: String,
    snippet: String,
  ) -> Result<ManagerSnapshot, String> {
    let clean_snippet = snippet.trim();
    if clean_snippet.is_empty() {
      return Err("Isi catatan tidak boleh kosong".to_string());
    }

    let mut locked = self.inner.lock().await;
    let idx = locked
      .store
      .group_chats
      .iter()
      .position(|g| g.id == group_id)
      .ok_or_else(|| "Grup tidak ditemukan".to_string())?;

    let prev = locked.store.group_chats[idx].shared_context.clone();
    let combined = if prev.trim().is_empty() {
      clean_snippet.to_string()
    } else {
      format!("{}\n\n{}", prev.trim(), clean_snippet)
    };
    let final_ctx: String = if combined.chars().count() > 8000 {
      let skip = combined.chars().count() - 8000;
      combined.chars().skip(skip).collect()
    } else {
      combined
    };

    locked.store.group_chats[idx].shared_context = final_ctx;
    if let Err(err) = locked.persist_metadata() {
      locked.store.group_chats[idx].shared_context = prev;
      return Err(err);
    }

    locked
      .group_context_synced
      .retain(|(gid, _), _| gid != &group_id);
    locked
      .group_member_context_ids
      .retain(|(gid, _), _| gid != &group_id);

    Ok(Self::snapshot_from_locked(&locked))
  }

  pub async fn delete_group_chat(
    &self,
    app: &AppHandle,
    group_id: String,
  ) -> Result<ManagerSnapshot, String> {
    self.bump_group_stop_version(&group_id);
    let (snap, next_title, is_group_view, removed_msgs) = {
      let mut locked = self.inner.lock().await;
      let idx = locked
        .store
        .group_chats
        .iter()
        .position(|g| g.id == group_id)
        .ok_or_else(|| "Grup tidak ditemukan".to_string())?;
      let removed = locked.store.group_chats.remove(idx);
      if let Err(err) = locked.persist_metadata() {
        locked.store.group_chats.insert(idx, removed);
        return Err(err);
      }
      let removed_msgs = removed.messages;
      self.mark_store_dirty();
      Self::spawn_self_hosted_event_push(
        app,
        &locked.store.settings.webdav,
        &self.self_hosted_rt,
        "group_delete",
        group_id.clone(),
        crate::self_hosted_sync::SyncEventPayload::GroupDelete {
          group_id: group_id.clone(),
          deleted_at_ms: now_ms(),
        },
      );
      #[cfg(desktop)]
      locked
        .group_context_synced
        .retain(|(gid, _), _| gid != &group_id);
      locked
        .group_member_context_ids
        .retain(|(gid, _), _| gid != &group_id);
      let was_active = locked.active_group_id.as_deref() == Some(group_id.as_str());
      if was_active {
        locked.active_group_id = locked.store.group_chats.first().map(|g| g.id.clone());
      }
      let next_name = locked
        .active_group_id
        .as_ref()
        .and_then(|gid| locked.store.group_chats.iter().find(|g| &g.id == gid))
        .map(|g| g.name.clone());
      (Self::snapshot_from_locked(&locked), next_name, was_active, removed_msgs)
    };

    if let Ok(mut map) = self.group_webview_interactions.lock() {
      for m in &removed_msgs {
        if let Some(tx) = map.remove(&m.id) {
          let _ = tx.send(("deny".to_string(), None));
        }
      }
    }
    #[cfg(desktop)]
    for m in &removed_msgs {
      if let Some(ref ap) = m.pending_approval {
        if ap.provider == "desktop" {
          crate::desktop_tools::resolve_pending_desktop_approval(&ap.approval_id, "deny");
        }
      }
      let _ = crate::desktop_tools::take_group_followup_attachments(&m.id);
    }
    self.cancel_group_cue_watchers_for_group(&group_id);
    self.cancel_group_dot_watchers_for_group(&group_id);
    if is_group_view {
      Self::set_group_window_title(app, next_title.as_deref());
    }
    Ok(snap)
  }

  pub async fn get_computer_use_settings(&self) -> crate::storage::ComputerUseSettings {
    self.inner.lock().await.store.settings.computer_use.clone()
  }

  #[cfg(desktop)]
  pub fn get_local_mcp_status(&self) -> crate::storage::LocalMcpStatus {
    self.local_mcp.status()
  }

  #[cfg(desktop)]
  pub async fn update_local_mcp_server(
    self: &Arc<Self>,
    app: &AppHandle,
    enabled: bool,
    port: u16,
    regenerate_token: bool,
  ) -> Result<(ManagerSnapshot, crate::storage::LocalMcpStatus), String> {
    if port < 1024 {
      return Err("Port harus antara 1024–65535".to_string());
    }
    let (next_cfg, snap) = {
      let mut locked = self.inner.lock().await;
      let mut cfg = locked.store.settings.local_mcp.clone();
      cfg.enabled = enabled;
      cfg.port = port;
      if regenerate_token || cfg.token.trim().is_empty() {
        cfg.token = crate::browser_bridge::generate_bridge_token();
      }
      locked.store.settings.local_mcp = cfg.clone();
      locked.persist_metadata()?;
      self.mark_store_dirty();
      let snap = Self::snapshot_from_locked(&locked);
      (cfg, snap)
    };
    self.emit_snapshot(app, &snap);
    self
      .local_mcp
      .sync_with_config(Arc::clone(self), next_cfg)
      .await;
    Ok((snap, self.local_mcp.status()))
  }

  #[cfg(desktop)]
  pub fn shutdown_local_services(&self) {
    self.local_mcp.stop();
    crate::platform::shutdown_prevent_sleep();
  }

  #[cfg(desktop)]
  pub async fn upsert_mcp_server(
    self: &Arc<Self>,
    app: &AppHandle,
    mut cfg: crate::storage::McpServerConfig,
  ) -> Result<ManagerSnapshot, String> {
    cfg.id = cfg.id.trim().to_string();
    if cfg.id.is_empty() {
      cfg.id = Uuid::new_v4().hyphenated().to_string();
    }
    cfg.name = cfg.name.trim().to_string();
    if cfg.name.is_empty() {
      return Err("Isi nama MCP".to_string());
    }
    cfg.command = cfg.command.trim().to_string();
    cfg.url = cfg.url.trim().to_string();
    cfg.bearer_token = cfg.bearer_token.trim().to_string();
    cfg.args = cfg
      .args
      .into_iter()
      .map(|a| a.trim().to_string())
      .filter(|a| !a.is_empty())
      .collect();
    match cfg.transport {
      crate::storage::McpTransportKind::Stdio if cfg.command.is_empty() => {
        return Err("MCP Stdio perlu perintah mulai".to_string());
      }
      crate::storage::McpTransportKind::Http => {
        let parsed = url::Url::parse(&cfg.url).map_err(|_| "Format URL MCP HTTP tidak valid".to_string())?;
        if !matches!(parsed.scheme(), "http" | "https") {
          return Err("URL MCP HTTP hanya http/https".to_string());
        }
      }
      _ => {}
    }
    let snap = {
      let mut locked = self.inner.lock().await;
      let list = &mut locked.store.settings.mcp_servers;
      if let Some(pos) = list.iter().position(|s| s.id == cfg.id) {
        list[pos] = cfg;
      } else {
        if list.len() >= 30 {
          return Err("Maksimal 30 ekstensi MCP".to_string());
        }
        list.push(cfg);
      }
      locked.persist_metadata()?;
      self.mark_store_dirty();
      Self::snapshot_from_locked(&locked)
    };
    self.emit_snapshot(app, &snap);
    Ok(snap)
  }

  #[cfg(desktop)]
  pub async fn delete_mcp_server(
    self: &Arc<Self>,
    app: &AppHandle,
    id: &str,
  ) -> Result<ManagerSnapshot, String> {
    let snap = {
      let mut locked = self.inner.lock().await;
      locked.store.settings.mcp_servers.retain(|s| s.id != id);
      locked.persist_metadata()?;
      self.mark_store_dirty();
      Self::snapshot_from_locked(&locked)
    };
    self.emit_snapshot(app, &snap);
    Ok(snap)
  }

  pub async fn update_computer_use_settings(
    self: &Arc<Self>,
    app: &AppHandle,
    mut next: crate::storage::ComputerUseSettings,
  ) -> Result<ManagerSnapshot, String> {
    next.max_steps = next.max_steps.clamp(0, 100);
    next.app_blocklist = next
      .app_blocklist
      .into_iter()
      .map(|s| s.trim().to_string())
      .filter(|s| !s.is_empty())
      .take(100)
      .collect();
    next.app_allowlist = next
      .app_allowlist
      .into_iter()
      .map(|s| s.trim().to_string())
      .filter(|s| !s.is_empty())
      .take(100)
      .collect();
    next.local_brain_agent_id = next.local_brain_agent_id.as_deref().and_then(normalize_uuid);
    next.local_brain_agent_keys =
      crate::storage::normalize_local_brain_agent_keys(&next.local_brain_agent_keys);

    let snap = {
      let mut locked = self.inner.lock().await;
      if !crate::extensions::is_remote_control_sync_allowed(&locked.store.settings.webdav.url) {
        next.allow_remote_control = false;
      }
      let prev = locked.store.settings.computer_use.clone();
      locked.store.settings.computer_use = next;
      if let Err(err) = locked.persist_metadata() {
        locked.store.settings.computer_use = prev;
        return Err(err);
      }
      Self::snapshot_from_locked(&locked)
    };
    self.emit_snapshot(app, &snap);
    self.push_local_host_presence(app).await;
    #[cfg(desktop)]
    self.sync_desktop_webview_bridge_to_open_views(app).await;
    Ok(snap)
  }

  pub async fn resolve_desktop_approval_by_id(
    self: &Arc<Self>,
    app: &AppHandle,
    approval_id: &str,
    decision: &str,
  ) -> Result<ManagerSnapshot, String> {
    let clean_decision = decision.trim().to_string();
    let delivered = crate::desktop_tools::resolve_pending_desktop_approval(approval_id, &clean_decision);
    let snap_opt = {
      let mut locked = self.inner.lock().await;
      let mut changed = false;
      for c in &mut locked.store.cue_direct_chats {
        for m in &mut c.messages {
          if m.pending_approval.as_ref().is_some_and(|a| a.approval_id == approval_id) {
            m.pending_approval = None;
            if delivered {
              m.status = GroupReplyStatus::Streaming;
              m.error = None;
            } else {
              m.status = GroupReplyStatus::Error;
              m.error = Some("Sesi persetujuan desktop kedaluwarsa, ajukan lagi".to_string());
            }
            changed = true;
          }
        }
      }
      for g in &mut locked.store.group_chats {
        for m in &mut g.messages {
          if m.pending_approval.as_ref().is_some_and(|a| a.approval_id == approval_id) {
            m.pending_approval = None;
            if delivered {
              m.status = GroupReplyStatus::Streaming;
              m.error = None;
            } else {
              m.status = GroupReplyStatus::Error;
              m.error = Some("Sesi persetujuan desktop kedaluwarsa, ajukan lagi".to_string());
            }
            changed = true;
          }
        }
      }
      if changed {
        locked.persist()?;
        Some(Self::snapshot_from_locked(&locked))
      } else {
        None
      }
    };
    if let Some(snap) = snap_opt {
      self.emit_snapshot(app, &snap);
    }
    Ok(self.get_snapshot().await)
  }

  #[allow(clippy::too_many_arguments)]
  pub async fn upsert_external_agent(
    &self,
    id: Option<String>,
    kind: ExternalAgentKind,
    name: String,
    base_url: String,
    api_key: String,
    model: String,
    command: String,
    args: Vec<String>,
    workdir: Option<String>,
    provider_preset: Option<String>,
    supports_vision: Option<bool>,
    enable_computer_use: Option<bool>,
  ) -> Result<ManagerSnapshot, String> {
    let mut locked = self.inner.lock().await;
    let existing_pos = id
      .as_deref()
      .and_then(normalize_uuid)
      .and_then(|norm_id| locked.store.external_agents.iter().position(|e| e.id == norm_id));
    let created_at = existing_pos.map(|pos| locked.store.external_agents[pos].created_at_ms);

    let mut record = group_transport::normalize_external_agent_input(
      id.as_deref(),
      kind,
      &name,
      &base_url,
      &api_key,
      &model,
      &command,
      args,
      workdir.as_deref(),
      provider_preset.as_deref().unwrap_or(""),
      supports_vision.unwrap_or(false),
      enable_computer_use.unwrap_or(false),
      created_at,
    )?;

    let local_dev_id = locked.store.settings.webdav.ensure_device_id();
    let existing_remote = existing_pos.and_then(|pos| {
      let ex = &locked.store.external_agents[pos];
      if ex
        .host_device_id
        .as_deref()
        .is_some_and(|hid| hid != local_dev_id)
      {
        Some((ex.host_device_id.clone(), ex.host_device_name.clone()))
      } else {
        None
      }
    });
    if let Some((hid, hname)) = existing_remote {
      record.host_device_id = hid;
      record.host_device_name = hname;
    } else if record.requires_host_binding() {
      record.host_device_id = Some(local_dev_id);
      record.host_device_name = Some(crate::self_hosted_sync::default_device_name());
    } else {
      record.host_device_id = None;
      record.host_device_name = None;
    }

    let prev_agents = locked.store.external_agents.clone();
    let prev_groups = locked.store.group_chats.clone();
    if let Some(pos) = existing_pos {
      let old_key = locked.store.external_agents[pos].account_key();
      let new_key = record.account_key();
      locked.store.external_agents[pos] = record;
      if old_key != new_key {
        for group in &mut locked.store.group_chats {
          for m in &mut group.members {
            if *m == old_key {
              *m = new_key.clone();
            }
          }
          for mr in &mut group.member_roles {
            if mr.member == old_key {
              mr.member = new_key.clone();
            }
          }
          for tb in &mut group.thread_bindings {
            if tb.member == old_key {
              tb.member = new_key.clone();
            }
          }
        }
      }
    } else {
      locked.store.external_agents.push(record);
    }

    if let Err(err) = locked.persist_metadata() {
      locked.store.external_agents = prev_agents;
      locked.store.group_chats = prev_groups;
      return Err(err);
    }
    self.mark_store_dirty();

    Ok(Self::snapshot_from_locked(&locked))
  }

  pub async fn delete_external_agent(&self, id: String) -> Result<ManagerSnapshot, String> {
    let norm_id = normalize_uuid(&id).ok_or_else(|| "Format ID anggota eksternal tidak valid".to_string())?;
    let mut locked = self.inner.lock().await;
    let pos = locked
      .store
      .external_agents
      .iter()
      .position(|e| e.id == norm_id)
      .ok_or_else(|| "Anggota eksternal tidak ditemukan".to_string())?;
    let removed_key = locked.store.external_agents[pos].account_key();
    let previous = locked.store.clone();

    locked.store.external_agents.remove(pos);
    locked.store.cue_direct_chats.retain(|c| {
      !(c.provider_id.as_ref() == Some(&removed_key.provider_id)
        && c.account_uuid == removed_key.uuid)
    });
    for group in &mut locked.store.group_chats {
      group.members.retain(|m| m != &removed_key);
      group.member_roles.retain(|mr| mr.member != removed_key);
      group.thread_bindings.retain(|tb| tb.member != removed_key);
    }

    if let Err(err) = locked.persist_metadata() {
      locked.store = previous;
      return Err(err);
    }
    if locked.active_slot.as_ref().is_some_and(|s| s.account_key == removed_key) {
      locked.active_slot = None;
    }

    #[cfg(desktop)]
    locked
      .group_context_synced
      .retain(|(_, k), _| k != &removed_key);

    Ok(Self::snapshot_from_locked(&locked))
  }

  pub async fn update_group_workflow(
    &self,
    group_id: String,
    workflow_mode: GroupWorkflowMode,
    max_relay_hops: u8,
    commander: Option<AccountKey>,
    cross_member_context: Option<bool>,
    allow_relay_return: Option<bool>,
    max_revisits_per_member: Option<u8>,
  ) -> Result<ManagerSnapshot, String> {
    let clamped_hops = max_relay_hops.clamp(1, MAX_GROUP_RELAY_HOPS);
    let mut locked = self.inner.lock().await;
    let idx = locked
      .store
      .group_chats
      .iter()
      .position(|g| g.id == group_id)
      .ok_or_else(|| "Grup tidak ditemukan".to_string())?;
    let prev_mode = locked.store.group_chats[idx].workflow_mode;
    let prev_hops = locked.store.group_chats[idx].max_relay_hops;
    let prev_commander = locked.store.group_chats[idx].commander.clone();
    let prev_cross = locked.store.group_chats[idx].cross_member_context;
    let prev_allow_return = locked.store.group_chats[idx].allow_relay_return;
    let prev_revisits = locked.store.group_chats[idx].max_revisits_per_member;

    let next_commander = if let Some(raw_cmd) = commander {
      Self::normalize_group_member_key(&raw_cmd)
        .filter(|k| locked.store.group_chats[idx].members.contains(k))
    } else if workflow_mode == GroupWorkflowMode::Commander {
      prev_commander
        .clone()
        .filter(|k| locked.store.group_chats[idx].members.contains(k))
        .or_else(|| locked.store.group_chats[idx].members.first().cloned())
    } else {
      prev_commander
        .clone()
        .filter(|k| locked.store.group_chats[idx].members.contains(k))
    };

    locked.store.group_chats[idx].workflow_mode = workflow_mode;
    locked.store.group_chats[idx].max_relay_hops = clamped_hops;
    locked.store.group_chats[idx].commander = next_commander;
    if let Some(cross) = cross_member_context {
      locked.store.group_chats[idx].cross_member_context = cross;
    }
    if let Some(allow_ret) = allow_relay_return {
      locked.store.group_chats[idx].allow_relay_return = allow_ret;
    }
    if let Some(revisits) = max_revisits_per_member {
      locked.store.group_chats[idx].max_revisits_per_member = revisits.clamp(1, 10);
    }

    if let Err(err) = locked.persist_metadata() {
      locked.store.group_chats[idx].workflow_mode = prev_mode;
      locked.store.group_chats[idx].max_relay_hops = prev_hops;
      locked.store.group_chats[idx].commander = prev_commander;
      locked.store.group_chats[idx].cross_member_context = prev_cross;
      locked.store.group_chats[idx].allow_relay_return = prev_allow_return;
      locked.store.group_chats[idx].max_revisits_per_member = prev_revisits;
      return Err(err);
    }
    self.mark_store_dirty();

    Ok(Self::snapshot_from_locked(&locked))
  }

  pub async fn reset_group_thread_binding(
    &self,
    group_id: String,
    member: AccountKey,
  ) -> Result<ManagerSnapshot, String> {
    let target_key = Self::normalize_group_member_key(&member)
      .ok_or_else(|| "Format identitas anggota tidak valid".to_string())?;
    let mut locked = self.inner.lock().await;
    let idx = locked
      .store
      .group_chats
      .iter()
      .position(|g| g.id == group_id)
      .ok_or_else(|| "Grup tidak ditemukan".to_string())?;
    let prev_bindings = locked.store.group_chats[idx].thread_bindings.clone();
    locked.store.group_chats[idx]
      .thread_bindings
      .retain(|tb| tb.member != target_key);
    if let Err(err) = locked.persist_metadata() {
      locked.store.group_chats[idx].thread_bindings = prev_bindings;
      return Err(err);
    }
    locked
      .group_context_synced
      .remove(&(group_id.clone(), target_key.clone()));
    locked
      .group_member_context_ids
      .remove(&(group_id, target_key));
    Ok(Self::snapshot_from_locked(&locked))
  }

  pub async fn get_site_adapters(&self) -> SiteAdaptersSnapshot {
    let app_data_dir = {
      let locked = self.inner.lock().await;
      locked.app_data_dir.clone()
    };
    site_adapters::get_adapters_snapshot(&app_data_dir)
  }

  pub async fn save_site_adapter_overrides(
    &self,
    raw_json: String,
  ) -> Result<SiteAdaptersSnapshot, String> {
    let app_data_dir = {
      let locked = self.inner.lock().await;
      locked.app_data_dir.clone()
    };
    site_adapters::validate_and_save_overrides(&app_data_dir, &raw_json)
  }

  pub async fn reset_site_adapter_overrides(&self) -> Result<SiteAdaptersSnapshot, String> {
    let app_data_dir = {
      let locked = self.inner.lock().await;
      locked.app_data_dir.clone()
    };
    site_adapters::reset_overrides(&app_data_dir)
  }

  pub async fn clear_group_messages(
    &self,
    group_id: String,
  ) -> Result<ManagerSnapshot, String> {
    let mut locked = self.inner.lock().await;
    let idx = locked
      .store
      .group_chats
      .iter()
      .position(|g| g.id == group_id)
      .ok_or_else(|| "Grup tidak ditemukan".to_string())?;
    let prev = std::mem::take(&mut locked.store.group_chats[idx].messages);
    // Riwayat kosong berarti utas umum/topik mulai lagi sebagai undangan
    // ikut baru, bukan hanya peserta lama yang dibangunkan.
    let prev_general = std::mem::take(&mut locked.store.group_chats[idx].general_participants);
    let prev_general_declined =
      std::mem::take(&mut locked.store.group_chats[idx].general_declined_participants);
    let prev_topic_participants: Vec<(Vec<AccountKey>, Vec<AccountKey>)> = locked.store.group_chats[idx]
      .topics
      .iter_mut()
      .map(|t| {
        (
          std::mem::take(&mut t.participants),
          std::mem::take(&mut t.declined_participants),
        )
      })
      .collect();
    if let Err(err) = locked.persist_metadata() {
      locked.store.group_chats[idx].messages = prev;
      locked.store.group_chats[idx].general_participants = prev_general;
      locked.store.group_chats[idx].general_declined_participants = prev_general_declined;
      for (topic, (participants, declined)) in locked.store.group_chats[idx]
        .topics
        .iter_mut()
        .zip(prev_topic_participants)
      {
        topic.participants = participants;
        topic.declined_participants = declined;
      }
      return Err(err);
    }
    if let Ok(mut map) = self.group_webview_interactions.lock() {
      for m in &prev {
        map.remove(&m.id);
      }
    }
    locked
      .group_context_synced
      .retain(|(gid, _), _| gid != &group_id);
    locked
      .group_member_context_ids
      .retain(|(gid, _), _| gid != &group_id);
    let snap = Self::snapshot_from_locked(&locked);
    drop(locked);
    self.cancel_group_cue_watchers_for_group(&group_id);
    self.cancel_group_dot_watchers_for_group(&group_id);
    Ok(snap)
  }

  pub async fn start_group_new_topic(
    &self,
    group_id: String,
    keep_shared_context: bool,
  ) -> Result<ManagerSnapshot, String> {
    let mut locked = self.inner.lock().await;
    let idx = locked
      .store
      .group_chats
      .iter()
      .position(|g| g.id == group_id)
      .ok_or_else(|| "Grup tidak ditemukan".to_string())?;
    if locked.store.group_chats[idx].messages.iter().any(|m| {
      matches!(
        m.status,
        GroupReplyStatus::Queued
          | GroupReplyStatus::Sending
          | GroupReplyStatus::Streaming
          | GroupReplyStatus::WaitingApproval
      )
    }) {
      return Err("Ada anggota sedang menjawab/menunggu persetujuan, tunggu selesai sebelum topik baru".to_string());
    }
    let prev_msgs = std::mem::take(&mut locked.store.group_chats[idx].messages);
    let prev_bindings = std::mem::take(&mut locked.store.group_chats[idx].thread_bindings);
    let prev_ctx = locked.store.group_chats[idx].shared_context.clone();
    let prev_general = std::mem::take(&mut locked.store.group_chats[idx].general_participants);
    let prev_general_declined =
      std::mem::take(&mut locked.store.group_chats[idx].general_declined_participants);
    let prev_topic_participants: Vec<(Vec<AccountKey>, Vec<AccountKey>)> = locked.store.group_chats[idx]
      .topics
      .iter_mut()
      .map(|t| {
        (
          std::mem::take(&mut t.participants),
          std::mem::take(&mut t.declined_participants),
        )
      })
      .collect();
    if !keep_shared_context {
      locked.store.group_chats[idx].shared_context.clear();
    }
    if let Err(err) = locked.persist_metadata() {
      let g = &mut locked.store.group_chats[idx];
      g.messages = prev_msgs;
      g.thread_bindings = prev_bindings;
      g.shared_context = prev_ctx;
      g.general_participants = prev_general;
      g.general_declined_participants = prev_general_declined;
      for (topic, (participants, declined)) in g.topics.iter_mut().zip(prev_topic_participants) {
        topic.participants = participants;
        topic.declined_participants = declined;
      }
      return Err(err);
    }
    if let Ok(mut map) = self.group_webview_interactions.lock() {
      for m in &prev_msgs {
        if let Some(tx) = map.remove(&m.id) {
          let _ = tx.send(("deny".to_string(), None));
        }
      }
    }
    self.cancel_group_cue_watchers_for_group(&group_id);
    self.cancel_group_dot_watchers_for_group(&group_id);
    locked
      .group_context_synced
      .retain(|(gid, _), _| gid != &group_id);
    locked
      .group_member_context_ids
      .retain(|(gid, _), _| gid != &group_id);
    locked
      .group_channel_last_account
      .retain(|(gid, _), _| gid != &group_id);
    Ok(Self::snapshot_from_locked(&locked))
  }

  #[cfg_attr(not(desktop), allow(dead_code))]
  pub(super) fn collect_group_eligible_members_locked(
    locked: &InnerState,
    g_idx: usize,
  ) -> Vec<(AccountKey, String)> {
    let mut eligible_members = Vec::new();
    for member in &locked.store.group_chats[g_idx].members {
      if member.provider_id.is_external() {
        if let Some(ext) = locked
          .store
          .external_agents
          .iter()
          .find(|e| &e.account_key() == member)
        {
          eligible_members.push((member.clone(), ext.name.clone()));
        }
      } else if let Some(acc) = Self::find_group_member_account_locked(locked, member) {
        let base_key = base_account_key(member);
        if acc.auth_state != AuthState::LoggedOut
          && resolve_provider(&acc.provider_id).is_some_and(|s| s.info.enabled)
          && !locked.account_page_errors.contains_key(&base_key)
        {
          let label = Self::resolve_member_alias_locked(locked, member)
            .unwrap_or_else(|| acc.alias.clone());
          eligible_members.push((member.clone(), label));
        }
      }
    }
    eligible_members
  }

  #[cfg_attr(not(desktop), allow(dead_code))]
  pub(super) fn channel_display_label_locked(_locked: &InnerState, channel_pid: &ProviderId) -> String {
    if channel_pid.is_api() {
      return "OpenAI API".to_string();
    }
    if channel_pid.is_cli() {
      return "CLI lokal".to_string();
    }
    resolve_provider(channel_pid)
      .map(|s| s.info.short_name)
      .unwrap_or_else(|| channel_pid.as_str().to_string())
  }

  #[cfg_attr(not(desktop), allow(dead_code))]
  pub(super) fn select_auto_channel_account_locked(
    locked: &InnerState,
    group_id: &str,
    channel_pid: &ProviderId,
    eligible_members: &[(AccountKey, String)],
    excluded: &[AccountKey],
    now: u64,
  ) -> Result<(AccountKey, String), String> {
    let channel_label = Self::channel_display_label_locked(locked, channel_pid);
    let channel_members: Vec<(AccountKey, String)> = eligible_members
      .iter()
      .filter(|(k, _)| &k.provider_id == channel_pid && !excluded.contains(k))
      .cloned()
      .collect();

    if channel_members.is_empty() {
      return Err(format!(
        "Belum ada anggota tersedia di kanal “{channel_label}”"
      ));
    }

    let group_messages = locked
      .store
      .group_chats
      .iter()
      .find(|g| g.id == group_id)
      .map(|g| g.messages.as_slice())
      .unwrap_or(&[]);

    #[derive(Clone)]
    struct Candidate {
      key: AccountKey,
      alias: String,
      quota: AccountQuotaEval,
      is_busy: bool,
      in_cooldown: bool,
      last_assigned: u64,
    }

    let mut usable: Vec<Candidate> = Vec::new();
    for (key, alias) in channel_members {
      let latest_msg = group_messages
        .iter()
        .rev()
        .find(|m| m.role == "assistant" && m.sender.as_ref() == Some(&key));
      if latest_msg.is_some_and(|m| m.status == GroupReplyStatus::NeedsAuth) {
        continue;
      }

      let quota = if key.provider_id.is_external() {
        AccountQuotaEval {
          depleted: false,
          sticky_ok: true,
          tier: 3,
          effective_used_pct: 50,
        }
      } else if let Some(acc) = Self::find_group_member_account_locked(locked, &key) {
        evaluate_account_quota(acc)
      } else {
        continue;
      };

      if quota.depleted {
        continue;
      }

      #[cfg(desktop)]
      let in_flight = locked
        .in_flight_group_members
        .get(&key)
        .copied()
        .unwrap_or(0)
        > 0;
      #[cfg(not(desktop))]
      let in_flight = false;

      let msg_busy = group_messages.iter().any(|m| {
        m.sender.as_ref() == Some(&key)
          && matches!(
            m.status,
            GroupReplyStatus::Queued | GroupReplyStatus::Sending | GroupReplyStatus::Streaming
          )
      });
      let is_busy = in_flight || msg_busy;
      let in_cooldown = locked
        .account_cooldown_until_ms
        .get(&key)
        .is_some_and(|&until| until > now);
      let last_assigned = locked
        .account_last_assigned_ms
        .get(&key)
        .copied()
        .unwrap_or(0);

      usable.push(Candidate {
        key,
        alias,
        quota,
        is_busy,
        in_cooldown,
        last_assigned,
      });
    }

    if usable.is_empty() {
      return Err(format!(
        "Semua akun kanal “{channel_label}” kuotanya habis/menunggu otorisasi"
      ));
    }

    if let Some(last_key) = locked
      .group_channel_last_account
      .get(&(group_id.to_string(), channel_pid.clone()))
    {
      if let Some(sticky) = usable.iter().find(|c| &c.key == last_key) {
        if !sticky.is_busy && !sticky.in_cooldown && sticky.quota.sticky_ok {
          return Ok((sticky.key.clone(), sticky.alias.clone()));
        }
      }
    }

    usable.sort_by_key(|c| {
      (
        c.in_cooldown,
        c.is_busy,
        c.quota.tier,
        c.quota.effective_used_pct,
        c.last_assigned,
      )
    });
    let best = &usable[0];
    Ok((best.key.clone(), best.alias.clone()))
  }

  #[cfg_attr(not(desktop), allow(dead_code))]
  pub(super) fn resolve_group_dispatch_targets_locked(
    locked: &mut InnerState,
    group_id: &str,
    trimmed_content: &str,
    eligible_members: &[(AccountKey, String)],
    target_members: Option<Vec<AccountKey>>,
    auto_channels: Option<Vec<String>>,
    now: u64,
  ) -> Result<Vec<(AccountKey, String, Option<ProviderId>)>, String> {
    let (mention_all, mentioned_keys) = Self::parse_at_mentions(trimmed_content, eligible_members);
    if mention_all {
      return Ok(
        eligible_members
          .iter()
          .map(|(k, a)| (k.clone(), a.clone(), None))
          .collect(),
      );
    }

    let requested_keys: Vec<AccountKey> = target_members
      .unwrap_or_default()
      .into_iter()
      .filter_map(|k| Self::normalize_group_member_key(&k))
      .collect();

    let has_inline_mentions = !mentioned_keys.is_empty();
    let explicit_targets: Vec<(AccountKey, String)> = if has_inline_mentions {
      mentioned_keys
        .into_iter()
        .filter_map(|mk| {
          eligible_members
            .iter()
            .find(|(ek, _)| ek == &mk)
            .cloned()
        })
        .collect()
    } else if !requested_keys.is_empty() {
      let mut seen = Vec::new();
      requested_keys
        .iter()
        .filter_map(|rk| {
          if seen.contains(&rk) {
            return None;
          }
          let found = eligible_members.iter().find(|(ek, _)| ek == rk).cloned()?;
          seen.push(rk);
          Some(found)
        })
        .collect()
    } else {
      Vec::new()
    };

    if has_inline_mentions && explicit_targets.is_empty() {
      return Err("Anggota @ yang disebut belum login/tidak tersedia, pilih lagi".to_string());
    }

    let mut parsed_channels: Vec<ProviderId> = Vec::new();
    for raw_ch in auto_channels.unwrap_or_default() {
      if let Some(pid) = ProviderId::parse(&raw_ch) {
        if !parsed_channels.contains(&pid) {
          parsed_channels.push(pid);
        }
      }
    }

    let explicit_providers: std::collections::HashSet<ProviderId> = explicit_targets
      .iter()
      .map(|(k, _)| k.provider_id.clone())
      .collect();

    let mut auto_targets: Vec<(AccountKey, String, Option<ProviderId>)> = Vec::new();
    let mut excluded: Vec<AccountKey> = explicit_targets.iter().map(|(k, _)| k.clone()).collect();
    for channel_pid in parsed_channels {
      if explicit_providers.contains(&channel_pid) {
        continue;
      }
      let (picked_key, picked_alias) = Self::select_auto_channel_account_locked(
        locked,
        group_id,
        &channel_pid,
        eligible_members,
        &excluded,
        now,
      )?;
      locked
        .account_last_assigned_ms
        .insert(picked_key.clone(), now);
      excluded.push(picked_key.clone());
      auto_targets.push((picked_key, picked_alias, Some(channel_pid)));
    }

    if explicit_targets.is_empty() && auto_targets.is_empty() {
      if !requested_keys.is_empty() {
        return Err("Anggota @ yang disebut belum login/tidak tersedia, pilih lagi".to_string());
      }
      // Tanpa pengelompokan mode: workflow_mode/commander tersimpan
      // lama diabaikan. Penjawab pertama adalah anggota tersedia
      // pertama menurut urutan grup; anggota lain menyusul
      // bergiliran sesudah tiap jawaban.
      return Ok(
        eligible_members
          .first()
          .map(|(member, alias)| vec![(member.clone(), alias.clone(), None)])
          .unwrap_or_default(),
      );
    }

    let mut combined: Vec<(AccountKey, String, Option<ProviderId>)> = explicit_targets
      .into_iter()
      .map(|(k, a)| (k, a, None))
      .collect();
    combined.extend(auto_targets);
    Ok(combined)
  }

  #[allow(clippy::too_many_arguments)]
  pub async fn send_group_message(
    self: &Arc<Self>,
    app: &AppHandle,
    group_id: String,
    content: String,
    target_members: Option<Vec<AccountKey>>,
    auto_channels: Option<Vec<String>>,
    attachments: Option<Vec<crate::protocol_client::DirectUploadAttachment>>,
    reply_to_id: Option<String>,
    template_id: Option<String>,
    message_kind: Option<String>,
    topic_id: Option<String>,
  ) -> Result<ManagerSnapshot, String> {
    crate::observability::record_feature("chat.group.send");
    // Bahan cermin ke kanal IM (Telegram) disiapkan sebelum isi pesan
    // berpindah ke inner; pengiriman cermin di-spawn sesudah kirim sukses
    // agar kegagalan Telegram tidak memblokir/menggagalkan kirim grup.
    // Caption tidak menggandakan nama lampiran; berkas Telegram
    // menampilkan namanya sendiri, kanal non-Telegram menambah label.
    // "[Saya]" + sender None = pesan pemilik akun sendiri. Cermin
    // Telegram mengubahnya jadi atribusi eksplisit pemilik akun
    // (bukan koordinator); jawaban anggota memakai bot masing-masing.
    let mirror_text = if content.trim().is_empty() {
      "[Saya]".to_string()
    } else {
      format!("[Saya]\n{}", content.trim())
    };
    // Berkas lampiran pengguna ikut dicerminkan sebagai media
    // (dari local_path bila ada, selain itu data_base64), bukan
    // hanya label [lampiran: nama] di teks.
    let mirror_media = attachments
      .as_deref()
      .map(Self::mirror_media_from_uploads)
      .unwrap_or_default();
    let mirror_group_id = group_id.clone();
    let result = self
      .send_group_message_inner(app, group_id, content, target_members, auto_channels, None, attachments, reply_to_id, template_id, None, message_kind, topic_id)
      .await
      .map(|(snap, _)| snap);
    if result.is_ok() {
      let mgr = Arc::clone(self);
      tauri::async_runtime::spawn(async move {
        mgr
          .mirror_group_media_to_im(&mirror_group_id, &mirror_text, &mirror_media)
          .await;
      });
    }
    result
  }

  #[allow(clippy::too_many_arguments)]
  pub(crate) async fn send_group_message_inner(
    self: &Arc<Self>,
    app: &AppHandle,
    group_id: String,
    content: String,
    target_members: Option<Vec<AccountKey>>,
    auto_channels: Option<Vec<String>>,
    sender_name_override: Option<String>,
    attachments: Option<Vec<crate::protocol_client::DirectUploadAttachment>>,
    reply_to_id: Option<String>,
    template_id: Option<String>,
    linked_task_card_id: Option<String>,
    message_kind: Option<String>,
    topic_id: Option<String>,
  ) -> Result<(ManagerSnapshot, String), String> {
      let trimmed = content.trim().to_string();
      let atts = attachments.unwrap_or_default();
      if atts.len() > 6 {
        return Err("Maksimal 6 berkas sekali kirim".to_string());
      }
      for att in &atts {
        if att.data_base64.trim().is_empty() && att.local_path.as_deref().is_some_and(|p| !p.trim().is_empty()) {
          continue;
        }
        if att.data_base64.len() > 70_000_000 {
          return Err(format!("Berkas “{}” melebihi batas 50MB", att.name));
        }
      }
      if trimmed.is_empty() && atts.is_empty() {
        return Err("Isi pesan tidak boleh kosong".to_string());
      }
      if trimmed.chars().count() > 60000 {
        return Err("Satu pesan grup maksimal 60000 karakter".to_string());
      }
      let effective_raw_content = if trimmed.is_empty() {
        "Lihat dan proses lampiran yang saya unggah.".to_string()
      } else {
        trimmed.clone()
      };
      let user_sender_label = sender_name_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Saya")
        .to_string();

      let group_automation_allowed = crate::extensions::is_group_automation_available(app).await;
      crate::observability::record_feature("chat.group.send");
      let (snap, user_msg_id, dispatch_jobs) = {
        let mut locked = self.inner.lock().await;
        if !locked.conflicts.is_empty() {
          return Err("Ada konflik kepemilikan UUID, selesaikan dulu sebelum mengirim".to_string());
        }
        let g_idx = locked
          .store
          .group_chats
          .iter()
          .position(|g| g.id == group_id)
          .ok_or_else(|| "Grup tidak ditemukan".to_string())?;

        let eligible_members = Self::collect_group_eligible_members_locked(&locked, g_idx);
        let requested_kind = match message_kind.as_deref().map(str::trim) {
          Some("announcement") => GroupMessageKind::Announcement,
          Some("directed") => GroupMessageKind::Directed,
          Some("meeting") => GroupMessageKind::Meeting,
          Some("free") => GroupMessageKind::Free,
          _ if locked.store.group_chats[g_idx].conversation_mode == GroupConversationMode::Meeting => GroupMessageKind::Meeting,
          _ => GroupMessageKind::Free,
        };
        if eligible_members.is_empty() && requested_kind != GroupMessageKind::Announcement {
          return Err("Tidak ada anggota tersedia yang bisa menerima pesan (cek login/konfigurasi)".to_string());
        }

        let ts = now_ms();
        let req_template_id = template_id
          .as_deref()
          .map(str::trim)
          .filter(|s| !s.is_empty());
        let active_template = if group_automation_allowed {
          if let Some(tid) = req_template_id {
            let found = locked.store.group_chats[g_idx]
              .relay_templates
              .iter()
              .find(|t| t.id == tid)
              .cloned()
              .ok_or_else(|| "Template bergiliran tidak ditemukan".to_string())?;
            Some(found)
          } else {
            None
          }
        } else {
          None
        };
        let effective_target_members = if let Some(ref tpl) = active_template {
          let step0_member = tpl
            .steps
            .first()
            .map(|st| st.member.clone())
            .filter(|m| eligible_members.iter().any(|(em, _)| em == m))
            .ok_or_else(|| "Anggota langkah 1 template tidak tersedia/sudah keluar grup".to_string())?;
          Some(vec![step0_member])
        } else {
          target_members
        };
        let (resolved_targets, resolved_auto_channels) = if active_template.is_some() {
          (effective_target_members, None)
        } else {
          (effective_target_members, auto_channels)
        };
        // Reply ke pesan AI adalah penunjuk sah ke penulisnya, sama
        // seperti @mention/target. Topik efektif ditentukan sebelum
        // router: pilihan eksplisit, lalu topik aktif, lalu utas pesan
        // yang dibalas, terakhir utas umum.
        let valid_reply_to_id = reply_to_id
          .as_deref()
          .map(str::trim)
          .filter(|s| !s.is_empty())
          .filter(|rid| {
            locked.store.group_chats[g_idx]
              .messages
              .iter()
              .any(|m| m.id == *rid && !m.content.trim().is_empty())
          })
          .map(ToString::to_string);
        let replied_message = valid_reply_to_id.as_deref().and_then(|rid| {
          locked.store.group_chats[g_idx]
            .messages
            .iter()
            .find(|m| m.id == rid)
            .cloned()
        });
        let reply_author = replied_message
          .as_ref()
          .filter(|m| m.role == "assistant")
          .and_then(|m| m.sender.clone());
        let group_record = &locked.store.group_chats[g_idx];
        let effective_topic_id = topic_id
          .as_deref().map(str::trim).filter(|t| !t.is_empty())
          .filter(|t| group_record.topics.iter().any(|x| x.id == *t && !x.archived))
          .map(ToString::to_string)
          .or_else(|| {
            group_record.active_topic_id.clone().filter(|t| {
              group_record.topics.iter().any(|x| &x.id == t && !x.archived)
            })
          })
          .or_else(|| {
            replied_message
              .as_ref()
              .and_then(|m| m.topic_id.clone())
              .filter(|t| group_record.topics.iter().any(|x| &x.id == t && !x.archived))
          });
        let (thread_participants, thread_declined) = {
          let (stored_participants, stored_declined): (&[AccountKey], &[AccountKey]) =
            match effective_topic_id.as_deref() {
              Some(topic) => match group_record.topics.iter().find(|t| t.id == topic) {
                Some(topic_record) => (
                  &topic_record.participants,
                  &topic_record.declined_participants,
                ),
                None => (&[], &[]),
              },
              None => (
                &group_record.general_participants,
                &group_record.general_declined_participants,
              ),
            };
          Self::derive_group_thread_participants(
            &group_record.messages,
            effective_topic_id.as_deref(),
            stored_participants,
            stored_declined,
          )
        };
        let coordinator = group_record.coordinator.clone();

        let (mention_all, mentioned_keys) =
          Self::parse_at_mentions(&trimmed, &eligible_members);
        let has_non_reply_explicit = mention_all
          || !mentioned_keys.is_empty()
          || resolved_targets.as_ref().is_some_and(|t| !t.is_empty())
          || resolved_auto_channels.as_ref().is_some_and(|c| !c.is_empty());
        let has_explicit = has_non_reply_explicit || reply_author.is_some();
        let effective_kind = if active_template.is_some() {
          GroupMessageKind::Meeting
        } else {
          requested_kind
        };
        if matches!(effective_kind, GroupMessageKind::Free | GroupMessageKind::Directed)
          && reply_author
            .as_ref()
            .is_some_and(|author| !eligible_members.iter().any(|(k, _)| k == author))
        {
          return Err(
            "Anggota yang pesannya dibalas belum login/tidak tersedia, pilih lagi".to_string(),
          );
        }
        if effective_kind == GroupMessageKind::Directed && !has_explicit {
          return Err(
            "Pertanyaan terarah perlu @mention, memilih anggota, atau membalas pesan anggota yang ditanya"
              .to_string(),
          );
        }
        let resolved_accounts = if effective_kind == GroupMessageKind::Announcement {
          Vec::new()
        } else {
          Self::resolve_group_dispatch_targets_locked(
            &mut locked,
            &group_id,
            &trimmed,
            &eligible_members,
            resolved_targets,
            resolved_auto_channels,
            ts,
          )?
        };
        // Jenis pesan menentukan siapa dibangunkan:
        // - Pengumuman: tidak ada.
        // - Terarah: hanya @mention/target/reply, paralel.
        // - Bebas: hanya yang disebut/ditarget/dibalas; tanpa sebutan
        //   peserta utas + koordinator; utas/umum baru mengundang semua
        //   eligible sekali (opt-in, [[LEWATI]] tidak dibangunkan lagi).
        // - Rapat/template: bergiliran satu-satu tanpa batas sampai
        //   pembahasan selesai atau Hentikan ditekan.
        let target_accounts: Vec<(AccountKey, String, Option<ProviderId>)> =
          match effective_kind {
            GroupMessageKind::Announcement => Vec::new(),
            GroupMessageKind::Meeting => {
              let mut targets = resolved_accounts;
              if !has_non_reply_explicit {
                if let Some(author) = reply_author
                  .as_ref()
                  .filter(|author| eligible_members.iter().any(|(k, _)| k == *author))
                {
                  let alias = eligible_members
                    .iter()
                    .find(|(k, _)| k == author)
                    .map(|(_, a)| a.clone())
                    .unwrap_or_default();
                  targets = vec![(author.clone(), alias, None)];
                }
              }
              targets.truncate(1);
              targets
            }
            GroupMessageKind::Free | GroupMessageKind::Directed => {
              let eligible_keys: Vec<AccountKey> =
                eligible_members.iter().map(|(k, _)| k.clone()).collect();
              let explicit_keys: Vec<AccountKey> = if has_non_reply_explicit {
                resolved_accounts.iter().map(|(k, _, _)| k.clone()).collect()
              } else {
                Vec::new()
              };
              let routed_keys = Self::route_group_event_targets(
                effective_kind,
                &eligible_keys,
                &explicit_keys,
                mention_all,
                reply_author.as_ref(),
                &thread_participants,
                &thread_declined,
                coordinator.as_ref(),
              );
              if effective_kind == GroupMessageKind::Directed && routed_keys.is_empty() {
                return Err(
                  "Anggota yang ditanya belum login/tidak tersedia, pilih lagi".to_string(),
                );
              }
              // Pertahankan urutan/channel otomatis hasil resolusi, lalu
              // tambahkan yang dibangunkan router (reply/peserta/undangan).
              let mut accounts: Vec<(AccountKey, String, Option<ProviderId>)> =
                Vec::with_capacity(routed_keys.len());
              for account in &resolved_accounts {
                if routed_keys.contains(&account.0)
                  && !accounts.iter().any(|(k, _, _)| k == &account.0)
                {
                  accounts.push(account.clone());
                }
              }
              for key in &routed_keys {
                if !accounts.iter().any(|(k, _, _)| k == key) {
                  let alias = eligible_members
                    .iter()
                    .find(|(k, _)| k == key)
                    .map(|(_, a)| a.clone())
                    .unwrap_or_default();
                  accounts.push((key.clone(), alias, None));
                }
              }
              accounts
            }
          };

        let user_media = if atts.is_empty() {
          Vec::new()
        } else {
          Self::cache_user_upload_attachments(&locked.app_data_dir, &atts)?
        };
        let user_id = Uuid::new_v4().hyphenated().to_string();
        let target_keys: Vec<AccountKey> =
          target_accounts.iter().map(|(k, _, _)| k.clone()).collect();
        let prev_shared_len = locked.store.group_chats[g_idx].shared_files.len();
        let prev_messages_sent = locked.store.group_chats[g_idx].metrics.messages_sent;
        let mut removed_task_card = None;
        // Berkas lampiran menjadi berkas bersama ruang grup (versi naik
        // bila nama sama), bukan alamat workspace pribadi semata.
        for media in &user_media {
          let name = media.name.clone().unwrap_or_else(|| "berkas".to_string());
          let version = locked.store.group_chats[g_idx].shared_files.iter()
            .filter(|f| f.name == name).map(|f| f.version).max().unwrap_or(0) + 1;
          locked.store.group_chats[g_idx].shared_files.push(GroupSharedFile {
            id: Uuid::new_v4().hyphenated().to_string(),
            name, kind: media.kind.clone(), mime_type: media.mime_type.clone(),
            url: media.url.clone(), local_path: media.local_path.clone(),
            size_bytes: media.size_bytes, version,
            uploaded_by_name: user_sender_label.clone(),
            permission: "group".to_string(), opened_by: Vec::new(), created_at_ms: ts,
          });
        }
        locked.store.group_chats[g_idx].metrics.messages_sent += 1;
        let user_msg = GroupChatMessage {
          id: user_id.clone(),
          role: "user".to_string(),
          sender: None,
          sender_name: user_sender_label,
          content: trimmed.clone(),
          created_at_ms: ts,
          status: GroupReplyStatus::Done,
          targets: target_keys.clone(),
          error: None,
          stage_label: None,
          hop_depth: 0,
          auto_routed_channel: None,
          media: user_media,
          pending_approval: None,
          remote_id: None,
          note_actions: Vec::new(),
          reply_to_id: valid_reply_to_id,
          task: None,
          kind: effective_kind,
          topic_id: effective_topic_id.clone(),
          mentions: target_keys,
          reactions: Vec::new(),
          read_by: Vec::new(),
          duplicate_of: None,
          wait_ms: None,

                         ..Default::default()
                       };
        let sync_user_msg = Self::sanitize_sync_message_for_event(&user_msg);
        locked.store.group_chats[g_idx].messages.push(user_msg);

        let total_targets = target_accounts.len();
        let first_owner_pair = target_accounts
          .first()
          .map(|(k, alias, _)| (k.clone(), alias.clone()));
        let tpl_step0_hint = active_template.as_ref().and_then(|tpl| {
          let st = tpl.steps.first()?;
          let mut parts = Vec::new();
          parts.push(format!("Jalankan template “{}” langkah 1/{}", tpl.name, tpl.steps.len()));
          if !st.stage_prompt.trim().is_empty() {
            parts.push(format!("Syarat: {}", st.stage_prompt.trim()));
          }
          if !st.expected_deliverable.trim().is_empty() {
            parts.push(format!("Hasil yang diharapkan: {}", st.expected_deliverable.trim()));
          }
          Some(parts.join("\n"))
        });
        let mut jobs = Vec::with_capacity(total_targets);
        for (offset, (member_key, alias, auto_ch)) in target_accounts.into_iter().enumerate() {
          let stage_label = if let Some(ref tpl) = active_template {
            Some(format!("Template·{} 1/{}", tpl.name, tpl.steps.len()))
          } else {
            None
          };
          let reply_msg_id = Uuid::new_v4().hyphenated().to_string();
          let mut task_obj = GroupReplyTask::new(
            &user_id,
            &effective_raw_content,
            if effective_kind == GroupMessageKind::Meeting { GroupTaskKind::A2aRelay } else { GroupTaskKind::Reply },
          );
          if offset == 0 {
            task_obj.instruction = tpl_step0_hint.clone();
          }
          if matches!(effective_kind, GroupMessageKind::Free | GroupMessageKind::Directed)
            && task_obj.instruction.is_none()
          {
            task_obj.instruction = Some(Self::GROUP_FREE_EVENT_INSTRUCTION.to_string());
          }
          task_obj.task_card_id = linked_task_card_id.clone();
          locked.store.group_chats[g_idx].messages.push(GroupChatMessage {
            id: reply_msg_id.clone(),
            role: "assistant".to_string(),
            sender: Some(member_key.clone()),
            sender_name: alias,
            content: String::new(),
            created_at_ms: ts + (offset as u64) + 1,
            status: GroupReplyStatus::Queued,
            targets: Vec::new(),
            error: None,
            stage_label: stage_label.clone(),
            hop_depth: 0,
            auto_routed_channel: auto_ch.as_ref().map(|p| p.as_str().to_string()),
            media: Vec::new(),
            pending_approval: None,
            remote_id: None,
            note_actions: Vec::new(),
            reply_to_id: Some(user_id.clone()),
            task: Some(Box::new(task_obj)),
            kind: effective_kind,
            topic_id: effective_topic_id.clone(),
            mentions: Vec::new(),
            reactions: Vec::new(),
            read_by: Vec::new(),
            duplicate_of: None,
            wait_ms: None,

                                                          ..Default::default()
                                                        });
          jobs.push((offset, member_key, reply_msg_id, stage_label, auto_ch));
        }

        // Bebas tanpa ada yang dibangunkan (semua peserta memilih diam)
        // tidak membuat kartu tugas yang menggantung InProgress.
        let created_auto_card = effective_kind != GroupMessageKind::Announcement && group_automation_allowed
          && total_targets > 0
          && linked_task_card_id.is_none()
          && sender_name_override.as_deref() != Some("进度提醒");
        if created_auto_card {
          if locked.store.group_chats[g_idx].task_cards.len() >= 100 {
            removed_task_card = Some(locked.store.group_chats[g_idx].task_cards.remove(0));
          }
          let step_lbl = active_template
            .as_ref()
            .map(|tpl| format!("Template 1/{}", tpl.steps.len()))
            .unwrap_or_else(|| "Pemrosesan awal".to_string());
          locked.store.group_chats[g_idx].task_cards.push(GroupTaskCard {
            id: Uuid::new_v4().hyphenated().to_string(),
            title: crate::extensions::clean_task_card_title(&effective_raw_content),
            status: GroupTaskCardStatus::InProgress,
            root_user_msg_id: Some(user_id.clone()),
            current_owner: first_owner_pair.as_ref().map(|p| p.0.clone()),
            current_owner_name: first_owner_pair
              .as_ref()
              .map(|p| p.1.clone())
              .unwrap_or_default(),
            step_label: step_lbl,
            hop_count: 0,
            template_id: active_template.as_ref().map(|t| t.id.clone()),
            template_step_index: active_template.as_ref().map(|_| 0),
            deliverables: Vec::new(),
            last_error: None,
            created_at_ms: ts,
            updated_at_ms: ts,
            last_nudged_at_ms: None,
            escalated_at_ms: None,

                                                            ..Default::default()
                                                          });
        }

        if let Err(error) = locked.persist_metadata() {
          // Rollback utuh: pesan, kartu tugas (+kartu lama yang
          // terbuang batas 100), shared_files, dan metrik.
          let messages = &mut locked.store.group_chats[g_idx].messages;
          messages.truncate(messages.len() - jobs.len() - 1);
          if created_auto_card {
            locked.store.group_chats[g_idx].task_cards.pop();
          }
          if let Some(card) = removed_task_card {
            locked.store.group_chats[g_idx].task_cards.insert(0, card);
          }
          locked.store.group_chats[g_idx].shared_files.truncate(prev_shared_len);
          locked.store.group_chats[g_idx].metrics.messages_sent = prev_messages_sent;
          return Err(error);
        }
        Self::spawn_self_hosted_event_push_with_media(
          app,
          &locked.store.settings.webdav,
          &self.self_hosted_rt,
          Some(locked.app_data_dir.clone()),
          "group_message_upsert",
          format!("{}:{}", group_id, sync_user_msg.id),
          crate::self_hosted_sync::SyncEventPayload::GroupMessageUpsert {
            group_id: group_id.clone(),
            message: sync_user_msg,
          },
        );
        (Self::snapshot_from_locked(&locked), user_id, jobs)
      };

      self.emit_snapshot(app, &snap);
      // Lampiran pengguna yang baru masuk cache grup ikut terunggah
      // otomatis ke Drive saat mode Drive (tanpa menghapus lokal).
      if !atts.is_empty() {
        self.spawn_drive_auto_upload_media();
      }
      #[cfg(desktop)]
      crate::desktop_tools::reset_chat_desktop_session(&format!("group:{group_id}"));

      // Satu target awal saja; run_group_a2a_chain melanjutkan giliran
      // ke anggota berikutnya satu per satu sesudah tiap balasan,
      // mengelilingi semua anggota tanpa batas giliran. Pipeline
      // Review/Commander lama tetap ada hanya untuk pemulihan tugas
      // lama, bukan untuk kiriman baru.
      // Rapat/template: rantai bergiliran. Bebas/terarah: semua target
      // menjawab paralel satu kali, tanpa antrean giliran.
      let is_meeting_dispatch = dispatch_jobs.first().is_some_and(|_| {
        // kind tersimpan pada pesan pengguna menentukan jalur
        true
      }) && matches!(message_kind.as_deref().map(str::trim), Some("meeting"))
        || template_id.as_deref().is_some_and(|t| !t.trim().is_empty());
      if is_meeting_dispatch {
        if let Some((_, member_key, msg_id, _, _)) = dispatch_jobs.into_iter().next() {
          let mgr = Arc::clone(self);
          let app_handle = app.clone();
          let gid = group_id.clone();
          let uid = user_msg_id.clone();
          let raw_content = effective_raw_content.clone();
          let stop_ver = self.group_stop_version(&group_id);
          tauri::async_runtime::spawn(mgr.run_group_a2a_chain(
            app_handle, gid, member_key, msg_id, uid, raw_content, 0, None, stop_ver,
          ));
        }
      } else {
        // Mode rapat tersimpan di grup juga memakai rantai bila jenis
        // pesan tidak ditentukan eksplisit; dicek dari pesan tersimpan.
        let stored_kind = {
          let locked = self.inner.lock().await;
          locked.store.group_chats.iter().find(|g| g.id == group_id)
            .and_then(|g| g.messages.iter().find(|m| m.id == user_msg_id))
            .map(|m| m.kind)
        };
        if stored_kind == Some(GroupMessageKind::Meeting) {
          if let Some((_, member_key, msg_id, _, _)) = dispatch_jobs.into_iter().next() {
            let mgr = Arc::clone(self);
            let stop_ver = self.group_stop_version(&group_id);
            tauri::async_runtime::spawn(mgr.run_group_a2a_chain(
              app.clone(), group_id.clone(), member_key, msg_id, user_msg_id.clone(),
              effective_raw_content.clone(), 0, None, stop_ver,
            ));
          }
        } else {
          // Bebas/terarah: hanya yang dibangunkan router yang punya
          // placeholder; yang diam tidak tampil antre. stop_ver
          // ditangkap saat dispatch agar Hentikan sesudahnya juga
          // mematikan kejadian lanjutan dari sebutan AI.
          let stop_ver = self.group_stop_version(&group_id);
          for (_, member_key, msg_id, _stage, auto_ch) in dispatch_jobs {
            let mgr = Arc::clone(self);
            let app_handle = app.clone();
            let gid = group_id.clone();
            let uid = user_msg_id.clone();
            let raw_content = effective_raw_content.clone();
            tauri::async_runtime::spawn(async move {
              let started = now_ms();
              let instruction = {
                let locked = mgr.inner.lock().await;
                locked.store.group_chats.iter().find(|g| g.id == gid)
                  .and_then(|g| g.messages.iter().find(|m| m.id == msg_id))
                  .and_then(|m| m.task.as_ref()).and_then(|t| t.instruction.clone())
              };
              let _ = mgr.run_group_member_turn_with_failover(
                &app_handle, &gid, &member_key, &msg_id, &uid, &raw_content,
                instruction.as_deref(), None, None, 0, auto_ch.as_ref(),
              ).await;
              mgr.finish_group_free_reply(&app_handle, &gid, &msg_id, &uid, started, stop_ver).await;
            });
          }
        }
      }

      Ok((snap, user_msg_id))
  }

  #[allow(clippy::too_many_arguments)]
  pub(super) async fn run_group_member_turn_with_failover(
    self: &Arc<Self>,
    app: &AppHandle,
    group_id: &str,
    member_key: &AccountKey,
    msg_id: &str,
    user_msg_id: &str,
    raw_user_content: &str,
    stage_instruction: Option<&str>,
    fallback_stage_instruction: Option<&str>,
    attachment: Option<&GroupAttachment>,
    hop_depth: u8,
    auto_channel: Option<&ProviderId>,
  ) -> Option<(AccountKey, String)> {
    let stop_ver_at_start = self.group_stop_version(group_id);
    let prepared = {
      let mut locked = self.inner.lock().await;
      let message = locked.store.group_chats.iter_mut().find(|group| group.id == group_id)?
        .messages.iter_mut().find(|message| message.id == msg_id)?;
      let mut task = message.task.as_deref().cloned()
        .unwrap_or_else(|| GroupReplyTask::new(user_msg_id, raw_user_content, GroupTaskKind::Reply));
      let previous = message.task.clone();
      task.instruction = stage_instruction.map(str::to_owned);
      task.fallback_instruction = fallback_stage_instruction.map(str::to_owned);
      task.attachment = attachment.cloned();
      if previous.as_deref() == Some(&task) {
        Ok(())
      } else {
        message.task = Some(Box::new(task));
        let result = locked.persist_message(msg_id);
        if result.is_err() {
          if let Some(message) = locked.store.group_chats.iter_mut().find(|group| group.id == group_id)
            .and_then(|group| group.messages.iter_mut().find(|message| message.id == msg_id))
          {
            message.task = previous;
          }
        }
        result
      }
    };
    if let Err(error) = prepared {
      self
        .update_group_message_state(app, group_id, msg_id, GroupReplyStatus::Error, None, Some(Some(error)), false)
        .await;
      return None;
    }

    if let Some(reply) = self
      .run_group_member_turn(
        app,
        group_id,
        member_key,
        msg_id,
        user_msg_id,
        raw_user_content,
        stage_instruction,
        fallback_stage_instruction,
        attachment,
        hop_depth,
      )
      .await
    {
      let mut locked = self.inner.lock().await;
      locked.group_channel_last_account.insert(
        (group_id.to_string(), member_key.provider_id.clone()),
        member_key.clone(),
      );
      locked.account_cooldown_until_ms.remove(member_key);
      return Some((member_key.clone(), reply));
    }

    let now = now_ms();
    let failover_snap = {
      let mut locked = self.inner.lock().await;
      locked
        .account_cooldown_until_ms
        .insert(member_key.clone(), now + AUTO_ROUTE_COOLDOWN_MS);
      if let Some(channel_pid) = auto_channel {
        let Some(g_idx) = locked
          .store
          .group_chats
          .iter()
          .position(|g| g.id == group_id)
        else {
          return None;
        };
        let can_failover = self.group_stop_version(group_id) == stop_ver_at_start
          && locked.store.group_chats[g_idx]
            .messages
            .iter()
            .find(|m| m.id == msg_id)
            .is_some_and(|m| {
              matches!(m.status, GroupReplyStatus::Error | GroupReplyStatus::NeedsAuth)
                && m.content.trim().is_empty()
                && m.error.as_deref() != Some("已手动停止接力")
                && !m.task.as_ref().is_some_and(|task| task.submission_unconfirmed)
            });
        if !can_failover {
          return None;
        }
        let eligible_members = Self::collect_group_eligible_members_locked(&locked, g_idx);
        let excluded = [member_key.clone()];
        let Ok((next_key, next_alias)) = Self::select_auto_channel_account_locked(
          &locked,
          group_id,
          channel_pid,
          &eligible_members,
          &excluded,
          now,
        ) else {
          return None;
        };

        locked
          .account_last_assigned_ms
          .insert(next_key.clone(), now);
        if let Some(m) = locked.store.group_chats[g_idx]
          .messages
          .iter_mut()
          .find(|m| m.id == msg_id)
        {
          m.sender = Some(next_key.clone());
          m.sender_name = next_alias;
          m.status = GroupReplyStatus::Queued;
          m.error = None;
          m.content.clear();
        }
        if let Some(um) = locked.store.group_chats[g_idx]
          .messages
          .iter_mut()
          .find(|m| m.id == user_msg_id && m.role == "user")
        {
          if let Some(slot) = um.targets.iter_mut().find(|t| *t == member_key) {
            *slot = next_key.clone();
          }
        }
        locked.persist_or_notify(MessageWrites::All);
        Some((next_key, Self::snapshot_from_locked(&locked)))
      } else {
        None
      }
    };

    if let Some((next_key, snap)) = failover_snap {
      self.emit_snapshot(app, &snap);
      if let Some(reply) = self
        .run_group_member_turn(
          app,
          group_id,
          &next_key,
          msg_id,
          user_msg_id,
          raw_user_content,
          stage_instruction,
          fallback_stage_instruction,
          attachment,
          hop_depth,
        )
        .await
      {
        let mut locked = self.inner.lock().await;
        locked.group_channel_last_account.insert(
          (group_id.to_string(), next_key.provider_id.clone()),
          next_key.clone(),
        );
        locked.account_cooldown_until_ms.remove(&next_key);
        return Some((next_key, reply));
      } else {
        let mut locked = self.inner.lock().await;
        locked
          .account_cooldown_until_ms
          .insert(next_key, now_ms() + AUTO_ROUTE_COOLDOWN_MS);
      }
    }

    None
  }

  pub(super) async fn store_group_submission(
    &self,
    group_id: &str,
    msg_id: &str,
    receipt: Option<crate::protocol_dot::DotFollowupMeta>,
    unconfirmed: bool,
    submitted_prompt: Option<&str>,
    muse_receipt: Option<crate::protocol_muse::MuseReceipt>,
  ) -> Result<(), String> {
    let mut locked = self.inner.lock().await;
    let group_index = locked.store.group_chats.iter().position(|group| group.id == group_id)
      .ok_or_else(|| "Tugas asal tidak ditemukan".to_string())?;
    let message_index = locked.store.group_chats[group_index].messages.iter()
      .position(|message| message.id == msg_id)
      .ok_or_else(|| "Tugas asal tidak ditemukan".to_string())?;
    let task = locked.store.group_chats[group_index].messages[message_index].task.as_mut()
      .ok_or_else(|| "Tugas asal tidak ditemukan".to_string())?;
    if task.submission_unconfirmed == unconfirmed && task.dot_receipt == receipt
      && task.submitted_prompt.as_deref() == submitted_prompt
      && task.muse_receipt == muse_receipt
    {
      return Ok(());
    }
    let previous = (
      std::mem::replace(&mut task.submission_unconfirmed, unconfirmed),
      std::mem::replace(&mut task.dot_receipt, receipt),
      std::mem::replace(&mut task.submitted_prompt, submitted_prompt.map(str::to_owned)),
      std::mem::replace(&mut task.muse_receipt, muse_receipt),
    );
    if let Err(error) = locked.persist_message(msg_id) {
      if let Some(task) = locked.store.group_chats[group_index].messages[message_index].task.as_mut() {
        (task.submission_unconfirmed, task.dot_receipt, task.submitted_prompt, task.muse_receipt) =
          previous;
      }
      return Err(error);
    }
    Ok(())
  }

  fn completed_group_reply_text(group: &GroupChatRecord, message: &GroupChatMessage) -> Option<String> {
    let mut replies = vec![message];
    let mut seen = HashSet::from([message.id.as_str()]);
    let mut next = 0;
    while let Some(reply) = replies.get(next).copied() {
      if matches!(
        reply.status,
        GroupReplyStatus::Queued | GroupReplyStatus::Sending | GroupReplyStatus::Streaming
          | GroupReplyStatus::WaitingApproval
      ) {
        return None;
      }
      replies.extend(group.messages.iter().filter(|followup| {
        followup.role == "assistant"
          && followup.reply_to_id.as_deref() == Some(reply.id.as_str())
          && seen.insert(followup.id.as_str())
      }));
      next += 1;
    }
    Some(replies.into_iter()
      .filter(|reply| reply.status == GroupReplyStatus::Done && !reply.content.trim().is_empty())
      .map(|reply| reply.content.as_str())
      .collect::<Vec<_>>()
      .join("\n\n"))
  }

  pub(super) fn commander_worker_results(
    group: &GroupChatRecord,
    user_msg_id: &str,
    round: u8,
  ) -> Result<Vec<(String, String, Result<String, String>)>, String> {
    let mut results = Vec::new();
    for message in &group.messages {
      let Some(task) = message.task.as_ref().filter(|task| {
        task.kind == GroupTaskKind::CommanderWorker && task.user_msg_id == user_msg_id
          && message.hop_depth == round
      }) else {
        continue;
      };
      let text = Self::completed_group_reply_text(group, message)
        .ok_or_else(|| "Masih ada anggota berjalan/menunggu konfirmasi, selesaikan dulu sebelum merangkum".to_string())?;
      let result = if message.status == GroupReplyStatus::Done {
        Ok(text)
      } else {
        Err(message.error.clone().unwrap_or_else(|| "Anggota belum selesai".to_string()))
      };
      let (slot, label) = task.worker_label.clone().unwrap_or_else(|| {
        (crate::group_orchestrator::slot_label(results.len()), message.sender_name.clone())
      });
      results.push((slot, label, result));
    }
    if results.is_empty() {
      return Err("Hasil anggota putaran ini tidak ditemukan".to_string());
    }
    Ok(results)
  }

  pub(super) async fn continue_group_commander(
    self: &Arc<Self>,
    app: &AppHandle,
    group_id: &str,
    msg_id: &str,
  ) -> Result<ManagerSnapshot, String> {
    let (task, member, text, round, snapshot) = {
      let locked = self.inner.lock().await;
      if !locked.conflicts.is_empty() {
        return Err("Ada konflik UUID, selesaikan dulu sebelum melanjutkan komando".to_string());
      }
      let group = locked.store.group_chats.iter().find(|group| group.id == group_id)
        .ok_or_else(|| "Grup tidak ditemukan".to_string())?;
      let message = group.messages.iter().find(|message| message.id == msg_id)
        .ok_or_else(|| "Tugas asal tidak ditemukan".to_string())?;
      let (task, member) = message.task.as_deref().zip(message.sender.as_ref())
        .filter(|(task, _)| task.has_dispatch && message.status == GroupReplyStatus::Done)
        .ok_or_else(|| "Balasan ini tidak punya tugas lanjutan".to_string())?;
      let next_round = Self::next_hop_depth(message.hop_depth);
      let mut next_round_tasks = group.messages.iter().filter(|other| other.hop_depth == next_round)
        .filter_map(|other| other.task.as_deref())
        .filter(|other_task| other_task.user_msg_id == task.user_msg_id);
      if next_round_tasks.clone().any(|task| task.kind == GroupTaskKind::CommanderSummary) {
        return Err("Putaran berikutnya sudah ada rangkuman, lanjut dari sana".to_string());
      }
      if next_round_tasks.any(|task| task.kind == GroupTaskKind::CommanderWorker) {
        Self::commander_worker_results(group, &task.user_msg_id, next_round)?;
      }
      (task.clone(), member.clone(), message.content.clone(), message.hop_depth, Self::snapshot_from_locked(&locked))
    };
    let manager = Arc::clone(self);
    let app = app.clone();
    let group_id = group_id.to_string();
    let msg_id = msg_id.to_string();
    tauri::async_runtime::spawn(async move {
      manager.run_group_commander_pipeline(
        app, group_id, task.user_msg_id, task.prompt, member, msg_id, None, Some((text, round)),
      ).await;
    });
    Ok(snapshot)
  }

  pub(super) async fn resume_group_workflow_after_recovery(
    self: &Arc<Self>,
    app: &AppHandle,
    group_id: &str,
    msg_id: &str,
  ) {
    enum ResumeWorkflow {
      A2a {
        member: AccountKey,
        user_msg_id: String,
        prompt: String,
        hop_depth: u8,
        text: String,
      },
      Review {
        user_msg_id: String,
        prompt: String,
        completed: Vec<(String, String)>,
        remaining_jobs: Vec<(usize, AccountKey, String, Option<String>, Option<ProviderId>)>,
      },
      Free {
        user_msg_id: String,
      },
      Commander,
    }
    let action = {
      let locked = self.inner.lock().await;
      locked
        .store
        .group_chats
        .iter()
        .find(|group| group.id == group_id)
        .and_then(|group| {
          let message = group.messages.iter().find(|m| m.id == msg_id)?;
          if message.status != GroupReplyStatus::Done {
            return Some(ResumeWorkflow::Commander);
          }
          let task = message.task.as_ref()?;
          if task.kind == GroupTaskKind::A2aRelay {
            return Some(ResumeWorkflow::A2a {
              member: message.sender.clone()?,
              user_msg_id: task.user_msg_id.clone(),
              prompt: task.prompt.clone(),
              hop_depth: message.hop_depth,
              text: message.content.clone(),
            });
          }
          if task.kind == GroupTaskKind::Reply
            && matches!(
              message.kind,
              GroupMessageKind::Free | GroupMessageKind::Directed
            )
            && !Self::is_group_review_stage(message.stage_label.as_deref())
          {
            return Some(ResumeWorkflow::Free {
              user_msg_id: task.user_msg_id.clone(),
            });
          }
          if task.kind == GroupTaskKind::Reply
            && Self::is_group_review_stage(message.stage_label.as_deref())
          {
            let user_msg_id = task.user_msg_id.clone();
            let prompt = task.prompt.clone();
            let mut completed: Vec<(String, String)> = Vec::new();
            let mut remaining_jobs = Vec::new();
            for (idx, m) in group.messages.iter().enumerate() {
              if m.role != "assistant" {
                continue;
              }
              let Some(t) = m.task.as_ref() else {
                continue;
              };
              if t.user_msg_id != user_msg_id
                || t.kind != GroupTaskKind::Reply
                || !Self::is_group_review_stage(m.stage_label.as_deref())
              {
                continue;
              }
              if m.status == GroupReplyStatus::Done {
                let Some(ref mk) = m.sender else {
                  continue;
                };
                let alias = Self::resolve_member_alias_locked(&locked, mk)
                  .unwrap_or_else(|| mk.uuid.chars().take(6).collect());
                completed.push((alias, m.content.clone()));
              } else if m.status == GroupReplyStatus::Queued {
                let Some(ref mk) = m.sender else {
                  continue;
                };
                remaining_jobs.push((
                  idx,
                  mk.clone(),
                  m.id.clone(),
                  m.stage_label.clone(),
                  m.auto_routed_channel
                    .as_deref()
                    .and_then(ProviderId::parse),
                ));
              }
            }
            return Some(ResumeWorkflow::Review {
              user_msg_id,
              prompt,
              completed,
              remaining_jobs,
            });
          }
          Some(ResumeWorkflow::Commander)
        })
    };
    match action {
      Some(ResumeWorkflow::A2a {
        member,
        user_msg_id,
        prompt,
        hop_depth,
        text,
      }) => {
        tauri::async_runtime::spawn(Arc::clone(self).run_group_a2a_chain(
          app.clone(),
          group_id.to_string(),
          member,
          msg_id.to_string(),
          user_msg_id,
          prompt,
          hop_depth,
          Some(text),
          self.group_stop_version(group_id),
        ));
      }
      Some(ResumeWorkflow::Review {
        user_msg_id,
        prompt,
        completed,
        remaining_jobs,
      }) if !remaining_jobs.is_empty() => {
        tauri::async_runtime::spawn(Arc::clone(self).run_group_review_pipeline_from(
          app.clone(),
          group_id.to_string(),
          user_msg_id,
          prompt,
          completed,
          remaining_jobs,
        ));
      }
      Some(ResumeWorkflow::Free { user_msg_id }) => {
        let stop_ver = self.group_stop_version(group_id);
        self
          .finish_group_free_reply(app, group_id, msg_id, &user_msg_id, now_ms(), stop_ver)
          .await;
      }
      _ => {
        let _ = self.continue_group_commander(app, group_id, msg_id).await;
      }
    }
  }


  /// Sinkron balasan Muse tidak terkonfirmasi (timeout di HP) dari
  /// riwayat sesi asal, tanpa kirim ulang. Resolusi sesi: receipt >
  /// binding thread > judul sesi grup (read-only, harus tunggal).
  /// Cocok node_id receipt, fallback exact submitted_prompt tunggal.
  /// Media hasil pulih teks saja.
  async fn recover_unconfirmed_muse_group_reply(
    self: &Arc<Self>,
    app: &AppHandle,
    group_id: &str,
    msg_id: &str,
  ) -> Result<Option<ManagerSnapshot>, String> {
    let recovery = {
      let mut locked = self.inner.lock().await;
      if !locked.conflicts.is_empty() {
        return Err("Ada konflik UUID, selesaikan dulu sebelum sinkron".to_string());
      }
      let Some(group) = locked.store.group_chats.iter().find(|group| group.id == group_id)
      else {
        return Ok(None);
      };
      let Some(message) = group.messages.iter().find(|message| message.id == msg_id)
      else {
        return Ok(None);
      };
      if !matches!(
        message.status,
        GroupReplyStatus::Error | GroupReplyStatus::NeedsAuth
      ) {
        return Ok(None);
      }
      let Some(task) = message
        .task
        .as_deref()
        .filter(|task| task.submission_unconfirmed)
      else {
        return Ok(None);
      };
      let Some(member) = message.sender.clone() else {
        return Ok(None);
      };
      if !member.provider_id.is_muse() {
        return Ok(None);
      }
      let group_name = group.name.trim().to_string();
      let binding_url = group
        .thread_bindings
        .iter()
        .find(|tb| tb.member == member)
        .map(|tb| tb.thread_url.clone());
      let task = task.clone();
      let member_lock = Arc::clone(
        locked
          .group_member_locks
          .entry(base_account_key(&member))
          .or_default(),
      );
      Some((task, member, group_name, binding_url, member_lock))
    };
    let Some((task, member, group_name, binding_url, member_lock)) = recovery else {
      return Ok(None);
    };
    // Satu pemulihan per anggota: bila anggota sedang memproses tugas
    // lain/pemulihan lain, jangan berebut sesi yang sama.
    let _member_guard = member_lock
      .try_lock()
      .map_err(|_| "Anggota sedang memproses tugas lain, sinkronkan lagi nanti".to_string())?;
    let base_key = base_account_key(&member);
    let proxy = {
      let locked = self.inner.lock().await;
      let account = Self::find_group_member_account_locked(&locked, &member)
        .ok_or_else(|| "Akun tugas asal tidak ditemukan".to_string())?;
      Self::resolve_account_effective_proxy(&locked.store, account)?
    };
    let cookie = self
      .read_protocol_cookie_header_for_key(app, &base_key)
      .await
      .unwrap_or_default();
    if cookie.trim().is_empty() {
      return Err("Cookie login Muse tidak terbaca, login ulang/sinkronkan sesi".to_string());
    }
    let session_id = task
      .muse_receipt
      .as_ref()
      .map(|receipt| receipt.session_id.trim().to_string())
      .filter(|sid| !sid.is_empty())
      .or_else(|| {
        binding_url
          .as_deref()
          .and_then(crate::protocol_muse::parse_muse_session_id_from_thread_url)
      });
    let group_title = format!("Remuse-pro Grup \u{b7} {group_name}");
    let recovered = crate::protocol_muse::recover_muse_group_reply_from_history(
      proxy.as_ref(),
      &cookie,
      session_id.as_deref(),
      &group_title,
      task
        .muse_receipt
        .as_ref()
        .map(|receipt| receipt.node_id.as_str()),
      task.submitted_prompt.as_deref(),
    )
    .await?;
    let Some(raw_text) = recovered else {
      return Err("Hasil permintaan asal belum lengkap, sinkronkan lagi nanti".to_string());
    };
    let text = Self::clean_extracted_reply_text(&raw_text);
    if text.trim().is_empty() {
      return Err("Hasil permintaan asal belum lengkap, sinkronkan lagi nanti".to_string());
    }
    {
      let mut locked = self.inner.lock().await;
      let message = locked
        .store
        .group_chats
        .iter_mut()
        .find(|group| group.id == group_id)
        .and_then(|group| group.messages.iter_mut().find(|message| message.id == msg_id))
        .ok_or_else(|| "Tugas asal tidak ditemukan".to_string())?;
      if message.task.as_deref() != Some(&task)
        || !matches!(
          message.status,
          GroupReplyStatus::Error | GroupReplyStatus::NeedsAuth
        )
      {
        return Ok(Some(Self::snapshot_from_locked(&locked)));
      }
      message.status = GroupReplyStatus::Streaming;
    }
    if let Some(session_id) = session_id.as_deref() {
      self
        .save_group_thread_url_binding(
          app,
          group_id,
          &member,
          crate::protocol_muse::format_muse_session_thread_url(session_id),
        )
        .await;
    }
    self
      .update_group_message_state(
        app,
        group_id,
        msg_id,
        GroupReplyStatus::Done,
        Some(text),
        Some(None),
        true,
      )
      .await;
    drop(_member_guard);
    self.resume_group_workflow_after_recovery(app, group_id, msg_id).await;
    Ok(Some(self.get_snapshot().await))
  }

  /// Poller latar balasan Muse tidak terkonfirmasi: periksa riwayat
  /// sesi asal tiap 45 detik, maks ~30 menit, berhenti saat Done/
  /// tidak unconfirmed lagi atau Hentikan (stop version berubah).
  /// Satu poller per pesan (registry muse_recovery_pollers).
  pub(super) fn spawn_muse_unconfirmed_recovery_poller(
    self: &Arc<Self>,
    app: AppHandle,
    group_id: String,
    msg_id: String,
  ) {
    {
      let mut pollers = self
        .muse_recovery_pollers
        .lock()
        .unwrap_or_else(|e| e.into_inner());
      if !pollers.insert((group_id.clone(), msg_id.clone())) {
        return;
      }
    }
    let mgr = Arc::clone(self);
    let stop_ver = self.group_stop_version(&group_id);
    tauri::async_runtime::spawn(async move {
      let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30 * 60);
      loop {
        tokio::time::sleep(std::time::Duration::from_secs(45)).await;
        if mgr.group_stop_version(&group_id) != stop_ver
          || tokio::time::Instant::now() >= deadline
        {
          break;
        }
        let still_unconfirmed = {
          let locked = mgr.inner.lock().await;
          locked
            .store
            .group_chats
            .iter()
            .find(|group| group.id == group_id)
            .and_then(|group| group.messages.iter().find(|message| message.id == msg_id))
            .is_some_and(|message| {
              matches!(
                message.status,
                GroupReplyStatus::Error | GroupReplyStatus::NeedsAuth
              ) && message
                .task
                .as_ref()
                .is_some_and(|task| task.submission_unconfirmed)
                && message
                  .sender
                  .as_ref()
                  .is_some_and(|member| member.provider_id.is_muse())
            })
        };
        if !still_unconfirmed {
          break;
        }
        match mgr
          .recover_unconfirmed_muse_group_reply(&app, &group_id, &msg_id)
          .await
        {
          Ok(Some(_)) => break,
          Ok(None) => break,
          Err(_) => continue,
        }
      }
      if let Ok(mut pollers) = mgr.muse_recovery_pollers.lock() {
        pollers.remove(&(group_id, msg_id));
      }
    });
  }

  /// Saat aplikasi mulai: lanjutkan poller untuk balasan Muse yang
  /// masih tidak terkonfirmasi dari sesi sebelumnya.
  pub(super) async fn spawn_muse_recovery_pollers_for_unconfirmed(
    self: &Arc<Self>,
    app: &AppHandle,
  ) {
    let targets: Vec<(String, String)> = {
      let locked = self.inner.lock().await;
      locked
        .store
        .group_chats
        .iter()
        .flat_map(|group| {
          group.messages.iter().filter_map(|message| {
            (matches!(
              message.status,
              GroupReplyStatus::Error | GroupReplyStatus::NeedsAuth
            ) && message
              .task
              .as_ref()
              .is_some_and(|task| task.submission_unconfirmed)
              && message
                .sender
                .as_ref()
                .is_some_and(|member| member.provider_id.is_muse()))
            .then(|| (group.id.clone(), message.id.clone()))
          })
        })
        .collect()
    };
    for (group_id, msg_id) in targets {
      self.spawn_muse_unconfirmed_recovery_poller(app.clone(), group_id, msg_id);
    }
  }

  async fn recover_unconfirmed_group_reply(
    self: &Arc<Self>,
    app: &AppHandle,
    group_id: &str,
    msg_id: &str,
  ) -> Result<Option<ManagerSnapshot>, String> {
    // Dispatcher: Muse sinkron dari riwayat sesi asal (receipt),
    // Dot/ChatGPT dari ruang asalnya. Keduanya tanpa kirim ulang.
    let is_muse_reply = {
      let locked = self.inner.lock().await;
      locked
        .store
        .group_chats
        .iter()
        .find(|group| group.id == group_id)
        .and_then(|group| group.messages.iter().find(|message| message.id == msg_id))
        .and_then(|message| message.sender.as_ref())
        .is_some_and(|member| member.provider_id.is_muse())
    };
    if is_muse_reply {
      return self
        .recover_unconfirmed_muse_group_reply(app, group_id, msg_id)
        .await;
    }
    let recovery = {
      let locked = self.inner.lock().await;
      if !locked.conflicts.is_empty() {
        return Err("Ada konflik UUID, selesaikan dulu sebelum sinkron".to_string());
      }
      locked.store.group_chats.iter().find(|group| group.id == group_id)
        .and_then(|group| group.messages.iter().find(|message| message.id == msg_id))
        .filter(|message| matches!(message.status, GroupReplyStatus::Error | GroupReplyStatus::NeedsAuth))
        .and_then(|message| {
          let task = message.task.as_deref().filter(|task| task.submission_unconfirmed)?;
          let member = message.sender.as_ref()?;
          Some((task.clone(), member.clone(), locked.app_data_dir.clone()))
        })
    };
    let Some((task, member, app_data_dir)) = recovery else {
      return Ok(None);
    };
    let Some(receipt) = task.dot_receipt.as_ref() else {
      return Err("Permintaan asal mungkin sudah terkirim, cek hasil di sesi asal dulu".to_string());
    };
    let base_key = base_account_key(&member);
    let proxy = {
      let locked = self.inner.lock().await;
      let account = Self::find_group_member_account_locked(&locked, &member)
        .ok_or_else(|| "Akun tugas asal tidak ditemukan".to_string())?;
      Self::resolve_account_effective_proxy(&locked.store, account)?
    };
    let cookie = self.read_protocol_cookie_header_for_key(app, &base_key).await.unwrap_or_default();
    let response = crate::protocol_dot::poll_room_dot_messages(
      &app_data_dir.join("profiles").join(&base_key.uuid), proxy.as_ref(), &cookie, receipt, true,
    ).await;
    let crate::protocol_client::ProtocolOutcome::Ok(response) = response else {
      return Err("Belum bisa memeriksa permintaan asal, coba lagi nanti".to_string());
    };
    if response.in_progress || response.text.trim().is_empty()
      || (task.await_dispatch && !crate::group_orchestrator::has_complete_dispatch(&response.text))
    {
      return Err("Hasil permintaan asal belum lengkap, sinkronkan lagi nanti".to_string());
    }
    let text = Self::clean_extracted_reply_text(&response.text);
    if text.trim().is_empty() {
      return Err("Hasil permintaan asal belum lengkap, sinkronkan lagi nanti".to_string());
    }
    let hop_depth = {
      let mut locked = self.inner.lock().await;
      let message = locked.store.group_chats.iter_mut().find(|group| group.id == group_id)
        .and_then(|group| group.messages.iter_mut().find(|message| message.id == msg_id))
        .ok_or_else(|| "Tugas asal tidak ditemukan".to_string())?;
      if message.task.as_deref() != Some(&task)
        || !matches!(message.status, GroupReplyStatus::Error | GroupReplyStatus::NeedsAuth)
      {
        return Ok(Some(Self::snapshot_from_locked(&locked)));
      }
      if response.messages.len() == 1 {
        message.remote_id = Some(response.messages[0].id.clone());
      }
      message.status = GroupReplyStatus::Streaming;
      message.hop_depth
    };
    self.update_group_message_state(
      app, group_id, msg_id, GroupReplyStatus::Done, Some(text), Some(None), true,
    ).await;
    if !task.await_dispatch {
      let mut receipt = receipt.clone();
      receipt.initial_remote_ids = response.messages.into_iter().map(|message| message.id).collect();
      let profile_dir = app_data_dir.join("profiles").join(&base_key.uuid);
      self.spawn_group_dot_followup_watcher(
        app, group_id.to_string(), member, base_key.uuid, msg_id.to_string(),
        task.user_msg_id, task.prompt, profile_dir, proxy, cookie, hop_depth, receipt,
      );
    }
    self.resume_group_workflow_after_recovery(app, group_id, msg_id).await;
    Ok(Some(self.get_snapshot().await))
  }

  pub async fn retry_group_message(
    self: &Arc<Self>,
    app: &AppHandle,
    group_id: String,
    msg_id: String,
    resume_commander: bool,
  ) -> Result<ManagerSnapshot, String> {
      if resume_commander {
        return self.continue_group_commander(app, &group_id, &msg_id).await;
      }
      match self.recover_unconfirmed_group_reply(app, &group_id, &msg_id).await {
        Ok(Some(snapshot)) => return Ok(snapshot),
        Ok(None) => {}
        Err(error) => {
          // Belum bisa sinkron: poller latar melanjutkan pemeriksaan
          // sesi asal; jangan kirim ulang permintaan yang mungkin
          // sudah terkirim.
          self.spawn_muse_unconfirmed_recovery_poller(
            app.clone(),
            group_id.clone(),
            msg_id.clone(),
          );
          return Err(error);
        }
      }
      let (snap, member_key, task, hop_depth, auto_ch, run_msg_id, finish_free_reply) = {
        let mut locked = self.inner.lock().await;
        if !locked.conflicts.is_empty() {
          return Err("Ada konflik UUID, selesaikan dulu sebelum coba lagi".to_string());
        }
        let g_idx = locked
          .store
          .group_chats
          .iter()
          .position(|g| g.id == group_id)
          .ok_or_else(|| "Grup tidak ditemukan".to_string())?;
        let msg_idx = locked.store.group_chats[g_idx]
          .messages
          .iter()
          .position(|m| m.id == msg_id && m.role == "assistant")
          .ok_or_else(|| "Pesan balasan yang bisa dicoba lagi tidak ditemukan".to_string())?;

        let target_msg = &locked.store.group_chats[g_idx].messages[msg_idx];
        let summarize_again = target_msg.status == GroupReplyStatus::Done
          && target_msg.task.as_ref().is_some_and(|task| task.kind == GroupTaskKind::CommanderSummary);
        if !summarize_again && !matches!(
          target_msg.status,
          GroupReplyStatus::Error | GroupReplyStatus::NeedsAuth
        ) {
          return Err("Hanya tugas gagal/rangkuman ulang yang bisa dicoba lagi".to_string());
        }
        if target_msg.task.as_ref().is_some_and(|task| task.submission_unconfirmed) {
          return Err("Permintaan asal mungkin sudah terkirim, cek hasil di sesi asal dulu".to_string());
        }
        let member_key = target_msg
          .sender
          .clone()
          .ok_or_else(|| "Anggota pemilik pesan tidak ditemukan".to_string())?;
        let hop_depth = target_msg.hop_depth;
        let auto_ch = target_msg
          .auto_routed_channel
          .as_deref()
          .and_then(ProviderId::parse);

        let member_available = if member_key.provider_id.is_external() {
          locked
            .store
            .external_agents
            .iter()
            .any(|e| e.account_key() == member_key)
        } else {
          Self::find_group_member_account_locked(&locked, &member_key).is_some_and(|acc| {
            acc.auth_state != AuthState::LoggedOut
              && resolve_provider(&acc.provider_id).is_some_and(|s| s.info.enabled)
          })
        };
        if !member_available {
          return Err("Anggota belum login/konfigurasi tidak tersedia, cek statusnya".to_string());
        }

        let group = &locked.store.group_chats[g_idx];
        let mut task = if let Some(task) = target_msg.task.as_deref() {
          task.clone()
        } else {
          if target_msg.stage_label.is_some() || hop_depth > 0 {
            return Err("Catatan ini tidak punya instruksi tugas asal, mulai lagi dari pertanyaan asal".to_string());
          }
          let parent = group.messages[..msg_idx].iter().rev().find(|message| message.role == "user")
            .filter(|message| message.targets.contains(&member_key))
            .ok_or_else(|| "Pesan pertanyaan asal tidak ditemukan, kirim lagi".to_string())?;
          let prompt = if parent.content.trim().is_empty() {
            "Lihat dan proses lampiran yang saya unggah."
          } else {
            &parent.content
          };
          GroupReplyTask::new(&parent.id, prompt, GroupTaskKind::Reply)
        };
        let stage_label = target_msg.stage_label.as_deref();
        if task.instruction.is_none() && Self::is_group_review_stage(stage_label) {
          let mut earlier_stages = group.messages[..msg_idx].iter().filter(|message| {
            Self::is_group_review_stage(message.stage_label.as_deref())
              && message.task.as_ref().is_some_and(|earlier_task| earlier_task.user_msg_id == task.user_msg_id)
          }).peekable();
          if stage_label != Some("方案初稿") && !earlier_stages.peek().is_some_and(|draft| {
            draft.stage_label.as_deref() == Some("方案初稿")
          }) {
            return Err("Selesaikan tahap tinjauan sebelumnya dulu".to_string());
          }
          let mut completed = Vec::new();
          for earlier in earlier_stages {
            let text = Self::completed_group_reply_text(group, earlier)
              .filter(|text| earlier.status == GroupReplyStatus::Done && !text.is_empty())
              .ok_or_else(|| "Selesaikan tahap tinjauan sebelumnya dulu".to_string())?;
            completed.push((earlier.sender_name.clone(), text));
          }
          let (instruction, fallback, attachment) =
            Self::build_group_review_stage(&member_key, stage_label, &completed);
          task.instruction = Some(instruction);
          task.fallback_instruction = fallback;
          task.attachment = attachment;
        }
        if summarize_again {
          if group.messages.iter().any(|message| {
            message.hop_depth == hop_depth
              && matches!(message.status, GroupReplyStatus::Queued | GroupReplyStatus::Sending | GroupReplyStatus::Streaming)
              && message.task.as_ref().is_some_and(|other| {
                other.kind == GroupTaskKind::CommanderSummary && other.user_msg_id == task.user_msg_id
              })
          }) {
            return Err("Putaran ini sedang dirangkum ulang".to_string());
          }
          let results = Self::commander_worker_results(group, &task.user_msg_id, hop_depth)?;
          task.instruction = Some(crate::group_orchestrator::build_commander_synthesis_instruction(
            hop_depth, hop_depth, &task.prompt, &results, member_key.provider_id.is_hark(),
          ));
          task.await_dispatch = false;
          task.commander_round_limit = Some(hop_depth);
          task.has_dispatch = false;
        }

        let run_msg_id = if summarize_again {
          let mut message = target_msg.clone();
          message.id = Uuid::new_v4().hyphenated().to_string();
          message.created_at_ms = now_ms();
          message.content.clear();
          message.error = None;
          message.pending_approval = None;
          message.remote_id = None;
          message.media.clear();
          message.note_actions.clear();
          message.reply_to_id = Some(msg_id.clone());
          message.stage_label = Some(format!("Rangkuman ulang · R{hop_depth}"));
          message.status = GroupReplyStatus::Queued;
          message.task = Some(Box::new(task.clone()));
          let summary_id = message.id.clone();
          locked.store.group_chats[g_idx].messages.push(message);
          if let Err(error) = locked.persist_metadata() {
            locked.store.group_chats[g_idx].messages.pop();
            return Err(error);
          }
          summary_id
        } else {
        let msg_mut = &mut locked.store.group_chats[g_idx].messages[msg_idx];
        let prev_status = msg_mut.status;
        let prev_content = std::mem::take(&mut msg_mut.content);
        let prev_error = msg_mut.error.take();
        let prev_approval = msg_mut.pending_approval.take();
        let prev_task = msg_mut.task.replace(Box::new(task.clone()));
        let prev_wait_ms = msg_mut.wait_ms.take();
        msg_mut.status = GroupReplyStatus::Queued;
        if let Err(err) = locked.persist() {
          let msg_revert = &mut locked.store.group_chats[g_idx].messages[msg_idx];
          msg_revert.status = prev_status;
          msg_revert.content = prev_content;
          msg_revert.error = prev_error;
          msg_revert.pending_approval = prev_approval;
          msg_revert.task = prev_task;
          msg_revert.wait_ms = prev_wait_ms;
          return Err(err);
        }
        if let Ok(mut map) = self.group_webview_interactions.lock() {
          map.remove(&msg_id);
        }
        msg_id
        };

        let finish_free_reply = locked.store.group_chats[g_idx]
          .messages
          .iter()
          .find(|m| m.id == run_msg_id)
          .is_some_and(|m| {
            matches!(m.kind, GroupMessageKind::Free | GroupMessageKind::Directed)
              && m.task.as_ref().is_some_and(|t| t.kind == GroupTaskKind::Reply)
              && !Self::is_group_review_stage(m.stage_label.as_deref())
          });
        (
          Self::snapshot_from_locked(&locked),
          member_key,
          task,
          hop_depth,
          auto_ch,
          run_msg_id,
          finish_free_reply,
        )
      };

      self.emit_snapshot(app, &snap);

      let mgr = Arc::clone(self);
      let app_handle = app.clone();
      let gid = group_id.clone();
      let mid = run_msg_id;
      let stop_ver = self.group_stop_version(&group_id);
      tauri::async_runtime::spawn(async move {
        if task.kind == GroupTaskKind::CommanderPlan {
          mgr.run_group_commander_pipeline(
            app_handle, gid, task.user_msg_id, task.prompt, member_key, mid, auto_ch, None,
          ).await;
          return;
        }
        if task.kind == GroupTaskKind::A2aRelay {
          mgr.run_group_a2a_chain(
            app_handle, gid, member_key, mid, task.user_msg_id, task.prompt, hop_depth, None, stop_ver,
          ).await;
          return;
        }
        let started = now_ms();
        let reply = mgr
          .run_group_member_turn_with_failover(
            &app_handle,
            &gid,
            &member_key,
            &mid,
            &task.user_msg_id,
            &task.prompt,
            task.instruction.as_deref(),
            task.fallback_instruction.as_deref(),
            task.attachment.as_ref(),
            hop_depth,
            auto_ch.as_ref(),
          )
          .await;
        if finish_free_reply {
          mgr
            .finish_group_free_reply(
              &app_handle,
              &gid,
              &mid,
              &task.user_msg_id,
              started,
              stop_ver,
            )
            .await;
        }
        if reply.is_some() && task.kind == GroupTaskKind::CommanderSummary {
          let _ = mgr.continue_group_commander(&app_handle, &gid, &mid).await;
        }
      });

      Ok(snap)
  }

  pub async fn sync_group_message_reply(
    self: &Arc<Self>,
    app: &AppHandle,
    group_id: String,
    msg_id: String,
  ) -> Result<ManagerSnapshot, String> {
    let is_dot_reply = {
      let locked = self.inner.lock().await;
      locked.store.group_chats.iter().find(|group| group.id == group_id)
        .and_then(|group| group.messages.iter().find(|message| message.id == msg_id))
        .and_then(|message| message.sender.as_ref())
        .is_some_and(|member| member.provider_id.is_dot())
    };
    if is_dot_reply {
      return self.recover_unconfirmed_group_reply(app, &group_id, &msg_id).await?
        .ok_or_else(|| "Pesan ini tidak punya permintaan Dot untuk disinkronkan".to_string());
    }
    // Muse tidak terkonfirmasi: sinkron dari riwayat sesi asal di
    // semua platform (termasuk HP), sebelum gerbang desktop. Balasan
    // Muse yang sudah Done tetap lewat jalur desktop seperti semula.
    let is_muse_unconfirmed = {
      let locked = self.inner.lock().await;
      locked
        .store
        .group_chats
        .iter()
        .find(|group| group.id == group_id)
        .and_then(|group| group.messages.iter().find(|message| message.id == msg_id))
        .is_some_and(|message| {
          message
            .sender
            .as_ref()
            .is_some_and(|member| member.provider_id.is_muse())
            && message
              .task
              .as_ref()
              .is_some_and(|task| task.submission_unconfirmed)
        })
    };
    if is_muse_unconfirmed {
      match self
        .recover_unconfirmed_muse_group_reply(app, &group_id, &msg_id)
        .await
      {
        Ok(Some(snapshot)) => return Ok(snapshot),
        Ok(None) => {
          return Err(
            "Pesan ini tidak punya permintaan Muse untuk disinkronkan".to_string(),
          );
        }
        Err(error) => {
          self.spawn_muse_unconfirmed_recovery_poller(
            app.clone(),
            group_id.clone(),
            msg_id.clone(),
          );
          return Err(error);
        }
      }
    }
    #[cfg(not(desktop))]
    {
      let _ = (app, group_id, msg_id);
      Err("Fitur grup saat ini hanya di desktop".to_string())
    }

    #[cfg(desktop)]
    {
      let (member_key, prompt, match_original, app_data_dir, previous_status, member_lock) = {
        let mut locked = self.inner.lock().await;
        if !locked.conflicts.is_empty() {
          return Err("Ada konflik UUID, selesaikan dulu sebelum sinkron".to_string());
        }
        let g_idx = locked
          .store
          .group_chats
          .iter()
          .position(|g| g.id == group_id)
          .ok_or_else(|| "Grup tidak ditemukan".to_string())?;
        let msg_idx = locked.store.group_chats[g_idx]
          .messages
          .iter()
          .position(|m| m.id == msg_id && m.role == "assistant")
          .ok_or_else(|| "Pesan balasan untuk disinkronkan tidak ditemukan".to_string())?;

        let target_msg = &locked.store.group_chats[g_idx].messages[msg_idx];
        if matches!(
          target_msg.status,
          GroupReplyStatus::Queued | GroupReplyStatus::Sending | GroupReplyStatus::Streaming
        ) {
          return Err("Pesan masih dibuat, tunggu sebentar".to_string());
        }
        let member_key = target_msg
          .sender
          .clone()
          .ok_or_else(|| "Anggota pemilik pesan tidak ditemukan".to_string())?;
        if member_key.provider_id.is_external() {
          return Err("Anggota API/CLI tidak bisa sinkron dari halaman, gunakan coba lagi".to_string());
        }
        if member_key.provider_id.is_cue() {
          return Err("Cue memakai protokol native, klik Coba lagi".to_string());
        }
        let member_available = Self::find_group_member_account_locked(&locked, &member_key).is_some_and(|acc| {
          acc.auth_state != AuthState::LoggedOut
            && resolve_provider(&acc.provider_id).is_some_and(|s| s.info.enabled)
        });
        if !member_available {
          return Err("Anggota belum login/konfigurasi tidak tersedia, cek statusnya".to_string());
        }
        let match_original = target_msg.task.as_ref().is_some_and(|task| task.submission_unconfirmed);
        let prompt = if match_original {
          target_msg.task.as_ref().and_then(|task| task.submitted_prompt.clone())
            .ok_or_else(|| "Permintaan asal mungkin sudah terkirim, cek hasil di sesi asal dulu".to_string())?
        } else if let Some(task) = target_msg.task.as_ref() {
          task.prompt.clone()
        } else if member_key.provider_id.is_muse() {
          return Err("Permintaan asal belum terkonfirmasi, cek sesi asal".to_string());
        } else {
          locked.store.group_chats[g_idx].messages[..msg_idx].iter().rev()
            .find(|m| m.role == "user" && !m.content.trim().is_empty())
            .map(|m| m.content.clone())
            .unwrap_or_default()
        };
        let previous_status = target_msg.status;
        let member_lock = Arc::clone(locked.group_member_locks.entry(base_account_key(&member_key)).or_default());
        (member_key, prompt, match_original, locked.app_data_dir.clone(), previous_status, member_lock)
      };

      let _member_guard = member_lock.try_lock()
        .map_err(|_| "Anggota sedang memproses tugas lain, sinkronkan lagi nanti".to_string())?;
      let (wv, _) = self
        .ensure_group_member_webview_ready(app, &member_key)
        .await?;
      Self::wake_and_settle_group_webview(&wv).await;

      let host = wv
        .url()
        .ok()
        .and_then(|u| u.host_str().map(|s| s.to_ascii_lowercase()))
        .unwrap_or_default();
      let adapter = site_adapters::resolve_adapter_for_host(&app_data_dir, &host);
      let is_hark = host.contains("hark.com");

      let sync_js = build_group_sync_latest_js(&adapter, &prompt, match_original || member_key.provider_id.is_muse());
      let res = Self::eval_json_callback(&wv, &sync_js)
        .await
        .ok_or_else(|| "Membaca halaman akun timeout, cek halaman aslinya lalu coba lagi".to_string())?;
      let raw_text = res
        .get("text")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
      let mut final_text = Self::clean_extracted_reply_text(&raw_text);
      if is_hark && !final_text.trim().is_empty() {
        final_text = self
          .extract_hark_expanded_card_if_needed(&wv, &final_text)
          .await;
        final_text = Self::clean_extracted_reply_text(&final_text);
      }
      if final_text.trim().is_empty() {
        let err_hint = res
          .get("error")
          .and_then(|v| v.as_str())
          .filter(|s| !s.trim().is_empty())
          .unwrap_or("Belum ada balasan valid dari halaman akun, cek halamannya lalu sinkron lagi");
        return Err(err_hint.to_string());
      }

      {
        let mut locked = self.inner.lock().await;
        let g = locked
          .store
          .group_chats
          .iter_mut()
          .find(|g| g.id == group_id)
          .ok_or_else(|| "Grup tidak ditemukan".to_string())?;
        let m = g
          .messages
          .iter_mut()
          .find(|m| m.id == msg_id && m.role == "assistant")
          .ok_or_else(|| "Pesan balasan untuk disinkronkan tidak ditemukan".to_string())?;
        if m.status != previous_status || m.sender.as_ref() != Some(&member_key)
          || (match_original && m.task.as_ref().and_then(|task| task.submitted_prompt.as_deref()) != Some(&prompt))
          || (!match_original && member_key.provider_id.is_muse() && m.task.as_ref().map(|task| &task.prompt) != Some(&prompt))
        {
          return Err("Status tugas berubah, segarkan lalu sinkron lagi".to_string());
        }
        if previous_status != GroupReplyStatus::Done {
          m.status = GroupReplyStatus::Streaming;
        }
      }
      self.update_group_message_state(
        app, &group_id, &msg_id, GroupReplyStatus::Done, Some(final_text), Some(None), true,
      ).await;
      drop(_member_guard);
      if previous_status != GroupReplyStatus::Done {
        self.resume_group_workflow_after_recovery(app, &group_id, &msg_id).await;
      }
      Ok(self.get_snapshot().await)
    }
  }

  #[cfg(desktop)]
  pub(super) async fn eval_json_callback(webview: &tauri::Webview, js: &str) -> Option<serde_json::Value> {
    let (tx, rx) = tokio::sync::oneshot::channel::<String>();
    let tx_cell = Arc::new(std::sync::Mutex::new(Some(tx)));
    let tx_inner = Arc::clone(&tx_cell);
    webview
      .eval_with_callback(js, move |raw| {
        if let Some(sender) = tx_inner.lock().unwrap().take() {
          let _ = sender.send(raw);
        }
      })
      .ok()?;
    let raw = tokio::time::timeout(std::time::Duration::from_millis(5000), rx)
      .await
      .ok()?
      .ok()?;
    if let Ok(inner_json) = serde_json::from_str::<String>(&raw) {
      if let Ok(val) = serde_json::from_str::<serde_json::Value>(&inner_json) {
        return Some(val);
      }
    }
    serde_json::from_str::<serde_json::Value>(&raw).ok()
  }

  pub(super) async fn update_group_message_approval_state(
    &self,
    app: &AppHandle,
    group_id: &str,
    msg_id: &str,
    status: GroupReplyStatus,
    content_opt: Option<String>,
    error_opt: Option<Option<String>>,
    pending_approval: Option<Option<DirectApprovalRequest>>,
    persist: bool,
  ) -> bool {
    let (snap_opt, notify_info, mirror_opt) = {
      let mut locked = self.inner.lock().await;
      let Some(group_index) = locked.store.group_chats.iter().position(|group| group.id == group_id) else {
        return false;
      };
      let group = &locked.store.group_chats[group_index];
      let group_name = group.name.clone();
      let Some(message_index) = group.messages.iter().position(|message| message.id == msg_id) else {
        return false;
      };
      let message = &group.messages[message_index];
      // Bahan cermin IM ditangkap sebelum borrow mutabel di bawah. Hanya
      // transisi ke Done untuk pesan anggota berisi yang dicerminkan, dan
      // putaran yang berasal dari IM dilewati: balasannya sudah dikirim
      // balik lewat sink dispatch, mencerminkan lagi akan dobel. Penanda
      // asal IM: pesan user pendahulu terdekat bukan "Saya".
      let mirror_opt = if message.status != GroupReplyStatus::Done
        && status == GroupReplyStatus::Done
        && message.role == "assistant"
        && locked.store.settings.im_channels.iter().any(|cfg| {
          cfg.enabled
            && cfg.target_kind == crate::storage::ImChannelTargetKind::Group
            && cfg.target_group_id.as_deref() == Some(group_id)
        })
      {
        let from_im = group.messages[..message_index]
          .iter()
          .rev()
          .find(|msg| msg.role == "user")
          .is_some_and(|msg| msg.sender_name != "Saya");
        // Sinkron langsung: putaran dari Telegram tetap dicerminkan
        // bila akun penjawab terpasang ke bot pasangannya, agar
        // jawaban tampil di Telegram sebagai bot anggota itu sendiri
        // (jalur dispatch tidak mengirim agregat untuk penjawab
        // terpasang, jadi tidak dobel). Terpasang TANPA token tetap
        // terpasang: cermin diblokir jujur di status saluran dan
        // jalur terjadwal anggota itu yang menjawab — tidak pernah
        // jatuh ke agregat "[AkunN]" bot koordinator. Penjawab belum
        // terpasang tetap dilewati di sini (teks saja) dan dikirim
        // agregat teratribusi lewat bot koordinator.
        let sender_bound = message.sender.as_ref().is_some_and(|sender| {
          locked.store.settings.im_channels.iter().any(|cfg| {
            cfg.enabled
              && cfg.kind == crate::storage::ImChannelKind::Telegram
              && cfg.target_kind == crate::storage::ImChannelTargetKind::Group
              && cfg.target_group_id.as_deref() == Some(group_id)
              && crate::im_channel::telegram_sender_is_bound(cfg, Some(sender))
          })
        });
        let final_content = content_opt.as_deref().unwrap_or(&message.content);
        // Putaran Telegram penjawab tak terikat: teks saja lewat
        // agregat koordinator; bila ada media, cerminkan teks+media
        // lewat koordinator agar media tidak hilang (agregat
        // mengecualikan pesan bermedia, jadi tidak dobel).
        if (from_im && !sender_bound && message.media.is_empty())
          || (final_content.trim().is_empty() && message.media.is_empty())
        {
          None
        } else {
          let text = if final_content.trim().is_empty() {
            format!("[{}]", message.sender_name)
          } else {
            format!("[{}]\n{}", message.sender_name, final_content.trim())
          };
          // Media anggota ikut sebagai berkas (local_path cache atau
          // URL jarak jauh); berkas berizin owner di shared_files
          // tidak ke Telegram, label namanya pun tidak.
          let mirror_media = Self::mirror_media_for_group_message(
            &locked.app_data_dir,
            group,
            &message.media,
          );
          Some((
            text,
            locked.store.settings.im_channels.clone(),
            mirror_media,
            message.sender.clone(),
          ))
        }
      } else {
        None
      };
      let has_dispatch = status == GroupReplyStatus::Done && message.task.as_ref().is_some_and(|task| {
        matches!(task.kind, GroupTaskKind::CommanderPlan | GroupTaskKind::CommanderSummary)
          && message.hop_depth < task.commander_round_limit.unwrap_or(group.max_relay_hops.clamp(1, MAX_GROUP_RELAY_HOPS))
          && message.sender.as_ref().is_some_and(|commander| {
            let workers = Self::commander_workers(&locked, group_index, commander);
            matches!(crate::group_orchestrator::parse_commander_plan(
              content_opt.as_deref().unwrap_or(&message.content), &workers, commander,
            ), crate::group_orchestrator::CommanderPlan::Dispatch { .. })
          })
      });
      let m = &mut locked.store.group_chats[group_index].messages[message_index];
      if m.status == GroupReplyStatus::Error && m.error.as_deref() == Some("已手动停止接力") {
        return false;
      }
      let prev_status = m.status;
      let text_only = !persist && prev_status == GroupReplyStatus::Streaming && status == prev_status
        && !m.content.trim().is_empty() && content_opt.as_ref().is_some_and(|text| !text.trim().is_empty())
        && error_opt.is_none() && pending_approval.is_none() && m.note_actions.is_empty();
      let mut changed = prev_status != status;
      m.status = status;
      if let Some(content) = content_opt {
        if m.content != content {
          m.content = content;
          changed = true;
        }
      }
      if let Some(err) = error_opt {
        if m.error != err {
          m.error = err;
          changed = true;
        }
      }
      if let Some(ap_opt) = pending_approval {
        if m.pending_approval != ap_opt {
          m.pending_approval = ap_opt;
          changed = true;
        }
      }
      if status == GroupReplyStatus::Done {
        if let Some(task) = m.task.as_mut() {
          task.submission_unconfirmed = false;
          task.dot_receipt = None;
          task.muse_receipt = None;
          task.submitted_prompt = None;
          task.has_dispatch = has_dispatch;
        }
      }
      if !changed && !persist {
        return true;
      }
      if text_only && Self::emit_stream_text(app, &format!("group:{group_id}"), msg_id, &m.content) {
        return true;
      }
      let has_content = !m.content.trim().is_empty() || !m.media.is_empty();
      // Identitas akun pengirim ikut agar notifikasi per akun berlaku
      // juga untuk balasan grup dari akun itu.
      let notify_sender = m.sender.clone();
      let notify_info = if prev_status != GroupReplyStatus::WaitingApproval
        && status == GroupReplyStatus::WaitingApproval
        && m.role == "assistant"
      {
        let body = m
          .pending_approval
          .as_ref()
          .map(|a| a.summary.chars().take(120).collect::<String>())
          .filter(|s| !s.trim().is_empty())
          .unwrap_or_else(|| {
            self.notification_text(
              "Perlu otorisasi/konfirmasi untuk lanjut",
              "Approval or additional information is required.",
            ).to_string()
          });
        let status = self.notification_text(" (menunggu konfirmasi)", " (approval required)");
        Some((format!("{group_name} · {}{status}", m.sender_name), body))
      } else if prev_status != GroupReplyStatus::Done
        && status == GroupReplyStatus::Done
        && m.role == "assistant"
        && has_content
      {
        let preview = Self::format_notification_preview(
          &m.content, !m.media.is_empty(), self.ui_english.load(Ordering::Relaxed),
        );
        Some((format!("{group_name} · {}", m.sender_name), preview))
      } else {
        None
      };
      let group_sync_msg = if persist && status == GroupReplyStatus::Done {
        Some(Self::sanitize_sync_message_for_event(m))
      } else {
        None
      };
      if persist {
        if let Err(error) = locked.persist_message(msg_id) {
          let message = &mut locked.store.group_chats[group_index].messages[message_index];
          message.status = GroupReplyStatus::Error;
          message.error = Some(error.clone());
          if let Some(task) = message.task.as_mut() {
            task.submission_unconfirmed |= status == GroupReplyStatus::Done;
          }
          locked.notice = Some(error);
          let snapshot = Self::snapshot_from_locked(&locked);
          drop(locked);
          self.emit_snapshot(app, &snapshot);
          return false;
        }
        if let Some(sync_msg) = group_sync_msg {
          self.mark_store_dirty();
          Self::spawn_self_hosted_event_push_with_media(
            app,
            &locked.store.settings.webdav,
            &self.self_hosted_rt,
            Some(locked.app_data_dir.clone()),
            "group_message_upsert",
            format!("{}:{}", group_id, sync_msg.id),
            crate::self_hosted_sync::SyncEventPayload::GroupMessageUpsert {
              group_id: group_id.to_string(),
              message: sync_msg,
            },
          );
        }
      }
      (
        Some(Self::snapshot_from_locked(&locked)),
        notify_info.map(|(title, body)| (title, body, notify_sender)),
        mirror_opt,
      )
    };

    if let Some(snap) = snap_opt {
      // Cermin IM di-spawn di luar lock; receiver di sini &self (bukan Arc),
      // jadi yang di-clone runtime kanal + konfigurasi yang sudah ditangkap.
      if let Some((mirror_text, mirror_configs, mirror_media, mirror_sender)) = mirror_opt {
        let runtime = Arc::clone(&self.im_channels);
        let mirror_group_id = group_id.to_string();
        tauri::async_runtime::spawn(async move {
          runtime
            .push_to_bound_group_channels(
              &mirror_configs,
              &mirror_group_id,
              &mirror_text,
              &mirror_media,
              mirror_sender.as_ref(),
            )
            .await;
        });
      }
      self.emit_snapshot(app, &snap);
      if let Some((title, body, sender)) = notify_info {
        self
          .notify_ai_reply(
            app,
            "group",
            title,
            body,
            sender.as_ref().map(|k| k.provider_id.as_str().to_string()),
            sender.as_ref().map(|k| k.uuid.clone()),
            Some(group_id.to_string()),
          )
          .await;
      }
      true
    } else {
      false
    }
  }

  pub(super) async fn update_group_message_state(
    &self,
    app: &AppHandle,
    group_id: &str,
    msg_id: &str,
    status: GroupReplyStatus,
    content_opt: Option<String>,
    error_opt: Option<Option<String>>,
    persist: bool,
  ) -> bool {
    let clear_ap = if matches!(status, GroupReplyStatus::Done | GroupReplyStatus::Error) {
      Some(None)
    } else {
      None
    };
    self
      .update_group_message_approval_state(
        app,
        group_id,
        msg_id,
        status,
        content_opt,
        error_opt,
        clear_ap,
        persist,
      )
      .await
  }

  #[cfg(desktop)]
  pub(super) async fn ensure_group_member_webview_ready(
    self: &Arc<Self>,
    app: &AppHandle,
    key: &AccountKey,
  ) -> Result<(tauri::Webview, u64), String> {
    let (account, pending_view) = {
      let locked = self.inner.lock().await;
      let account = Self::find_group_member_account_locked(&locked, key)
        .ok_or_else(|| "Akun tidak ada atau sudah dihapus".to_string())?;
      if account.auth_state == AuthState::LoggedOut {
        return Err("Akun belum login, login dulu".to_string());
      }
      let pending_view = locked.warm_pool.get(key).map(|entry| {
        (entry.view_instance_id, entry.readiness.subscribe())
      });
      (account.clone(), pending_view)
    };

    let (view_id, mut readiness) = match pending_view {
      Some(view) => view,
      None => self.prewarm_desktop_account_with_limit(app, account, true).await?
        .ok_or_else(|| "Halaman anggota gagal dibuka, cek status akun".to_string())?,
    };
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(50);
    loop {
      if readiness.borrow_and_update().clone()? {
        break;
      }
      tokio::time::timeout_at(deadline, readiness.changed()).await
        .map_err(|_| "Halaman anggota timeout, cek halaman akun".to_string())?
        .map_err(|_| "Halaman akun sudah ditutup".to_string())?;
    }

    let mut locked = self.inner.lock().await;
    if Self::find_group_member_account_locked(&locked, key)
      .is_some_and(|account| account.auth_state == AuthState::LoggedOut)
    {
      return Err("Akun belum login/sesi kedaluwarsa, login ulang di halaman aslinya".to_string());
    }
    let entry = locked.warm_pool.get_mut(key)
      .filter(|entry| entry.view_instance_id == view_id)
      .ok_or_else(|| "Halaman akun sudah ditutup".to_string())?;
    let webview = app.get_webview(&entry.webview_label)
      .ok_or_else(|| "Halaman akun sudah ditutup".to_string())?;
    entry.last_used_ms = now_ms();
    Ok((webview, view_id))
  }

  #[cfg(desktop)]
  pub(super) fn normalize_url_for_thread(url: &Url) -> String {
    let scheme = url.scheme().to_ascii_lowercase();
    let host = url.host_str().unwrap_or("").to_ascii_lowercase();
    let path = url.path().trim_end_matches('/');
    match url.query() {
      Some(q) if !q.is_empty() => format!("{scheme}://{host}{path}?{q}"),
      _ => format!("{scheme}://{host}{path}"),
    }
  }

  #[cfg(desktop)]
  pub(super) async fn wait_webview_settled(wv: &tauri::Webview, max_ticks: usize) {
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    for _ in 0..max_ticks {
      #[cfg(target_os = "macos")]
      let loading = platform::is_macos_webview_loading(wv).await;
      #[cfg(not(target_os = "macos"))]
      let loading = false;
      if !loading {
        if let Some(val) = Self::eval_json_callback(wv, "document.readyState === 'complete'").await {
          if val.as_bool() == Some(true) {
            return;
          }
        }
      }
      tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    }
  }

  #[cfg(desktop)]
  pub(super) async fn prepare_group_member_thread(
    &self,
    group_id: &str,
    member_key: &AccountKey,
    wv: &tauri::Webview,
  ) {
    let Ok(cur_url) = wv.url() else {
      return;
    };
    let (app_data_dir, spec_opt, bound_url) = {
      let locked = self.inner.lock().await;
      let spec = resolve_provider(&member_key.provider_id);
      let group_opt = locked.store.group_chats.iter().find(|g| g.id == group_id);
      let bound = group_opt
        .and_then(|g| g.thread_bindings.iter().find(|tb| &tb.member == member_key))
        .map(|tb| tb.thread_url.clone())
        .or_else(|| {
          if !member_key.provider_id.is_cue() {
            return None;
          }
          let aid = group_opt
            .and_then(|g| g.member_roles.iter().find(|mr| &mr.member == member_key))
            .and_then(|mr| mr.cue_agent_uid.as_deref())?;
          locked
            .store
            .accounts
            .iter()
            .find(|a| a.provider_id == member_key.provider_id && a.uuid == member_key.uuid)
            .and_then(|a| a.cue_agents.iter().find(|p| p.agent_uid == aid))
            .map(|p| format!("https://cue.im/chat/{}", p.session_uid))
        });
      (locked.app_data_dir.clone(), spec, bound)
    };
    let Some(spec) = spec_opt else {
      return;
    };
    let cur_host = cur_url.host_str().unwrap_or("");
    let adapter = site_adapters::resolve_adapter_for_host(&app_data_dir, cur_host);
    if adapter.thread_url_patterns.is_empty() {
      return;
    }

    if let Some(bound_str) = bound_url {
      if let Ok(target_url) = Url::parse(&bound_str) {
        if matches!(
          classify_top_level_url(&spec, &target_url, false),
          NavigationDecision::AllowHttps
        ) && Self::normalize_url_for_thread(&target_url)
          != Self::normalize_url_for_thread(&cur_url)
        {
          if wv.navigate(target_url).is_ok() {
            Self::wait_webview_settled(wv, 24).await;
          }
        }
      }
      return;
    }

    let cur_str = cur_url.as_str();
    let on_existing_thread = adapter
      .thread_url_patterns
      .iter()
      .any(|p| !p.is_empty() && cur_str.contains(p));
    if !on_existing_thread {
      return;
    }

    if !adapter.new_chat_selectors.is_empty() {
      let click_js = build_new_chat_click_js(&adapter);
      if Self::eval_json_callback(wv, &click_js)
        .await
        .and_then(|v| v.get("clicked").and_then(|b| b.as_bool()))
        .unwrap_or(false)
      {
        Self::wait_webview_settled(wv, 14).await;
        return;
      }
    }

    if let Some(new_url) = adapter
      .new_chat_url
      .as_deref()
      .and_then(|s| Url::parse(s).ok())
    {
      if matches!(
        classify_top_level_url(&spec, &new_url, false),
        NavigationDecision::AllowHttps
      ) && Self::normalize_url_for_thread(&new_url)
        != Self::normalize_url_for_thread(&cur_url)
      {
        if wv.navigate(new_url).is_ok() {
          Self::wait_webview_settled(wv, 20).await;
        }
      }
    }
  }

  pub(super) fn is_valid_group_thread_binding_url(member_key: &AccountKey, thread_url: &str) -> bool {
    if member_key.provider_id.is_muse()
      && crate::protocol_muse::parse_muse_session_id_from_thread_url(thread_url).is_some()
    {
      return true;
    }
    let Ok(parsed_url) = Url::parse(thread_url) else {
      return false;
    };
    resolve_provider(&member_key.provider_id).is_some_and(|spec| {
      matches!(
        classify_top_level_url(&spec, &parsed_url, false),
        NavigationDecision::AllowHttps
      )
    })
  }

  pub(super) async fn save_group_thread_url_binding(
    &self,
    app: &AppHandle,
    group_id: &str,
    member_key: &AccountKey,
    thread_url: String,
  ) {
    if !Self::is_valid_group_thread_binding_url(member_key, &thread_url) {
      return;
    }
    let snap_opt = {
      let mut locked = self.inner.lock().await;
      let Some(g) = locked
        .store
        .group_chats
        .iter_mut()
        .find(|g| g.id == group_id)
      else {
        return;
      };
      if let Some(existing) = g
        .thread_bindings
        .iter_mut()
        .find(|tb| &tb.member == member_key)
      {
        if existing.thread_url == thread_url {
          return;
        }
        existing.thread_url = thread_url;
        existing.updated_at_ms = now_ms();
      } else {
        g.thread_bindings.push(GroupThreadBinding {
          member: member_key.clone(),
          thread_url,
          updated_at_ms: now_ms(),
        });
      }
      locked.persist_or_notify(MessageWrites::Unchanged);
      Some(Self::snapshot_from_locked(&locked))
    };

    if let Some(snap) = snap_opt {
      self.emit_snapshot(app, &snap);
    }
  }

  #[cfg(desktop)]
  pub(super) async fn persist_group_thread_binding(
    &self,
    app: &AppHandle,
    group_id: &str,
    member_key: &AccountKey,
    _pre_send_norm: Option<&str>,
    wv: &tauri::Webview,
    adapter: &SiteAdapterConfig,
  ) {
    if adapter.thread_url_patterns.is_empty() {
      return;
    }
    let Ok(cur_url) = wv.url() else {
      return;
    };
    let cur_str = cur_url.as_str().to_string();
    let matches_pat = adapter
      .thread_url_patterns
      .iter()
      .any(|p| !p.is_empty() && cur_str.contains(p));
    if !matches_pat {
      return;
    }

    self
      .save_group_thread_url_binding(app, group_id, member_key, cur_str)
      .await;
  }

  pub(super) async fn resolve_member_transport_locked(
    locked: &InnerState,
    key: &AccountKey,
  ) -> Result<ResolvedMemberTransport, String> {
    if key.provider_id.is_external() {
      let ext = locked
        .store
        .external_agents
        .iter()
        .find(|e| e.account_key() == *key)
        .cloned()
        .ok_or_else(|| "Anggota API/CLI tidak ada atau sudah dihapus".to_string())?;
      return Ok(match ext.kind {
        ExternalAgentKind::OpenaiApi => ResolvedMemberTransport::OpenAiApi { agent: ext },
        ExternalAgentKind::LocalCli => ResolvedMemberTransport::LocalCli { agent: ext },
      });
    }
    Ok(ResolvedMemberTransport::WebView { key: key.clone() })
  }

  pub(super) fn format_safe_speaker_label(raw_speaker: &str, member: Option<&AccountKey>) -> String {
    let trimmed = raw_speaker.trim();
    if let Some((local, _)) = trimmed.split_once('@') {
      let clean_local = local.trim();
      if !clean_local.is_empty() {
        return clean_local.to_string();
      }
    } else if !trimmed.is_empty() {
      return trimmed.to_string();
    }
    member
      .and_then(|mk| resolve_provider(&mk.provider_id).map(|s| s.info.short_name))
      .unwrap_or_else(|| "Anggota".to_string())
  }

  #[cfg(test)]
  pub(super) fn sanitize_history_assistant_text(raw: &str) -> Option<String> {
    Self::sanitize_history_assistant_text_with_limit(raw, 240)
  }

  pub(super) fn sanitize_history_assistant_text_with_limit(raw: &str, max_chars: usize) -> Option<String> {
    let mut s = raw.trim();
    if s.is_empty() {
      return None;
    }
    for prefix in [
      "Saya tidak berkolaborasi dengan asisten akun lain，但",
      "Saya tidak berkolaborasi dengan asisten akun lain,",
      "Saya tidak berkolaborasi dengan asisten akun lain。",
      "Saya tidak bisa bicara atas nama akun lain di grup，不过",
      "Saya tidak bisa bicara atas nama akun lain di grup，",
      "Saya tidak bisa bicara atas nama akun lain di grup。",
    ] {
      if let Some(rest) = s.strip_prefix(prefix) {
        s = rest.trim();
      }
    }
    if s.is_empty() {
      return None;
    }
    if s.contains("不能当别的应用里的Grup指挥官") || s.contains("Grup指挥官或背后的模型") {
      return None;
    }
    if s.contains("2项预定任务") && s.contains("查看所有预定任务") {
      return None;
    }
    let lines: Vec<&str> = s.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    if lines.is_empty() {
      return None;
    }
    if lines.len() <= 3 && s.chars().count() <= 80 {
      let all_transient = lines.iter().all(|l| {
        matches!(
          *l,
          "Muse"
            | "Hark"
            | "空闲中"
            | "已连接"
            | "连接中"
            | "正在连接"
            | "仍在发送中"
            | "发送中"
            | "努力工作中"
            | "工作中"
            | "努力思考中"
            | "正在思考"
            | "思考中"
            | "正在搜索"
            | "正在搜索网页"
            | "正在联网搜索"
            | "搜索中"
            | "检索中"
            | "正在检索"
            | "加载中"
            | "待命中"
            | "Researching channels"
        ) || l.starts_with("Searching for ")
          || l.starts_with("Researching ")
      });
      if all_transient {
        return None;
      }
    }
    Some(s.chars().take(max_chars).collect())
  }

  #[allow(clippy::too_many_arguments)]
  pub(super) fn sanitize_shared_context_for_prompt(raw: &str) -> String {
    let mut out_lines: Vec<String> = Vec::new();
    let mut idx = 0usize;
    for line in raw.trim().lines() {
      let t = line.trim();
      if let Some(inner) = t
        .strip_prefix("[本轮结论汇总")
        .and_then(|s| s.strip_suffix(']'))
      {
        idx = 0;
        let topic = inner.trim_start_matches([' ', '·']).trim();
        out_lines.push(if topic.is_empty() {
          "已有结论".to_string()
        } else {
          format!("Kesimpulan yang ada (topik: {topic})")
        });
        continue;
      }
      if let Some(rest) = t.strip_prefix("- ") {
        if let Some(pos) = rest.find(": ") {
          if rest[..pos].contains('@') {
            idx += 1;
            out_lines.push(format!("- Pendapat {idx}: {}", &rest[pos + 2..]));
            continue;
          }
        }
      }
      out_lines.push(line.to_string());
    }
    out_lines.join("\n").chars().take(3000).collect()
  }

  #[cfg_attr(not(desktop), allow(dead_code))]
  pub(super) fn clean_extracted_reply_text(raw: &str) -> String {
    const SPEAKERS: [&str; 6] = ["Gemini", "ChatGPT", "Claude", "DeepSeek", "Grok", "Kimi"];
    const VERBS: [&str; 3] = ["说", "said", "says"];

    let mut s = raw.trim();
    loop {
      let mut stripped = None;
      'outer: for sp in SPEAKERS {
        if let Some(after_sp) = Self::starts_with_ignore_case(s, sp).map(|len| &s[len..]) {
          let after_sp_ws = after_sp.trim_start_matches([' ', '\t']);
          for verb in VERBS {
            if let Some(v_len) = Self::starts_with_ignore_case(after_sp_ws, verb) {
              let tail = &after_sp_ws[v_len..];
              let tail_ws = tail.trim_start_matches([' ', '\t']);
              if tail_ws.is_empty() {
                return String::new();
              }
              if let Some(after_colon) = tail_ws
                .strip_prefix(':')
                .or_else(|| tail_ws.strip_prefix('：'))
              {
                stripped = Some(after_colon.trim_start());
                break 'outer;
              }
              if tail_ws.starts_with('\n') || tail_ws.starts_with('\r') {
                stripped = Some(tail_ws.trim_start());
                break 'outer;
              }
            }
          }
        }
      }
      match stripped {
        Some(next) => s = next,
        None => break,
      }
    }
    s.trim().to_string()
  }

  #[cfg_attr(not(desktop), allow(dead_code))]
  pub(super) fn adapt_question_for_hark(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    for (pat, rep) in [
      ("群里的各位", "你"),
      ("群里各位", "你"),
      ("群里大家", "你"),
      ("各位好", "你好"),
      ("大家好", "你好"),
      ("请各位", "请你"),
      ("请大家", "请你"),
      ("各位成员", "你"),
      ("各位助手", "你"),
      ("你们分别", "请你"),
      ("你们各自", "请你"),
      ("你们几个", "你"),
      ("你们", "你"),
    ] {
      s = s.replace(pat, rep);
    }

    for action in [
      "觉得", "怎么", "看看", "看下", "看", "帮忙", "帮我", "帮", "来", "说说", "说下", "说",
      "回答", "回复", "回", "能否", "能", "可以", "一起", "各自", "都", "有", "给",
    ] {
      s = s.replace(&format!("各位{action}"), &format!("你{action}"));
      s = s.replace(&format!("大家{action}"), &format!("你{action}"));
    }

    for prefix in [
      "各位，",
      "各位,",
      "各位：",
      "各位:",
      "各位、",
      "各位 ",
      "大家，",
      "大家,",
      "大家：",
      "大家:",
      "大家、",
      "大家 ",
    ] {
      if let Some(rest) = s.strip_prefix(prefix) {
        let rest_trim = rest.trim();
        if !rest_trim.is_empty() {
          s = rest_trim.to_string();
          break;
        }
      }
    }

    let cleaned = s.trim().to_string();
    if cleaned.is_empty() {
      raw.trim().to_string()
    } else {
      cleaned
    }
  }

  pub(super) fn sanitize_shared_context_for_hark(raw: &str) -> String {
    let base = Self::sanitize_shared_context_for_prompt(raw);
    let mut out_lines: Vec<String> = Vec::new();
    for line in base.lines() {
      let t = line.trim();
      if t == "已有结论" {
        out_lines.push("Poin latar:".to_string());
        continue;
      }
      if let Some(inner) = t
        .strip_prefix("已有结论（议题：")
        .and_then(|s| s.strip_suffix('）'))
      {
        out_lines.push(format!("Poin latar ({inner}):"));
        continue;
      }
      if let Some(rest) = t.strip_prefix("- 观点") {
        if let Some(pos) = rest.find(": ") {
          if rest[..pos].chars().all(|c| c.is_ascii_digit()) {
            out_lines.push(format!("- {}", &rest[pos + 2..]));
            continue;
          }
        }
      }
      out_lines.push(line.to_string());
    }
    out_lines.join("\n").chars().take(3000).collect()
  }

  pub(super) async fn record_group_context_delivery(
    &self,
    group_id: &str,
    member_key: &AccountKey,
    msg_id: &str,
    view_instance_id: u64,
    fingerprint: u64,
    context_ids: Vec<String>,
  ) {
    let mut locked = self.inner.lock().await;
    let Some(group) = locked.store.group_chats.iter().find(|g| g.id == group_id) else {
      return;
    };
    if !group.messages.iter().any(|message| message.id == msg_id) {
      return;
    }
    let retained_ids: HashSet<String> = group.messages.iter().map(|message| message.id.clone()).collect();
    let key = (group_id.to_string(), member_key.clone());
    let previous_sync = locked.group_context_synced.insert(key.clone(), (view_instance_id, fingerprint));
    let delivered = locked.group_member_context_ids.entry(key).or_default();
    if previous_sync.is_none_or(|(previous_view_id, _)| previous_view_id != view_instance_id) {
      delivered.clear();
    }
    delivered.extend(context_ids);
    delivered.retain(|id| retained_ids.contains(id));
  }

  pub(super) async fn build_turn_prompt_for_member(
    &self,
    group_id: &str,
    member_key: &AccountKey,
    view_instance_id: u64,
    msg_id: &str,
    user_msg_id: &str,
    raw_user_content: &str,
    stage_instruction: Option<&str>,
    hop_depth: u8,
  ) -> Option<(String, String, String, u64, Vec<String>)> {
    let locked = self.inner.lock().await;
    let group = locked.store.group_chats.iter().find(|g| g.id == group_id)?;

    let fingerprint = Self::compute_group_knowledge_fingerprint(group, member_key);
    let synced_key = (group_id.to_string(), member_key.clone());
    let context_sync = locked.group_context_synced.get(&synced_key)
      .filter(|(synced_view_id, _)| *synced_view_id == view_instance_id);
    let needs_full_sync = member_key.provider_id.is_external()
      || context_sync.is_none_or(|(_, synced_fingerprint)| *synced_fingerprint != fingerprint);

    let member_pairs: Vec<(AccountKey, String)> = group
      .members
      .iter()
      .filter_map(|m| Self::resolve_member_alias_locked(&locked, m).map(|a| (m.clone(), a)))
      .collect();

    let is_hark = member_key.provider_id.is_hark();
    let stripped_question = Self::strip_routing_mentions(raw_user_content, &member_pairs);
    let clean_question = {
      #[cfg_attr(not(desktop), allow(unused_mut))]
      let mut q = if is_hark {
        Self::adapt_question_for_hark(&stripped_question)
      } else {
        stripped_question
      };
      #[cfg(desktop)]
      if let Some(note) = group
        .messages
        .iter()
        .find(|m| m.id == user_msg_id)
        .and_then(|m| {
          Self::format_cached_attachment_paths(
            &locked.app_data_dir,
            &m.media,
            locked.store.settings.computer_use.enabled,
          )
        })
      {
        q = if q.trim().is_empty() {
          note
        } else {
          format!("{q}\n\n{note}")
        };
      }
      q
    };

    let member_role_rec = group.member_roles.iter().find(|r| &r.member == member_key);
    let my_role = member_role_rec
      .map(|r| r.role.trim())
      .filter(|r| !r.is_empty());
    let cue_agent_role_prompt = if member_key.provider_id.is_cue() {
      cue_role_uid_from_key(member_key)
        .or_else(|| member_role_rec.and_then(|r| r.cue_agent_uid.as_deref()))
        .and_then(|aid| {
          Self::find_group_member_account_locked(&locked, member_key)
            .and_then(|a| a.cue_agents.iter().find(|p| p.agent_uid == aid))
        })
        .and_then(|p| p.role_prompt.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
    } else {
      None
    };

    let enabled_skills: Vec<&GroupSharedSkill> =
      group.shared_skills.iter().filter(|s| s.enabled && (s.approved_by_owner || s.source.trim().is_empty())).collect();
    let has_shared_ctx = !group.shared_context.trim().is_empty();
    let stage_clean = stage_instruction.map(str::trim).filter(|s| !s.is_empty());

    let format_skill_lines = |max_chars: usize| -> Vec<String> {
      let mut skill_lines = Vec::new();
      let mut total_chars = 0usize;
      for sk in &enabled_skills {
        let line = format!("- 《{}》：{}", sk.name.trim(), sk.content.trim());
        let count = line.chars().count();
        if total_chars + count > max_chars && !skill_lines.is_empty() {
          break;
        }
        total_chars += count;
        skill_lines.push(line);
      }
      skill_lines
    };

    // Bergiliran hanya tugas A2aRelay sungguhan (rapat/template);
    // workflow_mode tersimpan lama tidak mengubah tugas Reply bebas/
    // terarah menjadi bergiliran.
    let current_message = group.messages.iter().find(|m| m.id == msg_id);
    let is_a2a_task = current_message
      .and_then(|m| m.task.as_ref())
      .is_some_and(|t| t.kind == GroupTaskKind::A2aRelay);
    let is_free_event_task = current_message.is_some_and(|m| {
      matches!(m.kind, GroupMessageKind::Free | GroupMessageKind::Directed)
        && m.task
          .as_ref()
          .is_some_and(|t| t.kind == GroupTaskKind::Reply)
        && !Self::is_group_review_stage(m.stage_label.as_deref())
    });
    let current_topic_id = current_message.and_then(|m| m.topic_id.clone());
    let trigger_id = current_message.and_then(|m| m.reply_to_id.clone());
    let filter_thread = is_free_event_task
      || current_message.is_some_and(|m| m.kind == GroupMessageKind::Meeting);
    let in_current_thread = |message: &GroupChatMessage| {
      !filter_thread
        || Self::group_message_in_thread(message, current_topic_id.as_deref())
    };
    let is_webview_parallel = !member_key.provider_id.is_external()
      && !is_a2a_task
      && !is_free_event_task
      && group.workflow_mode == GroupWorkflowMode::Parallel
      && stage_clean.is_none();
    let note_section = if locked.store.settings.ai_note_access_enabled {
      Some(note_agent::build_note_index_prompt(&locked.store.notes))
    } else {
      None
    };
    let desktop_section = if !member_key.provider_id.is_external() {
      Self::build_context_desktop_prompt(&locked)
    } else {
      None
    };

    // Bebas/terarah tidak beku di posisi placeholder: pesan pengguna
    // terbaru di utas yang sama yang masuk saat antre ikut konteks.
    // Jalur lain tetap memakai cutoff placeholder seperti sebelumnya.
    let mut cutoff = if is_free_event_task {
      group.messages.len()
    } else {
      group
        .messages
        .iter()
        .position(|m| m.id == msg_id)
        .unwrap_or(group.messages.len())
    };
    if !is_a2a_task && group.workflow_mode == GroupWorkflowMode::Review && stage_clean.is_some() {
      if let Some(user_pos) = group.messages.iter().position(|m| m.id == user_msg_id) {
        cutoff = cutoff.min(user_pos);
      }
    }

    let user_msg_opt = group.messages.iter().find(|m| m.id == user_msg_id);
    let trigger_msg_opt = trigger_id
      .as_deref()
      .and_then(|tid| group.messages.iter().find(|m| m.id == tid));
    let is_ai_event_trigger = is_free_event_task
      && trigger_id.as_deref() != Some(user_msg_id)
      && trigger_msg_opt.is_some_and(|m| m.role == "assistant");
    // Kejadian AI: teks pemicu adalah pertanyaan saat ini itu sendiri,
    // jadi tidak diduplikasi sebagai kutipan. Reply pengguna ke pesan
    // AI tetap mengutip pesan itu utuh.
    let quoted_id: Option<&str> = if is_ai_event_trigger {
      trigger_msg_opt
        .filter(|m| m.content.trim() != raw_user_content.trim())
        .map(|m| m.id.as_str())
    } else {
      user_msg_opt.and_then(|um| um.reply_to_id.as_deref())
    };
    let quoted_msg_opt = quoted_id
      .and_then(|rid| group.messages[..cutoff].iter().find(|m| m.id == rid));
    let quoted_block = quoted_msg_opt.and_then(|qm| {
      let text = if qm.role == "user" {
        let stripped = Self::strip_routing_mentions(&qm.content, &member_pairs);
        let trimmed = stripped.trim();
        if trimmed.is_empty() {
          None
        } else {
          Some(trimmed.to_string())
        }
      } else {
        Self::sanitize_history_assistant_text_with_limit(&qm.content, 60000)
      }?;
      let speaker = if qm.role == "user" {
        "Pengguna".to_string()
      } else {
        let raw_speaker = qm
          .sender
          .as_ref()
          .and_then(|sk| Self::resolve_member_alias_locked(&locked, sk))
          .unwrap_or_else(|| qm.sender_name.clone());
        Self::format_safe_speaker_label(&raw_speaker, qm.sender.as_ref())
      };
      Some(if is_hark {
        format!("Kutipan ({speaker}):\n{text}")
      } else {
        format!("[Pesan yang dikutip ({speaker})]\n{text}")
      })
    });

    let mut mentioned_blocks: Vec<String> = Vec::new();
    let mut mentioned_msg_ids: HashSet<String> = HashSet::new();
    if quoted_block.is_none() && group.cross_member_context && stage_clean.is_none() {
      let q_lower = clean_question.to_lowercase();
      let mut candidates: Vec<(&AccountKey, String)> = member_pairs
        .iter()
        .filter(|(mk, alias)| {
          base_account_key(mk) != base_account_key(member_key) && alias.trim().chars().count() >= 2
        })
        .map(|(mk, alias)| (mk, Self::format_safe_speaker_label(alias, Some(mk))))
        .collect();
      candidates.sort_by(|a, b| b.1.chars().count().cmp(&a.1.chars().count()));
      let mut seen_speakers: HashSet<AccountKey> = HashSet::new();
      for (mk, safe_alias) in candidates {
        if mentioned_blocks.len() >= 2 {
          break;
        }
        let base_mk = base_account_key(mk);
        if seen_speakers.contains(&base_mk) {
          continue;
        }
        let raw_alias_lower = member_pairs
          .iter()
          .find(|(k, _)| k == mk)
          .map(|(_, a)| a.trim().to_lowercase())
          .unwrap_or_default();
        let hit = q_lower.contains(&safe_alias.to_lowercase())
          || (!raw_alias_lower.is_empty() && raw_alias_lower.chars().count() >= 2 && q_lower.contains(&raw_alias_lower));
        if !hit {
          continue;
        }
        if let Some(latest) = group.messages[..cutoff]
          .iter()
          .rev()
          .find(|m| {
            m.role == "assistant"
              && m.id != msg_id
              && in_current_thread(m)
              && m.status == GroupReplyStatus::Done
              && m.sender.as_ref().is_some_and(|s| s == mk)
              && !m.content.trim().is_empty()
          })
        {
          if let Some(full_text) = Self::sanitize_history_assistant_text_with_limit(&latest.content, 60000) {
            seen_speakers.insert(base_mk);
            mentioned_msg_ids.insert(latest.id.clone());
            mentioned_blocks.push(if is_hark {
              format!("Balasan terbaru {safe_alias}:\n{full_text}")
            } else {
              format!("[Balasan terbaru {safe_alias} yang disebut]\n{full_text}")
            });
          }
        }
      }
    }

    let delivered = context_sync.and_then(|_| locked.group_member_context_ids.get(&synced_key));
    let was_delivered = |message: &GroupChatMessage| {
      !member_key.provider_id.is_external() && delivered.is_some_and(|ids| ids.contains(&message.id))
    };
    let mut context_ids = mentioned_msg_ids.iter().cloned().collect::<Vec<_>>();
    if quoted_block.is_some() {
      context_ids.extend(quoted_msg_opt.map(|message| message.id.clone()));
    }

    let my_work_note = group
      .member_roles
      .iter()
      .find(|mr| mr.member == *member_key)
      .map(|mr| mr.work_note.trim())
      .filter(|s| !s.is_empty());

    if is_webview_parallel {
      let mut sys_sections: Vec<String> = Vec::new();
      if needs_full_sync {
        if group.cross_member_context && group.members.len() > 1 {
          let mut seen_peers: HashSet<AccountKey> = HashSet::new();
          let mut peer_labels: Vec<String> = Vec::new();
          let target_base = base_account_key(member_key);
          for (mk, raw_alias) in &member_pairs {
            let bm = base_account_key(mk);
            if bm == target_base || !seen_peers.insert(bm) {
              continue;
            }
            peer_labels.push(Self::format_safe_speaker_label(raw_alias, Some(mk)));
            if peer_labels.len() >= 6 {
              break;
            }
          }
          if !peer_labels.is_empty() {
            let topic = group.name.trim();
            let peers_joined = peer_labels.join("、");
            if is_hark {
              sys_sections.push(format!(
                "Ini diskusi banyak pihak topik “{topic}” (peserta lain: {peers_joined}), beri pendapat mandirimu langsung."
              ));
            } else {
              sys_sections.push(format!(
                "[Latar diskusi] Topik: {topic}; peserta lain: {peers_joined} (balasan peserta lain berikutnya disertakan sebagai konteks utuh)."
              ));
            }
          }
        }
        if let Some(role) = my_role {
          sys_sections.push(format!("Fokus menjawab dari sudut pandang “{role}”."));
        }
        if let Some(wn) = my_work_note {
          sys_sections.push(format!("[Catatan kerja pribadi]\n{wn}"));
        }
        if let Some(ref cue_rp) = cue_agent_role_prompt {
          sys_sections.push(format!("[Pengaturan peran]\n{cue_rp}"));
        }
        if has_shared_ctx {
          let ctx_snip = if is_hark {
            Self::sanitize_shared_context_for_hark(&group.shared_context)
          } else {
            Self::sanitize_shared_context_for_prompt(&group.shared_context)
          };
          sys_sections.push(format!("Bahan latar:\n{ctx_snip}"));
        }
        if !enabled_skills.is_empty() {
          let skill_lines = format_skill_lines(4000);
          if !skill_lines.is_empty() {
            sys_sections.push(format!("Syarat jawaban:\n{}", skill_lines.join("\n")));
          }
        }
      }
      if let Some(ref ns) = note_section {
        sys_sections.push(ns.clone());
      }
      if let Some(ref ds) = desktop_section {
        sys_sections.push(ds.clone());
      }

      let mut user_sections: Vec<String> = Vec::new();
      if let Some(ref qb) = quoted_block {
        user_sections.push(qb.clone());
      } else if group.cross_member_context {
        for mb in &mentioned_blocks {
          user_sections.push(mb.clone());
        }
        let delta_lines = group.messages[..cutoff]
          .iter()
          .rev()
          .filter(|m| {
            m.id != user_msg_id
              && m.id != msg_id
              && in_current_thread(m)
              && !mentioned_msg_ids.contains(&m.id)
              && !was_delivered(m)
              && m.role == "assistant"
              && m.status == GroupReplyStatus::Done
              && !m.content.trim().is_empty()
              && m.sender.as_ref().is_some_and(|s| s != member_key)
          })
          .filter_map(|m| {
            let snip = Self::sanitize_history_assistant_text_with_limit(&m.content, 60000)?;
            let raw_speaker = m
              .sender
              .as_ref()
              .and_then(|sk| Self::resolve_member_alias_locked(&locked, sk))
              .unwrap_or_else(|| m.sender_name.clone());
            let label = Self::format_safe_speaker_label(&raw_speaker, m.sender.as_ref());
            Some((&m.id, format!("- {label}: {snip}")))
          })
          .take(12)
          .collect::<Vec<_>>()
          .into_iter()
          .rev()
          .map(|(id, line)| {
            context_ids.push(id.clone());
            line
          })
          .collect::<Vec<_>>();
        if !delta_lines.is_empty() {
          let header = if is_hark {
            "Balasan terbaru anggota lain:"
          } else {
            "[Balasan terbaru anggota lain]"
          };
          user_sections.push(format!("{header}\n{}", delta_lines.join("\n")));
        }
      }

      if sys_sections.is_empty() && user_sections.is_empty() {
        return Some(Self::with_group_brevity_rule(
          String::new(),
          clean_question.clone(),
          clean_question,
          fingerprint,
          context_ids,
        ));
      }

      user_sections.push(format!("Pertanyaan:\n{clean_question}"));
      let system_section = sys_sections.join("\n\n");
      let user_section = user_sections.join("\n\n");
      let full_prompt = if system_section.is_empty() {
        user_section.clone()
      } else {
        format!("{system_section}\n\n{user_section}")
      };
      return Some(Self::with_group_brevity_rule(
        system_section,
        user_section,
        full_prompt,
        fingerprint,
        context_ids,
      ));
    }

    // Bebas/terarah: kutipan utuh plus riwayat utas yang sama maks 12,
    // termasuk pesan pengguna terbaru yang masuk saat placeholder antre.
    // Kejadian AI juga menyertakan pesan pengguna asal sebagai konteks;
    // pemicu AI itu sendiri adalah pertanyaan saat ini, bukan riwayat.
    let include_general_history = (is_free_event_task || quoted_block.is_none())
      && (group.cross_member_context || stage_clean.is_some() || is_free_event_task);
    let history_lines = if include_general_history {
      group.messages[..cutoff]
        .iter()
        .rev()
        .filter(|m| {
          (is_ai_event_trigger || m.id != user_msg_id)
            && m.id != msg_id
            && in_current_thread(m)
            && quoted_id != Some(m.id.as_str())
            && !(is_ai_event_trigger && trigger_id.as_deref() == Some(m.id.as_str()))
            && !mentioned_msg_ids.contains(&m.id)
            && (stage_clean.is_some() || is_free_event_task || !was_delivered(m))
            // Catatan sistem (mis. peringatan batas lampiran) untuk
            // pengguna, bukan konteks percakapan anggota.
            && m.role != "system"
            && m.status == GroupReplyStatus::Done
            && !m.content.trim().is_empty()
        })
        .filter_map(|m| {
          if m.role == "user" {
            let q = Self::strip_routing_mentions(&m.content, &member_pairs);
            let snip: String = q.trim().to_string();
            if snip.is_empty() {
              None
            } else {
              Some((&m.id, format!("- Pertanyaan: {snip}")))
            }
          } else {
            let snip = Self::sanitize_history_assistant_text_with_limit(&m.content, 60000)?;
            let raw_speaker = m
              .sender
              .as_ref()
              .and_then(|sk| Self::resolve_member_alias_locked(&locked, sk))
              .unwrap_or_else(|| m.sender_name.clone());
            let label = Self::format_safe_speaker_label(&raw_speaker, m.sender.as_ref());
            Some((&m.id, format!("- {label}: {snip}")))
          }
        })
        .take(12)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
    } else {
      Vec::new()
    };

    let current_msg_task = group
      .messages
      .iter()
      .find(|m| m.id == msg_id)
      .and_then(|m| m.task.as_ref());
    let task_card_id_opt = current_msg_task.and_then(|t| t.task_card_id.as_deref());
    let linked_card = group.task_cards.iter().find(|c| {
      task_card_id_opt.is_some_and(|cid| c.id == cid)
        || c.root_user_msg_id.as_deref() == Some(user_msg_id)
    });
    let has_template_card = linked_card.is_some_and(|c| c.template_id.is_some());
    let tpl_min_hops = linked_card
      .and_then(|c| c.template_id.as_deref())
      .and_then(|tid| group.relay_templates.iter().find(|t| t.id == tid))
      .map(|tpl| (tpl.steps.len().saturating_sub(1)) as u8)
      .unwrap_or(0);
    let effective_max_hops = group
      .max_relay_hops
      .clamp(1, MAX_GROUP_RELAY_HOPS)
      .max(tpl_min_hops)
      .min(MAX_GROUP_RELAY_HOPS);
    // Tanpa template, rapat bergiliran tidak dibatasi max_relay_hops
    // maupun jumlah anggota. Template relay tetap dibatasi langkahnya
    // sendiri. Tugas Reply bebas/terarah tidak pernah aktif bergiliran,
    // apa pun workflow_mode tersimpan lama.
    let is_a2a_active = is_a2a_task
      && (!has_template_card || hop_depth < effective_max_hops);
    let is_commander_stage = !is_a2a_task
      && group.workflow_mode == GroupWorkflowMode::Commander
      && stage_clean.is_some();

    let mut sys_sections: Vec<String> = Vec::new();
    if needs_full_sync {
      if let Some(role) = my_role {
        if is_commander_stage && is_hark {
          sys_sections.push(format!("Fokus memproses dari sudut pandang “{role}”."));
        } else {
          sys_sections.push(format!(
            "[Sudut pandang jawaban]\nFokus analisis dan jawaban dari sudut pandang “{role}”."
          ));
        }
      }
      if let Some(wn) = my_work_note {
        sys_sections.push(format!("[Catatan kerja pribadi]\n{wn}"));
      }
      if let Some(ref cue_rp) = cue_agent_role_prompt {
        sys_sections.push(format!("[Pengaturan peran]\n{cue_rp}"));
      }
      if has_shared_ctx {
        let ctx_snip = if is_hark {
          Self::sanitize_shared_context_for_hark(&group.shared_context)
        } else {
          Self::sanitize_shared_context_for_prompt(&group.shared_context)
        };
        if is_commander_stage && is_hark {
          sys_sections.push(format!("Bahan latar:\n{ctx_snip}"));
        } else {
          sys_sections.push(format!("[Bahan latar]\n{ctx_snip}"));
        }
      }
      if !enabled_skills.is_empty() {
        let skill_lines = format_skill_lines(4000);
        if !skill_lines.is_empty() {
          if is_commander_stage && is_hark {
            sys_sections.push(format!("Syarat keluaran:\n{}", skill_lines.join("\n")));
          } else {
            sys_sections.push(format!("[Aturan keluaran]\n{}", skill_lines.join("\n")));
          }
        }
      }
    } else if has_shared_ctx || !enabled_skills.is_empty() || my_role.is_some() || my_work_note.is_some() {
      sys_sections.push("(Tetap ikuti bahan latar dan aturan keluaran sesi ini)".to_string());
    }

    if !is_commander_stage {
      if let Some(stage_inst) = stage_clean {
        // Aturan kejadian bebas ditambahkan sekali di bagian pengguna
        // beserta daftar @anggota; jangan duplikasi dari instruksi tugas.
        if !(is_free_event_task && stage_inst == Self::GROUP_FREE_EVENT_INSTRUCTION) {
          sys_sections.push(format!("[Syarat tahap]\n{stage_inst}"));
        }
      }
    }
    let include_note_section = !is_commander_stage || !(is_hark || hop_depth == 0);
    if include_note_section {
      if let Some(ns) = note_section {
        sys_sections.push(ns);
      }
      if let Some(ds) = desktop_section {
        sys_sections.push(ds);
      }
    }

    let mut user_sections: Vec<String> = Vec::new();
    if let Some(ref qb) = quoted_block {
      user_sections.push(qb.clone());
    }
    for mb in &mentioned_blocks {
      user_sections.push(mb.clone());
    }
    if !history_lines.is_empty() && (!is_commander_stage || hop_depth == 0) {
      let history = history_lines
        .into_iter()
        .map(|(id, line)| {
          context_ids.push(id.clone());
          line
        })
        .collect::<Vec<_>>()
        .join("\n");
      if is_hark {
        user_sections.push(format!("Konteks utuh diskusi sebelumnya:\n{history}"));
      } else {
        user_sections.push(format!("[Konteks utuh pesan sebelumnya]\n{history}"));
      }
    }

    if is_a2a_active {
      let other_names = group
        .members
        .iter()
        .filter(|m| *m != member_key)
        .filter_map(|m| {
          Self::resolve_member_alias_locked(&locked, m).map(|a| {
            format!(
              "@「{}」",
              Self::format_disambiguated_member_mention_token(m, &a, &member_pairs)
            )
          })
        })
        .collect::<Vec<_>>()
        .join("、");
      if !other_names.is_empty() {
        if !has_template_card {
          // Interaksi bergiliran tanpa batas: giliran lanjut otomatis
          // mengelilingi anggota, @ hanya menentukan satu penjawab
          // berikutnya, dan penanda selesai hanya untuk pembahasan
          // yang benar-benar sepakat/selesai tanpa tambahan.
          let instruction = format!(
            "Ini ruang saling chat bergiliran tanpa batas giliran dan sekarang giliranmu menjawab. Baca pesan pengguna dan jawaban sebelumnya, lalu tanggapi, lengkapi, atau koreksi bila perlu; jangan sekadar mengulang. Sesudah kamu selesai, giliran lanjut otomatis mengelilingi anggota lain satu per satu dan dapat kembali lagi kepadamu pada putaran berikutnya, jadi tidak perlu memanggil anggota lain. Bila memang ingin anggota tertentu yang menjawab berikutnya, sebut satu saja di akhir jawaban dengan @「Nama」 persis seperti pilihan berikut: {other_names}. Pembahasan hanya berakhir bila benar-benar sudah sepakat/selesai dan tidak ada tambahan lagi: hanya dalam keadaan itu, tulis penanda {} sebagai baris paling akhir jawabanmu. Jangan tulis penanda itu bila masih ada perbedaan pendapat, pertanyaan terbuka, atau hal yang perlu ditambahkan/diperiksa. Jawab dalam bahasa Indonesia kecuali pengguna meminta bahasa lain. Bila ada berkas, tangkapan layar, atau tautan hasil, tulis di baris tersendiri dengan format `交付物: jalur atau tautan`.",
            Self::DISCUSSION_DONE_MARKER
          );
          user_sections.push(format!("[Giliran ruang saling chat]\n{instruction}"));
        } else {
          let instruction = format!(
            "Bila perlu meneruskan/mengembalikan ke anggota lain, tulis penanda @ lengkap di akhir jawaban (pilihan: {other_names}); bila ada berkas/tangkapan layar/tautan hasil, tulis baris `Hasil: jalur atau tautan`. Bila hanya konfirmasi/menunggu tanpa hasil baru, jangan @ siapa pun."
          );
          user_sections.push(if is_hark { instruction } else { format!("[Penanda giliran]\n{instruction}") });
        }
      }
    }

    if is_free_event_task {
      let other_names = group
        .members
        .iter()
        .filter(|m| *m != member_key)
        .filter_map(|m| {
          Self::resolve_member_alias_locked(&locked, m).map(|a| {
            format!(
              "@「{}」",
              Self::format_disambiguated_member_mention_token(m, &a, &member_pairs)
            )
          })
        })
        .collect::<Vec<_>>()
        .join("、");
      let mut instruction = Self::GROUP_FREE_EVENT_INSTRUCTION.to_string();
      if !other_names.is_empty() {
        instruction.push_str(&format!(
          " Anggota yang bisa disebut persis dengan format itu: {other_names}. @all membangunkan semua anggota lain, jadi pakai hanya bila memang perlu semua."
        ));
      }
      instruction.push_str(
        " Jawab dalam bahasa Indonesia kecuali pengguna meminta bahasa lain.",
      );
      user_sections.push(if is_hark {
        instruction
      } else {
        format!("[Aturan kejadian grup bebas]\n{instruction}")
      });
    }

    if is_commander_stage {
      if let Some(stage_inst) = stage_clean {
        user_sections.push(stage_inst.to_string());
      }
    } else {
      if sys_sections.is_empty() && user_sections.is_empty() {
        return Some(Self::with_group_brevity_rule(
          String::new(),
          clean_question.clone(),
          clean_question,
          fingerprint,
          context_ids,
        ));
      }

      {
        let mut board: Vec<String> = Vec::new();
        if !group.agenda.trim().is_empty() { board.push(format!("Agenda: {}", group.agenda.trim())); }
        for d in &group.decisions { board.push(format!("Keputusan [{}]: {} {}", d.status, d.title, d.detail)); }
        for c in group.task_cards.iter().filter(|c| c.pinned) {
          board.push(format!("Tugas terpin: {} — penanggung jawab {}, peninjau {}, selesai bila {}", c.title, c.current_owner_name, c.reviewer_name, c.definition_of_done));
        }
        for f in group.shared_files.iter().filter(|f| f.permission != "owner") {
          board.push(format!("Berkas bersama: {} v{} ({})", f.name, f.version, f.url));
        }
        for m in group.group_memory.iter().filter(|m| m.permission != "owner") {
          board.push(format!("Memori grup: {} — {}", m.title, m.content));
        }
        if !board.is_empty() {
          user_sections.push(format!("[Papan grup terpin]\n{}", board.join("\n")));
        }
      }
      if is_ai_event_trigger {
        user_sections.push(format!(
          "[Pesan anggota yang menyebutmu]\n{}\n(Tanggapi pesan itu langsung, jangan ulangi judul di atas)",
          clean_question
        ));
      } else {
        user_sections.push(format!(
          "[Pertanyaan saat ini]\n{}\n(Jawab langsung pertanyaan saat ini, jangan ulangi judul di atas)",
          clean_question
        ));
      }
    }

      let system_section = sys_sections.join("\n\n");
    let user_section = user_sections.join("\n\n");
    let full_prompt = if system_section.is_empty() {
      user_section.clone()
    } else {
      format!("{system_section}\n\n{user_section}")
    };
    Some(Self::with_group_brevity_rule(
      system_section,
      user_section,
      full_prompt,
      fingerprint,
      context_ids,
    ))
  }
  pub(super) fn group_reply_similarity(a: &str, b: &str) -> f64 {
    let tokens = |t: &str| -> HashSet<String> {
      t.to_lowercase().split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() > 2).map(ToString::to_string).collect()
    };
    let (ta, tb) = (tokens(a), tokens(b));
    if ta.is_empty() || tb.is_empty() { return 0.0; }
    let inter = ta.intersection(&tb).count() as f64;
    let union = ta.union(&tb).count() as f64;
    if union == 0.0 { 0.0 } else { inter / union }
  }

  fn record_group_thread_participant_state(
    group: &mut GroupChatRecord,
    topic_id: Option<&str>,
    member: &AccountKey,
    is_participant: bool,
  ) {
    match topic_id {
      Some(topic) => {
        if let Some(topic_record) = group.topics.iter_mut().find(|t| t.id == topic) {
          Self::apply_group_participant_state(
            &mut topic_record.participants,
            &mut topic_record.declined_participants,
            member,
            is_participant,
          );
        }
      }
      None => Self::apply_group_participant_state(
        &mut group.general_participants,
        &mut group.general_declined_participants,
        member,
        is_participant,
      ),
    }
  }

  fn add_group_trigger_reaction(
    group: &mut GroupChatRecord,
    trigger_id: &str,
    emoji: &str,
    member: &AccountKey,
    member_name: &str,
  ) {
    if let Some(trigger) = group.messages.iter_mut().find(|m| m.id == trigger_id) {
      if !trigger
        .reactions
        .iter()
        .any(|r| r.emoji == emoji && r.member.as_ref() == Some(member))
      {
        trigger.reactions.push(GroupReaction {
          emoji: emoji.to_string(),
          member: Some(member.clone()),
          member_name: member_name.to_string(),
          created_at_ms: now_ms(),
        });
      }
    }
  }

  // Selesai balasan bebas/terarah berbasis kejadian:
  // - [[SETUJU]]/[[LEWATI]]/[[REAKSI:emoji]] dan duplikat mirip menjadi
  //   reaksi pada pesan pemicu saja, placeholder dihapus (tidak ada
  //   gelembung "Setuju."/"Lewati." dan yang diam tidak tampil antre).
  // - [[PESAN_BARU]] memecah balasan jadi pesan Done berurutan.
  // - Sebutan @anggota lain dalam bagian substantif membangunkan yang
  //   disebut dengan reply_to bagian itu, idempoten per (pemicu, anggota).
  // - Peserta/penolak utas dicatat persisten. Hentikan (stop_ver berubah)
  //   tetap memproses reaksi/pecahan balasan yang sudah Done, tetapi
  //   tidak menciptakan kejadian lanjutan apa pun.
  // Pin<Box<dyn Future + Send>>, bukan async fn (Pin<Box<impl Future>>):
  // fungsi ini men-spawn tugas yang meng-await dirinya sendiri, dan
  // future impl yang rekursif tidak bisa dibuktikan Send oleh compiler
  // di titik spawn. Erasure dyn memutus siklus tipe itu.
  pub(super) fn finish_group_free_reply<'a>(
    self: &'a Arc<Self>,
    app: &'a AppHandle,
    group_id: &'a str,
    msg_id: &'a str,
    user_msg_id: &'a str,
    started_ms: u64,
    stop_ver: u64,
  ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
    Box::pin(async move {
    let stopped = self.group_stop_version(group_id) != stop_ver;
    let (snap, event_jobs) = {
      let mut locked = self.inner.lock().await;
      let Some(g_idx) = locked.store.group_chats.iter().position(|g| g.id == group_id) else {
        return;
      };
      let Some(original) = locked.store.group_chats[g_idx]
        .messages
        .iter()
        .find(|m| m.id == msg_id)
        .cloned()
      else {
        return;
      };
      if original.status != GroupReplyStatus::Done
        || !matches!(
          original.kind,
          GroupMessageKind::Free | GroupMessageKind::Directed
        )
        || original
          .task
          .as_ref()
          .is_some_and(|t| t.kind != GroupTaskKind::Reply)
        // wait_ms terisi berarti finish sudah pernah memproses balasan
        // ini (retry membersihkannya lagi): jangan hitung/kejadian ganda.
        || original.wait_ms.is_some()
      {
        return;
      }
      let Some(sender) = original.sender.clone() else {
        return;
      };
      let eligible_members = Self::collect_group_eligible_members_locked(&locked, g_idx);
      let sender_name = eligible_members
        .iter()
        .find(|(k, _)| k == &sender)
        .map(|(_, a)| a.clone())
        .unwrap_or_else(|| original.sender_name.clone());
      let trigger_id = original
        .reply_to_id
        .clone()
        .unwrap_or_else(|| user_msg_id.to_string());
      let topic_id = original.topic_id.clone();
      let parts = Self::parse_group_free_reply_parts(&original.content);
      let text_parts: Vec<String> = parts
        .iter()
        .filter_map(|part| match part {
          GroupFreeReplyPart::Text(text) => Some(text.clone()),
          GroupFreeReplyPart::Reaction(_) => None,
        })
        .collect();
      // Duplikat mirip dengan jawaban lain untuk pemicu yang sama:
      // reaksi saja, bukan teks pengganti, dan sebutannya tidak
      // membangunkan siapa pun karena teksnya tidak ditampilkan.
      let is_duplicate = text_parts.len() == 1
        && text_parts[0].chars().count() > 80
        && locked.store.group_chats[g_idx].messages.iter().any(|m| {
          m.id != msg_id
            && m.role == "assistant"
            && m.status == GroupReplyStatus::Done
            && m.sender.as_ref() != Some(&sender)
            && (m.reply_to_id.as_deref() == Some(trigger_id.as_str())
              || m.task
                .as_ref()
                .is_some_and(|t| t.user_msg_id == user_msg_id))
            && !m.content.trim().is_empty()
            && Self::group_reply_similarity(&text_parts[0], &m.content) >= 0.82
        });

      let wait = now_ms().saturating_sub(started_ms);
      let mut event_jobs: Vec<(AccountKey, String, String, u8)> = Vec::new();
      {
        let group = &mut locked.store.group_chats[g_idx];
        group.metrics.replies_done += 1;
        group.metrics.total_wait_ms += wait;
        group.metrics.wait_samples += 1;
        if is_duplicate {
          group.metrics.duplicates_blocked += 1;
        }

        if is_duplicate || text_parts.is_empty() {
          if is_duplicate {
            Self::add_group_trigger_reaction(group, &trigger_id, "👍", &sender, &sender_name);
            Self::record_group_thread_participant_state(
              group,
              topic_id.as_deref(),
              &sender,
              true,
            );
          } else if parts.is_empty() {
            // Balasan kosong: diam, bukan peserta utas ini.
            Self::record_group_thread_participant_state(
              group,
              topic_id.as_deref(),
              &sender,
              false,
            );
          } else {
            for part in &parts {
              if let GroupFreeReplyPart::Reaction(emoji) = part {
                Self::add_group_trigger_reaction(
                  group,
                  &trigger_id,
                  emoji,
                  &sender,
                  &sender_name,
                );
                Self::record_group_thread_participant_state(
                  group,
                  topic_id.as_deref(),
                  &sender,
                  emoji != "⏭️",
                );
              }
            }
          }
          group.messages.retain(|m| m.id != msg_id);
        } else {
          // Reaksi campuran dan keadaan peserta mengikuti urutan bagian.
          for part in &parts {
            match part {
              GroupFreeReplyPart::Text(_) => Self::record_group_thread_participant_state(
                group,
                topic_id.as_deref(),
                &sender,
                true,
              ),
              GroupFreeReplyPart::Reaction(emoji) => {
                Self::add_group_trigger_reaction(
                  group,
                  &trigger_id,
                  emoji,
                  &sender,
                  &sender_name,
                );
                Self::record_group_thread_participant_state(
                  group,
                  topic_id.as_deref(),
                  &sender,
                  emoji != "⏭️",
                );
              }
            }
          }

          // Bagian pertama memakai placeholder asal; bagian berikutnya
          // pesan Done baru tepat sesudahnya, berurutan.
          let mut part_ids: Vec<String> = Vec::with_capacity(text_parts.len());
          let mut insert_at = group
            .messages
            .iter()
            .position(|m| m.id == msg_id)
            .unwrap_or(group.messages.len());
          for (offset, text) in text_parts.iter().enumerate() {
            let targets = Self::ai_event_targets_for_part(text, &eligible_members, &sender);
            if offset == 0 {
              if let Some(message) = group.messages.iter_mut().find(|m| m.id == msg_id) {
                message.content = text.clone();
                message.mentions = targets;
                message.wait_ms = Some(wait);
                if !message.read_by.contains(&sender) {
                  message.read_by.push(sender.clone());
                }
              }
              part_ids.push(msg_id.to_string());
            } else {
              let part_id = Uuid::new_v4().hyphenated().to_string();
              let mut part_message = original.clone();
              part_message.id = part_id.clone();
              part_message.content = text.clone();
              part_message.created_at_ms = original.created_at_ms + offset as u64;
              part_message.status = GroupReplyStatus::Done;
              part_message.error = None;
              part_message.stage_label = None;
              part_message.auto_routed_channel = None;
              part_message.media = Vec::new();
              part_message.pending_approval = None;
              part_message.remote_id = None;
              part_message.note_actions = Vec::new();
              part_message.mentions = targets;
              part_message.reactions = Vec::new();
              part_message.read_by = vec![sender.clone()];
              part_message.duplicate_of = None;
              part_message.wait_ms = None;
              if let Some(task) = part_message.task.as_mut() {
                task.prompt = text.clone();
                task.instruction = Some(Self::GROUP_FREE_EVENT_INSTRUCTION.to_string());
              }
              insert_at += 1;
              group.messages.insert(insert_at, part_message);
              part_ids.push(part_id);
            }
          }

          if !stopped {
            for (part_id, text) in part_ids.iter().zip(text_parts.iter()) {
              let targets = Self::ai_event_targets_for_part(text, &eligible_members, &sender);
              for target in targets {
                if Self::group_event_already_woken(&group.messages, part_id, &target) {
                  continue;
                }
                let alias = eligible_members
                  .iter()
                  .find(|(k, _)| k == &target)
                  .map(|(_, a)| a.clone())
                  .unwrap_or_default();
                let reply_msg_id = Uuid::new_v4().hyphenated().to_string();
                let mut task_obj =
                  GroupReplyTask::new(user_msg_id, text, GroupTaskKind::Reply);
                task_obj.instruction = Some(Self::GROUP_FREE_EVENT_INSTRUCTION.to_string());
                task_obj.task_card_id = original
                  .task
                  .as_ref()
                  .and_then(|t| t.task_card_id.clone());
                group.messages.push(GroupChatMessage {
                  id: reply_msg_id.clone(),
                  role: "assistant".to_string(),
                  sender: Some(target.clone()),
                  sender_name: alias,
                  content: String::new(),
                  created_at_ms: now_ms(),
                  status: GroupReplyStatus::Queued,
                  targets: Vec::new(),
                  error: None,
                  stage_label: None,
                  hop_depth: original.hop_depth.saturating_add(1),
                  auto_routed_channel: None,
                  media: Vec::new(),
                  pending_approval: None,
                  remote_id: None,
                  note_actions: Vec::new(),
                  reply_to_id: Some(part_id.clone()),
                  task: Some(Box::new(task_obj)),
                  kind: GroupMessageKind::Directed,
                  topic_id: topic_id.clone(),
                  mentions: Vec::new(),
                  reactions: Vec::new(),
                  read_by: Vec::new(),
                  duplicate_of: None,
                  wait_ms: None,
                  ..Default::default()
                });
                event_jobs.push((
                  target,
                  reply_msg_id,
                  text.clone(),
                  original.hop_depth.saturating_add(1),
                ));
              }
            }
          }
        }
      }
      let mut changed_ids: Vec<String> = vec![msg_id.to_string(), trigger_id.clone()];
      changed_ids.extend(event_jobs.iter().map(|(_, id, _, _)| id.clone()));
      locked.persist_or_notify(MessageWrites::OnlyMany(&changed_ids));
      (Self::snapshot_from_locked(&locked), event_jobs)
    };
    self.emit_snapshot(app, &snap);

    for (member_key, reply_msg_id, raw_content, hop_depth) in event_jobs {
      if self.group_stop_version(group_id) != stop_ver {
        break;
      }
      let mgr = Arc::clone(self);
      let app_handle = app.clone();
      let gid = group_id.to_string();
      let uid = user_msg_id.to_string();
      tauri::async_runtime::spawn(async move {
        let started = now_ms();
        let _ = mgr
          .run_group_member_turn_with_failover(
            &app_handle,
            &gid,
            &member_key,
            &reply_msg_id,
            &uid,
            &raw_content,
            Some(Self::GROUP_FREE_EVENT_INSTRUCTION),
            None,
            None,
            hop_depth,
            None,
          )
          .await;
        // finish_group_free_reply mengembalikan
        // Pin<Box<dyn Future + Send>>, jadi future spawn ini Send
        // tanpa Box::pin(impl Future) rekursif.
        mgr.finish_group_free_reply(
          &app_handle,
          &gid,
          &reply_msg_id,
          &uid,
          started,
          stop_ver,
        )
        .await;
      });
    }
    })
  }

  pub async fn group_room_action(
    &self, app: &AppHandle, group_id: String, action: String, payload: serde_json::Value,
  ) -> Result<ManagerSnapshot, String> {
    let text = |k: &str| payload.get(k).and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let snap = {
      let mut locked = self.inner.lock().await;
      let g_idx = locked.store.group_chats.iter().position(|g| g.id == group_id)
        .ok_or_else(|| "Grup tidak ditemukan".to_string())?;
      let ts = now_ms();
      let group = &mut locked.store.group_chats[g_idx];
      match action.as_str() {
        "set_mode" => {
          group.conversation_mode = if text("mode") == "meeting" { GroupConversationMode::Meeting } else { GroupConversationMode::Free };
        }
        "set_coordinator" => {
          let uuid = text("uuid"); let provider = text("providerId");
          group.coordinator = if uuid.is_empty() { None } else {
            group.members.iter().find(|m| m.uuid == uuid && m.provider_id.as_str() == provider).cloned()
          };
        }
        "react" => {
          let msg_id = text("msgId"); let emoji = text("emoji");
          if emoji.is_empty() { return Err("Reaksi kosong".to_string()); }
          if let Some(m) = group.messages.iter_mut().find(|m| m.id == msg_id) {
            if let Some(pos) = m.reactions.iter().position(|r| r.emoji == emoji && r.member.is_none()) {
              m.reactions.remove(pos);
            } else {
              m.reactions.push(GroupReaction { emoji, member: None, member_name: "Saya".to_string(), created_at_ms: ts });
            }
          }
        }
        "create_topic" => {
          let title = text("title"); if title.is_empty() { return Err("Judul utas kosong".to_string()); }
          let id = Uuid::new_v4().hyphenated().to_string();
          group.topics.push(GroupTopic { id: id.clone(), title, created_at_ms: ts, archived: false, ..Default::default() });
          group.active_topic_id = Some(id);
        }
        "select_topic" => {
          let id = text("topicId");
          group.active_topic_id = if id.is_empty() { None } else { Some(id) };
        }
        "archive_topic" => {
          let id = text("topicId");
          if let Some(t) = group.topics.iter_mut().find(|t| t.id == id) { t.archived = true; }
          if group.active_topic_id.as_deref() == Some(id.as_str()) { group.active_topic_id = None; }
        }
        "set_agenda" => group.agenda = text("agenda"),
        "add_decision" => {
          let title = text("title"); if title.is_empty() { return Err("Keputusan kosong".to_string()); }
          group.decisions.push(GroupDecision { id: Uuid::new_v4().hyphenated().to_string(), title,
            status: { let st = text("status"); if st.is_empty() { "disepakati".to_string() } else { st } },
            detail: text("detail"), created_at_ms: ts, updated_at_ms: ts });
        }
        "update_decision" => {
          let id = text("id");
          if let Some(d) = group.decisions.iter_mut().find(|d| d.id == id) { d.status = text("status"); d.updated_at_ms = ts; }
        }
        "delete_decision" => { let id = text("id"); group.decisions.retain(|d| d.id != id); }
        "upsert_task" => {
          let title = text("title"); if title.is_empty() { return Err("Tugas kosong".to_string()); }
          let id = text("id");
          let deadline = payload.get("deadlineMs").and_then(|v| v.as_u64());
          if let Some(card) = group.task_cards.iter_mut().find(|c| c.id == id && !id.is_empty()) {
            card.title = title; card.current_owner_name = text("ownerName");
            card.deadline_ms = deadline; card.reviewer_name = text("reviewerName");
            card.definition_of_done = text("definitionOfDone"); card.pinned = true; card.updated_at_ms = ts;
          } else {
            group.task_cards.push(GroupTaskCard { id: Uuid::new_v4().hyphenated().to_string(), title,
              status: GroupTaskCardStatus::Todo, current_owner_name: text("ownerName"),
              deadline_ms: deadline, reviewer_name: text("reviewerName"),
              definition_of_done: text("definitionOfDone"), pinned: true,
              created_at_ms: ts, updated_at_ms: ts, ..Default::default() });
          }
        }
        "toggle_task_pin" => {
          let id = text("id");
          if let Some(c) = group.task_cards.iter_mut().find(|c| c.id == id) { c.pinned = !c.pinned; c.updated_at_ms = ts; }
        }
        "mark_file_opened" => {
          let id = text("id");
          if group.shared_files.iter().any(|f| f.id == id) { group.metrics.attachments_opened += 1; }
        }
        "set_file_permission" => {
          let id = text("id"); let perm = text("permission");
          if let Some(f) = group.shared_files.iter_mut().find(|f| f.id == id) {
            f.permission = if perm == "owner" { "owner".to_string() } else { "group".to_string() };
          }
        }
        "add_skill" => {
          let name = text("name"); if name.is_empty() { return Err("Nama skill kosong".to_string()); }
          group.shared_skills.push(GroupSharedSkill { id: Uuid::new_v4().hyphenated().to_string(), name,
            description: text("description"), content: text("content"), enabled: true,
            source: text("source"), license: text("license"),
            dependencies: payload.get("dependencies").and_then(|v| v.as_array())
              .map(|a| a.iter().filter_map(|x| x.as_str().map(ToString::to_string)).collect()).unwrap_or_default(),
            security_scan: { let sc = text("securityScan"); if sc.is_empty() { "belum dipindai".to_string() } else { sc } },
            version: { let v = text("version"); if v.is_empty() { "1".to_string() } else { v } },
            approved_by_owner: false });
        }
        "approve_skill" => {
          let id = text("id");
          if let Some(sk) = group.shared_skills.iter_mut().find(|s| s.id == id) { sk.approved_by_owner = true; sk.enabled = true; }
        }
        "add_memory" => {
          let title = text("title"); if title.is_empty() { return Err("Judul memori kosong".to_string()); }
          let perm = text("permission");
          group.group_memory.push(GroupMemoryItem { id: Uuid::new_v4().hyphenated().to_string(), title,
            content: text("content"),
            permission: if perm == "owner" { "owner".to_string() } else { "group".to_string() },
            source_msg_id: { let sm = text("sourceMsgId"); if sm.is_empty() { None } else { Some(sm) } },
            created_at_ms: ts });
        }
        "set_memory_permission" => {
          let id = text("id"); let perm = text("permission");
          if let Some(m) = group.group_memory.iter_mut().find(|m| m.id == id) {
            m.permission = if perm == "owner" { "owner".to_string() } else { "group".to_string() };
          }
        }
        "delete_memory" => { let id = text("id"); group.group_memory.retain(|m| m.id != id); }
        "skip_member" => {
          let uuid = text("uuid");
          for m in group.messages.iter_mut() {
            if m.status == GroupReplyStatus::Queued && m.sender.as_ref().is_some_and(|s| s.uuid == uuid) {
              m.status = GroupReplyStatus::Error;
              m.error = Some("Dilewati koordinator".to_string());
            }
          }
        }
        _ => return Err(format!("Aksi ruang grup tidak dikenal: {action}")),
      }
      locked.persist_or_notify(MessageWrites::All);
      Self::snapshot_from_locked(&locked)
    };
    self.emit_snapshot(app, &snap);
    Ok(snap)
  }

}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn valid_group_thread_binding_url_accepts_muse_custom_scheme_only_for_muse() {
    let muse_key = AccountKey {
      provider_id: ProviderId::muse(),
      uuid: "u-muse".to_string(),
    };
    let hark_key = AccountKey {
      provider_id: ProviderId::hark(),
      uuid: "u-hark".to_string(),
    };
    assert!(SessionManager::is_valid_group_thread_binding_url(
      &muse_key,
      "muse://session/abc123"
    ));
    assert!(!SessionManager::is_valid_group_thread_binding_url(
      &hark_key,
      "muse://session/abc123"
    ));
    assert!(SessionManager::is_valid_group_thread_binding_url(
      &hark_key,
      "https://app.hark.com/chat/conv-1"
    ));
  }
}
