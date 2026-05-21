// File: server/src/ws/lobby.rs
// Purpose: Lobby state transitions — join, watch, admit, reject. All mutate
//          RoomState under a single `write().await` scope; no `.await`
//          inside the guard except collecting data.
// Role: The admission workflow described in §4.7.
// Exports: join_lobby, watch_lobby, admit, reject, confirm_headphones (deprecated backwards-compat),
//          ResolvedStudentIdentity
// Depends: tokio, state, protocol, session_log, session_history, auth::magic_link, auth::student
// Invariants: ≤ 1 teacher_conn, ≤ 1 active_session, LobbyEntry placement is
//             XOR between lobby and active_session.
//             Blocked IP → close 1008 "blocked". Plain reject → close 1000.
//             Block-with-ttl → close 1008 "blocked".
//             Student DB lookups (via ResolvedStudentIdentity) happen before the
//             room write lock — no .await under the RwLock guard.
// Last updated: Sprint 32a (2026-05-21) -- authenticated student identity in join_lobby

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Instant;

use tokio::sync::mpsc;

use crate::auth::magic_link::TeacherId;
use crate::auth::student::StudentAccountId;
use crate::state::{ActiveSession, AppState, ClientHandle, LobbyEntry, SlugKey};
use crate::ws::connection::ConnContext;
use crate::ws::protocol::{AcousticProfile, EntryId, ErrorCode, PumpDirective, Role, ServerMsg, Tier, MAX_TIER_REASON_CHARS};
use crate::ws::session_history;
use crate::ws::session_log::{self, SessionLogId};

/// Truncate to at most `max_chars` *characters*. Plain
/// `String::truncate` is byte-based and panics on a non-char-boundary
/// byte. This helper walks `char_indices()` exactly `max_chars + 1`
/// times to find the byte offset of the (max_chars)-th codepoint —
/// that offset is guaranteed to be a valid char boundary, so the
/// in-place `String::truncate` call is safe.
pub(crate) fn truncate_to_chars(mut s: String, max_chars: usize) -> String {
    if let Some((byte_idx, _)) = s.char_indices().nth(max_chars) {
        s.truncate(byte_idx);
    }
    s
}

/// Max `block_ttl_secs` the server will honour (24 hours).
const MAX_BLOCK_TTL_SECS: u32 = 86_400;

#[cfg(test)]
mod truncate_tests {
    use super::truncate_to_chars;

    #[test]
    fn ascii_shorter_than_cap_passes_through() {
        let s = "hello".to_string();
        assert_eq!(truncate_to_chars(s, 200), "hello");
    }

    #[test]
    fn ascii_at_exact_cap_passes_through() {
        let s = "x".repeat(200);
        let out = truncate_to_chars(s.clone(), 200);
        assert_eq!(out, s);
        assert_eq!(out.chars().count(), 200);
    }

    #[test]
    fn ascii_over_cap_is_cut_at_cap() {
        let s = "y".repeat(201);
        let out = truncate_to_chars(s, 200);
        assert_eq!(out.chars().count(), 200);
    }

    #[test]
    fn multibyte_at_boundary_is_preserved() {
        let mut s = "a".repeat(199);
        s.push('中');
        s.push('b');
        assert_eq!(s.chars().count(), 201);
        let out = truncate_to_chars(s, 200);
        assert_eq!(out.chars().count(), 200);
        assert!(out.ends_with('中'), "multibyte codepoint should be intact at cut");
    }

    #[test]
    fn zero_cap_returns_empty() {
        assert_eq!(truncate_to_chars("abc".to_string(), 0), "");
    }

    #[test]
    fn empty_input_is_empty() {
        assert_eq!(truncate_to_chars(String::new(), 200), "");
    }
}

#[cfg(test)]
mod block_tests {
    #[test]
    fn block_ttl_zero_is_plain_reject() {
        // block_ttl_secs = 0 → same as None → close 1000
        let ttl: Option<u32> = Some(0);
        let effective = ttl.filter(|&t| t > 0);
        assert!(effective.is_none());
    }

    #[test]
    fn block_ttl_above_cap_is_clamped() {
        let ttl: Option<u32> = Some(super::MAX_BLOCK_TTL_SECS + 1);
        let effective = ttl.map(|t| t.min(super::MAX_BLOCK_TTL_SECS));
        assert_eq!(effective, Some(super::MAX_BLOCK_TTL_SECS));
    }

    #[test]
    fn block_ttl_at_cap_accepted() {
        let ttl: Option<u32> = Some(super::MAX_BLOCK_TTL_SECS);
        let effective = ttl.map(|t| t.min(super::MAX_BLOCK_TTL_SECS));
        assert_eq!(effective, Some(super::MAX_BLOCK_TTL_SECS));
    }

    #[test]
    fn block_ttl_absent_is_plain_reject() {
        let ttl: Option<u32> = None;
        assert!(ttl.filter(|&t| t > 0).is_none());
    }
}

/// Resolved authenticated student identity — all DB lookups must complete
/// before the room write lock is acquired (no .await under the guard).
pub struct ResolvedStudentIdentity {
    pub student_account_id: StudentAccountId,
    pub display_name: Option<String>,
    /// DB-sourced email that overrides the client-supplied LobbyJoin email.
    pub db_email: Option<String>,
    pub prior_session_count: u32,
}

async fn send(tx: &mpsc::Sender<PumpDirective>, msg: ServerMsg) {
    let _ = tx.send(PumpDirective::Send(msg)).await;
}

async fn send_error(
    tx: &mpsc::Sender<PumpDirective>,
    code: ErrorCode,
    message: impl Into<String>,
) {
    super::pump_send_error(tx, code, message).await;
}

pub async fn join_lobby(
    state: &Arc<AppState>,
    ctx: &mut ConnContext,
    slug: &SlugKey,
    peer_ip: IpAddr,
    email: String,
    browser: String,
    device_class: String,
    tier: Tier,
    tier_reason: Option<String>,
    // acoustic_profile is advisory; teacher override via SetAcousticProfile is authoritative.
    acoustic_profile: Option<AcousticProfile>,
    // Resolved before this call — all DB awaits must happen before the room write lock.
    student_identity: Option<ResolvedStudentIdentity>,
) -> bool {
    // Apply authenticated student identity: DB-sourced email overrides client-supplied.
    let (email, student_account_id, display_name, prior_session_count) =
        match student_identity {
            Some(si) => {
                let email = si.db_email.unwrap_or(email);
                (email, Some(si.student_account_id), si.display_name, Some(si.prior_session_count))
            }
            None => (email, None, None, None),
        };

    let room = match state.room_or_insert(slug.clone()) {
        Ok(r) => r,
        Err(_) => {
            send_error(&ctx.tx, ErrorCode::Internal, "server overloaded").await;
            return true;
        }
    };

    let entry_id = EntryId::new();
    let now_unix = time::OffsetDateTime::now_utc().unix_timestamp();
    let client_handle = ClientHandle {
        id: ctx.id,
        tx: ctx.tx.clone(),
    };

    let (teacher_tx, update, blocked) = {
        let mut rs = room.write().await;
        // Check block list (also sweeps expired entries).
        let blocked = rs.is_blocked(peer_ip);
        if blocked {
            (None, None, true)
        } else if rs.lobby.len() >= state.config.lobby_cap_per_room {
            drop(rs);
            send_error(&ctx.tx, ErrorCode::LobbyFull, "lobby full").await;
            return true;
        } else {
            // Fallback table: Unknown → Speakers; None → Speakers (HeadphonesConfirmed upgrades later).
            let resolved_profile = match acoustic_profile {
                Some(AcousticProfile::IosForced) => AcousticProfile::IosForced,
                Some(AcousticProfile::Headphones) => AcousticProfile::Headphones,
                Some(AcousticProfile::Speakers) | Some(AcousticProfile::Unknown) | None => AcousticProfile::Speakers,
            };
            rs.lobby.push(LobbyEntry {
                id: entry_id,
                email,
                browser,
                device_class,
                tier,
                tier_reason: tier_reason.map(|r| truncate_to_chars(r, MAX_TIER_REASON_CHARS)),
                joined_at: Instant::now(),
                joined_at_unix: now_unix,
                conn: client_handle,
                acoustic_profile: resolved_profile,
                student_account_id,
                display_name,
                prior_session_count,
            });
            let teacher_tx = rs.teacher_conn.as_ref().map(|c| c.tx.clone());
            let update = ServerMsg::LobbyState {
                entries: rs.lobby_view(),
            };
            (teacher_tx, Some(update), false)
        }
    };

    if blocked {
        let _ = ctx.tx.send(PumpDirective::Send(ServerMsg::Error {
            code: ErrorCode::Blocked,
            message: "blocked_by_teacher".into(),
        })).await;
        let _ = ctx.tx.send(PumpDirective::Close {
            code: 1008,
            reason: "blocked".into(),
        }).await;
        return false;
    }

    // Write entry_id back so HeadphonesConfirmed can do a direct lookup.
    ctx.entry_id = Some(entry_id);

    if let (Some(tx), Some(update)) = (teacher_tx, update) {
        send(&tx, update).await;
    }
    true
}

/// Backwards-compat handler for pre-Sprint-20 `HeadphonesConfirmed` message.
/// Upgrades `Speakers → Headphones` only. No-op for `IosForced` (cannot wear
/// headphones on iOS in a way that disables OS AEC) and for `Headphones`
/// (already confirmed). Broadcasts `LobbyState` on a real upgrade.
pub async fn confirm_headphones(state: &Arc<AppState>, ctx: &ConnContext) -> bool {
    let (Some(slug), Some(entry_id)) = (ctx.slug.as_ref(), ctx.entry_id) else {
        send_error(&ctx.tx, ErrorCode::EntryNotFound, "not in lobby").await;
        return true;
    };

    let room = match state.room_or_insert(slug.clone()) {
        Ok(r) => r,
        Err(_) => {
            send_error(&ctx.tx, ErrorCode::Internal, "server overloaded").await;
            return true;
        }
    };

    let (teacher_tx, update) = {
        let mut rs = room.write().await;
        let pos = rs.lobby.iter().position(|e| e.id == entry_id);
        match pos {
            None => {
                drop(rs);
                send_error(&ctx.tx, ErrorCode::EntryNotFound, "entry not found").await;
                return true;
            }
            Some(pos) => {
                match rs.lobby[pos].acoustic_profile {
                    // IosForced: AEC is OS-enforced regardless of headphones — silent no-op.
                    AcousticProfile::IosForced => return true,
                    // Already Headphones — idempotent no-op, suppress duplicate broadcast.
                    AcousticProfile::Headphones => return true,
                    // Speakers (or Unknown, normalized to Speakers at join) → upgrade.
                    AcousticProfile::Speakers | AcousticProfile::Unknown => {
                        rs.lobby[pos].acoustic_profile = AcousticProfile::Headphones;
                    }
                }
                let update = ServerMsg::LobbyState { entries: rs.lobby_view() };
                let teacher_tx = rs.teacher_conn.as_ref().map(|c| c.tx.clone());
                (teacher_tx, update)
            }
        }
    };

    if let Some(tx) = teacher_tx {
        send(&tx, update).await;
    }
    true
}

pub async fn watch_lobby(state: &Arc<AppState>, ctx: &ConnContext, slug: &SlugKey) -> bool {
    let room = match state.room_or_insert(slug.clone()) {
        Ok(r) => r,
        Err(_) => {
            send_error(&ctx.tx, ErrorCode::Internal, "server overloaded").await;
            return true;
        }
    };

    let client_handle = ClientHandle {
        id: ctx.id,
        tx: ctx.tx.clone(),
    };

    let snapshot = {
        let mut rs = room.write().await;
        rs.teacher_conn = Some(client_handle);
        ServerMsg::LobbyState {
            entries: rs.lobby_view(),
        }
    };
    send(&ctx.tx, snapshot).await;
    true
}

enum AdmitOutcome {
    Ok {
        student_tx: mpsc::Sender<PumpDirective>,
        lobby_update: ServerMsg,
        log_id: SessionLogId,
        email: String,
        browser: String,
        device_class: String,
        tier: Tier,
        started_at: i64,
        teacher_id: Option<i64>,
    },
    SessionInProgress,
    EntryNotFound,
}

/// Open session-history rows (student upsert + event open) after a successful
/// session_log write. Best-effort: any DB failure logs a warning and returns
/// without touching the in-progress session.
///
/// `log_id` acts as a session-identity token: the re-lock checks
/// `active_session.log_id == Some(log_id)` so that IDs are only stored on
/// the session that initiated this admit call. If the session disappears or a
/// different session is active (rapid sequential sessions), the newly opened
/// event is closed immediately as an orphan.
pub(crate) async fn open_history_row(
    state: &Arc<AppState>,
    slug: Option<SlugKey>,
    teacher_id: TeacherId,
    log_id: &SessionLogId,
    email: &str,
    started_at: i64,
) {
    let sid = match session_history::upsert_student(&state.db, teacher_id, email).await {
        Ok(id) => id,
        Err(e) => {
            tracing::warn!(error = %e, "session_history upsert_student failed; session continues");
            return;
        }
    };
    let event_id = match session_history::open_event(&state.db, teacher_id, sid, started_at).await {
        Ok(id) => id,
        Err(e) => {
            tracing::warn!(error = %e, "session_history open_event failed; session continues");
            return;
        }
    };
    let mut orphan = true;
    if let Some(ref slug_key) = slug {
        if let Some(room) = state.room(slug_key) {
            let mut rs = room.write().await;
            if let Some(ref mut session) = rs.active_session {
                if session.log_id.as_ref() == Some(log_id) {
                    session.session_event_id = Some(event_id);
                    session.session_student_id = Some(sid);
                    orphan = false;
                }
            }
        }
    }
    if orphan {
        let ended_at = time::OffsetDateTime::now_utc().unix_timestamp();
        if let Err(e) = session_history::close_event(
            &state.db, event_id, teacher_id, ended_at,
            session_log::EndedReason::Disconnect,
        ).await {
            tracing::warn!(error = %e, "session_history orphan close failed");
        }
    }
}

pub async fn admit(state: &Arc<AppState>, ctx: &ConnContext, entry_id: EntryId) {
    let outcome = {
        let Some(slug) = ctx.slug.as_ref() else {
            return;
        };
        let Some(room) = state.room(slug) else {
            return;
        };
        let teacher_id = ctx.candidate_teacher_id;
        let mut rs = room.write().await;
        if rs.active_session.is_some() {
            AdmitOutcome::SessionInProgress
        } else if let Some(pos) = rs.lobby.iter().position(|e| e.id == entry_id) {
            let entry = rs.lobby.remove(pos);
            let student_tx = entry.conn.tx.clone();
            let email = entry.email.clone();
            let browser = entry.browser.clone();
            let device_class = entry.device_class.clone();
            let tier = entry.tier;
            let started_at = time::OffsetDateTime::now_utc().unix_timestamp();
            let log_id = SessionLogId::new();
            rs.active_session = Some(ActiveSession {
                student: entry,
                started_at: Instant::now(),
                log_id: None,
                session_event_id: None,
                session_student_id: None,
                session_teacher_id: teacher_id,
                peak_loss_bp: std::sync::atomic::AtomicU16::new(0),
                peak_rtt_ms: std::sync::atomic::AtomicU16::new(0),
                accompaniment: None,
            });
            let lobby_update = ServerMsg::LobbyState {
                entries: rs.lobby_view(),
            };
            AdmitOutcome::Ok {
                student_tx,
                lobby_update,
                log_id,
                email,
                browser,
                device_class,
                tier,
                started_at,
                teacher_id,
            }
        } else {
            AdmitOutcome::EntryNotFound
        }
    };

    match outcome {
        AdmitOutcome::Ok {
            student_tx,
            lobby_update,
            log_id,
            email,
            browser,
            device_class,
            tier,
            started_at,
            teacher_id,
        } => {
            // Compute TURN credentials for the student (teacher fetches separately via cookie).
            let now_unix = time::OffsetDateTime::now_utc().unix_timestamp();
            let (ice_servers, ttl) = match crate::http::turn::build_ice_servers(&state.config, now_unix) {
                Some((ice, t)) => (Some(ice), Some(t)),
                None => (None, None),
            };
            send(&student_tx, ServerMsg::Admitted { entry_id, ice_servers, ttl }).await;
            send(
                &student_tx,
                ServerMsg::PeerConnected {
                    role: Role::Teacher,
                },
            )
            .await;
            send(
                &ctx.tx,
                ServerMsg::PeerConnected {
                    role: Role::Student,
                },
            )
            .await;
            send(&ctx.tx, lobby_update).await;

            // Spawn DB-heavy session-log writes so the inbound loop is freed
            // immediately to handle the next WS message (e.g. accompaniment_play).
            // Orphan detection inside the task guards against disconnect races.
            if let Some(tid) = teacher_id {
                let pepper = state.session_log_pepper_bytes();
                let email_hash = session_log::hash_email(&email, pepper);
                let state2 = Arc::clone(state);
                let slug2 = ctx.slug.clone();
                tokio::spawn(async move {
                    match session_log::open_row(
                        &state2.db,
                        &log_id,
                        tid,
                        &email_hash,
                        &browser,
                        &device_class,
                        tier,
                        started_at,
                    )
                    .await
                    {
                        Ok(()) => {
                            let mut log_orphan = true;
                            if let Some(ref slug_key) = slug2 {
                                if let Some(room) = state2.room(slug_key) {
                                    let mut rs = room.write().await;
                                    if let Some(ref mut session) = rs.active_session {
                                        session.log_id = Some(log_id.clone());
                                        log_orphan = false;
                                    }
                                }
                            }
                            if log_orphan {
                                let ended_at = time::OffsetDateTime::now_utc().unix_timestamp();
                                if let Err(e) = session_log::close_row(
                                    &state2.db, &log_id, ended_at,
                                    session_log::EndedReason::Disconnect,
                                ).await {
                                    tracing::warn!(error = %e, "session_log orphan close failed");
                                }
                            }
                            open_history_row(&state2, slug2, tid, &log_id, &email, started_at).await;
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "session_log open_row failed; session continues without logging");
                        }
                    }
                });
            }
        }
        AdmitOutcome::SessionInProgress => {
            send_error(&ctx.tx, ErrorCode::SessionInProgress, "session in progress").await;
        }
        AdmitOutcome::EntryNotFound => {
            send_error(&ctx.tx, ErrorCode::EntryNotFound, "entry not found").await;
        }
    }
}

pub async fn reject(
    state: &Arc<AppState>,
    ctx: &ConnContext,
    entry_id: EntryId,
    peer_ip: IpAddr,
    block_ttl_secs: Option<u32>,
) {
    let Some(slug) = ctx.slug.as_ref() else {
        return;
    };
    let Some(room) = state.room(slug) else {
        return;
    };

    // Effective TTL: None or 0 = plain reject; >0 clamped to MAX_BLOCK_TTL_SECS.
    let effective_block_secs = block_ttl_secs
        .filter(|&t| t > 0)
        .map(|t| t.min(MAX_BLOCK_TTL_SECS));

    let outcome = {
        let mut rs = room.write().await;
        if let Some(pos) = rs.lobby.iter().position(|e| e.id == entry_id) {
            let entry = rs.lobby.remove(pos);
            let student_tx = entry.conn.tx.clone();
            let student_ip = peer_ip; // IP associated with this connection

            if let Some(ttl) = effective_block_secs {
                let until = Instant::now() + std::time::Duration::from_secs(ttl as u64);
                rs.block_ip(student_ip, until);
            }

            let updated = ServerMsg::LobbyState {
                entries: rs.lobby_view(),
            };
            Some((student_tx, updated, effective_block_secs.is_some()))
        } else {
            None
        }
    };

    if let Some((student_tx, lobby_update, is_block)) = outcome {
        send(
            &student_tx,
            ServerMsg::Rejected {
                reason: "teacher_rejected".into(),
            },
        )
        .await;
        if is_block {
            // Blocked: close 1008 so the browser can render #blocked-notice.
            let _ = student_tx
                .send(PumpDirective::Close {
                    code: 1008,
                    reason: "blocked".into(),
                })
                .await;
        } else {
            // Plain reject: close 1000 (normal closure).
            let _ = student_tx
                .send(PumpDirective::Close {
                    code: 1000,
                    reason: "teacher_rejected".into(),
                })
                .await;
        }
        send(&ctx.tx, lobby_update).await;
    } else {
        send_error(&ctx.tx, ErrorCode::EntryNotFound, "entry not found").await;
    }
}
