// File: server/src/ws/connection.rs
// Purpose: ConnContext — per-connection state carried through the inbound
//          loop. Owns the pump JoinHandle for the life of the connection.
// Role: Bag of state; no side-effecting functions here.
// Exports: ConnContext
// Depends: tokio, protocol, state
// Invariants: `pump` is joined-or-aborted exactly once, by cleanup() (§4.8).
//             `tx` is the sole handler-owned sender; cleanup drops it so the
//             pump's rx.recv() returns None and the task exits cleanly.
//             `peer_ip` is resolved once at upgrade time and never changes.
//             `last_metrics_at` gates the 5 s session-metrics rate limit.
//             `candidate_student_id` is resolved at upgrade time; DB relationship
//             check (active_teacher_student) happens in handle_lobby_join before
//             the room write lock.
// Last updated: Sprint 32a (2026-05-21) -- candidate_student_id for authenticated student path

use std::net::IpAddr;

use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::auth::magic_link::TeacherId;
use crate::auth::student::StudentAccountId;
use crate::state::{ConnectionId, SlugKey};
use crate::ws::protocol::{EntryId, PumpDirective, Role};

pub struct ConnContext {
    pub id: ConnectionId,
    /// Cookie-derived teacher identity, if any. Resolved to a concrete
    /// `Role` only after the first `LobbyWatch` / `LobbyJoin` and only if
    /// the slug is owned by this teacher.
    pub candidate_teacher_id: Option<TeacherId>,
    /// Cookie-derived student identity, if any. Relationship validity
    /// (active_teacher_student) is checked per-room in handle_lobby_join.
    pub candidate_student_id: Option<StudentAccountId>,
    pub slug: Option<SlugKey>,
    pub role: Option<Role>,
    pub tx: mpsc::Sender<PumpDirective>,
    pub pump: JoinHandle<()>,
    /// Resolved peer IP (CF-Connecting-IP > X-Forwarded-For first token > socket).
    pub peer_ip: IpAddr,
    /// Timestamp of the last accepted SessionMetrics frame (rate-limit: 1/5 s).
    pub last_metrics_at: Option<std::time::Instant>,
    /// The lobby EntryId assigned when this connection called `join_lobby`.
    /// None until `LobbyJoin` is processed; used as direct key for
    /// `HeadphonesConfirmed` without scanning the lobby vec.
    pub entry_id: Option<EntryId>,
}
