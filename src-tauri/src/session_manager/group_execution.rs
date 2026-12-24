use super::*;
use super::media_cache::TurnAttachments;

impl SessionManager {
  #[allow(clippy::too_many_arguments)]
  pub(super) async fn try_protocol_member_turn(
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
  ) -> Option<Option<String>> {
    let stop_ver_at_start = self.group_stop_version(group_id);
    let base_key = base_account_key(member_key);
    enum SetupAbort {
      Fallback,
      MobileError(String),
    }
    let setup = {
      let locked = self.inner.lock().await;
      match Self::find_group_member_account_locked(&locked, member_key) {
        None => Err(if cfg!(not(desktop)) {
          SetupAbort::MobileError("Akun anggota grup tidak ditemukan".to_string())
        } else {
          SetupAbort::Fallback
        }),
        Some(acc) => {
          if !locked.store.settings.enable_protocol_transport
            && !acc.lightweight_chat
            && !member_key.provider_id.is_cue()
            && !member_key.provider_id.is_xiaodou()
            && !member_key.provider_id.is_muse()
            && !member_key.provider_id.is_gemini()
          {
            Err(if cfg!(not(desktop)) {
              SetupAbort::MobileError(
                "Aktifkan protokol langsung di Pengaturan; grup mobile hanya mendukung protokol langsung".to_string(),
              )
            } else {
              SetupAbort::Fallback
            })
          } else {
            let Some(spec) = resolve_provider(&member_key.provider_id) else {
              return None;
            };
            match Self::resolve_account_effective_proxy(&locked.store, acc) {
              Err(err) => Err(if cfg!(not(desktop)) {
                SetupAbort::MobileError(format!("Konfigurasi proxy belum siap: {err}"))
              } else {
                SetupAbort::Fallback
              }),
              Ok(proxy) => {
                let group_opt = locked.store.group_chats.iter().find(|g| g.id == group_id);
                let group_name = group_opt
                  .map(|g| g.name.trim().to_string())
                  .filter(|s| !s.is_empty())
                  .unwrap_or_else(|| group_id.chars().take(8).collect());
                let bound = group_opt
                  .and_then(|g| g.thread_bindings.iter().find(|tb| &tb.member == member_key))
                  .map(|tb| tb.thread_url.clone())
                  .or_else(|| {
                    if !member_key.provider_id.is_cue() {
                      return None;
                    }
                    let aid = cue_role_uid_from_key(member_key).or_else(|| {
                      group_opt
                        .and_then(|g| g.member_roles.iter().find(|mr| &mr.member == member_key))
                        .and_then(|mr| mr.cue_agent_uid.as_deref())
                    })?;
                    acc
                      .cue_agents
                      .iter()
                      .find(|p| p.agent_uid == aid)
                      .map(|p| format!("https://cue.im/chat/{}", p.session_uid))
                  });
                Ok((true, proxy, acc.timezone.clone(), spec.info.entry_url, bound, group_name))
              }
            }
          }
        }
      }
    };
    let (enabled, proxy_url, timezone, entry_url, bound_thread_url, group_name) = match setup {
      Ok(val) => val,
      Err(SetupAbort::Fallback) => return None,
      Err(SetupAbort::MobileError(msg)) => {
        self
          .update_group_message_state(
            app,
            group_id,
            msg_id,
            GroupReplyStatus::Error,
            None,
            Some(Some(msg)),
            true,
          )
          .await;
        return Some(None);
      }
    };
    if !enabled {
      return None;
    }
    let await_dispatch = member_key.provider_id.is_dot() && {
      let locked = self.inner.lock().await;
      locked.store.group_chats.iter().find(|group| group.id == group_id)
        .and_then(|group| group.messages.iter().find(|message| message.id == msg_id))
        .and_then(|message| message.task.as_ref())
        .is_some_and(|task| task.await_dispatch)
    };

    let inlined_stage = match attachment {
      Some(att) => {
        if let Some(fb) = fallback_stage_instruction.filter(|s| !s.trim().is_empty()) {
          Some(fb.to_string())
        } else {
          let clipped: String = att.content.trim().chars().take(6000).collect();
          let header = stage_instruction.unwrap_or("Baca bahan tambahan berikut secara utuh lalu jawab:");
          Some(format!("{header}\n\n[{}]\n{clipped}", att.filename))
        }
      }
      None => stage_instruction.map(ToString::to_string),
    };

    let Some((_, _, base_prompt, fingerprint, context_ids)) = self
      .build_turn_prompt_for_member(
        group_id,
        member_key,
        0,
        msg_id,
        user_msg_id,
        raw_user_content,
        inlined_stage.as_deref(),
        hop_depth,
      )
      .await
    else {
      return None;
    };
    let followup_atts = crate::desktop_tools::take_group_followup_attachments(msg_id);
    let turn_atts = if !followup_atts.is_empty() {
      TurnAttachments {
        uploads: followup_atts
          .into_iter()
          .map(|att| (att, PathBuf::new()))
          .collect(),
        ..Default::default()
      }
    } else {
      let should_attach_uploads = self
        .should_attach_user_uploads_for_msg(group_id, msg_id, hop_depth, attachment.is_some())
        .await;
      if should_attach_uploads {
        self
          .load_user_turn_attachments(app, group_id, user_msg_id, msg_id, member_key)
          .await
      } else {
        TurnAttachments::default()
      }
    };
    let user_uploads: Vec<crate::protocol_client::DirectUploadAttachment> = turn_atts
      .uploads
      .iter()
      .map(|(att, _)| att.clone())
      .collect();
    // Penanda jujur sebagai catatan sistem terpisah, bukan ditempel
    // ke balasan anggota (agar tidak ikut cermin Telegram):
    // kegagalan muat/batas, berkas owner yang ditahan, dan penyedia
    // yang tidak menerima berkas (Dot/Cue/Xiaodou hanya teks).
    let mut attachment_notices: Vec<String> = Vec::new();
    if let Some(notice) =
      Self::attachment_notice(&turn_atts.failures, &turn_atts.blocked_owner)
    {
      attachment_notices.push(notice);
    }
    let provider_receives_files = member_key.provider_id.is_muse()
      || member_key.provider_id.is_gemini()
      || member_key.provider_id.is_hark();
    if !user_uploads.is_empty() && !provider_receives_files {
      let provider_label = if member_key.provider_id.is_dot() {
        "ChatGPT/Dot"
      } else if member_key.provider_id.is_cue() {
        "Cue"
      } else if member_key.provider_id.is_xiaodou() {
        "Xiaodou"
      } else {
        "penyedia ini"
      };
      attachment_notices.push(format!(
        "⚠️ Lampiran tidak diterima {provider_label} sebagai berkas ({}); yang terkirim hanya teks/ekstrak dokumen.",
        user_uploads
          .iter()
          .map(|u| u.name.as_str())
          .collect::<Vec<_>>()
          .join(", ")
      ));
    }
    self
      .append_group_attachment_system_note(app, group_id, user_msg_id, &attachment_notices)
      .await;
    // Ekstrak teks hanya untuk penerima yang tidak menerima berkas;
    // Muse/Gemini/Hark menerima berkasnya, ekstrak akan dobel.
    let doc_block_opt = if !user_uploads.is_empty() && !provider_receives_files {
      crate::doc_extract::format_extracted_documents_block(&user_uploads)
    } else {
      None
    };
    let mut prompt_parts: Vec<String> = Vec::new();
    if !base_prompt.trim().is_empty() {
      prompt_parts.push(base_prompt.trim().to_string());
    }
    if let Some(ref doc_block) = doc_block_opt {
      prompt_parts.push(doc_block.clone());
    }
    if !user_uploads.is_empty()
      && !member_key.provider_id.is_hark()
      && !member_key.provider_id.is_muse()
    {
      let notes: Vec<String> = user_uploads
        .iter()
        .filter(|u| {
          !crate::doc_extract::is_document_attachment(u)
            && !u
              .extracted_text
              .as_deref()
              .is_some_and(|s| !s.trim().is_empty())
        })
        .map(|u| format!("[Lampiran pengguna: {} ({}, {} byte)]", u.name, u.mime_type, u.size))
        .collect();
      if !notes.is_empty() {
        prompt_parts.push(notes.join("\n"));
      }
    }
    let prompt = prompt_parts.join("\n\n");
    if prompt.trim().is_empty() && user_uploads.is_empty() {
      #[cfg(not(desktop))]
      {
        self
          .update_group_message_state(
            app,
            group_id,
            msg_id,
            GroupReplyStatus::Error,
            None,
            Some(Some(
              "Pesan kosong/lampiran tidak terbaca, pilih lampiran lagi lalu kirim".to_string(),
            )),
            true,
          )
          .await;
        return Some(None);
      }
      #[cfg(desktop)]
      return None;
    }

    let Ok(url) = Url::parse(&entry_url) else {
      return None;
    };
    let _ = &url;

    let dot_profile_dir = {
      let locked = self.inner.lock().await;
      locked.app_data_dir.join("profiles").join(&base_key.uuid)
    };
    let cookie_res = self.read_protocol_cookie_header_for_key(app, &base_key).await;
    let has_dot_oauth =
      member_key.provider_id.is_dot() && crate::protocol_dot::has_oauth_credentials(&dot_profile_dir);
    let cookie_header = match cookie_res {
      Ok(h) => h,
      Err(read_err) => {
        if has_dot_oauth {
          String::new()
        } else if cfg!(not(desktop))
          || member_key.provider_id.is_cue()
          || member_key.provider_id.is_xiaodou()
          || member_key.provider_id.is_dot()
          || member_key.provider_id.is_gemini()
          || member_key.provider_id.is_muse()
        {
          self
            .update_group_message_state(
              app,
              group_id,
              msg_id,
              GroupReplyStatus::Error,
              None,
              Some(Some(format!(
                "Gagal membaca status login akun ({read_err}), klik coba lagi"
              ))),
              true,
            )
            .await;
          return Some(None);
        } else {
          return None;
        }
      }
    };

    let missing_member_auth = if member_key.provider_id.is_dot() {
      !has_dot_oauth && !crate::protocol_dot::has_dot_auth_cookie(&cookie_header)
    } else {
      cookie_header.trim().is_empty()
        || (member_key.provider_id.is_xiaodou()
          && crate::protocol_xiaodou::extract_xiaodou_session(&cookie_header).is_none())
        || (member_key.provider_id.is_gemini()
          && !crate::protocol_gemini::has_gemini_auth_cookie(&cookie_header))
    };
    if missing_member_auth {
      if cfg!(not(desktop))
        || member_key.provider_id.is_cue()
        || member_key.provider_id.is_xiaodou()
        || member_key.provider_id.is_dot()
        || member_key.provider_id.is_gemini()
        || member_key.provider_id.is_muse()
      {
        let msg = if member_key.provider_id.is_cue() {
          "Kredensial login Cue tidak terbaca, otorisasi ulang"
        } else if member_key.provider_id.is_dot() {
          "Selesaikan otorisasi OpenAI di halaman akun Dot dulu"
        } else if member_key.provider_id.is_gemini() {
          "Cookie login Gemini kurang (__Secure-1PSID), impor cookie di halaman akun"
        } else if member_key.provider_id.is_xiaodou() {
          "Cookie login Xiaodou tidak terbaca, login ulang/impor cookie"
        } else if member_key.provider_id.is_muse() {
          "Cookie login Muse tidak terbaca, login ulang/sinkronkan sesi"
        } else if member_key.provider_id.is_hark() {
          "Cookie login Hark tidak terbaca, login ulang/sinkronkan sesi"
        } else {
          "Cookie login akun tidak terbaca, login ulang/sinkronkan sesi"
        };
        self
          .update_group_message_state(
            app,
            group_id,
            msg_id,
            GroupReplyStatus::NeedsAuth,
            None,
            Some(Some(msg.to_string())),
            true,
          )
          .await;
        return Some(None);
      }
      return None;
    }

    self
      .update_group_message_state(
        app,
        group_id,
        msg_id,
        GroupReplyStatus::Sending,
        None,
        None,
        false,
      )
      .await;

    let (prog_tx, mut prog_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let mgr_prog = Arc::clone(self);
    let app_prog = app.clone();
    let gid_prog = group_id.to_string();
    let mid_prog = msg_id.to_string();
    let fwd_handle = tauri::async_runtime::spawn(async move {
      // Coalesce partial basi: provider bisa emit puluhan/detik/anggota;
      // memproses semuanya berurutan membuat backlog O(n^2) dan hang
      // berlanjut sesudah jawaban selesai. Ambil terbaru, maks ~8x/detik.
      let mut last_emit = std::time::Instant::now()
        .checked_sub(std::time::Duration::from_secs(1))
        .unwrap_or_else(std::time::Instant::now);
      let mut latest: Option<String> = None;
      while let Some(partial) = prog_rx.recv().await {
        latest = Some(partial);
        if last_emit.elapsed() >= std::time::Duration::from_millis(120) {
          if let Some(txt) = latest.take() {
            last_emit = std::time::Instant::now();
            let _ = mgr_prog
              .update_group_message_state(
                &app_prog,
                &gid_prog,
                &mid_prog,
                GroupReplyStatus::Streaming,
                Some(txt),
                None,
                false,
              )
              .await;
          }
        }
      }
      if let Some(txt) = latest {
        let _ = mgr_prog
          .update_group_message_state(
            &app_prog,
            &gid_prog,
            &mid_prog,
            GroupReplyStatus::Streaming,
            Some(txt),
            None,
            false,
          )
          .await;
      }
    });

    let turn_started_ms = now_ms();
    let mut cue_followup_meta: Option<(Option<String>, Option<String>)> = None;
    let mut dot_followup_meta: Option<crate::protocol_dot::DotFollowupMeta> = None;
    let mut dot_complete = true;
    let checkpoint = |unconfirmed: bool| -> futures_util::future::BoxFuture<'_, Result<(), String>> {
      Box::pin(self.store_group_submission(
        group_id, msg_id, None, unconfirmed, unconfirmed.then_some(prompt.as_str()), None,
      ))
    };
    // Checkpoint Muse membawa receipt {session_id, node_id} +
    // submitted_prompt persisten sebelum kirim, untuk sinkron
    // balasan timeout tanpa kirim ulang.
    let muse_checkpoint = |receipt: Option<crate::protocol_muse::MuseReceipt>| -> futures_util::future::BoxFuture<'_, Result<(), String>> {
      Box::pin(self.store_group_submission(
        group_id, msg_id, None, true, Some(prompt.as_str()), receipt,
      ))
    };
    let initial_outcome = if member_key.provider_id.is_hark() {
      crate::protocol_hark::send_and_poll_reply(
        proxy_url.as_ref(),
        &cookie_header,
        timezone.as_deref(),
        &prompt,
        &user_uploads,
        bound_thread_url.as_deref(),
        Some(prog_tx.clone()),
        Some(&checkpoint),
      )
      .await
    } else if member_key.provider_id.is_cue() {
      let _cue_guard = self.acquire_cue_ws_turn(&base_key.uuid).await;
      match crate::protocol_cue::send_and_stream_reply_with_meta(
        proxy_url.as_ref(),
        &cookie_header,
        timezone.as_deref(),
        &prompt,
        bound_thread_url.as_deref(),
        None,
        Some(prog_tx.clone()),
        Some(&checkpoint),
      )
      .await
      {
        crate::protocol_client::ProtocolOutcome::Ok(res) => {
          cue_followup_meta = Some((res.last_event_id, res.assistant_remote_id));
          crate::protocol_client::ProtocolOutcome::Ok(res.reply)
        }
        crate::protocol_client::ProtocolOutcome::NeedsAuth(m) => {
          crate::protocol_client::ProtocolOutcome::NeedsAuth(m)
        }
        crate::protocol_client::ProtocolOutcome::FallbackWebView(m) => {
          crate::protocol_client::ProtocolOutcome::FallbackWebView(m)
        }
        crate::protocol_client::ProtocolOutcome::NeedsApproval {
          partial_text,
          thread_url,
          approval,
        } => crate::protocol_client::ProtocolOutcome::NeedsApproval {
          partial_text,
          thread_url,
          approval,
        },
      }
    } else if member_key.provider_id.is_xiaodou() {
      crate::protocol_xiaodou::send_and_stream_reply_in_channel(
        proxy_url.as_ref(),
        &cookie_header,
        &prompt,
        false,
        bound_thread_url.as_deref(),
        true,
        Some(prog_tx.clone()),
        Some(&checkpoint),
      )
      .await
    } else if member_key.provider_id.is_gemini() {
      crate::protocol_gemini::send_and_stream_reply(
        &dot_profile_dir,
        &base_key.uuid,
        proxy_url.as_ref(),
        &cookie_header,
        &prompt,
        &user_uploads,
        bound_thread_url.as_deref(),
        Some(prog_tx.clone()),
      )
      .await
    } else if member_key.provider_id.is_dot() {
      self.cancel_dot_watcher(&format!("group:{group_id}:{msg_id}:{}", base_key.uuid));
      let dot_prompt = if await_dispatch {
        crate::group_orchestrator::dot_dispatch_instruction(&prompt)
      } else {
        prompt.clone()
      };
      let checkpoint = |receipt| -> futures_util::future::BoxFuture<'_, Result<(), String>> {
        Box::pin(self.store_group_submission(group_id, msg_id, receipt, true, None, None))
      };
      let result = crate::protocol_dot::send_and_stream_reply_with_meta_attachments(
        &dot_profile_dir,
        proxy_url.as_ref(),
        &cookie_header,
        &dot_prompt,
        &user_uploads,
        bound_thread_url.as_deref(),
        Some(prog_tx.clone()),
        Some(&checkpoint),
        await_dispatch,
      ).await;
      match result {
        crate::protocol_client::ProtocolOutcome::Ok(res) => {
          dot_complete = res.complete;
          dot_followup_meta = res.followup_meta;
          crate::protocol_client::ProtocolOutcome::Ok(res.reply)
        }
        crate::protocol_client::ProtocolOutcome::NeedsAuth(m) => {
          crate::protocol_client::ProtocolOutcome::NeedsAuth(m)
        }
        crate::protocol_client::ProtocolOutcome::FallbackWebView(m) => {
          crate::protocol_client::ProtocolOutcome::FallbackWebView(m)
        }
        crate::protocol_client::ProtocolOutcome::NeedsApproval {
          partial_text,
          thread_url,
          approval,
        } => crate::protocol_client::ProtocolOutcome::NeedsApproval {
          partial_text,
          thread_url,
          approval,
        },
      }
    } else {
      let muse_group_title = format!("Remuse-pro Grup · {group_name}");
      self
        .send_muse_group_protocol_with_tracking(
          &base_key,
          &muse_group_title,
          bound_thread_url.as_deref(),
          proxy_url.as_ref(),
          &cookie_header,
          &prompt,
          &user_uploads,
          Some(prog_tx.clone()),
          Some(&muse_checkpoint),
        )
        .await
    };
    let outcome = auto_resolve_protocol_approvals(
      &member_key.provider_id,
      proxy_url.as_ref(),
      &cookie_header,
      bound_thread_url.as_deref(),
      self,
      &member_key,
      true,
      initial_outcome,
      Some(prog_tx),
    )
    .await;
    let _ = fwd_handle.await;

    match outcome {
      crate::protocol_client::ProtocolOutcome::Ok(reply) => {
        eprintln!(
          "[protocol] {:?} {} -> Ok (text_len={}, media={})",
          member_key.provider_id,
          member_key.uuid,
          reply.text.chars().count(),
          reply.media.len()
        );
        let reply_thread_url = reply.thread_url.clone();
        if let Some(new_thread_url) = reply.thread_url {
          self
            .save_group_thread_url_binding(app, group_id, member_key, new_thread_url)
            .await;
        }
        if member_key.provider_id.is_dot()
          && (reply.text.trim().is_empty()
            || (await_dispatch
              && (!dot_complete || !crate::group_orchestrator::has_complete_dispatch(&reply.text))))
        {
          self.update_group_message_state(
            app, group_id, msg_id, GroupReplyStatus::Error, Some(reply.text),
            Some(Some(if await_dispatch {
              "Pembagian tugas timeout; coba lagi akan menyinkronkan permintaan asal dulu"
            } else {
              "Permintaan asal belum membalas; coba lagi akan menyinkronkan dulu"
            }.to_string())), true,
          ).await;
          return Some(None);
        }
        self
          .record_group_context_delivery(group_id, member_key, msg_id, 0, fingerprint, context_ids)
          .await;
        if let Some((_, Some(ref remote_aid))) = cue_followup_meta {
          let mut locked = self.inner.lock().await;
          if let Some(g) = locked.store.group_chats.iter_mut().find(|g| g.id == group_id) {
            if let Some(m) = g.messages.iter_mut().find(|m| m.id == msg_id) {
              m.remote_id = Some(remote_aid.clone());
            }
          }
        }
        if let Some(ref dmeta) = dot_followup_meta {
          if dmeta.initial_remote_ids.len() == 1 {
            let mut locked = self.inner.lock().await;
            if let Some(g) = locked.store.group_chats.iter_mut().find(|g| g.id == group_id) {
              if let Some(m) = g.messages.iter_mut().find(|m| m.id == msg_id) {
                m.remote_id = Some(dmeta.initial_remote_ids[0].clone());
              }
            }
          }
        }
        // Teks + placeholder media dulu (tanpa unduh), Done, baru unduh
        // media di latar belakang untuk anggota lain.
        let (clean_text, cached_media) = self
          .prepare_reply_text_and_media(
            reply.text,
            reply.media,
            &member_key.provider_id,
            proxy_url.as_ref(),
            &cookie_header,
          )
          .await;
        let media_job = cached_media.clone();
        if !cached_media.is_empty() {
          self
            .update_group_message_media(app, group_id, msg_id, cached_media)
            .await;
        }
        // Unggahan ke anggota berhasil hanya bila penyedia memang
        // menerima berkas; catat opened_by (sekaligus dedup versi).
        if provider_receives_files && !turn_atts.shared_file_ids.is_empty() {
          self
            .mark_shared_files_opened(app, group_id, member_key, &turn_atts.shared_file_ids)
            .await;
        }
        // Peringatan lampiran sudah dicatat sebagai catatan sistem
        // terpisah; teks balasan anggota tetap bersih.
        let updated_done = self
          .update_group_message_state(
            app,
            group_id,
            msg_id,
            GroupReplyStatus::Done,
            Some(clean_text.clone()),
            Some(None),
            true,
          )
          .await;
        if !updated_done {
          return Some(None);
        }
        self.spawn_group_media_background_cache(
          app,
          group_id,
          msg_id,
          member_key.provider_id.clone(),
          proxy_url.clone(),
          cookie_header.clone(),
          media_job,
        );
        // Hentikan selama giliran berjalan: jangan spawn watcher
        // follow-up baru sesudahnya.
        let stopped_during_turn =
          self.group_stop_version(group_id) != stop_ver_at_start;
        if member_key.provider_id.is_cue() && !stopped_during_turn {
          let (last_eid, asst_rid) = cue_followup_meta.unwrap_or((None, None));
          self.spawn_group_cue_followup_watcher(
            app,
            group_id.to_string(),
            member_key.clone(),
            base_key.uuid.clone(),
            msg_id.to_string(),
            reply_thread_url.or(bound_thread_url),
            last_eid,
            asst_rid,
            turn_started_ms,
            proxy_url.clone(),
            cookie_header.clone(),
            timezone.clone(),
            hop_depth,
          );
          let mgr_q = Arc::clone(self);
          let app_q = app.clone();
          let uuid_q = base_key.uuid.clone();
          tauri::async_runtime::spawn(async move {
            let _ = mgr_q.refresh_cue_account_status(&app_q, &uuid_q).await;
          });
        } else if member_key.provider_id.is_dot() && !await_dispatch && !stopped_during_turn {
          if let Some(dmeta) = dot_followup_meta {
            if crate::desktop_tools::parse_desktop_action_blocks(&clean_text).is_empty() {
              self.spawn_group_dot_followup_watcher(
                app,
                group_id.to_string(),
                member_key.clone(),
                base_key.uuid.clone(),
                msg_id.to_string(),
                user_msg_id.to_string(),
                raw_user_content.to_string(),
                dot_profile_dir.clone(),
                proxy_url.clone(),
                cookie_header.clone(),
                hop_depth,
                dmeta,
              );
            }
          }
        } else if member_key.provider_id.is_xiaodou() {
          let mgr_q = Arc::clone(self);
          let app_q = app.clone();
          let key_q = member_key.clone();
          tauri::async_runtime::spawn(async move {
            let _ = mgr_q.refresh_lightweight_account_status(&app_q, key_q, false).await;
          });
        }
        Some(Some(clean_text))
      }
      crate::protocol_client::ProtocolOutcome::NeedsAuth(reason) => {
        if member_key.provider_id.is_dot() {
          let _ = self.store_group_submission(group_id, msg_id, None, false, None, None).await;
        }
        self.invalidate_windows_protocol_cookie_cache(&base_key);
        eprintln!(
          "[protocol] {:?} {} -> NeedsAuth: {}",
          member_key.provider_id, member_key.uuid, reason
        );
        crate::observability::log_event(
          "WARN",
          "group",
          &format!("member {} NeedsAuth: {reason}", member_key.provider_id.as_str()),
        );
        self
          .update_group_message_state(
            app,
            group_id,
            msg_id,
            GroupReplyStatus::NeedsAuth,
            None,
            Some(Some(reason)),
            true,
          )
          .await;
        Some(None)
      }
      crate::protocol_client::ProtocolOutcome::NeedsApproval {
        partial_text,
        thread_url,
        approval,
      } => {
        if let Some(new_thread_url) = thread_url {
          self
            .save_group_thread_url_binding(app, group_id, member_key, new_thread_url)
            .await;
        }
        let partial_opt = if partial_text.trim().is_empty() {
          None
        } else {
          Some(partial_text)
        };
        self
          .update_group_message_approval_state(
            app,
            group_id,
            msg_id,
            GroupReplyStatus::WaitingApproval,
            partial_opt,
            Some(None),
            Some(Some(approval)),
            true,
          )
          .await;
        Some(None)
      }
      crate::protocol_client::ProtocolOutcome::FallbackWebView(reason) => {
        eprintln!(
          "[protocol] {:?} {} -> FallbackWebView: {}",
          member_key.provider_id, member_key.uuid, reason
        );
        crate::observability::log_event(
          "WARN",
          "group",
          &format!("member {} FallbackWebView: {reason}", member_key.provider_id.as_str()),
        );
        let (mut submission_unconfirmed, dot_receipt_has_id, muse_receipt_session) = {
          let locked = self.inner.lock().await;
          locked.store.group_chats.iter().find(|group| group.id == group_id)
            .and_then(|group| group.messages.iter().find(|message| message.id == msg_id))
            .and_then(|message| message.task.as_ref())
            .map(|task| (
              task.submission_unconfirmed,
              task.dot_receipt.as_ref().is_some_and(|r| r.sent_msg_id.is_some()),
              task.muse_receipt.as_ref().map(|r| r.session_id.clone()),
            ))
            .unwrap_or((false, false, None))
        };
        // Binding thread Muse disimpan juga saat FallbackWebView
        // (bukan hanya Ok/NeedsApproval) agar sesi asal tetap bisa
        // ditemukan untuk sinkron balasan.
        if member_key.provider_id.is_muse() {
          if let Some(session_id) = muse_receipt_session.as_deref()
            .map(str::trim).filter(|sid| !sid.is_empty())
          {
            self
              .save_group_thread_url_binding(
                app,
                group_id,
                member_key,
                crate::protocol_muse::format_muse_session_thread_url(session_id),
              )
              .await;
          }
        }
        let definite_dot_unsubmitted = member_key.provider_id.is_dot()
          && !dot_receipt_has_id
          && (reason.contains("HTTP 4")
            || reason.contains("HTTP 5")
            || reason.contains("风控")
            || reason.contains("未能定位")
            || reason.contains("流式订阅失败"));
        if definite_dot_unsubmitted {
          let _ = self.store_group_submission(group_id, msg_id, None, false, None, None).await;
          submission_unconfirmed = false;
        }
        if submission_unconfirmed
          || cfg!(not(desktop))
          || member_key.provider_id.is_cue()
          || member_key.provider_id.is_xiaodou()
          || member_key.provider_id.is_dot()
          || member_key.provider_id.is_gemini()
          || (member_key.provider_id.is_muse() && !reason.contains("CVM"))
        {
          self
            .update_group_message_state(
              app,
              group_id,
              msg_id,
              GroupReplyStatus::Error,
              None,
              Some(Some(reason)),
              true,
            )
            .await;
          // Timeout/tidak terkonfirmasi Muse: poller latar menyinkronkan
          // dari sesi asal (tanpa kirim ulang) sampai Done/Hentikan.
          if submission_unconfirmed && member_key.provider_id.is_muse() {
            self.spawn_muse_unconfirmed_recovery_poller(
              app.clone(),
              group_id.to_string(),
              msg_id.to_string(),
            );
          }
          return Some(None);
        }
        self
          .update_group_message_state(
            app,
            group_id,
            msg_id,
            GroupReplyStatus::Queued,
            None,
            Some(None),
            false,
          )
          .await;
        None
      }
    }
  }

  #[cfg(desktop)]
  pub async fn run_protocol_smoke_test(&self, app: &AppHandle) {
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    let only_cue = std::env::var("MAAM_PROTOCOL_SMOKE_TEST").as_deref() == Ok("cue");
    let targets = {
      let locked = self.inner.lock().await;
      let mut picked = Vec::new();
      let range = if only_cue { 1..2 } else { 0..5 };
      for idx_p in range {
        if let Some(acc) = locked.store.accounts.iter().find(|a| {
          a.auth_state == AuthState::Authenticated
            && match idx_p {
              0 => a.provider_id.is_hark(),
              1 => a.provider_id.is_cue(),
              2 => a.provider_id.is_xiaodou(),
              3 => a.provider_id.is_dot(),
              _ => a.provider_id.is_muse(),
            }
        }) {
          if let Some(spec) = resolve_provider(&acc.provider_id) {
            let proxy = Self::resolve_account_effective_proxy(&locked.store, acc).ok().flatten();
            picked.push((
              acc.provider_id.clone(),
              acc.uuid.clone(),
              acc.alias.clone(),
              acc.timezone.clone(),
              proxy,
              spec.info.entry_url,
            ));
          }
        }
      }
      picked
    };

    eprintln!("[smoke] found {} authenticated targets", targets.len());
    for (pid, uuid, alias, tz, proxy, entry_url) in targets {
      let Ok(url) = Url::parse(&entry_url) else { continue };
      #[cfg(not(target_os = "macos"))]
      let _ = &url;
      let cookie_header = {
        #[cfg(target_os = "macos")]
        {
          let Ok(u) = Uuid::parse_str(&uuid) else { continue };
          platform::read_macos_cookies_for_url(app, u, url)
            .await
            .map(|(h, _)| h)
            .unwrap_or_default()
        }
        #[cfg(not(target_os = "macos"))]
        {
          String::new()
        }
      };
      eprintln!(
        "[smoke] testing {:?} '{}' cookie_len={} proxy={:?}",
        pid,
        alias,
        cookie_header.len(),
        proxy.as_ref().map(|u| u.as_str())
      );
      if pid.is_hark() {
        let sess = crate::protocol_hark::check_session(proxy.as_ref(), &cookie_header).await;
        eprintln!("[smoke] hark check_session => {:?}", sess);
        let reply = crate::protocol_hark::send_and_poll_reply(
          proxy.as_ref(),
          &cookie_header,
          tz.as_deref(),
          "Balas hanya dua huruf: OK",
          &[],
          None,
          None,
          None,
        )
        .await;
        eprintln!("[smoke] hark send_and_poll_reply => {:?}", reply);
      } else if pid.is_cue() {
        let cookie_all = {
          #[cfg(target_os = "macos")]
          {
            let Ok(u) = Uuid::parse_str(&uuid) else { continue };
            platform::read_macos_cookie_specs_for_hosts(
              app,
              u,
              vec!["cue.im".into(), "manus.im".into(), "api.manus.im".into()],
            )
            .await
            .map(|specs| {
              specs
                .into_iter()
                .filter(|c| !c.name.trim().is_empty())
                .map(|c| format!("{}={}", c.name.trim(), c.value))
                .collect::<Vec<_>>()
                .join("; ")
            })
            .unwrap_or_default()
          }
          #[cfg(not(target_os = "macos"))]
          {
            cookie_header.clone()
          }
        };
        let sess = crate::protocol_cue::check_session(proxy.as_ref(), &cookie_all).await;
        eprintln!("[smoke] cue check_session => {:?}", sess);
        let reply = crate::protocol_cue::send_and_stream_reply(
          proxy.as_ref(),
          &cookie_all,
          tz.as_deref(),
          "Balas hanya dua huruf: OK",
          None,
          None,
        )
        .await;
        eprintln!("[smoke] cue send_and_stream_reply => {:?}", reply);
      } else if pid.is_xiaodou() {
        let key_xd = AccountKey {
          provider_id: pid.clone(),
          uuid: uuid.clone(),
        };
        let cookie_all = self
          .read_xiaodou_cookie_header_for_key(app, &key_xd)
          .await
          .unwrap_or(cookie_header);
        let st = crate::protocol_xiaodou::fetch_account_status(proxy.as_ref(), &cookie_all).await;
        eprintln!("[smoke] xiaodou status => {:?}", st);
        let reply = crate::protocol_xiaodou::send_and_stream_reply(
          proxy.as_ref(),
          &cookie_all,
          "Balas hanya dua huruf: OK",
          false,
          None,
          None,
        )
        .await;
        eprintln!("[smoke] xiaodou send_and_stream_reply => {:?}", reply);
      } else if pid.is_dot() {
        let dot_pdir = {
          let locked = self.inner.lock().await;
          locked.app_data_dir.join("profiles").join(&uuid)
        };
        let sess = crate::protocol_dot::resolve_session_info(&dot_pdir, proxy.as_ref(), &cookie_header).await;
        eprintln!("[smoke] dot resolve_session_info => {:?}", sess);
        let reply = crate::protocol_dot::send_and_stream_reply_with_profile(
          &dot_pdir,
          proxy.as_ref(),
          &cookie_header,
          "Balas hanya dua huruf: OK",
          None,
          None,
        )
        .await;
        eprintln!("[smoke] dot send_and_stream_reply => {:?}", reply);
      } else {
        let auth = crate::protocol_muse::auth_check(proxy.as_ref(), &cookie_header).await;
        eprintln!("[smoke] muse auth_check => {:?}", auth);
        let reply = crate::protocol_muse::send_and_stream_reply(
          proxy.as_ref(),
          &cookie_header,
          "Balas hanya dua huruf: OK",
          &[],
          None,
        )
        .await;
        eprintln!("[smoke] muse send_and_stream_reply => {:?}", reply);
      }
    }
    eprintln!("[smoke] done, exiting");
    app.exit(0);
  }

  #[allow(clippy::too_many_arguments)]
  pub(super) async fn run_group_member_turn(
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
  ) -> Option<String> {
    self
      .run_group_member_turn_inner(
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
        true,
      )
      .await
  }

  // Pin<Box<dyn Future + Send>>, bukan async fn (Pin<Box<impl Future>>):
  // fungsi ini meng-await dirinya sendiri (follow-up) dan dijalankan
  // di dalam tugas spawn; future impl yang rekursif tidak bisa
  // dibuktikan Send oleh compiler di titik spawn.
  #[allow(clippy::too_many_arguments)]
  pub(super) fn run_group_member_turn_inner<'a>(
    self: &'a Arc<Self>,
    app: &'a AppHandle,
    group_id: &'a str,
    member_key: &'a AccountKey,
    msg_id: &'a str,
    user_msg_id: &'a str,
    raw_user_content: &'a str,
    stage_instruction: Option<&'a str>,
    fallback_stage_instruction: Option<&'a str>,
    attachment: Option<&'a GroupAttachment>,
    hop_depth: u8,
    allow_read_followup: bool,
  ) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>,
  > {
    Box::pin(async move {
    // Batas konkurensi pekerja berlaku semua transport, bukan hanya
    // webview desktop: fan-out mention protokol/eksternal tanpa batas
    // menyaturasi CPU/jaringan dan membuat aplikasi hang. Hanya
    // giliran terluar yang mengambil permit (follow-up rekursif tidak,
    // agar tidak deadlock menunggu permit-nya sendiri).
    let _worker_permit = if allow_read_followup {
      match Arc::clone(&self.group_worker_semaphore).acquire_owned().await {
        Ok(permit) => Some(permit),
        Err(_) => return None,
      }
    } else {
      None
    };
    let stop_ver_at_start = self.group_stop_version(group_id);
    let transport = {
      let mut locked = self.inner.lock().await;
      let message = locked.store.group_chats.iter_mut().find(|group| group.id == group_id)?
        .messages.iter_mut().find(|message| message.id == msg_id)?;
      if message.status == GroupReplyStatus::Error
        && message.error.as_deref() == Some("已手动停止接力")
      {
        return None;
      }
      if message.task.is_none() {
        let mut task = GroupReplyTask::new(user_msg_id, raw_user_content, GroupTaskKind::Reply);
        task.instruction = stage_instruction.map(str::to_owned);
        task.fallback_instruction = fallback_stage_instruction.map(str::to_owned);
        task.attachment = attachment.cloned();
        message.task = Some(Box::new(task));
      }
      Self::resolve_member_transport_locked(&locked, member_key).await
    };

    let transport = match transport {
      Ok(t) => t,
      Err(err) => {
        self
          .update_group_message_state(
            app,
            group_id,
            msg_id,
            GroupReplyStatus::Error,
            None,
            Some(Some(err)),
            true,
          )
          .await;
        return None;
      }
    };

    let member_guard = if matches!(&transport, ResolvedMemberTransport::WebView { .. }) {
      let member_lock = {
        let mut locked = self.inner.lock().await;
        Arc::clone(locked.group_member_locks.entry(base_account_key(member_key)).or_default())
      };
      let guard = member_lock.lock_owned().await;
      let stopped_while_waiting = {
        let locked = self.inner.lock().await;
        let stopped = locked
          .store
          .group_chats
          .iter()
          .find(|group| group.id == group_id)
          .and_then(|group| group.messages.iter().find(|message| message.id == msg_id))
          .is_none_or(|message| {
            message.status == GroupReplyStatus::Error
              && message.error.as_deref() == Some("已手动停止接力")
          });
        stopped
      };
      if stopped_while_waiting {
        return None;
      }
      Some(guard)
    } else {
      None
    };
    let reply_opt = match transport {
      ResolvedMemberTransport::WebView { .. } => {
        let mut proto_done: Option<Option<String>> = None;
        if member_key.provider_id.is_hark()
          || member_key.provider_id.is_muse()
          || member_key.provider_id.is_cue()
          || member_key.provider_id.is_xiaodou()
          || member_key.provider_id.is_dot()
          || member_key.provider_id.is_gemini()
        {
          proto_done = self
            .try_protocol_member_turn(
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
            .await;
          if proto_done.is_none()
            && (member_key.provider_id.is_cue()
              || member_key.provider_id.is_xiaodou()
              || member_key.provider_id.is_gemini())
          {
            let msg = if member_key.provider_id.is_cue() {
              "Protokol native Cue gagal mulai, cek kredensial akun"
            } else if member_key.provider_id.is_gemini() {
              "Protokol native Gemini gagal mulai, cek cookie"
            } else {
              "Protokol native Xiaodou gagal mulai, cek cookie akun"
            };
            self
              .update_group_message_state(
                app,
                group_id,
                msg_id,
                GroupReplyStatus::Error,
                None,
                Some(Some(msg.to_string())),
                true,
              )
              .await;
            proto_done = Some(None);
          }
        }
        if let Some(res) = proto_done {
          res
        } else {
          #[cfg(desktop)]
          {
            {
              let mut locked = self.inner.lock().await;
              *locked
                .in_flight_group_members
                .entry(member_key.clone())
                .or_insert(0) += 1;
              Self::apply_desktop_layout_locked(app, &locked);
            }
            let reply = {
              self
                .execute_webview_member_turn(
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
            };

            {
              let mut locked = self.inner.lock().await;
              if let Some(cnt) = locked.in_flight_group_members.get_mut(member_key) {
                *cnt = cnt.saturating_sub(1);
                if *cnt == 0 {
                  locked.in_flight_group_members.remove(member_key);
                }
              }
              if let Some(entry) = locked.warm_pool.get_mut(member_key) {
                entry.last_used_ms = now_ms();
              }
              Self::apply_desktop_layout_locked(app, &locked);
            }
            reply
          }
          #[cfg(not(desktop))]
          {
            let _ = (fallback_stage_instruction, attachment);
            self
              .update_group_message_state(
                app,
                group_id,
                msg_id,
                GroupReplyStatus::Error,
                None,
                Some(Some("Grup mobile hanya mendukung anggota protokol langsung atau API; akun ini belum bisa kirim web di latar belakang".to_string())),
                true,
              )
              .await;
            None
          }
        }
      }
      ResolvedMemberTransport::OpenAiApi { agent }
      | ResolvedMemberTransport::LocalCli { agent } => {
        self
          .execute_external_member_turn(
            app,
            group_id,
            member_key,
            &agent,
            msg_id,
            user_msg_id,
            raw_user_content,
            stage_instruction,
            hop_depth,
          )
          .await
      }
    };
    drop(member_guard);

    // Hentikan selama giliran berjalan: jawaban yang sudah selesai
    // tetap dikembalikan ke rantai (rantai akan berhenti karena
    // stop_ver berubah), tetapi jangan spawn follow-up baru.
    if self.group_stop_version(group_id) != stop_ver_at_start {
      return reply_opt;
    }
    if let Some(ref reply_text) = reply_opt {
      if let Some(followup_prompt) = self
        .process_ai_note_actions_for_group(
          app,
          group_id,
          msg_id,
          reply_text,
          raw_user_content,
          allow_read_followup,
        )
        .await
      {
        if allow_read_followup {
          if let Some(followup_msg_id) = self
            .append_group_note_followup_message(app, group_id, msg_id, member_key, hop_depth)
            .await
          {
            let followup_res = self.run_group_member_turn_inner(
              app,
              group_id,
              member_key,
              &followup_msg_id,
              user_msg_id,
              raw_user_content,
              Some(followup_prompt.as_str()),
              None,
              None,
              hop_depth,
              false,
            )
            .await;
            if followup_res.is_some() {
              return followup_res;
            }
          }
        }
      }
      if !member_key.provider_id.is_external() {
        if let Some((followup_prompt, followup_atts, aborted)) = self
          .process_desktop_actions_for_group(app, group_id, member_key, msg_id, reply_text)
          .await
        {
          if aborted {
            let combined = format!("{reply_text}\n\n---\n{followup_prompt}");
            self
              .update_group_message_state(
                app,
                group_id,
                msg_id,
                GroupReplyStatus::Done,
                Some(combined),
                Some(None),
                true,
              )
              .await;
          } else if allow_read_followup {
            if let Some(followup_msg_id) = self
            .append_group_desktop_followup_message(
              app,
              group_id,
              msg_id,
              member_key,
              hop_depth,
              "Operasi desktop selesai, menunggu lanjut…",
            )
            .await
          {
            crate::desktop_tools::push_group_followup_attachments(
              followup_msg_id.clone(),
              followup_atts,
            );
            let followup_res = self.run_group_member_turn_inner(
              app,
              group_id,
              member_key,
              &followup_msg_id,
              user_msg_id,
              raw_user_content,
              Some(followup_prompt.as_str()),
              None,
              None,
              hop_depth,
              false,
            )
            .await;
            if followup_res.is_some() {
              return followup_res;
            }
            }
          }
        }
      }
    }

    reply_opt
    })
  }

  #[allow(clippy::too_many_arguments)]
  pub(super) async fn execute_external_member_turn(
    self: &Arc<Self>,
    app: &AppHandle,
    group_id: &str,
    member_key: &AccountKey,
    agent: &ExternalAgentRecord,
    msg_id: &str,
    user_msg_id: &str,
    raw_user_content: &str,
    stage_instruction: Option<&str>,
    hop_depth: u8,
  ) -> Option<String> {
    if !self
      .update_group_message_state(
        app,
        group_id,
        msg_id,
        GroupReplyStatus::Sending,
        None,
        Some(None),
        false,
      )
      .await
    {
      return None;
    }

    let Some((system_section, user_section, full_prompt, _, _)) = self
      .build_turn_prompt_for_member(
        group_id,
        member_key,
        0,
        msg_id,
        user_msg_id,
        raw_user_content,
        stage_instruction,
        hop_depth,
      )
      .await
    else {
      return None;
    };

    let should_attach_uploads = self
      .should_attach_user_uploads_for_msg(group_id, msg_id, hop_depth, false)
      .await;
    let turn_atts = if should_attach_uploads {
      self
        .load_user_turn_attachments(app, group_id, user_msg_id, msg_id, member_key)
        .await
    } else {
      TurnAttachments::default()
    };
    let user_uploads_with_paths = &turn_atts.uploads;
    // Peringatan batas/kegagalan lampiran: catatan sistem terpisah,
    // bukan balasan anggota dan tidak ikut cermin Telegram.
    if let Some(notice) =
      Self::attachment_notice(&turn_atts.failures, &turn_atts.blocked_owner)
    {
      self
        .append_group_attachment_system_note(app, group_id, user_msg_id, &[notice])
        .await;
    }

    if !self
      .update_group_message_state(
        app,
        group_id,
        msg_id,
        GroupReplyStatus::Streaming,
        None,
        Some(None),
        false,
      )
      .await
    {
      return None;
    }

    let (prog_tx, mut prog_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let mgr_prog = Arc::clone(self);
    let app_prog = app.clone();
    let gid_prog = group_id.to_string();
    let mid_prog = msg_id.to_string();
    let fwd_handle = tauri::async_runtime::spawn(async move {
      // Coalesce partial basi: provider bisa emit puluhan/detik/anggota;
      // memproses semuanya berurutan membuat backlog O(n^2) dan hang
      // berlanjut sesudah jawaban selesai. Ambil terbaru, maks ~8x/detik.
      let mut last_emit = std::time::Instant::now()
        .checked_sub(std::time::Duration::from_secs(1))
        .unwrap_or_else(std::time::Instant::now);
      let mut latest: Option<String> = None;
      while let Some(partial) = prog_rx.recv().await {
        latest = Some(partial);
        if last_emit.elapsed() >= std::time::Duration::from_millis(120) {
          if let Some(txt) = latest.take() {
            last_emit = std::time::Instant::now();
            let _ = mgr_prog
              .update_group_message_state(
                &app_prog,
                &gid_prog,
                &mid_prog,
                GroupReplyStatus::Streaming,
                Some(txt),
                None,
                false,
              )
              .await;
          }
        }
      }
      if let Some(txt) = latest {
        let _ = mgr_prog
          .update_group_message_state(
            &app_prog,
            &gid_prog,
            &mid_prog,
            GroupReplyStatus::Streaming,
            Some(txt),
            None,
            false,
          )
          .await;
      }
    });

    #[cfg_attr(not(desktop), allow(unused_variables))]
    let (cu_settings, mcp_servers) = {
      let guard = self.inner.lock().await;
      (
        guard.store.settings.computer_use.clone(),
        guard.store.settings.mcp_servers.clone(),
      )
    };
    let result = match agent.kind {
      ExternalAgentKind::OpenaiApi => {
        let uploads_only: Vec<crate::protocol_client::DirectUploadAttachment> = user_uploads_with_paths
          .iter()
          .map(|(att, _)| att.clone())
          .collect();
        #[cfg(desktop)]
        {
          let include_desktop_tools = agent.enable_computer_use && cu_settings.enabled;
          let has_enabled_mcp = mcp_servers.iter().any(|s| s.enabled);
          if include_desktop_tools || has_enabled_mcp {
            let app_prog_ev = app.clone();
            let agent_name_ev = agent.name.clone();
            let prog_tx_loop = prog_tx.clone();
            let mgr_ap = Arc::clone(self);
            let app_ap = app.clone();
            let gid_ap = group_id.to_string();
            let mid_ap = msg_id.to_string();
            let loop_res = group_transport::execute_openai_computer_use_loop(
              agent,
              &system_section,
              &user_section,
              &uploads_only,
              &cu_settings,
              &mcp_servers,
              include_desktop_tools,
              move |step, max_steps, action, partial| {
                let _ = app_prog_ev.emit(
                  "desktop-control-progress",
                  crate::desktop_tools::DesktopControlProgress {
                    active: true,
                    step,
                    max_steps,
                    action,
                    target_name: agent_name_ev.clone(),
                  },
                );
                if !partial.trim().is_empty() {
                  let _ = prog_tx_loop.send(partial);
                }
              },
              move |req| {
                let mgr_in = Arc::clone(&mgr_ap);
                let app_in = app_ap.clone();
                let gid_in = gid_ap.clone();
                let mid_in = mid_ap.clone();
                Box::pin(async move {
                  let rx =
                    crate::desktop_tools::register_approval_waiter(req.approval_id.clone());
                  let _ = mgr_in
                    .update_group_message_approval_state(
                      &app_in,
                      &gid_in,
                      &mid_in,
                      GroupReplyStatus::WaitingApproval,
                      None,
                      Some(None),
                      Some(Some(req)),
                      true,
                    )
                    .await;
                  Ok(rx.await.unwrap_or_else(|_| "deny".to_string()))
                })
              },
            )
            .await;
            let _ = app.emit(
              "desktop-control-progress",
              crate::desktop_tools::DesktopControlProgress {
                active: false,
                step: 0,
                max_steps: 0,
                action: String::new(),
                target_name: String::new(),
              },
            );
            loop_res
          } else {
            group_transport::execute_openai_api_turn_with_attachments(
              agent,
              &system_section,
              &user_section,
              &uploads_only,
              |partial| {
                let _ = prog_tx.send(partial);
              },
            )
            .await
          }
        }
        #[cfg(not(desktop))]
        {
          let _ = (&cu_settings, &mcp_servers);
          group_transport::execute_openai_api_turn_with_attachments(
            agent,
            &system_section,
            &user_section,
            &uploads_only,
            |partial| {
              let _ = prog_tx.send(partial);
            },
          )
          .await
        }
      }
      ExternalAgentKind::LocalCli => {
        #[cfg(desktop)]
        {
          let cli_prompt = if user_uploads_with_paths.is_empty() {
            full_prompt
          } else {
            let file_notes = user_uploads_with_paths
              .iter()
              .map(|(att, path)| {
                format!(
                  "[Berkas lokal pengguna: {} ({}, {})]",
                  path.display(),
                  att.name,
                  att.mime_type
                )
              })
              .collect::<Vec<_>>()
              .join("\n");
            format!("{full_prompt}\n\n{file_notes}")
          };
          group_transport::execute_local_cli_turn(agent, &cli_prompt, |partial| {
            let _ = prog_tx.send(partial);
          })
          .await
        }
        #[cfg(not(desktop))]
        {
          let _ = (&full_prompt, &user_uploads_with_paths);
          Err("Mobile belum mendukung anggota CLI lokal".to_string())
        }
      }
    };

    drop(prog_tx);
    let _ = fwd_handle.await;

    match result {
      Ok(final_text) => {
        let dummy_pid = ProviderId::parse("api").unwrap_or_else(ProviderId::muse);
        let (clean_text, ext_media) = self
          .prepare_reply_text_and_media(final_text, Vec::new(), &dummy_pid, None, "")
          .await;
        let media_job = ext_media.clone();
        if !ext_media.is_empty() {
          self
            .update_group_message_media(app, group_id, msg_id, ext_media)
            .await;
        }
        // OpenAI API menerima lampiran; CLI lokal menerima jalur berkas.
        if !turn_atts.shared_file_ids.is_empty() {
          self
            .mark_shared_files_opened(app, group_id, member_key, &turn_atts.shared_file_ids)
            .await;
        }
        // Peringatan lampiran sudah dicatat sebagai catatan sistem
        // terpisah; teks balasan anggota tetap bersih.
        let updated_done = self
          .update_group_message_state(
            app,
            group_id,
            msg_id,
            GroupReplyStatus::Done,
            Some(clean_text.clone()),
            Some(None),
            true,
          )
          .await;
        if updated_done {
          self.spawn_group_media_background_cache(
            app,
            group_id,
            msg_id,
            dummy_pid.clone(),
            None,
            String::new(),
            media_job,
          );
          Some(clean_text)
        } else {
          None
        }
      }
      Err(err_msg) => {
        self
          .update_group_message_state(
            app,
            group_id,
            msg_id,
            GroupReplyStatus::Error,
            None,
            Some(Some(err_msg)),
            true,
          )
          .await;
        None
      }
    }
  }

  #[cfg(desktop)]
  pub(super) async fn wake_and_settle_group_webview(wv: &tauri::Webview) {
    let wake_js = r#"(() => {
      try {
        window.dispatchEvent(new Event('focus'));
        document.dispatchEvent(new Event('visibilitychange'));
        window.dispatchEvent(new PageTransitionEvent('pageshow', { persisted: true }));
        const txt = (document.body && document.body.innerText) || '';
        const connecting = /(?:正在连接|连接中|正在预热|预热中|正在启动|初始化中|Connecting|Reconnecting|Warming up|Starting|离线|重连中)/i.test(txt.slice(0, 900));
        return JSON.stringify({ connecting });
      } catch (_) {
        return JSON.stringify({ connecting: false });
      }
    })()"#;
    let first = Self::eval_json_callback(wv, wake_js).await;
    tokio::time::sleep(std::time::Duration::from_millis(380)).await;
    if first
      .and_then(|v| v.get("connecting").and_then(|b| b.as_bool()))
      .unwrap_or(false)
    {
      for _ in 0..18 {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let still = Self::eval_json_callback(wv, wake_js)
          .await
          .and_then(|v| v.get("connecting").and_then(|b| b.as_bool()))
          .unwrap_or(false);
        if !still {
          break;
        }
      }
    }
  }

  #[cfg(desktop)]
  pub(super) async fn discard_hung_group_webview(&self, app: &AppHandle, group_id: &str, key: &AccountKey) {
    let mut locked = self.inner.lock().await;
    locked
      .group_context_synced
      .remove(&(group_id.to_string(), key.clone()));
    if locked.active_slot.as_ref().map(|s| &s.account_key) != Some(key) {
      if let Some(entry) = locked.warm_pool.remove(key) {
        Self::close_warm_entry(app, entry);
      }
    }
  }

  /// Tempel berkas di WebView; kembalikan nama berkas yang GAGAL
  /// ditempel/terkonfirmasi (kosong = semua berhasil). Kegagalan
  /// tidak boleh diabaikan pemanggil.
  #[cfg(desktop)]
  pub(super) async fn try_attach_binary_files_in_webview(
    wv: &tauri::Webview,
    adapter: &SiteAdapterConfig,
    uploads: &[crate::protocol_client::DirectUploadAttachment],
  ) -> Vec<String> {
    if uploads.is_empty() {
      return Vec::new();
    }
    use base64::Engine as _;
    let mut failed: Vec<String> = Vec::new();
    let mut ready_uploads: Vec<crate::protocol_client::DirectUploadAttachment> = Vec::new();
    for att in uploads {
      if !att.data_base64.trim().is_empty() {
        if att.data_base64.len() <= 70_000_000 {
          ready_uploads.push(att.clone());
        } else {
          failed.push(format!("{}: terlalu besar untuk ditempel di WebView", att.name));
        }
        continue;
      }
      let loaded = att
        .local_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|lp| {
          let meta = std::fs::metadata(lp).ok()?;
          if !meta.is_file() || meta.len() > 50 * 1024 * 1024 {
            return None;
          }
          std::fs::read(lp).ok()
        });
      match loaded {
        Some(bytes) => {
          let mut cloned = att.clone();
          cloned.data_base64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
          cloned.size = bytes.len();
          ready_uploads.push(cloned);
        }
        None => failed.push(format!(
          "{}: berkas lokal hilang/terlalu besar, gagal ditempel di WebView",
          att.name
        )),
      }
    }
    if ready_uploads.is_empty() {
      return failed;
    }

    let total_b64: usize = ready_uploads.iter().map(|u| u.data_base64.len()).sum();
    if ready_uploads.len() > 1 && total_b64 <= 36_000_000 {
      let batch_js = build_group_attach_binary_files_js(adapter, &ready_uploads);
      let dispatched = Self::eval_json_callback(wv, &batch_js)
        .await
        .and_then(|v| v.get("dispatched").and_then(|b| b.as_bool()))
        .unwrap_or(false);
      if dispatched {
        let last_name = ready_uploads
          .last()
          .map(|u| u.name.as_str())
          .unwrap_or("");
        let check_js = build_group_check_attached_js(adapter, last_name);
        let mut confirmed = false;
        for _ in 0..12 {
          tokio::time::sleep(std::time::Duration::from_millis(450)).await;
          if Self::eval_json_callback(wv, &check_js)
            .await
            .and_then(|v| v.get("ready").and_then(|b| b.as_bool()))
            .unwrap_or(false)
          {
            confirmed = true;
            break;
          }
        }
        if !confirmed {
          for att in &ready_uploads {
            failed.push(format!(
              "{}: tempelan WebView tidak terkonfirmasi tampil",
              att.name
            ));
          }
        }
        return failed;
      }
    }

    for att in &ready_uploads {
      let attach_js = build_group_attach_binary_file_js(adapter, att);
      let dispatched = Self::eval_json_callback(wv, &attach_js)
        .await
        .and_then(|v| v.get("dispatched").and_then(|b| b.as_bool()))
        .unwrap_or(false);
      if !dispatched {
        failed.push(format!("{}: gagal ditempel di WebView", att.name));
        continue;
      }
      let check_js = build_group_check_attached_js(adapter, &att.name);
      let mut confirmed = false;
      for _ in 0..8 {
        tokio::time::sleep(std::time::Duration::from_millis(450)).await;
        if Self::eval_json_callback(wv, &check_js)
          .await
          .and_then(|v| v.get("ready").and_then(|b| b.as_bool()))
          .unwrap_or(false)
        {
          confirmed = true;
          break;
        }
      }
      if !confirmed {
        failed.push(format!(
          "{}: tempelan WebView tidak terkonfirmasi tampil",
          att.name
        ));
      }
    }
    failed
  }

  #[cfg(desktop)]
  pub(super) async fn try_attach_file_in_webview(
    wv: &tauri::Webview,
    adapter: &SiteAdapterConfig,
    attachment: &GroupAttachment,
  ) -> bool {
    let attach_js = build_group_attach_file_js(adapter, attachment);
    let dispatched = Self::eval_json_callback(wv, &attach_js)
      .await
      .and_then(|v| v.get("dispatched").and_then(|b| b.as_bool()))
      .unwrap_or(false);
    if !dispatched {
      return false;
    }
    let check_js = build_group_check_attached_js(adapter, &attachment.filename);
    for _ in 0..6 {
      tokio::time::sleep(std::time::Duration::from_millis(400)).await;
      if Self::eval_json_callback(wv, &check_js)
        .await
        .and_then(|v| v.get("ready").and_then(|b| b.as_bool()))
        .unwrap_or(false)
      {
        return true;
      }
    }
    false
  }

  #[cfg(desktop)]
  pub(super) async fn extract_hark_expanded_card_if_needed(
    &self,
    wv: &tauri::Webview,
    preview_text: &str,
  ) -> String {
    let click_js = build_hark_click_preview_card_js(preview_text);
    let Some(click_res) = Self::eval_json_callback(wv, &click_js).await else {
      return preview_text.to_string();
    };
    if !click_res
      .get("clicked")
      .and_then(|v| v.as_bool())
      .unwrap_or(false)
    {
      return preview_text.to_string();
    }

    let intro_prefix = click_res
      .get("introPrefix")
      .and_then(|v| v.as_str())
      .unwrap_or("")
      .trim()
      .to_string();
    let card_preview = click_res
      .get("cardPreview")
      .and_then(|v| v.as_str())
      .unwrap_or(preview_text)
      .trim()
      .to_string();

    tokio::time::sleep(std::time::Duration::from_millis(700)).await;
    let read_js = build_hark_read_expanded_js(&card_preview);
    let mut best_expanded = String::new();
    let mut stable_hits = 0usize;
    for _ in 0..8 {
      if let Some(res) = Self::eval_json_callback(wv, &read_js).await {
        let cur = res
          .get("text")
          .and_then(|v| v.as_str())
          .map(Self::clean_extracted_reply_text)
          .unwrap_or_default();
        if cur.chars().count() > card_preview.chars().count() + 24 {
          if cur == best_expanded {
            stable_hits += 1;
            if stable_hits >= 1 {
              break;
            }
          } else {
            best_expanded = cur;
            stable_hits = 0;
          }
        }
      }
      tokio::time::sleep(std::time::Duration::from_millis(350)).await;
    }

    let _ = Self::eval_json_callback(wv, &build_hark_close_expanded_js()).await;
    tokio::time::sleep(std::time::Duration::from_millis(350)).await;

    if best_expanded.chars().count() <= card_preview.chars().count() + 24 {
      return preview_text.to_string();
    }
    if intro_prefix.is_empty() {
      best_expanded
    } else if best_expanded.starts_with(&intro_prefix) {
      best_expanded
    } else {
      format!("{intro_prefix}\n\n{best_expanded}")
    }
  }

  #[cfg(desktop)]
  #[allow(clippy::too_many_arguments)]
  pub(super) async fn execute_webview_member_turn(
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
  ) -> Option<String> {
    if !self
      .update_group_message_state(
        app,
        group_id,
        msg_id,
        GroupReplyStatus::Sending,
        None,
        Some(None),
        false,
      )
      .await
    {
      return None;
    }

    let (wv, view_instance_id) =
      match self.ensure_group_member_webview_ready(app, member_key).await {
        Ok(pair) => pair,
        Err(err) => {
          self
            .update_group_message_state(
              app,
              group_id,
              msg_id,
              GroupReplyStatus::Error,
              Some(String::new()),
              Some(Some(err)),
              true,
            )
            .await;
          return None;
        }
      };

    self
      .prepare_group_member_thread(group_id, member_key, &wv)
      .await;

    {
      Self::wake_and_settle_group_webview(&wv).await;

      let Some((_, _, prompt_text, mut fingerprint, mut context_ids)) = self
        .build_turn_prompt_for_member(
          group_id,
          member_key,
          view_instance_id,
          msg_id,
          user_msg_id,
          raw_user_content,
          stage_instruction,
          hop_depth,
        )
        .await
      else {
        return None;
      };

      let (adapter, pre_send_norm) = {
        let locked = self.inner.lock().await;
        let app_data_dir = locked.app_data_dir.clone();
        let url_opt = wv.url().ok();
        let host = url_opt
          .as_ref()
          .and_then(|u| u.host_str())
          .unwrap_or("")
          .to_string();
        let pre = url_opt.as_ref().map(Self::normalize_url_for_thread);
        (
          site_adapters::resolve_adapter_for_host(&app_data_dir, &host),
          pre,
        )
      };

      let mut effective_prompt_text = prompt_text;
      // Penanda kegagalan lampiran WebView sebagai catatan sistem
      // terpisah, bukan ditempel ke balasan anggota/cermin Telegram.
      let mut attachment_notices: Vec<String> = Vec::new();
      let mut webview_shared_ids: Vec<String> = Vec::new();
      if let Some(att) = attachment {
        let attached_ok = Self::try_attach_file_in_webview(&wv, &adapter, att).await;
        if !attached_ok {
          attachment_notices.push(format!(
            "⚠️ Lampiran {} gagal ditempel di WebView; yang terkirim hanya teks{}",
            att.filename,
            if fallback_stage_instruction.is_some() {
              " (isi bahan disertakan sebagai teks)"
            } else {
              ""
            }
          ));
          if let Some(fb_stage) = fallback_stage_instruction {
            if let Some((_, _, fb_prompt, fb_fingerprint, fb_context_ids)) = self
              .build_turn_prompt_for_member(
                group_id,
                member_key,
                view_instance_id,
                msg_id,
                user_msg_id,
                raw_user_content,
                Some(fb_stage),
                hop_depth,
              )
              .await
            {
              effective_prompt_text = fb_prompt;
              fingerprint = fb_fingerprint;
              context_ids = fb_context_ids;
            }
          }
        }
      } else if self
        .should_attach_user_uploads_for_msg(group_id, msg_id, hop_depth, false)
        .await
      {
        let turn_atts = self
          .load_user_turn_attachments(app, group_id, user_msg_id, msg_id, member_key)
          .await;
        if let Some(notice) =
          Self::attachment_notice(&turn_atts.failures, &turn_atts.blocked_owner)
        {
          attachment_notices.push(notice);
        }
        let uploads: Vec<crate::protocol_client::DirectUploadAttachment> = turn_atts
          .uploads
          .iter()
          .map(|(att, _)| att.clone())
          .collect();
        if !uploads.is_empty() {
          let failed = Self::try_attach_binary_files_in_webview(&wv, &adapter, &uploads).await;
          if failed.is_empty() {
            webview_shared_ids = turn_atts.shared_file_ids.clone();
          } else {
              attachment_notices.push(format!(
              "⚠️ Lampiran tidak terkirim sebagai berkas: {}",
              failed.join("; ")
            ));
          }
        }
      }
      self
        .append_group_attachment_system_note(app, group_id, user_msg_id, &attachment_notices)
        .await;

      if let Err(error) = self.store_group_submission(
        group_id, msg_id, None, true, Some(&effective_prompt_text), None,
      ).await {
        self.update_group_message_state(
          app, group_id, msg_id, GroupReplyStatus::Error, None, Some(Some(error)), true,
        ).await;
        return None;
      }
      let send_js = build_group_send_js(&adapter, msg_id, &effective_prompt_text);
      let mut send_res_opt = None;
      for attempt in 0..24 {
        let Some(send_res) = Self::eval_json_callback(&wv, &send_js).await else {
          break;
        };
        let ok = send_res.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
        let status_str = send_res.get("status").and_then(|v| v.as_str()).unwrap_or("error");
        if ok || status_str != "no_composer" || attempt == 23 {
          send_res_opt = Some(send_res);
          break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
      }
      {
        let should_refocus_manager = {
          let locked = self.inner.lock().await;
          locked.active_slot.is_none() && self.main_window_focused.load(Ordering::Relaxed)
        };
        if should_refocus_manager {
          if let Some(mgr_wv) = app.get_webview("manager") {
            let _ = mgr_wv.set_focus();
          }
        }
      }
      if let Some(send_res) = send_res_opt.filter(|result| result.get("ok").and_then(|v| v.as_bool()) != Some(true)) {
        let status_str = send_res.get("status").and_then(|v| v.as_str()).unwrap_or("error");
        if matches!(status_str, "no_composer" | "logged_out" | "needs_auth" | "page_error") {
          let _ = self.store_group_submission(group_id, msg_id, None, false, None, None).await;
        }
        let err_msg = send_res
          .get("error")
          .and_then(|v| v.as_str())
          .filter(|error| !error.trim().is_empty())
          .unwrap_or("Gagal mengirim pesan ke akun ini")
          .to_string();
        let final_status = if status_str == "logged_out" || status_str == "needs_auth" {
          self
            .apply_logged_out_state(app, member_key.clone(), view_instance_id)
            .await;
          GroupReplyStatus::NeedsAuth
        } else if status_str == "page_error" {
          self
            .apply_page_error_state(app, member_key.clone(), view_instance_id, err_msg.clone())
            .await;
          GroupReplyStatus::Error
        } else {
          GroupReplyStatus::Error
        };
        self
          .update_group_message_state(
            app,
            group_id,
            msg_id,
            final_status,
            Some(String::new()),
            Some(Some(err_msg)),
            true,
          )
          .await;
        return None;
      }

      if !self
        .update_group_message_state(
          app,
          group_id,
          msg_id,
          GroupReplyStatus::Streaming,
          Some(String::new()),
          Some(None),
          false,
        )
        .await
      {
        return None;
      }

      let poll_js = build_group_poll_js(&adapter, msg_id);
      let mut last_pushed_text = String::new();
      let mut last_pushed_is_transient = false;
      let mut poll_eval_misses = 0usize;
      let mut delivered_context = Some(context_ids);
      for _ in 0..420 {
        tokio::time::sleep(std::time::Duration::from_millis(450)).await;
        let res = match Self::eval_json_callback(&wv, &poll_js).await {
          Some(v) => {
            poll_eval_misses = 0;
            v
          }
          None => {
            poll_eval_misses += 1;
            if app.get_webview(wv.label()).is_some() && poll_eval_misses < 6 {
              continue;
            }
            self.discard_hung_group_webview(app, group_id, member_key).await;
            self
              .update_group_message_state(
                app,
                group_id,
                msg_id,
                GroupReplyStatus::Error,
                Some(if last_pushed_is_transient {
                  String::new()
                } else {
                  last_pushed_text
                }),
                Some(Some("Tampilan halaman ditutup/disegarkan, koneksi terputus".to_string())),
                true,
              )
              .await;
            return None;
          }
        };

        let state = res.get("state").and_then(|v| v.as_str()).unwrap_or("streaming");
        let is_transient = res.get("transient").and_then(|v| v.as_bool()).unwrap_or(false);
        let raw_text = res
          .get("text")
          .and_then(|v| v.as_str())
          .unwrap_or("")
          .trim()
          .to_string();
        let text = if is_transient {
          raw_text
        } else {
          Self::clean_extracted_reply_text(&raw_text)
        };
        let err_opt = res
          .get("error")
          .and_then(|v| v.as_str())
          .map(|s| s.trim().to_string())
          .filter(|s| !s.is_empty());
        if state == "done" || (!is_transient && !text.is_empty() && state == "streaming") {
          if let Some(context_ids) = delivered_context.take() {
            self
              .record_group_context_delivery(group_id, member_key, msg_id, view_instance_id, fingerprint, context_ids)
              .await;
          }
        }

        match state {
          "stalled_retry" => {
            self
              .update_group_message_state(
                app,
                group_id,
                msg_id,
                GroupReplyStatus::Error,
                Some(String::new()),
                Some(Some("Pesan belum terkirim dari halaman, cek jaringan di halaman akun lalu coba lagi".to_string())),
                true,
              )
              .await;
            return None;
          }
          "done" => {
            let mut final_text = if !text.is_empty() {
              text
            } else if !last_pushed_is_transient {
              last_pushed_text
            } else {
              String::new()
            };
            if adapter.id == "hark" && !final_text.trim().is_empty() {
              final_text = self.extract_hark_expanded_card_if_needed(&wv, &final_text).await;
            }
            let collected_media: Vec<GroupMediaAttachment> = res
              .get("media")
              .and_then(|v| v.as_array())
              .map(|arr| {
                arr
                  .iter()
                  .filter_map(|item| {
                    let url = item.get("url")?.as_str()?.trim();
                    if url.is_empty() {
                      return None;
                    }
                    let mime_type = item
                      .get("mimeType")
                      .and_then(|v| v.as_str())
                      .map(ToString::to_string);
                    let name = item
                      .get("name")
                      .and_then(|v| v.as_str())
                      .map(ToString::to_string);
                    let raw_kind = item
                      .get("kind")
                      .and_then(|v| v.as_str())
                      .unwrap_or("file");
                    let kind = crate::protocol_client::classify_media_kind(
                      url,
                      mime_type.as_deref(),
                      name.as_deref(),
                    );
                    let final_kind = if raw_kind != "file" { raw_kind } else { kind };
                    Some(GroupMediaAttachment {
                      kind: final_kind.to_string(),
                      url: url.to_string(),
                      mime_type,
                      name,
                      local_path: None,
                      text_preview: None,
                      size_bytes: None,
                      sync_blob_sha256: None,
                    })
                  })
                  .collect()
              })
              .unwrap_or_default();
            let base_key = base_account_key(member_key);
            let proxy_url = {
              let locked = self.inner.lock().await;
              Self::find_group_member_account_locked(&locked, member_key)
                .and_then(|acc| Self::resolve_account_effective_proxy(&locked.store, acc).ok().flatten())
            };
            let cookie_header = self
              .read_protocol_cookie_header_for_key(app, &base_key)
              .await
              .unwrap_or_default();
            let (clean_text, cached_media) = self
              .prepare_reply_text_and_media(
                final_text,
                collected_media,
                &base_key.provider_id,
                proxy_url.as_ref(),
                &cookie_header,
              )
              .await;
            let media_job = cached_media.clone();
            if !cached_media.is_empty() {
              self
                .update_group_message_media(app, group_id, msg_id, cached_media)
                .await;
            }
            if !webview_shared_ids.is_empty() {
              self
                .mark_shared_files_opened(app, group_id, member_key, &webview_shared_ids)
                .await;
            }
            // Peringatan lampiran sudah dicatat sebagai catatan
            // sistem terpisah; teks balasan anggota tetap bersih.
            let updated_done = self
              .update_group_message_state(
                app,
                group_id,
                msg_id,
                GroupReplyStatus::Done,
                Some(clean_text.clone()),
                Some(None),
                true,
              )
              .await;
            if !updated_done {
              return None;
            }
            self.spawn_group_media_background_cache(
              app,
              group_id,
              msg_id,
              base_key.provider_id.clone(),
              proxy_url.clone(),
              cookie_header.clone(),
              media_job,
            );
            let final_text = clean_text;
            self
              .persist_group_thread_binding(
                app,
                group_id,
                member_key,
                pre_send_norm.as_deref(),
                &wv,
                &adapter,
              )
              .await;
            return Some(final_text);
          }
          "waiting_approval" => {
            let ap_val = res.get("approval").cloned().unwrap_or(serde_json::Value::Null);
            let kind = ap_val
              .get("kind")
              .and_then(|v| v.as_str())
              .unwrap_or("webview_click")
              .to_string();
            let input_mode = ap_val
              .get("inputMode")
              .and_then(|v| v.as_str())
              .map(ToString::to_string);
            let input_placeholder = ap_val
              .get("inputPlaceholder")
              .and_then(|v| v.as_str())
              .map(ToString::to_string);
            let summary = ap_val
              .get("summary")
              .and_then(|v| v.as_str())
              .map(|s| s.trim().to_string())
              .filter(|s| !s.is_empty())
              .unwrap_or_else(|| "Halaman perlu otorisasi/konfirmasi untuk lanjut".to_string());
            let mut options: Vec<DirectApprovalOption> = ap_val
              .get("options")
              .and_then(|v| v.as_array())
              .map(|arr| {
                arr
                  .iter()
                  .filter_map(|o| {
                    Some(DirectApprovalOption {
                      label: o.get("label")?.as_str()?.to_string(),
                      decision: o.get("decision")?.as_str()?.to_string(),
                      destructive: o.get("destructive").and_then(|v| v.as_bool()).unwrap_or(false),
                    })
                  })
                  .collect()
              })
              .unwrap_or_default();
            if options.is_empty() {
              options.push(DirectApprovalOption {
                label: "Lanjut".to_string(),
                decision: "click:allow".to_string(),
                destructive: false,
              });
            }
            let partial_opt = if !text.is_empty() {
              Some(text.clone())
            } else if !last_pushed_is_transient && !last_pushed_text.is_empty() {
              Some(last_pushed_text.clone())
            } else {
              None
            };
            let req = DirectApprovalRequest {
              provider: kind.clone(),
              approval_id: msg_id.to_string(),
              conversation_id: None,
              dispatch_id: None,
              display_hint: None,
              message_revision: None,
              allow_always_scope: None,
              input_mode,
              input_placeholder,
              summary,
              options,
            };
            let (tx, rx) = tokio::sync::oneshot::channel::<(String, Option<String>)>();
            if let Ok(mut map) = self.group_webview_interactions.lock() {
              map.insert(msg_id.to_string(), tx);
            }
            let updated_wait = self
              .update_group_message_approval_state(
                app,
                group_id,
                msg_id,
                GroupReplyStatus::WaitingApproval,
                partial_opt,
                Some(None),
                Some(Some(req)),
                true,
              )
              .await;
            if !updated_wait {
              if let Ok(mut map) = self.group_webview_interactions.lock() {
                map.remove(msg_id);
              }
              return None;
            }
            let wait_res = tokio::time::timeout(std::time::Duration::from_secs(600), rx).await;
            if let Ok(mut map) = self.group_webview_interactions.lock() {
              map.remove(msg_id);
            }
            match wait_res {
              Ok(Ok((decision, input_text))) => {
                if kind == "webview_input" && decision == "deny" {
                  self
                    .update_group_message_state(
                      app,
                      group_id,
                      msg_id,
                      GroupReplyStatus::Error,
                      None,
                      Some(Some("Masukan interaksi dibatalkan".to_string())),
                      true,
                    )
                    .await;
                  return None;
                }
                let act_js = build_webview_interaction_js(&kind, &decision, input_text.as_deref());
                let _ = Self::eval_json_callback(&wv, &act_js).await;
                self
                  .update_group_message_state(
                    app,
                    group_id,
                    msg_id,
                    GroupReplyStatus::Streaming,
                    None,
                    Some(None),
                    false,
                  )
                  .await;
                tokio::time::sleep(std::time::Duration::from_millis(700)).await;
                continue;
              }
              _ => {
                self
                  .update_group_message_state(
                    app,
                    group_id,
                    msg_id,
                    GroupReplyStatus::Error,
                    None,
                    Some(Some("Menunggu konfirmasi timeout, coba lagi/proses di web".to_string())),
                    true,
                  )
                  .await;
                return None;
              }
            }
          }
          "needs_auth" => {
            let final_text = if !text.is_empty() {
              text
            } else if !last_pushed_is_transient {
              last_pushed_text
            } else {
              String::new()
            };
            self
              .update_group_message_state(
                app,
                group_id,
                msg_id,
                GroupReplyStatus::NeedsAuth,
                Some(final_text),
                Some(Some(
                  err_opt.unwrap_or_else(|| "Popup otorisasi terdeteksi, klik izinkan di halaman akun".to_string()),
                )),
                true,
              )
              .await;
            return None;
          }
          "error" => {
            let final_text = if !text.is_empty() {
              text
            } else if !last_pushed_is_transient {
              last_pushed_text
            } else {
              String::new()
            };
            self
              .update_group_message_state(
                app,
                group_id,
                msg_id,
                GroupReplyStatus::Error,
                Some(final_text),
                Some(Some(err_opt.unwrap_or_else(|| "Gagal membuat balasan".to_string()))),
                true,
              )
              .await;
            return None;
          }
          _ => {
            if !is_transient && !text.is_empty() && text != last_pushed_text {
              last_pushed_text = text.clone();
              last_pushed_is_transient = false;
              if !self
                .update_group_message_state(
                  app,
                  group_id,
                  msg_id,
                  GroupReplyStatus::Streaming,
                  Some(text),
                  None,
                  false,
                )
                .await
              {
                return None;
              }
            }
          }
        }
      }

      if !last_pushed_text.is_empty() && !last_pushed_is_transient {
        self
          .update_group_message_state(
            app,
            group_id,
            msg_id,
            GroupReplyStatus::Error,
            Some(last_pushed_text),
            Some(Some("Balasan belum selesai, sinkronkan permintaan asal".to_string())),
            true,
          )
          .await;
        return None;
      }
    }

    self
      .update_group_message_state(
        app,
        group_id,
        msg_id,
        GroupReplyStatus::Error,
        Some(String::new()),
        Some(Some("Menunggu balasan timeout, cek halaman akun".to_string())),
        true,
      )
      .await;
    None
  }

  #[cfg_attr(not(desktop), allow(dead_code))]
  pub(super) fn select_a2a_relay_targets(
    reply_text: &str,
    speaker: &AccountKey,
    eligible_members: &[(AccountKey, String)],
    visited: &[AccountKey],
    max_per_hop: usize,
    allow_return: bool,
    max_revisits: u8,
  ) -> Vec<AccountKey> {
    let (mention_all, mentioned) = Self::parse_at_mentions(reply_text, eligible_members);
    let candidates: Vec<AccountKey> = if mention_all {
      eligible_members.iter().map(|(k, _)| k.clone()).collect()
    } else {
      mentioned
    };
    let revisit_cap = max_revisits.clamp(1, 10) as usize;
    candidates
      .into_iter()
      .filter(|k| {
        if k == speaker {
          return false;
        }
        if allow_return {
          visited.iter().filter(|v| *v == k).count() < revisit_cap
        } else {
          !visited.contains(k)
        }
      })
      .take(max_per_hop)
      .collect()
  }

  pub(super) fn resolve_template_step_on_explicit_handoff(
    steps: &[GroupRelayTemplateStep],
    cur_step_idx: u8,
    target: &AccountKey,
  ) -> Option<usize> {
    if steps.is_empty() {
      return None;
    }
    let cur_idx = cur_step_idx as usize;
    if steps.get(cur_idx + 1).is_some_and(|step| &step.member == target) {
      return Some(cur_idx + 1);
    }
    let rewind_end = cur_idx.min(steps.len() - 1);
    if let Some(prev_idx) = (0..=rewind_end).rev().find(|&idx| &steps[idx].member == target) {
      return Some(prev_idx);
    }
    ((cur_idx + 2)..steps.len()).find(|&idx| &steps[idx].member == target)
  }

  fn build_template_step_context(
    tpl: &GroupRelayTemplate,
    step_idx: usize,
    is_return: bool,
  ) -> (u8, String, String) {
    let step = &tpl.steps[step_idx];
    let total = tpl.steps.len();
    let step_no = step_idx + 1;
    let mut parts = Vec::new();
    let stage_label = if is_return {
      parts.push(format!(
        "[Dikembalikan] Jalankan template “{}” langkah {}/{}",
        tpl.name, step_no, total
      ));
      format!("Dikembalikan·{} {}/{}", tpl.name, step_no, total)
    } else {
      parts.push(format!(
        "Jalankan template “{}” langkah {}/{}",
        tpl.name, step_no, total
      ));
      format!("Template·{} {}/{}", tpl.name, step_no, total)
    };
    if !step.stage_prompt.trim().is_empty() {
      parts.push(format!("Syarat: {}", step.stage_prompt.trim()));
    }
    if !step.expected_deliverable.trim().is_empty() {
      parts.push(format!("Hasil yang diharapkan: {}", step.expected_deliverable.trim()));
    }
    if is_return {
      parts.push("Sesudah selesai, @ anggota langkah berikutnya atau balas langsung untuk lanjut template.".to_string());
    }
    (step_idx as u8, stage_label, parts.join("\n"))
  }

  pub(super) fn build_a2a_relay_prompt(
    speaker_alias: &str,
    reply_text: &str,
    deliverables: &[TaskDeliverable],
  ) -> String {
    let snippet: String = reply_text.trim().chars().take(2000).collect();
    let body = if snippet.is_empty() && !deliverables.is_empty() {
      "(Giliran sebelumnya hanya menghasilkan berkas, tanpa penjelasan)".to_string()
    } else {
      snippet
    };
    let mut prompt = format!(
      "Tanggapi hasil kerja giliran sebelumnya dari {speaker_alias}:\n{body}"
    );
    if !deliverables.is_empty() {
      let lines: Vec<String> = deliverables
        .iter()
        .take(8)
        .map(|d| {
          if d.label.trim().is_empty() || d.label.trim() == d.path_or_url.trim() {
            format!("- [{}] {}", d.kind, d.path_or_url)
          } else {
            format!("- [{}] {}: {}", d.kind, d.label, d.path_or_url)
          }
        })
        .collect();
      prompt.push_str("\n\n[Hasil giliran sebelumnya]\n");
      prompt.push_str(&lines.join("\n"));
    }
    prompt
  }

  /// Penanda yang hanya boleh ditulis anggota di baris paling akhir
  /// jawabannya bila pembahasan benar-benar sepakat/selesai dan tidak
  /// ada tambahan lagi. Terdeteksi penanda ini = rantai bergiliran
  /// berakhir dan kartu tugas ditandai Done.
  pub(super) const DISCUSSION_DONE_MARKER: &'static str = "[[PEMBAHASAN_SELESAI]]";

  /// Batas jawaban sebelumnya yang disertakan ke prompt giliran
  /// berikutnya (yang terbaru saja), agar prompt tidak tumbuh tanpa
  /// batas pada interaksi bergiliran yang panjang.
  pub(super) const MAX_PREVIOUS_ANSWERS_IN_RELAY_PROMPT: usize = 12;

  pub(super) fn reply_marks_discussion_done(reply_text: &str) -> bool {
    // Penanda wajib di akhir jawaban; titik penutup sesudahnya masih
    // diterima, tetapi penanda yang hanya dikutip di tengah teks tidak
    // mengakhiri pembahasan.
    reply_text
      .trim()
      .trim_end_matches(['.', '。'])
      .trim_end()
      .ends_with(Self::DISCUSSION_DONE_MARKER)
  }

  /// hop_depth tersimpan u8; giliran boleh melewati 255, jadi jangan
  /// pernah overflow (panic di debug / wrap di release) — jenuh di 255.
  /// Nomor giliran untuk label dihitung terpisah sebagai usize di rantai.
  pub(super) fn next_hop_depth(hop_depth: u8) -> u8 {
    hop_depth.saturating_add(1)
  }

  /// Anti loop error: berhenti bila semua anggota yang tersedia gagal
  /// berturut-turut dalam satu putaran penuh tanpa satu pun berhasil.
  pub(super) fn rotation_exhausted_by_failures(
    consecutive_failures: usize,
    eligible_count: usize,
  ) -> bool {
    eligible_count == 0 || consecutive_failures >= eligible_count
  }

  /// Anggota berikutnya dalam interaksi bergiliran tanpa batas putaran:
  /// @mention eksplisit hanya menentukan satu penjawab berikutnya
  /// (boleh anggota yang sudah pernah menjawab); tanpa mention, lanjut
  /// ke anggota sesudah penjawab saat ini menurut urutan grup,
  /// mengelilingi semua anggota berulang-ulang. Satu anggota saja yang
  /// tersedia = tidak ada giliran berikutnya.
  pub(super) fn next_rotation_member(
    eligible_members: &[(AccountKey, String)],
    speaker: &AccountKey,
    explicit: &[AccountKey],
  ) -> Option<AccountKey> {
    if eligible_members.len() <= 1 {
      return None;
    }
    if let Some(picked) = explicit.iter().find(|k| {
      *k != speaker && eligible_members.iter().any(|(member, _)| member == *k)
    }) {
      return Some(picked.clone());
    }
    match eligible_members.iter().position(|(member, _)| member == speaker) {
      Some(idx) => Some(eligible_members[(idx + 1) % eligible_members.len()].0.clone()),
      None => eligible_members
        .iter()
        .map(|(member, _)| member)
        .find(|member| *member != speaker)
        .cloned(),
    }
  }

  /// Prompt giliran berikutnya (bahasa Indonesia): pesan asli pengguna +
  /// jawaban-jawaban sebelumnya terbaru (terbatas), agar penjawab
  /// berikutnya membaca konteks interaksi, bukan hanya jawaban terakhir.
  pub(super) fn build_turn_relay_prompt(
    original_user_content: &str,
    previous_answers: &[(String, String)],
    deliverables: &[TaskDeliverable],
  ) -> String {
    // Konteks utuh: teks asli disertakan lengkap, bukan ringkasan
    // terpotong. Batas sangat tinggi hanya pengaman prompt.
    let clip = |text: &str, max: usize| -> String {
      let trimmed = text.trim();
      if trimmed.chars().count() > max {
        let mut clipped: String = trimmed.chars().take(max).collect();
        clipped.push_str("\n...(dipotong, teks asli lengkap ada di grup)");
        clipped
      } else {
        trimmed.to_string()
      }
    };
    let original = clip(original_user_content, 60000);
    let original = if original.is_empty() {
      "(pengguna mengirim lampiran tanpa teks)".to_string()
    } else {
      original
    };
    let mut prompt = format!(
      "Ini ruang saling chat bergiliran tanpa batas giliran. Sekarang giliranmu menjawab; sesudah kamu selesai, giliran lanjut otomatis mengelilingi anggota lain satu per satu dan dapat kembali lagi kepadamu pada putaran berikutnya.\n\n[Pesan asli pengguna]\n{original}"
    );
    if !previous_answers.is_empty() {
      // Hanya jawaban terbaru yang disertakan agar prompt tidak tumbuh
      // tanpa batas; nomor urut asli dipertahankan.
      let omitted = previous_answers
        .len()
        .saturating_sub(Self::MAX_PREVIOUS_ANSWERS_IN_RELAY_PROMPT);
      prompt.push_str("\n\n[Jawaban sebelumnya]");
      if omitted > 0 {
        prompt.push_str(&format!(
          "\n({omitted} jawaban lebih lama tidak disertakan; berikut {} jawaban terbaru)",
          previous_answers.len() - omitted
        ));
      }
      for (idx, (alias, text)) in previous_answers.iter().enumerate().skip(omitted) {
        let body = clip(text, 60000);
        let body = if body.is_empty() {
          "(tidak ada teks jawaban)".to_string()
        } else {
          body
        };
        prompt.push_str(&format!("\n\n{}. {}:\n{}", idx + 1, alias, body));
      }
    }
    if !deliverables.is_empty() {
      let lines: Vec<String> = deliverables
        .iter()
        .take(8)
        .map(|d| {
          if d.label.trim().is_empty() || d.label.trim() == d.path_or_url.trim() {
            format!("- [{}] {}", d.kind, d.path_or_url)
          } else {
            format!("- [{}] {}: {}", d.kind, d.label, d.path_or_url)
          }
        })
        .collect();
      prompt.push_str("\n\n[Hasil/berkas dari jawaban sebelumnya]\n");
      prompt.push_str(&lines.join("\n"));
    }
    prompt.push_str(&format!(
      "\n\n[Tugasmu]\nBaca pesan asli dan jawaban sebelumnya, lalu beri jawabanmu sendiri dalam bahasa Indonesia, kecuali pengguna meminta bahasa lain. Tanggapi, lengkapi, atau koreksi jawaban sebelumnya bila perlu; jangan sekadar mengulang. Tidak perlu memanggil anggota lain; bila memang ingin anggota tertentu yang menjawab berikutnya, sebut satu saja dengan @Nama di akhir jawaban. Pembahasan hanya berakhir bila benar-benar sudah sepakat/selesai dan tidak ada tambahan lagi: hanya dalam keadaan itu, tulis penanda {} sebagai baris paling akhir jawabanmu. Jangan tulis penanda itu bila masih ada perbedaan pendapat, pertanyaan terbuka, atau hal yang perlu ditambahkan/diperiksa.",
      Self::DISCUSSION_DONE_MARKER
    ));
    prompt
  }

  pub async fn stop_group_relay(
    &self,
    app: &AppHandle,
    group_id: String,
  ) -> Result<ManagerSnapshot, String> {
    self.bump_group_stop_version(&group_id);
    let (snap, stopped_msg_ids, desktop_approval_ids) = {
      let mut locked = self.inner.lock().await;
      let g_idx = locked
        .store
        .group_chats
        .iter()
        .position(|g| g.id == group_id)
        .ok_or_else(|| "Grup tidak ditemukan".to_string())?;
      let prev_messages = locked.store.group_chats[g_idx].messages.clone();
      let prev_cards = locked.store.group_chats[g_idx].task_cards.clone();
      let ts = now_ms();
      let mut stopped_msg_ids: Vec<String> = Vec::new();
      let mut desktop_approval_ids: Vec<String> = Vec::new();
      for msg in &mut locked.store.group_chats[g_idx].messages {
        if msg.role == "assistant"
          && matches!(
            msg.status,
            GroupReplyStatus::Queued
              | GroupReplyStatus::Sending
              | GroupReplyStatus::Streaming
              | GroupReplyStatus::WaitingApproval
          )
        {
          stopped_msg_ids.push(msg.id.clone());
          if let Some(ref ap) = msg.pending_approval {
            if ap.provider == "desktop" {
              desktop_approval_ids.push(ap.approval_id.clone());
            }
          }
          msg.status = GroupReplyStatus::Error;
          msg.error = Some("已手动停止接力".to_string());
          msg.pending_approval = None;
        }
      }
      for card in &mut locked.store.group_chats[g_idx].task_cards {
        if card.status == GroupTaskCardStatus::InProgress {
          card.status = GroupTaskCardStatus::Blocked;
          card.last_error = Some("已手动停止接力".to_string());
          card.updated_at_ms = ts;
        }
      }
      if let Err(err) = locked.persist() {
        locked.store.group_chats[g_idx].messages = prev_messages;
        locked.store.group_chats[g_idx].task_cards = prev_cards;
        return Err(err);
      }
      self.mark_store_dirty();
      (Self::snapshot_from_locked(&locked), stopped_msg_ids, desktop_approval_ids)
    };
    if let Ok(mut map) = self.group_webview_interactions.lock() {
      for mid in &stopped_msg_ids {
        if let Some(tx) = map.remove(mid) {
          let _ = tx.send(("deny".to_string(), None));
        }
      }
    }
    #[cfg(desktop)]
    {
      for aid in &desktop_approval_ids {
        crate::desktop_tools::resolve_pending_desktop_approval(aid, "deny");
      }
      for mid in &stopped_msg_ids {
        let _ = crate::desktop_tools::take_group_followup_attachments(mid);
      }
    }
    #[cfg(not(desktop))]
    let _ = desktop_approval_ids;
    self.cancel_group_cue_watchers_for_group(&group_id);
    self.cancel_group_dot_watchers_for_group(&group_id);
    self.emit_snapshot(app, &snap);
    Ok(snap)
  }

  pub(super) fn is_low_entropy_ack_reply(
    reply_text: &str,
    deliverables: &[TaskDeliverable],
    members: &[(AccountKey, String)],
  ) -> bool {
    if !deliverables.is_empty() {
      return false;
    }
    let trimmed = reply_text.trim();
    if trimmed.contains("http://") || trimmed.contains("https://") || trimmed.contains("```") {
      return false;
    }
    if trimmed.lines().filter(|l| !l.trim().is_empty()).count() > 2 {
      return false;
    }
    let stripped = Self::strip_routing_mentions(trimmed, members);
    let body = stripped
      .replace("请回复@我", "")
      .replace("请回复 @我", "")
      .replace("请@我", "")
      .trim_matches(|c: char| c.is_whitespace() || matches!(c, '。' | '.' | '，' | ',' | '！' | '!' | '：' | ':'))
      .trim()
      .to_string();
    if body.chars().count() > 60 {
      return false;
    }
    if body.is_empty() {
      return true;
    }
    let low = body.to_ascii_lowercase();
    let has_ack = [
      "收到", "已收到", "好的", "明白", "了解", "记下了", "知道了", "没问题",
      "待复检", "待帧检", "等结果", "等复检", "不重复生成",
      "ok", "noted", "roger", "ack", "got it", "received", "confirmed",
    ]
    .iter()
    .any(|kw| low.contains(kw));
    if !has_ack {
      return false;
    }
    let has_work_action = [
      "已完成", "已生成", "已修复", "已修改", "重做", "修改", "退回",
      "不对", "有误", "错误", "重新", "改成", "调整", "新增", "补充",
      "问题", "缺陷", "建议", "通过", "不合格",
    ]
    .iter()
    .any(|kw| low.contains(kw));
    !has_work_action
  }

  pub(super) fn should_circuit_break_a2a_pingpong(
    chain_done_msgs: &[(&AccountKey, &str, usize)],
    current_speaker: &AccountKey,
    current_reply: &str,
    current_deliverables: &[TaskDeliverable],
    next_target: &AccountKey,
    members: &[(AccountKey, String)],
  ) -> Option<String> {
    if Self::is_low_entropy_ack_reply(current_reply, current_deliverables, members)
      && chain_done_msgs.last().is_some_and(|(sender, _, _)| *sender == next_target)
    {
      return Some("Putaran kosong dihentikan: keduanya hanya konfirmasi, giliran diakhiri otomatis".to_string());
    }
    if current_deliverables.is_empty()
      && Self::strip_routing_mentions(current_reply, members).chars().count() <= 80
      && chain_done_msgs.len() >= 2
    {
      let prev1 = chain_done_msgs[chain_done_msgs.len() - 1];
      let prev2 = chain_done_msgs[chain_done_msgs.len() - 2];
      if prev1.0 == next_target
        && prev2.0 == current_speaker
        && prev1.2 == 0
        && prev2.2 == 0
        && Self::strip_routing_mentions(prev1.1, members).chars().count() <= 80
        && Self::strip_routing_mentions(prev2.1, members).chars().count() <= 80
      {
        return Some("Putaran kosong dihentikan: balasan pendek berulang, giliran diakhiri otomatis".to_string());
      }
    }
    None
  }

  pub(super) fn is_group_review_stage(stage_label: Option<&str>) -> bool {
    matches!(stage_label, Some("方案初稿" | "交叉评审" | "综合定稿"))
  }

  pub(super) fn build_group_review_stage(
    member_key: &AccountKey,
    stage_label: Option<&str>,
    completed: &[(String, String)],
  ) -> (String, Option<String>, Option<GroupAttachment>) {
    let is_hark = member_key.provider_id.is_hark();
    if completed.is_empty() {
      let instruction = if is_hark {
        "Beri solusi awal yang jelas untuk pertanyaan saat ini beserta dasar utamanya."
      } else {
        "Beri solusi awal yang jelas untuk pertanyaan saat ini beserta dasar utamanya."
      };
      return (instruction.to_string(), None, None);
    }

    let full_prev_summary = completed
      .iter()
      .enumerate()
      .map(|(index, (speaker, text))| {
        let clean_label = if is_hark {
          format!("Poin draf {}", index + 1)
        } else if speaker.contains('@') {
          format!("Draf tahap {}", index + 1)
        } else {
          format!("Draf sebelumnya ({speaker})")
        };
        format!("### {clean_label}\n{}", text.trim())
      })
      .collect::<Vec<_>>()
      .join("\n\n");
    let is_final = stage_label == Some("综合定稿");
    let format_with_body = |body: &str| match (is_hark, is_final) {
      (true, true) => format!("Gabungkan rencana dan saran perbaikan berikut menjadi kesimpulan akhir yang siap dijalankan:\n{body}"),
      (true, false) => format!("Berikut poin rencana yang perlu disempurnakan; tunjukkan celah, risiko batas, kekurangan, dan saran perbaikan konkret:\n{body}"),
      (false, true) => format!("Gabungkan draf dan masukan tinjauan berikut menjadi kesimpulan akhir yang siap dijalankan:\n{body}"),
      (false, false) => format!("Periksa celah, risiko batas, dan kekurangan draf berikut, beri saran perbaikan konkret:\n{body}"),
    };

    let char_count = full_prev_summary.chars().count();
    if member_key.provider_id.is_external() || char_count <= REVIEW_INLINE_CHAR_LIMIT {
      return (format_with_body(&full_prev_summary), None, None);
    }

    let filename = format!("review-stage-{}.md", completed.len());
    let attachment_note = match (is_hark, is_final) {
      (true, true) => format!("Baca dokumen `{filename}` (rencana awal dan saran perbaikan), susun kesimpulan akhir siap jalan."),
      (true, false) => format!("Baca dokumen `{filename}`, tunjukkan celah, risiko, kekurangan, dan saran perbaikan."),
      (false, true) => format!("Baca lampiran `{filename}` (draf dan tinjauan), susun kesimpulan akhir siap jalan."),
      (false, false) => format!("Baca rencana awal di lampiran `{filename}`, periksa celah/risiko/kekurangan dan beri saran perbaikan."),
    };
    let mut fallback_body: String = full_prev_summary.chars().take(REVIEW_FALLBACK_CHAR_LIMIT).collect();
    if char_count > REVIEW_FALLBACK_CHAR_LIMIT {
      fallback_body.push_str("\n...(isi sangat panjang berikutnya diringkas di prompt, teks asli utuh ada di grup)");
    }
    (
      attachment_note,
      Some(format_with_body(&fallback_body)),
      Some(GroupAttachment {
        filename,
        mime_type: "text/markdown".to_string(),
        content: full_prev_summary,
      }),
    )
  }

  pub(super) async fn run_group_review_pipeline(
    self: Arc<Self>,
    app: AppHandle,
    group_id: String,
    user_msg_id: String,
    raw_user_content: String,
    jobs: Vec<(usize, AccountKey, String, Option<String>, Option<ProviderId>)>,
  ) {
    self
      .run_group_review_pipeline_from(
        app,
        group_id,
        user_msg_id,
        raw_user_content,
        Vec::new(),
        jobs,
      )
      .await;
  }

  pub(super) async fn run_group_review_pipeline_from(
    self: Arc<Self>,
    app: AppHandle,
    group_id: String,
    user_msg_id: String,
    raw_user_content: String,
    initial_completed: Vec<(String, String)>,
    jobs: Vec<(usize, AccountKey, String, Option<String>, Option<ProviderId>)>,
  ) {
    let stop_ver = self.group_stop_version(&group_id);
    let mut completed: Vec<(String, String)> = initial_completed;
    for (pos, (_, member_key, msg_id, stage_label, auto_ch)) in jobs.iter().enumerate() {
      if self.group_stop_version(&group_id) != stop_ver {
        break;
      }
      let (stage_inst, fallback_stage_inst, attachment) =
        Self::build_group_review_stage(member_key, stage_label.as_deref(), &completed);

      let reply_opt = self
        .run_group_member_turn_with_failover(
          &app,
          &group_id,
          member_key,
          msg_id,
          &user_msg_id,
          &raw_user_content,
          Some(&stage_inst),
          fallback_stage_inst.as_deref(),
          attachment.as_ref(),
          0,
          auto_ch.as_ref(),
        )
        .await;

      if let Some((actual_key, reply_text)) = reply_opt {
        let alias = {
          let locked = self.inner.lock().await;
          Self::resolve_member_alias_locked(&locked, &actual_key)
            .unwrap_or_else(|| actual_key.uuid.chars().take(6).collect())
        };
        completed.push((alias, reply_text));
      } else {
        let is_waiting_approval = {
          let locked = self.inner.lock().await;
          locked
            .store
            .group_chats
            .iter()
            .find(|g| g.id == group_id)
            .and_then(|g| g.messages.iter().find(|m| m.id == *msg_id))
            .is_some_and(|m| m.status == GroupReplyStatus::WaitingApproval)
        };
        if is_waiting_approval {
          break;
        }
        for (_, _, rem_msg_id, _, _) in &jobs[pos + 1..] {
          self
            .update_group_message_state(
              &app,
              &group_id,
              rem_msg_id,
              GroupReplyStatus::Error,
              None,
              Some(Some("Tahap tinjauan sebelumnya belum selesai, proses berikutnya dihentikan".to_string())),
              true,
            )
            .await;
        }
        break;
      }
    }
  }

  #[allow(clippy::too_many_arguments)]
  pub(super) fn run_group_a2a_chain(
    self: Arc<Self>,
    app: AppHandle,
    group_id: String,
    mut member_key: AccountKey,
    mut msg_id: String,
    user_msg_id: String,
    mut raw_user_content: String,
    mut hop_depth: u8,
    mut recovered_reply: Option<String>,
    stop_ver: u64,
  ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
    Box::pin(async move {
    // stop_ver ditangkap pemanggil saat rantai dibuat, bukan saat task
    // ini mulai berjalan: perintah Hentikan yang datang di antaranya
    // tetap mematikan rantai ini dan tidak ada giliran baru yang spawn.
    let mut turn_number: usize = hop_depth as usize + 1;
    let mut consecutive_failures: usize = 0;
    // Satu putaran utuh memegang kunci giliran per (grup, topik): rapat
    // di utas berbeda berjalan paralel, rapat di utas yang sama antre
    // dan tidak berebut. Utas umum memakai kunci topik kosong.
    let turn_lock = {
      let mut locked = self.inner.lock().await;
      let topic_id = locked
        .store
        .group_chats
        .iter()
        .find(|g| g.id == group_id)
        .and_then(|g| {
          g.messages
            .iter()
            .find(|m| m.id == msg_id)
            .and_then(|m| m.topic_id.clone())
            .or_else(|| {
              g.messages
                .iter()
                .find(|m| m.id == user_msg_id)
                .and_then(|m| m.topic_id.clone())
            })
        });
      let lock_key = format!("{group_id}\u{1f}{}", topic_id.as_deref().unwrap_or(""));
      locked.group_turn_locks.retain(|_, lock| lock.strong_count() > 0);
      let entry = locked.group_turn_locks.entry(lock_key).or_default();
      entry.upgrade().unwrap_or_else(|| {
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        *entry = Arc::downgrade(&lock);
        lock
      })
    };
    let _turn_guard = turn_lock.lock().await;
    if self.group_stop_version(&group_id) != stop_ver {
      return;
    }
    loop {
    if self.group_stop_version(&group_id) != stop_ver {
      break;
    }
    let mut turn_failed = false;
    let (task_instruction, auto_ch, current_msg_stopped) = {
      let locked = self.inner.lock().await;
      let msg = locked
        .store
        .group_chats
        .iter()
        .find(|g| g.id == group_id)
        .and_then(|g| g.messages.iter().find(|m| m.id == msg_id));
      let instr = msg
        .and_then(|m| m.task.as_ref())
        .and_then(|t| t.instruction.clone());
      let auto_ch = if hop_depth == 0 {
        msg
          .and_then(|m| m.auto_routed_channel.as_deref())
          .and_then(ProviderId::parse)
      } else {
        None
      };
      // Pesan giliran ini sudah ditandai berhenti manual (mis. cabang
      // template yang antre lalu pengguna menekan Hentikan): jangan
      // jalankan dan jangan spawn giliran apa pun sesudahnya.
      let stopped = msg.is_some_and(|m| {
        m.status == GroupReplyStatus::Error
          && m.error.as_deref() == Some("已手动停止接力")
      });
      (instr, auto_ch, stopped)
    };
    if current_msg_stopped {
      break;
    }
    let stage_hint = if let Some(instr) = task_instruction.filter(|s| !s.trim().is_empty()) {
      Some(instr)
    } else if turn_number > 1 {
      Some(format!("Giliran ke-{} dalam ruang saling chat bergiliran.", turn_number))
    } else {
      None
    };
    let (actual_key, reply_text) = if let Some(reply) = recovered_reply.take() {
      (member_key.clone(), reply)
    } else {
      match self
        .run_group_member_turn_with_failover(
          &app, &group_id, &member_key, &msg_id, &user_msg_id, &raw_user_content,
          stage_hint.as_deref(), None, None, hop_depth, auto_ch.as_ref(),
        )
        .await
      {
        Some(reply) => reply,
        None => {
          if self.group_stop_version(&group_id) != stop_ver {
            break;
          }
          // Anggota yang gagal (mis. Gemini native belum login) tidak
          // mematikan ruangan: dalam interaksi bergiliran tanpa
          // template, giliran lanjut mengelilingi anggota berikutnya.
          // Berhenti hanya bila semua anggota gagal berturut-turut satu
          // putaran penuh, hanya satu anggota tersedia, template yang
          // langkahnya sendiri menentukan akhir, atau menunggu
          // persetujuan manual (dilanjutkan sesudah persetujuan).
          let (snap_opt, continue_reply, failed_sender) = {
            let mut locked = self.inner.lock().await;
            let Some(g_idx) = locked
              .store
              .group_chats
              .iter()
              .position(|g| g.id == group_id)
            else {
              break;
            };
            let (msg_status, msg_err, linked_card_id, msg_sender, msg_task_kind) =
              locked.store.group_chats[g_idx]
                .messages
                .iter()
                .find(|m| m.id == msg_id)
                .map(|m| {
                  (
                    m.status,
                    m.error.clone(),
                    m.task.as_ref().and_then(|t| t.task_card_id.clone()),
                    m.sender.clone(),
                    m.task.as_ref().map(|t| t.kind),
                  )
                })
                .unwrap_or((GroupReplyStatus::Error, None, None, None, None));
            let failed_sender = msg_sender.unwrap_or_else(|| member_key.clone());
            let manually_stopped = msg_status == GroupReplyStatus::Error
              && msg_err.as_deref() == Some("已手动停止接力");
            let err_reason = if msg_status == GroupReplyStatus::WaitingApproval {
              "Menunggu persetujuan manual".to_string()
            } else {
              msg_err.unwrap_or_else(|| "Anggota gagal menjalankan".to_string())
            };
            let has_template = locked.store.group_chats[g_idx].task_cards.iter().any(|c| {
              (linked_card_id.as_deref().is_some_and(|cid| c.id == cid)
                || c.root_user_msg_id.as_deref() == Some(user_msg_id.as_str()))
                && c.template_id.as_deref().is_some_and(|tid| {
                  locked.store.group_chats[g_idx]
                    .relay_templates
                    .iter()
                    .any(|t| t.id == tid)
                })
            });
            let eligible_members =
              Self::collect_group_eligible_members_locked(&locked, g_idx);
            // workflow_mode tersimpan lama diabaikan: tugas bergiliran
            // (A2aRelay) selalu lanjut mengelilingi anggota sampai
            // semua gagal berturut-turut satu putaran penuh.
            let can_continue = msg_task_kind == Some(GroupTaskKind::A2aRelay)
              && !has_template
              && !manually_stopped
              && msg_status != GroupReplyStatus::WaitingApproval
              && eligible_members.len() > 1
              && !Self::rotation_exhausted_by_failures(
                consecutive_failures + 1,
                eligible_members.len(),
              );
            let card_idx = locked.store.group_chats[g_idx]
              .task_cards
              .iter()
              .position(|c| {
                linked_card_id.as_deref().is_some_and(|cid| c.id == cid)
                  || c.root_user_msg_id.as_deref() == Some(user_msg_id.as_str())
              });
            let mut snap_opt = None;
            if let Some(c_idx) = card_idx {
              let prev_card = locked.store.group_chats[g_idx].task_cards[c_idx].clone();
              let card = &mut locked.store.group_chats[g_idx].task_cards[c_idx];
              if can_continue {
                card.status = GroupTaskCardStatus::InProgress;
              } else {
                card.status = GroupTaskCardStatus::Blocked;
              }
              card.last_error = Some(err_reason.clone());
              card.updated_at_ms = now_ms();
              if locked.persist_metadata().is_err() {
                locked.store.group_chats[g_idx].task_cards[c_idx] = prev_card;
              } else {
                self.mark_store_dirty();
                snap_opt = Some(Self::snapshot_from_locked(&locked));
              }
            }
            let continue_reply = can_continue.then(|| {
              format!(
                "(anggota ini belum bisa menjawab pada gilirannya: {err_reason})"
              )
            });
            (snap_opt, continue_reply, failed_sender)
          };
          if let Some(snap) = snap_opt {
            self.emit_snapshot(&app, &snap);
          }
          match continue_reply {
            Some(placeholder) => {
              turn_failed = true;
              consecutive_failures += 1;
              (failed_sender, placeholder)
            }
            None => break,
          }
        }
      }
    };

    if self.group_stop_version(&group_id) != stop_ver {
      break;
    }
    if !turn_failed {
      consecutive_failures = 0;
    }

    let group_automation_allowed = crate::extensions::is_group_automation_available(&app).await;

    enum NextHopOutcome {
      Spawn {
        snap: ManagerSnapshot,
        spawned: Vec<(AccountKey, String, String, Option<u8>)>,
      },
      EmitOnly(ManagerSnapshot),
    }

    let outcome = {
      let mut locked = self.inner.lock().await;
      if self.group_stop_version(&group_id) != stop_ver {
        break;
      }
      let Some(g_idx) = locked
        .store
        .group_chats
        .iter()
        .position(|g| g.id == group_id)
      else {
        break;
      };

      let ts = now_ms();
      let Some((
        msg_media,
        msg_sender_name,
        linked_card_id,
        msg_task_kind,
        msg_status,
        msg_error,
        msg_kind,
        msg_topic_id,
      )) = locked.store.group_chats[g_idx]
        .messages
        .iter()
        .find(|message| message.id == msg_id)
        .map(|message| {
          (
            message.media.clone(),
            message.sender_name.clone(),
            message.task.as_ref().and_then(|t| t.task_card_id.clone()),
            message.task.as_ref().map(|t| t.kind),
            message.status,
            message.error.clone(),
            message.kind,
            message.topic_id.clone(),
          )
        })
      else {
        break;
      };
      // Hentikan wajib seketika: pesan ini sudah ditandai berhenti
      // manual, jadi jangan spawn giliran baru apa pun.
      if msg_status == GroupReplyStatus::Error
        && msg_error.as_deref() == Some("已手动停止接力")
      {
        break;
      }

      let extracted_deliverables =
        if !group_automation_allowed
          || (reply_text.trim().is_empty() && msg_media.is_empty())
        {
          Vec::new()
        } else {
          crate::extensions::extract_deliverables_from_reply(
            &reply_text,
            &msg_media,
            Some(&actual_key),
            &msg_sender_name,
            ts,
          )
        };
      let prev_cards = locked.store.group_chats[g_idx].task_cards.clone();
      let target_card_idx = if group_automation_allowed {
        locked.store.group_chats[g_idx]
          .task_cards
          .iter()
          .position(|c| {
            linked_card_id.as_deref().is_some_and(|cid| c.id == cid)
              || c.root_user_msg_id.as_deref() == Some(user_msg_id.as_str())
          })
      } else {
        None
      };
      if let Some(c_idx) = target_card_idx {
        let card = &mut locked.store.group_chats[g_idx].task_cards[c_idx];
        for item in &extracted_deliverables {
          if !card.deliverables.iter().any(|d| d.path_or_url == item.path_or_url) {
            card.deliverables.push(item.clone());
          }
        }
        card.updated_at_ms = ts;
        card.last_nudged_at_ms = None;
        card.escalated_at_ms = None;
      }

      let max_hops = locked.store.group_chats[g_idx]
        .max_relay_hops
        .clamp(1, MAX_GROUP_RELAY_HOPS);
      let allow_return = locked.store.group_chats[g_idx].allow_relay_return;
      let max_revisits = locked.store.group_chats[g_idx].max_revisits_per_member;
      let eligible_members = Self::collect_group_eligible_members_locked(&locked, g_idx);

      let card_template_info = target_card_idx
        .and_then(|c_idx| {
          let c = &locked.store.group_chats[g_idx].task_cards[c_idx];
          Some((c.template_id.clone()?, c.template_step_index?))
        });
      let active_tpl = card_template_info.as_ref().and_then(|(tpl_id, _)| {
        locked.store.group_chats[g_idx]
          .relay_templates
          .iter()
          .find(|t| t.id == *tpl_id)
          .cloned()
      });
      let effective_max_hops = active_tpl
        .as_ref()
        .map(|tpl| {
          max_hops
            .max((tpl.steps.len().saturating_sub(1)) as u8)
            .min(MAX_GROUP_RELAY_HOPS)
        })
        .unwrap_or(max_hops);

      let is_a2a_mode = locked.store.group_chats[g_idx].workflow_mode == GroupWorkflowMode::A2aRelay
        || msg_task_kind == Some(GroupTaskKind::A2aRelay)
        || card_template_info.is_some();

      let mut next_targets: Vec<AccountKey> = Vec::new();
      let mut next_template_step: Option<(u8, String, String)> = None;
      let mut explicit_handoff_used = false;
      let mut blocked_reason: Option<String> = None;
      let mut pingpong_intercepted_msg: Option<Option<String>> = None;

      // Tanpa template aktif, ini interaksi bergiliran tanpa batas
      // giliran dan tanpa pengelompokan mode: anggota lanjut
      // mengelilingi semua anggota berulang-ulang. Berhenti hanya
      // bila Hentikan ditekan (dicek di atas), penanda pembahasan
      // selesai ditulis di akhir jawaban, semua anggota gagal
      // berturut-turut satu putaran penuh, atau hanya satu anggota
      // tersedia (next_rotation_member mengembalikan None).
      // Template relay tetap memakai langkahnya sendiri yang
      // mengakhiri, termasuk batas hop dan pemutus ping-pong lama.
      let is_rotation = active_tpl.is_none();
      let discussion_done = is_rotation
        && !turn_failed
        && Self::reply_marks_discussion_done(&reply_text);
      if is_a2a_mode && is_rotation {
        if discussion_done {
          // Pembahasan sepakat/selesai: tidak ada giliran berikutnya,
          // kartu ditandai Done di bawah.
        } else if eligible_members.is_empty() {
          blocked_reason = Some(
            "Tidak ada anggota yang tersedia untuk melanjutkan giliran".to_string(),
          );
        } else if turn_failed
          && Self::rotation_exhausted_by_failures(
            consecutive_failures,
            eligible_members.len(),
          )
        {
          blocked_reason = Some(
            "Semua anggota gagal berturut-turut dalam satu putaran penuh; interaksi dihentikan"
              .to_string(),
          );
        } else {
          // @mention hanya menentukan satu penjawab berikutnya
          // (mention ke semua anggota tidak membuat banyak target);
          // tanpa mention lanjut ke anggota sesudah penjawab ini.
          let explicit: Vec<AccountKey> =
            if turn_failed || reply_text.trim().is_empty() {
              Vec::new()
            } else {
              let (mention_all, mentioned) =
                Self::parse_at_mentions(&reply_text, &eligible_members);
              if mention_all {
                Vec::new()
              } else {
                mentioned
              }
            };
          if let Some(next) =
            Self::next_rotation_member(&eligible_members, &actual_key, &explicit)
          {
            explicit_handoff_used = explicit.contains(&next);
            next_targets.push(next);
          }
        }
      } else if is_a2a_mode && hop_depth < effective_max_hops {
        let mut visited: Vec<AccountKey> = Vec::new();
        for sender in locked.store.group_chats[g_idx]
          .messages
          .iter()
          .filter(|message| {
            message.task.as_ref().is_some_and(|task| {
              task.kind == GroupTaskKind::A2aRelay && task.user_msg_id == user_msg_id
            })
          })
          .filter_map(|message| message.sender.clone())
        {
          if !visited.contains(&sender) {
            visited.push(sender);
          }
        }
        if !visited.contains(&actual_key) {
          visited.push(actual_key.clone());
        }

        let explicit_targets = if turn_failed || reply_text.trim().is_empty() {
          Vec::new()
        } else {
          // Mode template: pertahankan batas lama 2 target eksplisit;
          // cabang kedua antre di kunci giliran, tidak paralel.
          Self::select_a2a_relay_targets(
            &reply_text,
            &actual_key,
            &eligible_members,
            &visited,
            2,
            allow_return,
            max_revisits,
          )
        };
        if !explicit_targets.is_empty() {
          let mut chain_done: Vec<&GroupChatMessage> = locked.store.group_chats[g_idx]
            .messages
            .iter()
            .filter(|m| {
              m.id != msg_id
                && m.role == "assistant"
                && m.status == GroupReplyStatus::Done
                && m.sender.is_some()
                && m.task.as_ref().is_some_and(|task| {
                  task.kind == GroupTaskKind::A2aRelay && task.user_msg_id == user_msg_id
                })
            })
            .collect();
          chain_done.sort_by_key(|m| m.created_at_ms);
          let chain_done_refs: Vec<(&AccountKey, &str, usize)> = chain_done
            .iter()
            .filter_map(|m| Some((m.sender.as_ref()?, m.content.as_str(), m.media.len())))
            .collect();
          let mut pingpong_reason: Option<String> = None;
          let filtered_targets: Vec<AccountKey> = explicit_targets
            .into_iter()
            .filter(|t| {
              if let Some(reason) = Self::should_circuit_break_a2a_pingpong(
                &chain_done_refs,
                &actual_key,
                &reply_text,
                &extracted_deliverables,
                t,
                &eligible_members,
              ) {
                if pingpong_reason.is_none() {
                  pingpong_reason = Some(reason);
                }
                false
              } else {
                true
              }
            })
            .collect();
          if filtered_targets.is_empty() {
            if let Some(reason) = pingpong_reason {
              if let Some(cur_msg) = locked.store.group_chats[g_idx]
                .messages
                .iter_mut()
                .find(|m| m.id == msg_id)
              {
                pingpong_intercepted_msg = Some(cur_msg.stage_label.clone());
                cur_msg.stage_label = Some("Putaran kosong dihentikan".to_string());
              }
              blocked_reason = Some(reason);
            }
          } else {
            explicit_handoff_used = true;
            next_targets = filtered_targets;
            if let (Some(tpl), Some((_, cur_step_idx))) = (active_tpl.as_ref(), card_template_info.as_ref()) {
              if let Some(mapped_idx) = Self::resolve_template_step_on_explicit_handoff(
                &tpl.steps,
                *cur_step_idx,
                &next_targets[0],
              ) {
                next_template_step = Some(Self::build_template_step_context(
                  tpl,
                  mapped_idx,
                  mapped_idx <= *cur_step_idx as usize,
                ));
              }
            }
          }
        } else if let (Some(tpl), Some((_, cur_step_idx))) = (active_tpl.as_ref(), card_template_info.as_ref()) {
          let next_idx = (*cur_step_idx as usize) + 1;
          if next_idx < tpl.steps.len() {
            let step = &tpl.steps[next_idx];
            if eligible_members.iter().any(|(k, _)| *k == step.member) {
              next_targets.push(step.member.clone());
              next_template_step = Some(Self::build_template_step_context(tpl, next_idx, false));
            } else {
              blocked_reason = Some(format!(
                "Anggota template langkah {}/{} tidak tersedia/sudah keluar",
                next_idx + 1,
                tpl.steps.len()
              ));
            }
          }
        }
      } else if is_a2a_mode {
        if let (Some(tpl), Some((_, cur_step_idx))) = (active_tpl.as_ref(), card_template_info.as_ref()) {
          if (*cur_step_idx as usize) + 1 < tpl.steps.len() {
            blocked_reason = Some(format!(
              "Batas langkah template tercapai ({effective_max_hops}), langkah berikutnya tidak dilanjutkan"
            ));
          }
        }
      }

      let has_other_active_branch = locked.store.group_chats[g_idx].messages.iter().any(|m| {
        m.id != msg_id
          && m.role == "assistant"
          && m.task.as_ref().is_some_and(|t| t.user_msg_id == user_msg_id)
          && matches!(
            m.status,
            GroupReplyStatus::Queued
              | GroupReplyStatus::Sending
              | GroupReplyStatus::Streaming
              | GroupReplyStatus::WaitingApproval
          )
      });
      let has_other_unresolved_err = locked.store.group_chats[g_idx].messages.iter().any(|m| {
        m.id != msg_id
          && m.role == "assistant"
          && m.task.as_ref().is_some_and(|t| t.user_msg_id == user_msg_id)
          && matches!(
            m.status,
            GroupReplyStatus::Error
              | GroupReplyStatus::NeedsAuth
              | GroupReplyStatus::WaitingApproval
          )
      });

      if next_targets.is_empty() {
        let mut updated_card = false;
        if let Some(c_idx) = target_card_idx {
          let card = &mut locked.store.group_chats[g_idx].task_cards[c_idx];
          if !has_other_active_branch {
            if discussion_done {
              // Penanda pembahasan selesai: kartu Done walaupun ada
              // kegagalan anggota pada giliran-giliran sebelumnya.
              card.status = GroupTaskCardStatus::Done;
              card.last_error = None;
            } else if let Some(reason) = blocked_reason {
              card.status = GroupTaskCardStatus::Blocked;
              card.last_error = Some(reason);
            } else if has_other_unresolved_err {
              card.status = GroupTaskCardStatus::Blocked;
              if card.last_error.is_none() {
                card.last_error = Some("Ada cabang paralel yang gagal/menunggu persetujuan".to_string());
              }
            } else {
              card.status = GroupTaskCardStatus::Done;
              card.last_error = None;
            }
          }
          card.updated_at_ms = ts;
          card.last_nudged_at_ms = None;
          card.escalated_at_ms = None;
          updated_card = true;
        }
        let updated_msg = pingpong_intercepted_msg.is_some();
        if updated_card || updated_msg {
          let persist_res = if updated_msg {
            locked.persist()
          } else {
            locked.persist_metadata()
          };
          if persist_res.is_err() {
            locked.store.group_chats[g_idx].task_cards = prev_cards;
            if let Some(prev_label) = pingpong_intercepted_msg {
              if let Some(cur_msg) = locked.store.group_chats[g_idx]
                .messages
                .iter_mut()
                .find(|m| m.id == msg_id)
              {
                cur_msg.stage_label = prev_label;
              }
            }
            None
          } else {
            self.mark_store_dirty();
            Some(NextHopOutcome::EmitOnly(Self::snapshot_from_locked(&locked)))
          }
        } else {
          None
        }
      } else {
        let speaker_raw_alias = Self::resolve_member_alias_locked(&locked, &actual_key)
          .unwrap_or_else(|| actual_key.uuid.chars().take(6).collect());
        let speaker_alias = Self::format_disambiguated_member_mention_token(
          &actual_key,
          &speaker_raw_alias,
          &eligible_members,
        );
        let next_hop = Self::next_hop_depth(hop_depth);
        let resolve_step_for_target = |tk: &AccountKey| -> Option<(u8, String, String)> {
          if let (Some(tpl), Some((_, cur_step_idx))) = (active_tpl.as_ref(), card_template_info.as_ref()) {
            if explicit_handoff_used {
              Self::resolve_template_step_on_explicit_handoff(&tpl.steps, *cur_step_idx, tk)
                .map(|mapped_idx| {
                  Self::build_template_step_context(tpl, mapped_idx, mapped_idx <= *cur_step_idx as usize)
                })
            } else {
              let next_idx = (*cur_step_idx as usize) + 1;
              (next_idx < tpl.steps.len() && tpl.steps[next_idx].member == *tk)
                .then(|| Self::build_template_step_context(tpl, next_idx, false))
            }
          } else {
            None
          }
        };
        let primary_template_step = resolve_step_for_target(&next_targets[0]).or(next_template_step);
        let stage_label = primary_template_step
          .as_ref()
          .map(|s| s.1.clone())
          .unwrap_or_else(|| {
            if active_tpl.is_none() {
              format!("Bergiliran {}", turn_number + 1)
            } else {
              format!("Giliran #{next_hop}")
            }
          });

        let relay_prompt = if active_tpl.is_none() {
          let original_user_content = locked.store.group_chats[g_idx]
            .messages
            .iter()
            .find(|m| m.id == user_msg_id)
            .map(|m| m.content.clone())
            .unwrap_or_default();
          let mut previous_answers: Vec<(String, String)> = Vec::new();
          let mut round_msgs: Vec<&GroupChatMessage> = locked.store.group_chats[g_idx]
            .messages
            .iter()
            .filter(|m| {
              m.role == "assistant"
                && m.task.as_ref().is_some_and(|t| {
                  t.kind == GroupTaskKind::A2aRelay && t.user_msg_id == user_msg_id
                })
            })
            .collect();
          round_msgs.sort_by_key(|m| m.created_at_ms);
          for m in round_msgs {
            let text = if m.id == msg_id {
              reply_text.clone()
            } else if m.status == GroupReplyStatus::Done {
              m.content.clone()
            } else if matches!(
              m.status,
              GroupReplyStatus::Error | GroupReplyStatus::NeedsAuth
            ) {
              format!(
                "(anggota ini belum bisa menjawab pada gilirannya: {})",
                m.error.as_deref().unwrap_or("gagal")
              )
            } else {
              continue;
            };
            let alias = m
              .sender
              .as_ref()
              .and_then(|k| Self::resolve_member_alias_locked(&locked, k))
              .unwrap_or_else(|| m.sender_name.clone());
            previous_answers.push((alias, text));
          }
          Self::build_turn_relay_prompt(
            &original_user_content,
            &previous_answers,
            &extracted_deliverables,
          )
        } else {
          Self::build_a2a_relay_prompt(
            &speaker_alias,
            &reply_text,
            &extracted_deliverables,
          )
        };
        let mut spawned = Vec::with_capacity(next_targets.len());
        let previous_len = locked.store.group_chats[g_idx].messages.len();
        let first_next = next_targets[0].clone();
        let first_next_alias = Self::resolve_member_alias_locked(&locked, &first_next)
          .unwrap_or_else(|| first_next.uuid.chars().take(6).collect());
        let target_count = next_targets.len();

        for (offset, target_key) in next_targets.into_iter().enumerate() {
          let alias = Self::resolve_member_alias_locked(&locked, &target_key)
            .unwrap_or_else(|| target_key.uuid.chars().take(6).collect());
          let target_step = if offset == 0 {
            primary_template_step.clone()
          } else {
            resolve_step_for_target(&target_key)
          };
          let target_stage_label = target_step
            .as_ref()
            .map(|s| s.1.clone())
            .unwrap_or_else(|| {
              if target_count == 1 {
                stage_label.clone()
              } else {
                format!("Bergiliran {}", turn_number + 1)
              }
            });
          let target_step_instr = target_step.as_ref().map(|s| s.2.clone());
          let reply_msg_id = Uuid::new_v4().hyphenated().to_string();
          let mut next_task = GroupReplyTask::new(&user_msg_id, &relay_prompt, GroupTaskKind::A2aRelay);
          next_task.instruction = target_step_instr;
          next_task.task_card_id = linked_card_id.clone();
          locked.store.group_chats[g_idx].messages.push(GroupChatMessage {
            id: reply_msg_id.clone(),
            role: "assistant".to_string(),
            sender: Some(target_key.clone()),
            sender_name: alias,
            content: String::new(),
            created_at_ms: ts + (offset as u64) + 1,
            status: GroupReplyStatus::Queued,
            targets: Vec::new(),
            error: None,
            stage_label: Some(target_stage_label),
            hop_depth: next_hop,
            auto_routed_channel: None,
            media: Vec::new(),
            pending_approval: None,
            remote_id: None,
            note_actions: Vec::new(),
            // Hop mewarisi kind/topic giliran sebelumnya, membalas
            // pesan penjawab sebelumnya, dan mencatat sebutan eksplisit
            // yang memilih target ini (rotasi biasa tanpa sebutan).
            reply_to_id: Some(msg_id.clone()),
            task: Some(Box::new(next_task)),
            kind: msg_kind,
            topic_id: msg_topic_id.clone(),
            mentions: if explicit_handoff_used {
              vec![target_key.clone()]
            } else {
              Vec::new()
            },
            ..Default::default()
          });
          spawned.push((target_key, reply_msg_id, relay_prompt.clone(), Some(next_hop)));
        }

        if let Some(c_idx) = target_card_idx {
          let card = &mut locked.store.group_chats[g_idx].task_cards[c_idx];
          card.status = GroupTaskCardStatus::InProgress;
          card.current_owner = Some(first_next);
          card.current_owner_name = first_next_alias;
          card.step_label = stage_label;
          card.hop_count = next_hop;
          if let Some((idx, _, _)) = primary_template_step {
            card.template_step_index = Some(idx);
          }
          card.last_error = None;
          card.updated_at_ms = ts;
          card.last_nudged_at_ms = None;
          card.escalated_at_ms = None;
        }

        if locked.persist_metadata().is_err() {
          locked.store.group_chats[g_idx].messages.truncate(previous_len);
          locked.store.group_chats[g_idx].task_cards = prev_cards;
          break;
        }
        self.mark_store_dirty();
        let snap = Self::snapshot_from_locked(&locked);
        Some(NextHopOutcome::Spawn {
          snap,
          spawned: spawned
            .into_iter()
            .map(|(tk, rid, rp, _)| (tk, rid, rp, Some(next_hop)))
            .collect(),
        })
      }
    };

    match outcome {
      Some(NextHopOutcome::EmitOnly(snap)) => {
        self.emit_snapshot(&app, &snap);
        break;
      }
      Some(NextHopOutcome::Spawn { snap, spawned }) => {
        if self.group_stop_version(&group_id) != stop_ver {
          break;
        }
        self.emit_snapshot(&app, &snap);
        // Target pertama lanjut dalam loop yang sama (kunci giliran
        // tetap dipegang): satu akun aktif pada satu waktu. Cabang
        // tambahan (mode template bisa membuat >1 pesan antre) tidak
        // boleh ditinggal: spawn chain-nya, ia antre di kunci giliran
        // yang sama dan berhenti bila pengguna menekan stop selama
        // menunggu (stop_ver dibaca sebelum menunggu kunci).
        let mut spawned_iter = spawned.into_iter();
        let Some((target_key, new_msg_id, relay_prompt, next_hop_opt)) =
          spawned_iter.next()
        else {
          break;
        };
        for (extra_key, extra_msg_id, extra_prompt, extra_hop_opt) in spawned_iter {
          let mgr_extra = Arc::clone(&self);
          let app_extra = app.clone();
          let gid_extra = group_id.clone();
          let uid_extra = user_msg_id.clone();
          tauri::async_runtime::spawn(mgr_extra.run_group_a2a_chain(
            app_extra,
            gid_extra,
            extra_key,
            extra_msg_id,
            uid_extra,
            extra_prompt,
            extra_hop_opt.unwrap_or_else(|| Self::next_hop_depth(hop_depth)),
            None,
            stop_ver,
          ));
        }
        member_key = target_key;
        msg_id = new_msg_id;
        raw_user_content = relay_prompt;
        hop_depth = next_hop_opt.unwrap_or_else(|| Self::next_hop_depth(hop_depth));
        turn_number += 1;
        recovered_reply = None;
        continue;
      }
      None => break,
    }
    }
    })
  }

  pub(super) fn commander_workers(
    locked: &InnerState,
    group_index: usize,
    commander_key: &AccountKey,
  ) -> Vec<crate::group_orchestrator::CommanderWorker> {
      let group = &locked.store.group_chats[group_index];
      let eligible = Self::collect_group_eligible_members_locked(locked, group_index);
      let mut workers = Vec::new();
      for (wk, walias) in &eligible {
        if wk == commander_key {
          continue;
        }
        let slot = crate::group_orchestrator::slot_label(workers.len());
        let provider_short = Self::channel_display_label_locked(locked, &wk.provider_id);
        let display_tag =
          Self::format_disambiguated_member_mention_token(wk, walias, &eligible);
        let role_desc = group
          .member_roles
          .iter()
          .find(|mr| mr.member == *wk)
          .map(|mr| mr.role.trim().to_string())
          .filter(|r| !r.is_empty());
        workers.push(crate::group_orchestrator::CommanderWorker {
          key: wk.clone(),
          slot,
          alias: walias.clone(),
          provider_short,
          display_tag,
          role: role_desc,
        });
      }
      workers
  }

  #[allow(clippy::too_many_arguments)]
  pub(super) async fn run_group_commander_pipeline(
    self: Arc<Self>,
    app: AppHandle,
    group_id: String,
    user_msg_id: String,
    raw_user_content: String,
    commander_key: AccountKey,
    initial_cmd_msg_id: String,
    initial_auto_ch: Option<ProviderId>,
    recovered_reply: Option<(String, u8)>,
  ) {
    let run_lock = {
      let mut locked = self.inner.lock().await;
      locked.group_commander_locks.retain(|_, lock| lock.strong_count() > 0);
      let entry = locked.group_commander_locks.entry((group_id.clone(), user_msg_id.clone())).or_default();
      entry.upgrade().unwrap_or_else(|| {
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        *entry = Arc::downgrade(&lock);
        lock
      })
    };
    let Ok(_run_guard) = run_lock.try_lock() else { return };
    let stop_ver = self.group_stop_version(&group_id);
    let (max_rounds, commander_alias, workers, saved_instruction) = {
      let mut locked = self.inner.lock().await;
      let Some(group_index) = locked.store.group_chats.iter().position(|group| group.id == group_id)
      else {
        return;
      };
      let max_rounds = locked.store.group_chats[group_index].max_relay_hops.clamp(1, 3);
      let commander_alias = Self::resolve_member_alias_locked(&locked, &commander_key)
        .unwrap_or_else(|| "Koordinator".to_string());
      let workers = Self::commander_workers(&locked, group_index, &commander_key);
      let Some(task) = locked.store.group_chats[group_index].messages.iter_mut()
        .find(|message| message.id == initial_cmd_msg_id)
        .and_then(|message| message.task.as_mut())
      else {
        return;
      };
      let max_rounds = *task.commander_round_limit.get_or_insert(max_rounds);
      if task.kind == GroupTaskKind::CommanderPlan && task.instruction.is_none() {
        task.await_dispatch = commander_key.provider_id.is_dot() && !workers.is_empty();
      }
      (max_rounds, commander_alias, workers, task.instruction.clone())
    };

    let init_stage = saved_instruction.unwrap_or_else(|| crate::group_orchestrator::build_commander_system_instruction(
      1,
      max_rounds,
      &raw_user_content,
      &workers,
      commander_key.provider_id.is_hark(),
    ));
    let (actual_cmd_key, first_reply, start_round) = if let Some((reply, completed_round)) = recovered_reply {
      (commander_key, reply, completed_round + 1)
    } else {
      let Some((actual_key, reply)) = self
        .run_group_member_turn_with_failover(
          &app, &group_id, &commander_key, &initial_cmd_msg_id, &user_msg_id, &raw_user_content,
          Some(&init_stage), None, None, 0, initial_auto_ch.as_ref(),
        ).await
      else {
        return;
      };
      (actual_key, reply, 1)
    };

    if actual_cmd_key.provider_id.is_hark() {
      let display_first =
        crate::group_orchestrator::replace_slot_mentions_for_display(&first_reply, &workers);
      if display_first != first_reply {
        self
          .update_group_message_state(
            &app,
            &group_id,
            &initial_cmd_msg_id,
            GroupReplyStatus::Done,
            Some(display_first),
            Some(None),
            true,
          )
          .await;
      }
    }

    let mut pending_plan =
      crate::group_orchestrator::parse_commander_plan(&first_reply, &workers, &actual_cmd_key);

    for round in start_round..=max_rounds {
      if self.group_stop_version(&group_id) != stop_ver {
        break;
      }
      let tasks = match pending_plan {
        crate::group_orchestrator::CommanderPlan::Dispatch { tasks, .. } => tasks,
        crate::group_orchestrator::CommanderPlan::FinalAnswer(_) => Vec::new(),
      };

      let worker_jobs = {
        let mut locked = self.inner.lock().await;
        let Some(g_idx) = locked
          .store
          .group_chats
          .iter()
          .position(|g| g.id == group_id)
        else {
          return;
        };
        let messages = &locked.store.group_chats[g_idx].messages;
        if !messages.iter().any(|message| message.id == initial_cmd_msg_id) {
          return;
        }
        let same_round = |message: &GroupChatMessage, kind| {
          message.hop_depth == round && message.task.as_ref().is_some_and(|task| {
            task.kind == kind && task.user_msg_id == user_msg_id
          })
        };
        if messages.iter().any(|message| same_round(message, GroupTaskKind::CommanderSummary)) {
          return;
        }
        let already_dispatched = messages.iter().any(|message| same_round(message, GroupTaskKind::CommanderWorker));
        if already_dispatched && messages.iter().any(|message|
          same_round(message, GroupTaskKind::CommanderWorker) &&
            matches!(message.status, GroupReplyStatus::Queued | GroupReplyStatus::Sending | GroupReplyStatus::Streaming)
        ) {
          return;
        }
        if already_dispatched {
          None
        } else {
        if tasks.is_empty() {
          break;
        }
        let previous_len = messages.len();
        let ts = now_ms();
        let stage_label = format!("Pembagian tugas · R{round}");
        let mut created = Vec::with_capacity(tasks.len());
        for (offset, task) in tasks.into_iter().enumerate() {
          let w_msg_id = Uuid::new_v4().hyphenated().to_string();
          let inst = crate::group_orchestrator::build_worker_task_instruction(
            &commander_alias,
            &raw_user_content,
            &task.instruction,
            task.target_member.provider_id.is_hark(),
          );
          let mut reply_task = GroupReplyTask::new(&user_msg_id, &raw_user_content, GroupTaskKind::CommanderWorker);
          reply_task.instruction = Some(inst.clone());
          reply_task.worker_label = Some((task.target_slot, task.target_display_tag));
          locked.store.group_chats[g_idx].messages.push(GroupChatMessage {
            id: w_msg_id.clone(),
            role: "assistant".to_string(),
            sender: Some(task.target_member.clone()),
            sender_name: task.target_alias.clone(),
            content: String::new(),
            created_at_ms: ts + (offset as u64) + 1,
            status: GroupReplyStatus::Queued,
            targets: Vec::new(),
            error: None,
            stage_label: Some(stage_label.clone()),
            hop_depth: round,
            auto_routed_channel: None,
            media: Vec::new(),
            pending_approval: None,
            remote_id: None,
            note_actions: Vec::new(),
            reply_to_id: None,
            task: Some(Box::new(reply_task)),

                                                          ..Default::default()
                                                        });
          created.push((task.target_member, w_msg_id, inst));
        }
        if locked.persist_metadata().is_err() {
          locked.store.group_chats[g_idx].messages.truncate(previous_len);
          return;
        }
        Some((Self::snapshot_from_locked(&locked), created))
        }
      };

      if let Some((snapshot, jobs)) = worker_jobs {
        self.emit_snapshot(&app, &snapshot);
        let worker_futs = jobs.into_iter().enumerate().map(|(idx, (member, msg_id, instruction))| {
          let manager = &self;
          let app = &app;
          let group_id = &group_id;
          let user_msg_id = &user_msg_id;
          let prompt = &raw_user_content;
        async move {
          if idx > 0 {
            tokio::time::sleep(std::time::Duration::from_millis((idx as u64) * 150)).await;
          }
          manager
            .run_group_member_turn_with_failover(
              app, group_id, &member, &msg_id, user_msg_id, prompt,
              Some(&instruction),
              None,
              None,
              round,
              None,
            )
            .await
        }
        });
        futures_util::future::join_all(worker_futs).await;
      }

      let (synth_msg_id, synth_inst) = {
        let mut locked = self.inner.lock().await;
        if self.group_stop_version(&group_id) != stop_ver {
          return;
        }
        let Some(g_idx) = locked
          .store
          .group_chats
          .iter()
          .position(|g| g.id == group_id)
        else {
          return;
        };
        let group = &locked.store.group_chats[g_idx];
        let Ok(worker_outcomes) = Self::commander_worker_results(group, &user_msg_id, round)
        else {
          return;
        };
        let synth_inst = crate::group_orchestrator::build_commander_synthesis_instruction(
          round, max_rounds, &raw_user_content, &worker_outcomes, actual_cmd_key.provider_id.is_hark(),
        );
        let sid = Uuid::new_v4().hyphenated().to_string();
        let stage_label = format!("Rangkuman komandan · R{round}");
        let mut task = GroupReplyTask::new(&user_msg_id, &raw_user_content, GroupTaskKind::CommanderSummary);
        task.instruction = Some(synth_inst.clone());
        task.await_dispatch = actual_cmd_key.provider_id.is_dot() && round < max_rounds;
        task.commander_round_limit = Some(max_rounds);
        locked.store.group_chats[g_idx].messages.push(GroupChatMessage {
          id: sid.clone(),
          role: "assistant".to_string(),
          sender: Some(actual_cmd_key.clone()),
          sender_name: commander_alias.clone(),
          content: String::new(),
          created_at_ms: now_ms(),
          status: GroupReplyStatus::Queued,
          targets: Vec::new(),
          error: None,
          stage_label: Some(stage_label),
          hop_depth: round,
          auto_routed_channel: None,
          media: Vec::new(),
          pending_approval: None,
          remote_id: None,
          note_actions: Vec::new(),
          reply_to_id: None,
          task: Some(Box::new(task)),

                                                        ..Default::default()
                                                      });
        if locked.persist_metadata().is_err() {
          locked.store.group_chats[g_idx].messages.pop();
          return;
        }
        self.emit_snapshot(&app, &Self::snapshot_from_locked(&locked));
        (sid, synth_inst)
      };

      let Some((_, synth_reply)) = self
        .run_group_member_turn_with_failover(
          &app,
          &group_id,
          &actual_cmd_key,
          &synth_msg_id,
          &user_msg_id,
          &raw_user_content,
          Some(&synth_inst),
          None,
          None,
          round,
          None,
        )
        .await
      else {
        break;
      };

      if actual_cmd_key.provider_id.is_hark() {
        let display_synth =
          crate::group_orchestrator::replace_slot_mentions_for_display(&synth_reply, &workers);
        if display_synth != synth_reply {
          self
            .update_group_message_state(
              &app,
              &group_id,
              &synth_msg_id,
              GroupReplyStatus::Done,
              Some(display_synth),
              Some(None),
              true,
            )
            .await;
        }
      }

      if round >= max_rounds {
        break;
      }
      pending_plan =
        crate::group_orchestrator::parse_commander_plan(&synth_reply, &workers, &actual_cmd_key);
    }
  }
}
