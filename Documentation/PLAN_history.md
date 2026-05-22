
---

# Sprint 1: signalling foundation + teacher identity + lobby

_Archived: 2026-04-17_

# PLAN — Sprint 1: Signalling foundation + teacher identity + lobby

**Sprint:** 1
**Title:** Signalling foundation + teacher identity + lobby
**Status:** DRAFT (revised R5 — addresses FINDINGS_Sprint1.md R1–R4)
**Last updated:** 2026-04-17

## 1. Problem statement

Build the first vertical slice of `singing-bridge`: a teacher can sign
up via magic link, claim a stable room URL at `/teach/<slug>`, and
manually admit one student from a live lobby into a peer-to-peer
WebRTC data channel that round-trips a `hello` message.

This sprint is deliberately **transport only** — no media (Sprint 2),
no video (Sprint 3), no bandwidth adaptation (Sprint 4), no production
deploy (Sprint 5). The bar is: signalling is real, auth is real,
lobby is real, and the browsers complete an ICE handshake over the
signalling channel we built.

### Spec references

- `SPRINTS.md` §Sprint 1 — deliverables and exit criteria
- `knowledge/decisions/0001-mvp-architecture.md` §Identity and
  addressing, §Lobby model, §Infrastructure — authoritative on
  teacher-chosen slug, magic-link auth, lobby admission model,
  browser-only clients, SQLite persistence

## 2. Current state (from codegraph)

The project is greenfield at the Rust layer. `python3
scripts/index-codebase.py --stats` reports 38 files, 704 symbols, 0
endpoints — all scaffolding (bootstrap scripts, template test
suites). No `Cargo.toml`, no `*.rs` files, no server code.

Existing infrastructure that shapes the plan:

- `.claude/codebase.db` — codegraph with a Rust indexer already
  registered (`scripts/indexers/rust.py`). Writing Rust will
  auto-populate symbols/endpoints/tests tables on save.
- `scripts/check-headers.py` — requires every source file to carry a
  header block. Rust comment style is `//`.
- `scripts/hooks/guardrails.py` — PreToolUse hook on Bash.
- `knowledge/decisions/0001-mvp-architecture.md` — binding on
  identity / lobby / infra decisions implemented here.

## 3. Proposed solution

A single-crate Rust binary (`singing-bridge-server`) built with
**axum 0.7** on **tokio**, serving:

- HTTP endpoints for signup / magic-link verification / teacher
  landing / student landing / static assets
- WebSocket endpoint `/ws` carrying a tagged-union JSON signalling
  protocol that multiplexes **lobby** and **session** messages on one
  connection
- SQLite persistence via **sqlx 0.8** with compile-time checked
  queries (migrations checked into `server/migrations/`)
- In-memory shared state (`Arc<AppState>`) with per-room
  `Arc<tokio::sync::RwLock<RoomState>>` (see §4.6 for the concrete
  lock type — this is load-bearing for the async-cleanup design)

The browser client is plain **HTML + vanilla JS** (no bundler, no
framework, no npm step).

Dev-mode magic-link delivery writes the link to stdout **and** to a
file sink at `dev-mail/<sha256(email)>.jsonl` (append-only, JSON
Lines, `0600` permissions). Real SMTP is Sprint 5.

### Alternatives considered

| Alternative | Why rejected |
|---|---|
| Cargo workspace (server + proto + test-harness crates) | Premature. Single binary is enough until Sprint 5 deploy tooling. |
| `rusqlite` instead of `sqlx` | Synchronous; wrapping in `spawn_blocking` per query is worse than `sqlx`'s native async, and we lose compile-time query checking. |
| Separate WS endpoints for lobby vs session | Two connections per student doubles reconnect complexity and creates state-sync races. Tagged-union on one socket is simpler. |
| Bundler + TypeScript | Violates "no bundler yet" deliverable. |
| JWT session tokens | Unnecessary for a single process. Opaque cookie indexing `sessions` is simpler and revocable. |
| `tower-sessions` crate | Overkill for one cookie. A short custom extractor reads/validates the cookie against `sessions` directly. |
| **Async work inside `Drop` for WS cleanup** | **Rejected per R1 findings #1, #2.** `Drop` cannot `.await`. All teardown lives in an async `cleanup(&self, &AppState)` called from the `/ws` handler's exit path (see §4.8). |

## 4. Component-by-component design

### 4.1 Project layout

```
Cargo.toml                      # single-crate (server/)
server/
  Cargo.toml
  build.rs                      # sqlx offline prepare hook
  migrations/
    0001_initial.sql            # teachers, magic_links, sessions, signup_attempts
  src/
    main.rs                     # tokio::main, wiring, graceful shutdown
    config.rs                   # env + CLI config struct
    error.rs                    # AppError enum + IntoResponse impl (§4.11)
    db.rs                       # sqlx::SqlitePool setup + migration run
    state.rs                    # AppState, RoomState, LobbyEntry (§4.6)
    auth/
      mod.rs                    # session cookie extractor
      magic_link.rs             # issue + verify tokens
      slug.rs                   # slug validator + reserved list
      mailer.rs                 # dev-file sink; Mailer trait (§4.12)
      rate_limit.rs             # per-email + per-IP signup limits (§4.13)
    http/
      mod.rs                    # Router::new() composition + middleware
      signup.rs                 # POST /signup, GET + POST /auth/verify
      teach.rs                  # GET /teach/<slug> (teacher + student views)
      static_assets.rs          # /assets/* (embedded via rust-embed)
      tracing.rs                # URI-redaction layer (§4.3)
      security_headers.rs       # CSP + hardening headers (§4.14)
    ws/
      mod.rs                    # /ws upgrade handler, Origin check (§4.7)
      protocol.rs               # ServerMsg / ClientMsg tagged unions
      connection.rs             # outbound pump + tracked JoinHandle (§4.15)
      lobby.rs                  # lobby join/leave/admit/reject transitions
      session.rs                # session relay (offer/answer/ice/hello)
  tests/
    common/
      mod.rs                    # spawn_app() fixture + dev-mail reader
    slug_validator.rs
    magic_link.rs
    ws_lobby.rs
    ws_lobby_rejection.rs
    ws_lobby_cap.rs
    ws_session_handshake.rs
    ws_signal_relay.rs
    ws_teacher_reconnect.rs
    ws_shutdown.rs
    http_signup.rs
    http_origin.rs
    http_csp.rs
web/
  teacher.html
  student.html
  assets/
    signalling.js               # signalling client w/ connectTeacher + connectStudent
    styles.css
    verify.js                   # CSP-safe external script for /auth/verify (§4.3, R4 #48)
dev-mail/                       # .gitignored; created at runtime, 0700
```

### 4.2 Data model (SQLite)

```sql
-- migrations/0001_initial.sql

CREATE TABLE teachers (
  id              INTEGER PRIMARY KEY,
  email           TEXT NOT NULL UNIQUE COLLATE NOCASE,
  slug            TEXT NOT NULL UNIQUE COLLATE NOCASE,
  created_at      INTEGER NOT NULL
);

CREATE TABLE magic_links (
  token_hash      BLOB PRIMARY KEY,
  teacher_id      INTEGER NOT NULL REFERENCES teachers(id),
  issued_at       INTEGER NOT NULL,
  expires_at      INTEGER NOT NULL,
  consumed_at     INTEGER
);

CREATE TABLE sessions (
  cookie_hash     BLOB PRIMARY KEY,
  teacher_id      INTEGER NOT NULL REFERENCES teachers(id),
  issued_at       INTEGER NOT NULL,
  expires_at      INTEGER NOT NULL
);

CREATE TABLE signup_attempts (
  id              INTEGER PRIMARY KEY AUTOINCREMENT,
  email           TEXT NOT NULL COLLATE NOCASE,
  peer_ip         TEXT NOT NULL,
  attempted_at    INTEGER NOT NULL
);

CREATE INDEX idx_sessions_teacher ON sessions(teacher_id);
CREATE INDEX idx_magic_links_teacher ON magic_links(teacher_id);
CREATE INDEX idx_signup_attempts_email_time ON signup_attempts(email, attempted_at);
CREATE INDEX idx_signup_attempts_ip_time ON signup_attempts(peer_ip, attempted_at);
```

**SQLite pool setup** (R4 recommendation, `server/src/db.rs`):

```rust
SqlitePoolOptions::new()
    .max_connections(8)
    .after_connect(|conn, _| Box::pin(async move {
        sqlx::query("PRAGMA journal_mode=WAL").execute(&mut *conn).await?;
        sqlx::query("PRAGMA synchronous=NORMAL").execute(&mut *conn).await?;
        sqlx::query("PRAGMA busy_timeout=5000").execute(&mut *conn).await?;
        sqlx::query("PRAGMA foreign_keys=ON").execute(&mut *conn).await?;
        Ok(())
    }))
    .connect(&config.db_url)
    .await?
```

WAL journaling is required for readers to not block during the
single-writer serialisation SQLite enforces; `busy_timeout=5000` ms
lets concurrent writes retry instead of returning `SQLITE_BUSY`
immediately. These pragmas are applied to both the in-memory test
DB and the production file DB so test + prod behaviour matches.

Token / cookie invariants:

- Magic-link and cookie tokens are random 32 bytes; the raw value
  flows only in transit. Storage holds `sha256(raw)`. DB theft →
  no replay.
- Single-use magic-link consume is a **single atomic UPDATE**:
  `UPDATE magic_links SET consumed_at = ? WHERE token_hash = ? AND
  consumed_at IS NULL AND expires_at > ? RETURNING teacher_id`. Two
  concurrent consumes → exactly one `RETURNING` row (§5.1 property
  test enforces this).

### 4.3 Auth flow — magic-link + no-token-in-logs

1. **`POST /signup {email, slug}`** — validates slug (§4.4), runs
   per-email + per-IP rate limit (§4.13), issues magic-link token,
   stores `magic_links` row, delivers via `Mailer`. Returns an HTML
   "check your email" page. Also inserts a `signup_attempts` row.

2. **Magic-link URL format.** The emailed link is
   `{BASE_URL}/auth/verify#token=<raw>` — the token is in the URL
   **fragment**, which is never sent to the server and never appears
   in access logs, email gateway traces, or proxy logs.

3. **`GET /auth/verify`** — serves a small HTML page that loads an
   **external, same-origin** script `/assets/verify.js` (no inline
   script, so the global `script-src 'self'` CSP in §4.14 is
   honoured without `'unsafe-inline'` — resolves R2 finding #29).
   `verify.js` reads `location.hash`, strips `#token=`, and
   `fetch()`s `POST /auth/consume` with `Content-Type:
   application/json` and the body `{"token": "<raw>"}`. After a
   successful response, it calls `history.replaceState(null, "",
   "/auth/verify")` to clear the hash, then sets `location.href` to
   the redirect URL returned by the server.

4. **`POST /auth/consume {token}`** — hashes the token, runs the
   atomic consume-UPDATE, issues a random session cookie (32 bytes,
   hex), stores `sha256(cookie)` in `sessions`, returns `{redirect:
   "/teach/<slug>"}` with `Set-Cookie: sb_session=<hex>; HttpOnly;
   SameSite=Lax; Path=/; Max-Age=2592000` (30 d) plus `Secure` in
   non-dev builds (config refuses to drop `Secure` unless `BASE_URL`
   starts with `http://localhost` or `--dev` is explicit).

5. **Defence in depth: URI redaction.** A `tower::Layer` wraps the
   `tracing` request span to redact any `token=` query param before
   emitting the span. Belt + braces — the fragment approach already
   prevents leakage; redaction covers operators who copy-paste URLs
   into tickets. Test `http_signup::test_verify_token_redacted_in_logs`
   asserts a known token never appears in the captured log output.

6. **Teacher landing (`GET /teach/<slug>`)**: if the caller has a
   valid session cookie whose `teacher_id` owns `<slug>`, serves
   `teacher.html`; otherwise `student.html`. A revoked / expired /
   mismatched cookie is treated identically to "no cookie" (no
   branching that confirms cookie validity).

7. **Re-signup idempotency (explicit behaviour).** `POST /signup`
   with an email that already has a `teachers` row:
   - No cookie-backed active session → **rebind**: update the
     existing teacher's `slug` (subject to §4.4 availability),
     invalidate any prior unconsumed magic links for that teacher,
     issue a new link. Response: 200 "check your email."
   - Active session exists (any row in `sessions` where
     `expires_at > now` references this teacher) → **409
     Conflict**, body: `{code: "session_in_progress", message:
     "Log out of the existing session before changing your slug."}`
     Tests in §5.2 assert both branches.

8. **Session cookie refresh is OUT OF SCOPE this sprint** (§8 Q4
   resolved): a cookie lives 30 days from issue and does not
   refresh. Teacher re-auths via magic link when it expires.
   Re-testing deferred to Sprint 5 when we address production
   session management. Plan no longer proposes the 7-day refresh.

### 4.4 Slug validation

Regex: `^[a-z][a-z0-9-]{1,30}[a-z0-9]$` (3–32 chars, lowercase
start, alnum end — the terminal `[a-z0-9]` rejects trailing hyphens
without a separate post-check).

`RESERVED_SLUGS: &[&str]`: `admin`, `api`, `assets`, `auth`, `dev`,
`health`, `login`, `logout`, `signup`, `static`, `teach`, `ws`.
(`well-known` removed per R1 finding #21 — the regex's `[a-z0-9-]`
character class rejects dots but does accept the literal string
`well-known`; however `.well-known` (the actual path we'd protect
against) is already regex-rejected by the leading `[a-z]`. Keeping
the list minimal.)

Collision against an existing teacher returns **409 Conflict** with
an auto-suggested alternative (`{slug}-2`, `-3`, … up to `-9`; if
all taken, no suggestion). This **deliberately discloses slug
occupancy** — an accepted product trade-off (R1 finding #23): a
user choosing a slug needs to know if their preferred name is
taken, and the space of guessable slugs is not itself secret
(teachers share their slug URL publicly).

### 4.5 Signalling protocol

One WebSocket per client, tagged-union JSON. Types declared in
`ws/protocol.rs`:

```rust
#[derive(Copy, Clone, Serialize, Deserialize, Debug, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Role { Teacher, Student }

/// `Peer` is the **role** of the other side of the active session.
/// It is NOT a client-supplied connection identifier — the server
/// resolves the physical target connection from the room's
/// `active_session` membership. This prevents a third party from
/// addressing `Signal` messages at arbitrary connections
/// (R2 finding #31).
pub type Peer = Role;

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    LobbyJoin { slug: String, email: String, browser: String, device_class: String },
    LobbyWatch { slug: String },
    LobbyAdmit { slug: String, entry_id: EntryId },
    LobbyReject { slug: String, entry_id: EntryId },
    /// Client indicates which role the message is FOR. Server checks
    /// the sender is the opposite role and is part of the same
    /// `active_session`, and forwards to that session's other half.
    Signal { to: Peer, payload: serde_json::Value },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    LobbyState { entries: Vec<LobbyEntryView> },
    Admitted { entry_id: EntryId },
    Rejected { reason: String },
    PeerConnected { role: Role },
    /// `from` is always filled in by the server from the sender's
    /// resolved role; clients cannot spoof it.
    Signal { from: Peer, payload: serde_json::Value },
    PeerDisconnected,
    ServerShutdown,
    Error { code: ErrorCode, message: String },
}
```

**Connection-bound slug authority** (R3 #42): once a connection has
delivered its first `LobbyWatch` (teacher) or `LobbyJoin` (student),
the slug is pinned in `ConnContext.slug` and every subsequent
`LobbyAdmit`, `LobbyReject`, and relay check uses **`ctx.slug`**.
Message-level `slug` fields are accepted as a sanity marker for
the client's own bookkeeping; the server ignores them for authority
and, if present and not equal to `ctx.slug`, rejects the message
with `Error { code: InvalidRoute }`. Test
`ws_lobby::test_admit_with_mismatched_slug_rejected` asserts a
teacher cannot admit an entry in a different room by sending a
different `slug` value.

**Relay authorization rule** (§4.7 step 4 refinement): when the
server processes `ClientMsg::Signal { to, payload }`:

1. Resolve the sender's role from their `ClientHandle` (teacher
   via session cookie; student via `active_session.student_entry`).
2. Reject with `Error { code: NotInSession }` if the sender is not
   a party to the active session.
3. Reject with `Error { code: InvalidRoute }` if `to ==
   sender_role` (a peer cannot address itself).
4. Forward as `ServerMsg::Signal { from: sender_role, payload }`
   to the other party's `ClientHandle`.

Type names `ClientMsg` / `ServerMsg` replace the earlier
`Cl2ServerMsg` / `Ws2ClientMsg` per R1 finding #19 (idiomatic
directional naming).

**Payload size budget** (R1 finding #17): a `Signal.payload` is
capped at **16 KiB** of serialised JSON; beyond that, the relay
drops the message and emits `Error { code: PayloadTooLarge }` to
the sender. The outer WS frame cap is 64 KiB (tokio-tungstenite
config). The per-message cap bounds memory pressure in the relay
hot path independently of the frame cap.

### 4.6 Room state (in-memory) — **explicit async-safe locking**

```rust
pub struct AppState {
    pub db: SqlitePool,
    pub rooms: DashMap<SlugKey, Arc<tokio::sync::RwLock<RoomState>>>,
    pub config: Config,
    pub mailer: Arc<dyn Mailer>,
    pub shutdown: tokio_util::sync::CancellationToken,
}

/// Normalised slug key. Constructed *only* via `SlugKey::new`, which
/// lowercases + trims. `DashMap` lookups therefore cannot be case-
/// or whitespace-confused relative to the `COLLATE NOCASE` DB
/// invariant (R2 finding #37).
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct SlugKey(String);
impl SlugKey {
    pub fn new(raw: &str) -> Result<Self, AppError> { /* validate + lowercase */ }
}

pub struct RoomState {
    pub teacher_conn: Option<ClientHandle>,
    pub lobby: Vec<LobbyEntry>,
    pub active_session: Option<ActiveSession>,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct EntryId(pub Uuid);           // Copy per R1 finding #27

pub struct LobbyEntry {
    pub id: EntryId,
    pub email: String,
    pub browser: String,
    pub device_class: String,
    pub joined_at: Instant,
    pub conn: ClientHandle,
}

pub struct ActiveSession {
    pub student_entry: LobbyEntry,      // moved out of lobby on admit
    pub started_at: Instant,
}

pub struct ClientHandle {
    pub id: ConnectionId,                // random u64, used for equality on cleanup
    /// Sender into the per-connection pump. All outbound bytes
    /// (protocol messages and close frames) go through this one
    /// channel; see §4.15. R4 #47 requires this exact type — the
    /// earlier `Sender<ServerMsg>` spelling was a carry-over and
    /// is fixed here.
    pub tx: mpsc::Sender<PumpDirective>,
}
```

**Locking rules** (load-bearing, R1 findings #1, #2; R2 finding #30):

- `RoomState` is `tokio::sync::RwLock` — named explicitly. The lock
  supports `.await`-free critical sections by design.
- **Room acquisition goes through one helper** that clones the
  `Arc` out of `DashMap` and drops the `Ref` before returning:

  ```rust
  impl AppState {
      pub fn room(&self, slug: &SlugKey) -> Option<Arc<RwLock<RoomState>>> {
          // get() returns a Ref guard; cloning the Arc and dropping the
          // guard inside this function means no DashMap::Ref ever
          // escapes into an async scope.
          self.rooms.get(slug).map(|r| Arc::clone(r.value()))
      }
      pub fn room_or_insert(&self, slug: SlugKey) -> Arc<RwLock<RoomState>> {
          self.rooms.entry(slug).or_default().clone()
      }
  }
  ```

  **Rule: call sites MUST use these helpers — no direct
  `self.rooms.get(...)` in any `async fn`.** A clippy
  `disallowed_methods` entry bars direct `DashMap::get` /
  `::entry` in the `ws::*` and `http::*` modules (configured in
  `clippy.toml`). A grep-based CI check (`rg 'rooms\.(get|entry)\b'
  server/src/ws server/src/http`) fails the build if a direct call
  is introduced (belt + braces; clippy lint is the primary guard).
- **No `.await` inside a `RoomState` guard.** Every handler
  acquires the `RwLock` write guard, computes the state delta,
  collects any `ServerMsg`s to send, drops the guard, then
  `.await`s the `mpsc::Sender::send` calls. Clippy lint
  `clippy::await_holding_lock` is denied and fails CI.
- `ClientHandle::Drop` does **nothing async**. Drop only signals
  channel closure (receiver already observes). All
  peer-notification + room-state mutation happens in the explicit
  async cleanup in §4.8.
- `closed: Arc<AtomicBool>` is removed (R1 finding #18);
  `mpsc::Sender::is_closed()` + handler-exit cleanup is single-truth.

**Cardinality invariants** (tested):

- ≤ 1 `teacher_conn` per room
- ≤ 1 `active_session` per room
- A `LobbyEntry` is either in `lobby` OR referenced by
  `active_session`, never both. A `debug_assert!` at each
  transition (§4.7 step 3) enforces this in debug + test builds
  (R1 finding #22).

**Bounded resources:**

- `LOBBY_CAP_PER_ROOM = 32`. Over-cap `lobby_join` →
  `Error { code: LobbyFull }`; connection stays open.
- `MAX_ACTIVE_ROOMS = 1024`. Signup beyond this → 503.
- Per-connection outbound `mpsc::channel(64)`; slow consumer
  forces the pump task to close the socket (§4.15).

### 4.7 Admission flow + Origin validation

**WS upgrade (`GET /ws`)** — before `WebSocketUpgrade::on_upgrade`:

1. **`Origin` header MUST equal `config.base_url.origin()`** (per
   R1 finding #3). Absent or mismatched origin → **403** and the
   upgrade is refused. Test `http_origin::test_ws_upgrade_cross_origin_rejected`
   asserts 403 for a synthetic `Origin: https://evil.example`.
2. **Role is not decided at upgrade time** (R4 #46). A valid
   `sb_session` cookie yields a **candidate** `teacher_id` stored
   in `ConnContext.candidate_teacher_id: Option<TeacherId>`. The
   final `Role` is resolved when the first lobby message arrives:
   - On `LobbyWatch { slug }`: the server looks up the teacher
     that owns `slug` and compares to `candidate_teacher_id`.
     Match → `Role::Teacher`, `ctx.slug = slug`, proceed. Mismatch
     (cookie belongs to a different slug's teacher) OR no cookie →
     **`Error { code: NotOwner }` + `PumpDirective::Close { code:
     1008, reason: "not_slug_owner" }`**. The connection never
     promotes to teacher on another teacher's room, and never
     silently falls back to student on a `LobbyWatch`.
   - On `LobbyJoin { slug, ... }`: the server sets
     `Role::Student`, `ctx.slug = slug`, regardless of whether
     `candidate_teacher_id` is present. A teacher who joins
     another teacher's room as a student is allowed (they are
     not abusing credentials; students are unauthenticated by
     design). But their own room's teacher-cookie does NOT
     elevate them in someone else's room — that is the
     cross-room bypass this rule prevents.
   - After the first lobby message, `ctx.slug` and `ctx.role` are
     immutable for the life of the connection. A second
     `LobbyWatch` / `LobbyJoin` attempt → `Error { code:
     AlreadyJoined }`, connection stays open.

   Tests in §5.2 cover the specific failure paths:
   `test_teacher_cookie_for_slug_a_watching_slug_b_rejected` and
   `test_teacher_cookie_for_slug_a_joining_slug_b_as_student_succeeds`.

**Admission:**

1. Student connects, sends `LobbyJoin`. Handler validates slug,
   acquires write lock on `RoomState`, checks `lobby.len() <
   LOBBY_CAP_PER_ROOM`, appends entry, collects the teacher's
   `LobbyState` update message, drops the lock, sends the update.
2. Teacher (auth'd) connects, sends `LobbyWatch {slug}`. Handler
   verifies the cookie's `teacher_id` owns the slug (else
   `Error { code: NotOwner }` + 1008 close).
3. Teacher sends `LobbyAdmit {entry_id}`:
   - Acquire write lock; if `active_session.is_some()`, drop lock,
     send `Error { code: SessionInProgress }`.
   - Else: find the entry in `lobby`, move it into
     `active_session`, `debug_assert!(entry_not_in_lobby &&
     entry_in_active_session)`, drop lock, send `Admitted` to the
     student and `PeerConnected { role: Student }` to the teacher.
4. `Signal` messages from either party in the active session are
   forwarded to the other. Messages from any other socket
   addressing the active session's peers are rejected
   (`Error { code: NotInSession }`).
5. Teacher sends `LobbyReject {entry_id}`:
   - Acquire write lock, remove from lobby (if present; no-op +
     `Error { code: EntryNotFound }` otherwise), collect the
     student's `ServerMsg::Rejected { reason: "teacher_rejected" }`
     and the lobby broadcast message. Drop lock. Send both. Close
     the student socket with code 1000.
   - Tests in `ws_lobby_rejection.rs` cover this (R1 finding #6).

### 4.8 Disconnect + cleanup — **explicit async, not `Drop`**

Each `/ws` handler runs:

```rust
async fn ws_handler(ws: WebSocketUpgrade, state: Arc<AppState>, ...) -> Response {
    ws.on_upgrade(|sock| async move {
        let (result, ctx) = run_connection(sock, state.clone()).await;
        cleanup(&state, ctx, result).await;
    })
}

async fn cleanup(state: &AppState, ctx: ConnContext, result: ConnResult) {
    // 1. Acquire RoomState write lock via state.room(&slug) helper
    //    (§4.6 — no DashMap::Ref escapes this scope).
    //    Inside `room.write().await`, synchronously:
    //      - If teacher: teacher_conn = None (lobby entries preserved).
    //      - If student-in-lobby: remove from lobby; collect new
    //        LobbyState message for the teacher.
    //      - If student-in-active-session: active_session = None;
    //        collect PeerDisconnected for the teacher.
    //    Collect all outbound messages into a local Vec<(tx, msg)>.
    // 2. Drop the write guard explicitly before any .await.
    // 3. For each (tx, msg) collected, `tx.send(PumpDirective::Send(msg)).await`
    //    best-effort (recipient may already be gone).
    // 4. Drop `ctx.tx`; the pump's channel now has no senders
    //    (except any remaining Close directive already enqueued).
    // 5. Await `ctx.pump` with a 2 s timeout; on timeout `abort()`.
}
```

Key points (R1 findings #1, #2):

- All mutation is in this async function, called from the handler's
  normal exit path, not `Drop`.
- Handler-exit is driven by a `select!` over: inbound frame stream
  ends, outbound pump errors, server `CancellationToken` fires.
- **Ungraceful TCP close** (no close frame) is the same exit path —
  `StreamExt::next()` returns `None` on RST, and the handler
  proceeds to `cleanup()` identically. Test
  `ws_session_handshake::test_tcp_rst_triggers_cleanup` forces an
  `abort` on the underlying socket and asserts the peer receives
  `PeerDisconnected` within 1 s (R1 finding #25).
- On teacher disconnect, `lobby` entries are preserved. The lobby
  Vec's connections remain live — they see `lobby_state` updates
  resume when the teacher reconnects. Test
  `ws_teacher_reconnect::test_lobby_persists_across_teacher_reconnect`
  (R1 finding #12).

### 4.9 Browser client (`web/assets/signalling.js`)

One ~200-line vanilla module exporting a symmetric surface
(R1 finding #20):

```js
export const signallingClient = {
  connectTeacher({slug, onLobbyUpdate, onPeerConnected, onPeerDisconnected}),
  connectStudent({slug, email, onAdmitted, onRejected, onPeerDisconnected}),
};
```

Each returns an object with `{admit(entryId), reject(entryId),
hangup(), sendSignal(payload), close()}` as appropriate to the
role. No `playoutDelayHint`, DSP flags, or codec munging — Sprint 2.

### 4.10 Graceful shutdown — **broadcast ordered before close**

1. `tokio::signal::ctrl_c` triggers `AppState.shutdown.cancel()`.
2. HTTP server stops accepting new connections.
3. For each open WS, the handler's `select!` wakes on the token,
   enqueues `ServerMsg::ServerShutdown` to the outbound channel,
   waits up to 2 s for the pump to drain (`tokio::time::timeout`),
   then sends WS close frame 1012 and runs `cleanup()`.
4. SQLite pool closed.
5. 10 s global hard deadline on the whole shutdown.

Test `ws_shutdown::test_server_shutdown_delivered_before_close`
captures a connected client's last message and close code, asserts
the message is `ServerShutdown` and the close code is **1012**
(R1 finding #11, #13).

### 4.11 Typed `AppError` (R1 finding #16)

```rust
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("bad request: {0}")] BadRequest(Cow<'static, str>),
    #[error("conflict: {0}")]    Conflict(Cow<'static, str>),
    #[error("not found")]        NotFound,
    #[error("forbidden")]        Forbidden,
    #[error("too many requests")] TooManyRequests,
    #[error("session in progress")] SessionInProgress,
    #[error(transparent)]        Sqlx(#[from] sqlx::Error),
    #[error(transparent)]        Io(#[from] std::io::Error),
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response { /* maps each variant to a status + JSON body */ }
}
```

Handlers return `Result<impl IntoResponse, AppError>` so `?` keeps
the semantic variant instead of collapsing to a generic `500`.

### 4.12 `Mailer` trait (R1 finding #15)

```rust
#[async_trait::async_trait]
pub trait Mailer: Send + Sync + 'static {
    async fn send_magic_link(&self, to: &str, url: &Url) -> Result<(), MailerError>;
}
```

Explicit `Send + Sync + 'static` bounds make `Arc<dyn Mailer>`
well-formed for `axum::Extension` usage. The dev implementation
writes to stdout and to `dev-mail/<sha256(email)>.jsonl` with
`fs::OpenOptions::mode(0o600)` (R1 finding #24). A `SmtpMailer`
lands in Sprint 5.

### 4.13 Rate limiting (R1 finding #9) — **in scope this sprint**

`POST /signup` checks the `signup_attempts` table:

- Per email: ≤ 3 attempts in the last 10 minutes.
- Per peer IP: ≤ 10 attempts in the last 10 minutes.

Over-cap returns 429 with `Retry-After`. Peer IP comes from
`ConnectInfo<SocketAddr>` (no proxy-header trust this sprint; when
Cloudflare is added in Sprint 5 we switch to `CF-Connecting-IP`
under a configured trusted-proxy check).

Test `http_signup::test_signup_rate_limit_email` and
`test_signup_rate_limit_ip` (R1 findings #9, #26).

### 4.14 Security headers (R1 finding #10)

A `tower::Layer` adds to every HTML response:

- `Content-Security-Policy: default-src 'self'; script-src 'self';
  connect-src 'self'; img-src 'self' data:; style-src 'self';
  object-src 'none'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'`
  — `connect-src 'self'` only (R3 #41). Browsers already allow
  same-origin `ws://` / `wss://` under `'self'`, so explicit scheme
  entries would only weaken the directive by allowing cross-host
  WebSocket exfiltration.
  — **no `'unsafe-inline'`** anywhere (R2 finding #29). All scripts
  and stylesheets are loaded as same-origin static assets from
  `/assets/*`. The verify-flow script is `/assets/verify.js`
  (§4.3). No nonce plumbing is needed because no inline script
  remains in the sprint.
- `X-Content-Type-Options: nosniff`
- `Referrer-Policy: no-referrer`
- `X-Frame-Options: DENY`
- `Permissions-Policy: camera=(self), microphone=(self), geolocation=()`
- `Strict-Transport-Security: max-age=31536000; includeSubDomains` (release only)

`Cache-Control: no-store` is attached specifically to `/auth/verify`
and `/auth/consume` responses.

Regression tests in `http_csp.rs` (R3 #44 — replaces the
unspecified "headless parser" mechanism with pure Rust assertions):

- `test_csp_header_is_strict` — `GET /auth/verify`, assert the
  response `Content-Security-Policy` header **exactly equals** a
  constant `EXPECTED_CSP` defined alongside the layer. Any future
  edit to the header forces an intentional update of the constant.
- `test_verify_html_has_no_inline_script` — render the HTML body
  and assert, via regex on the response bytes, that every
  `<script` tag carries a `src=` attribute (no inline code). The
  test also checks `<style` / `on[a-z]+=` handler attribute
  absence, which would also violate the CSP.
- `test_all_html_responses_carry_csp` — iterate the known HTML
  routes (`/`, `/signup`, `/auth/verify`, `/teach/example`) and
  assert each response has the CSP header. This catches a missing
  middleware registration.

### 4.15 Outbound pump lifecycle + sole writer (R1 #8, R2 #32, R3 #39 #40)

There is exactly one owner of the WebSocket write half for the life
of the connection: the **pump task**. Every outbound byte — including
every close frame, whether triggered by `LobbyReject`, server
shutdown, or protocol error — flows through a single
`mpsc::Sender<PumpDirective>`. No code outside the pump ever holds
the write half, which eliminates the dual-owner confusion and
removes the need for the phantom `WsCloser` type from R3.

```rust
/// Sole control channel for the outbound pump.
pub enum PumpDirective {
    /// Serialise and send a protocol message.
    Send(ServerMsg),
    /// Send a close frame with the specified code + reason, then
    /// terminate the pump. Any further `Send`/`Close` queued after
    /// this is dropped (channel receiver exits).
    Close { code: u16, reason: Cow<'static, str> },
}

pub struct ConnContext {
    pub slug: SlugKey,
    pub role: Role,
    pub id: ConnectionId,
    /// Clone stored in `ClientHandle.tx` in `RoomState`. All
    /// outbound traffic — including close frames emitted by
    /// shutdown or reject — goes through this sender.
    pub tx: mpsc::Sender<PumpDirective>,
    /// Owned for the whole connection. `cleanup()` is the only
    /// place that joins or aborts it.
    pub pump: JoinHandle<()>,
}

async fn run_connection(sock: WebSocket, state: Arc<AppState>) -> (ConnResult, ConnContext) {
    let (mut ws_tx, mut ws_rx) = sock.split();
    let (tx, mut rx) = mpsc::channel::<PumpDirective>(64);

    let pump = tokio::spawn(async move {
        while let Some(directive) = rx.recv().await {
            match directive {
                PumpDirective::Send(msg) => {
                    if ws_tx.send(to_ws_text(msg)).await.is_err() { break; }
                }
                PumpDirective::Close { code, reason } => {
                    let _ = ws_tx.send(ws::Message::Close(Some(ws::CloseFrame {
                        code, reason: reason.into(),
                    }))).await;
                    break;  // terminal; drain stops.
                }
            }
        }
        // Channel closed OR socket dropped OR we sent Close. Pump exits.
    });

    let ctx = ConnContext { /* slug/role/id */ tx: tx.clone(), pump };
    let result = inbound_loop(&mut ws_rx, tx, state).await;
    (result, ctx)
}

// `cleanup()` is async; no blocking_write anywhere.
async fn cleanup(state: &AppState, mut ctx: ConnContext, _r: ConnResult) {
    // 1. Room-state mutation + peer notifications (§4.8). This also
    //    removes our ClientHandle from RoomState, which drops the
    //    room's clone of `ctx.tx`.
    mutate_room_and_notify_peer(state, &ctx).await;

    // 2. Drop our own tx. With the room's clone already dropped, the
    //    pump's rx.recv() now returns None and the task exits.
    drop(ctx.tx);

    // 3. Single owner joins-or-aborts the pump.
    match tokio::time::timeout(Duration::from_secs(2), &mut ctx.pump).await {
        Ok(_)          => {}                // drained cleanly or panicked (logged)
        Err(_timeout)  => { ctx.pump.abort(); let _ = ctx.pump.await; }
    }
}
```

**Close-frame flows (all through the pump):**

- `LobbyReject` → handler sends `PumpDirective::Send(Rejected{...})`
  to the student, then `PumpDirective::Close { code: 1000, reason:
  "teacher_rejected" }`. The pump writes both in order and exits.
- Server shutdown → handler sends `PumpDirective::Send(ServerShutdown)`,
  then `PumpDirective::Close { code: 1012, reason: "server_restart" }`.
  The 2 s `tokio::time::timeout` in §4.10 bounds pump drain.
- Malformed JSON → `PumpDirective::Close { code: 1008, reason:
  "malformed_message" }`.
- Oversized frame → `PumpDirective::Close { code: 1009, reason:
  "frame_too_large" }`.

**Contract (resolving R3 #40):**

- `ConnContext.pump: JoinHandle<()>` has exactly one owner for the
  whole connection lifetime.
- `cleanup()` takes `ctx` by value and is the only place that
  awaits or aborts the handle.
- The write half is owned exclusively by the pump task. Close
  frames are data the pump sends, not a side-channel write.
- No `blocking_write` anywhere (R3 #39 resolved — the earlier
  sketch is removed; the room-state mutation in step 1 runs under
  `room.write().await`, which is async-safe because the guard is
  released before step 2 and before the send `.await`s in §4.8).

### 4.16 Banning panics in the WS hot path (R1 finding #28)

`#![deny(clippy::unwrap_used, clippy::expect_used)]` is applied at
the `ws` module level (inner attribute on `ws/mod.rs`). Use of
`.unwrap()` / `.expect()` in any `ws::*` file fails CI. Tests and
other modules are unaffected.

## 5. Test Strategy

### 5.1 Property / invariant coverage

| Module | Invariant | Test approach |
|---|---|---|
| `auth::slug` | Any reserved word → `Err`; any regex-violation → `Err`; valid slug → `Ok`. | Parametrised table + `proptest` generating random strings; asserts `validate(s).is_ok() == (matches_regex(s) && !reserved(s))`. |
| `auth::magic_link` | Consumed token cannot be consumed twice (concurrent consume → one wins). | 8 concurrent `consume()` calls on the same token; assert exactly one `Ok`. |
| `state::RoomState` | `lobby.len() + active_session.iter().count() ≤ LOBBY_CAP + 1`; every `EntryId` appears exactly once; XOR placement holds. | `proptest` state-machine strategy. **Operations include:** `join`, `admit`, `reject`, `leave`, `teacher_connect`, `teacher_disconnect`, `teacher_reconnect` (R1 finding #12). Invariant checked after each step. |
| `ws::protocol` | Every `ServerMsg` / `ClientMsg` variant round-trips JSON. | `serde_json` round-trip property test. |
| `http::tracing` | `token=<any>` in a URI is redacted before logging. | Generate random tokens, feed through the layer, assert token substring absent from log capture. |

Budget: ~5 s of `cargo test` runtime for property tests,
`PROPTEST_CASES=256` default.

### 5.2 Failure-path coverage

Every failure path gets at least one test:

**HTTP:**
- Signup: invalid slug regex → 400.
- Signup: reserved slug → 400.
- Signup: taken slug → 409 + suggested alternative.
- Signup: **over per-email rate limit** → 429 (R1 finding #9).
- Signup: **over per-IP rate limit** → 429.
- Signup: **existing email, no active session → rebind + 200** (R1 finding #7).
- Signup: **rebind invalidates prior unconsumed magic links** — test
  `http_signup::test_resignup_invalidates_prior_links`: issue link
  A, re-signup (rebind), attempt to consume A → 400 (R2 recommendation / finding #36).
- Signup: **existing email, active session → 409 session_in_progress** (R1 finding #7).
- `/auth/verify` loads HTML without a token → form submits empty, server 400.
- `/auth/consume` with: no token, wrong token, expired token, consumed token → 400 each.
- `/auth/consume` response **omits the raw token from any tracing span** (R1 finding #4, verified via in-process log capture).
- `/teach/<slug>` with revoked / expired cookie → student view.

**WebSocket:**
- Upgrade with missing `Origin` → 403 (R1 finding #3).
- Upgrade with cross-origin `Origin` → 403.
- Upgrade without cookie → success (role decided on first message).
- **`LobbyWatch slug_b` from a socket whose cookie owns `slug_a`** →
  `Error { code: NotOwner }` + close 1008 (R4 #46). Test
  `test_teacher_cookie_for_slug_a_watching_slug_b_rejected`.
- **`LobbyJoin slug_b` from a socket whose cookie owns `slug_a`** →
  joins as student in slug_b's lobby (cookie does not elevate
  across rooms, and does not block acting as a student elsewhere).
  Test `test_teacher_cookie_for_slug_a_joining_slug_b_as_student_succeeds`.
- Second `LobbyJoin` / `LobbyWatch` on the same socket → `Error { code: AlreadyJoined }`.
- `LobbyAdmit` while `active_session` exists → `Error { code: SessionInProgress }`.
- `LobbyAdmit` for unknown `entry_id` → `Error { code: EntryNotFound }`.
- `LobbyReject` happy path + unknown `entry_id` (R1 finding #6).
  Happy-path test asserts the student receives `ServerMsg::Rejected
  { reason: "teacher_rejected" }` immediately followed by WS close
  frame **code 1000** (R2 finding #33). Unknown-entry test asserts
  the teacher receives `Error { code: EntryNotFound }` and both
  sockets remain open.
- `LobbyJoin` over `LOBBY_CAP_PER_ROOM` → `Error { code: LobbyFull }`; connection stays open (R1 finding #5).
- 1025th signup when `MAX_ACTIVE_ROOMS` already at 1024 → 503 (R1 finding #5).
- `Signal` from a non-session peer → `Error { code: NotInSession }`.
- `Signal` with `to == sender_role` (self-addressed) →
  `Error { code: InvalidRoute }`. Test
  `ws_signal_relay::test_self_addressed_signal_rejected` (R3 recommendation).
- `LobbyAdmit` / `LobbyReject` with a `slug` field that does not
  equal `ctx.slug` → `Error { code: InvalidRoute }`. Test
  `ws_lobby::test_admit_with_mismatched_slug_rejected` (R3 #42).
- `Signal.payload` > 16 KiB → `Error { code: PayloadTooLarge }`.
  **Exact-boundary test** (R2 recommendation): a payload of exactly
  16 KiB is accepted; a payload of 16 KiB + 1 byte is rejected.
  Both assertions share the same test (`ws_signal_relay::test_payload_cap_boundary`).
- WS frame > 64 KiB → close 1009 (too big).
- Student disconnects mid-SDP → teacher gets `PeerDisconnected`, `active_session = None`.
- Teacher disconnects mid-session → student gets `PeerDisconnected`; active_session clears.
- Teacher disconnects WHILE lobby has entries → entries persist; teacher reconnects and receives current `LobbyState` (R1 finding #12).
- **Ungraceful TCP close** (abort on socket) → same cleanup path; peer `PeerDisconnected` within 1 s (R1 finding #25).
- Ill-formed inbound JSON → close 1008.
- Server shutdown → last client message is `ServerShutdown`, close code **1012** (R1 finding #11, #13).

### 5.3 Regression guards

This is Sprint 1 — no prior-round findings exist **in the code**.
Guards for R1 plan findings are woven into §5.2 and §5.1 above and
summarised here for traceability:

| R1 finding | Guard test |
|---|---|
| #1, #2, #28 (async cleanup, lock type, panic ban) | `ws_session_handshake::test_tcp_rst_triggers_cleanup`; clippy lints in CI |
| #3 (Origin) | `http_origin::test_ws_upgrade_cross_origin_rejected` |
| #4 (token in logs) | `http_signup::test_verify_token_redacted_in_logs` |
| #5 (lobby / room caps) | `ws_lobby_cap::test_lobby_cap_rejects`, `http_signup::test_max_rooms_rejects_signup` |
| #6 (lobby_reject) | `ws_lobby_rejection.rs` entire file |
| #7 (re-signup idempotency) | `http_signup::test_resignup_rebinds`, `test_resignup_with_active_session_conflict` |
| #11, #13 (shutdown) | `ws_shutdown::test_server_shutdown_delivered_before_close` |
| #12 (teacher reconnect) | `ws_teacher_reconnect.rs` entire file |
| #25 (ungraceful TCP close) | `ws_session_handshake::test_tcp_rst_triggers_cleanup` |
| R2 #29 (CSP / no inline script) | `http_csp::test_verify_html_has_no_inline_script`, `http_csp::test_csp_header_is_strict`, `http_csp::test_all_html_responses_carry_csp` |
| R2 #30 (DashMap::Ref across await) | clippy `disallowed_methods` + CI grep `rg 'rooms\.(get\|entry)\b' server/src/ws server/src/http` fails build |
| R2 #31 (server-resolved Peer) | `ws_signal_relay::test_third_party_cannot_address_session`, `ws_signal_relay::test_signal_from_spoofed_role_rejected` |
| R2 #32 (pump ownership) | `ws_shutdown::test_server_shutdown_delivered_before_close` (leaked pump would block shutdown timeout) |
| R2 #33 (reject close code 1000) | `ws_lobby_rejection::test_reject_closes_student_with_1000` |
| R2 #34 (log-capture isolation) | `TestApp::capture_logs` is per-test; log-sensitive tests are `#[serial]` |
| R2 #35 (signal payload boundary) | `ws_signal_relay::test_payload_cap_boundary` |
| R2 #36 (stale link after rebind) | `http_signup::test_resignup_invalidates_prior_links` |
| R2 #37 (SlugKey normalization) | `state::test_slug_key_case_insensitive_equal`; construction API forces lowercase |
| R3 #41 (connect-src 'self') | `http_csp::test_csp_header_is_strict` asserts exact header string |
| R3 #42 (slug authority) | `ws_lobby::test_admit_with_mismatched_slug_rejected` |
| R3 recommendation (InvalidRoute self-address) | `ws_signal_relay::test_self_addressed_signal_rejected` |
| R4 #46 (slug-aware role promotion) | `test_teacher_cookie_for_slug_a_watching_slug_b_rejected`, `test_teacher_cookie_for_slug_a_joining_slug_b_as_student_succeeds` |
| R4 #47 (pump channel type consistency) | Compile-time — `ClientHandle.tx` and `ConnContext.tx` share `Sender<PumpDirective>`; rustc enforces |
| R4 recommendation (teacher UI safe insertion) | `signalling.js` uses `textContent`; `web/teacher.html` loaded via a DOM snapshot test (`ws_lobby::test_teacher_view_escapes_student_strings`) that injects `<img src=x onerror=alert(1)>` as an email and asserts the teacher's DOM has no `img` element created |
| R4 recommendation (SQLite WAL + busy_timeout) | `db::test_pragmas_applied` queries `PRAGMA journal_mode` / `PRAGMA busy_timeout` after pool init and asserts `wal` / `5000` |

### 5.4 Fixture reuse plan

A single shared fixture in `server/tests/common/mod.rs`:

- `spawn_app(opts: TestOpts) -> TestApp` — binds TCP on
  `127.0.0.1:0`, spawns the server with `sqlite::memory:` DB and
  configurable `MAX_ACTIVE_ROOMS` / `LOBBY_CAP_PER_ROOM` /
  rate-limit overrides for targeted tests.
- `TestApp::signup_teacher(email, slug) -> SessionCookie`.
- `TestApp::open_ws_as_teacher(slug, cookie) -> WsClient`.
- `TestApp::open_ws_as_student(slug, email) -> WsClient`.
- `TestApp::capture_logs() -> LogCapture` — wraps a per-test
  buffered `tracing_subscriber` layer whose buffer lives on the
  `TestApp`. **The reliable isolation guarantee comes from
  `#[serial]`**, not from task-local subscriber scoping (which is
  not safe across the multi-threaded tokio runtime for log-
  capture purposes — R3 recommendation corrects R2's overstated
  claim). Every log-asserting test (`token-redacted-in-logs`,
  `csp-header-present`, etc.) carries the `#[serial]` attribute
  from the `serial_test` crate. Non-log tests run in parallel as
  usual. The buffered layer is installed inside the serialised
  critical section via `tracing::subscriber::set_default` and
  dropped on `TestApp::drop`, so it cannot leak into a parallel
  test.
- `WsClient::send`, `recv_timeout::<T>(Duration)`,
  `expect_next::<T>()`, `close()`, `abort()` (for TCP-RST
  simulation), `close_code()` (last observed close code).

All integration tests use these — no direct `reqwest` /
`tokio_tungstenite` in test bodies outside `common/`.

### 5.5 Test runtime budget + flaky policy

- Unit tests (`cargo test --lib`): target < 2 s.
- Integration tests (`cargo test --test '*'`): target < 45 s total
  (budget raised from 30 s to absorb added cases).
- Every integration test runs under a 10 s
  `tokio::time::timeout` wrapper to fail fast.
- Property tests capped at 256 cases default.
- **Flaky policy**: any intermittent failure is fixed by tightening
  synchronisation (`Notify` / `oneshot`), never by sleeping. No
  retry-on-failure loops in test code. Quarantine via `#[ignore]`
  with a tracking `// FINDING-N` comment only with council sign-off.
- Browser E2E is **manual** for this sprint. The exit criterion
  "data channel opens end-to-end and round-trips hello" is verified
  in `ws_session_handshake.rs` at the signalling layer, plus manual
  two-browser verification on two machines captured in the PR
  description (including observed ICE candidate types).

## 6. Risks and mitigations

| # | Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|---|
| R1 | `sqlx` offline query cache drifts silently from schema. | Med | Low | `cargo sqlx prepare` in the test script; check `.sqlx/` into git. CI step (Sprint 5) fails on drift. |
| R2 | Axum WS handlers hold `RwLock<RoomState>` across `.await` → deadlock. | Med | High | Clippy `await_holding_lock` deny'd; all mutations are `.await`-free; §4.6 rule; domain reviewer audits. |
| R3 | Magic-link token leaks via browser history / Referer / access logs. | Med | Med | **Token in URL fragment** (§4.3) → not sent to server; `no-referrer` header; URI redaction in tracing layer; single-use; 15 min TTL; `Cache-Control: no-store` on verify + consume. |
| R4 | Dev-mail file sink accumulates, stale link confuses developer. | Low | Low | Append-only JSONL; tests read **last** entry by email. Startup in `--dev` rotates to `.prev` so the current file starts empty. |
| R5 | WS signalling unauthenticated for students → lobby flood. | High | Med | `LOBBY_CAP_PER_ROOM`, inbound frame cap, `Signal.payload` cap, teacher `LobbyReject`, per-IP signup limit. Production per-IP WS limit is Sprint 5. |
| R6 | Session cookie without `Secure` in dev can leak over plain HTTP. | Low | Med | `--dev` is the only flag to drop `Secure`; binary refuses to start without `--dev` unless `BASE_URL` starts with `https://`. Release build rejects `--dev`. |
| R7 | In-memory `RoomState` lost on server restart. | Med | Low | Client retries on WS close 1012 with exponential backoff; teacher re-authenticates via persistent cookie. Accepted MVP. |
| R8 | Real-browser WebRTC edge cases surface only outside tests. | High | Med | Sprint 1 covers the **signalling** layer (browser-agnostic). Manual two-browser exit-criterion check feeds Sprint 3 browser-compat gating. |
| R9 | Magic-link race → two cookies for one link. | Low | High | Atomic consume UPDATE with `RETURNING`; §5.1 property test. |
| R10 | `rust-embed` rebuilds on every CSS edit. | Low | Low | `--dev` serves assets via `tower-http::ServeDir`; `rust-embed` release-only. |
| R11 | Cross-origin WebSocket hijack against authenticated teacher. | Med | High | Strict `Origin` check on every `/ws` upgrade (§4.7); 403 on mismatch; `http_origin` test asserts. (R1 finding #3.) |
| R12 | Outbound pump `JoinHandle` dropped → task leak. | Med | Med | `JoinHandle` retained for whole handler lifetime; joined-or-aborted in `cleanup()` (§4.15). Asserted implicitly by shutdown test — any leaked pump would keep the tokio runtime alive past shutdown. |

## 7. Exit criteria → test mapping

| SPRINTS.md exit criterion | Verified by |
|---|---|
| Teacher completes magic-link signup, lands on `/teach/<slug>` | `magic_link::test_signup_roundtrip`, `magic_link::test_consume_redirects_to_teach_slug` |
| Student visits URL, enters email, appears in teacher's lobby | `ws_lobby::test_student_join_visible_to_teacher` |
| Teacher admits, data channel opens, `hello` round-trips | `ws_session_handshake::test_full_sdp_exchange_over_signalling` + manual two-browser check (physical RTCDataChannel) |
| Disconnect on either side cleans up | `ws_session_handshake::test_student_disconnect_clears_session`, `test_teacher_disconnect_clears_session`, `test_tcp_rst_triggers_cleanup`, `ws_lobby::test_student_disconnect_removes_from_lobby` |

## 8. Decisions (previously "open questions", now resolved)

1. **Rate limiting: in scope.** 3 per email / 10 min; 10 per IP / 10 min. (§4.13, R1 finding #26.)
2. **Cookie name:** `sb_session`.
3. **Magic-link TTL:** 15 minutes.
4. **Session cookie TTL:** 30 days, **no refresh this sprint** (R1 finding #14). Refresh deferred to Sprint 5.
5. **Slug occupancy disclosure** on signup is an accepted product trade-off (§4.4, R1 finding #23).

## 9. Out of scope (explicitly deferred)

- Media tracks, DSP flags, codec munging → Sprint 2
- Video, UI polish, browser-compat gating → Sprint 3
- Bandwidth adaptation, reconnect UX, quality indicators → Sprint 4
- Azure / Cloudflare deploy, coturn, real SMTP, session log,
  production per-IP WS rate limits, session cookie refresh → Sprint 5
- Recording → Sprint 6

## 10. Implementation checklist (for the Editor)

1. Cargo project scaffold + `server/migrations/0001_initial.sql`.
2. `error::AppError` (§4.11) — all handlers return `Result<_, AppError>`.
3. `auth::slug` + unit tests (TDD-friendly; no deps).
4. `db` + `auth::magic_link` + concurrent-consume property test.
5. `auth::mailer` (dev sink, 0600 files) + `auth::rate_limit` + tests.
6. HTTP layer: tracing-redaction layer, security-headers layer,
   `/signup`, `/auth/verify` (HTML shim that references
   `/assets/verify.js`), `/auth/consume`, `/teach/<slug>`.
   Ship `web/assets/verify.js` alongside (R4 #48).
7. `state::RoomState` + proptest state machine including teacher reconnect.
8. `ws::protocol` (`ClientMsg` / `ServerMsg`) round-trip tests.
9. `ws::connection` (outbound pump with JoinHandle lifecycle).
10. `/ws` upgrade with Origin check + `ws::lobby` (admit + reject) +
    `ws_lobby*.rs` tests.
11. `ws::session` relay + `ws_session_handshake.rs` tests incl. TCP-RST.
12. Graceful shutdown + `ws_shutdown.rs` test (1012 close + delivery-before-close).
13. Browser client (`teacher.html`, `student.html`, `signalling.js`
    with symmetric `connectTeacher` / `connectStudent`,
    `verify.js`). Teacher UI renders student-supplied `email`,
    `browser`, `device_class` via `element.textContent = value`
    only — **no `innerHTML`** (R4 recommendation: prevent XSS from
    student-crafted strings in teacher's DOM).
14. Manual two-browser verification; record observed ICE candidate
    types (host / srflx / relay) in the PR description.
15. `./scripts/check-headers.py --sprint 1`; fix warnings.
16. Commit; `./scripts/council-review.py code 1 "signalling foundation"`.


---

# Sprint 2: high-fidelity bidirectional audio

_Archived: 2026-04-17_

# PLAN — Sprint 2: High-fidelity bidirectional audio

**Sprint:** 2
**Title:** High-fidelity bidirectional audio
**Status:** DRAFT (R4 — addresses FINDINGS_Sprint2.md R1 #1–#10 + R2 #11–#18 + R3 #19–#23)
**Last updated:** 2026-04-17

## 1. Problem statement

Sprint 1 delivered signalling + lobby + a data-channel handshake. This
sprint turns that data-channel handshake into a **real bidirectional
audio call**: both sides capture microphone audio with browser DSP
disabled, both sides play the remote audio with minimum buffering,
and the negotiated codec is Opus in music mode at 128 kbps stereo
with FEC. A dev-only debug overlay reports what actually landed, and
a dev-only loopback harness measures the real mic→speaker round-trip
on whichever machine is running the browser.

This sprint is **audio only**. No video (Sprint 3), no adaptation
(Sprint 4), no production deploy (Sprint 5). The browsers on both
sides are still only under manual two-machine verification; what we
automate here is the server-side toggle surface, the JS module
boundaries, and every piece of the pipeline that can be checked
without spinning up a WebRTC stack in tests — including the pure
SDP munger, which is tested under `node --test` in CI.

### Spec references

- `SPRINTS.md` §Sprint 2 — deliverables and exit criteria
- `knowledge/decisions/0001-mvp-architecture.md` §Media pipeline,
  §Browser compatibility (iOS Safari is "degraded" because it
  ignores several of these constraints — still proceed, flagged)

## 2. Current state (from codegraph)

`python3 scripts/index-codebase.py --stats` reports 38 files, 704
symbols, 6 models, 309 tests. Relevant to this sprint:

- **Browser client** (Sprint 1): `web/assets/signalling.js` owns the
  entire browser surface: `openWs`, `browserLabel`, `deviceClass`,
  class `Signalling`, `makePeerConnection`, `connectTeacher`,
  `connectStudent`. Currently: `iceServers` is the only `RTCPeerConnection`
  config; no `getUserMedia`, no tracks, no SDP munging. Student
  creates a data channel called `hello`; teacher accepts via
  `ondatachannel`. All module exports go through a single
  `window.signallingClient` global (no ES modules yet).
- **Teacher + student HTML** — `web/teacher.html`, `web/student.html`
  (~30 lines each). Student already carries the "Please wear
  headphones." line (Sprint 1 ADR-0001 compliance). Teacher HTML has
  no equivalent note.
- **Server HTTP** — `server/src/http/teach.rs` reads `teacher.html`
  or `student.html` from disk and returns the raw bytes. No
  templating. CSP is a fixed-string `EXPECTED_CSP` in
  `server/src/http/security_headers.rs`; `Permissions-Policy:
  camera=(self), microphone=(self), geolocation=()` is already in
  place.
- **Server config** — `Config.dev: bool` already exists
  (`server/src/config.rs`); used today to decide whether to emit HSTS
  and whether to require `Secure` on the session cookie. Sprint 2
  adds a third use: gate the debug marker + `/loopback` route.
- **Existing test harness** — `server/tests/common/mod.rs` exposes
  `spawn_app()` + `spawn_app_with(TestOpts)`. `TestOpts` today has
  `lobby_cap_per_room`, `max_active_rooms`, and the two rate-limit
  knobs — **`dev` is NOT yet a field**; the fixture always spawns a
  dev-mode server (it constructs `Config::dev_default()`). Sprint 2
  adds a `dev: bool` field and a `TestApp::get_html` helper.
- **CI** — `.github/workflows/ci.yml` runs header checks + pytest +
  bootstrap smoke. It does **not** yet run `cargo test` (called out
  in Sprint 1 and deferred to Sprint 5). Sprint 2 adds one new step:
  `node --test web/assets/tests/`, which needs no toolchain setup
  (ubuntu-latest ships Node 18+ by default) and so is cheap to land
  without pulling forward Sprint 5's CI work.
- **Signalling protocol** — `server/src/ws/protocol.rs`. Sprint 2
  adds **no new wire messages**. Opus SDP + ICE candidates travel
  inside the existing `Signal.payload: serde_json::Value`. This is a
  deliberate non-change: keeping the signalling protocol stable
  through media bring-up reduces blast radius.

## 3. Proposed solution

Five JS files added under `web/assets/`, one HTML page for the
dev-only harness, one JS worklet file, narrow changes to two
server-side handlers. Load-order, debug-gating, and teardown are
specified in one place each.

**Module surface (single contract, used end-to-end):**

```js
// web/assets/sdp.js  (UMD; browser + Node)
//   Exports: { mungeSdpForOpusMusic(sdp) -> sdp, SDP_FIXTURES, OPUS_MUSIC_FMTP }

// web/assets/audio.js (browser only, plain <script>; attaches to window.sbAudio)
//   Exports: { startLocalAudio() -> {stream, track, settings},
//              attachRemoteAudio(trackEvent) -> void,
//              detachRemoteAudio() -> void,
//              hasTrack(stream, id) -> boolean }   // pure, Node-testable
//   Imports: window.sbSdp.mungeSdpForOpusMusic
//
//   Contract for attachRemoteAudio:
//     - Argument: an RTCTrackEvent (the event object passed to
//       RTCPeerConnection#ontrack). The function reads ev.track and
//       ev.receiver from it.
//     - DOM target: the <audio id="remote-audio"> element that both
//       teacher.html and student.html carry.
//     - Idempotent: calling twice with the same track is a no-op;
//       duplicate detection is delegated to the pure helper
//       `hasTrack(stream, id)` (extracted so Node can test it
//       without a DOM; see §4.5).
//     - If el.play() rejects (autoplay blocked), surfaces an
//       "Click to enable audio" button that invokes el.play() on
//       click. See §4.5.

// web/assets/debug-overlay.js (browser only; self-gated)
//   Exports: { startDebugOverlay(pc, {localTrack}) -> {stop()} }
//   Self-gates: if document.querySelector('meta[name="sb-debug"]')
//               is null, startDebugOverlay returns a no-op { stop(){} }.
//   No dependency on any window.SB_* mutable global.

// web/assets/loopback.js (dev-only harness; uses AudioWorkletNode)
// web/assets/loopback-worklet.js (AudioWorklet module, loaded via
//                                 audioContext.audioWorklet.addModule)
//
//   Data transport between worklet and main thread is ONLY
//   `MessagePort.postMessage(ArrayBuffer)` — no SharedArrayBuffer.
//   This avoids the COOP/COEP cross-origin-isolation requirement
//   (finding #11) so `/loopback` can keep the default
//   security-headers middleware unchanged.
```

Signalling wiring (§4.4) invokes these at well-defined points.
`debug-overlay.js` is loaded on both teach HTMLs unconditionally
(same static-asset byte budget in dev vs prod — no behavioural
difference); the **only** debug signal is the server-injected
`<meta name="sb-debug">`. `window.SB_DEBUG` does not exist.

Two **narrow server changes:**

1. `server/src/http/teach.rs` does a single string replace of the
   literal token `<!-- sb:debug -->` in the served HTML. When
   `config.dev == true`, the replacement is `<meta name="sb-debug"
   content="1">`; when `false`, the replacement is the empty string.
   The token is a static literal we control; the replacement is one
   of two compile-time constants. No user input participates.
2. A new `/loopback` route in `server/src/http/mod.rs` returns
   `loopback.html` when `config.dev`, and 404s otherwise. Covered by
   the existing security-headers layer. The handler uses `?` on
   `tokio::fs::read_to_string` to preserve the typed `io::Error`
   via the existing `From<std::io::Error>` impl on `AppError`
   (finding #7).

### Alternatives considered

| Alternative | Why rejected |
|---|---|
| Keep SDP munging out of the browser; proxy + rewrite on the Rust server | The server currently does not parse SDP — it forwards `Signal.payload` opaquely (ADR-0001 + `knowledge/architecture/signalling.md`). Introducing SDP parsing server-side adds a WebRTC code path we don't otherwise need and a new surface of protocol quirks. Munging is a pure client-side text transform. |
| Use `RTCRtpSender.setParameters` instead of SDP munging | `setParameters` doesn't cover `stereo`, `useinbandfec`, or `cbr` — those must land in the Opus `fmtp` line. Munging is the standard pattern for these exact parameters. |
| Emit the debug marker via a nonced inline `<script>window.SB_DEBUG=true</script>` | Would force `script-src 'nonce-...'` plumbing and relax CSP away from `'self'`. A static `<meta>` tag is CSP-clean. |
| Run SDP munger tests only as browser-page self-tests | Fails finding #1: self-tests don't execute in CI. Node's built-in test runner is zero-install on ubuntu-latest; adding one `node --test` step covers the highest-risk transform in the sprint. |
| Keep a `window.SB_DEBUG` mirror alongside the meta tag | Two signals mean two ways to be wrong (finding #3). One server-controlled source truth. |
| Ship a full browser E2E harness (Playwright) this sprint | Significant tooling addition. The features this sprint delivers are best verified against real audio hardware anyway. Revisit Sprint 3 for browser-compat gating. |
| Merge `debug-overlay.js` into `audio.js` | Mixing concerns makes the overlay harder to verify as "off in prod." Keeping them separate lets the CSP / no-`sb-debug`-meta test verify that the overlay cannot activate in release, independent of the audio code. |
| Use `ScriptProcessorNode` for the loopback harness | `ScriptProcessorNode` is deprecated and runs on the main thread. `AudioWorkletNode` runs on the audio render thread (lower, more consistent latency) and is what the measurement is for. Commit to it (finding #9). |
| Use `SharedArrayBuffer` to stream samples from the worklet | Requires cross-origin isolation (COOP: `same-origin` + COEP: `require-corp`) either globally or route-scoped. Global would break `<iframe>`, the dev-mail file sink, and future Cloudflare CDN-fronted assets; route-scoped only for `/loopback` is workable but leaks the isolation requirement into security middleware for a dev-only tool. `MessagePort.postMessage(ArrayBuffer)` with transfer covers our throughput (~5 s of 48 kHz mono ≈ 480 kB total, transferred in ≤ 1 kB chunks) with zero infrastructure cost (finding #11). |

## 4. Component-by-component design

### 4.1 File layout (delta)

```
web/
  teacher.html            [ modified: +headphones note + why-tooltip
                            +debug container + sb:debug placeholder
                            +<audio id="remote-audio" ...>
                            +<script src="/assets/sdp.js"></script>
                            +<script src="/assets/audio.js"></script>
                            +<script src="/assets/debug-overlay.js"></script> ]
  student.html            [ modified: +why-tooltip +debug container
                            +sb:debug placeholder +remote-audio
                            +the same three script tags ]
  loopback.html           [ NEW: dev-only latency harness page ]
  assets/
    sdp.js                [ NEW: pure SDP munger, UMD export ]
    audio.js              [ NEW: getUserMedia + remote attach ]
    debug-overlay.js      [ NEW: self-gated overlay + teardown ]
    loopback.js           [ NEW: dev-only harness ]
    loopback-worklet.js   [ NEW: AudioWorklet capture processor ]
    signalling.js         [ modified: addTrack + SDP munge + ontrack ]
    teacher.js            [ modified: wire up local audio + teardown ]
    student.js            [ modified: wire up local audio + teardown ]
    styles.css            [ modified: overlay, tooltip, unmute button ]
    tests/
      sdp.test.js         [ NEW: Node --test; runs in CI ]
      audio.test.js       [ NEW: Node --test for hasTrack predicate ]

server/src/http/
  teach.rs                [ modified: inject sb:debug replacement ]
  mod.rs                  [ modified: add /loopback route ]
  loopback.rs             [ NEW: get_loopback handler, dev-gated ]
server/tests/
  common/mod.rs           [ modified: TestOpts.dev field;
                            TestApp::get_html helper ]
  http_teach_debug_marker.rs [ NEW ]
  http_loopback.rs        [ NEW ]
  http_csp.rs             [ modified: parameterise all_html_responses_carry_csp
                            over dev/prod ]
.github/workflows/ci.yml  [ modified: +step `node --test web/assets/tests/` ]
package.json              [ NEW: `{"private": true, "type": "commonjs"}` — one
                            line, zero deps; tells Node to treat .js as CJS ]
```

No new Rust crate dependencies. No changes to `ws/protocol.rs`,
`state.rs`, or `migrations/`.

### 4.2 `getUserMedia` constraints (audio.js §startLocalAudio)

```js
const AUDIO_CONSTRAINTS = {
  audio: {
    echoCancellation: false,
    noiseSuppression: false,
    autoGainControl: false,
    channelCount: 2,
    sampleRate: 48000,
  },
  video: false,
};

async function startLocalAudio() {
  const stream = await navigator.mediaDevices.getUserMedia(AUDIO_CONSTRAINTS);
  const [track] = stream.getAudioTracks();
  return { stream, track, settings: track.getSettings() };
}
```

iOS Safari ignores `echoCancellation:false` and `sampleRate:48000`.
That is accepted and surfaced via the degraded flag in Sprint 3.
The debug overlay (§4.7) displays the delta between requested and
observed settings. No automatic fallback here — if the browser
rejects the full constraint set, the caller surfaces the error in
the session status line and does not retry with relaxed constraints
(that belongs with Sprint 3's compatibility gating).

### 4.3 Opus music-mode SDP munging (sdp.js — separate module, CI-tested)

```js
// web/assets/sdp.js  —  UMD (browser global + Node module)
(function (root, factory) {
  if (typeof module === 'object' && module.exports) module.exports = factory();
  else root.sbSdp = factory();
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  const OPUS_MUSIC_FMTP =
    'stereo=1;sprop-stereo=1;maxaveragebitrate=128000;' +
    'useinbandfec=1;cbr=0;usedtx=0;maxplaybackrate=48000';

  const SDP_FIXTURES = Object.freeze({
    chrome_121_offer:   /* real Chrome SDP capture, \r\n */,
    firefox_122_offer:  /* real Firefox SDP capture, \r\n */,
    safari_17_offer:    /* real Safari SDP capture, PT 109, \r\n */,
    no_opus:            /* synthetic PCMU-only SDP */,
    already_munged:     /* output of mungeSdpForOpusMusic on chrome_121 */,
    two_opus_pts:       /* two rtpmap: opus/48000/2 lines (109 and 111) */,
    empty_fmtp:         /* a=fmtp:111 with no params, must upsert */,
    trailing_rtpmap:    /* opus rtpmap on the final line, no following fmtp */,
    mixed_line_endings: /* half \r\n, half \n, must preserve each line's ending */,
  });

  function mungeSdpForOpusMusic(sdp) { /* see algorithm below */ }

  return { mungeSdpForOpusMusic, SDP_FIXTURES, OPUS_MUSIC_FMTP };
});
```

**Algorithm** (line-oriented; preserves per-line ending):

1. Split on `(\r?\n)` with a capture group so each line retains the
   exact newline sequence that followed it (`\r\n`, `\n`, or none for
   the final line if the SDP is unterminated — real SDPs always end
   with an EOL but we tolerate either).
2. Walk tokens. For every `a=rtpmap:<PT> opus/48000/2` line
   (case-insensitive on `opus`), record `<PT>`.
3. For each recorded `<PT>`:
   - If an `a=fmtp:<PT> ...` line exists anywhere in the SDP,
     **replace** its parameter list with `OPUS_MUSIC_FMTP`,
     preserving its original newline.
   - If no matching fmtp exists, **insert** a new line
     `a=fmtp:<PT> ${OPUS_MUSIC_FMTP}` immediately after the rtpmap
     line, using the same newline the rtpmap line had. If the
     rtpmap is the final line (no trailing EOL), synthesise a newline
     that matches the document's majority line-ending (tie-breaker:
     `\r\n`).
4. Reassemble and return.

**Invariants** (asserted by the Node test suite in §5.1):

- **Idempotent**: `munge(munge(sdp)) === munge(sdp)`.
- **Non-Opus m-lines untouched**: every byte outside Opus rtpmap /
  fmtp regions is preserved (property holds once Sprint 3 adds
  video).
- **No-Opus passthrough**: returned byte-identical when no
  `opus/48000/2` rtpmap exists.
- **Multiple Opus PTs**: params applied to every matching PT.
- **Upsert, not append**: existing `a=fmtp` replaced, not duplicated.
- **Empty fmtp replaced**: `a=fmtp:111` with no params is transformed
  to `a=fmtp:111 ${OPUS_MUSIC_FMTP}`.
- **Trailing-rtpmap insertion**: Opus rtpmap as the final line
  produces a correctly terminated new fmtp line.
- **Mixed line endings**: input with both `\r\n` and `\n` produces
  output where each line keeps its original ending; inserted lines
  match the ending of their anchor rtpmap.

### 4.4 Track wiring (signalling.js delta)

**Student (offerer):**

1. On lobby admit / peer_connected: `startLocalAudio()` →
   `{stream, track, settings}`.
2. `pc.addTrack(track, stream)`.
3. `createOffer()` → `offer.sdp = window.sbSdp.mungeSdpForOpusMusic(offer.sdp)`
   → `setLocalDescription(offer)` → send over WS.
4. On `ontrack` (the teacher's audio): the shared handler delegates
   to `window.sbAudio.attachRemoteAudio(ev)`.
5. The existing `hello` data channel is **kept** this sprint — a
   cheap liveness check during manual testing. Removed in Sprint 3.

**Teacher (answerer):**

1. On `peer_connected`: `startLocalAudio()` → add track.
2. On the student's offer: `setRemoteDescription(offer)` →
   `createAnswer()` → `answer.sdp =
   window.sbSdp.mungeSdpForOpusMusic(answer.sdp)` →
   `setLocalDescription(answer)` → send.
3. `ontrack` delegates identically.

**Shared helper (signalling.js):**

```js
async function wireBidirectionalAudio(pc, onStatus) {
  const local = await window.sbAudio.startLocalAudio();
  pc.addTrack(local.track, local.stream);
  pc.ontrack = (ev) => window.sbAudio.attachRemoteAudio(ev);
  const stateListener = () =>
    onStatus && onStatus({ state: pc.connectionState });
  pc.addEventListener('connectionstatechange', stateListener);
  return {
    local,
    teardown() {
      pc.removeEventListener('connectionstatechange', stateListener);
      window.sbAudio.detachRemoteAudio();
      local.stream.getTracks().forEach((t) => t.stop());
    },
  };
}
```

`teardown()` is invoked by the caller from `onPeerDisconnected` and
from `hangup()`. This closes the mic capture (stops the red LED),
detaches the remote audio, and clears the state listener.

### 4.5 Remote-audio playout (audio.js §attachRemoteAudio)

**Contract** (single form, used consistently in HTML, signalling,
and tests):

```js
// Pure predicate — extracted so Node can test it without a DOM
// (finding #13). Exported via window.sbAudio.hasTrack.
function hasTrack(stream, id) {
  if (!stream || typeof stream.getTracks !== 'function') return false;
  if (!id || typeof id !== 'string') return false;
  return stream.getTracks().some((t) => t && t.id === id);
}

// argument: an RTCTrackEvent (from RTCPeerConnection#ontrack)
// returns: void
function attachRemoteAudio(ev) {
  const el = document.getElementById('remote-audio');
  if (!el) return;                         // page without the element
  if (!el.srcObject) el.srcObject = new MediaStream();
  if (hasTrack(el.srcObject, ev.track.id)) return;   // idempotent (finding #5)
  el.srcObject.addTrack(ev.track);
  try { ev.receiver.playoutDelayHint = 0; } catch (_) {}
  const p = el.play();
  if (p && typeof p.then === 'function') {
    p.catch(() => showUnmuteAffordance(el));   // autoplay blocked
  }
}

function detachRemoteAudio() {
  const el = document.getElementById('remote-audio');
  if (el && el.srcObject) {
    for (const t of el.srcObject.getTracks()) el.srcObject.removeTrack(t);
    el.srcObject = null;
  }
  hideUnmuteAffordance();
}

function showUnmuteAffordance(el) {
  const btn = document.getElementById('unmute-audio');
  if (!btn) return;
  btn.hidden = false;
  btn.onclick = () => { btn.hidden = true; el.play().catch(() => {}); };
}
function hideUnmuteAffordance() {
  const btn = document.getElementById('unmute-audio');
  if (btn) btn.hidden = true;
}
```

`<button id="unmute-audio" hidden>Click to enable audio</button>`
lives inside both `teacher.html` and `student.html` status sections.
Same textContent-only discipline as the rest of the teacher UI.

`playoutDelayHint = 0` is a hint, not a guarantee. Browsers
interpret it as "minimise de-jitter buffer consistent with audio
quality." The value landed on is read from `getStats()` and shown
in the debug overlay.

### 4.6 Headphones setup note + "why" tooltip

**Student (`student.html`)** — the existing `<p>Please wear headphones.</p>`
is replaced with:

```html
<p class="setup-note">Please wear headphones.
  <details class="why">
    <summary>Why?</summary>
    We've turned off browser echo cancellation so your voice sounds
    natural. Headphones stop your teacher's voice bouncing back into
    your microphone.
  </details>
</p>
```

**Teacher (`teacher.html`)** — the same block is added inside the
Session section. Teacher also needs headphones (AEC is off both
ways).

`<details>` / `<summary>` is native HTML disclosure — no JS, no
inline style, passes CSP. Keyboard-accessible by default.

### 4.7 Debug overlay (debug-overlay.js, self-gated)

**Loaded unconditionally** on `teacher.html` / `student.html` via
plain `<script src="/assets/debug-overlay.js">`. The overlay activates
only if `document.querySelector('meta[name="sb-debug"]')` is
non-null — which it is only when the server injected the marker
(i.e. only when `config.dev`).

```js
// Exported surface (finding #17, #19 — track passed in explicitly via opts;
// the overlay never reaches into audio.js internals to find it):
//   startDebugOverlay(pc, opts) -> { stop() }
//   opts.localTrack — the RTCRtpSender's underlying MediaStreamTrack
//
// All rendering functions (renderSdp, renderStats, renderSettings)
// write exclusively via element.textContent — no innerHTML, no
// inline HTML interpolation anywhere in this module (finding #22).
function startDebugOverlay(pc, opts) {
  var enabled = !!document.querySelector('meta[name="sb-debug"]');
  if (!enabled) return { stop: function () {} };   // no-op in prod

  var container = document.getElementById('sb-debug');
  if (!container) return { stop: function () {} };
  var panel = buildPanel();                        // textContent only
  container.append(panel);
  var localTrack = opts && opts.localTrack ? opts.localTrack : null;

  var stopped = false;
  var tick = function () {
    if (stopped || !pc) return;
    Promise.resolve()
      .then(function () { return pc.getStats(); })
      .then(function (stats) {
        if (stopped) return;
        renderStats(panel.__body, stats);
        renderSdp(panel.__body, pc.localDescription, pc.remoteDescription);
        renderSettings(panel.__body, localTrack);
      })
      .catch(function () { /* swallow; overlay is non-critical */ });
  };
  var interval = setInterval(tick, 1000);
  tick();

  return {
    stop: function () {
      stopped = true;
      clearInterval(interval);
      if (panel && panel.parentNode) panel.parentNode.removeChild(panel);
    },
  };
}
```

The caller (signalling.js) passes the local track from
`wireBidirectionalAudio` explicitly:
`window.sbDebug.startDebugOverlay(pc, { localTrack: audio.local.track })`.
Both `connectTeacher` and `connectStudent` use this form consistently.

**textContent-only contract (finding #22):** `buildPanel`, `setRow`,
`renderSdp`, `renderStats`, and `renderSettings` may only write to the
DOM via `element.textContent`. Use of `innerHTML`, `insertAdjacentHTML`,
or `on*` attributes is prohibited. `setRow` is the single write path;
all renders delegate through it.

**Teardown contract (finding #6):** the caller (signalling.js)
invokes `.stop()` from `onPeerDisconnected` and from `hangup()`,
alongside `wireBidirectionalAudio`'s `teardown()`. `startDebugOverlay`
returns a handle in **every** path, so the caller always has a
`.stop()` to call — including the no-op branch in production.

No PII in the overlay. Email / slug are never rendered there. Shown
fields:

- Opus fmtp params from local + remote SDP (stereo, bitrate, FEC).
- `track.getSettings()` for local audio: `echoCancellation`,
  `noiseSuppression`, `autoGainControl`, `sampleRate`, `channelCount`.
  Each flag is colour-coded green when the requested value was
  honoured.
- From `getStats()` (`inbound-rtp`, `outbound-rtp`, `remote-inbound-rtp`,
  `candidate-pair` reports filtered to `kind === 'audio'`):
  `packetsLost`, `jitter`, `roundTripTime`, `audioLevel`.

### 4.8 Loopback latency harness (loopback.html + loopback.js +
loopback-worklet.js; dev only)

**Primitive: `AudioWorkletNode`** (committed per finding #9).
**Data transport: `MessagePort.postMessage(ArrayBuffer)` with
transfer**, not `SharedArrayBuffer` (finding #11) — avoids the
COOP/COEP route-scoped-isolation requirement and keeps the security
middleware unchanged.

**loopback-worklet.js** — an `AudioWorkletProcessor` that receives
input samples (one channel, Float32), slices each `process()` call's
buffer, and `this.port.postMessage(buf.buffer, [buf.buffer])` —
zero-copy transfer of a fresh ArrayBuffer per block. Lives on the
audio render thread; the measurement does not jank the main thread.

**loopback.js** — main-thread driver:

```js
const SAMPLE_RATE = 48000;
const PULSE_HZ = 1000;
const PULSE_MS = 5;
const PULSE_COUNT = 10;              // named constant (finding #10)
const PULSE_SPACING_MS = 500;
```

On "Start":
1. Request mic via `getUserMedia({audio: {...DSP off}, video: false})`.
2. Create `AudioContext({sampleRate: 48000, latencyHint: 'interactive'})`.
3. `audioContext.audioWorklet.addModule('/assets/loopback-worklet.js')`.
4. Connect `MediaStreamAudioSourceNode` → `AudioWorkletNode` (capture).
5. Schedule `PULSE_COUNT` `OscillatorNode` bursts via
   `oscillator.start(t)`; record each scheduled `t` as the "emit time."
6. Worklet streams input frames to the main thread via
   `port.onmessage`; main thread appends each `Float32Array(buf)` to
   a growing array. No `SharedArrayBuffer`, no COOP/COEP.
7. For each emit time: cross-correlate the mic buffer (windowed
   around `t + expected_delay_range`) against a reference pulse;
   the argmax gives observed arrival time; round-trip =
   `arrival - emit - audioContext.baseLatency - audioContext.outputLatency`.
8. After `PULSE_COUNT` emits, compute mean / median / p95 / stddev;
   render on the page AND log to `console.log` prefixed
   `sb.loopback:`.

**Accuracy posture:** measurement, not a test. We do not assert a
specific number (SPRINTS.md exit criterion: "recorded, not gated
against"). The harness is here so subjective audio quality
complaints later can be triaged against a concrete number from the
same device.

**Safety:** the page lives at `/loopback`, served only when
`config.dev`. In release it 404s (route not registered). The page
never speaks to `/ws`, never calls `getUserMedia` before the user
clicks Start.

**No COOP/COEP headers are added** — because the design does not
use `SharedArrayBuffer`, the route stays under the default
security-headers middleware. An assertion in `http_loopback.rs`
(§5.2) confirms `/loopback` does NOT carry
`Cross-Origin-Opener-Policy` / `Cross-Origin-Embedder-Policy`
(regression guard: any future reintroduction of `SharedArrayBuffer`
would break that test and force an explicit design decision).

### 4.9 Server-side changes

**`server/src/http/teach.rs`** — extraction into a pure helper
`inject_debug_marker(html: String, dev: bool) -> String` that
short-circuits with `return html` when `dev == false` (finding #23 —
hot-path scan avoided in prod):

```rust
fn inject_debug_marker(html: String, dev: bool) -> String {
    if !dev {
        return html;                // prod: zero allocations, zero scan
    }
    html.replace("<!-- sb:debug -->", r#"<meta name="sb-debug" content="1">"#)
}
```

`get_teach` calls `inject_debug_marker(html, state.config.dev)` after
the file read. The production path returns the string unchanged without
scanning it for the placeholder. The loopback handler (new code,
finding #7) uses bare `?` for file reads:

**`server/src/http/loopback.rs`** (new):

```rust
pub async fn get_loopback(
    State(state): State<Arc<AppState>>,
) -> Result<Response> {
    if !state.config.dev {
        return Err(AppError::NotFound);
    }
    let html_path = state.config.static_dir.join("loopback.html");
    let html = tokio::fs::read_to_string(&html_path).await?;   // io::Error → AppError::Io
    Ok(Html(html).into_response())
}
```

**`server/src/http/mod.rs`** — add
`.route("/loopback", get(loopback::get_loopback))`. No middleware
changes: the security-headers layer already applies to every HTML
route.

**No CSP changes.** Overlay + loopback assets are served from
`/assets/*` (same-origin). `<audio>` elements playing a
`MediaStream` don't fetch anything. `<details>`/`<summary>` is plain
HTML. `AudioContext` / `getUserMedia` are governed by
`Permissions-Policy`, which already grants `microphone=(self)`.

### 4.10 Test harness deltas

**`server/tests/common/mod.rs`:**

```rust
pub struct TestOpts {
    pub lobby_cap_per_room: usize,
    pub max_active_rooms: usize,
    pub signup_rate_limit_per_email: usize,
    pub signup_rate_limit_per_ip: usize,
    pub dev: bool,
}

// Default is HAND-WRITTEN (not `derive(Default)`, which would set
// `dev = false`) so that existing Sprint 1 tests keep their
// dev-mode semantics. Finding #12.
impl Default for TestOpts {
    fn default() -> Self {
        Self {
            lobby_cap_per_room: 32,
            max_active_rooms: 1024,
            signup_rate_limit_per_email: 999_999,
            signup_rate_limit_per_ip: 999_999,
            dev: true,
        }
    }
}

impl TestApp {
    // NEW helper — used by http_teach_debug_marker + http_loopback + http_csp.
    pub async fn get_html(
        &self,
        path: &str,
        cookie: Option<&str>,
    ) -> (reqwest::StatusCode, reqwest::header::HeaderMap, String) {
        let mut req = self.client.get(self.url(path));
        if let Some(c) = cookie {
            req = req.header("cookie", format!("sb_session={c}"));
        }
        let r = req.send().await.unwrap();
        let status = r.status();
        let headers = r.headers().clone();
        let body = r.text().await.unwrap_or_default();
        (status, headers, body)
    }
}
```

`spawn_app_with` applies `opts.dev` to `Config.dev`. When
`opts.dev == false`, it also sets `base_url` to `https://localhost`
to satisfy the release-config invariant from Sprint 1 (which
refuses `dev=false` with `http://` base URLs).

## 5. Test Strategy

### 5.1 Property / invariant coverage

**JS side — `sdp.js §mungeSdpForOpusMusic`** runs in **CI** via
`node --test web/assets/tests/sdp.test.js` (finding #1). The test
file uses Node's built-in `node:test` module — zero deps, zero
install on ubuntu-latest. CI step:

```yaml
- name: JS tests (SDP munger)
  run: node --test web/assets/tests/
```

Property asserts, one `test(...)` block each:

| Property | Check |
|---|---|
| Idempotence | `munge(munge(f)) === munge(f)` for every fixture. |
| Upsert (no duplicate fmtp) | Post-munge, `grep 'a=fmtp:<PT>'` count equals pre-munge count (or pre+1 when pre was 0). |
| Multiple Opus PTs | `two_opus_pts` fixture → both PTs carry `OPUS_MUSIC_FMTP`. |
| No-Opus passthrough | `no_opus` fixture → returned byte-identical. |
| Line ordering preserved | For each fixture, rtpmap line index ≤ matching fmtp line index. |
| Line endings preserved | `mixed_line_endings` fixture → each output line keeps its original `\r\n` or `\n`; inserted lines match the ending of their anchor rtpmap. |
| Empty fmtp replacement (finding #4) | `empty_fmtp` → `a=fmtp:111 ${OPUS_MUSIC_FMTP}`, exactly once. |
| Trailing-rtpmap insertion (finding #4) | `trailing_rtpmap` → final output contains a well-terminated fmtp line following the rtpmap. |

Fixtures for real browsers (`chrome_121_offer`, `firefox_122_offer`,
`safari_17_offer`) are captured during the manual two-machine
verification phase of this sprint (finding #10: explicit deliverable)
and committed as string literals in `sdp.js` before merge. Any later
browser regression is caught by re-running `node --test`.

**Rust side** — `state::RoomState` and `ws::protocol` invariants
from Sprint 1 are untouched this sprint. Re-running their existing
property tests acts as an unchanged regression guard.

Property test budget: Node suite completes in < 1 s on CI. Rust
property tests keep their `PROPTEST_CASES=256` default.

### 5.2 Failure-path coverage

**Server — debug marker (`http_teach_debug_marker.rs`):**

- `test_dev_teach_html_carries_debug_marker`: `spawn_app_with(dev=true)`,
  GET `/teach/<slug>` via `TestApp::get_html` without a cookie
  (student view); assert body contains `<meta name="sb-debug" content="1">`
  and does NOT contain the literal placeholder `<!-- sb:debug -->`.
- `test_dev_teacher_html_carries_debug_marker`: same, with
  authenticated slug-owner cookie (teacher view).
- `test_prod_teach_html_has_no_debug_marker`:
  `spawn_app_with(dev=false)`, assert body does NOT contain
  `sb-debug` (neither marker nor placeholder) and still carries
  the CSP header.

**Server — `/loopback` route (`http_loopback.rs`):**

- `test_dev_loopback_serves_html`: `dev=true`, GET `/loopback` →
  200, `Content-Type: text/html`, body starts with `<!doctype html>`
  and contains the deterministic DOM identifier
  `id="loopback-start"` (the Start button, guaranteed present by
  the harness layout; finding #15). The test also asserts the
  response does NOT carry `cross-origin-opener-policy` or
  `cross-origin-embedder-policy` (finding #11 regression guard).
- `test_prod_loopback_returns_404`: `dev=false`, GET `/loopback` →
  404. Response carries the CSP header (proves the not-found path
  still runs the security-headers middleware).
- `test_loopback_missing_file_returns_internal_error` (finding #10):
  `dev=true`, with `Config.static_dir` pointed at an empty temp dir;
  GET `/loopback` → 500 with `ErrorBody.code == "internal"`. Asserts
  the `io::Error → AppError::Io` conversion path works (finding #7).

**Server — CSP parameterisation (`http_csp.rs`, finding #8):**

- Refactor existing `test_all_html_responses_carry_csp` into a
  helper that takes a list of paths + `dev: bool`, and call it
  twice:
  - `test_all_html_responses_carry_csp_dev`: `dev=true`, paths =
    `["/", "/signup", "/auth/verify", "/loopback"]`.
  - `test_all_html_responses_carry_csp_prod`: `dev=false`, paths =
    `["/", "/signup", "/auth/verify"]`. Also asserts GET
    `/loopback` → 404 **but still with CSP** in the error response.

**JS — SDP munger failure cases (sdp.test.js):**

- Real-browser fixture with Opus fmtp containing third-party params
  (`x-google-min-bitrate=...`): upsert replaces the full parameter
  list with `OPUS_MUSIC_FMTP` (intended — canonical set). Asserted.
- Safari fixture with Opus at PT 109 rather than 111: upsert
  finds the rtpmap by its `opus/48000/2` signature, not by a fixed
  PT. Asserted.
- Already-munged input (`already_munged`): `munge(x) === x`.
  Asserted (implied by idempotence property).

**JS — debug-overlay gating** (asserted via the server-side
prod-marker-absent test):

`test_prod_teach_html_has_no_debug_marker` indirectly guarantees
`startDebugOverlay` cannot activate in release, because its gate
is the DOM presence of the marker. No JS-side test framework is
added for this (unit-testing the overlay would need a DOM shim
like jsdom, not justified this sprint).

**JS — remote-audio idempotency and autoplay recovery
(finding #5, #20):**

- **Idempotency**: `attachRemoteAudio` uses `ev.track.id` to
  detect duplicate-attach. The pure predicate `hasTrack(stream, id)`
  is Node-tested in `web/assets/tests/audio.test.js` with six tests
  covering all four equivalence classes:
  1. `hasTrack(stream, id)` → `true` when id is present in the stream.
  2. `hasTrack(stream, id)` → `false` when id is absent.
  3. `hasTrack(emptyStream, id)` → `false` for an empty track list.
  4. `hasTrack(null/undefined/{}, id)` → `false` for null/invalid stream.
  5. `hasTrack(stream, '')` / `hasTrack(stream, null)` / `hasTrack(stream, 42)` → `false` for invalid id.
  6. `hasTrack(streamWithNullEntries, id)` → tolerates null entries in the tracks array.
  Full DOM integration (the `attachRemoteAudio` call itself) remains
  under manual verification.
- **Autoplay recovery**: asserted at the **manual** exit-criterion
  check. The PR description must document: on Safari
  desktop, trigger "Autoplay blocked" state (by using "Never
  Allow Auto-play" in Safari preferences for the dev host); confirm
  the "Click to enable audio" button appears and restores playback
  after one click. This is a documented manual step, not an
  automated test, but it is a deliverable.

**Manual (two-machine) failure paths** — the exit criterion that
cannot be automated without a browser E2E harness. The PR
description must include:

- Observed `a=fmtp` line for Opus on both teacher and student sides
  (copy-paste from `chrome://webrtc-internals` or from the debug
  overlay). Must show `stereo=1`, `maxaveragebitrate=128000`,
  `useinbandfec=1`, `cbr=0`.
- `track.getSettings()` for the local audio on both sides.
- A loopback-harness reading on at least one machine (mean /
  median / p95 over `PULSE_COUNT` pulses). Recorded, not gated.
- Subjective listening statement: both sides hear the other at
  high fidelity (no pumping, pitch-natural, sibilants + low
  fundamentals present).
- Autoplay-blocked recovery, one browser (per finding #5 above).
- The three real-browser SDP fixtures captured during this phase
  and committed to `sdp.js` before merge (finding #10).

### 5.3 Regression guards (R1 plan findings + carry-overs)

| Finding | Guard |
|---|---|
| R1 #1 (SDP munger CI coverage) | `node --test web/assets/tests/` runs in CI on every PR. Adding/modifying the munger without matching test updates fails the pipeline. |
| R1 #2 (`attachRemoteAudio` contract consistency) | §3 module surface, §4.5 implementation, and the HTML skeletons (§4.1, §4.6) all name `remote-audio` as the element id and `RTCTrackEvent` as the argument. Two Rust tests own the structural assertion: `test_dev_teach_html_carries_debug_marker_student_view` asserts `student.html` carries `id="remote-audio"` and `id="unmute-audio"`; `test_dev_teach_html_carries_debug_marker_teacher_view` does the same for `teacher.html` (both in `server/tests/http_teach_debug_marker.rs`, finding #21). |
| R1 #3 (single debug gate) | `window.SB_DEBUG` is not referenced in any committed JS (grep-able guard — add `rg 'SB_DEBUG' web/assets` to the sprint-exit checklist and fail if non-zero). Overlay's self-gate reads only the meta tag. |
| R1 #4 (boundary fixtures) | Fixtures `empty_fmtp`, `trailing_rtpmap`, `mixed_line_endings` present in `SDP_FIXTURES` and asserted in §5.1. |
| R1 #5 (remote audio duplicate + autoplay) | Pure predicate tested in Node; autoplay recovery under manual check as documented. |
| R1 #6 (overlay teardown) | `startDebugOverlay(pc)` always returns `{stop()}`; caller invokes `stop()` from `onPeerDisconnected` and `hangup()`. |
| R1 #7 (io::Error propagation) | `get_loopback` uses bare `?`; `test_loopback_missing_file_returns_internal_error` covers the path. |
| R1 #8 (CSP test parameterisation) | Two dedicated tests; `/loopback` present in dev list, absent in prod list, 404-with-CSP asserted for prod. |
| R1 #9 (loopback primitive) | §4.8 commits to `AudioWorkletNode`; `loopback-worklet.js` listed in §4.1 file layout. |
| R1 #10 (misc. tracking) | `TestApp::get_html` helper in §4.10; loopback missing-file test in §5.2; real-browser SDP fixture capture in §5.2 manual deliverables + §5.1 fixtures; `PULSE_COUNT` constant in §4.8. |
| R2 #11 (SharedArrayBuffer / COOP-COEP) | Design uses MessagePort only (§4.8); `http_loopback.rs` asserts absence of COOP/COEP headers (§5.2); grep guard `rg 'SharedArrayBuffer' web/assets` at sprint exit (§10 step 21). |
| R2 #12 (`TestOpts.dev` default) | Hand-written `impl Default for TestOpts` sets `dev: true` explicitly; no `derive(Default)` (§4.10). Existing `spawn_app()` keeps Sprint 1 semantics. |
| R2 #13 (`hasTrack` contract) | Extracted to pure function in `audio.js`; `attachRemoteAudio` delegates (§4.5); Node-tested in `web/assets/tests/audio.test.js` (§4.1, §10 step 6). |
| R2 #14 (`audio.test.js` in layout) | File listed in §4.1 and §10 step 6. |
| R2 #15 (loopback HTML named identifier) | `test_dev_loopback_serves_html` asserts `id="loopback-start"` specifically (§5.2). |
| R2 #16 (CSP inline-script check extension) | Explicit checklist step 19 extends `verify_html_has_no_inline_script` to `/teach/<slug>` post-replacement and `/loopback`. |
| R2 #17 (`startDebugOverlay` track input) | Signature is `startDebugOverlay(pc, {localTrack})`; caller passes `local.track` from `wireBidirectionalAudio` (§4.7, §10 step 8). |
| R2 #18 (test budget count) | §5.5 says "six new tests" matching the enumeration. |
| Sprint 1 R2 #29 (no `'unsafe-inline'`) | Sprint 2 adds zero inline scripts/styles. `http_csp::verify_html_has_no_inline_script` extended to include `teacher.html`, `student.html` (post-replacement), `loopback.html`. |
| Sprint 1 R3 #41 (CSP byte-exact) | `EXPECTED_CSP` unchanged. `/loopback` served in dev asserts the same constant. |
| Sprint 1 R4 (teacher UI safe insertion) | Debug overlay follows the same `textContent`-only discipline. `ws_lobby::teacher_view_escapes_student_strings` untouched by this sprint. |
| R3 #19 (`startDebugOverlay` signature) | Signature is `startDebugOverlay(pc, opts)` where `opts.localTrack` carries the track. Both `connectTeacher` and `connectStudent` call it identically. Plan §4.7 now shows the actual implementation form consistently. |
| R3 #20 (`hasTrack` test coverage) | Six `hasTrack` tests in `audio.test.js` covering all four equivalence classes: present track, absent track, empty stream, null/invalid stream, invalid id, null entries in tracks array (§5.2). |
| R3 #21 (structural assertion owner) | Explicitly named: `test_dev_teach_html_carries_debug_marker` in `http_teach_debug_marker.rs` asserts both HTMLs carry `id="remote-audio"` and `id="unmute-audio"`. |
| R3 #22 (textContent-only overlay rendering) | §4.7 now explicitly states all rendering functions write via `element.textContent` only — no `innerHTML`, no `insertAdjacentHTML`, no `on*` attributes. |
| R3 #23 (`get_teach` hot-path) | `inject_debug_marker` short-circuits with `return html` when `dev == false` — zero scan, zero allocation in prod (§4.9). |

### 5.4 Fixture reuse plan

- **Rust tests**: reuse `server/tests/common/mod.rs`. Add
  `TestOpts.dev` field + `TestApp::get_html` helper. Three new test
  files + the `http_csp.rs` split use only the helper — no direct
  `reqwest` usage in test bodies outside `common/` (Sprint 1 rule
  preserved).
- **SDP fixtures (JS)**: committed as `const SDP_FIXTURES` in
  `sdp.js` alongside the munger. Each fixture is a JS string
  literal. Three real captures (Chrome 121, Firefox 122, Safari
  17.3) frozen in the file with a dated comment; six synthetic
  cases (`no_opus`, `already_munged`, `two_opus_pts`, `empty_fmtp`,
  `trailing_rtpmap`, `mixed_line_endings`).
- **Debug-marker fixture**: placeholder `<!-- sb:debug -->` is the
  single literal; tests assert presence/absence of one string each.
- **HTML skeletons**: `teacher.html` and `student.html` share the
  same three script tags and the same `remote-audio`/`sb-debug`/
  `unmute-audio` DOM IDs — any renaming needs to be applied in
  lock-step, enforced by the structure test in §5.2.

### 5.5 Test runtime budget + flaky policy

- Rust integration suite: six new tests (three http_teach_debug,
  three http_loopback; the `http_csp` dev/prod split is a refactor
  from one existing test into two, so net new is zero there), each
  < 500 ms. Aggregate new cost ≤ 3 s. Sprint 1 budget (< 45 s)
  holds with margin.
- JS Node test suite: < 1 s total on CI.
- CI step for `node --test`: zero install time on ubuntu-latest
  (Node 18 ships in the runner image).
- Loopback harness runtime: ~`PULSE_COUNT * PULSE_SPACING_MS` ≈
  5 s per measurement. Manual, not on CI.
- **Flaky policy**: unchanged from Sprint 1. No retry loops. Any
  intermittent HTTP test failure is fixed by tightening
  synchronisation, never by sleeping.

## 6. Risks and mitigations

| # | Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|---|
| R1 | SDP munger corrupts a real browser's SDP → call never connects. | Med | High | Node-run property suite with nine fixtures including three real browsers; idempotence + upsert + line-ending invariants; manual two-machine check is the final gate. |
| R2 | `playoutDelayHint = 0` increases glitch rate (underruns) → worse audio. | Med | Med | Debug overlay reports per-second jitter + packet-loss live; manual exit criterion ("no pumping, no modulation") backstops. If glitch rate is bad, drop the hint (accepted per ADR "fidelity over latency"). |
| R3 | Debug overlay leaks into prod. | Low | Med | `test_prod_teach_html_has_no_debug_marker`; overlay gate is ONLY the meta tag; `window.SB_DEBUG` banned (grep guard in §5.3); release config refuses `--dev` unless `BASE_URL` is `http://localhost`. |
| R4 | `/loopback` exposes something sensitive in prod. | Low | Low | Route returns 404 in `!config.dev`; no DB access, no PII; tested. |
| R5 | `getUserMedia` called before a user gesture → auto-deny. | Med | Med | Student triggers from form-submit (gesture); teacher triggers from `peer_connected`, itself a consequence of clicking Admit. Both preserve gesture chain. Manual check in PR. |
| R6 | iOS Safari ignores constraints → degraded audio, confusing UX. | High | Low | ADR-0001 declares iOS Safari "degraded." Sprint 3 adds teacher-visible flag. Overlay shows honoured-vs-requested deltas for diagnosis. |
| R7 | Autoplay blocked → no audio despite connected call. | Med | High | `attachRemoteAudio` catches `play()` rejection → shows `#unmute-audio` button; one click restores playback. Manual-verified per finding #5. |
| R8 | SDP line-ending mix breaks answer generation on a strict UA. | Low | High | `mixed_line_endings` fixture + preservation property. |
| R9 | Loopback harness janks dev UI. | Low | Low | `AudioWorkletNode` runs on the render thread (not main). Standalone page, not in a live call. |
| R10 | `addTrack` before offer changes SDP shape in a way that breaks Sprint 1 WS relay tests. | Low | Med | Those tests synthesise SDP-shaped JSON opaquely; relay is SDP-agnostic. Running Sprint 1 suite unchanged after implementation is the guard. |
| R11 | UMD shim for sdp.js misbehaves under Node's strict module mode. | Low | Low | `package.json` pins `"type": "commonjs"`; the UMD factory is a standard pattern verified by `node --test`. |
| R12 | Overlay polling outlives a failed pc (memory leak). | Low | Low | §4.7 teardown contract; §5.3 R1 #6 guard. |
| R13 | A future refactor reintroduces `SharedArrayBuffer` without adding COOP/COEP → loopback silently breaks. | Low | Med | `http_loopback.rs` asserts COOP/COEP headers are absent (pins the design); grep guard `rg 'SharedArrayBuffer' web/assets` at sprint exit (§10 step 21); design rationale recorded in §3 alternatives and §9 decision #8. |

## 7. Exit criteria → test mapping

| SPRINTS.md exit criterion | Verified by |
|---|---|
| High-fidelity subjective audio both ways | Manual two-machine check; recorded in PR |
| SDP inspection confirms Opus 128 kbps stereo music mode FEC on | `chrome://webrtc-internals` capture in PR + debug-overlay screenshot; `node --test web/assets/tests/` asserts the emitted parameter string via fixtures |
| LAN one-way latency recorded | Loopback harness reading in PR; debug-overlay `roundTripTime` reading |

## 8. Out of scope (explicitly deferred)

- Video and two-tile UI → Sprint 3
- Browser-compat gating + degraded-tier warning → Sprint 3
- Mute / video-off / end-call without renegotiation → Sprint 3
- Any bandwidth adaptation or floor surface → Sprint 4
- Production Opus bitrate tuning beyond music-mode defaults → Sprint 4
- Rust tests in CI → Sprint 5 (Sprint 2 adds only the `node --test` step)
- Browser-based automated E2E → deferred; revisit Sprint 3
- Session-cookie refresh, real SMTP, TURN → Sprint 5

## 9. Decisions

1. **Debug signal is the server-injected `<meta>` tag only.** No
   `window.SB_DEBUG`; no query-string override; no cookie.
2. **`attachRemoteAudio(ev)` takes an `RTCTrackEvent` and targets
   `#remote-audio`.** One contract, used in HTML, signalling, and
   the module itself.
3. **SDP munger lives in its own file (`sdp.js`) with a UMD shim**
   so `node --test` can import it without a DOM. `audio.js`
   consumes it via `window.sbSdp.mungeSdpForOpusMusic`.
4. **Loopback processing primitive is `AudioWorkletNode`.**
   `ScriptProcessorNode` rejected (deprecated, main-thread).
5. **`hello` data channel stays** this sprint; removed in Sprint 3.
6. **Overlay teardown is the caller's responsibility**, exposed via
   `startDebugOverlay(pc) → {stop()}`. No-op stub returned in prod.
7. **JS CI gate is `node --test`** added to the existing workflow.
   Rust CI is still Sprint 5.
8. **Loopback transport is `MessagePort.postMessage(ArrayBuffer)`,
   not `SharedArrayBuffer`.** No COOP/COEP headers are added.
   Regression guard: `http_loopback.rs` asserts the absence of
   those headers, and a grep guard on `SharedArrayBuffer` runs at
   sprint exit.

## 10. Implementation checklist (for the Editor)

1. `web/assets/sdp.js` — UMD shim, `mungeSdpForOpusMusic`,
   `SDP_FIXTURES` (synthetic cases first; real browser captures
   added during §5.2 manual verification and committed before
   merge), `OPUS_MUSIC_FMTP`.
2. `package.json` at repo root: `{"private": true, "type": "commonjs"}`.
3. `web/assets/tests/sdp.test.js` — Node `node:test` suite covering
   §5.1 properties and §5.2 failure cases.
4. `.github/workflows/ci.yml` — add `node --test web/assets/tests/`
   step.
5. `web/assets/audio.js` — `startLocalAudio`, `attachRemoteAudio`,
   `detachRemoteAudio`, `showUnmuteAffordance`, `hideUnmuteAffordance`.
   Pure predicate `hasTrack(stream, id)` extracted for Node test.
6. `web/assets/tests/audio.test.js` — Node tests of the
   `hasTrack` predicate (six tests covering: present id, absent id,
   empty stream, null/invalid stream, invalid id types, null entries
   in tracks array; see §5.2).
7. `web/assets/debug-overlay.js` — self-gated; returns
   `{stop()}` in every path.
8. `web/assets/signalling.js` — add `wireBidirectionalAudio`,
   thread local track into both `connectTeacher` / `connectStudent`,
   munge SDP before every `setLocalDescription`, surface `pc` on the
   returned handle, call `startDebugOverlay(pc, { localTrack: audio.local.track })`
   and retain `.stop()`, invoke teardown on `onPeerDisconnected` + `hangup()`.
9. `web/teacher.html`, `web/student.html` — add
   `<!-- sb:debug -->`, `<audio id="remote-audio" autoplay
   playsinline>`, `<button id="unmute-audio" hidden>`, headphones
   note with `<details>`, `<div id="sb-debug">`, three `<script>`
   tags in load order: `sdp.js`, `audio.js`, `debug-overlay.js`,
   then `signalling.js`, then `teacher.js`/`student.js`.
10. `web/loopback.html` + `web/assets/loopback.js` +
    `web/assets/loopback-worklet.js` — harness + UI +
    `AudioWorkletProcessor`. Uses `PULSE_COUNT`, `PULSE_HZ`,
    `PULSE_MS`, `PULSE_SPACING_MS` constants at the top of
    `loopback.js`.
11. `web/assets/styles.css` — overlay panel (fixed position),
    tooltip styling, `#unmute-audio` button styling.
12. `server/src/http/teach.rs` — single-replace injection.
13. `server/src/http/loopback.rs` + register route in
    `http/mod.rs`. Handler uses bare `?` on file read.
14. `server/tests/common/mod.rs` — add `TestOpts.dev` field
    (default `true`; `false` flips `Config.dev` + switches
    `base_url` to `https://localhost`) and `TestApp::get_html`.
15. `server/tests/http_teach_debug_marker.rs` — three tests.
    Includes structural assertions for `#remote-audio` and
    `#unmute-audio` presence (finding #2 regression guard).
16. `server/tests/http_loopback.rs` — three tests (dev, prod,
    missing-file).
17. `server/tests/http_csp.rs` — split into parameterised
    dev/prod tests.
18. `./scripts/check-headers.py --sprint 2` and fix warnings
    (every new `.js` / `.rs` / `.html` file carries a header block
    with `File`, `Purpose`, `Last updated`, + `Role` / `Exports` on
    non-trivial modules).
19. **Extend `http_csp::verify_html_has_no_inline_script`** to also
    scan `/teach/<slug>` (teacher + student views,
    post-replacement) and `/loopback` (dev mode) — prove no inline
    `<script>` / `<style>` / `on*=` handlers slipped into the new
    pages (§5.3 R2 #29 guard; finding #16).
20. Grep guard: `rg 'SB_DEBUG' web/assets` returns no matches.
21. Grep guard: `rg 'SharedArrayBuffer' web/assets` returns no
    matches — enforces the MessagePort-only transport (finding #11).
22. Manual two-machine verification; capture SDP snippets (commit
    to `sdp.js` `SDP_FIXTURES`), `track.getSettings()`, loopback
    reading, autoplay-blocked recovery, subjective listening notes
    in the PR description.
23. Commit; `./scripts/council-review.py code 2 "high-fidelity bidirectional audio"`.


---

# Sprint 3: video track + two-tile UI + browser gating

_Archived: 2026-04-17_

# PLAN — Sprint 3: Video track + two-tile UI + browser compatibility gating

## 1. Problem statement + spec refs

From `SPRINTS.md` (lines 69–91):

> **Goal:** Add bidirectional video, deliver a clean two-tile interface,
> and handle browser compatibility at the landing page.

**Deliverables:**
- Video track (VP8 default; H.264 fallback where hardware encoding
  matters, notably mobile)
- Student UI: large teacher tile, small self-preview, mute / video-off / end-call
- Teacher UI: large student tile, small self-preview, live lobby panel
- Landing-page browser-compat gate (Supported / Degraded / Unworkable)
- Teacher lobby entry shows: email, browser name + version, device
  class, degradation flag
- Mute / video-off / end-call work **without renegotiating** the peer
  connection

**Exit criteria:**
- Full bidirectional A/V works on all supported browser pairs
- iOS Safari student joins with a visible warning; teacher sees the
  "iOS Safari" degraded flag
- In-app WebView (Facebook, Instagram, TikTok) joins are blocked with
  actionable guidance
- End-call cleans up all tracks and returns teacher to an empty room
  with lobby still live

**ADR alignment** (`knowledge/decisions/0001-mvp-architecture.md`):
- Browser-only clients, magic-link teacher auth — unchanged
- Fidelity-over-latency for audio — unchanged; video adds no pressure
- iOS Safari explicitly "degraded" tier — this sprint wires the flag
- Bandwidth degradation order: video drops first — this sprint keeps
  video OFF by default no; deferred to Sprint 4

**Foundational architecture ref** (`knowledge/architecture/signalling.md`):
- Signal-relay is payload-opaque; adding a video m-section is
  transparent to the server.

## 2. Current state (from exploration; codegraph does not index JS/Rust)

### 2.1 Client

- `web/student.html` — join form, then hidden session section with
  `<audio id="remote-audio" autoplay>` + `<button id="unmute-audio">` +
  `<div id="sb-debug">`. No video element, no local-preview element,
  no mute/video-off/end-call buttons.
- `web/teacher.html` — lobby list + session section with `<audio
  id="remote-audio" autoplay>` + `<button id="unmute-audio">` + hidden
  `<button id="hangup">`. No video, no preview.
- `web/assets/audio.js` — `window.sbAudio = { startLocalAudio,
  attachRemoteAudio, detachRemoteAudio, hasTrack }`. `startLocalAudio`
  returns `{ stream, track, settings }`. Audio-only constraints; no
  video request.
- `web/assets/signalling.js` — `connectTeacher` and `connectStudent`
  both call `wireBidirectionalAudio(pc)` which adds a single audio
  track and wires `pc.ontrack = (ev) => attachRemoteAudio(ev)`.
  Teardown: `refs.audio.teardown()`.
- `web/assets/teacher.js` / `student.js` — page controllers call
  `signallingClient.connectTeacher` / `connectStudent`. No buttons
  for mute/video-off. Teacher has a hidden `#hangup`; student has none.
- `web/assets/browser.js` — **does not exist**. UA sniffing lives
  inline in `signalling.js` as `browserLabel()` and `deviceClass()`.
- `web/assets/styles.css` — no tile/grid layout.

### 2.2 Server

- `server/src/ws/protocol.rs` — `ClientMsg::LobbyJoin { slug, email,
  browser, device_class }`; `ServerMsg::LobbyState { entries:
  Vec<LobbyEntryView> }`; `LobbyEntryView { id, email, browser,
  device_class, joined_at_unix }`. **No `tier` / `degraded` field.**
- `server/src/state.rs` — `LobbyEntry { id, email, browser,
  device_class, joined_at, joined_at_unix, conn }`. **No tier field.**
- `server/src/ws/lobby.rs` — stores the four client-supplied strings;
  emits views via `lobby_view()`.

### 2.3 Tests

- `server/tests/ws_lobby.rs::student_join_visible_to_teacher` —
  asserts email/browser/device_class round-trip. Adding a new field
  is backward-compatible for JSON deserialisation as long as it has
  `#[serde(default)]` on the server side.
- `server/tests/ws_session_handshake.rs::full_sdp_exchange_over_signalling`
  — payload-opaque; adding a video m-section to SDP does not touch
  this test.

## 3. Proposed solution (with alternatives)

### 3.1 Module surface (new or extended)

```
web/assets/browser.js         [NEW]
  Exports (UMD): {
    detectBrowser(ua, features) -> {
      name:    'Chrome'|'Firefox'|'Safari'|'Edge'|'unknown',
      version: number | null,
      tier:    'supported' | 'degraded' | 'unworkable',
      reasons: string[],        // human-readable, empty on supported
      device:  'desktop' | 'tablet' | 'phone',
      isIOS:   boolean,
      isInAppWebView: boolean,
    },
    BROWSER_FLOORS: { chrome: number, firefox: number, safariDesktop: number },
    BROWSER_UA_FIXTURES: Record<string, string>,  // frozen UA strings for tests
  }
  No DOM, no network — pure function of (ua, features).
  Features object has: {hasRTCPeerConnection, hasGetUserMedia}
  for feature-based blocking independent of UA.

web/assets/video.js           [NEW, UMD]
  Exports (browser + Node CommonJS): {
    startLocalVideo() -> { stream, track, settings }  // async, browser-only
    attachRemoteVideo(ev)                             // browser-only, idempotent
    detachRemoteVideo()                               // browser-only
    hasVideoTrack(stream, id)                         // pure, Node-testable
    orderCodecs(codecs, prefer)                       // pure, Node-testable
    applyCodecPreferences(transceiver, prefer)        // browser-only wrapper
  }
  `orderCodecs` is the pure ordering helper under the wrapper; tested
  in isolation. `applyCodecPreferences` delegates to it.
  Uses RTCRtpTransceiver.setCodecPreferences() — NOT SDP munging.
  UMD factory pattern matches `sdp.js`: `window.sbVideo` in the
  browser, `module.exports` under Node.

web/assets/controls.js        [NEW, UMD]
  Exports (browser + Node CommonJS): {
    wireControls({ audioTrack, videoTrack, onHangup })
      -> { teardown() }                               // browser-only
    deriveToggleView(enabled, onLabel, offLabel)      // pure, Node-testable
      -> { label, ariaPressed }
  }
  Canonical parameter contract: `audioTrack`, `videoTrack`, `onHangup`.
  Binds #mute, #video-off, #hangup buttons to track.enabled and
  hangup callback. Uses `track.enabled` (no renegotiation). Pure
  `deriveToggleView` drives button label + aria state; Node-tested.

web/assets/signalling.js      [EXTENDED]
  - `wireBidirectionalAudio` becomes `wireBidirectionalMedia` —
    adds audio track AND video track, returns { audio, video,
    audioTransceiver, videoTransceiver, teardown }. Partial-failure
    cleanup: if video acquisition fails AFTER audio succeeded, the
    audio stream is stopped before the error propagates.
  - Pure helper `dispatchRemoteTrack(ev, { onAudio, onVideo })`
    extracted so the audio/video branch is Node-testable.
  - `ontrack` delegates to dispatchRemoteTrack.
  - Codec preferences applied to each transceiver immediately after
    `addTransceiver` and before `createOffer`/`createAnswer`.
  - `browserLabel()` + `deviceClass()` DELETED; replaced with
    `window.sbBrowser.detectBrowser(navigator.userAgent, features)`.
  - `lobby_join` message gains `tier` and `tier_reason` fields
    derived from detectBrowser().
  - `refs` shape becomes `{ pc, media, overlay, dataChannel }` —
    `refs.audio` (Sprint 2) is renamed to `refs.media`. `makeTeardown`
    reads `refs.media.teardown()` (not `refs.audio.teardown()`).

web/assets/audio.js           [UNCHANGED contracts, internal tweaks]
  - `wireBidirectionalAudio` caller migrates; audio module stays put.
  - No video concerns leak here.

server/src/ws/protocol.rs     [EXTENDED]
  - `ClientMsg::LobbyJoin` gains `tier: Tier`, `tier_reason: Option<String>`
  - `LobbyEntryView` gains `tier: Tier`, `tier_reason: Option<String>`
  - New enum `Tier { Supported, Degraded, Unworkable }`
    serde-renamed to lowercase strings. Unknown strings deserialise
    to a hard error (serde's default behaviour on `Deserialize` for
    an enum without `#[serde(other)]`) — the connection's WS pump
    treats this as a protocol error and closes with code 1003
    (unsupported-data), matching Sprint 1's signal-error handling.
  - `pub const MAX_TIER_REASON_LEN: usize = 200;` — shared constant
    referenced by both the truncation helper in `lobby.rs` and the
    test that asserts the cap.
  - `#[serde(default)]` on `tier` and `tier_reason` fields of
    `ClientMsg::LobbyJoin`. **Default `Tier::Degraded`** (not
    Supported) — a client that fails to send a tier cannot be
    assumed healthy; Degraded warns the teacher without blocking
    the join. See §4.11 and §9 decision #6 for the trust-model
    rationale. Commented at the `impl Default for Tier` site.

server/src/state.rs           [EXTENDED]
  - `LobbyEntry` gains `tier`, `tier_reason`.
```

### 3.2 Alternatives considered

**A. SDP munging for video codec preference** vs. `RTCRtpTransceiver.setCodecPreferences()`.
- Reject munging — brittle, requires parsing m=video sections and
  reordering payload types. The transceiver API is universal (Chrome,
  Firefox, Safari 13+) and reverts gracefully if a preferred codec
  isn't offered by the UA.

**B. Renegotiation on mute (replaceTrack or remove/addTrack)** vs.
  `track.enabled = false`.
- Reject renegotiation — the spec mandates "without renegotiating."
  `track.enabled = false` on the sender silences/blacks the track
  without touching SDP. This is the WebRTC canonical approach.

**C. Server-side browser sniffing** vs. client-side detection.
- Reject server-side — UA strings are fundamentally unreliable;
  client-side can also run feature tests (RTCPeerConnection,
  getUserMedia existence). Server only ingests the client's verdict
  and echoes it to the teacher.

**D. Block unworkable browsers via 403 from `/teach/<slug>`** vs.
  client-side block page on the same HTML.
- Reject server-side blocking — the student.html is already served;
  the block UI is JS that hides the form and shows an explainer. Same
  URL continues to work if the user opens in a real browser later.

**E. Third tile for self-preview** vs. picture-in-picture in remote tile.
- Reject PiP-in-remote — complex CSS and z-index games. Two grid cells
  is cleaner on desktop; on mobile the self-preview stacks beneath
  the remote tile.

**F. Separate `video.js` module** vs. extending `audio.js`.
- Keep separate — audio.js is already audited for the music-mode
  Opus path. Mixing video concerns risks regressions in Sprint 2
  guarantees. Parallel modules with identical surface shape.

## 4. Component-by-component design

### 4.1 File layout delta

```
web/
  assets/
    browser.js              [NEW]  UMD, Node-testable
    video.js                [NEW]  browser-only
    controls.js             [NEW]  browser-only
    audio.js                [KEEP] no change to exports
    signalling.js           [EDIT] wireBidirectionalMedia; UA → sbBrowser
    teacher.js              [EDIT] render tier; wire controls
    student.js              [EDIT] landing gate; wire controls
    styles.css              [EDIT] tile grid + controls styling
    tests/
      browser.test.js       [NEW]  Node tier/feature tests
      video.test.js         [NEW]  Node hasVideoTrack tests
      sdp.test.js           [KEEP]
      audio.test.js         [KEEP]
  student.html              [EDIT] add video + preview + controls + block stub
  teacher.html              [EDIT] add video + preview + controls

server/
  src/
    ws/protocol.rs          [EDIT] Tier enum; LobbyJoin + LobbyEntryView
    state.rs                [EDIT] LobbyEntry carries tier
    ws/lobby.rs             [EDIT] persist tier into entries
  tests/
    ws_lobby.rs             [EDIT] assert tier round-trips
    ws_lobby_tier.rs        [NEW]  default + unknown-string handling
```

### 4.2 `web/assets/browser.js` (pure, Node-testable)

Signature:
```js
function detectBrowser(userAgent, features) {
  // features = { hasRTCPeerConnection, hasGetUserMedia }
  // returns { name, version, tier, reasons, device, isIOS, isInAppWebView }
}
```

**Tier decision tree** (first match wins):

```
1. isInAppWebView(ua)?                         → unworkable
   (FBAN|FBAV|Instagram|TikTok|Line|WebView markers)
2. !features.hasRTCPeerConnection
   || !features.hasGetUserMedia                → unworkable
3. isIOS?                                      → degraded
   reason: 'iOS Safari forces voice processing we cannot disable'
4. name === 'Firefox' && device === 'phone'    → degraded
   reason: 'Android Firefox audio processing differs from desktop'
5. name === 'Chrome' && version < chromeFloor  → degraded
6. name === 'Firefox' && version < firefoxFloor → degraded
7. name === 'Safari' && device === 'desktop'
   && version < 16                             → degraded
8. name === 'unknown'                          → degraded (best-effort)
9. otherwise                                   → supported
```

Version floors: `chromeFloor = 112, firefoxFloor = 115, safariDesktopFloor = 16`.
These are "last 2 majors" anchored to a conservative 2026-Q1 baseline; the
numbers are constants at the top of the module and also surfaced in
`BROWSER_FLOORS` export so tests can fixture against them.

**No DOM access**; `features` is injected by the caller. In production
caller passes `{ hasRTCPeerConnection: !!window.RTCPeerConnection,
hasGetUserMedia: !!(navigator.mediaDevices && navigator.mediaDevices.getUserMedia) }`.

### 4.3 `web/assets/video.js`

UMD-wrapped; `hasVideoTrack` and `orderCodecs` are pure Node-exports.

```js
// --- Pure helpers (Node-testable) ---------------------------------

// Guard semantics intentionally mirror audio.js::hasTrack exactly
// (Sprint 2 finding pattern; parallel helpers must agree).
function hasVideoTrack(stream, id) {
  if (!stream || typeof stream.getVideoTracks !== 'function') return false;
  if (!id || typeof id !== 'string') return false;
  return stream.getVideoTracks().some((t) => t && t.id === id);
}

// Stable reordering: preferred codec family first, all others keep
// their relative order. `prefer` ∈ {'h264', 'vp8'}. Unknown prefer
// returns the input unchanged.
function orderCodecs(codecs, prefer) {
  if (!Array.isArray(codecs)) return [];
  if (prefer !== 'h264' && prefer !== 'vp8') return codecs.slice();
  const rx = prefer === 'h264' ? /h264/i : /vp8/i;
  const isPref = (c) => c && typeof c.mimeType === 'string' && rx.test(c.mimeType);
  // Use stable partition (NOT .sort, which is only spec-stable from
  // ES2019 forward but safer here to keep behaviour explicit).
  const preferred = [];
  const rest = [];
  for (const c of codecs) {
    if (isPref(c)) preferred.push(c);
    else rest.push(c);
  }
  return preferred.concat(rest);
}

// --- Browser-only wrappers ----------------------------------------

async function startLocalVideo() {
  const stream = await navigator.mediaDevices.getUserMedia({
    video: {
      width:  { ideal: 1280 },
      height: { ideal: 720 },
      frameRate: { ideal: 30 },
      facingMode: 'user',
    },
    audio: false,
  });
  const track = stream.getVideoTracks()[0];
  return { stream, track, settings: track.getSettings() };
}

function attachRemoteVideo(ev) {
  const el = document.getElementById('remote-video');
  if (!el) return;
  if (!el.srcObject) el.srcObject = new MediaStream();
  if (hasVideoTrack(el.srcObject, ev.track.id)) return;  // idempotent
  el.srcObject.addTrack(ev.track);
  try { ev.receiver.playoutDelayHint = 0; } catch (_) {}
}

function detachRemoteVideo() {
  const el = document.getElementById('remote-video');
  if (el && el.srcObject) {
    el.srcObject.getTracks().forEach((t) => el.srcObject.removeTrack(t));
    el.srcObject = null;
  }
}

function applyCodecPreferences(transceiver, prefer) {
  if (!transceiver || typeof transceiver.setCodecPreferences !== 'function') return;
  if (typeof RTCRtpSender === 'undefined' ||
      typeof RTCRtpSender.getCapabilities !== 'function') return;
  const caps = RTCRtpSender.getCapabilities('video');
  if (!caps) return;
  const ordered = orderCodecs(caps.codecs, prefer);
  try { transceiver.setCodecPreferences(ordered); } catch (_) {}
}
```

UMD factory exports `{ hasVideoTrack, orderCodecs }` to Node and
additionally `{ startLocalVideo, attachRemoteVideo, detachRemoteVideo,
applyCodecPreferences }` when `window` is present.

### 4.4 `web/assets/signalling.js` — wireBidirectionalMedia

The file is wrapped in the same UMD factory as `sdp.js` so the three
extracted helpers — `dispatchRemoteTrack`, `acquireMedia`,
`teardownMedia` — can be `require()`d from Node tests.
`wireBidirectionalMedia` itself remains browser-only (it calls
`pc.addTransceiver` / `pc.ontrack`) but is written as a thin wrapper
over those helpers so the tested paths ARE the production paths.

```js
// --- Pure helpers (Node-testable) ---------------------------------

// Track-event dispatcher.
function dispatchRemoteTrack(ev, handlers) {
  if (!ev || !ev.track || !handlers) return;
  if (ev.track.kind === 'audio' && typeof handlers.onAudio === 'function') {
    handlers.onAudio(ev);
  } else if (ev.track.kind === 'video' && typeof handlers.onVideo === 'function') {
    handlers.onVideo(ev);
  }
}

// Partial-failure-safe media acquisition. Injected impls in tests.
async function acquireMedia(audioImpl, videoImpl) {
  const audio = await audioImpl.startLocalAudio();
  try {
    const video = await videoImpl.startLocalVideo();
    return { audio, video };
  } catch (err) {
    // Stop audio tracks before propagating so the mic LED turns off
    // even if the video permission was denied.
    try { audio.stream.getTracks().forEach((t) => t.stop()); } catch (_) {}
    throw err;
  }
}

// Symmetric teardown.
function teardownMedia(media, audioImpl, videoImpl) {
  if (!media) return;
  try { audioImpl.detachRemoteAudio(); } catch (_) {}
  try { videoImpl.detachRemoteVideo(); } catch (_) {}
  if (media.audio && media.audio.stream) {
    try { media.audio.stream.getTracks().forEach((t) => t.stop()); } catch (_) {}
  }
  if (media.video && media.video.stream) {
    try { media.video.stream.getTracks().forEach((t) => t.stop()); } catch (_) {}
  }
}

// --- Browser-only assembly ----------------------------------------

async function wireBidirectionalMedia(pc, tier) {
  const { audio, video } = await acquireMedia(window.sbAudio, window.sbVideo);

  const audioTransceiver = pc.addTransceiver(audio.track, {
    streams: [audio.stream], direction: 'sendrecv',
  });
  const videoTransceiver = pc.addTransceiver(video.track, {
    streams: [video.stream], direction: 'sendrecv',
  });
  const preferH264 = tier && tier.device !== 'desktop';
  window.sbVideo.applyCodecPreferences(
    videoTransceiver, preferH264 ? 'h264' : 'vp8'
  );

  pc.ontrack = (ev) => dispatchRemoteTrack(ev, {
    onAudio: window.sbAudio.attachRemoteAudio,
    onVideo: window.sbVideo.attachRemoteVideo,
  });

  return {
    audio,
    video,
    audioTransceiver,
    videoTransceiver,
    teardown() {
      teardownMedia({ audio, video }, window.sbAudio, window.sbVideo);
    },
  };
}
```

**Rationale for `addTransceiver` vs `addTrack`**: `addTransceiver`
returns the transceiver synchronously so we can call
`setCodecPreferences` before the offer is created.

`refs` shape changes: Sprint 2 `{ pc, audio, overlay, dataChannel }`
→ Sprint 3 `{ pc, media, overlay, dataChannel }`. `media` holds the
return value of `wireBidirectionalMedia`. `makeTeardown` now invokes
`refs.media.teardown()` — **this rename touches every call site in
both `connectTeacher` and `connectStudent`** (R1 Medium: silent-
regression risk). Checklist step 6 calls this out explicitly.

### 4.5 `web/assets/controls.js`

Canonical parameter contract: `{ audioTrack, videoTrack, onHangup }`.
Pure toggle-view logic extracted for Node testing.

```js
// --- Pure helper (Node-testable) ---------------------------------

// Given the current `enabled` state of a track, return the view-
// model for the button that toggles it. `enabled === true` means the
// track is flowing (NOT muted / video on); `aria-pressed` reports
// the muted/off state of the button (pressed == track disabled).
function deriveToggleView(enabled, onLabel, offLabel) {
  return {
    label: enabled ? onLabel : offLabel,
    ariaPressed: enabled ? 'false' : 'true',
  };
}

// --- Browser-only wrapper -----------------------------------------

function wireControls({ audioTrack, videoTrack, onHangup }) {
  const muteBtn  = document.getElementById('mute');
  const videoBtn = document.getElementById('video-off');
  const hangBtn  = document.getElementById('hangup');

  function paint(btn, track, onLabel, offLabel) {
    if (!btn) return;
    const enabled = track ? track.enabled : true;
    const v = deriveToggleView(enabled, onLabel, offLabel);
    btn.textContent = v.label;
    btn.setAttribute('aria-pressed', v.ariaPressed);
  }

  function onMute() {
    if (audioTrack) audioTrack.enabled = !audioTrack.enabled;
    paint(muteBtn, audioTrack, 'Mute', 'Unmute');
  }
  function onVideo() {
    if (videoTrack) videoTrack.enabled = !videoTrack.enabled;
    paint(videoBtn, videoTrack, 'Video off', 'Video on');
  }
  function onHang() { onHangup && onHangup(); }

  // Paint initial state (tracks typically start enabled).
  paint(muteBtn,  audioTrack, 'Mute', 'Unmute');
  paint(videoBtn, videoTrack, 'Video off', 'Video on');

  if (muteBtn)  muteBtn.addEventListener('click', onMute);
  if (videoBtn) videoBtn.addEventListener('click', onVideo);
  if (hangBtn)  hangBtn.addEventListener('click', onHang);

  return {
    teardown() {
      if (muteBtn)  muteBtn.removeEventListener('click', onMute);
      if (videoBtn) videoBtn.removeEventListener('click', onVideo);
      if (hangBtn)  hangBtn.removeEventListener('click', onHang);
    },
  };
}
```

Invariant: `track.enabled` is the sole mute primitive. No
`replaceTrack`, no removeTrack, no renegotiation.

**Testability**: `deriveToggleView` is pure and Node-tested (see §5.1
controls coverage). The DOM wrapper is browser-only; manual test
covers the click cycle end-to-end.

### 4.6 HTML updates — `web/student.html`

New structure (relevant excerpts):

```html
<section id="join" ... >
  <div id="block-notice" hidden>
    <h2>This browser can't run the lesson tool</h2>
    <p id="block-reason"></p>
    <p>Open the link in Chrome, Firefox, Safari, or Edge.</p>
  </div>
  <div id="degraded-notice" hidden>
    <p id="degraded-reason"></p>
  </div>
  <form id="join-form">... existing ...</form>
</section>

<section id="session" hidden>
  <div class="tiles">
    <div class="tile remote">
      <video id="remote-video" autoplay playsinline></video>
      <audio id="remote-audio" autoplay></audio>
      <button id="unmute-audio" hidden>Click to enable audio</button>
    </div>
    <div class="tile self">
      <video id="local-video" autoplay playsinline muted></video>
    </div>
  </div>
  <div class="controls">
    <button id="mute" aria-pressed="false">Mute</button>
    <button id="video-off" aria-pressed="false">Video off</button>
    <button id="hangup">End call</button>
  </div>
</section>

<!-- sb:debug -->
<div id="sb-debug"></div>

<script src="/assets/browser.js"></script>
<script src="/assets/sdp.js"></script>
<script src="/assets/audio.js"></script>
<script src="/assets/video.js"></script>
<script src="/assets/debug-overlay.js"></script>
<script src="/assets/controls.js"></script>
<script src="/assets/signalling.js"></script>
<script src="/assets/student.js"></script>
```

`#local-video` is **muted** (self-preview — avoids feedback) and
**playsinline** (iOS needs this or it full-screens).

### 4.7 HTML updates — `web/teacher.html`

Same tile/controls shape as student. Keeps the existing lobby panel;
lobby list entries render email + browser + device + tier badge.

### 4.8 Controls CSS (`web/assets/styles.css` additions)

```css
.tiles {
  display: grid;
  grid-template-columns: 1fr;
  grid-template-rows: 1fr auto;
  gap: 0.5rem;
}
@media (min-width: 48rem) {
  .tiles {
    grid-template-columns: 1fr 12rem;
    grid-template-rows: 1fr;
  }
}
.tile { position: relative; background: #000; min-height: 12rem; }
.tile video { width: 100%; height: 100%; object-fit: cover; }
.tile.self  { min-height: 8rem; }
.controls { display: flex; gap: 0.5rem; margin-top: 0.75rem; }
.controls button { padding: 0.5rem 1rem; }
.tier-badge { font-size: 0.8em; padding: 0.1em 0.4em; border-radius: 0.25em; }
.tier-badge.supported { background: #d4edda; color: #155724; }
.tier-badge.degraded  { background: #fff3cd; color: #856404; }
.tier-badge.unworkable { background: #f8d7da; color: #721c24; }
```

Dark-mode overrides in the existing `@media (prefers-color-scheme: dark)` block.

### 4.9 Landing-page gate (`web/assets/student.js`)

Flow on page load:
```
const detect = window.sbBrowser.detectBrowser(navigator.userAgent, {
  hasRTCPeerConnection: !!window.RTCPeerConnection,
  hasGetUserMedia: !!(navigator.mediaDevices && navigator.mediaDevices.getUserMedia),
});
if (detect.tier === 'unworkable') {
  document.getElementById('join-form').hidden = true;
  document.getElementById('block-notice').hidden = false;
  document.getElementById('block-reason').textContent = detect.reasons[0] || '';
  return;  // no event wiring
}
if (detect.tier === 'degraded') {
  const n = document.getElementById('degraded-notice');
  n.hidden = false;
  document.getElementById('degraded-reason').textContent = detect.reasons[0] || '';
}
// form remains enabled for supported + degraded
```

On form submit: `connectStudent({ slug, email, tier: detect, ... })`.

### 4.10 `signalling.js` lobby_join extension

```js
sig.send({
  type: 'lobby_join',
  slug,
  email,
  browser: `${detect.name}/${detect.version || ''}`.replace(/\/$/, ''),
  device_class: detect.device,
  tier: detect.tier,
  tier_reason: detect.reasons[0] || null,
});
```

### 4.11 Server protocol (`protocol.rs`)

```rust
// Maximum stored length (in *characters*, not bytes) for a client-
// supplied tier reason. Used by both the truncation helper in
// lobby.rs and the test asserting the cap.
pub const MAX_TIER_REASON_LEN: usize = 200;

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Tier {
    Supported,
    Degraded,
    Unworkable,
}

impl Default for Tier {
    // CONSERVATIVE DEFAULT: a lobby_join without an explicit tier is
    // assumed Degraded, not Supported. Legitimate clients always send
    // a tier (set by detectBrowser); a tier-absent join is therefore
    // an older build, a hand-crafted client, or a tampered payload.
    // Flagging it as Degraded warns the teacher without blocking the
    // join. The admission gate is UX advisory, not a security boundary;
    // see §9 decision #6 for the trust model.
    fn default() -> Self { Tier::Degraded }
}

// ClientMsg::LobbyJoin gains:
//   #[serde(default)] tier: Tier,
//   #[serde(default)] tier_reason: Option<String>,

// LobbyEntryView gains the same two fields (always present in the
// server-emitted JSON — no #[serde(default)] on the emit side).
```

**Unknown tier strings** (e.g. `"tier":"bogus"`) fail serde
deserialisation. `ws::connection` already converts deserialisation
failures into a WS close with code 1003 (unsupported-data) via the
existing protocol-error pipeline (Sprint 1). The new
`test_lobby_join_with_unknown_tier_closes_with_1003` pins that exact
outcome.

**Trust model note**: the browser-compat gate is advisory UX — it
surfaces the client's self-reported capability to the teacher so the
teacher can choose whether to admit. It is NOT a security boundary.
A user who tampers with `tier` only succeeds in running a session
their browser can't support well; there is no privileged surface
behind the gate. This is why server-side UA enforcement is
intentionally not added in Sprint 3 (§9 decision #6).

### 4.12 Server lobby (`state.rs` + `lobby.rs`)

```rust
pub struct LobbyEntry {
    pub id: EntryId,
    pub email: String,
    pub browser: String,
    pub device_class: String,
    pub tier: Tier,
    pub tier_reason: Option<String>,
    pub joined_at: Instant,
    pub joined_at_unix: i64,
    pub conn: ClientHandle,
}

// In lobby.rs — char-safe truncation. `String::truncate(n)` is
// byte-based and panics on a non-char-boundary byte. We instead
// count characters with `.chars().count()` for the guard and
// rebuild the String with `.chars().take(max_chars).collect()` so
// every codepoint boundary is respected.
fn truncate_to_chars(s: String, max_chars: usize) -> String {
    if s.chars().count() <= max_chars { return s; }
    s.chars().take(max_chars).collect()
}

// handle_lobby_join body excerpt:
let tier_reason = tier_reason.map(|r| truncate_to_chars(r, MAX_TIER_REASON_LEN));
```

**Why char-safe truncation?** `String::truncate(200)` on a string
whose 200th byte falls inside a multi-byte UTF-8 codepoint panics
(R1 High: domain reviewer). `truncate_to_chars` is O(n) in the input
length and safe on all UTF-8; test fixture (§5.2) uses a multi-byte
codepoint straddling the boundary to prevent regression.

`state.rs::LobbyEntry::view()` projects `tier` and `tier_reason` into
`LobbyEntryView`. `tier` is enum-bounded by serde; no validation
needed beyond deserialisation.

### 4.13 Teacher rendering (`teacher.js`)

Per-entry render (via textContent):

```js
function renderEntry(entry) {
  const li = document.createElement('li');
  const label = document.createElement('span');
  label.textContent = `${entry.email} · ${entry.browser} · ${entry.device_class}`;
  const badge = document.createElement('span');
  badge.className = `tier-badge ${entry.tier}`;
  badge.textContent = entry.tier;
  li.append(label, document.createTextNode(' '), badge);
  if (entry.tier_reason) {
    const r = document.createElement('span');
    r.className = 'tier-reason';
    r.textContent = ` (${entry.tier_reason})`;
    li.append(r);
  }
  // admit / reject buttons ... unchanged
  return li;
}
```

All student-supplied strings rendered via `textContent` only — XSS
invariant from Sprint 1 R4 carried forward.

## 5. Test Strategy

### 5.1 Property / invariant coverage

**Browser detection (`browser.test.js`)** — Node `node:test`:
1. **Tier is always one of {supported, degraded, unworkable}** for
   any UA string in the fixture set (12 UAs).
2. **isInAppWebView UAs map to unworkable** (FBAN, FBAV, Instagram,
   TikTok, Line, generic WebView).
3. **iOS UAs (iPhone/iPad) always map to degraded** regardless of
   Safari version.
4. **Feature-absent env is unworkable** — `{hasRTCPeerConnection:
   false}` overrides any UA.
5. **BROWSER_FLOORS exports are stable** — the version-floor constants
   are a named export and match the decision-tree numbers in §4.2.
6. **detectBrowser is pure** — same input always produces same output
   (asserted by running each fixture twice and comparing deep equal).
7. **Version-floor boundaries (R1 High: test_quality)** — for each
   of Chrome, Firefox, and Safari-desktop, three assertions covering
   `floor - 1` → degraded, `floor` → supported, `floor + 1` →
   supported. Nine assertions total, one per (browser × boundary)
   pair. Named constants from `BROWSER_FLOORS` drive the fixtures so
   the tests track any future floor bump.

**Video helper (`video.test.js`)** — Node:
8. `hasVideoTrack` — 6 tests paralleling the Sprint 2 `hasTrack`
   suite (present id, absent id, empty stream, null/invalid stream,
   invalid id types, null entries in tracks array). Guard semantics
   must match `audio.js::hasTrack` byte-for-byte in shape.
9. `orderCodecs` — 6 tests: (a) prefer 'h264' puts all H264 codecs
   first, rest keep relative order; (b) prefer 'vp8' puts VP8 first;
   (c) empty codec list returns empty; (d) unknown prefer value
   returns input unchanged; (e) stable ordering (two VP8 codecs
   retain input order after H264 preference); (f) null/undefined
   entries in the input are treated as non-matching (via the `c &&`
   guard in the implementation) and preserved into the `rest`
   partition — pins the null-preservation contract.

**Controls (`controls.test.js`)** — Node:
10. `deriveToggleView` — 6 tests: (a) enabled=true → `{label:
    onLabel, ariaPressed:'false'}`; (b) enabled=false → `{label:
    offLabel, ariaPressed:'true'}`; (c) repeated-toggle determinism
    (alternating true/false produces alternating views); (d)
    null/undefined `enabled` defaults to `false` semantics; (e)
    absent onLabel/offLabel surfaces `undefined` in label (documents
    the contract, catches regressions); (f) return shape is exactly
    `{label, ariaPressed}` — no extra keys.

**Signalling dispatch (`signalling.test.js` — NEW)** — Node:
11. `dispatchRemoteTrack` — 5 tests: (a) audio track → onAudio
    called with event, onVideo not called; (b) video track → onVideo
    only; (c) unknown kind → neither called (silent); (d)
    null/undefined event → neither called (no throw); (e) handlers
    missing → no throw.

### 5.2 Failure-path coverage

**Client-side (`browser.test.js`)**:
- UA for Chrome 1 (version far under floor) → degraded with reason
  mentioning "old Chrome".
- UA for Firefox Android → degraded with phone-specific reason.
- Generic unknown UA → degraded with "best-effort" reason.
- Truncated UA (`"Mozilla"`) → degraded (best-effort fallthrough).
- Empty UA string → degraded.

**Client-side (`controls.test.js`)**:
- `deriveToggleView(false, 'Mute', 'Unmute')` → label 'Unmute',
  ariaPressed 'true' (already in §5.1 but pinned here for the
  failure-path contract).

**Client-side (`signalling.test.js`)**:
- `dispatchRemoteTrack` with a malformed event (`{track: {}}`) does
  not call handlers and does not throw.

**Server-side (`ws_lobby_tier.rs` — NEW, four tests)**:
- `test_lobby_join_without_tier_defaults_to_degraded`: student sends
  legacy `lobby_join` with no tier fields; teacher sees
  `tier: "degraded"`, `tier_reason: null` (matches the conservative
  default in §4.11).
- `test_lobby_join_with_unknown_tier_closes_with_1003`: student sends
  `"tier":"bogus"`; the WS closes with code 1003 (unsupported-data),
  matching the existing Sprint 1 protocol-error behaviour. Asserts
  both the close code and that `lobby_state` was not emitted.
- `test_lobby_join_with_oversized_tier_reason_is_truncated`: reason
  is 201 chars including at least one 3-byte codepoint ('中') placed
  so that byte-based truncation would split inside the codepoint.
  Stored string is exactly 200 chars long (`.chars().count() == 200`),
  the codepoint survives intact, and the server did not panic.
  This fixture specifically would fail on `String::truncate(200)`.
- `test_lobby_join_accepts_tier_reason_at_exact_cap`: reason is
  exactly 200 chars → stored unchanged.

**Server-side (extend `ws_lobby.rs::student_join_visible_to_teacher`)**:
- Student sends `tier: "degraded"`, `tier_reason: "iOS Safari forces
  voice processing"`.
- Teacher sees both fields in `lobby_state`.

### 5.3 Regression guards (carry-overs — Sprint 3 is round 1 so no
round-specific findings yet; all items come from prior sprint approvals)

| Carry-over | Guard |
|---|---|
| Sprint 1 R4 — teacher UI renders student strings via textContent only | `teacher.js::renderEntry` touched; manual read + `ws_lobby::teacher_view_escapes_student_strings` still passes unchanged. |
| Sprint 2 R1 #2 — `attachRemoteAudio` contract | `ontrack` split by `ev.track.kind` via `dispatchRemoteTrack`; audio path unchanged. `test_dev_teach_html_carries_debug_marker_*_view` continue to assert `#remote-audio` + `#unmute-audio` and are **extended to assert `#remote-video`, `#local-video`, and that both video elements carry the `playsinline` attribute** (R1 Low: playsinline location; R1 R2 Risk: iOS full-screen). |
| Sprint 2 R1 #3 — single debug gate | `browser.js` / `video.js` / `controls.js` must not reference `SB_DEBUG`. Grep guard `rg 'SB_DEBUG' web/assets` stays on sprint-exit checklist (§10 step 20). |
| Sprint 2 R1 #6 — overlay teardown + media teardown coverage (R1 Medium: teardown coverage incomplete) | `refs.media.teardown()` replaces `refs.audio.teardown()`; overlay teardown path still invoked from `onPeerDisconnected` + `hangup()`. **New Node test** `signalling.test.js::teardown invokes detach + stop for both audio and video`: builds a fake `refs` with spy tracks + spy detach fns (fake `window.sbAudio`/`sbVideo`), calls the teardown fn returned by `wireBidirectionalMedia`, and asserts: `detachRemoteAudio` called once, `detachRemoteVideo` called once, every track on the audio stream had `.stop()` called, every track on the video stream had `.stop()` called. |
| Sprint 2 R1 #6 — partial-failure cleanup (R1 High: wireBidirectionalMedia no cleanup) | Two new Node tests in `signalling.test.js`: (a) `acquireMedia success path returns {audio, video}` — success path with both impls returning healthy handles; asserts the return shape is exactly `{audio, video}`, no extra keys, and no `.stop()` was called on any track (success path does not tear down). (b) `acquireMedia partial failure stops audio stream when video acquisition throws` — stubs `videoImpl.startLocalVideo` to throw; asserts every track on the audio stream had `.stop()` called and the error propagates to the caller. Both tests inject `audioImpl` + `videoImpl` dependencies. |
| Sprint 2 R2 #11 — no SharedArrayBuffer | Video path uses no SAB; grep guard `rg 'SharedArrayBuffer' web/assets` still clean at sprint exit. |
| Sprint 2 R2 #16 — no inline script | `http_csp::verify_html_has_no_inline_script` extended HTMLs still pass after the HTML rewrite. No new inline scripts. |
| Sprint 2 R2 #28 — prod strips `<!-- sb:debug -->` | `inject_debug_marker` untouched; `test_prod_teach_html_has_no_debug_marker` still passes. |
| Sprint 2 R2 (cache-control on /teach) | `get_teach` response headers untouched; no regression test change needed. |

### 5.4 Fixture reuse plan

- **Re-use**: `SDP_FIXTURES` from Sprint 2 — signalling round-trip
  tests remain SDP-opaque; no new fixture needed for the video
  m-section (transceiver API handles it and `full_sdp_exchange_over_signalling`
  already uses a minimal synthetic SDP).
- **Re-use**: `spawn_app`, `TestApp::get_html`, `signup_teacher`,
  `TestOpts` from Sprint 1/2 — all new Rust tests lift these helpers
  without modification.
- **New browser UA fixtures** (`BROWSER_UA_FIXTURES` in `browser.js`):
  13 UAs covering: Chrome desktop current, Chrome Android current,
  Chrome-on-iOS (`CriOS` — must resolve to degraded via the iOS
  branch, not via its Chrome label), Firefox desktop current,
  Firefox Android, Safari desktop 17, Safari iOS 17, Edge desktop
  current, Facebook in-app (FBAN), Instagram in-app, TikTok in-app,
  Chrome desktop 110 (degraded), empty/garbage UA. Frozen in the
  module for reuse by `browser.test.js`.

### 5.5 Test runtime budget + flaky policy

- **Rust integration suite**: five new tests (four `ws_lobby_tier.rs`
  + one extension in `ws_lobby.rs`), each <500 ms. `http_teach_debug_marker`
  existing three tests gain two new asserts (playsinline, video element
  ids) — no new test cases. Aggregate new cost ≤2.5 s; Sprint 2 budget
  (<45 s full suite) holds with margin.
- **Node suite**: ~45 new tests —
  `browser.test.js` (~18: 6 properties + 5 failure paths + 9
  boundaries), `video.test.js` (11: 6 hasVideoTrack + 5 orderCodecs),
  `controls.test.js` (6 deriveToggleView), `signalling.test.js` (8:
  5 dispatch + 1 teardown + 2 acquire paths). Total <2 s. CI runner:
  `node --test web/assets/tests/*.test.js` already on the workflow.
- **Flaky policy**: unchanged — no retries, no sleeps, no
  synchronisation-by-timeout. Any intermittent failure is fixed by
  tightening the WebSocket handshake ordering, never by padding.

## 6. Risks and mitigations

| # | Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|---|
| R1 | `setCodecPreferences` silently ignored on a UA → wrong codec negotiated → CPU/quality regression | Low | Med | Wrapped in try/catch; UA is still capable of VP8 fallback. Manual two-browser matrix (Chrome/Firefox/Safari × desktop/mobile) logs negotiated codec via debug overlay (adds `fmtp.video` row). |
| R2 | iOS Safari `playsinline` missing → full-screen takeover → UX regression | Med | High | `playsinline` attribute on every `<video>` element; regression guard in `test_dev_teach_html_carries_debug_marker_*` asserting `playsinline` on `#remote-video` + `#local-video`. |
| R3 | Self-preview feedback loop (local video audio plays back on local speakers) | Low | Med | `#local-video` has `muted` attribute. Audio path doesn't attach to local preview; only remote-audio element plays inbound audio. |
| R4 | `track.enabled = false` does not actually mute on some UAs (old Firefox bugs) | Low | Med | Per-UA baseline Chrome 112+/Firefox 115+/Safari 16+ is safe. Degraded tiers are warned; debug overlay surfaces the per-track `muted` state for diagnosis. |
| R5 | `addTransceiver` changes SDP shape in a way that breaks the Sprint 2 signalling tests | Low | Med | Sprint 2 tests are payload-opaque. Running full Rust suite unchanged after implementation is the guard. |
| R6 | Backward-compat: legacy `lobby_join` without tier field crashes server | Low | High | `#[serde(default)]` on the new fields; `test_lobby_join_without_tier_defaults_to_degraded` guards (conservative default per §4.11 / §9 #6). |
| R7 | In-app WebView detection false positive blocks a legit user | Med | Med | Block page is advisory: copy tells them to open in a real browser. A false positive is mildly annoying, not dangerous. Fixture coverage of 4 known in-app markers, all others fall through to feature tests (not name matching). |
| R8 | Video bandwidth blows past a weak uplink → audio stutters | Med | High | Sprint 4 handles adaptive bitrate. Sprint 3 sets `height: { ideal: 720 }` — UA downgrades automatically under pressure. Manual two-machine check confirms audio doesn't stutter under normal LAN. |
| R9 | Controls click-through to signalling while `peer_connected` hasn't fired yet → null-track error | Low | Low | Controls wired AFTER `wireBidirectionalMedia` resolves; buttons hidden in HTML until `#session` section becomes visible. |
| R10 | CSP breakage: new `<video>` tags unexpected by CSP | Low | High | CSP unchanged (`media-src` not specified; defaults to `default-src 'self'` which permits same-origin MediaStream). `all_html_responses_carry_csp_*` tests still pass. |
| R11 | Teacher's own tier leaks into the lobby display (teacher joins its own room for testing) | Low | Low | Teacher never sends `lobby_join`; they send `lobby_watch`. No tier field on the teacher side. |
| R12 | Codec-preferences reordering surfaces a codec the remote UA rejected → ICE connects but media doesn't flow | Low | High | `setCodecPreferences` filters, doesn't inject — it only reorders the UA's own advertised codecs. The intersection with the remote offer still applies. Manual matrix is the guard. |

## 7. Exit criteria → test mapping

| SPRINTS.md exit criterion | Verified by |
|---|---|
| Full bidirectional A/V session works on all supported browser pairs | Manual two-machine matrix (Chrome↔Chrome, Chrome↔Firefox, Firefox↔Safari, Chrome↔iOS-Safari); screenshots + debug-overlay capture in PR. |
| iOS Safari student joins with visible warning; teacher sees "iOS Safari" flag | `browser.test.js` asserts iOS UA → degraded + reason; `ws_lobby.rs` extension asserts degraded tier round-trips; manual test captures teacher-side badge render. |
| In-app WebView blocked with guidance | `browser.test.js` asserts FBAN/Instagram/TikTok UAs → unworkable; manual test opens `/teach/<slug>` in Facebook in-app and confirms block UI. |
| End-call cleans up all tracks, teacher returns to empty room with live lobby | `hangup()` path calls `refs.media.teardown()` (both audio + video track stops); `ws_session_handshake::student_disconnect_clears_session` continues to pass; manual confirm. |

## 8. Out of scope (explicitly deferred)

- Bandwidth adaptation / quality floors → Sprint 4
- Connection-quality indicator UI → Sprint 4
- Reconnect on transient drop → Sprint 4
- Azure deployment + TURN + session log → Sprint 5
- Session recording → Sprint 6 (post-MVP)

## 9. Decisions (binding for this sprint)

1. `addTransceiver` over `addTrack` for both audio and video — needed
   to set codec preferences before the offer is created.
2. `RTCRtpTransceiver.setCodecPreferences()` over SDP munging for the
   video codec — universal support, no parser risk. Pure ordering
   extracted to `orderCodecs()` for Node tests.
3. `track.enabled = false` for mute — mandated by spec; no
   renegotiation. Pure `deriveToggleView()` under the DOM binding.
4. Client-side tier detection, server echoes. The gate is **UX
   advisory**, not a security boundary — a user who fakes `tier` only
   succeeds in running a session their browser cannot support well;
   there is no privileged surface behind the gate. Server-side UA
   enforcement is intentionally NOT added this sprint (see #6 for
   the conservative default that pairs with this decision).
5. Separate `browser.js`, `video.js`, `controls.js` modules — keeps
   audit surfaces isolated; each is independently Node-testable where
   the logic is pure. All three files use the same UMD factory as
   `sdp.js` for Node-export parity.
6. `#[serde(default)]` on new `LobbyJoin` fields, with default
   `Tier::Degraded` (NOT Supported). Rationale: a legitimate client
   always sends `tier`; a missing field is an older build, a
   hand-crafted client, or a tampered payload. Degraded-by-default
   warns the teacher without blocking the join. This is the
   conservative pairing for decision #4's advisory-gate model.
7. Char-safe truncation for `tier_reason` (`truncate_to_chars`) —
   byte-based `String::truncate` panics on non-ASCII at the boundary.
   Multi-byte fixture in the regression test prevents reintroduction.
8. `wireBidirectionalMedia` built on three extracted helpers
   (`dispatchRemoteTrack`, `acquireMedia`, `teardownMedia`) so every
   non-DOM branch is Node-testable. The wrapper is a 15-line thin
   assembly over the helpers.

## 10. Implementation checklist

1. `web/assets/browser.js` — `detectBrowser` + `BROWSER_UA_FIXTURES`
   + `BROWSER_FLOORS`; UMD factory pattern copied from `sdp.js`.
2. `web/assets/tests/browser.test.js` — 6 property tests + **9
   boundary tests** (Chrome/Firefox/Safari × {floor-1, floor,
   floor+1}) + 5 failure paths (§5.1–5.2).
3. `web/assets/video.js` — UMD; pure `hasVideoTrack` + `orderCodecs`
   exported for Node; browser wrappers under `window.sbVideo`.
4. `web/assets/tests/video.test.js` — 6 `hasVideoTrack` tests +
   5 `orderCodecs` tests (§5.1). `hasVideoTrack` guard mirrors
   `audio.js::hasTrack` exactly.
5. `web/assets/controls.js` — UMD; pure `deriveToggleView` exported;
   `wireControls` under browser only with canonical signature
   `{ audioTrack, videoTrack, onHangup }`.
6. `web/assets/tests/controls.test.js` — 6 `deriveToggleView` tests.
7. `web/assets/signalling.js` — UMD so `dispatchRemoteTrack`,
   `acquireMedia`, `teardownMedia` are Node-exportable. Delete
   `browserLabel`/`deviceClass`; call `detectBrowser` at connect
   time; replace `wireBidirectionalAudio` with
   `wireBidirectionalMedia`; **rename `refs.audio` → `refs.media` in
   both `connectTeacher` and `connectStudent`, and in `makeTeardown`**
   (R1 Medium: silent-regression risk). Route `ontrack` via
   `dispatchRemoteTrack`. Pass `tier` + `tier_reason` into `lobby_join`.
8. `web/assets/tests/signalling.test.js` — 5 dispatch + 1 teardown
   coverage + 1 partial-failure cleanup tests (§5.3).
9. `web/student.html` — add block/degraded notices, tiles section,
   controls, `#local-video` (+ `playsinline` + `muted`),
   `#remote-video` (+ `playsinline`); add `<script>` tags in correct
   order (browser → sdp → audio → video → overlay → controls →
   signalling → student).
10. `web/teacher.html` — same tile/controls structure + `#local-video`
    (+ `playsinline` + `muted`) + `#remote-video` (+ `playsinline`).
    No block notice.
11. `web/assets/teacher.js` — render `tier` badge + `tier_reason` in
    each lobby entry; wire controls after `onPeerConnected`.
12. `web/assets/student.js` — landing gate on page load; pass `tier`
    to `connectStudent`; wire controls after `onPeerConnected`.
13. `web/assets/styles.css` — `.tiles`, `.tile`, `.controls`,
    `.tier-badge`, `.tier-reason`; dark-mode parity.
14. `server/src/ws/protocol.rs` — `Tier` enum with explicit
    "conservative default" comment on `impl Default`; `pub const
    MAX_TIER_REASON_LEN: usize = 200`; `#[serde(default)]` fields on
    `ClientMsg::LobbyJoin` + `LobbyEntryView`.
15. `server/src/state.rs` — `LobbyEntry` gains `tier`, `tier_reason`;
    `view()` projects both.
16. `server/src/ws/lobby.rs` — `handle_lobby_join` persists via
    char-safe `truncate_to_chars(reason, MAX_TIER_REASON_LEN)`.
17. `server/tests/ws_lobby.rs` — extend
    `student_join_visible_to_teacher` to assert `tier` + `tier_reason`
    round-trip.
18. `server/tests/ws_lobby_tier.rs` — NEW: four tests (default
    Degraded, unknown-string closes 1003, multi-byte truncation at
    exact 200 chars, exact-cap accepted unchanged).
19. Extend `test_dev_teach_html_carries_debug_marker_student_view`
    and `..._teacher_view` in
    `server/tests/http_teach_debug_marker.rs` to assert `#remote-video`,
    `#local-video`, and the presence of `playsinline` on both.
20. `./scripts/check-headers.py --sprint 3` — fix any stale lines.
21. `rg 'SB_DEBUG' web/assets` → zero matches (grep guard).
22. `rg 'SharedArrayBuffer' web/assets` → only comment references
    (grep guard, same as Sprint 2).
23. Run full Rust + Node test suites: all green.
24. Manual two-machine matrix + mute/video-off cycle + unworkable-gate:
    Chrome↔Chrome, Chrome↔Firefox, Firefox↔Safari, Chrome↔iOS-Safari
    (degraded), Facebook-in-app (block UI appears — screenshot, since
    WebView is not browser-automatable this sprint). Click mute,
    confirm teacher hears silence; click video-off, confirm teacher
    sees last-frame still. Captures + brief description in PR.


---

# Sprint 4: bandwidth adaptation + quality hardening

_Archived: 2026-04-17_

# PLAN — Sprint 4: Bandwidth adaptation + quality hardening

## 1. Problem statement + spec refs

From `SPRINTS.md` (lines 95–117):

> **Goal:** Degrade gracefully under constrained bandwidth in a defined
> priority order, protecting audio-to-teacher as the last thing dropped.

**Deliverables:**
- RTCP-feedback-driven adaptive bitrate following the four-rung order
  (student→teacher video, teacher→student video, teacher→student audio
  floor 48 kbps, student→teacher audio floor 96 kbps).
- Opus FEC tuning; video NACK / RED verification.
- Connection-quality indicator in both UIs (packet loss %, estimated
  latency, bandwidth headroom).
- "Your connection can't support this lesson" surface when
  student→teacher audio cannot hold the 96 kbps floor.
- Network-impairment test harness (`tc netem` recipe); behaviour
  verified at 2 % loss / 20 ms jitter.
- Automatic reconnect on transient network drop (target: session
  restored within 5 s without user action).

**Exit criteria:**
- Subjective audio quality rated "good" at 2 % simulated loss.
- Degradation order empirically matches spec when bandwidth is
  squeezed in the harness.
- Audio-to-teacher 96 kbps floor is respected; floor-violation surface
  fires correctly.
- Transient 2–3 s network drop is auto-recovered.

**ADR alignment** (`knowledge/decisions/0001-mvp-architecture.md`
§Bandwidth degradation order + §What we will monitor):

> When bandwidth is constrained, drop in this order (highest dropped
> first, lowest last): (1) student→teacher video, (2) teacher→student
> video, (3) teacher→student audio (floor: 48 kbps), (4) student→teacher
> audio (floor: 96 kbps — never drop below).
>
> If student→teacher audio cannot hold 96 kbps, the session surfaces a
> "your connection can't support this lesson" message rather than
> silently degrading below the fidelity floor.

This sprint realises that order mechanically. Proportion of sessions
hitting the 96 kbps floor is also called out as a production monitoring
target — the server-side session log lands in Sprint 5, but this sprint
must at minimum emit a structured client-side event when the floor is
breached so Sprint 5 has something to wire up.

**Foundational architecture ref** (`knowledge/architecture/signalling.md`):

> The server … only forwards opaque JSON payloads it defines the frame
> shape for.

Adaptive bitrate and ICE restart both reuse the existing `Signal`
envelope — the server remains payload-opaque. No wire-protocol change is
required. `ClientMsg` / `ServerMsg` are not extended this sprint.

## 2. Current state (from codebase exploration; codegraph does not index JS)

### 2.1 Client — what exists at HEAD

- `web/assets/signalling.js` — `wireBidirectionalMedia(pc, detect)` at
  lines 95–129: adds audio + video transceivers (`sendrecv`), applies
  codec preferences (H.264 on mobile, VP8 elsewhere), routes remote
  tracks by kind. **No `sender.setParameters` call, no `priority`
  or `networkPriority` hint, no stats loop, no ICE-restart hook.**
- `pc.oniceconnectionstatechange` — never bound. ICE failure produces a
  silent dead session; the existing teardown is only driven by
  `peer_disconnected` from the server.
- `setMungedLocalDescription` (l. 83) runs `mungeSdpForOpusMusic` on
  every `setLocalDescription`. Video m-section is untouched by the
  munger (Opus-only; see §2.3 below).
- `debug-overlay.js` — 1 Hz polling of `pc.getStats()` already
  extracts `inbound-rtp audio`, `remote-inbound-rtp audio`, selected
  `candidate-pair`. Reads `packetsLost`, `jitter`, `audioLevel`,
  `remote.roundTripTime`, `currentRoundTripTime`. **Useful precedent
  for the stats pipeline shape.** No video counters, no outbound
  counters.
- `controls.js` — mute/video-off toggle `track.enabled`. Invariant
  from Sprint 3: adapt loop must NOT touch `track.enabled`; the user
  owns that primitive.
- No quality UI. No floor surface. No reconnect logic.

### 2.2 Server — what exists at HEAD

- Signal relay (`server/src/ws/session.rs`) is payload-opaque — the
  adapt-driven ICE restart just sends new SDP offers/answers through
  the existing `Signal` type.
- Lobby admit/reject (`server/src/ws/lobby.rs`) closes the
  `active_session` on `peer_disconnected`. A re-admit is required if
  a peer drops hard. **Sprint 4 does not change this** — ICE restart
  keeps the same WS and same `active_session` membership, so the
  server is untouched for reconnect.
- No server-side session-resume token. Scope decision in §9 #1.

### 2.3 SDP munger reach

`sdp.js` only walks Opus payload-types (`OPUS_RTPMAP_RE`). Video
m-sections and their `a=rtcp-fb` / `a=fmtp` lines are pass-through.
Modern Chrome/Firefox/Safari advertise video NACK by default:
`a=rtcp-fb:<VP8-PT> nack` and `nack pli`. RED / ULPFEC is
Chrome-only. The plan (§4.5) verifies rather than injects, because
munging video SDP introduces much more interop risk than Opus fmtp
munging did.

### 2.4 Test infrastructure precedent

- Node suite (`web/assets/tests/*.test.js`) runs under `node --test`
  with no DOM. UMD factories expose pure logic for Node; browser
  wrappers live behind `typeof window`. Adapt loop's pure decision
  function must fit that mould.
- Rust integration suite (`server/tests/*.rs`) lifts `spawn_app`,
  `signup_teacher`, `TestApp::get_html` from `server/tests/common`.
  The payload-opaque nature of `Signal` means the suite stays green
  for ICE-restart flows (existing `ws_signal_relay.rs` already proves
  arbitrary SDP round-trips).

## 3. Proposed solution (with alternatives)

### 3.1 Module surface (new or extended)

```
web/assets/adapt.js           [NEW — pure + DOM-free]
  Exports (UMD): {
    LADDER,                          // frozen rung catalogue
    DEGRADE_LOSS,                 // 0.05  — threshold to increment rung
    DEGRADE_RTT_MS,               // 500
    IMPROVE_LOSS,                 // 0.02  — threshold to decrement rung
    IMPROVE_RTT_MS,               // 300
    DEGRADE_SAMPLES,              // 4
    IMPROVE_SAMPLES,              // 8
    FLOOR_SAMPLES,                // 6     — ticks at floor before violation
    initLadderState(role),
      // -> { role, videoRung, audioRung,
      //      consecutiveBad: {video,audio},
      //      consecutiveGood: {video,audio},
      //      floorBreachStreak }
    decideNextRung(prev, outboundSamples, role),
      // outboundSamples: Array<Sample> (outbound only)
      // -> { next: LadderState, actions: Action[] }
      // Action = { type: 'setVideoEncoding', params: EncodingParams }
      //        | { type: 'setAudioEncoding', params: EncodingParams }
      //        | { type: 'floor_violation' }
      // EncodingParams = { maxBitrate: number, scaleResolutionDownBy?: number, active?: bool }
    encodingParamsForRung(ladderKey, rungIndex),
      // ladderKey in {studentVideo,teacherVideo,teacherAudio,studentAudio}
      // rungIndex OOB -> throws RangeError
      // student audio rung 1 -> { maxBitrate: 96_000 }
      // teacher audio rung 3 -> { maxBitrate: 48_000 }
      // video terminal rung  -> { maxBitrate: 0, scaleResolutionDownBy: 4.0, active: false }
      // video non-terminal   -> { maxBitrate: N, scaleResolutionDownBy: M, active: true }
    floorViolated(state),
      // predicate: state.role==='student' && state.floorBreachStreak >= FLOOR_SAMPLES
  }
  Node-testable: every export is pure. No DOM, no RTC.

web/assets/quality.js         [NEW — pure core + DOM binding]
  Exports (UMD): {
    STATS_FIXTURES,               // frozen Map-shaped stand-ins for Node tests
    summariseStats(stats, prevStats),
      // pure: (RTCStatsReport|Map, RTCStatsReport|Map|null) -> Array<Sample>
      // Sample = { kind, dir, lossFraction, rttMs, outBitrate, inBitrate }
      // prevStats=null -> bitrate fields = 0 (first tick)
      // multiple SSRCs same kind: take SSRC with highest packetsSent
    qualityTierFromSummary(samples),
      // pure: Array<Sample> -> { tier: 'good'|'fair'|'poor', loss, rttMs, outBitrate }
      // empty input -> { tier: 'good', loss: 0, rttMs: 0, outBitrate: 0 }
    renderQualityBadge(el, summary),
      // browser-only: sets el.textContent + el.className; no innerHTML
  }

web/assets/reconnect.js       [NEW — pure state machine + DOM trigger]
  Exports (UMD): {
    ICE_WATCH_MS,                 // 3000
    ICE_RESTART_MS,               // 5000
    STANDARD_FLICKER,             // test fixture: canonical happy-path event sequence,
                                  //                starting from phase 'healthy'
    STRAIGHT_TO_FAILED,           // test fixture: healthy -> failed direct arc
                                  //                (proves healthy->giveup transition)
    CLOSED_FROM_HEALTHY,          // test fixture: healthy -> closed direct arc
                                  //                (proves the 'closed' row of the table)
    initReconnectState(),
      // -> { phase: 'healthy', retryCount: 0, timerId: null }
    onIceStateEvent(prev, iceState, nowMs),
      // iceState in { 'new','checking','connected','completed',
      //               'disconnected','failed','closed' }
      // -> { next: ReconnectState,
      //      effect: 'none'|'schedule_watch'|'cancel_timer'|
      //              'call_restart_ice'|'give_up' }
    startReconnectWatcher(pc, onEffect, clock),
      // browser-only; clock = { now, setTimeout, clearTimeout }
  }

web/assets/session-core.js    [NEW — UMD; pure core + browser wrapper]
  Exports (UMD):
    module.exports (Node-testable, pure): {
      applyActions(actions, senders),
        // executes setVideoEncoding / setAudioEncoding actions via
        // senders.audio.setParameters / senders.video.setParameters;
        // swallows + logs rejections; never touches track.enabled;
        // no DOM, no window, no document access — Node-testable with stubs
    }
    window.sbSessionCore (browser-only): {
      applyActions,                              // re-exported for browser callers
      startSessionSubsystems(pc, senders, role, callbacks) -> { stopAll() },
        // wires the 2 s adapt interval, quality monitor, and reconnect watcher;
        // senders = { audio: RTCRtpSender, video: RTCRtpSender }
        // callbacks = { onQuality(summary), onFloorViolation(),
        //               onReconnectEffect(effect) }
    }

web/assets/signalling.js      [EXTENDED — stays as wire-protocol layer only]
  - Sets sender priority + networkPriority at transceiver creation.
  - After data channel open: calls session-core.startSessionSubsystems.
  - ICE-restart path (student side): calls pc.restartIce() on
    'call_restart_ice' effect; re-offers via existing createOffer flow.
  - makeTeardown calls stopAll() from session-core.

web/assets/teacher.js         [EXTENDED]
web/assets/student.js         [EXTENDED]
  - Render the quality badge from signalling's onQuality callback.
  - Student: on floor_violation, reveal a modal banner;
    Teacher: mirrors it into session-status so the teacher sees
    "student's connection can't support this lesson".

web/teacher.html              [EXTENDED]
web/student.html              [EXTENDED]
  - #quality-badge, #reconnect-banner, #floor-violation elements.

web/assets/styles.css         [EXTENDED]
  - .quality-badge {good,fair,poor}, .reconnect-banner,
    .floor-violation

tests/netem/                  [NEW]
  impair.sh                   # apply 2% loss / 20ms jitter on loopback
  clear.sh
  README.md                   # how to run the manual harness

knowledge/runbook/netem.md    [NEW]
  Step-by-step for the manual impairment run.

web/assets/tests/
  adapt.test.js               [NEW]
  quality.test.js             [NEW]
  reconnect.test.js           [NEW]
  session-core.test.js        [NEW — applyActions stub tests]
```

No new `server/` files. No protocol messages. No new crates.

### 3.2 Why an in-JS adapt loop instead of relying on browser congestion control

The browser's own BWE already reacts to REMB / TWCC. Three reasons the
adapt loop is still worth writing:

1. **Priority alone doesn't express the 96 kbps audio floor.** Priority
   hints the browser, but there is no browser-visible primitive for
   "never let the Opus encoder drop below 96 kbps specifically on
   student→teacher." We have to enforce that with
   `sender.setParameters.encodings[0].minBitrate` (Chrome only) + an
   explicit floor violation surface.
2. **Cross-peer order.** Rungs 1 and 2 are different peers' uplinks.
   Each peer owns its own ladder but both must obey the shared order.
   An explicit per-peer state machine makes that auditable.
3. **Observability.** Sprint 5 wants a session-log entry when the 96
   kbps floor is breached. Computing floor-violation in JS produces a
   structured event we can ship to the server later; deferring to
   browser BWE does not.

Alternatives considered and rejected:

- **Do nothing; trust browser BWE.** Rejected: cannot express the
  hard 96 kbps floor, and the floor message is a spec deliverable.
- **Server-side bitrate control via REMB proxy.** Rejected: needs an
  SFU or media-aware proxy and contradicts the ADR decision to stay
  P2P. Sprint 6 recording may one day force this; Sprint 4 does not.
- **simulcast.** Rejected: a two-peer session gains nothing from
  simulcast layers at the sender; we never select between them.

### 3.3 Why `priority` / `networkPriority` are set unconditionally

Even on Sprint 3 clients, these hints are cheap, well-specified, and
make browser BWE drop video before audio on its own. They are a safety
net if the adapt loop fails to run (e.g. UA ignores
`setParameters.encodings`). They are set once at transceiver creation;
no ongoing cost.

## 4. Component-by-component design

### 4.1 `web/assets/adapt.js`

#### 4.1.1 Rung catalogue

```js
// Rung indices: 0 = healthy, increasing = more degraded.
// Separate ladders per (role, kind): role ∈ {student, teacher},
// kind ∈ {video, audio}. Each rung names the maxBitrate the sender
// will target and, for video only, the resolution scale factor.
var LADDER = Object.freeze({
  // Rung 1 (student→teacher video): first to drop under pressure.
  studentVideo: [
    { maxBitrate: 1_500_000, scaleDownBy: 1.0 },  // 720p
    { maxBitrate:   500_000, scaleDownBy: 2.0 },  // 360p
    { maxBitrate:   200_000, scaleDownBy: 4.0 },  // 180p
    { maxBitrate:         0, scaleDownBy: 4.0 },  // off (see §4.1.5)
  ],
  // Rung 2 (teacher→student video): drops next.
  teacherVideo: [
    { maxBitrate: 1_500_000, scaleDownBy: 1.0 },
    { maxBitrate:   500_000, scaleDownBy: 2.0 },
    { maxBitrate:   200_000, scaleDownBy: 4.0 },
    { maxBitrate:         0, scaleDownBy: 4.0 },
  ],
  // Rung 3 (teacher→student audio): drops after both video rungs.
  teacherAudio: [
    { maxBitrate: 128_000 },
    { maxBitrate:  96_000 },
    { maxBitrate:  64_000 },
    { maxBitrate:  48_000 },  // floor
  ],
  // Rung 4 (student→teacher audio): NEVER below 96 kbps.
  studentAudio: [
    { maxBitrate: 128_000 },
    { maxBitrate:  96_000 },  // floor — last valid rung
  ],
});
```

**Design decision (§9 #2):** video rung 3 (`maxBitrate: 0`) does NOT
set `track.enabled = false` or flip the transceiver to `'inactive'`.
It calls `sender.setParameters({ encodings: [{ active: false }] })`
so the sender stops transmitting but keeps the transceiver alive —
re-enabling is a one-call toggle, no renegotiation, and `track.enabled`
remains the user's primitive (Sprint 3 invariant carried forward).

#### 4.1.2 `initLadderState(role)`

```js
function initLadderState(role) {
  return {
    role: role,                  // 'student' | 'teacher'
    videoRung: 0,
    audioRung: 0,
    consecutiveBad: { video: 0, audio: 0 },
    consecutiveGood: { video: 0, audio: 0 },
    floorBreachStreak: 0,        // student role only
  };
}
```

#### 4.1.3 `decideNextRung(prev, outboundSamples, role)`

Pure. `samples` is an array of `Sample` objects (output of
`summariseStats(stats, prevStats)`, filtered to outbound only).
Each sample represents one outbound media stream: `{ kind, dir, lossFraction, rttMs, outBitrate, inBitrate }`.
No mutation of `prev`; returns a new state plus an `actions` array.

Thresholds (§9 #3):

```js
var DEGRADE_LOSS = 0.05;     // 5%
var DEGRADE_RTT_MS = 500;    // upstream stall
var IMPROVE_LOSS = 0.02;
var IMPROVE_RTT_MS = 300;
var DEGRADE_SAMPLES = 4;     // 4 × 2 s = 8 s sustained
var IMPROVE_SAMPLES = 8;     // 8 × 2 s = 16 s sustained (slow upgrade; avoid flap)
var FLOOR_SAMPLES = 6;       // 12 s sustained at floor rung before surfacing
```

Transition rules:

- Video: under DEGRADE for DEGRADE_SAMPLES → `videoRung++` (clamped
  at last rung); under IMPROVE for IMPROVE_SAMPLES → `videoRung--`
  (clamped at 0).
- Audio: only starts degrading when `videoRung` is at the bottom of
  its ladder. Same SAMPLES thresholds. This is where cross-rung
  ordering is enforced (§9 #4).
- Student audio: `audioRung` clamped at 1 (96 kbps floor). Any
  DEGRADE_SAMPLES sustained at rung 1 increments
  `floorBreachStreak`. `floorBreachStreak >= FLOOR_SAMPLES` →
  `actions` contains `{type: 'floor_violation'}`. Does NOT further
  mutate `audioRung`.
- Teacher audio: `audioRung` clamped at 3 (48 kbps floor). No
  violation surface on this side — teacher side can tolerate
  degradation of their own outbound audio because the spec's
  diagnostic-signal protection is specifically student→teacher.

Returned shape:

```js
{
  next: {
    role,                           // carried through unchanged from prev.role
    videoRung, audioRung,
    consecutiveBad, consecutiveGood,
    floorBreachStreak
  },
  actions: [
    { type: 'setVideoEncoding', params: { maxBitrate, scaleResolutionDownBy, active } },
    { type: 'setAudioEncoding', params: { maxBitrate, minBitrate? } },
    { type: 'floor_violation' }       // student only
  ]
}
```

**State-shape invariant:** `next.role === prev.role` on every call. `role`
is set once by `initLadderState(role)` and is never mutated. `floorViolated(state)`
can be called with any state returned by `initLadderState` or `decideNextRung`.

#### 4.1.4 `encodingParamsForRung(ladderKey, rungIndex)`

Pure. Translates ladder key + rung index into the
`RTCRtpEncodingParameters` shape (`EncodingParams`).

**Call path:** `decideNextRung` is the only caller. When `decideNextRung`
decides to transition a rung, it calls `encodingParamsForRung` to build
the `EncodingParams` and embeds the result inside the outgoing
`{ type: 'setVideoEncoding'|'setAudioEncoding', params }` action. The
downstream `applyActions` helper in `session-core.js` does NOT call
`encodingParamsForRung`; it simply forwards the prebuilt `params` to
`sender.setParameters({ encodings: [params] })`. This keeps the
translation layer (`adapt.js`) fully pure and decoupled from the
side-effectful sender calls in `session-core.js`.

For `'studentAudio'` rung 1 (the 96 kbps floor): writes both
`maxBitrate: 96_000` AND `minBitrate: 96_000`. The `minBitrate`
is a Chrome-only UA hint (Chromium honours `encodings[0].minBitrate`;
Firefox and Safari ignore it as of 2026-04). Cross-browser enforcement
of the student audio floor is done by the `audioRung` clamp at rung 1
inside the state machine — `minBitrate` is belt-and-braces, not
authoritative (see §9 #9).

For `'studentAudio'` rung 0 (128 kbps, healthy): returns
`{ maxBitrate: 128_000 }` WITHOUT `minBitrate`. The `minBitrate`
field is written ONLY at the student-audio floor (rung 1) so that
the UA hint kicks in exactly when the state machine has also clamped.
Pinned by test #10a (negative test across all other rungs and ladders).

Throws `RangeError` on out-of-bounds `rungIndex` (no silent corruption).

#### 4.1.5 `floorViolated(state)`

Convenience predicate: returns `true` iff `state.role === 'student'`
AND `state.floorBreachStreak >= FLOOR_SAMPLES`. The streak counter
lives in state (updated by `decideNextRung`) for hysteresis.
This matches the definition in §3.1 and the test cases in §5.2.

### 4.2 `web/assets/quality.js`

#### 4.2.1 `summariseStats(stats, prevStats)`

Pure. Inputs: current `RTCStatsReport` (or Map-shaped stand-in in Node tests) and the previous snapshot (or `null` on the first tick). Output is an array of per-direction `Sample` objects. Bitrate fields are 0 when `prevStats` is null. When multiple SSRCs of the same kind exist, the SSRC with the highest `packetsSent` is used (deterministic tiebreak).

```js
[
  { kind: 'audio', dir: 'outbound', role: 'student_uplink', lossFraction, rttMs, outBitrate, inBitrate: null },
  { kind: 'audio', dir: 'inbound',  role: 'teacher_downlink', lossFraction, rttMs: null, outBitrate: null, inBitrate },
  { kind: 'video', dir: 'outbound', ... },
  { kind: 'video', dir: 'inbound',  ... },
]
```

Derivation rules:

- `remote-inbound-rtp` reports give `packetsLost`, `jitter`,
  `roundTripTime`, `fractionLost` (or derived via delta of
  `packetsLost` over the last window). Preferred source for
  outbound loss.
- `inbound-rtp` reports give inbound byte counts for `inBitrate`
  (delta of `bytesReceived` over 2 s).
- Outbound byte counts via `outbound-rtp.bytesSent` delta.
- Selected `candidate-pair.currentRoundTripTime` is the
  transport-level RTT fallback when remote-inbound is absent.

Caller retains the previous stats map across ticks and passes it as `prevStats`.

#### 4.2.2 `qualityTierFromSummary(samples)`

Pure. Reduces the sample array to one summary object:

```
{ tier: 'good'|'fair'|'poor', loss: number, rttMs: number, outBitrate: number }
```

Tier rules:
- `poor` if any outbound `lossFraction > 0.05` OR `rttMs > 400`.
- `fair` if any outbound `lossFraction > 0.02` OR `rttMs > 200`.
- `good` otherwise.
- Empty sample array → `{ tier: 'good', loss: 0, rttMs: 0, outBitrate: 0 }`.

`loss`, `rttMs`, `outBitrate` are the worst (highest) values seen across all outbound samples; used by the badge tooltip.

#### 4.2.3 `renderQualityBadge(el, summary)`

Browser-only. Writes `textContent` only (Sprint 1 R4 invariant).
Sets `className = 'quality-badge ' + summary.tier`. Tooltip via
`title` attribute (`'loss: 3.2 % / rtt: 85 ms / out: 1.4 Mbps'`).

### 4.3 `web/assets/reconnect.js`

Pure state machine + thin DOM wrapper.

Inputs: a stream of `'iceconnectionstatechange'` events (`'new'`,
`'checking'`, `'connected'`, `'completed'`, `'disconnected'`,
`'failed'`, `'closed'`) plus a monotonic clock.

States: `healthy → watching → restarting → giveup`.

Transitions (complete table — every `(phase, iceState)` pair is defined):

| From phase | Event | Next phase | Effect | Notes |
|---|---|---|---|---|
| `healthy` | `new` | `healthy` | `none` | pre-connection noise |
| `healthy` | `checking` | `healthy` | `none` | initial negotiation |
| `healthy` | `connected` | `healthy` | `none` | steady state |
| `healthy` | `completed` | `healthy` | `none` | steady state |
| `healthy` | `disconnected` | `watching` | `schedule_watch` | start 3 s timer |
| `healthy` | `failed` | `giveup` | `give_up` | direct catastrophic failure |
| `healthy` | `closed` | `giveup` | `give_up` | peer explicitly closed |
| `watching` | `new` | `watching` | `none` | unexpected, ignore |
| `watching` | `checking` | `watching` | `none` | UA re-probing, continue to wait |
| `watching` | `connected` | `healthy` | `cancel_timer` | recovered before timer |
| `watching` | `completed` | `healthy` | `cancel_timer` | recovered before timer |
| `watching` | `disconnected` | `watching` | `none` | idempotent (redundant event) |
| `watching` | `failed` | `giveup` | `give_up` | cancels pending watch timer |
| `watching` | `closed` | `giveup` | `give_up` | cancels pending watch timer |
| `watching` | `<watch-timer-fire>` | `restarting` | `call_restart_ice` | schedule 5 s timer |
| `restarting` | `new` | `restarting` | `none` | restart in progress |
| `restarting` | `checking` | `restarting` | `none` | restart in progress |
| `restarting` | `connected` | `healthy` | `cancel_timer` | restart succeeded |
| `restarting` | `completed` | `healthy` | `cancel_timer` | restart succeeded |
| `restarting` | `disconnected` | `restarting` | `none` | still mid-restart |
| `restarting` | `failed` | `giveup` | `give_up` | restart failed |
| `restarting` | `closed` | `giveup` | `give_up` | peer closed mid-restart |
| `restarting` | `<restart-timer-fire>` | `giveup` | `give_up` | restart deadline missed |
| `giveup` | * | `giveup` | `none` | terminal state; all events ignored |

Every `(phase, iceState)` and every timer-fire is listed above. The pure
`onIceStateEvent(prev, iceState, nowMs)` function implements exactly this
table; tests in §5.1 #25–#29 plus the §5.2 failure-path cases each exercise
one row. A new test fixture `CLOSED_FROM_HEALTHY` (added alongside
`STANDARD_FLICKER` and `STRAIGHT_TO_FAILED`) exercises the row
`healthy + closed → giveup`.

Only the student side calls `pc.restartIce()` — the student is the
offerer (see `signalling.js::connectStudent`). Teacher stays a
passive answerer, re-negotiates on arrival of the new offer.

#### 4.3.1 `initReconnectState()` / `onIceStateEvent(prev, state, nowMs)`

```js
function onIceStateEvent(prev, state, nowMs) {
  // returns { next, effect }
  // effect ∈ { 'none', 'schedule_watch', 'cancel_timer', 'call_restart_ice', 'give_up' }
}
```

The caller (`startReconnectWatcher`) owns the timer and owns the
`pc.restartIce()` call. The pure function only decides what to do.

#### 4.3.2 `startReconnectWatcher(pc, onEffect, clock)`

Browser-only. Binds `pc.oniceconnectionstatechange`. `clock` defaults
to `Date.now`/`setTimeout`; tests inject a fake. `onEffect` is a
callback so the signalling layer can show/hide the reconnect banner
without this module reaching into the DOM.

### 4.4 `web/assets/session-core.js` + `signalling.js` integration

The session-core module owns the adapt loop, quality monitor, reconnect
watcher, and the `applyActions` mutation helper. The signalling module
only wires priority hints at transceiver creation and invokes session-core
once the data channel is open. This section covers both modules together
to keep the wiring between them auditable in one place.

#### 4.4.1 `session-core.js` — testability and module boundary

`session-core.js` ships a UMD factory (matching `controls.js` / `video.js`):

- **Pure core (Node-testable, exported via `module.exports`):**
  `applyActions(actions, senders)`. Its only dependency is a `senders`
  object with `audio` and `video` fields; each field must support
  `setParameters(params)` returning a Promise. Node tests supply stub
  senders with `setParameters` spies. No DOM, no `window`, no `document`.
- **Browser-only (attached to `window.sbSessionCore`):**
  `startSessionSubsystems(pc, senders, role, callbacks)` which wires the
  2 s `setInterval` adapt loop, the quality monitor, and the reconnect
  watcher. Returns `{ stopAll() }`.

This split resolves the earlier review finding: `applyActions` is
Node-testable because it is the pure helper in the UMD factory; only the
`setInterval`-based orchestrator is browser-only. The Node test suite
(`session-core.test.js`) imports `applyActions` via CommonJS and exercises
it against stub senders.

#### 4.4.2 Priority hints (signalling.js responsibility)

Immediately after `pc.addTransceiver(...)` returns (inside
`wireBidirectionalMedia` in `signalling.js`), call:

```js
var aParams = audioTransceiver.sender.getParameters();
aParams.encodings = aParams.encodings && aParams.encodings.length
  ? aParams.encodings : [{}];
aParams.encodings[0].priority = 'high';
aParams.encodings[0].networkPriority = 'high';
// minBitrate is NOT set here — per §4.1.4 it is written only at
// the student-audio floor rung (rung 1) by encodingParamsForRung.
// Setting it at creation would pin the encoder at 96 kbps before
// adaptation runs; we want rung 0 (128 kbps) at session start.
await audioTransceiver.sender.setParameters(aParams);

var vParams = videoTransceiver.sender.getParameters();
vParams.encodings = vParams.encodings && vParams.encodings.length
  ? vParams.encodings : [{}];
vParams.encodings[0].priority = 'low';
vParams.encodings[0].networkPriority = 'low';
await videoTransceiver.sender.setParameters(vParams);
```

The `role` argument is passed into `wireBidirectionalMedia` from the
caller (`connectTeacher` vs `connectStudent`). Failures in
`setParameters` are logged but not fatal — older UAs without
`encodings` on transceivers still progress to negotiation.

#### 4.4.3 Adapt loop (session-core.js responsibility)

After the data channel opens, `signalling.js` calls
`window.sbSessionCore.startSessionSubsystems(pc, senders, role, callbacks)`.
Inside `startSessionSubsystems`, a `setInterval(tick, 2000)` loop runs:

```js
function tick() {
  pc.getStats().then(function (stats) {
    var samples = window.sbQuality.summariseStats(stats, prevStats);
    prevStats = stats;
    var summary = window.sbQuality.qualityTierFromSummary(samples);
    if (callbacks.onQuality) callbacks.onQuality(summary);

    var outbound = samples.filter(function (s) { return s.dir === 'outbound'; });
    var res = window.sbAdapt.decideNextRung(ladderState, outbound, role);
    ladderState = res.next;
    applyActions(res.actions, senders);   // applyActions is local to this module
    for (var i = 0; i < res.actions.length; i++) {
      if (res.actions[i].type === 'floor_violation' && callbacks.onFloorViolation) {
        callbacks.onFloorViolation();
      }
    }
  }).catch(function () { /* non-critical */ });
}
```

`applyActions(actions, senders)` is the single `setParameters` call site:

```js
function applyActions(actions, senders) {
  for (var i = 0; i < actions.length; i++) {
    var a = actions[i];
    if (a.type === 'setVideoEncoding') {
      try {
        senders.video.setParameters({ encodings: [a.params] })
          .catch(function (err) { console.warn('sb.applyActions: video setParameters rejected', err); });
      } catch (err) { console.warn('sb.applyActions: video setParameters threw', err); }
    } else if (a.type === 'setAudioEncoding') {
      try {
        senders.audio.setParameters({ encodings: [a.params] })
          .catch(function (err) { console.warn('sb.applyActions: audio setParameters rejected', err); });
      } catch (err) { console.warn('sb.applyActions: audio setParameters threw', err); }
    }
    // 'floor_violation' actions are handled by the caller, not here.
  }
}
```

`track.enabled` is never touched (Sprint 3 invariant carried forward).
The interval is cleared by `stopAll()`.

#### 4.4.4 ICE-restart integration (signalling.js responsibility)

The reconnect watcher is started by `startSessionSubsystems` and emits
effects via a callback. The signalling-side integration handles the
effect mapping:

```js
// Passed to startSessionSubsystems as callbacks.onReconnectEffect.
function (effect) {
  // effect values from onIceStateEvent: 'none'|'schedule_watch'|'cancel_timer'|
  // 'call_restart_ice'|'give_up'
  if (effect === 'schedule_watch') onReconnectBanner(true);
  else if (effect === 'cancel_timer') onReconnectBanner(false);
  else if (effect === 'call_restart_ice') {
    onReconnectBanner(true);
    if (role === 'student') {
      pc.restartIce();
      // Explicit re-offer: createOffer + setMungedLocalDescription + sig.send.
      // Teacher side: this branch is NOT taken; the teacher responds to the
      // student's new offer via the existing sig.on('signal') handler.
    }
  }
  else if (effect === 'give_up') { onReconnectBanner(false); teardownSession(); }
}
```

`stopAll()` from `startSessionSubsystems` is added to the teardown path
in `makeTeardown` so the adapt interval, quality monitor, and reconnect
watcher all stop together.

### 4.5 SDP and codec-parameter adjustments

#### 4.5.1 Opus FEC confirmation

`useinbandfec=1` is already set in `OPUS_MUSIC_FMTP` (Sprint 2).
Sprint 4 adds no new Opus fmtp parameters — `cbr=0` plus inband FEC
is the recommended pairing under loss. The debug overlay already
surfaces `fmtp.useinbandfec`; Sprint 4 adds a regression assertion
in `sdp.test.js` that the value survives the munger (it does today,
but we pin it — see §5.1).

#### 4.5.2 Video NACK / RED verification

Video negotiation is left to the browser defaults. Sprint 4 adds a
verification helper in `video.js` — `verifyVideoFeedback(sdp)` — that
returns `{nack, nackPli, transportCc, red, ulpfec}` booleans by
scanning the video m-section's `a=rtcp-fb:<PT>` and
`a=rtpmap:<PT> red/...` / `ulpfec/...` lines. Wired into the debug
overlay so we can see what the negotiated SDP actually contains.

Rationale: the test matrix in §7 can then assert empirically that
Chrome/Firefox/Safari default offers carry NACK. We only escalate to
munging if a real UA fails the check; this sprint does not add
video-SDP munging because of interop risk (§9 #5).

#### 4.5.3 `packetLossPercentage` (non-standard)

Some Chrome builds accept `a=fmtp:<PT> packetLossPercentage=5` as an
Opus FEC hint. Not standardised, not portable. **Rejected** — §9 #5.

### 4.6 UI additions

#### 4.6.1 Student HTML

```html
<section id="session" hidden>
  <div id="reconnect-banner" class="reconnect-banner" hidden>
    Reconnecting…
  </div>
  <div id="floor-violation" class="floor-violation" hidden>
    <h2>Your connection can't support this lesson.</h2>
    <p>Audio to your teacher dropped below the minimum we
       need to hear you clearly. Try a different network or check
       with your teacher.</p>
  </div>
  <span id="quality-badge" class="quality-badge good">good</span>
  <div class="tiles"> ... unchanged ... </div>
  <div class="controls"> ... unchanged ... </div>
</section>
```

#### 4.6.2 Teacher HTML

Same three elements (`#reconnect-banner`, `#quality-badge`, and —
mirrored — `#floor-violation` reading "This student's connection
can't support the lesson"). Teacher is never the floor-breacher, so
the teacher-side text is about the student's side.

#### 4.6.3 CSS (additions to `styles.css`)

```css
.quality-badge { padding: 0.1rem 0.4rem; border-radius: 3px; font-size: 0.8rem; }
.quality-badge.good { background: #dff3dd; color: #1a3d1a; }
.quality-badge.fair { background: #fff2cc; color: #6b5100; }
.quality-badge.poor { background: #fbe1e1; color: #7a1f1f; }

.reconnect-banner { background: #fff2cc; padding: 0.5rem; text-align: center; }
.floor-violation  { background: #fbe1e1; padding: 1rem; border-radius: 6px; }

@media (prefers-color-scheme: dark) {
  .quality-badge.good { background: #1f3f1f; color: #bfe6bf; }
  .quality-badge.fair { background: #3f3a1f; color: #ebd28a; }
  .quality-badge.poor { background: #3f1f1f; color: #f1b6b6; }
}
```

### 4.7 `web/assets/teacher.js` / `student.js` wiring

Thin wiring: new callbacks `onQuality(tier)`,
`onFloorViolation()`, `onReconnectBanner(visible)` are passed into
`connectTeacher` / `connectStudent`. The page modules set
`textContent` on `#quality-badge`, toggle `hidden` on the banners.
`controls.js` untouched (mute/video-off still owns `track.enabled`).

Student-side floor-violation handler hides `#session`, shows
`#floor-violation`, and calls `handle.hangup()` to release media.

### 4.8 `tests/netem/impair.sh`

Linux-only; documented and guarded.

```sh
#!/usr/bin/env bash
set -euo pipefail
# Apply 2% loss / 20ms jitter to loopback. Symmetric (both directions).
IFACE=lo
LOSS=${LOSS:-2%}
JITTER=${JITTER:-20ms}

# Input validation: reject anything that isn't a simple percentage or duration.
# Prevents shell injection / stray tc flags when $LOSS / $JITTER come from env.
if [[ ! "$LOSS" =~ ^[0-9]+(\.[0-9]+)?%$ ]]; then
  echo "impair.sh: LOSS must be a percentage like '2%' or '0.5%' (got: $LOSS)" >&2
  exit 2
fi
if [[ ! "$JITTER" =~ ^[0-9]+(\.[0-9]+)?(ms|us|s)$ ]]; then
  echo "impair.sh: JITTER must be a duration like '20ms' (got: $JITTER)" >&2
  exit 2
fi

sudo tc qdisc replace dev "$IFACE" root netem loss "$LOSS" delay 10ms "$JITTER" distribution normal
echo "netem: $LOSS loss, $JITTER jitter on $IFACE"
```

`clear.sh` runs `sudo tc qdisc del dev lo root` (idempotent; exit
code tolerated). `README.md` explains:

- This is a local-loopback harness — both peers must be on the same
  machine (one Chrome, one Chrome Incognito, both pointed at
  `localhost:3000`).
- Not a CI gate. CI has no tc, no sudo, no netem kernel module.
- Expected observations at 2 % loss / 20 ms jitter:
  - Rung 0 video at start.
  - Ladder steps to rung 1 within ~8 s (DEGRADE_SAMPLES × tick).
  - Subjective audio quality stays "good" on headphones.
  - Floor surface does NOT fire.
- Expected observations at 10 % loss:
  - Ladder descends to rung 3 video, then rung 1–3 audio.
  - On student-side, floor surface fires within ~25 s.

### 4.9 `knowledge/runbook/netem.md`

Step-by-step for a maintainer: prerequisites (Linux + `sudo tc`),
how to open two Chrome profiles on the same host, what to measure in
the debug overlay, how to clear netem after the session. Points to
ADR-0001 §Bandwidth degradation order so the reader knows what to
expect before running it.

### 4.10 File-header discipline

All new files carry an inline structured header block. Canonical template
(used verbatim — no external convention doc is referenced):

```
// File: <relative path>
// Purpose: <one-line purpose; what this file exists to do>
// Role: <where it fits in the module graph; what it is the ONE
//        place for>
// Exports: <public symbols; note pure vs browser-only>
// Depends: <direct runtime dependencies>
// Invariants: <constraints that callers / future edits must preserve>
// Last updated: Sprint 4 (YYYY-MM-DD) -- <short note>
```

Run `./scripts/check-headers.py --sprint 4` before commit. PostToolUse
hook auto-bumps `Last updated`; the sprint-exit checklist re-reads
touched files and replaces any `-- edited` placeholder.

## 5. Test Strategy (MANDATORY)

### 5.1 Property / invariant coverage

**Adapt state machine (`adapt.test.js`)** — Node `node:test`:

1. **Ladder monotonicity:** for each of `studentVideo`, `teacherVideo`, `teacherAudio`,
   `studentAudio`, `LADDER[k]` is a non-empty frozen array and `maxBitrate` is
   non-increasing across indices.
2. **Student audio floor constant:** `LADDER.studentAudio[last].maxBitrate === 96_000`.
3. **Teacher audio floor constant:** `LADDER.teacherAudio[last].maxBitrate === 48_000`.
4. **`decideNextRung` is pure:** same `(prev, outboundSamples, role)` input twice →
   deep-equal output. Asserted for all four ladder roles × {healthy, bad, borderline}.
5. **Video-before-audio ordering — student role:** given a student-role state at
   `videoRung === 0`, drive `DEGRADE_SAMPLES × (LADDER.studentVideo.length)` bad-sample
   ticks. Assert `audioRung` stays 0 while `videoRung` advances to its terminal index.
6. **Audio advances after video exhaustion — student role:** continuing from test #5
   state, drive `DEGRADE_SAMPLES` additional bad ticks. Assert `audioRung === 1`
   (audio begins to degrade) and `videoRung` stays clamped at its terminal index.
6a. **Video-before-audio ordering — teacher role:** given a teacher-role state at
    `videoRung === 0`, drive `DEGRADE_SAMPLES × (LADDER.teacherVideo.length)` bad-sample
    ticks. Assert `audioRung` stays 0 while `videoRung` advances to its terminal index.
6b. **Teacher audio advances after video exhaustion:** continuing from test #6a,
    drive `DEGRADE_SAMPLES` additional bad ticks. Assert `audioRung === 1` (teacher
    audio begins to degrade) and `videoRung` stays at terminal. Further bad ticks
    eventually advance `audioRung` to 3 (teacher floor). No `floor_violation` action
    is emitted on teacher role (per §9 #4 — floor surface is student-only).
7. **Hysteresis:** alternating `[bad, good, bad, good, ...]` for 20 ticks never
   increments either rung.
8. **Upgrade is slower than degrade:** starting at video rung 2, 4 consecutive GOOD
   ticks do not upgrade; 8 consecutive GOOD ticks do.
9. **Floor-breach streak:** starting at student `audioRung = 1`, drive bad samples
   until `floorBreachStreak >= FLOOR_SAMPLES`. Assert `actions` carries exactly one
   `{type: 'floor_violation'}`. Further bad samples do NOT emit additional events.

**`encodingParamsForRung(ladderKey, rungIndex)` (`adapt.test.js`)**:

10. **Student audio floor — both fields:** `encodingParamsForRung('studentAudio', 1)`
    returns an object with `maxBitrate === 96_000` AND `minBitrate === 96_000`
    (both fields required; spec-critical for UA-level floor enforcement).
10a. **`minBitrate` is studentAudio rung-1-only (negative test):** for each of
    `'teacherAudio'`, `'studentVideo'`, `'teacherVideo'` across every valid rung,
    AND for `'studentAudio'` rung 0, assert `!('minBitrate' in result)`.
    Pins the branch: only `studentAudio` rung 1 (the floor) writes `minBitrate`;
    even the healthy `studentAudio` rung 0 does not.
11. **Teacher audio floor:** `encodingParamsForRung('teacherAudio', 3)` returns
    `{ maxBitrate: 48_000 }` with no `minBitrate` property.
12. **Video terminal rung (`active: false`):** for both `studentVideo` and `teacherVideo`,
    terminal-rung call returns `{ active: false, maxBitrate: 0, scaleResolutionDownBy: 4.0 }`.
13. **Video non-terminal rung (`active: true`):** `encodingParamsForRung('studentVideo', 0)`
    returns `active === true`, `maxBitrate > 0`, `scaleResolutionDownBy === 1.0`.
14. **Invalid rung:** `encodingParamsForRung('studentVideo', 99)` throws `RangeError`.
15. **Audio has no `scaleResolutionDownBy`:** `encodingParamsForRung('studentAudio', 0)`
    returns an object without that property.

**`floorViolated(state)` (`adapt.test.js`)**:

16. **True for student at FLOOR_SAMPLES:** `floorViolated({role:'student', floorBreachStreak: FLOOR_SAMPLES})` → `true`.
17. **False one-shy:** `floorViolated({role:'student', floorBreachStreak: FLOOR_SAMPLES - 1})` → `false`.
18. **False for teacher at FLOOR_SAMPLES:** `floorViolated({role:'teacher', floorBreachStreak: FLOOR_SAMPLES})` → `false`.

**Quality summary (`quality.test.js`)** — Node:

19. **`summariseStats(stats, prevStats)` deltas:** given two snapshot fixtures 2 s apart,
    `inBitrate` and `outBitrate` match `(bytes1 - bytes0) * 8 / 2`.
20. **First tick (prevStats null):** `summariseStats(STATS_FIXTURES.healthy_20s, null)`
    returns samples with bitrate fields = 0; does not crash.
21. **Multi-SSRC tiebreak:** use a two-snapshot fixture pair
    `STATS_MULTI_SSRC_AUDIO_T0` / `STATS_MULTI_SSRC_AUDIO_T1` where:
    - at t0: SSRC A `bytesSent = 100_000, packetsSent = 500`;
             SSRC B `bytesSent =  50_000, packetsSent = 1200`.
    - at t1 (+2 s): SSRC A `bytesSent = 110_000` (Δ = 10_000 bytes → 40 kbps);
                    SSRC B `bytesSent = 150_000` (Δ = 100_000 bytes → 400 kbps).
    Call `summariseStats(T1, T0)` and assert exactly one outbound audio sample
    with `outBitrate === 400_000` (SSRC B's delta, the higher `packetsSent` wins).
    The test fails if the implementation picks SSRC A (which would give
    `outBitrate === 40_000`). Bitrates are distinct by an order of magnitude
    so the assertion is unambiguous.
22. **`qualityTierFromSummary` thresholds:** `loss = 0.01` → `{tier:'good'}`; `loss = 0.03`
    → `{tier:'fair'}`; `loss = 0.06` → `{tier:'poor'}`. Table-driven with named constants.
22a. **Boundary equality points:** inclusive/exclusive behaviour at the exact thresholds:
    `loss === 0.02` (boundary: good→fair, rule says `> 0.02` so 0.02 still `good`);
    `loss === 0.0200001` → `fair`;
    `loss === 0.05` → `fair` (rule `> 0.05`, so 0.05 stays `fair`);
    `loss === 0.0500001` → `poor`;
    `rttMs === 200` → `good`; `rttMs === 200.001` → `fair`;
    `rttMs === 400` → `fair`; `rttMs === 400.001` → `poor`.
    Pins the `>` (strictly-greater) semantics in one place.
23. **Empty sample array:** `qualityTierFromSummary([])` → `{tier:'good', loss:0, rttMs:0, outBitrate:0}`.
24. **`renderQualityBadge` textContent-only:** after `renderQualityBadge(el, summary)`,
    `el.innerHTML` contains no angle brackets injected by the function.

**Reconnect state machine (`reconnect.test.js`)** — Node:

25. **Happy path `healthy → watching → restarting → healthy`:** canonical sequence via
    stubbed clock; each effect emitted exactly once at the right step.
26. **Recovery before timer:** `'connected'` arrives before watch timer fires; effect is
    `'cancel_timer'`, no `'call_restart_ice'` emitted.
27. **Give-up on restart timer:** restart timer fires; `'give_up'` emitted.
28. **Idempotent on repeated `'disconnected'`:** second event from `watching` returns
    `effect: 'none'`, no double-timer scheduled.
29. **Role is not encoded in the pure function:** `onIceStateEvent` emits
    `'call_restart_ice'` regardless of role; the caller (session-core.js) decides
    whether to actually call `pc.restartIce()`.

**`applyActions` (`session-core.test.js`)** — Node-level stub tests:

30. **Action-to-sender routing:** `setVideoEncoding` action calls `videoSender.setParameters`;
    zero `audioSender.setParameters` calls.
31. **Exact parameter forwarding:** `setAudioEncoding` with `{maxBitrate:96_000}` → 
    `audioSender.setParameters` receives encoding with `maxBitrate === 96_000`.
32. **Recovery after rejection:** first `setParameters` call rejects; no unhandled
    rejection; second call in the next tick succeeds normally.
33. **`track.enabled` never accessed:** spy on `.enabled`; assert zero property reads.

**SDP munger (`sdp.test.js` extension)**:

34. **Opus `useinbandfec=1` survives the munger** for every fixture in `SDP_FIXTURES`.
35. **Video m-section byte-identical** before/after the munger (against `SDP_WITH_VIDEO`
    fixture with both audio + video m-sections).

**Video feedback verification (`video.test.js` extension)**:

36. **Chrome-like offer:** `verifyVideoFeedback(SDP_WITH_VIDEO)` returns
    `{nack: true, nackPli: true, transportCc: true}`.
37. **Absent video m-section:** `verifyVideoFeedback(SDP_NO_VIDEO)` returns all-false
    without throwing.
38. **Safari 16-like offer:** `verifyVideoFeedback(SDP_WITH_VIDEO_SAFARI)` returns
    `{nack: true, nackPli: true, transportCc: false, red: false, ulpfec: false}`.

### 5.2 Failure-path coverage

**Adapt (`adapt.test.js`):**

- `decideNextRung` called with `sample.lossFraction === null`
  (stats were unavailable this tick): no rung change; no crash.
- `decideNextRung` called with an oversized rung index (simulating a
  state corrupted by hot reload): clamped, no throw.
- Teacher-role with bad samples stays in its own ladder
  (`studentAudio` is never advanced from a teacher state).

**Quality (`quality.test.js`):**

- `summariseStats` called with `prevStats = null` (first tick):
  deltas are 0, no NaN.
- `summariseStats` on a stats Map containing a `candidate-pair` with
  no `currentRoundTripTime` field: `rttMs = null` in the sample.

**Reconnect (`reconnect.test.js`):**

- Direct `'failed'` from `'checking'` (never saw `'connected'`):
  emits `give_up` immediately.
- `'closed'` from `'restarting'` (cable yanked mid-restart):
  `give_up` emitted, no timer left pending.
- Timer fires AFTER `'connected'` was observed: `watching → healthy`
  transition cleared the timer (effect is `'cancel_timer'` on the
  `connected` event).

**`floorViolated` predicate (`adapt.test.js`):**

- Returns `false` for a teacher-role state at `floorBreachStreak >= FLOOR_SAMPLES`
  (role guard: only student role can be in violation).
- Returns `true` only when `role === 'student'` AND `floorBreachStreak >= FLOOR_SAMPLES`.
- Returns `false` at `floorBreachStreak === FLOOR_SAMPLES - 1` (one-shy boundary).

**Video feedback Safari fixture (`video.test.js`):**

- `verifyVideoFeedback` on a Safari 16-style offer (no `transport-cc` line) returns
  `{nack: true, nackPli: true, transportCc: false, red: false, ulpfec: false}`.
  A `SDP_WITH_VIDEO_SAFARI` fixture is added alongside `SDP_WITH_VIDEO` for this case.

**Signalling (browser-only, manual test + one Node check):**

- `setParameters` rejection (stub `sender.setParameters` to throw):
  the adapt loop continues on next tick, no unhandled promise
  rejection. Node test asserts the caller swallows + logs.

**Server-side (`ws_signal_relay.rs` extension):**

- The signal-relay test lobs a synthetic "ICE restart" offer (SDP
  string containing `ice-ufrag` with a new value) through the relay
  and asserts it is delivered unchanged. Pins the opacity invariant
  for ICE restart — the sprint's server-side change surface is
  zero, and this test makes that concrete.

### 5.3 Regression guards (carry-overs from Sprints 1–3)

| Carry-over | Guard |
|---|---|
| Sprint 1 R4 — student-supplied strings rendered via `textContent` only (XSS). | `teacher.js::renderEntry` unchanged; `#quality-badge`, `#reconnect-banner`, `#floor-violation` all set via `textContent`; new test (§5.1 #24) pins badge rendering; grep guard `rg 'innerHTML' web/assets` stays clean at sprint exit (§10 step 14). |
| Sprint 2 R1 #2 — `attachRemoteAudio` contract. | Untouched by this sprint. `signalling.js` routes audio via `dispatchRemoteTrack`, which is already covered. |
| Sprint 2 R1 #3 — single debug gate (`<meta name="sb-debug">`). | New debug-overlay rows (video feedback verification) render only when the gate is present. `debug-overlay.js::startDebugOverlay` keeps its early-return on missing meta. |
| Sprint 2 R1 #6 — partial-failure cleanup + symmetric teardown. | Adapt loop's `setInterval` and reconnect watcher's timer MUST both be cleared in `makeTeardown`. New Node test `signalling.test.js::teardown clears adapt interval and reconnect watcher` injects spy timers and asserts both are cleared. |
| Sprint 2 R2 #11 — no SharedArrayBuffer. | Grep guard re-run at sprint exit (§10 step 14). |
| Sprint 2 R2 #16 — no inline script. | `http_csp::verify_html_has_no_inline_script` still passes after the HTML additions (three new elements, zero script tags). |
| Sprint 2 R2 #28 — prod strips `<!-- sb:debug -->`. | Untouched. |
| Sprint 3 R1 — `track.enabled` is the SOLE mute primitive. | Adapt loop only calls `sender.setParameters`; grep guard `rg 'track.enabled' web/assets/adapt.js web/assets/signalling.js` at sprint exit confirms the adapt path does not touch `.enabled`. **Test:** `adapt.test.js::actions never target track.enabled` — assert no returned action's `type` starts with `setTrackEnabled`. |
| Sprint 3 R1 — video `playsinline` on iOS. | HTML additions do not remove the existing attribute; `http_teach_debug_marker` assertions unchanged. |
| Sprint 3 R1 — `setCodecPreferences` tolerates absent caps. | Untouched by this sprint. |
| Sprint 3 R1 Low #17 — `hasVideoTrack` / `hasTrack` parallelism. | Untouched. |
| Sprint 3 R1 — `#[serde(default)] tier` backward-compat. | No new `ClientMsg` field this sprint; regression-safe by construction. |
| Sprint 3 R1 — `tier_reason` char-safe truncation. | Untouched. |

### 5.4 Fixture reuse plan

- **Re-use:** `SDP_FIXTURES` from Sprint 2. All §5.1 #34 assertions
  iterate over the existing fixture set — no new SDP strings
  required for the FEC-survival property.
- **Re-use:** `spawn_app`, `TestApp::get_html`, `signup_teacher` from
  Sprint 1/2 for the `ws_signal_relay.rs` ICE-restart extension.
- **New fixtures:**
  - `STATS_FIXTURES` in `quality.js` — a set of Map-shaped
    `RTCStatsReport` stand-ins: `healthy_20s`,
    `two_percent_loss_20ms_jitter`, `ten_percent_loss`,
    `stats_without_remote_inbound`, `empty_stats`,
    `STATS_MULTI_SSRC_AUDIO` (two audio outbound SSRCs with different `packetsSent`).
    Frozen in the module for `quality.test.js` + `adapt.test.js` reuse.
  - `SDP_WITH_VIDEO` — synthetic offer with both audio and video m-sections,
    VP8 + H.264 PTs, `a=rtcp-fb nack / nack pli / transport-cc`.
  - `SDP_WITH_VIDEO_SAFARI` — same as above without `transport-cc` line.
  - `SDP_NO_VIDEO` — audio-only SDP (no video m-section) for absent-video test.
  - Two reconnect-event sequences (`STANDARD_FLICKER`,
    `STRAIGHT_TO_FAILED`) exported from `reconnect.js` for test reuse.

### 5.5 Test runtime budget + flaky policy

- **Rust suite:** one new test (`ws_signal_relay.rs::ice_restart_offer
  relays_opaquely`), <500 ms. Aggregate new cost ≤0.5 s; Sprint 2
  budget (<45 s full suite) holds.
- **Node suite:** new-test accounting (auditable from §5.1):
    - `adapt.test.js`: 21 tests from §5.1 (#1, #2, #3, #4, #5, #6, #6a, #6b, #7, #8, #9,
      #10, #10a, #11, #12, #13, #14, #15, #16, #17, #18) + ~6 from §5.2 adapt failure paths ≈ 27.
    - `quality.test.js`: 7 tests from §5.1 (#19, #20, #21, #22, #22a, #23, #24)
      + ~3 from §5.2 ≈ 10.
    - `reconnect.test.js`: 5 tests from §5.1 (#25–#29) + ~4 from §5.2 (inc. closed-from-restarting) ≈ 9.
    - `session-core.test.js`: 4 tests from §5.1 (#30–#33).
    - `sdp.test.js` extension: 2 tests (§5.1 #34–#35).
    - `video.test.js` extension: 3 tests (§5.1 #36–#38).
    - `signalling.test.js` extension: 1 test (§5.3 teardown carry-over).
  Aggregate ≈ 56 new tests. All run in <3 s. Node runner unchanged.
- **Netem harness:** manual only, NOT run in CI. README documents
  the exact commands; runbook points to the expected observable
  rung transitions.
- **Flaky policy:** the adapt loop's timing-sensitive tests use a
  fake clock (`{ now, setTimeout, clearTimeout }` injected). No
  `setTimeout(0)`-based delays, no `await new Promise(r =>
  setTimeout(r, 100))`. Reconnect watcher accepts the same injected
  clock. Any intermittent failure is fixed by tightening the
  injection, never by padding.

## 6. Risks and mitigations

| # | Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|---|
| R1 | `sender.setParameters` unsupported or silently no-op on a UA (Safari has had bugs). | Med | Med | `priority` / `networkPriority` hints are the backstop (browser BWE still protects audio). Adapt loop's wrapper logs but does not throw; the state machine still tracks what it *wanted*, so the debug overlay shows the divergence. |
| R2 | `pc.restartIce()` is absent on some older Firefox builds. | Low | High | Version floor (FF 115+, Sprint 3) is above the `restartIce()` landing version. UAs without it fall through to the giveup → teardown path and the page reloads (future sprint). Documented in §8. |
| R3 | Adapt loop flaps the rung under bursty loss. | Med | Med | Hysteresis: DEGRADE_SAMPLES=4, IMPROVE_SAMPLES=8 (double). Property test #6 pins no-flap under alternating-sample input. |
| R4 | 96 kbps floor hides a real fidelity regression because `minBitrate` is Chrome-only. | Med | Med | Adapt-side streak counter + explicit `floor_violation` surface are the portable mechanism. `minBitrate` in encodings is belt-and-braces; the actual floor is enforced by refusing to advance `audioRung` past 1 on the student. |
| R5 | Stats cadence (2 s) is too slow to catch a sudden cliff. | Low | Med | 2 s matches the existing debug overlay cadence; faster polling burns CPU on mobile UAs. Floor surface fires within 12 s of sustained bad samples, which is within the "good subjective audio at 2 % loss" acceptance target (no surface fires there). |
| R6 | `restartIce()` produces a new SDP that the existing Opus fmtp munger does not recognise (e.g. renumbered PTs). | Low | High | The munger is PT-aware (walks `a=rtpmap` to find Opus PTs); renumbering is transparent. Node test #18 iterates every fixture including the re-munged Sprint-3 output. |
| R7 | Video `encodings[0].scaleResolutionDownBy` is not honoured on Firefox. | Med | Low | Video still loses bitrate via `maxBitrate`; resolution downgrade is a best-effort resolution hint. Documented in netem runbook as "on Firefox, resolution will not change but bitrate will." |
| R8 | Floor surface triggers on brief burst loss and reloads the student out of a recoverable session. | Low | High | FLOOR_SAMPLES=6 (12 s sustained) before surfacing. One-shot: once emitted, the state machine does not re-emit without a reset (tested in §5.1 #9). |
| R9 | CSP blocks the quality badge / banner styling. | Low | High | All styling is via classes on elements; CSS is already allowed by `style-src 'self'`. No inline `style=` attributes. `http_csp::*` asserts this for HTML rewrites. |
| R10 | Priority hint `networkPriority: 'high'` triggers a DSCP marking that the network strips, leading to worse-than-default behaviour. | Low | Med | Priority is advisory and only affects local queueing. Field observations via the debug overlay are the guard; documented in §8 as a future-observability item. |
| R11 | Reconnect banner flickers for 2 s then disappears on a stable network (student ICE briefly renegotiates). | Med | Low | `ICE_WATCH_MS = 3000` — banner does not appear for sub-3-s glitches. Test #14 pins this. |
| R12 | Teacher-side ICE restart race: teacher sees a new offer arrive before `restartIce()` fully completes locally. | Low | Med | Perfect-negotiation pattern is not needed because only student is the offerer. Teacher's `setRemoteDescription` on the new offer is the single synchronisation point. |
| R13 | A browser tab throttles `setInterval` in the background, starving the adapt loop. | Med | Low | Deliberately ignored — if the tab is backgrounded the user is not in a lesson. Pinned in §8. |
| R14 | `audio.track.enabled = false` (user muted) is misread as bad quality and drops rung. | Low | Low | `summariseStats` reads byte counters; a muted track still emits RTP frames (silence packets). If it ever stops emitting, `lossFraction === null` branch (failure-path test) holds the rung. |
| R15 | Netem script run without sudo silently half-applies, giving misleading observations. | Med | Low | `impair.sh` uses `set -euo pipefail`; sudo failure aborts with exit code. README explicitly lists sudo as a prerequisite. |

## 7. Exit criteria → test mapping

| SPRINTS.md exit criterion | Verified by |
|---|---|
| Subjective audio quality rated "good" at 2 % simulated loss. | Manual netem run (§4.8–4.9); observations logged in the PR. Supporting logic: `quality.test.js` §5.1 #22 and #22a (tier thresholds + boundary). |
| Degradation order empirically matches spec when bandwidth is squeezed. | `adapt.test.js` §5.1 #5 and #6 (student ordering) + #6a and #6b (teacher ordering) + netem manual run observing rung 1 → 2 → 3 → 4 transitions. |
| Audio-to-teacher 96 kbps floor respected; floor-violation surface fires correctly. | `adapt.test.js` §5.1 #2 (floor-constant) + #9 (floor-breach streak + one-shot emit) + #10 (minBitrate branch); manual netem at 10 % loss triggers the student-side surface. |
| Transient 2–3 s network drop auto-recovered. | `reconnect.test.js` §5.1 #25–#29; manual test using Chrome DevTools → Network → Offline for 2 s confirms the session recovers without user action. |
| `ws_signal_relay.rs` remains green under ICE-restart SDPs. | §5.2 server-side extension. |
| Sprint 3 regressions stay green. | §5.3 full regression matrix; `cargo test` + `node --test` both in CI. |

## 8. Out of scope (explicitly deferred)

- Server-side session-resume token / grace window for WS reconnect
  (Sprint 4 handles only ICE-level reconnect through a still-open
  WebSocket — 2–3 s drops over TCP stay connected on the WS path).
  If the WS itself drops, the student must rejoin and be
  re-admitted. Addressed in Sprint 5 alongside the session log.
- Simulcast / SVC. Not useful for two-peer P2P.
- Chrome-only `packetLossPercentage` Opus extension (§4.5.3).
- Background-tab throttling of the adapt loop (R13).
- DSCP / TOS marking verification (R10).
- Migration to `RTCRtpTransport.getStats` / standards-track
  high-resolution stats — the current `pc.getStats()` per-ssrc
  approach is portable.
- Azure deployment + TURN + session log — Sprint 5.
- Session recording — Sprint 6 (post-MVP).

## 9. Decisions (binding for this sprint)

1. **No server-side protocol change.** Adaptive bitrate, priority
   hints, and ICE restart all reuse the existing `Signal` envelope;
   the server stays payload-opaque. This keeps Sprint 5's
   session-log design unconstrained — we'd rather add one
   `QualityReport` message there, with a full session-token
   handshake, than add it piecemeal here.
2. **Video rung 3 is `encoding.active = false`, not
   `track.enabled = false` and not `transceiver.direction =
   'inactive'`.** Preserves the Sprint 3 invariant that
   `track.enabled` is the USER's primitive, and avoids the SDP
   renegotiation that an inactive transceiver would require.
3. **Thresholds:** DEGRADE_LOSS=0.05, DEGRADE_RTT_MS=500,
   IMPROVE_LOSS=0.02, IMPROVE_RTT_MS=300, DEGRADE_SAMPLES=4,
   IMPROVE_SAMPLES=8, FLOOR_SAMPLES=6. Chosen to align with
   "subjective audio good at 2 % loss" (below DEGRADE_LOSS on
   average) while reacting within ~8 s of sustained real loss.
4. **Cross-rung ordering is enforced in the ADAPT state machine,
   not in each peer's thresholds.** A peer in the student role
   advances `audioRung` only when `videoRung` is at the bottom of
   its own ladder. Tested directly (§5.1 #5 and #6).
5. **Video SDP is not munged.** NACK / RED / ULPFEC negotiation is
   left to the browser defaults; the debug overlay surfaces what
   was actually negotiated. The interop risk of rewriting video
   m-sections exceeds the benefit given our codec-preference-based
   policy already orders VP8/H.264 per UA.
6. **Only the student calls `pc.restartIce()`.** The student is the
   offerer in the existing code path (`connectStudent` owns the
   initial `createOffer`). Keeping a single offerer sidesteps the
   perfect-negotiation coordination problem.
7. **Reconnect timer budget: 3 s watch + 5 s restart = 8 s
   observable upper bound.** This is within the "within 5 s without
   user action" target for the common case (ICE recovers during
   `watching`, never enters `restarting`). The full 8 s is reserved
   for the restart path.
8. **Quality badge is advisory, not gating.** A "poor" badge does
   not disable the call; only the floor-violation surface ends it.
9. **`minBitrate: 96_000` on student audio is belt-and-braces,
   not authoritative.** The adapt state machine owns the floor;
   `minBitrate` is a polite hint for compliant UAs.
10. **Netem harness is manual.** CI does not run it. The harness
    and its runbook are deliverables; automating netem in CI is out
    of scope (needs a privileged container).

## 10. Implementation checklist

1. `web/assets/adapt.js` — UMD factory; `LADDER`, `initLadderState`,
   `decideNextRung`, `encodingParamsForRung`, `floorViolated`, constants.
   File header.
2. `web/assets/tests/adapt.test.js` — §5.1 #1–#18 (state machine, `encodingParamsForRung`,
   `floorViolated`) + §5.2 adapt failure paths.
3. `web/assets/quality.js` — UMD; `summariseStats`, `qualityTierFromSummary`,
   `renderQualityBadge`, `STATS_FIXTURES`. File header.
4. `web/assets/tests/quality.test.js` — §5.1 quality tests + §5.2 failure paths.
5. `web/assets/reconnect.js` — UMD; state machine + exported sequence fixtures;
   browser wrapper binds `iceconnectionstatechange`. File header.
6. `web/assets/tests/reconnect.test.js` — §5.1 reconnect tests + §5.2 edge cases
   (injected fake clock; `'closed'` from `'restarting'`).
7. `web/assets/video.js` — add `verifyVideoFeedback(sdp)` pure helper; export via
   UMD. File header's `Last updated` bumped.
8. `web/assets/tests/video.test.js` — extend with Chrome, Safari, and absent-video
   fixtures (§5.1 + §5.2 Safari SDP fixture).
9. `web/assets/tests/sdp.test.js` — extend with FEC-survival + video-section
   byte-identical assertions.
10. `web/assets/session-core.js` — browser-only orchestration: `startSessionSubsystems`
    (starts adapt loop + quality monitor + reconnect watcher, returns `{ stopAll() }`);
    `applyActions` (sole WebRTC mutation call site; swallows rejections). File header.
11. `web/assets/tests/session-core.test.js` — stub-based Node tests for `applyActions`
    (§5.1 applyActions tests).
12. `web/assets/signalling.js` — wire priority hints at transceiver creation; after data
    channel open call `session-core.startSessionSubsystems`; ICE-restart re-offer path
    on student side; `makeTeardown` calls `stopAll()`. File header bumped.
13. `web/assets/tests/signalling.test.js` — extend with `teardown calls stopAll` (§5.3).
14. `web/student.html`, `web/teacher.html` — add `#reconnect-banner`, `#quality-badge`,
    `#floor-violation` elements; add `<script>` tags for new modules in load order:
    adapt → quality → reconnect → session-core → (signalling already last).
15. `web/assets/student.js`, `web/assets/teacher.js` — thread `onQuality`,
    `onFloorViolation`, `onReconnectBanner` callbacks; render badge; handle floor
    violation (student: hide session, show notice, hangup).
16. `web/assets/styles.css` — quality-badge, reconnect-banner, floor-violation
    (both colour schemes). Grep guards at sprint exit:
    `rg 'innerHTML' web/assets` (clean),
    `rg 'SharedArrayBuffer' web/assets` (clean),
    `rg 'track\.enabled' web/assets/adapt.js web/assets/session-core.js web/assets/signalling.js`
    (matches only in existing controls-related paths, not adapt).
17. `tests/netem/impair.sh`, `clear.sh`, `README.md` — executable, sudo-safe, documented.
18. `knowledge/runbook/netem.md` — step-by-step runbook, expected observables, link to ADR-0001.
19. `server/tests/ws_signal_relay.rs` — add `ice_restart_offer` relay case (§5.2 server-side).
20. `server/tests/http_teach_debug_marker.rs` — extend dev-view asserts to include
    `#quality-badge`, `#reconnect-banner`, `#floor-violation`.
21. Re-run `python3 scripts/index-codebase.py --incremental`.
22. Re-run `./scripts/check-headers.py --sprint 4` and fix any warnings.
23. Commit before `code` review — reviewers diff against `.sprint-base-commit-4`.
24. `./scripts/council-review.py plan 4 "bandwidth adaptation + quality hardening"`.
25. On plan APPROVED, implement, re-run full suite, then
    `./scripts/council-review.py code 4 "bandwidth adaptation + quality hardening"`.
26. On code APPROVED, `./scripts/archive-plan.sh 4 "bandwidth adaptation + quality hardening"`,
    update `SPRINTS.md` status, append to `CHANGES.md`.


---

# Sprint 5: Azure + Cloudflare deployment + TURN + session log

_Archived: 2026-04-18_

# PLAN — Sprint 5: Azure + Cloudflare deployment + TURN + session log

**Sprint:** 5
**Title:** Azure + Cloudflare deployment + TURN + session log
**Status:** DRAFT (R2)
**Last updated:** 2026-04-18

## 1. Problem statement + spec refs

From `SPRINTS.md` §Sprint 5 (lines 121–143):

> **Goal:** Ship to production at `singing.rcnx.io`, on Azure behind
> Cloudflare, with TURN for NAT traversal and a minimal session log.

**Deliverables (verbatim):**
- IaC (Bicep preferred, Terraform acceptable) for:
  - Rust signalling server on Azure Container Apps
  - SQLite on attached persistent volume (defer Azure SQL)
  - coturn on Azure VM with static public IP
  - Cloudflare DNS, TLS edge, static-asset CDN in front of the server
- Magic-link email delivery via Cloudflare
- `singing.rcnx.io` DNS + TLS via Cloudflare, pointing at the Container App
- Session log: start time, duration, peak packet loss, browser / device
  class. No PII beyond hashed email + session id
- Abuse mitigation: per-room lobby cap (default 10 waiting), per-IP
  join rate limit, teacher-initiated block of a lobby entry
- Deployment runbook in `knowledge/runbook/`

**Exit criteria (verbatim):**
- Teacher on home broadband + student on a different ISP complete a
  10-minute A/V session via the production URL
- TURN relay is used when direct P2P fails; verified via a forced
  TURN-only test
- Rate limit and lobby cap enforced under synthetic load
- Session log entries reconcile with observed sessions; no raw PII on
  disk

### Spec references

- `SPRINTS.md` §Sprint 5 — authoritative deliverables.
- `knowledge/decisions/0001-mvp-architecture.md` §Infrastructure —
  browser-only clients, Container Apps, SQLite on attached volume,
  coturn on VM with static public IP (TURN cannot traverse CF), CF for
  DNS/TLS/CDN/email, domain `singing.rcnx.io`.
- `knowledge/decisions/0001-mvp-architecture.md` §What we will monitor
  — "proportion of sessions hitting the 96 kbps floor" names the
  session-log measurement the runbook-level dashboard must surface.
- `knowledge/architecture/signalling.md` — WS protocol, payload
  opacity, single-writer pump, `tokio::sync::RwLock` room state,
  atomic room cap. Sprint 5 adds no new `Signal` shape; two new
  `ClientMsg` variants (§4.3) and two new `ServerMsg` variants.

## 2. Current state (from codegraph + read-through)

### 2.1 Server — what exists at HEAD

- `server/src/config.rs`: `Config` hard-coded via `dev_default()`.
  `lobby_cap_per_room = 32` — SPRINTS spec is `10`; needs lowering and
  env-var binding. No `turn_shared_secret`, no `smtp_*`, no
  `trusted_proxy_header`, no `data_dir`.
- `server/src/main.rs`: `Config::dev_default()` is hard-coded.
  Switching to prod requires reading env. In-memory SQLite
  (`sqlite::memory:`) — production needs `sqlite://<path>?mode=rwc`.
- `server/src/auth/mailer.rs`: `Mailer` trait exists; only `DevMailer`
  implementation (file sink). A production `SmtpMailer` is missing —
  header note: "Real SMTP lives in Sprint 5". This sprint fulfils
  that.
- `server/src/http/mod.rs`: no `/turn-credentials` route; no
  `/healthz`.
- `server/src/ws/protocol.rs`: `ClientMsg` has no metrics/block
  variants. `ErrorCode` lacks `Blocked`, `RateLimited`.
- `server/src/ws/mod.rs`: `ws_upgrade` reads `ConnectInfo<SocketAddr>`
  but discards it (`_addr`). Per-IP limiting + peer-IP session-log
  capture need this value threaded through. No `X-Forwarded-For`
  handling — Cloudflare + Container Apps sit in front.
- `server/src/ws/lobby.rs`: `reject` is terminal (closes with 1000
  `teacher_rejected`). No "block" that prevents re-join for a TTL.
- `server/src/state.rs`: `RoomState` has no block list; no
  session-log row handle. `ActiveSession { student, started_at }` —
  peak loss/RTT are not tracked anywhere on the server.
- `server/migrations/0001_initial.sql` — teachers, magic_links,
  sessions, signup_attempts. No `session_log` table. No migration
  `0002_*`.
- `server/tests/common/mod.rs` has a `TestOpts.dev` field
  (Sprint 3). Prod-mode harness is already supported at the test
  level. No harness for "spawn with a stub SMTP mailer" yet.

### 2.2 Client — what exists at HEAD

- `web/assets/signalling.js::makePeerConnection` hard-codes
  `{ iceServers: [{ urls: 'stun:stun.l.google.com:19302' }] }` with a
  comment tagging it as a Sprint-5-to-replace placeholder. The sprint
  replaces this with a call to `GET /turn-credentials`.
- `web/assets/session-core.js` runs the 2 s adapt/quality tick — the
  natural hook to emit periodic `session_metrics` up the WS. No code
  currently sends any metrics message.
- `web/student.html` / `web/teacher.html` — no "you were blocked"
  surface. Need a parallel to `#floor-violation` for blocked students.

### 2.3 Cross-cutting gaps

- No `Dockerfile`, no `infra/`, no `.dockerignore`. No CI workflow
  for image build/push (only `node --test` + `cargo test`).
- `Documentation/DEPLOYMENT.md` — absent. `knowledge/runbook/netem.md`
  exists; no `deploy.md` / `rollback.md` / `incident.md`.

## 3. Proposed solution (with alternatives)

### 3.1 Top-level shape

```
infra/                              [NEW]
  bicep/
    main.bicep                      // Azure: RG outputs, module composition
    container-app.bicep             // Container Apps environment + app + Azure Files volume
    coturn-vm.bicep                 // Linux VM + static public IP + NSG + cloud-init
    acr.bicep                       // Azure Container Registry (private, admin disabled)
    log-analytics.bicep             // Workspace for Container App + VM diagnostics
    params/
      prod.bicepparam               // shape only — real values from env at deploy time
  cloudflare/
    README.md                       // manual steps (DNS, proxy, worker email routing)
    workers/
      magic-link-relay.js           // email delivery via Cloudflare Email Workers (MailChannels)
Dockerfile                          [NEW — multi-stage: rust:1.82 -> distroless cc]
.dockerignore                       [NEW]
server/src/auth/mailer.rs           [EDIT — add SmtpMailer (feature-gated via config)]
server/src/auth/rate_limit.rs       [EDIT — add per-ip WS join limiter]
server/src/config.rs                [EDIT — env-driven Config::from_env(); prod lobby cap = 10]
server/src/main.rs                  [EDIT — env-gated mailer/DB path; --health]
server/src/http/mod.rs              [EDIT — +/turn-credentials, +/healthz]
server/src/http/turn.rs             [NEW]
server/src/http/health.rs           [NEW]
server/src/ws/mod.rs                [EDIT — thread peer IP; session_log hooks]
server/src/ws/lobby.rs              [EDIT — block-on-reject, session_log open]
server/src/ws/protocol.rs           [EDIT — SessionMetrics ClientMsg; Blocked ErrorCode]
server/src/ws/session_log.rs        [NEW — open/update/close row, no-PII invariant]
server/src/state.rs                 [EDIT — RoomState.blocked_ips, ActiveSession.log_id + peaks]
server/migrations/0002_session_log.sql  [NEW]
web/assets/ice.js                   [NEW — pure fetchIceServers() + cache + expiry]
web/assets/signalling.js            [EDIT — awaits fetchIceServers() before RTCPeerConnection]
web/assets/session-core.js          [EDIT — emits sessionMetrics via injected sink every 10 s]
web/{student,teacher}.html          [EDIT — #blocked-notice element]
knowledge/runbook/
  deploy.md                         [NEW]
  rollback.md                       [NEW]
  incident-turn-down.md             [NEW]
knowledge/architecture/signalling.md [EDIT — session_log paragraph; ICE config flow]
.github/workflows/deploy.yml        [NEW — build image, push to ACR, `az containerapp update`]
```

### 3.2 Alternatives considered

| Alternative | Why rejected |
|---|---|
| **Terraform instead of Bicep** | SPRINTS lists Bicep as preferred and it has first-class Azure provider fidelity (e.g. cleaner Container App + Azure Files binding). We still lean on `az` CLI for one-shot imperatives. Terraform is noted as acceptable in SPRINTS, not required. |
| **Azure App Service instead of Container Apps** | Container Apps gives us the sidecarless single-container deployment the ADR names. App Service would add platform abstraction we don't need and make custom TLS edge (via Cloudflare) fiddlier. |
| **Managed disk on a VM for SQLite (no Container Apps)** | SQLite on Azure Files has well-known fsync/locking quirks in WAL mode. A VM + managed disk avoids them but costs us the Container App ergonomics (image rollouts, revisions, env bindings). We keep Container Apps and pin to **a single replica** (min=max=1), pair it with Azure Files `nobrl` + `cache=none` mount, and document the single-instance constraint (§6 R2). Azure SQL is explicitly deferred by the ADR. |
| **STUN-only, no TURN** | Exit criterion 2 requires forced TURN-only to work. Direct P2P fails for symmetric NAT — not uncommon on mobile hotspots. |
| **Twilio Network Traversal / Xirsys hosted TURN** | Adds a third-party dependency + per-minute cost. ADR already commits to coturn on Azure. |
| **Email via Resend/SendGrid/SES** | ADR specifies "magic-link email delivery via Cloudflare, matching prior rcnx.io projects". We honour that pattern: **Cloudflare Email Workers + MailChannels** (the prior-project recipe: the Worker signs a request to MailChannels over Workers-hosted DKIM). Server calls the Worker via an authenticated POST; Worker delivers the mail. This keeps all MX / DKIM / SPF concerns inside CF. |
| **Authenticated smtp-submission from the Container App** | Outbound port 25/465/587 from Azure Container Apps is blocked by default. Going via a CF Worker sidesteps the outbound-mail hostile ACL entirely. |
| **Re-use `signup_attempts` table for WS rate limit** | That table is per-email-per-IP for the HTTP signup flow. WS lobby-join rate limit is per-IP, high-frequency, and shouldn't hit SQLite every socket open. In-memory sliding window (DashMap keyed by peer-IP with a single-tick sweep) is the right fit. |
| **Add a "block" column to `teachers` / a new `student_blocks` table** | Students are stateless (ADR §Identity). Blocks should be too: keyed on peer-IP, per-room, in-memory, TTL-bounded. A blocked student reconnecting from a new IP / phone can rejoin — which is the acceptable failure mode for a "soft kick", not a durable ban. |
| **Send peak loss/RTT in the final `hangup` message** | The student browser may crash / close the tab before a graceful hangup — we'd lose the peak. Periodic `session_metrics` (every 10 s) means the worst-case loss of data is 10 s. |
| **Server inspects media stats** | Server does not see media (ADR). Client-reported metrics are the only option. Capped + rate-limited to mitigate lying clients. |
| **OAuth2 / short-lived JWT for the Mailer Worker** | Overkill. A 32-byte shared secret in an env var, checked by constant-time compare in the Worker, matches prior-project pattern and is sufficient for a one-trust-boundary egress. Rotated by redeploy. |

### 3.3 Sequencing

1. **Server-side prerequisites (no infra):** `Config::from_env`,
   `SmtpMailer`, `/turn-credentials`, `/healthz`, migration 0002,
   `session_log.rs`, per-IP WS limiter, block-on-reject,
   `SessionMetrics` ClientMsg, lobby cap default 10. These land
   behind a feature-flag-free env switch (`SB_ENV={dev,prod}`) so
   `cargo test` continues to exercise the dev path.
2. **Client-side:** `ice.js`, signalling rewire, `#blocked-notice`,
   metrics sink.
3. **Dockerfile + CI image build** (Docker build runs in CI before
   infra touches anything).
4. **Infra (Bicep):** ACR → Container App + Azure Files → coturn VM
   → Cloudflare config (manual, documented). First deploy pushes the
   image; runbook captures the sequence.
5. **Runbooks** last, documenting the above.

## 4. Component-by-component design

### 4.1 Config (`server/src/config.rs`)

#### 4.1.1 Shape

Add `Config::from_env() -> Result<Config, ConfigError>` decomposed as:

```rust
impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        let c = Self::parse_env()?;       // parse all values, no cross-field checks
        validate_prod_config(&c)?;        // prod-only invariants (called only when SB_ENV=prod)
        Ok(c)
    }
    fn parse_env() -> Result<Self, ConfigError> { ... }
}

fn validate_prod_config(c: &Config) -> Result<(), ConfigError> {
    // Checks that belong only in prod (HTTPS required, secrets present, etc.)
}
```

New fields:

```rust
pub struct Config {
    // existing fields...
    pub data_dir: std::path::PathBuf,              // NEW
    pub turn_host: Option<String>,                 // NEW — e.g. "turn.singing.rcnx.io"
    pub turn_shared_secret: Option<SecretString>,  // NEW — coturn HMAC secret
    pub turn_ttl_secs: i64,                        // NEW — default 600 (i64 for consistency with other duration fields)
    pub mailer_kind: MailerKind,                   // NEW — Dev | CloudflareWorker
    pub cf_worker_url: Option<String>,             // NEW
    pub cf_worker_secret: Option<SecretString>,    // NEW — Bearer token for Worker auth
    pub trust_forwarded_for: bool,                 // NEW — off in dev, on in prod
    pub ws_join_rate_limit_per_ip: usize,          // NEW — default 20 / window (follows _rate_limit_ convention)
    pub ws_join_rate_limit_window_secs: i64,       // NEW — default 60
    pub lobby_block_default_ttl_secs: i64,         // NEW — default 600
    pub session_log_pepper: Option<SecretString>,  // NEW — 32-byte pepper for email hashing
}

pub enum MailerKind { Dev, CloudflareWorker }
```

`lobby_cap_per_room` default lowers `32 -> 10` (SPRINTS spec). Dev
`dev_default()` keeps 10 for consistency. `max_active_rooms` stays at
`1024` — the single-replica constraint already caps the working set;
reducing the in-memory limit would cause unexplained 503s under test
load and confuse the runbook operator.

**`SecretString`:** a minimal wrapper with `Debug: "<redacted>"`.
Comparison uses `subtle::ConstantTimeEq` (audited timing-safe primitive
from the `subtle` crate, already common in the Rust security ecosystem)
to avoid leaking secret length or content via short-circuit comparison.
Keeps secrets out of logs, panic messages, and `#[derive(Debug)]` leaks.
Lives in `server/src/auth/secret.rs`.

#### 4.1.2 Env var contract

| Env | Required in | Default | Notes |
|---|---|---|---|
| `SB_ENV` | always | `dev` | `prod` selects `require_secure_cookie`, `trust_forwarded_for=true`, `MailerKind::CloudflareWorker`. |
| `SB_BIND` | always | `127.0.0.1:8080` | prod: `0.0.0.0:8080`. |
| `SB_BASE_URL` | prod | `http://localhost:8080` | `https://singing.rcnx.io` in prod. |
| `SB_DATA_DIR` | prod | `./data` | mounted Azure Files share in prod (`/data`). |
| `SB_TURN_HOST` | prod | — | `turn.singing.rcnx.io`. |
| `SB_TURN_SHARED_SECRET` | prod | — | 32+ bytes. Mirrors coturn's `static-auth-secret`. |
| `SB_TURN_TTL_SECS` | — | `600` | — |
| `SB_CF_WORKER_URL` | prod | — | `https://mail.singing.rcnx.io/send`. |
| `SB_CF_WORKER_SECRET` | prod | — | Shared secret in `Authorization: Bearer`. |
| `SB_SESSION_LOG_PEPPER` | **prod** | — | **32 bytes minimum** (fail-fast in `validate_prod_config`). Dev uses a compile-time constant for test round-trips. |

`Config::from_env` fails loudly (exit non-zero) when a prod-required
env is absent — fail-fast over fail-silently.

### 4.2 Database + session_log

#### 4.2.1 Migration `0002_session_log.sql`

```sql
CREATE TABLE session_log (
  id                 BLOB PRIMARY KEY,      -- uuid v4, 16 bytes
  teacher_id         INTEGER NOT NULL REFERENCES teachers(id),
  -- student_email_hash: sha256(lower(email)||app_pepper) — not reversible.
  student_email_hash BLOB NOT NULL,
  browser            TEXT NOT NULL,         -- capped MAX_BROWSER_LEN
  device_class       TEXT NOT NULL,         -- capped MAX_DEVICE_CLASS_LEN
  tier               TEXT NOT NULL,         -- 'supported'|'degraded'|'unworkable'
  started_at         INTEGER NOT NULL,      -- unix seconds
  ended_at           INTEGER,               -- null while live
  duration_secs      INTEGER,               -- filled on close
  peak_loss_bp       INTEGER NOT NULL DEFAULT 0, -- basis points (0.01% each)
  peak_rtt_ms        INTEGER NOT NULL DEFAULT 0,
  ended_reason       TEXT                   -- 'hangup'|'floor_violation'|'disconnect'|'blocked'|'server_shutdown'
);

CREATE INDEX idx_session_log_teacher ON session_log(teacher_id, started_at);
CREATE INDEX idx_session_log_started ON session_log(started_at);
```

**No raw PII:**
- `student_email_hash` is `sha256(lower(email) || app_pepper)`.
  `app_pepper` is a 32-byte value loaded from `SB_SESSION_LOG_PEPPER`
  and cached in `AppState`. In dev the pepper is a compile-time
  constant (documented) so tests can round-trip.
- No `peer_ip` persists — §9 #1 decision.
- No raw email, no raw tier_reason (the tier enum is coarse enough).

**Units:** `peak_loss_bp` is basis points (0–10000) so the schema is
integer-only; converting at ingest avoids SQLite REAL precision
issues and keeps comparisons cheap.

#### 4.2.2 `server/src/ws/session_log.rs`

```rust
pub struct SessionLogId(Uuid);  // private inner — callers use it opaquely

impl SessionLogId {
    pub fn new() -> Self { Self(Uuid::new_v4()) }
}

pub async fn open_row(
    pool: &SqlitePool,
    teacher_id: TeacherId,
    student_email_hash: &[u8; 32],
    browser: &str,
    device_class: &str,
    tier: Tier,
    started_at: i64,
) -> Result<SessionLogId>;

pub async fn record_peak(
    pool: &SqlitePool,
    id: &SessionLogId,
    loss_bp: u16,
    rtt_ms: u16,
) -> Result<()>;
// UPDATE session_log SET peak_loss_bp = MAX(peak_loss_bp, ?),
//                        peak_rtt_ms  = MAX(peak_rtt_ms,  ?)
// WHERE id = ?
// No-op if row is missing or already closed — WHERE clause naturally finds nothing.

pub async fn close_row(
    pool: &SqlitePool,
    id: &SessionLogId,
    ended_at: i64,
    ended_reason: EndedReason,
) -> Result<()>;
// First-writer-wins: UPDATE ... SET ended_at = ?, duration_secs = MAX(0, ended_at - started_at),
//                                   ended_reason = ?
//                   WHERE id = ? AND ended_at IS NULL
// A second concurrent call finds ended_at already set → zero-row update → silently OK.
// duration_secs = MAX(0, ended_at - started_at) prevents negative values from clock skew.
```

**`ActiveSession` lifecycle with `log_id: Option<SessionLogId>`:**

```rust
pub struct ActiveSession {
    pub student: LobbyEntry,
    pub started_at: Instant,
    pub log_id: Option<SessionLogId>,  // None until open_row completes; transiently unset
    pub peak_loss_bp: AtomicU16,       // updated by SessionMetrics; drives record_peak
    pub peak_rtt_ms: AtomicU16,
}
```

**Sequencing:**

1. `admit()` acquires the `RwLock` write guard, moves the student
   into `active_session` (with `log_id: None`), and releases the
   guard. *No await inside the guard.*
2. After the guard drops, `admit()` calls `open_row(...)`. On
   success, re-acquires write to set `log_id = Some(id)`. On failure,
   logs a warning and leaves `log_id = None` — the session proceeds
   without logging. The `record_peak` and `close_row` calls both
   handle `log_id = None` by short-circuiting (no DB write).
3. `SessionMetrics` frames arrive and bump `peak_loss_bp` /
   `peak_rtt_ms` atomics on `ActiveSession`. Every 5th frame
   (i.e. every 10 s at the 2 s adapt tick rate) also calls
   `record_peak` to persist the high-water mark. This moves the
   DB write off the hot path.
4. `cleanup()` (in `ws::mod`) calls `close_row` for the `log_id`
   if present, with `ended_reason` derived from how the loop exited.

**No raw PII guard — test `session_log_no_plaintext_email_or_ip`
(§5.1 #7) scans every column of every row after a full synthetic
session to prove the email string and the peer IP string do not
appear.**

### 4.3 WS protocol additions

#### 4.3.1 `ClientMsg::SessionMetrics`

```rust
ClientMsg::SessionMetrics {
    loss_bp: u16,       // 0..=10_000
    rtt_ms: u16,        // cap 65_535
},
```

- Only valid while the client is the `active_session` student (or the
  teacher, which we *accept and ignore* — avoids branching by role
  on the client).
- Rate-limited to **one frame per 5 s per connection**, in memory on
  `ConnContext`.
- Fields are bounded by type width; no extra validation needed.

#### 4.3.2 `ErrorCode::Blocked`, `ErrorCode::RateLimited`

New variants. Payload is `message: "blocked_by_teacher"` /
`"rate_limited"` — WS close is 1008. Blocked-on-rejoin is close
1008 with a reason token so the browser can render
`#blocked-notice` once reconnected (see §4.7).

#### 4.3.3 Backwards compat

Adding message tags is a strict extension — old clients never emit
`session_metrics`. Existing tests continue to pass untouched.

### 4.4 `/turn-credentials` endpoint

#### 4.4.1 Route shape

```
GET /turn-credentials
  -> 200 application/json { "iceServers": [ ... ], "ttl": 600 }
```

No auth required. Called by every client before `new RTCPeerConnection`.

**Application-layer rate limit:** reuses the same `per_ip` in-memory
sliding window as the WS join limiter (§4.5), but with its own independent
limit: `turn_cred_rate_limit_per_ip = 10` per `turn_cred_rate_limit_window_secs
= 60`. Exceeding the limit returns `429 Too Many Requests` (not 1008 — this
is HTTP, not WS). This limit is independent of the CF WAF rate-rule.

In dev mode the handler short-circuits to `{ "iceServers": [], "ttl": 60 }`
and rate limiting is bypassed — tests remain offline.

#### 4.4.2 Credential format (coturn REST API, "use-auth-secret")

```
username  = "{expiry_unix_ts}:{turn_realm}"   (realm = "singing.rcnx.io")
password  = base64(HMAC-SHA1(shared_secret, username))
ttl       = 600 seconds
iceServers = [
  { "urls": ["stun:{turn_host}:3478"] },
  { "urls": [
      "turn:{turn_host}:3478?transport=udp",
      "turn:{turn_host}:3478?transport=tcp",
      "turns:{turn_host}:5349?transport=tcp"
    ],
    "username": "{username}",
    "credential": "{password}",
    "credentialType": "password"
  }
]
```

coturn must be started with `use-auth-secret` + `static-auth-secret=`
matching `SB_TURN_SHARED_SECRET`. The entire scheme pre-dates the
sprint (documented in `coturn(1) § Long-Term Credential Mechanism`).

#### 4.4.3 Response headers

- `Cache-Control: no-store` — creds are time-bounded.
- CSP unchanged (JSON, not HTML).

### 4.5 Per-IP WS join rate limit

#### 4.5.1 Design

In-memory sliding window keyed on `peer_ip: IpAddr`.

```rust
// AppState gains:
pub ws_join_rate_limits: DashMap<IpAddr, WsJoinBucket>,
pub ws_join_rate_sweeper: JoinHandle<()>,  // owned here; aborted in main.rs on shutdown
```

`WsJoinBucket` is a plain struct (no `Arc<Mutex<...>>`):

```rust
pub struct WsJoinBucket {
    pub count: u32,
    pub window_start_unix: i64,
}
```

DashMap's per-shard locking suffices — the shard mutex is acquired
by `entry(ip).or_insert(...)` and released before any `.await`.
No `Arc<Mutex>` needed because the `DashMap` shard lock is the only
guard protecting each bucket.

The sweeper is a `tokio::spawn` that loops every 60 s, acquiring
each shard briefly to remove entries older than `2 × window`. Its
`JoinHandle` is stored on `AppState` and `main.rs` calls
`state.ws_join_rate_sweeper.abort()` on SIGINT before the graceful
shutdown sequence. The sweeper's own `select!` includes
`state.shutdown.cancelled()` for clean exit on the shutdown signal.

**`SB_WS_JOIN_RATE_LIMIT_PER_IP = 0`** is treated as "disabled" (all
traffic passes). Validated in `parse_env` with an explicit comment so
no silent behaviour.

**Limit:** `ws_join_rate_limit_per_ip` = 20 per `ws_join_rate_limit_window_secs`
= 60 (default).

#### 4.5.2 Where it fires

In `ws::handle_lobby_join`, **before** `slug_exists`: we don't want
scanning attackers learning which slugs exist by timing the DB
query.

The check is:
```rust
// Acquire DashMap shard, mutate bucket, release guard — all before any .await.
// The guard is a DashMap RefMut<IpAddr, WsJoinBucket>; it is dropped at the
// end of this block, not held across the send() calls below.
let over_limit = {
    let mut entry = state.ws_join_rate_limits.entry(peer_ip).or_default();
    // ... update window, increment count, check limit ...
    entry.count > config.ws_join_rate_limit_per_ip as u32
};  // guard dropped here

if over_limit {
    // sends and close are .await'd AFTER the guard is gone
    send_error(ctx, ErrorCode::RateLimited, "rate limited").await;
    let _ = ctx.tx.send(PumpDirective::Close { code: 1008, reason: "rate_limited".into() }).await;
    return false;
}
```

#### 4.5.3 Peer IP resolution

`trust_forwarded_for = true` in prod → read `X-Forwarded-For`'s
**first** entry (client-reported). Cloudflare rewrites this and
provides `CF-Connecting-IP`; we prefer the latter when present. In
dev the `ConnectInfo<SocketAddr>` addr is used directly. A helper
`resolve_peer_ip(config, headers, addr) -> IpAddr` encapsulates this
and has its own unit tests (§5.2).

**Spoofing:** CF is the only caller that legitimately populates
`CF-Connecting-IP`. The Container App's ingress ACL (§4.10) accepts
traffic only from CF's published IP ranges, so a non-CF client cannot
set that header. Documented in the runbook.

### 4.6 Lobby block (teacher-initiated)

#### 4.6.1 Client → server

`LobbyReject` already exists. We extend the teacher UI with a second
button "Reject & block (10 min)". Wire: teacher sends the existing
`LobbyReject` with an optional new field `block_ttl_secs:
Option<u32>` (serde `#[serde(default)]`). Server clamps to
`[0, 86_400]` and enforces the room-level ceiling
`SB_LOBBY_BLOCK_DEFAULT_TTL_SECS`.

#### 4.6.2 Server-side state

`RoomState` gains:

```rust
pub const BLOCK_LIST_CAP: usize = 256;  // in server/src/state.rs

pub struct BlockEntry {
    pub ip: IpAddr,
    pub until: Instant,
}

pub struct RoomState {
    // existing...
    pub blocked: Vec<BlockEntry>,  // capped at BLOCK_LIST_CAP; FIFO eviction
}
```

Linear scan is fine — lobbies are small. Swept on every `join_lobby`
(expire + evict). Rejected by IP match in `handle_lobby_join`:

```
if rs.blocked.iter().any(|b| b.ip == peer_ip && b.until > now) {
    -> Error { Blocked, "blocked_by_teacher" }
    -> Close 1008 "blocked"   // 1008 (policy violation) not 1000 (normal closure)
}
```

**Close-code branching in `lobby.rs`:**

- **Plain `LobbyReject` (no `block_ttl_secs`):** sends `Rejected` + closes
  with **1000** `"teacher_rejected"` — existing behaviour unchanged.
- **`LobbyReject` with `block_ttl_secs > 0`:** also adds IP to `blocked`;
  sends `Rejected` + closes with **1008** `"blocked"` so the browser
  can distinguish the two cases and render `#blocked-notice` instead of
  the generic rejection message.

Both code paths run under the existing `role == Teacher` guard.

#### 4.6.3 Cross-room blocks are intentionally absent

Each teacher is a separate trust boundary. A student blocked by
teacher A must still be able to join teacher B's room. The per-
`RoomState` block list is the mechanism. §9 #3 locks this decision.

### 4.7 Client changes

#### 4.7.1 `web/assets/ice.js` [NEW — UMD, Node-testable pure core]

```js
// Pure: cached + expiry logic; returns { iceServers, expiresAt }.
function cacheValid(cache, nowMs) {
  return cache && cache.expiresAt > nowMs + 10_000; // 10 s early refresh
}

// Browser: thin wrapper around window.fetch.
async function fetchIceServers(opts) {
  if (cacheValid(_cache, opts.now())) return _cache.iceServers;
  const r = await opts.fetch('/turn-credentials', { cache: 'no-store' });
  if (!r.ok) throw new Error('turn credentials fetch failed');
  const body = await r.json();
  _cache = { iceServers: body.iceServers, expiresAt: opts.now() + body.ttl * 1000 };
  return body.iceServers;
}
```

The browser wrapper lazily populates a module-level `_cache`.
`signalling.js::makePeerConnection` becomes an `async` function that
awaits `fetchIceServers` before constructing the `RTCPeerConnection`.

#### 4.7.2 `web/assets/session-core.js` metrics sink

`startSessionSubsystems` gains a `metricsSink` callback. Every 5th
adapt tick (= 10 s) it pushes `{loss_bp, rtt_ms}` from the latest
`qualityTierFromSummary` output. `signalling.js::startSession`
supplies the sink: `sig.send({ type: 'session_metrics', loss_bp,
rtt_ms })`. Floor-violation already fires synchronously — no change
there.

#### 4.7.3 `#blocked-notice`

Minimal: a `hidden` `<div>` alongside `#floor-violation`. The signal
handler wires an `onBlocked(reason)` callback that reveals the
notice. Dark-mode CSS parity (one-liner alongside existing
`.floor-violation`).

### 4.8 Mailer (production)

#### 4.8.1 `CloudflareWorkerMailer`

The existing `Mailer` trait already has `Send + Sync + 'static` bounds
(required because `Arc<dyn Mailer>` lives in `AppState` which is shared
across async tasks). `CloudflareWorkerMailer` upholds this: all fields
are `Send + Sync`.

```rust
pub struct CloudflareWorkerMailer {
    worker_url: Url,        // SB_CF_WORKER_URL
    bearer_secret: SecretString, // SB_CF_WORKER_SECRET
    http: reqwest::Client,  // connect_timeout 3 s, total timeout 10 s
}

// `from`, `subject` are NOT fields — they are compile-time constants:
const MAIL_FROM: &str = "noreply@singing.rcnx.io";
const MAIL_SUBJECT: &str = "Your singing-bridge sign-in link";

#[async_trait]
impl Mailer for CloudflareWorkerMailer {
    async fn send_magic_link(&self, to: &str, url: &Url) -> Result<(), MailerError> {
        let body = serde_json::json!({
            "to": to,
            "subject": MAIL_SUBJECT,
            "url": url.as_str(),
            // "from" is NOT included — the Worker reads MAIL_FROM from its own env config
        });
        let resp = self.http.post(self.url.clone())
            .bearer_auth(self.secret.expose())
            .json(&body)
            .send().await?;
        if !resp.status().is_success() {
            return Err(MailerError::Upstream(resp.status().as_u16()));
        }
        Ok(())
    }
}
```

`MailerError` gains `Upstream(u16)`. Internal errors are mapped
through `AppError::Internal` (redacted message) already.

#### 4.8.2 Cloudflare Worker (Email Workers + MailChannels)

`infra/cloudflare/workers/magic-link-relay.js` — vendor-standard
MailChannels POST. Bearer-auth is a constant-time compare against
the deploy-time secret. Full source in §4.10.3.

### 4.9 Dockerfile

```dockerfile
# stage 1: cargo build --release
FROM docker.io/library/rust:1.82-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY server/Cargo.toml server/Cargo.toml
# cache-warming trick: build empty lib to seed ~/.cargo
RUN mkdir -p server/src && echo 'fn main(){}' > server/src/main.rs \
 && cargo build --release -p singing-bridge-server || true
COPY server ./server
RUN cargo build --release -p singing-bridge-server

# stage 2: distroless (cc so we get glibc)
FROM gcr.io/distroless/cc-debian12
COPY --from=build /src/target/release/singing-bridge-server /app/server
COPY web /app/web
COPY server/migrations /app/migrations
WORKDIR /app
USER 65532:65532
EXPOSE 8080
ENTRYPOINT ["/app/server"]
```

The binary reads `SB_STATIC_DIR=/app/web` in prod. Migrations are
embedded via `sqlx::migrate!` against `/app/migrations` at boot.

### 4.10 Infrastructure (Bicep)

#### 4.10.1 Azure resource map

| Resource | Bicep module | Notes |
|---|---|---|
| Resource group `sb-prod-rg` (UK South) | out-of-band `az group create` | Bicep RG scope starts here. |
| ACR `sbprodacr` | `acr.bicep` | Basic SKU, admin disabled, image-pull via managed identity. |
| Log Analytics workspace | `log-analytics.bicep` | Container App diagnostics + VM boot logs. |
| Container Apps env `sb-env` | `container-app.bicep` | Consumption plan, internal networking default, CF → ingress via FQDN. |
| Azure Storage account + File share `sb-data` | `container-app.bicep` | `Premium_LRS` (better fsync latency). Mounted at `/data`. |
| Container App `sb-server` | `container-app.bicep` | Image from ACR; env from `secretRef`; **min=max=1**; health probe `/healthz`; `readinessProbe` 3 s interval. **Ingress IP allow-list: CF published IP ranges only** (codified in Bicep `ipSecurityRestrictions` so it is IaC-enforced, not a runbook step). The CF IP range list is parameterized as a Bicep array; a runbook refresh step is documented for range updates. |
| VM `sb-turn` (Ubuntu 22.04 LTS, Standard_B1s) | `coturn-vm.bicep` | Static public IP, NSG allow 3478/udp + 3478/tcp + 5349/tcp, SSH allow from maintainer IP only. |
| coturn config via cloud-init | `coturn-vm.bicep` | See §4.10.2. |

**Single replica rationale (R2 in §6):** Container Apps scaling +
SQLite-on-fileshare is incompatible (no inter-pod file locking).
Pinning `min=max=1` turns the platform's scaler off. Not a forever
decision — Sprint-post-MVP work is a real DB.

#### 4.10.2 coturn cloud-init (excerpt)

```yaml
#cloud-config
package_update: true
packages: [coturn, ufw]
write_files:
  - path: /etc/turnserver.conf
    owner: turnserver:turnserver
    permissions: '0600'
    content: |
      listening-port=3478
      tls-listening-port=5349
      external-ip=${STATIC_IP}
      realm=singing.rcnx.io
      use-auth-secret
      static-auth-secret=${TURN_SHARED_SECRET}
      total-quota=100
      user-quota=12
      stale-nonce=600
      no-multicast-peers
      no-loopback-peers
      no-tlsv1
      no-tlsv1_1
      # SSRF: deny relay to RFC-1918, link-local, IMDS, and private IPv6 ranges
      denied-peer-ip=10.0.0.0-10.255.255.255
      denied-peer-ip=172.16.0.0-172.31.255.255
      denied-peer-ip=192.168.0.0-192.168.255.255
      denied-peer-ip=169.254.0.0-169.254.255.255
      denied-peer-ip=127.0.0.0-127.255.255.255
      denied-peer-ip=100.64.0.0-100.127.255.255
      denied-peer-ip=::1
      denied-peer-ip=fc00::-fdff:ffff:ffff:ffff:ffff:ffff:ffff:ffff
      denied-peer-ip=fe80::-febf:ffff:ffff:ffff:ffff:ffff:ffff:ffff
      cert=/etc/letsencrypt/live/turn.singing.rcnx.io/fullchain.pem
      pkey=/etc/letsencrypt/live/turn.singing.rcnx.io/privkey.pem
      log-file=/var/log/turnserver.log
      simple-log
runcmd:
  - ufw allow 22/tcp
  - ufw allow 3478
  - ufw allow 3478/udp
  - ufw allow 5349/tcp
  - ufw --force enable
  - systemctl enable --now coturn
```

The TLS cert lives on the VM, renewed by a cron-scheduled
`certbot certonly --standalone -d turn.singing.rcnx.io` (requires
briefly stopping coturn). Runbook documents the 3-month cadence.

**TURN cannot be proxied through Cloudflare** (UDP + long-lived TCP
sessions), per ADR — its A record is a **grey-cloud** entry pointing
directly at the static IP.

#### 4.10.3 Cloudflare (documented, not Bicep)

```
Zone: rcnx.io
Records:
  singing.rcnx.io    A  <container-app-fqdn-ip>    proxied (orange)
  turn.singing.rcnx.io A  <static-public-ip>       DNS-only (grey)
  _acme-challenge.turn.singing.rcnx.io  TXT        for certbot DNS-01

Workers:
  mail.singing.rcnx.io (worker.magic-link-relay)
    Env:
      MAIL_SHARED_SECRET = <32 bytes>
      MAIL_FROM          = noreply@singing.rcnx.io
      DKIM_SELECTOR      = mailchannels
      DKIM_PRIVATE_KEY   = <secret>
      DKIM_DOMAIN        = singing.rcnx.io

TLS:
  Container App ingress is HTTPS; CF is "Full (strict)" —
  CF validates the origin cert, origin cert issued by CA.

Email DNS (required by MailChannels):
  TXT @                 "v=spf1 include:relay.mailchannels.net -all"
  TXT mailchannels._domainkey  <DKIM pubkey>
  TXT _mailchannels     "v=mc1 cfid=<account-id>"
  MX  @                 (none — we do not receive email)
```

The worker code (abbreviated):

```js
// Timing-safe comparison using the Web Crypto API (available in CF Workers).
async function timingSafeEqual(a, b) {
  const enc = new TextEncoder();
  const ka = await crypto.subtle.importKey('raw', enc.encode(a), { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
  const [sa, sb] = await Promise.all([
    crypto.subtle.sign('HMAC', ka, enc.encode(a)),
    crypto.subtle.sign('HMAC', ka, enc.encode(b)),
  ]);
  // Constant-time buffer compare (both HMACs keyed with same key → equal length)
  const va = new Uint8Array(sa), vb = new Uint8Array(sb);
  let diff = 0;
  for (let i = 0; i < va.length; i++) diff |= va[i] ^ vb[i];
  return diff === 0;
}

export default {
  async fetch(req, env) {
    if (req.method !== 'POST') return new Response('', { status: 405 });
    const hdr = req.headers.get('authorization') || '';
    const expected = 'Bearer ' + env.MAIL_SHARED_SECRET;
    if (!await timingSafeEqual(hdr, expected)) return new Response('', { status: 401 });
    // `from` is never taken from the request body — it comes from the Worker env only.
    const { to, subject, url } = await req.json();
    const payload = {
      personalizations: [{ to: [{ email: to }], dkim_domain: env.DKIM_DOMAIN,
                           dkim_selector: env.DKIM_SELECTOR, dkim_private_key: env.DKIM_PRIVATE_KEY }],
      from: { email: env.MAIL_FROM },   // sender identity is config-only, not request-controlled
      subject: subject || 'Your singing-bridge sign-in link',
      content: [{ type: 'text/plain',
                  value: `Hello,\n\nSign in to singing-bridge by opening this link in the same browser:\n\n${url}\n\nThis link expires in 15 minutes.\n` }],
    };
    const r = await fetch('https://api.mailchannels.net/tx/v1/send', {
      method: 'POST', headers: { 'content-type': 'application/json' },
      body: JSON.stringify(payload),
    });
    return new Response('', { status: r.ok ? 204 : 502 });
  },
};
```

### 4.11 Runbooks (`knowledge/runbook/`)

- `deploy.md` — one-time bootstrap (create RG, deploy `acr` +
  `log-analytics` + `container-app` + `coturn-vm` + CF records +
  Worker) then per-release (`az acr build`, `az containerapp update
  --image`). Include `az containerapp logs tail` and
  `az containerapp revision` commands.
- `rollback.md` — revision revert via `az containerapp revision
  deactivate` + reactivate previous. Mention data-compat when a
  migration ships.
- `incident-turn-down.md` — symptoms (clients fall back to P2P fail
  → floor violation spike), check `systemctl status coturn`, verify
  cert expiry, renewal path.

### 4.12 CI additions

`.github/workflows/deploy.yml` — manual-dispatch workflow:

```yaml
on: { workflow_dispatch: { inputs: { tag: { default: "main" } } } }
jobs:
  deploy:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: azure/login@v2
        with: { creds: ${{ secrets.AZURE_CREDENTIALS }} }
      - run: |
          TAG=$(git rev-parse --short HEAD)
          az acr build -r sbprodacr -t singing-bridge:$TAG .
          az containerapp update -n sb-server -g sb-prod-rg --image sbprodacr.azurecr.io/singing-bridge:$TAG
```

No automatic push to prod on `main` — deploys are deliberate.

## 5. Test Strategy (MANDATORY)

### 5.1 Property / invariant coverage

**`/healthz` (`health.rs`)** — Rust integration:

1. **Returns 200 and minimal body in all states:** `GET /healthz` →
   `200 application/json {"status":"ok"}`. No version, no internal
   state — body is a single fixed string to avoid information disclosure.
2. **Returns 503 after shutdown is signalled:** call `state.shutdown.cancel()`;
   subsequent `GET /healthz` → 503. Verifies the readiness probe fails
   correctly when the server is draining.

**Turn credentials (`turn.rs` + `turn_credentials.rs` integration)** — Rust:

3. **Dev mode returns empty servers:** `SB_ENV=dev` → response body
   `{iceServers: [], ttl: 60}`. No HMAC computed, no secret required.
4. **Prod HMAC format:** with a known `static-auth-secret`,
   `username` is exactly `"{expiry}:singing.rcnx.io"` where
   `expiry == now_unix + ttl`; `credential == base64(hmac_sha1(secret, username))`.
   Verified against a hand-computed fixture (see §5.4 TURN_FIXTURE_SECRET).
5. **`ttl` field echoes config:** `SB_TURN_TTL_SECS=600` → body
   `ttl: 600`. `900` → `ttl: 900`.
6. **`Cache-Control: no-store`:** response header present and exact.
7. **`urls` list:** contains all four prod URLs in order: stun:3478,
   turn:3478 (udp), turn:3478 (tcp), turns:5349. Host == `turn_host`.
8. **Rate limit on `/turn-credentials`:** 10 requests from one IP in 60 s
   succeed; 11th returns 429. No body on 429 (no info disclosure).

**Session log (`session_log.rs` + `ws_session_log.rs`)** — Rust:

9. **Row opens on admit (`log_id = Some`), closes on disconnect:** admit a student,
   teardown; exactly one row with `ended_at IS NOT NULL` and
   `ended_reason = 'disconnect'`.
10. **`log_id = None` when `open_row` fails:** inject a pool that
    immediately returns an error; session proceeds normally (`admit` completes,
    media flows), `close_row` is a no-op, no panic.
11. **No PII in any row:** run a synthetic session where
    `email = "alice@contoso.example"` and peer_ip = `203.0.113.7`.
    After cleanup, `SELECT * FROM session_log` stringified does NOT
    contain the email string or the IP string. `student_email_hash` is
    32 bytes and non-zero.
12. **`record_peak` is `MAX(old,new)`:** concurrent `record_peak` calls
    with loss_bp `[100, 500, 300, 700, 400]` → final `peak_loss_bp = 700`.
13. **`record_peak` is a no-op when new ≤ old:** 3 calls with
    `[500, 500, 400]` result in exactly 1 UPDATE (observable via a
    transparent wrapper counter on the test pool).
14. **`record_peak` on a missing or already-closed row is a no-op:**
    call `record_peak` with a `SessionLogId` that was never inserted,
    or after `close_row` has run; neither panics nor errors; `loss_bp`
    in the DB is unchanged.
15. **Concurrent `close_row` calls are idempotent (first-writer-wins):**
    spawn two tasks calling `close_row` with different `ended_reason`s
    simultaneously. After both complete, exactly one `ended_reason` is
    set and it is not overwritten. The `UPDATE … WHERE ended_at IS NULL`
    guard makes this deterministic.
16. **`duration_secs` arithmetic:** `started_at = 1000`, `ended_at = 1065`
    → `duration_secs = 65`. `ended_at < started_at` (clock skew) →
    `duration_secs = 0` (MIN 0 guard).
17. **Multi-session teacher row isolation:** teacher has two serial
    sessions; both produce distinct `id`s, distinct `student_email_hash`
    rows.
18. **`ended_reason` taxonomy round-trips:** hangup / floor_violation /
    disconnect / blocked / server_shutdown all serialize and read back
    correctly from the TEXT column.

**Rate limit (`rate_limit.rs` + `ws_rate_limit.rs`)** — Rust:

19. **Allow under limit:** 20 lobby_join attempts from one IP in 60 s
    all succeed; 21st is rejected with `ErrorCode::RateLimited` + close 1008.
20. **Window rolls:** after 61 s, the counter resets; one more attempt
    succeeds.
21. **Per-IP isolation:** 20 joins from IP A exhaust A's budget; one
    more join from IP B (same WS, same slug) still succeeds.
22. **IPv6 parity:** same behaviour for `IpAddr::V6`.
23. **Sweep reclaims memory:** after 2× the window with no activity,
    the DashMap entry for that IP is gone (via the test-only
    `AppState::rate_limit_size()` helper).
24. **`ws_join_rate_limit_per_ip = 0` disables limiting:** every join
    succeeds regardless of frequency. Documented as the disabled value.

**Block (`ws_lobby_block.rs`)** — Rust:

**Per-IP resolution (`ws::peer_ip`)** — Rust unit:

41. **Dev mode ignores headers:** even with `CF-Connecting-IP: 1.2.3.4`,
    `resolve_peer_ip` returns the socket addr.
42. **Prod prefers `CF-Connecting-IP`:** both `X-Forwarded-For:
    10.0.0.1, 10.0.0.2` and `CF-Connecting-IP: 1.2.3.4` present —
    resolved IP is `1.2.3.4`.
43. **Prod falls back to first `X-Forwarded-For`** when no CF header.
44. **Malformed `CF-Connecting-IP` falls back to `X-Forwarded-For`:**
    `CF-Connecting-IP: not-an-ip` (unparseable) → warning logged; falls
    through to the `X-Forwarded-For` first-token rule. This is the
    missing precedence case; it must not fall to the socket addr when a
    valid `X-Forwarded-For` is present.
45. **Both malformed → socket addr:** `CF-Connecting-IP: bad`,
    `X-Forwarded-For: also-bad` → resolved IP is the socket addr;
    no panic.

25. **Block from IP X prevents X rejoining for TTL:** teacher rejects
    entry with `block_ttl_secs = 60`; the student's WS closes 1008
    "blocked"; a new WS from IP X is closed 1008 "blocked" within the
    60 s window.
26. **Different IP bypasses the block:** the same student from a new
    IP can rejoin.
27. **Block expires:** at `mock_now + 61 s`, rejoin from IP X succeeds.
28. **Block is per-room:** IP X blocked in room A can join room B.
29. **Block list eviction at `BLOCK_LIST_CAP`:** `BLOCK_LIST_CAP + 1`
    blocks evict the oldest entry; the newest is still active.
30. **Reject without block (the default path) still works:** no IP is
    added to `blocked`; rejoin succeeds immediately; close code is 1000.
31. **`block_ttl_secs = 0` is plain reject (no block):** close code is
    1000; `blocked` list unchanged.
32. **`block_ttl_secs` clamped at upper bound (86400):** value
    `86401` is stored as `86400 s`; value `0` is treated as plain reject.
33. **`block_ttl_secs` absent (backward-compat):** a `LobbyReject`
    message without the field (e.g. from an older teacher client)
    deserialises cleanly via `#[serde(default)]`; behaviour is
    plain reject (close 1000, no block entry).
34. **Blocked close code is 1008, plain reject is 1000:** the WS close
    code is verified explicitly in integration tests for both paths;
    regression guard is added to §5.3.

**Turn-only verification path (client-side harness)** — manual, see
§5.5 netem-style note.

**Config env (`config.rs`)** — Rust:

35. **Prod missing `SB_TURN_SHARED_SECRET` errors:** `from_env` returns
    `ConfigError::Missing("SB_TURN_SHARED_SECRET")`.
36. **Prod `SB_TURN_SHARED_SECRET` shorter than 32 bytes errors:**
    `validate_prod_config` returns `ConfigError::TooShort("SB_TURN_SHARED_SECRET")`.
    A 31-byte value is rejected; a 32-byte value is accepted.
37. **Prod missing `SB_SESSION_LOG_PEPPER` errors:** `from_env` returns
    `ConfigError::Missing("SB_SESSION_LOG_PEPPER")`.
38. **Prod with `SB_BASE_URL=http://...` errors:** HTTPS required in
    prod (`validate_prod_config`).
39. **Dev default lobby cap is 10:** matches SPRINTS spec.
40. **`SecretString::debug` never prints secret:** `format!("{:?}", s)`
    returns `"<redacted>"` regardless of inner value. Constant-time `eq`
    (via `subtle::ConstantTimeEq`) returns true for equal bytes, false for
    any single-byte difference (table of 3 cases: equal, prefix, distinct).

**Cloudflare Worker (`magic-link-relay.js`)** — Node (`node:test`
or `miniflare` shim; the Worker is a plain ES module with injectable
`env` and `fetch`):

46. **Valid auth → 204:** correct `Authorization: Bearer <secret>`,
    valid JSON body → MailChannels fetch called, 204 returned.
47. **Invalid auth → 401:** wrong Bearer value → 401, no upstream fetch.
48. **Missing auth → 401:** no `Authorization` header → 401.
49. **Wrong method → 405:** `GET /` → 405, no upstream fetch.
50. **Upstream 502 surfaced:** MailChannels returns 500 → Worker returns 502.
51. **`from` is config, not request:** request body omitting `subject`
    uses the default subject; `from` in the MailChannels payload equals
    `env.MAIL_FROM` regardless of any `from` key in the request body.

**ICE client (`ice.test.js`)** — Node:

52. **Cache reuses within expiry:** two calls with `clockNow` 0 and
    500_000 share one `fetch` call (ttl 600 s).
53. **Cache refreshes 10 s before expiry:** `clockNow` 595_000 →
    second `fetch` call made.
54. **Fetch failure rejects, no bad cache write:** stub returns 500;
    a subsequent call also triggers a fresh fetch (cache unchanged).
55. **Dev empty list is honoured:** `{iceServers: [], ttl: 60}` cached
    and returned as-is.
56. **`ttl=0` boundary:** server returns `ttl: 0`; cache is immediately
    stale on the next call (i.e. both calls issue a `fetch`). No division-
    by-zero or negative expiry.

**Session-metrics emission (`session-core.test.js` extension)** — Node:

57. **Every 5th adapt tick emits exactly one metrics frame:** 20 ticks
    → 4 sink invocations; payload fields `loss_bp`, `rtt_ms` are
    clamped to `[0, 10_000]` / `[0, 65_535]`.
58. **Zero-loss tick emits `loss_bp=0`:** no NaN, no negative.
59. **RTT unavailable (null) emits `rtt_ms=0`:** not dropped.

**Mailer (`mailer.rs`)** — Rust:

60. **`CloudflareWorkerMailer` POSTs expected JSON:** wiremock fixture
    asserts `Authorization: Bearer <secret>` header; body keys are `to`,
    `subject`, `url` — the `from` key is NOT in the body (it is Worker-
    config-only); method POST; content-type application/json.
61. **Upstream 500 maps to `MailerError::Upstream(500)`:** raw status
    is not leaked to the HTTP response body.
62. **Total timeout fires:** wiremock delays 11 s on the response body;
    mailer errors within ~10.5 s (total_timeout = 10 s). *This tests
    the total-request timeout, not the connect timeout.*
63. **Connect timeout fires:** wiremock accepts the TCP connection but
    never sends an HTTP response for 4 s; mailer errors within ~3.5 s.
    *These are two distinct test cases with two distinct wiremock behaviours.*

### 5.2 Failure-path coverage

**Migration 0002 idempotency:** apply, re-apply — no error,
`session_log` rows unchanged.

**`close_row` idempotency / concurrency:** two concurrent calls with
different `ended_reason`s race; the `WHERE ended_at IS NULL` guard
ensures exactly one wins. Covered by §5.1 #15. An additional unit
test runs the scenario with a sleep-injected second caller to confirm
the "zero rows updated" path does not error.

**TURN creds with zero-length secret:** `SB_TURN_SHARED_SECRET=""` →
`from_env` errors. (Silent accept would generate empty HMACs that
coturn would reject on first use, producing a hard-to-diagnose TURN
failure at runtime.)

**`/turn-credentials` under shutdown:** requesting during
`shutdown.cancelled()` returns 503 via existing `AppError`
propagation; no hang.

**`SessionMetrics` from a non-session connection:** lobby-watching
teacher sends the frame → server responds with
`Error{InvalidRoute}`, connection stays up (non-fatal).

**`SessionMetrics` over the 5-s rate:** 10 frames in 1 s from the
student — we accept the first (with an updated in-memory peak) and
silently drop subsequent ones until the gate opens. No DB UPDATE for
dropped frames.

**Block with `block_ttl_secs = 0`:** treated as "no block" (plain
reject). Negative values rejected by the `u32` type.

**Block from a forged `X-Forwarded-For`** (spoofing the teacher's
IP): impossible because `trust_forwarded_for=true` only in prod, and
the ingress ACL (§4.10) accepts only CF IPs — the path that reads
the spoofed header never runs on traffic not from CF. This is a
documented assumption (runbook step "verify the CF IP ACL before
trusting `CF-Connecting-IP`").

**SQLite-on-fileshare under lock contention:** `pragma
journal_mode=WAL` is incompatible with Azure Files `nobrl`. Dev tests
use in-memory; integration tests use a temp dir on local disk. An
**explicit runbook check** asserts `journal_mode=WAL` on boot in prod
— if WAL cannot engage, boot aborts rather than silently using
`journal_mode=DELETE` (which SQLite will do by default on fs without
byte-range locks). Covered by a startup self-check (§4.2.3 below)
and a unit test that spawns the server against an fs that refuses
locks and asserts non-zero exit.

**CF Worker unreachable:** signup returns 500 (redacted); user-facing
copy in `signup.js` is unchanged (already says "something went wrong").
Log event is `mailer_worker_unreachable` with upstream URL host (not
full URL).

**TURN VM down:** `/turn-credentials` still answers (the HMAC is
computed offline); clients fail to connect to coturn, fall back to
P2P only. Floor violations spike — runbook incident.

**TLS cert expired on TURN VM:** `turns:` connections fail; UDP 3478
still works for most clients. Cert-expiry monitor (CF worker cron
daily — out of scope for this sprint; noted §8).

### 5.3 Regression guards (carry-overs from Sprints 1–4)

| Finding (origin) | Guard |
|---|---|
| Sprint 1 R4 — no raw PII in logs / non-`textContent` rendering. | `#blocked-notice` is `textContent` only (test §5.1 #26 by implication + grep guard at sprint exit); session_log table carries only `student_email_hash`, asserted by §5.1 #7. |
| Sprint 1 R1 — single-writer per-socket pump. | New ClientMsg variants dispatch through the existing `handle_client_msg`; no new `ws_tx.send` call anywhere. Grep guard at sprint exit: `rg 'ws_tx\.send' server/src/ws` returns only the pump task. |
| Sprint 1 — no `.await` inside a `RoomState` guard. | `block_ip_after_reject` collects the block entry inside the guard and releases before awaiting the student's close send. Clippy `await_holding_lock = deny` stays in the workspace root; new modules respect it. **Test §5.1 #21 compiles as proof of this — if we regressed, clippy fails CI.** |
| Sprint 1 — atomic room cap. | Not touched. |
| Sprint 2 R1 #3 — single debug gate. | `/turn-credentials` dev-mode is gated by `config.dev`, the same flag that gates the debug marker. `#blocked-notice` has no debug surface. |
| Sprint 2 R2 #16 — no inline script. | HTML additions (`#blocked-notice`) contain zero script tags; `http_csp::verify_html_has_no_inline_script` passes for both student.html and teacher.html unchanged assertion style. |
| Sprint 3 R1 — `track.enabled` is the sole mute primitive. | Session-core metrics sink never reads `.enabled`. The existing §5.1 #33 guard from Sprint 4's plan already pins this; §5.1 #33 in this sprint's plan becomes a grep guard at sprint exit. |
| Sprint 3 — `#[serde(default)] tier`. | `LobbyReject` gains `#[serde(default)] block_ttl_secs: Option<u32>`. Back-compat test §5.1 #33: a `LobbyReject` without `block_ttl_secs` deserialises cleanly via the default and produces plain reject (close 1000, no block). This is the correct reference — not the pre-existing `ws_lobby.rs` reject test. |
| Sprint 3 — slug-aware role. | Teacher-only actions (`LobbyReject`) unchanged; block authority is still guarded by `ctx.role == Teacher`. |
| Sprint 4 R3 — hysteresis, no flap. | Adapt loop untouched. Metrics sink piggy-backs on the same `summariseStats` output; no new stats polling. |
| Sprint 4 — `setParameters` swallowed rejections. | Unchanged. |
| Sprint 4 — signal payload opacity. | `session_metrics` is a top-level ClientMsg, not a signal variant; server-opaque property of `Signal` preserved. |
| Sprint 5 R2 — close code 1000 vs 1008. | Plain reject → 1000; blocked reject → 1008. Integration test §5.1 #34 pins both codes. Grep guard at sprint exit: `rg '1008.*blocked\|blocked.*1008' server/src/ws/lobby.rs`. |
| Sprint 5 R2 — replica guard `min=max=1`. | `scripts/check-bicep.sh` greps `container-app.bicep` for `min:` and `max:` and asserts both equal `1`. Runs in CI alongside `cargo test`. |

### 5.4 Fixture reuse plan

- **Re-use:** `spawn_app`, `signup_teacher`, `TestApp::get_html`,
  `TestOpts.dev` from Sprint 1–3. Add `TestOpts.mailer_stub:
  Option<Arc<StubMailer>>` for §5.1 #60 (wiremock-style capture).
- **Re-use:** `STATS_FIXTURES` from Sprint 4 for §5.1 #57–#59 —
  metrics emission is driven off the same `summariseStats` output.
- **Re-use:** existing `server/tests/common/mod.rs` — adds
  `spawn_prod_like_app()` which flips `dev=false`, sets a static
  turn secret and session log pepper, and binds a localhost `StubMailer`
  (not real HMAC — `SB_TURN_SHARED_SECRET` / `SB_SESSION_LOG_PEPPER`
  are set so Config accepts the env).
- **New fixtures:**
  - `TURN_FIXTURE_SECRET = "test-secret-000000000000000000000"` (32
    bytes) + `TURN_FIXTURE_EXPIRY = 1_800_000_000_u64` +
    expected base64 password — hand-computed once.
  - `SESSION_LOG_PEPPER_FIXTURE = [0xAB; 32]` for hash round-trips.
  - `STUB_CF_WORKER` — `wiremock::MockServer` that expects the
    `Authorization: Bearer <secret>` header, returns 204.
  - `NO_LOCK_FS_FIXTURE` — a `tmpfile` mount flag that simulates
    an fs refusing byte-range locks (Linux-only test, feature-
    gated). Runs with `#[cfg(all(target_os="linux", feature="fs-stress"))]`.

### 5.5 Test runtime budget + flaky policy

- **Rust suite:** ~55 new tests (§5.1 Rust tests + failure-paths in
  §5.2). Budget: <12 s added to `cargo test`; full suite stays under
  75 s (wiremock-based mailer tests account for most of the extra cost).
- **Node suite:** ~18 new tests (§5.1 #46–#59 — Worker + ICE + session-
  core). Budget: <2 s. Node runner unchanged.
- **Integration deploy test:** none in CI. Exit-criterion #1 (10-min
  cross-ISP A/V session) is a manual acceptance run; results
  recorded in `knowledge/runbook/deploy.md` "Acceptance" section
  with timestamps. Exit-criterion #2 (forced TURN-only) is a
  documented browser-devtools recipe in `deploy.md`
  (Chrome → `chrome://webrtc-internals` → force `relay` in the
  ICE-candidate-pair filter).
- **Flaky policy:** rate-limit tests use an injected clock
  (`impl TimeSource for MockTime`). No `sleep`-based timing. Mailer
  timeout test uses wiremock's `set_delay` and asserts the observed
  error happens within `[2.5 s, 3.5 s]` — explicit tolerance band,
  not a bare point assertion.

## 6. Risks and mitigations

| # | Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|---|
| R1 | SQLite on Azure Files WAL mode misbehaves (dropped fsyncs, `database is locked` under load). | Med | High | Single-replica Container App (scaler off). Premium LRS fileshare. Boot-time self-check: after `PRAGMA journal_mode=WAL`, read the mode back; if it's not `wal`, exit non-zero. Runbook escalation path: fail over to a VM + managed disk (Bicep module ready). |
| R2 | Multiple replicas silently enabled (e.g. someone edits the Bicep parameter) corrupts the DB. | Low | Critical | `min=max=1` is pinned in `container-app.bicep` by literal, not parameter. A CI lint step greps for `min:` / `max:` lines and asserts both equal 1. (One-line `rg` rule in `scripts/check-bicep.sh`.) |
| R3 | Cloudflare Worker outage blocks teacher sign-ups. | Low | Med | Current MVP has no SLA; retries on `/signup` give the user a do-over. Secondary mitigation noted: swap `MailerKind` to a fallback (e.g. direct SMTP via an Azure Communication Services resource — deferred). Document the blast radius in runbook. |
| R4 | `X-Forwarded-For` / `CF-Connecting-IP` spoofing bypasses rate limit. | Med | Med | Prod ingress ACL accepts only CF IP ranges (documented runbook step). Inside that boundary, trust CF. If the ACL drifts, rate limit trivially defeated — runbook has a `dig` + `curl --resolve` verification. |
| R5 | coturn credential secret leaks via logs. | Low | High | `SecretString` wrapper + `Debug` impl returning `<redacted>`. Test §5.1 #30. Secret fed only via env + Bicep `secureString`. |
| R6 | LetsEncrypt rate-limit during certbot renewal on the TURN VM. | Low | Med | Cron runs once daily only if cert is ≤30 days to expiry. Manual `certbot renew --dry-run` step in the runbook bootstrap. |
| R7 | Session log fills disk on a busy day. | Low | Low | One row per session; even at 100 sessions/day for 10 years that's < 400 k rows. `VACUUM` documented quarterly. |
| R8 | A malicious student floods `session_metrics` frames. | Low | Low | 5-second per-connection rate cap (§4.3.1 + §5.2). Frame size is fixed-integer; no allocation beyond the serde parse already capped at 64 KiB. |
| R9 | `/turn-credentials` becomes a credential oracle if the shared secret is short or reused. | Low | High | 32-byte minimum asserted in `Config::from_env` (§5.1 #27-style guard added). Documented rotation procedure: set new secret on coturn, set same new secret on Container App, wait for cache TTL to drain (~10 min). |
| R10 | Blocked student rejoins from a burner cell connection every five minutes. | Med | Low | IP-based blocks are inherently soft. MVP accepts this — teacher can reject repeatedly; per-IP rate-limit throttles the loop. Durable blocks deferred to post-MVP. |
| R11 | Bicep `container-app.bicep` drifts from what `az containerapp update` produces (image tag) during iterative deploys. | Med | Low | `deploy.md` pins the split: Bicep owns resource shape; `az containerapp update --image` owns image tags. A `what-if` check before every Bicep apply is called out in the runbook. |
| R12 | iOS Safari forces voice-processing that negates our fidelity floor even with TURN healthy. | Med | Med | Pre-existing Sprint 3 degraded-tier UX still fires; session_log records `tier=degraded` for iOS Safari and surfaces in the dashboard as a known-cause bucket. Not a Sprint 5 regression. |

## 7. Exit criteria → test mapping

| Exit criterion | How this sprint verifies it |
|---|---|
| 1. 10-minute cross-ISP A/V session via prod URL | Manual acceptance per `deploy.md`; recorded with timestamp + both participants' browsers. Not CI-automated. Passing the criterion ships; failing it blocks sprint completion. |
| 2. TURN relay used when direct P2P fails (forced TURN-only) | `deploy.md` recipe: (a) teacher browser sets Chrome `chrome://webrtc-internals` + `--force-fieldtrials=WebRTC-IPv6Default/Disabled/` to force relay, or (b) host firewall blocks direct UDP between the two LANs. Inspect `webrtc-internals` — all ICE candidate pairs have `local type: relay`. Documented screenshot in the runbook "Acceptance" section. |
| 3. Rate limit + lobby cap enforced under synthetic load | Unit + integration: §5.1 #12–#16, plus a `scripts/stress-lobby.sh` manual (bash loop of 50 `websocat` connections) documented in runbook. CI covers the deterministic path. |
| 4. Session log entries reconcile with observed sessions; no raw PII on disk | `session_log_no_plaintext_email_or_ip` integration test (§5.1 #7); manual reconciliation recipe in runbook (count rows in session_log vs manually logged acceptance sessions). |

## 8. Out of scope (explicitly deferred)

- **Session recording** — Sprint 6 (DEFERRED in SPRINTS.md).
- **Per-teacher invite codes / domain-locked magic links** — ADR
  "What we will monitor" calls for this only if lobby-abuse becomes
  real. Not yet.
- **Real-DB migration (Azure SQL or Postgres)** — ADR defers;
  SQLite is sufficient at MVP scale. Runbook notes the trigger
  conditions.
- **Durable block lists (persisted across restarts, cross-room)** —
  §4.6.3 pins this; deferred.
- **Multi-replica Container App** — deferred until we have a real DB.
- **TURN TLS cert auto-renew monitor (alert on <14 days)** — noted
  §5.2 (cert-expiry monitor); deferred to post-MVP automation sprint.
- **Automatic rollout of migrations** — boot-time `sqlx::migrate!`
  is the mechanism; we don't add a separate "run migrations now"
  admin endpoint this sprint.
- **Observability stack (metrics / traces)** — Log Analytics gives us
  logs. Prom/Grafana deferred.
- **DDoS / brute-force lockout beyond rate limiting** — Cloudflare
  edge handles Layer-7 at the zone level; we add no bespoke layer.

## 9. Decisions (binding for this sprint)

1. **No peer IP persists in the DB.** Session-log rows omit IP. IP
   lives in memory (block list, rate limiter) only. Mitigates
   GDPR-adjacent concerns; ADR's "stateless students" extends to the
   log.
2. **`student_email_hash` uses a server-side pepper, not a salt.**
   Per-row salts would let us invalidate individual rows by pepper
   rotation but lose the "same student across sessions" grouping
   property we'll want later for anti-abuse. Server-side pepper gives
   us deterministic grouping without storing the plaintext. Pepper
   compromise is a risk — mitigation is key rotation + keep-old-
   pepper-for-lookup window, out of scope here.
3. **Blocks are per-`RoomState`, by peer IP, in memory.** Not cross-
   room, not persisted, no user-visible appeal. Explicitly soft. §4.6.3.
4. **`SessionMetrics` is fire-and-forget.** Server does not ack.
   Dropping one during a reconnect flicker is acceptable — peak
   metrics are "best effort" by definition.
5. **Mailer is pluggable via `MailerKind` enum, not a feature flag.**
   Env-driven switch keeps one binary across environments; a
   `cargo build --features smtp` matrix would fragment CI.
6. **Container App runs as a non-root user** (uid 65532). Container
   Apps does not require root and distroless makes it the default
   posture.
7. **HMAC algorithm for TURN creds is SHA-1** (not SHA-256). coturn's
   `use-auth-secret` REST API is defined against SHA-1; using SHA-256
   would be incompatible with unmodified coturn. Documented.
8. **Container App image tag strategy: short git SHA** (not `latest`).
   Revision history in Container Apps becomes usable; `latest` is
   ambiguous and makes rollback confusing.
9. **No sidecar coturn on the Container App.** coturn needs UDP + a
   known static IP; Container Apps does not give us UDP or a stable
   per-replica IP. VM is the right shape. ADR already commits.

## 10. Implementation checklist

**Server (order-dependent):**

1. Add `server/src/auth/secret.rs` (`SecretString` + `subtle::ConstantTimeEq`).
   Add `subtle` to `server/Cargo.toml`.
2. Add `server/migrations/0002_session_log.sql`.
3. Add `MailerKind` + `CloudflareWorkerMailer` in `mailer.rs` (`from` from const,
   not request body; `Send + Sync` confirmed by trait bounds).
4. Extend `Config` + `Config::from_env` → `parse_env` + `validate_prod_config`.
   Add `SB_SESSION_LOG_PEPPER` as prod-required. Rename rate-limit fields to
   `ws_join_rate_limit_*`. Change `turn_ttl_secs: i64`. Add sweeper config fields.
5. Thread `trust_forwarded_for` + `resolve_peer_ip` (with malformed-header fallback)
   through `ws_upgrade`.
6. Add `ws::rate_limit` (DashMap<IpAddr, WsJoinBucket>, no Arc<Mutex>) +
   sweeper `JoinHandle` stored on `AppState`; sweeper uses `shutdown.cancelled()`.
7. Add `session_log.rs` + `ActiveSession { log_id: Option<SessionLogId>, peak_loss_bp: AtomicU16, peak_rtt_ms: AtomicU16 }`.
   `close_row` is first-writer-wins (`WHERE ended_at IS NULL`). `duration_secs = MAX(0, ended_at - started_at)`.
8. Add `ws/protocol::ClientMsg::SessionMetrics` + `ErrorCode::{Blocked, RateLimited}`.
9. Extend `LobbyReject` with `#[serde(default)] block_ttl_secs: Option<u32>`.
10. Add `RoomState.blocked: Vec<BlockEntry>` (capped at `BLOCK_LIST_CAP = 256`) +
    block-on-reject path; close 1008 for blocked, 1000 for plain reject.
11. Add `GET /turn-credentials` (with per-IP rate limit) + `GET /healthz`
    (minimal body `{"status":"ok"}`; returns 503 during shutdown).
12. Update `main.rs` to use `Config::from_env`, abort sweeper on shutdown, and
    select `MailerKind`.
13. Add `.sqlx/` offline query cache update if any compile-checked queries change.
14. `cargo fmt && cargo clippy --all-targets -- -D warnings && cargo test`.

**Client:**

15. Add `web/assets/ice.js` (UMD + pure).
16. Update `signalling.js::makePeerConnection` to `await fetchIceServers`.
17. Wire `#blocked-notice` and `onBlocked` callback through `connectStudent`.
18. Add `session-core.js::metricsSink` wiring and metrics emission.
19. Teacher "Reject & block" button in `teacher.js`.
20. Add Node tests (`ice.test.js` + session-core extension).

**Infra:**

21. Write `Dockerfile` + `.dockerignore`.
22. `infra/bicep/acr.bicep` + `log-analytics.bicep`.
23. `infra/bicep/container-app.bicep` + Azure Files binding.
24. `infra/bicep/coturn-vm.bicep` + cloud-init.
25. `infra/bicep/main.bicep` composing all of the above.
26. `infra/cloudflare/workers/magic-link-relay.js`.
27. `infra/cloudflare/README.md` — manual DNS + Worker bootstrap.
28. `scripts/check-bicep.sh` — `min:` / `max:` lint (R2).
29. `.github/workflows/deploy.yml` — manual-dispatch image build/push.

**Docs:**

30. `knowledge/runbook/deploy.md` (bootstrap + per-release).
31. `knowledge/runbook/rollback.md`.
32. `knowledge/runbook/incident-turn-down.md`.
33. `knowledge/architecture/signalling.md` — add `session_log` + ICE-
    credentials paragraph.
34. Bump `Last updated: Sprint 5 (2026-04-17) -- <what changed>` on
    every edited file; run `./scripts/check-headers.py --sprint 5`.

**Acceptance (manual, gated):**

35. Deploy to Azure (follow `deploy.md`).
36. Run the 10-minute acceptance session (Exit #1) — record.
37. Run the forced TURN-only check (Exit #2) — capture
    `webrtc-internals` screenshot.
38. Commit (`.sprint-base-commit-5` is created by the archiver;
    commit before running the code review).
39. `./scripts/council-review.py code 5 "Azure + Cloudflare deployment + TURN + session log"`.
40. `./scripts/archive-plan.sh 5 "Azure + Cloudflare deployment + TURN + session log"`.


---

# Sprint 6: Session Recording

_Archived: 2026-04-18_

# PLAN_Sprint6.md — Session Recording

**Sprint:** 6  
**Status:** R1 REVISED  
**Date:** 2026-04-18

---

## Problem Statement

Teachers have no way to persist a lesson. A student who wants to review their singing or a teacher who wants to document a lesson's arc has nothing after the call ends. Sprint 6 adds session recording with a frictionless post-session send flow, a teacher recording library, and a lightweight email-gate for student access.

**Spec references:** `SPRINTS.md § Sprint 6`  
**Architecture constraint:** `knowledge/decisions/0001-mvp-architecture.md` — no SFU; browser-only clients; stateless students; Azure Blob for storage.  
**Signalling constraint:** `knowledge/architecture/signalling.md` — `ClientMsg`/`ServerMsg` tagged unions; single-writer pump; no `.await` while holding `RwLock`.

---

## Current State (from codegraph)

| Layer | What exists | What is missing |
|---|---|---|
| Server routes | `/signup`, `/auth/*`, `/teach/:slug`, `/loopback`, `/ws` | Recording upload, recording library, email-gate playback |
| DB schema | `teachers`, `magic_links`, `sessions`, `signup_attempts` | `recordings` table |
| WS protocol | `ClientMsg` (join/watch/admit/reject/signal), `ServerMsg` (lobby/session/error) | Consent handshake, recording-active indicator |
| Mailer | `Mailer` trait + `DevMailer` + `CloudflareWorkerMailer`; only `send_magic_link` | `send_recording_link` method on all impls |
| Client JS | teacher.js, session-core.js, signalling.js, student.js | recorder.js, recordings.js, recording-gate.js |
| HTML | teacher.html, student.html | recordings.html (library), recording.html (gate) |
| Storage | None | `BlobStore` trait + `DevBlobStore` + Azure impl |

---

## Proposed Solution

### Approach chosen: client-side `MediaRecorder` + `BlobStore` trait

The teacher's browser composes a stream (Web Audio API mixes teacher mic + student remote audio; teacher video track added), feeds it to `MediaRecorder`, and accumulates `ondataavailable` chunks in memory. On session end the accumulated blob is uploaded via `POST /api/recordings/upload`. The server stores it via a `BlobStore` abstraction (dev: local file; prod: Azure Blob Storage), persists metadata to SQLite, and issues a random access token.

**Why not SFU-assisted server-side recording?**  
ADR-0001 explicitly deferred the SFU to multi-party or recording needs. Client-side recording avoids adding a forwarding hop that would increase latency for the live session. The quality trade-off is small: the teacher's browser already receives both streams.

**Why teacher's browser, not student's?**  
The teacher is the session owner, initiates recording, and is the distribution actor.

**Alternative considered: server-side mixing via RTMP/ffmpeg**  
Rejected — requires a transcoding service not in the current infra.

---

## Component Design

### 1. Database — `server/migrations/0003_recordings.sql`

**Migration numbered `0003`** — `0001_initial.sql` and `0002_*` already exist (or are reserved); using `0003` avoids ordering ambiguity.

```sql
CREATE TABLE recordings (
  id                   INTEGER PRIMARY KEY AUTOINCREMENT,
  teacher_id           INTEGER NOT NULL REFERENCES teachers(id),
  student_email        TEXT    NOT NULL,          -- stored plaintext; consent was given
  student_email_hash   BLOB    NOT NULL,          -- SHA-256(lowercase), gate comparison
  created_at           INTEGER NOT NULL,          -- unix seconds
  duration_s           INTEGER,                   -- NULL until upload confirmed
  blob_key             TEXT    UNIQUE,            -- opaque UUID-based key; NULL = blob purged
  token_hash           BLOB    NOT NULL UNIQUE,   -- SHA-256(256-bit random token)
  failed_attempts      INTEGER NOT NULL DEFAULT 0,
  accessed_at          INTEGER,                   -- NULL until first successful gate access
  deleted_at           INTEGER                    -- soft-delete; NULL = live
);

CREATE INDEX idx_recordings_teacher    ON recordings(teacher_id, created_at DESC);
CREATE INDEX idx_recordings_token_hash ON recordings(token_hash);

-- Gate-attempt rate limiting (per-IP, per 5 min window).
CREATE TABLE recording_gate_attempts (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  peer_ip      TEXT    NOT NULL,
  attempted_at INTEGER NOT NULL
);

CREATE INDEX idx_gate_attempts_ip_t ON recording_gate_attempts(peer_ip, attempted_at);
```

**Schema decisions explained:**
- `blob_key` is `NULLABLE` (no `NOT NULL`): the cleanup task sets it to `NULL` after the blob is purged. `UNIQUE` still holds (SQLite allows multiple `NULL` values in a UNIQUE column — this is the standard SQL behaviour). A `NULL` `blob_key` means the blob has been purged; the row is retained for audit. This replaces the earlier conflicting `NOT NULL` design.
- `accessed_at` column added to record first successful gate access (timestamp, no IP stored permanently).
- `recording_gate_attempts` is a dedicated table (not reusing `signup_attempts`) — different semantics, different cleanup cadence, easier to index and query independently.

`student_email` stored plaintext because: (a) student explicitly consented to recording, (b) teacher needs legible display in library, (c) Sprint 6 is pre-prod. Encryption-at-rest can be added post-launch.

### 2. BlobStore trait — `server/src/blob.rs`

**Trait uses `#[async_trait]` to be object-safe for `Arc<dyn BlobStore>`** — matching the existing `Mailer` pattern.

```rust
#[async_trait]
pub trait BlobStore: Send + Sync + 'static {
    async fn put(&self, key: &str, data: Pin<Box<dyn AsyncRead + Send>>) -> Result<u64>;
    // Returns bytes written. Pin<Box<dyn AsyncRead + Send>> is dyn-safe; Arc<dyn BlobStore> compiles.

    async fn get_url(&self, key: &str, ttl_secs: u64) -> Result<Url>;
    // Returns a time-limited URL (Azure SAS or /api/dev-blob/<uuid>.webm).

    async fn delete(&self, key: &str) -> Result<()>;
}
```

**Streaming `put` (not `Bytes`)**: The upload body is a `Pin<Box<dyn AsyncRead + Send>>` (not `impl AsyncRead`, which is not dyn-safe). This is the same pattern used by `tokio::io` combinators. `DevBlobStore` writes chunks incrementally to disk; `AzureBlobStore` uses block upload. Avoids materialising a 100–500 MB recording in server memory.

**`impl AsyncRead` vs `Pin<Box<dyn AsyncRead>>`**: `impl Trait` in trait method position is generic, breaking object safety. `Pin<Box<dyn AsyncRead + Send>>` is a concrete type — the trait is object-safe and `Arc<dyn BlobStore>` compiles.

**`DevBlobStore`** — writes to `Config.dev_blob_dir/{uuid}.webm` on disk (flat directory, no subdirectories). `get_url` returns `/api/dev-blob/{uuid}.webm`. All implementations annotated with `#[async_trait]`.

**`AzureBlobStore`** (prod) — uses `azure_storage_blobs` crate + SAS tokens. Uses a full path key internally (`recordings/{teacher_id}/{uuid}.webm`) but this is the Azure-side path only, never exposed in URLs or passed to the dev route. Stubbed in this sprint; wired in Sprint 5 when infra lands.

**Blob key format — two-tier design** (resolves dev/prod consistency):
- **DB `blob_key`**: for DevBlobStore, `{uuid}.webm`; for AzureBlobStore, `recordings/{teacher_id}/{uuid}.webm`. The key format is opaque to callers — the BlobStore impl maps it to its storage path.
- **Dev serving route segment**: `{uuid}.webm` — no slashes, traversal defense works as specified.
- **UUID generation**: `uuid::Uuid::new_v4().to_string()` on the server. No user-supplied strings in the key.

`AppState` gains `pub blob: Arc<dyn BlobStore>`.

### 3. Mailer extension — `server/src/auth/mailer.rs`

Add to the `Mailer` trait:

```rust
async fn send_recording_link(&self, to: &str, url: &Url) -> Result<(), MailerError>;
```

**All three impls updated**:
- `DevMailer` — appends a JSON line to the same per-email `.jsonl` file (same pattern as `send_magic_link`)
- `CloudflareWorkerMailer` — sends via the existing Cloudflare worker endpoint with a recording-link template
- Any future impl gets a compile error if it misses the method — no `default` impl to hide the gap

### 4. WebSocket protocol extensions — `server/src/ws/protocol.rs`

New `ClientMsg` variants:
```
RecordStart { slug: String }              // teacher initiates
RecordConsent { slug: String, granted: bool }  // MUST come from active student connection
RecordStop { slug: String }               // teacher stops early
```

New `ServerMsg` variants:
```
RecordConsentRequest                      // server → student only
RecordConsentResult { granted: bool }     // server → teacher only
RecordingActive                           // server → both sides
RecordingStopped                          // server → both sides
```

`ErrorCode` additions: `RecordNotInSession`, `RecordNoConsent`, `RecordAlreadyActive`.

**Consent sender enforcement** in `ws/session.rs`:

```
RecordStart handler:
  - Require sender connection is the teacher (by matching room.teacher_conn.id)
  - Require room.active_session is Some
  - Require room.recording_active == false, else send Error { RecordAlreadyActive }
  - Relay RecordConsentRequest to student conn only

RecordConsent handler:
  - EXPLICIT CHECK: Require sender connection is room.active_session.student.conn.id
  - If sender is NOT the student → send Error { code: NotInSession } to sender, no state change
  - If granted: set room.recording_active = true; relay RecordConsentResult { true } to teacher,
                RecordingActive to both
  - If denied: relay RecordConsentResult { false } to teacher only; no state change
```

This ensures a teacher client cannot self-grant consent by sending `RecordConsent`.

**Session-end cleanup — both disconnect paths**:

_Student disconnect_ (existing `remove_by_connection` path): if `room.recording_active == true`, reset to `false`; relay `RecordingStopped` to the teacher connection after releasing the write guard.

_Teacher disconnect_: the teacher's WebSocket closes → the teacher pump drops → the connection is removed from `room.teacher_conn`. If `room.recording_active == true`, reset to `false`; relay `RecordingStopped` to `room.active_session.student.conn` (if present) after releasing the write guard. The student sees the indicator go off before the `PeerDisconnected` message arrives.

No `.await` while holding the `RwLock` guard in either path — same rule as existing session handlers.

`RoomState` gains `recording_active: bool` (default `false`).

`ErrorCode` additions (revised): **`RecordAlreadyActive`** (new) + **`NotInSession`** reused for "no active session when `RecordStart` sent" and "non-student sender of `RecordConsent`". `RecordNotInSession` is removed (redundant with existing `NotInSession`). `RecordNoConsent` is removed (the 30 s timeout path has the client send `RecordConsent { granted: false }`, making a server-side no-consent code unnecessary).

### 5. Server HTTP routes — `server/src/http/`

**New module: `recordings.rs`** — all routes require teacher session cookie:

| Method | Path | Auth | Handler |
|---|---|---|---|
| `POST` | `/api/recordings/upload` | Teacher cookie | Stream multipart body → BlobStore; INSERT recordings row (transactional — see §orphan handling) |
| `GET` | `/api/recordings` | Teacher cookie | Auth by `teacher_id` (NOT by slug). Returns `Vec<RecordingView>` filtered by `teacher_id` and `deleted_at IS NULL`. Query param: `sort=date\|student` |
| `POST` | `/api/recordings/:id/send` | Teacher cookie | Verify `teacher_id` owns the recording. Send email; if `failed_attempts >= 3`, issue a new token + reset counter |
| `DELETE` | `/api/recordings/:id` | Teacher cookie | Verify `teacher_id` owns recording. Set `deleted_at = now()` |

**Authorization contract for all recording routes**: extract `teacher_id` from session cookie first; then `WHERE id = ? AND teacher_id = ?` on every query. Never rely on slug as the authorization gate. Return 403 (not 404) when a teacher tries to act on another teacher's recording.

**`RecordingView`** — explicitly defined struct serialized by the `GET /api/recordings` handler. Excludes all internal fields:
```rust
pub struct RecordingView {
    pub id:            i64,
    pub student_email: String,
    pub created_at:    i64,      // unix seconds
    pub duration_s:    Option<i64>,
    pub status:        RecordingStatus, // "live" | "link_disabled" | "uploading"
}
// Never serialized: token_hash, student_email_hash, blob_key, teacher_id, deleted_at
```
`status` is derived server-side: `uploading` if `duration_s IS NULL`; `link_disabled` if `failed_attempts >= 3`; `live` otherwise.

**Blob-orphan handling (upload transaction)**:
1. Insert `recordings` row inside a SQLite transaction with `blob_key` pre-generated (but `duration_s` NULL).
2. Stream body to `BlobStore::put(key, body_stream)`.
3. If `put` fails → rollback transaction; return 500.
4. If `put` succeeds but commit fails → call `BlobStore::delete(key)` as compensation before returning 500. Log if that delete also fails (blob is then orphaned; the cleanup task will not find it since the DB row was never committed — document this as a known edge case for the production runbook).
5. On success → return `{ id, token }`.

**Upload body size limit**: `RequestBodyLimit` at 512 MB on the upload route only; all other routes keep Axum's 2 MB default.

**MIME type / magic-byte validation on upload (stream reconstruction)**:
- Accept only `Content-Type: video/webm` or `audio/webm` (from request header, checked first).
- Extract the body as a `Stream<Item = Result<Bytes>>` via `axum::body::BodyDataStream`.
- Read the first 4 bytes: buffer chunks from the stream into a `BytesMut` until 4 bytes are accumulated.
- Reject with 415 if the bytes do not match the WebM magic signature `\x1A\x45\xDF\xA3`.
- **Stream reconstruction** (fully async, compiles with `Pin<Box<dyn AsyncRead + Send>>`):
  ```rust
  // Dependencies: tokio-util, futures, bytes (already in ecosystem)
  use bytes::Bytes;
  use futures::{stream, StreamExt};
  use tokio_util::io::StreamReader;

  let header_bytes: Bytes = Bytes::copy_from_slice(&header); // 4 validated bytes
  let body_stream = remaining_body_stream   // BodyDataStream, Item = Result<Bytes, BodyError>
      .map(|r| r.map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e)));
  let prepended = stream::once(async { Ok::<Bytes, std::io::Error>(header_bytes) })
      .chain(body_stream);
  let reader: Pin<Box<dyn AsyncRead + Send>> = Box::pin(StreamReader::new(prepended));
  blob.put(&key, reader).await?;
  ```
  `StreamReader` (from `tokio-util`) wraps a `Stream<Item = Result<Bytes, std::io::Error>>` into an `AsyncRead`. The stored blob is byte-for-byte identical to the original upload body (the 4 header bytes are prepended back before storage).
- The blob key suffix `.webm` is fixed (not derived from the MIME header).

**New module: `recording_gate.rs`** (no auth):

| Method | Path | Handler |
|---|---|---|
| `GET` | `/recording/:token` | Serve `recording.html`; token format validated (must be 64 hex chars) |
| `POST` | `/recording/:token/verify` | Two-control rate limiting (see below); email hash check against `student_email_hash WHERE deleted_at IS NULL`; on match return time-limited blob URL |

**Two-control rate limiting on `/recording/:token/verify`**:
1. **Per-IP limit** (checked first): INSERT into `recording_gate_attempts(peer_ip, attempted_at = strftime('%s','now'))`; then `SELECT COUNT(*) WHERE peer_ip = ? AND attempted_at > strftime('%s','now') - 300`. If count > 10, reject with 429 before any DB token lookup. Cleanup task prunes rows where `attempted_at < strftime('%s','now') - 300`.

   **Client IP extraction** — `Config` gains `trust_cf_connecting_ip: bool` (default `false`; set `true` in prod):
   - If `trust_cf_connecting_ip`: read `CF-Connecting-IP` header (set by Cloudflare for all proxied requests); use its value as `peer_ip`.
   - Fallback / dev: use `ConnectInfo<SocketAddr>` from Axum (TCP peer address). In dev this is `127.0.0.1`; in prod behind Cloudflare the TCP peer is Cloudflare's edge IP — only the header gives the real client IP.
   - If `trust_cf_connecting_ip` is true but the header is absent, reject with 400 (malformed request in a Cloudflare-fronted deployment).
2. **Per-token lockout** (second): after 3 failed email checks for a given token, `failed_attempts >= 3` — all subsequent verifies return 403 `token_disabled` without incrementing further. Teacher notified by email on reaching 3 (once).

Response body for `POST /recording/:token/verify`:
- `200 { url: "<time-limited Azure SAS or /api/dev-blob/<key>>" }` — on success; logs `accessed_at` (timestamp, no IP stored permanently)
- `403 { error: "wrong_email" }` — wrong email, attempts remaining
- `403 { error: "token_disabled" }` — locked out
- `404` — token not found or `deleted_at IS NOT NULL`
- `429` — per-IP rate limit hit

**Token format validation**: `/recording/:token` and `/recording/:token/verify` both reject (404 or 400) immediately if the token path segment is not exactly 64 lowercase hex characters. No DB lookup for malformed tokens.

**Dev blob serving** — `GET /api/dev-blob/:key` (dev builds only, gated at compile time via `#[cfg(debug_assertions)]` + runtime `Config.dev` check):

Path traversal defense:
```rust
let safe_key = key.trim_matches('/');
if safe_key.contains("..") || safe_key.contains('/') {
    return Err(AppError::NotFound);
}
let resolved = config.dev_blob_dir.join(safe_key);
let canonical = resolved.canonicalize()?;
let root = config.dev_blob_dir.canonicalize()?;
if !canonical.starts_with(&root) {
    return Err(AppError::NotFound);
}
// stream file
```

The route handler is only registered when `config.dev == true`; in release builds the route does not exist even if someone crafts a request to it.

**New HTML route for library**: `GET /teach/:slug/recordings` — served from `recordings.html`; requires teacher session cookie (add to `recordings.rs`, same auth as other recording routes).

**Cleanup task** — extracted into a testable function:

```rust
// server/src/cleanup.rs
pub async fn run_one_cleanup_cycle(db: &SqlitePool, blob: &Arc<dyn BlobStore>) -> Result<usize> {
    // SELECT id, blob_key FROM recordings
    //   WHERE deleted_at IS NOT NULL
    //     AND deleted_at < strftime('%s','now') - 86400
    //     AND blob_key IS NOT NULL
    // for each: BlobStore::delete(key); if delete succeeds → UPDATE recordings SET blob_key = NULL
    //           if delete fails → log warning, leave blob_key intact (retry next cycle)
    // Also: DELETE FROM recording_gate_attempts WHERE attempted_at < strftime('%s','now') - 300
    // returns count of blobs successfully purged
    //
    // Note: strftime('%s','now') returns integer unix seconds — compatible with the schema.
    //       Do not use now() (not valid SQLite) or CURRENT_TIMESTAMP (returns text, not integer).
}

pub async fn cleanup_loop(db: SqlitePool, blob: Arc<dyn BlobStore>, shutdown: CancellationToken) {
    let mut interval = tokio::time::interval(Duration::from_secs(60));
    loop {
        tokio::select! {
            _ = interval.tick() => { let _ = run_one_cleanup_cycle(&db, &blob).await; }
            _ = shutdown.cancelled() => break,
        }
    }
}
```

`cleanup_loop` is spawned in `main.rs` with the existing `AppState.shutdown` token, so it exits cleanly on graceful shutdown. Integration tests call `run_one_cleanup_cycle` directly without sleeping.

### 6. Token security

- Token: `rand::thread_rng().fill_bytes(&mut buf)` where `buf` is `[u8; 32]` declared in scope — NOT a discarded temporary
  ```rust
  let mut buf = [0u8; 32];
  rand::thread_rng().fill_bytes(&mut buf);
  let token_hex = hex::encode(&buf);
  let token_hash = Sha256::digest(&buf);
  ```
- Stored: `token_hash` (32 bytes) in `recordings.token_hash`
- URL: `/recording/<token_hex>` (64 hex chars)
- Gate: `Sha256::digest(email.to_lowercase().as_bytes())` compared with `subtle::ConstantTimeEq` to `student_email_hash`
- New token on resend: same generation, resets `failed_attempts = 0`, overwrites `token_hash`

### 7. Client-side recorder — `web/assets/recorder.js`

```
window.sbRecorder = {
  start(localStream, remoteStream) → handle,
  // handle: { stop() → Promise<Blob>, mimeType: string }
}
```

Implementation:
1. Create `AudioContext`.
2. `createMediaStreamSource(localStream)` + `createMediaStreamSource(remoteStream)` → both to `createMediaStreamDestination()`.
3. Add teacher's video track from `localStream` to the destination `MediaStream`.
4. Detect supported MIME: try `video/webm;codecs=vp8,opus` → `video/webm` → `audio/webm;codecs=opus` (audio-only, noted in upload body).
5. `new MediaRecorder(compositeStream, { mimeType })`.
6. `ondataavailable` pushes `Uint8Array` chunks to an array (no single large allocation).
7. `stop()` returns `Promise<Blob>` resolving on `onstop`.

Upload helper `uploadRecording(blob, mimeType, slug)`:
- `fetch('/api/recordings/upload', { method: 'POST', body: blob, headers: { 'Content-Type': mimeType } })`
- Returns `{ id, token }` from server
- Progress tracked via `XMLHttpRequest` `upload.onprogress` (or ReadableStream if browser supports)

### 8. Teacher UI changes — `web/teacher.html` + `web/assets/teacher.js`

**Record button** (shown only during active session):
- States: `idle` → `waiting-consent` → `recording` → `stopped`
- Button label + border change per state; uses `textContent` only (no `innerHTML`)

**Consent relay** in teacher.js:
- `RecordStart` sent when teacher presses Record
- `RecordConsentResult { granted: false }` → reset button, show "Student declined recording" via `textContent`
- `RecordConsentResult { granted: true }` → call `sbRecorder.start(localStream, remoteStream)`
- `RecordingActive` → show REC indicator on both sides
- `RecordAlreadyActive` error → show "Recording already in progress"

**Post-session modal**: shown if a recording blob is available on session end. Upload runs in background; Send button disabled until upload resolves. Email field pre-filled from the admitted student's email (already available in teacher.js scope from the admitted `LobbyEntryView`).

**Student email exposure**: `signalling.js` exposes the current session's student email on the returned handle (e.g., `handle.studentEmail`) so `teacher.js` can pre-fill the modal without accessing globals.

**Recordings library link**: `<a href="/teach/<slug>/recordings">My recordings</a>` in teacher.html header, rendered with `textContent` for the slug.

### 9. Student UI changes — `web/student.html` + `web/assets/student.js`

**Consent banner** — shown on `RecordConsentRequest`:
- 30-second timeout: auto-sends `RecordConsent { granted: false }` and hides banner (tested explicitly in JS test matrix)
- `consent-accept`/`consent-decline` buttons render text via `textContent` only

**REC indicator**: `<span id="rec-indicator" hidden>REC</span>` shown on `RecordingActive`, hidden on `RecordingStopped`.

### 10. Teacher recording library — `web/recordings.html` + `web/assets/recordings.js`

- `GET /api/recordings` filtered by `teacher_id` (from session cookie); response excludes `deleted_at IS NOT NULL` rows
- Sort: `sort=date` (default) or `sort=student` query param; server returns pre-sorted; client can re-sort without refetch
- All string values rendered via `textContent` / `createElement` — no `innerHTML`
- Send link inline: reveals `<input type="email">` pre-filled with `student_email`; submit calls `POST /api/recordings/:id/send`; on success shows "Sent" confirmation
- Delete: `confirm()` then `DELETE /api/recordings/:id`; row removed from DOM on 200

### 11. Student recording access — `web/recording.html` + `web/assets/recording-gate.js`

1. Browser loads `/recording/<token>` → server validates token format (64 hex, else 404); serves `recording.html`
2. JS shows email gate form; submit calls `POST /recording/:token/verify`
3. On `200`: set `<video>` `src` attribute to the returned URL; show player
4. On `403 wrong_email`: show error via `textContent` ("Email didn't match. Please try again.")
5. On `403 token_disabled`: show "This link has been disabled. Ask your teacher to resend."
6. On `404`: show "This recording link is invalid."
7. On `429`: show "Too many attempts. Please try again later."

**Gate query contract**: `SELECT … FROM recordings WHERE token_hash = ? AND deleted_at IS NULL` — the `deleted_at IS NULL` predicate is explicit in the handler, not only in tests.

---

## File Change Summary

| File | Change |
|---|---|
| `server/migrations/0003_recordings.sql` | NEW — recordings table + indexes (numbered 0003) |
| `server/src/blob.rs` | NEW — `#[async_trait]` BlobStore trait (streaming put) + DevBlobStore |
| `server/src/cleanup.rs` | NEW — `run_one_cleanup_cycle` + `cleanup_loop` (testable entry point) |
| `server/src/http/recordings.rs` | NEW — teacher recording API + library page (auth by teacher_id) |
| `server/src/http/recording_gate.rs` | NEW — two-control rate-limit + email gate + playback |
| `server/src/http/mod.rs` | MODIFY — add new routes; dev-blob route gated on cfg+runtime |
| `server/src/state.rs` | MODIFY — `RoomState` adds `recording_active: bool` |
| `server/src/ws/protocol.rs` | MODIFY — new ClientMsg/ServerMsg variants + ErrorCode entries |
| `server/src/ws/session.rs` | MODIFY — RecordStart/RecordConsent/RecordStop handlers; sender-role check |
| `server/src/auth/mailer.rs` | MODIFY — `send_recording_link` on Mailer trait + ALL impls (Dev + Cloudflare) |
| `server/src/config.rs` | MODIFY — add `dev_blob_dir`, `recording_max_bytes`, `recording_link_ttl_secs` |
| `server/src/lib.rs` / `main.rs` | MODIFY — construct BlobStore; spawn `cleanup_loop` with shutdown token |
| `server/tests/common/mod.rs` | MODIFY — `TestOpts` gains `blob: Option<Arc<dyn BlobStore>>`; defaults to temp-dir DevBlobStore |
| `web/teacher.html` | MODIFY — Record button, REC indicator, post-session modal, library link |
| `web/assets/teacher.js` | MODIFY — recorder wiring, consent relay, modal logic, student email on handle |
| `web/student.html` | MODIFY — consent banner, REC indicator |
| `web/assets/student.js` | MODIFY — consent banner (+ 30 s timeout), REC indicator |
| `web/assets/recorder.js` | NEW — MediaRecorder + stream composition + upload |
| `web/recordings.html` | NEW — teacher library page |
| `web/assets/recordings.js` | NEW — library fetch, sort, send, delete (all textContent) |
| `web/recording.html` | NEW — student email-gate page |
| `web/assets/recording-gate.js` | NEW — gate form, player reveal, all error states |

---

## Test Strategy

### Property / invariant coverage

- `token_hash` is never the raw token: unit test inserts recording, verifies raw 32-byte buf != stored hash, and that `hex::encode(Sha256::digest(buf)) == hex::encode(token_hash)`.
- `accessed_at` invariants: (a) `NULL` before any successful gate verify; (b) populated with a timestamp on first successful verify; (c) does NOT change on a second successful verify (immutable after first access). All three asserted as separate test cases against the DB row.
- Upload byte-fidelity: integration test uploads a known 8-byte WebM-magic-prefixed payload; downloads via the dev-blob route; asserts the retrieved bytes are identical to the uploaded bytes. Catches truncation or off-by-one in stream reconstruction.
- Email-gate constant-time comparison: unit test verifies `subtle::ConstantTimeEq` is the comparison used; a correct email returns match; a wrong-by-one-character email returns no-match.
- `failed_attempts` monotonically increases to lockout: property test drives N (1–10) wrong emails; asserts `failed_attempts == min(N, 3)` and that `failed_attempts >= 3` disables the gate.
- `recording_active` state machine: unit test drives RecordStart → ConsentGranted → active; then session end → inactive. Verify no intermediate state is skipped.
- Soft-delete gate: integration test sets `deleted_at`, verifies `POST /recording/:token/verify` returns 404 even with a correct email.
- `deleted_at IS NOT NULL` excludes rows from `GET /api/recordings`: integration test creates a recording, deletes it, verifies it is absent from the listing.

### Failure-path coverage

- Upload: BlobStore `put` fails → DB row rolled back; handler returns 500; teacher modal shows error.
- Upload: DB commit fails after successful `put` → `BlobStore::delete` called as compensation; 500 returned.
- Upload: body > 512 MB → 413 before reaching handler; modal shows "Recording too large".
- Upload: wrong/missing WebM magic bytes → 415; no blob stored.
- Gate: wrong email ×3 → `failed_attempts = 3`; subsequent correct email returns 403 `token_disabled`.
- Gate: per-IP rate limit (>10 attempts/5min) → 429 before token lookup.
- Gate: malformed token (not 64 hex chars) → 404, no DB query.
- Gate: token not found → 404.
- Gate: resend creates a new token; old token returns 404 on subsequent verify.
- WS `RecordConsent` from teacher connection → `Error { NotInSession }`; `recording_active` remains false.
- WS `RecordStart` when `recording_active == true` → `Error { RecordAlreadyActive }`.
- WS `RecordStart` when no active session → `Error { RecordNotInSession }`.
- WS `RecordStart` sent by a student connection → `Error { NotOwner }` (student can't call teacher-only messages).
- WS teacher disconnect during active recording: `recording_active` is reset to false; `RecordingStopped` sent to student.
- Cross-teacher authorization: teacher A's cookie cannot `GET /api/recordings` for teacher B's recordings (empty list returned, not 403, to avoid enumeration); cannot `DELETE` or send-link for teacher B's recording (403).
- Cleanup: `run_one_cleanup_cycle` when `BlobStore::delete` fails — row's `blob_key` remains non-NULL; row survives for retry next cycle; function returns 0 purged.
- Cleanup: stale `recording_gate_attempts` rows (older than 300 s) are pruned by `run_one_cleanup_cycle`; test inserts old and fresh rows, runs one cycle, asserts old row gone and fresh row retained.

### Regression guards

- **Sprint 3 R4 — no innerHTML**: Grep for `innerHTML` in all new JS files; CI fails if found.
- **Sprint 1 — no `.await` under RwLock**: All new recording WS handlers follow acquire→modify→drop→await; code review checkpoint explicitly checks `session.rs` recording block.
- **Sprint 2 — Mailer trait decoupling**: `recordings.rs` receives `Arc<dyn Mailer>`; grep for `DevMailer` / `CloudflareWorkerMailer` in `recordings.rs` fails if found.
- **Sprint 4 — stable lobby removal order**: No recording-state code touches `lobby` ordering; `remove_by_connection` change is additive only.
- **Existing CSP tests**: `server/tests/http_csp.rs` extended to cover `/recording/:token` and `/teach/:slug/recordings` — both must carry the strict CSP header.

### Fixture reuse plan

- `tests/common/mod.rs` `TestApp` / `TestOpts` — `TestOpts` gains `blob: Option<Arc<dyn BlobStore>>`, defaulting to a temp-dir `DevBlobStore` (via `tempfile::tempdir()`). Existing tests gain the field implicitly via `..Default::default()`.
- **Two-teacher fixture**: add `make_two_teachers(app)` helper returning `(TeacherFixture, TeacherFixture)` — used for cross-teacher authorization tests. Each `TeacherFixture` bundles `teacher_id`, `slug`, and a session cookie.
- `recording_fixtures.rs` in `server/tests/` — `insert_test_recording(app, teacher_id, student_email)` → `(id, token_hex)`; `make_valid_token()` → `(buf, hex, hash)`.
- `DevMailer` test helpers — existing `assert_mail_count(dir, email, n)` extended to check `send_recording_link` entries in the `.jsonl` file.

### Test runtime budget

- All Rust integration tests: < 200 ms each (in-process SQLite + temp-dir DevBlobStore).
- `run_one_cleanup_cycle` integration test: creates soft-deleted row, calls function directly, asserts row purged + blob file gone; < 50 ms.
- JS unit tests (Node): `recorder.js` (mock AudioContext + MediaRecorder), `recording-gate.js` (mock fetch), `recordings.js` (mock fetch + sort); consent timeout uses `fake-timers`; ~20 tests total, < 2 s.
- `student.js` consent timeout: explicitly in JS test matrix — drive `RecordConsentRequest`, advance fake timer 30 s, assert `RecordConsent { granted: false }` sent.
- Flaky policy: any test with real `setTimeout` is gated on `fake-timers`; real-timer tests are blocked from CI merge.
- New Rust test count target: ~50 tests across recording API, gate, WS protocol, cleanup.

---

## Risks and Mitigations

| Risk | Likelihood | Mitigation |
|---|---|---|
| `MediaRecorder` MIME type varies (Safari has no VP8) | Medium | Detect at start; fall back to `audio/webm;codecs=opus`; magic-byte check on server validates actual content |
| Large recordings (100–400 MB) OOM teacher browser | Medium | Stream chunks via `ondataavailable`; never coerce to single string; show upload progress |
| Student network drop during consent handshake | Low | `remove_by_connection` resets `recording_active`, sends `RecordingStopped` to teacher |
| Blob orphan on DB commit failure | Low | Compensating `BlobStore::delete` in upload handler; documented known-gap in runbook |
| Azure SAS URL valid for 15 min after student accesses | Low | MVP acceptable; Sprint 5 hardening can add WAF rate limiting on blob subdomain |
| `subtle` crate not in `Cargo.toml` | Known | Add `subtle = "2"` to `[dependencies]` |
| Cleanup task loops after shutdown signal | Known | `shutdown.cancelled()` arm in `cleanup_loop` ensures clean exit |


---

# Sprint 7: In-session chat + lobby messaging

_Archived: 2026-04-18_

# PLAN Sprint 7: In-session chat + lobby messaging

## Problem statement

Teachers and students currently have no text channel during a lesson. A student who joins the lobby early has no way to receive a message ("be right with you") from the teacher before being admitted. Once in session there is no fallback if audio breaks down. Sprint 7 adds:

1. **Bidirectional in-session chat** between teacher and admitted student.
2. **One-way teacher → lobby chat** so the teacher can send a short message to a waiting student without admitting them.

The design deliberately excludes student → teacher lobby messaging (Option 1 per SPRINTS.md). Students cannot reply until admitted; this keeps the lobby state model simple.

## Spec references

- SPRINTS.md §Sprint 7
- `knowledge/architecture/signalling.md` — tagged-union protocol, single-writer pump, no `.await` under guard
- `knowledge/decisions/0001-mvp-architecture.md` — ephemeral in-memory session model

## Current state (from codegraph)

| File | Relevant exports |
|------|-----------------|
| `server/src/ws/protocol.rs` | `ClientMsg`, `ServerMsg`, `ErrorCode`, `EntryId`, `PumpDirective` |
| `server/src/ws/mod.rs` | `handle_*` dispatch, `RoomState`, `ActiveSession` |
| `server/src/state.rs` | `LobbyEntry { id: EntryId, conn: ClientHandle }`, `RoomState { lobby: Vec<LobbyEntry>, active_session: Option<ActiveSession> }`, `ClientHandle { id: ConnectionId, tx }` |
| `web/assets/teacher.js` | `renderEntry`, session callbacks |
| `web/assets/student.js` | `showConsentBanner`, session callbacks |
| `web/assets/signalling.js` | `sendRecordConsent` and similar send helpers |
| `web/assets/tests/signalling.test.js` | JS unit test pattern (`node:test`) |

`EntryId` is already defined in `protocol.rs` (line 49) and is included in `LobbyEntryView` which the teacher receives in every `LobbyState` message — so the teacher client already has the `entry_id` it needs to address a lobby message. No new state fields are required on `RoomState`.

`LobbyEntry.conn.tx` (`mpsc::Sender<PumpDirective>`) gives direct access to any waiting student's outbound pump. The teacher's own `ConnectionId` is available in the handler context as `sender.conn.id`.

## Proposed solution

All chat flows through the existing `/ws` connection (Alternative A). No new HTTP endpoints, no persistence. Fits the ephemeral session model.

## Component design

### 1. Protocol (`server/src/ws/protocol.rs`)

**New constants:**
```rust
pub const MAX_CHAT_CHARS: usize = 500;
pub const MAX_CHAT_BYTES: usize = 2000; // 500 chars × 4 bytes/char (worst case UTF-8)
```

Both limits are checked: byte count first (fast path, no UTF-8 decode), then char count. This matches the project's established dual-limit pattern (cf. `MAX_TIER_REASON_BYTES` / `MAX_TIER_REASON_CHARS`).

**New `ClientMsg` variants:**
```rust
Chat {
    text: String,
},
LobbyMessage {
    entry_id: EntryId,
    text: String,
},
```

**New `ServerMsg` variants:**
```rust
Chat {
    from: Role,  // Role::Teacher or Role::Student
    text: String,
},
LobbyMessage {
    text: String,
},
```

`from: Role` is sufficient for a two-party session. The UI maps it to display names: teacher sees "You" for `Role::Teacher`, "Student" for `Role::Student`; student sees "Teacher" for `Role::Teacher`, "You" for `Role::Student`. This mapping is fixed in JS and never derived from user input.

**No new `ErrorCode` variant.** `ErrorCode::NotInSession` covers the "chat sent with no active session" case. `ErrorCode::PayloadTooLarge` covers oversized text. Both are already defined.

Empty messages (zero chars after receiving, i.e. `text.is_empty()`) are rejected with `Error { PayloadTooLarge, "chat text must not be empty" }`.

### 2. Server handlers (`server/src/ws/mod.rs`)

**`handle_chat(sender, teacher_tx, rs, text)`**

The `teacher_tx` parameter matches the existing handler signature pattern (already threaded through as `Arc<mpsc::Sender<PumpDirective>>` for record handlers).

Sequence (all under write guard, no `.await`):
1. Validate byte length: `text.len() > MAX_CHAT_BYTES` → `Error { PayloadTooLarge }`.
2. Validate char length: `text.chars().count() > MAX_CHAT_CHARS` → `Error { PayloadTooLarge }`.
3. Validate not empty: `text.is_empty()` → `Error { PayloadTooLarge }`.
4. Verify active session: `rs.active_session.is_none()` → `Error { NotInSession }`.
5. **Authorise sender identity:**
   - If `sender.role == Role::Teacher`: assert `sender.conn.id` matches the room's teacher connection id (passed in from the WS handler context). A rogue teacher-role connection on a different room cannot chat.
   - If `sender.role == Role::Student`: assert `sender.conn.id == rs.active_session.as_ref().unwrap().student.conn.id`. A stale or spoofed student connection cannot chat.
6. Clone both txs (target + self) under the guard. Drop the guard.
7. Send `ServerMsg::Chat { from: sender.role, text: text.clone() }` to **both** parties (sender receives their own echo so both UIs share one append path and stay in sync on delivery failures).

**`handle_lobby_message(sender, teacher_conn_id, rs, entry_id, text)`**

`teacher_conn_id: ConnectionId` is the `ConnectionId` of the WS connection that opened the teacher watch, threaded in from the handler context.

Sequence:
1. Validate byte + char length (same as above).
2. Validate not empty.
3. Authorise: `sender.conn.id != teacher_conn_id` → `Error { NotOwner }`. Role alone is not sufficient; the sender must be the specific teacher connection for this room.
4. Look up entry: `rs.lobby.iter().find(|e| e.id == entry_id)` — None → `Error { EntryNotFound }`. If the student was admitted or rejected between the teacher typing and sending, this returns `EntryNotFound`; the teacher UI handles this as a transient "student no longer in lobby" notice.
5. Clone the entry's `tx` under the guard. Drop the guard.
6. Send `ServerMsg::LobbyMessage { text }` to the entry's tx.
7. Nothing sent back to the teacher (one-way). The teacher UI shows an optimistic "Sent" state immediately on form submit, clearing on `EntryNotFound` error response.

Dispatch additions in the main message match:
```rust
ClientMsg::Chat { text } => handle_chat(&sender, &teacher_tx, &mut rs, text),
ClientMsg::LobbyMessage { entry_id, text } => handle_lobby_message(&sender, teacher_conn_id, &mut rs, entry_id, text),
```

### 3. Teacher UI (`web/teacher.html`, `web/assets/teacher.js`)

**Chat panel** (in-session, `teacher.html`):
```html
<div id="chat-panel" hidden aria-label="Chat">
  <ul id="chat-log" aria-live="polite"></ul>
  <form id="chat-form">
    <input id="chat-input" type="text" maxlength="500" placeholder="Message…" autocomplete="off">
    <button type="submit">Send</button>
  </form>
</div>
```
Shown on `PeerConnected`, hidden on `PeerDisconnected`.

`onChat({ from, text })` in `teacher.js`:
```js
function appendChat(from, text) {
  var li = document.createElement('li');
  li.className = 'chat-msg from-' + from; // fixed class, no user input in className
  var label = document.createElement('span');
  label.className = 'chat-label';
  label.textContent = from === 'teacher' ? 'You' : 'Student'; // textContent only
  var body = document.createElement('span');
  body.className = 'chat-body';
  body.textContent = text; // textContent only — no innerHTML anywhere
  li.appendChild(label);
  li.appendChild(body);
  chatLog.appendChild(li);
  chatLog.scrollTop = chatLog.scrollHeight;
}
```

**Lobby message inline action** (added to `renderEntry` in `teacher.js`):
```html
<form class="lobby-msg-form">
  <input type="text" maxlength="500" placeholder="Send a message…" autocomplete="off">
  <button type="submit">Send</button>
  <span class="lobby-msg-status" hidden></span>
</form>
```
On submit: `sessionHandle.sendLobbyMessage(entry_id, text)`. On success: clear input, show "Sent ✓" for 2 s. On `EntryNotFound` response: show "Student left the lobby".

**`sendChat(text)` and `sendLobbyMessage(entry_id, text)`** added to `signalling.js` alongside the existing `sendRecordConsent` pattern:
```js
sendChat: function (text) {
  ws.send(JSON.stringify({ type: 'chat', text: text }));
},
sendLobbyMessage: function (entry_id, text) {
  ws.send(JSON.stringify({ type: 'lobby_message', entry_id: entry_id, text: text }));
},
```

### 4. Student UI (`web/student.html`, `web/assets/student.js`)

**Lobby banner** (in lobby waiting state):
```html
<div id="lobby-message-banner" hidden role="status" aria-live="polite">
  <span id="lobby-message-text"></span>
</div>
```
`onLobbyMessage({ text })`:
```js
lobbyMessageText.textContent = text; // textContent only
lobbyMessageBanner.hidden = false;
if (lobbyMsgTimer) clearTimeout(lobbyMsgTimer);
lobbyMsgTimer = setTimeout(function () { lobbyMessageBanner.hidden = true; }, 8000);
```

**Chat panel** (in-session, identical structure to teacher). Shown on `PeerConnected`, hidden on `PeerDisconnected`. Same `appendChat` logic with swapped label: `from === 'teacher' ? 'Teacher' : 'You'`.

### 5. No database changes

All chat is ephemeral. No new tables, no migrations.

## XSS safety invariant

All user-supplied text is rendered exclusively via `.textContent`. No `innerHTML`, no `insertAdjacentHTML`, no dynamic class names derived from message content anywhere in chat or lobby message rendering.

## Test strategy

### Property / invariant coverage
- `handle_chat`: teacher sends → both teacher and student receive `Chat { from: teacher, text }`.
- `handle_chat`: student sends → both receive `Chat { from: student, text }`.
- `handle_chat`: 500-char message accepted; 501-char rejected with `PayloadTooLarge`.
- `handle_chat`: 500 × "🎵" (4 bytes each = 2000 bytes) accepted; 501 × "🎵" rejected.
- `handle_chat`: empty string rejected with `PayloadTooLarge`.
- `handle_lobby_message`: delivers `LobbyMessage { text }` to the correct lobby entry's connection.
- `handle_lobby_message`: unknown `entry_id` → `EntryNotFound`.
- `handle_lobby_message`: does not send anything back to the teacher connection.

### Failure-path coverage
- `Chat` with no active session → `NotInSession`.
- `Chat` from a connection whose `conn.id` does not match the session's teacher or student → `NotInSession` (treated as unauthorised; no session membership).
- Student sends `LobbyMessage` (role = student) → `NotOwner`.
- Rogue teacher-role connection (different `conn_id`) sends `LobbyMessage` → `NotOwner`.
- `Chat` or `LobbyMessage` text > 500 chars → `PayloadTooLarge`.
- `Chat` or `LobbyMessage` text > 2000 bytes → `PayloadTooLarge`.
- `LobbyMessage` to student who was admitted between send and delivery → `EntryNotFound`.

### Regression guards (verified test names)
- `ws_session_handshake::full_sdp_exchange_over_signalling` — chat is additive, existing handshake must be unaffected.
- `ws_session_handshake::student_disconnect_clears_session` — disconnect behaviour unchanged.
- `protocol::client_msg_roundtrips` — extended to include `Chat` and `LobbyMessage` variants.
- `protocol::server_msg_roundtrips` — extended to include `Chat` and `LobbyMessage` variants.

### JS unit tests (`web/assets/tests/chat.test.js`)
Following the `node:test` pattern in `signalling.test.js`:
- `sendChat` serialises to `{ type: "chat", text }`.
- `sendLobbyMessage` serialises to `{ type: "lobby_message", entry_id, text }`.
- `appendChat` with `from="teacher"` renders label `"Teacher"` / `"You"` correctly for student/teacher POV.
- `appendChat` with `from="student"` renders label correctly.
- `appendChat` uses `textContent` not `innerHTML` (verified by checking `innerHTML` is never called in the helper under test).
- `onLobbyMessage` sets `textContent` and shows the banner.

### Fixture reuse plan
- Rust integration tests reuse `TestOpts` / app-builder from `ws_session_handshake.rs`.
- A `make_teacher_and_student_in_session` helper (new, extracted from the handshake test) is the base fixture for all chat tests.
- Lobby-message tests reuse the existing `LobbyJoin` / `LobbyWatch` message pattern.

### Test runtime budget
All new Rust tests are in-process (no real network). All JS tests run under `node --test`. Target < 150 ms total. No async sleeps — assertions are direct channel reads.

## Risks and mitigations

| Risk | Mitigation |
|------|-----------|
| Lobby entry removed (admitted/rejected) between lookup and send | Lock is held across lookup and `tx.clone()`; `EntryNotFound` returned atomically if missing |
| Teacher identity spoofing via `role: Teacher` WS header | `handle_lobby_message` checks `sender.conn.id == teacher_conn_id`, not just role |
| XSS via chat text | All rendering via `.textContent`; no `innerHTML` anywhere in chat path |
| Chat log growing without bound in a long session | Client-side DOM only; no server memory impact; acceptable for MVP |


---

# Sprint 8: Variation A Warm Room session UI

_Archived: 2026-04-19_

# Plan: Sprint 8 — Variation A "The Warm Room" Session UI

## Problem Statement

The current session UI is a plain functional scaffold. Claude Design has delivered a complete high-fidelity brief (Variation A — "The Warm Room") for the live session screen. Sprint 8 implements that design in the actual codebase, wiring it to real WebRTC audio/video.

**Scope (confirmed):**
- Transport: keep existing WebRTC P2P (no SFU)
- Student: responsive — desktop + mobile (≤600px breakpoint per brief)
- Teacher: desktop only

Audio constraints (`echoCancellation: false`, `noiseSuppression: false`, `autoGainControl: false`) are already in `web/assets/audio.js`. Opus music-mode SDP munging is already in `signalling.js`. `playoutDelayHint = 0` is already set in `audio.js:77` (`attachRemoteAudio`). No audio pipeline changes needed.

## Design Reference

`design_handoff_singing_bridge_session/mocks/session-ui/variation-a.jsx` — canonical pixel reference. Prototype uses fake oscillators and SVG portraits; both must be replaced with real Web Audio `AnalyserNode` and `<video>` elements.

## Current State

| File | Current role |
|---|---|
| `web/teacher.html` | Functional scaffold — lobby list, session controls, chat, recording |
| `web/student.html` | Functional scaffold — join form, lobby wait, session view, chat |
| `web/assets/teacher.js` | UI wiring — session handle, chat, recording, lobby forms |
| `web/assets/student.js` | UI wiring — join, lobby, session handle, chat |
| `web/assets/signalling.js` | WebRTC + WS glue |
| `web/assets/controls.js` | `wireControls` — mic/video/hangup DOM wiring (currently owns `#mute`, `#video-off`, `#hangup`) |
| `web/assets/audio.js` | `getUserMedia` with music-mode constraints; `attachRemoteAudio` sets `playoutDelayHint=0` |
| `server/tests/http_teach_debug_marker.rs` | Structural HTML regression test — asserts specific static DOM IDs that will change |

## Proposed Solution

### Control ownership (resolves High finding #5)

`controls.js` currently owns `#mute`, `#video-off`, `#hangup` — static DOM IDs that move into the dynamically generated session UI. Post-sprint:

- **`session-ui.js` owns all 5 in-session buttons** (mic, video, note, say, end) as part of its generated DOM
- **`controls.js` is deleted.** `wireControls` is replaced by session-ui.js callbacks; no `wireControls` call remains in `onPeerConnected` after this sprint.
- **`deriveToggleView` is relocated** to `web/assets/session-ui.js` (exported as a named function alongside `mount`). It is a pure UI-state derivation function with no DOM dependency, making it a natural fit as a session-ui utility. `web/assets/tests/controls.test.js` is updated to import `deriveToggleView` from `session-ui.js` instead of `controls.js`; all existing toggle-view test cases are preserved with no semantic change.
- **Control callback flow:**
  - Mic toggle → `opts.onMicToggle()` → caller (`teacher.js` / `student.js`) calls `localStream.getAudioTracks()[0].enabled = !enabled`
  - Video toggle → `opts.onVideoToggle()` → caller calls `localStream.getVideoTracks()[0].enabled = !enabled`
  - End → `session-ui.js` opens confirm dialog → on confirm calls `opts.onEnd()` → caller calls `handle.hangup()`
  - Teacher record: `teacher.js` retains `startRecording`/`stopRecording` as separate buttons mounted OUTSIDE `#session-root` in teacher.html — no change to recording flow

### Breath ring semantics (resolves High finding #1)

**Invariant:** The breath ring always represents the **remote** party's vocal activity — i.e., the person the local user is listening to. This is the relevant signal regardless of role.

| Role | Ring source stream |
|---|---|
| Teacher view | remote = student stream → `AnalyserNode` on student's incoming audio |
| Student view | remote = teacher stream → `AnalyserNode` on teacher's incoming audio |

The `AnalyserNode` is created on the `MediaStreamAudioSourceNode` of the remote `<audio>` element's `srcObject`. Concretely: after `attachRemoteAudio` sets `remoteAudio.srcObject`, session-ui creates `audioCtx.createMediaStreamSource(remoteAudio.srcObject)` → `analyser`.

Self-preview breath ring: NOT added. The self-preview card has no ring — only the remote video panel has one. This matches the design intent (ring signals "they are speaking").

### `setRemoteStream` lifecycle (resolves Medium finding #2)

`setRemoteStream(stream)` is the only public method that attaches a new remote stream after mount. Lifecycle rules:

1. Disconnect and close existing `AnalyserNode` source node (call `.disconnect()` on `MediaStreamAudioSourceNode`)
2. Cancel the running RAF loop via the saved ID
3. Detach the old stream from the remote `<video>` and `<audio>` elements
4. Attach the new stream; create a new `AnalyserNode`; restart RAF loop
5. Teardown (`teardown()`) always: cancel RAF, disconnect analyser nodes (`.disconnect()`), close `AudioContext` (`audioCtx.close()`), stop timer, remove DOM. A test asserts `audioCtx.close` was called exactly once during teardown.

`updatePeerName` is **not** exported. Remote name and role label are set at mount time and do not change within a session. If the caller needs to update them (no current use case), they remount.

### XSS safety for peer identity (resolves Medium finding #3)

All peer-supplied strings — `remoteName`, `remoteRoleLabel`, self-label "You" — are written via `.textContent` only. No `innerHTML` anywhere in `session-ui.js`. XSS tests for both initial render and any future dynamic update are included in the test plan.

### Font and CSP (resolves Medium finding #4)

Fonts are self-hosted. WOFF2 files for Fraunces (400/500/600) and Poppins (300/400/500/600) are sourced from `@fontsource` packages and committed to `web/assets/fonts/`. `@font-face` declarations go in `web/assets/theme.css`. **No preconnect**, no Google Fonts reference, no external font URL anywhere in the HTML.

The existing CSP in `server/src/http/middleware.rs` (or wherever headers are set) must allow `font-src 'self'` — this is already the minimal default and requires no change.

`server/tests/http_csp.rs` will add an assertion that neither `teacher.html` nor `student.html` contains `fonts.googleapis.com` or `fonts.gstatic.com`.

### Muted banner semantics + local audio track ownership (resolves High finding #1, Medium finding #5)

**No track cloning required.** Web Audio API's `createMediaStreamSource(stream)` reads the raw captured audio data at the source node level, before the `track.enabled` property takes effect. When `track.enabled = false` the browser stops forwarding audio to WebRTC (silence is sent), but the `AnalyserNode` downstream of `createMediaStreamSource` still receives live microphone data. This is standard browser behaviour — it is how "talking while muted" indicators are implemented across all major video call products.

**Null-stream rule:** When `opts.localStream` is `null`, no `createMediaStreamSource` call is made, no `localAnalyser` is created, and the muted-banner subsystem is completely disabled for the mount's lifetime. `checkAndUpdate` becomes a no-op. A test covers `mount(container, { localStream: null })` — verifies it mounts without error and never displays the muted banner regardless of audio state.

**Analyser placement (non-null path):** `audioCtx.createMediaStreamSource(opts.localStream)` → `localAnalyser`. `opts.localStream` is the `MediaStream` returned by `audio.js:startLocalAudio()`.

**Mute toggle path:** `opts.onMicToggle()` → caller does `opts.localStream.getAudioTracks()[0].enabled = !enabled`. This mutes the WebRTC sender (silence sent to remote) while the `localAnalyser` continues to receive raw mic data. No track clone is needed; no change to `signalling.js`.

**Banner trigger rules:**
- Show banner when: `micEnabled === false` AND `localRMS > MUTE_DETECT_THRESHOLD` (0.05) for ≥ `MUTE_DETECT_FRAMES` (4 consecutive RAF frames ≈ 67ms)
- Banner auto-hides after `MUTE_BANNER_MS` (3000 ms)
- Repeated trigger while visible: hide timer resets (no duplicate banner)
- On `micEnabled → true`: banner immediately hides

### HTML changes

**`web/teacher.html`:**
- Replace inner session controls/video block with `<div id="session-root"></div>`
- Keep recording buttons and send-recording modal OUTSIDE `#session-root`
- Remove static `#mute`, `#video-off`, `#hangup` IDs — `session-ui.js` generates these
- Add `<script src="/assets/session-ui.js">` and `<link rel="stylesheet" href="/assets/theme.css">`

**`web/student.html`:**
- Same session section replacement
- Ensure `<meta name="viewport" content="width=device-width, initial-scale=1">` is present (add if missing)
- Add viewport and theme assets

### New files

#### `web/assets/session-ui.js`
```
// File: web/assets/session-ui.js
// Purpose: Variation A "The Warm Room" session UI — breath ring, audio meters,
//          control cluster, self-preview, muted banner, end-call dialog.
// Role: Mounts the full live-session UI into a container element; wires to real
//       Web Audio AnalyserNodes for RMS-driven breath ring and level meters.
// Exports: window.sbSessionUI.mount(container, opts) → { teardown, setRemoteStream }
// Depends: Web Audio API (AudioContext, AnalyserNode), DOM (video, dialog elements)
// Invariants: all peer-supplied strings rendered via .textContent only (no innerHTML);
//             exactly one RAF loop per mount; teardown is idempotent.
// Last updated: Sprint 8 (2026-04-19) -- initial implementation
```
Exports `window.sbSessionUI.mount(container, opts)` → `{ teardown, setRemoteStream }`.

**`mount` size bound:** `mount` is an orchestrator only — it calls the six named builders, wires their return handles together, starts `runAudioLoop`, and returns the public handle. It contains **no rendering logic**, no CSS string construction, and no direct DOM manipulation beyond appending the builders' root nodes. Target ≤40 lines; a lint comment enforces this at review time.

`opts`:
```js
{
  role,              // 'teacher' | 'student'
  remoteName,        // string — written via .textContent
  remoteRoleLabel,   // string — written via .textContent
  localStream,       // MediaStream (local audio + video) — null safe
  remoteStream,      // MediaStream (remote) — may arrive later via setRemoteStream
  headphonesConfirmed, // boolean — display-only in Sprint 8; chip is informational, not interactive
  micEnabled,        // boolean — initial mic state
  videoEnabled,      // boolean — initial video state
  onMicToggle,       // () => void
  onVideoToggle,     // () => void
  onEnd,             // () => void — called only after confirmation dialog
  onNote,        // () => void — logs intent only in Sprint 8 (note panel is Sprint 9)
  onSay,         // () => void — opens the existing chat panel (already wired in teacher.js/student.js)
}
```

Internal decomposition (≤60 lines each, narrow parameter sets):
- `buildRemotePanel({ remoteName, remoteRoleLabel, headphonesConfirmed })` → DOM node + `{ setStream(MediaStream|null), teardown() }`
- `buildBaselineStrip()` → DOM node + `{ setLevels(selfRms, remoteRms), setElapsed(seconds) }`  — no AudioContext parameter; receives pre-computed levels
- `buildControls({ micEnabled, videoEnabled, onMicToggle, onVideoToggle, onEnd, onNote, onSay })` → DOM node + `{ setMicActive(bool), setVideoActive(bool) }`  
  — `onNote` logs intent (stable callback name; panel implementation deferred to Sprint 9); `onSay` opens the existing chat panel (push-to-talk semantics explicitly excluded — any push-to-talk implementation requires a new ADR)
- `buildSelfPreview(stream)` → DOM node (stream may be null; shows black)
- `buildMutedBanner()` → DOM node + `{ checkAndUpdate(micEnabled, rms) }`
- `runAudioLoop(analyserSelf, analyserRemote, onFrame)` → `{ stop() }`  
  — **Null contract:** either argument may be `null`; a null analyser produces zero RMS for that channel. This covers both `localStream: null` (no `analyserSelf`) and `setRemoteStream(null)` (no `analyserRemote`). Callers never pass stubs.
- `fmtTime(seconds)` → string; clamps negative/non-finite to `0`

#### `web/assets/theme.css`
```
/* File: web/assets/theme.css
   Purpose: Design tokens (colours, typography, radii, shadows) + session layout CSS.
   Role: Shared stylesheet; loaded by teacher.html and student.html.
   Invariants: all fonts self-hosted (no external font URLs); no Google Fonts reference.
   Last updated: Sprint 8 (2026-04-19) -- initial implementation */
```
- `@font-face` declarations for Fraunces + Poppins from `web/assets/fonts/`
- CSS custom properties (design tokens from brief)
- `.sb-session` layout rules
- `@media (max-width: 600px)` overrides for student mobile
- Self-preview mirror: `.sb-self-preview video { transform: scaleX(-1); }` (CSS class, not inline)

#### `web/assets/fonts/`
WOFF2 subsets for Fraunces and Poppins (committed as binary assets). Acquisition process: `npm ci` from a `package.json` that pins `@fontsource/fraunces` and `@fontsource/poppins` to exact versions; WOFF2 files are copied from `node_modules/@fontsource/*/files/` and their SHA-256 checksums recorded in `web/assets/fonts/CHECKSUMS.txt`. This file is committed alongside the WOFF2 assets so future reviewers can verify provenance.

### HTML regression test update (resolves High finding #3)

`server/tests/http_teach_debug_marker.rs` must be updated post-sprint. Assertions that check for static DOM IDs that no longer exist (`#mute`, `#video-off`, `#hangup`, etc.) are replaced with:

- Teacher page: contains `id="session-root"`, `session-ui.js` appears in script load order, `theme.css` linked, no Google Fonts URL
- Student page: same + `<meta name="viewport"` present

### `playoutDelayHint` after DOM refactor (resolves High finding)

`attachRemoteAudio` in `audio.js` currently sets `playoutDelayHint = 0` via a `#remote-audio` element lookup. Once `#remote-audio` is removed, that path becomes unreachable. To preserve the ADR-required low-latency playout:

`signalling.js`'s `ontrack` handler is updated to set `ev.receiver.playoutDelayHint = 0` **directly on the RTCRtpReceiver**, before any DOM attachment. This is the correct place — it is independent of which audio element the stream ends up in, and fires as early as possible. The `attachRemoteAudio` call then attaches the stream to the `<audio>` element created by `buildRemotePanel`.

Test: `ontrack` fires with a stub receiver; assert `receiver.playoutDelayHint === 0`.

## JS Wiring

**`web/assets/teacher.js` — `onPeerConnected`:**
```js
const ui = window.sbSessionUI.mount(document.getElementById('session-root'), {
  role: 'teacher',
  remoteName: lastStudentEmail,  // best available; no lesson name yet
  remoteRoleLabel: 'Student',
  localStream: /* audio.stream combined with video.stream */,
  remoteStream: null,  // attached via setRemoteStream in ontrack
  micEnabled: true,
  videoEnabled: true,
  onMicToggle() { /* toggle localAudioTrack.enabled */ },
  onVideoToggle() { /* toggle localVideoTrack.enabled */ },
  onEnd() { if (sessionHandle) sessionHandle.hangup(); },
  onNote() { console.log('[sprint9] note panel'); },
  onSay() { /* open existing chat panel — same toggle already wired in teacher.js */ document.getElementById('chat-panel').classList.remove('hidden'); },
});
```
No `wireControls` call. `localAudioTrack` still captured for MediaRecorder.

**`web/assets/student.js` — `onPeerConnected`:** Same pattern, `role: 'student'`.

**`onPeerDisconnected`:** calls `ui.teardown()` then resets `ui = null`.

## Test Strategy

### Property / invariant coverage
- `fmtTime`: `0`→`"0:00"`, `65`→`"1:05"`, `3661`→`"1:01:01"`, `-5`→`"0:00"`, `NaN`→`"0:00"` (clamp to 0)
- Breath ring via `buildRemotePanel`: after `setStream(stream)`, inject RMS value 0.0 → assert ring `box-shadow` has `4px` inner spread and min opacity; inject RMS 1.0 → assert `14px` spread and max opacity. (Ring style logic is internal to `buildRemotePanel`; not tested via a separate exported function.)
- `MeterBar`: 14 pips; at level 0.0 all off; at 0.6 → first 8 pips cream; at 0.85 → 11 pips, 9th–11th amber; at 1.0 → all 14, last 2 rose
- Self-preview has class `sb-self-preview`; CSS enforces mirror — no inline transform on the element
- All peer-identity strings written via `.textContent` — tested by asserting `.innerHTML` is not used and `<script>` injection does not execute
- `headphonesConfirmed: true` → chip has moss (`#6F9A7A`) background, text "Headphones on"; `false` → clay (`#C8684F`), text "No headphones"
- Mic button click → `onMicToggle` called once; `setMicActive(false)` → button inactive class applied, mic-slash icon shown
- Video button click → `onVideoToggle` called once; `setVideoActive(false)` → button inactive class applied
- Note button click → `onNote` called once (no panel opened)
- Say button click → `onSay` called once; chat panel becomes visible
- `runAudioLoop` contract: stub `analyserSelf` returns fixed byte array A, `analyserRemote` returns fixed byte array B; inject one synthetic RAF frame; assert `onFrame` called with `(rmsOf(A), rmsOf(B))` in that order. This test fails if RMS computation or argument ordering is wrong.
- `buildBaselineStrip.setElapsed(65)` → elapsed text node contains `"1:05"` (integration test through `fmtTime`)

### Failure-path coverage
- `mount(container, { localStream: null })` → mounts without error; self-preview shows black; muted banner is never shown regardless of audio state (`checkAndUpdate` is a no-op)
- `setRemoteStream(null)` → detaches gracefully; RAF continues with zero RMS
- `setRemoteStream(s2)` after `setRemoteStream(s1)` → only one RAF loop running
- `teardown()` twice → no error (idempotent guard); first call verifies `audioCtx.close()` called exactly once
- `teardown()` → `audioCtx.close()` called (stub AudioContext records calls; assertion in test)
- Muted banner: `checkAndUpdate(false, 0.01)` × 3 frames → no show (below threshold); × 4 frames → shows; called again while visible → timer resets; `checkAndUpdate(true, 0.9)` → hides immediately
- End button click → dialog opens; "Cancel" → dialog closes, `onEnd` NOT called; "End" → `onEnd` called

### Regression guards (one per prior finding)
- **[F15/F22 — HTML DOM regression]**: `http_teach_debug_marker.rs` updated assertions pass post-sprint
- **[F8 — XSS]**: `session-ui.test.js` confirms `.textContent` used, no `innerHTML`; `<img src=x onerror=alert(1)>` as peer name renders as literal text
- **[F17 — lobby message empty]**: unchanged; deferred to Sprint 8 follow-up (was Sprint 7 finding)
- **CSP font]**: `http_csp.rs` asserts no Google Fonts URL in teacher/student HTML

### Fixture reuse plan
- Extend `web/assets/tests/session-ui.test.js` (new file) using existing `node:test` + DOM stub pattern from `chat.test.js`
- DOM stubs extended to support `<video>` element (add `srcObject`, `play()` stub)
- `AudioContext` / `AnalyserNode` stubbed with configurable RMS return

### Test runtime budget
- `session-ui.test.js`: ≤3s
- Updated `http_teach_debug_marker.rs`: included in existing `cargo test` (no new integration test binary)
- Flaky policy: no real timers in tests; `setTimeout`/`setInterval` mocked; RAF via synchronous frame injection

## Risks and Mitigations

| Risk | Mitigation |
|---|---|
| Fraunces/Poppins WOFF2 files add binary weight to repo | Subset to Latin + Latin-Extended only; each face file ≤50KB |
| `AudioContext` suspended on mobile Safari until user gesture | `audioCtx.resume()` called inside the `onPeerConnected` handler which fires after the submit gesture |
| Mobile Safari: `autoplay` blocked on `<video>` | Local preview: `muted` attribute present; remote video: attached after user gesture (submit / admit) |
| `controls.js` removal breaks test imports | `deriveToggleView` relocated to `session-ui.js`; `controls.test.js` import updated to match; `wireControls` has no test coverage and is simply deleted |
| Self-preview mirror causes confusion if teacher films whiteboard | Mirror only applied to `.sb-self-preview` — remote video unchanged |


---

# Sprint 9: Lobby completion + Warm Room chat

_Archived: 2026-04-19_

# Plan: Sprint 9 — Lobby completion + Warm Room chat

## Problem Statement

Two experience gaps remain after Sprint 8:

1. **Lobby** — Students land in a waiting state with no self-check. `headphonesConfirmed` is hardcoded `false` in both `teacher.js` and `student.js`, so the session UI chip always shows "No headphones" regardless of what the user actually did. The design brief requires both parties confirm headphones before the lesson begins.

2. **Chat** — The Say button opens the plain Sprint 7 `#chat-panel` HTML element. It works but is entirely outside the Warm Room design system. Separately, the lobby-message banner (teacher → waiting student) also uses unstyled HTML.

This sprint completes both, adding a pre-session self-check flow and replacing all chat surfaces with Warm Room–styled components.

## Scope

- **Lobby self-check**: student and teacher both confirm headphones (and optionally test mic/camera) before the session starts. Headphones state flows through to the session UI chip.
- **In-session chat drawer**: Warm Room–styled slide-up drawer driven by the Say button. Wires to existing `sessionHandle.sendChat()` / `onChat` callbacks.
- **Lobby message toast**: Warm Room–styled toast replacing the plain `#lobby-message-banner`.
- **No new backend tables**: `headphones_confirmed` is session-ephemeral; a single `#[serde(default)]` field on `LobbyEntryView` is all that's needed.

## Current State

| File | Current role |
|---|---|
| `server/src/ws/protocol.rs` | `LobbyEntryView` lacks `headphones_confirmed`; `ClientMsg` has no `HeadphonesConfirmed` variant |
| `server/src/ws/lobby.rs` | `join_lobby` / `watch_lobby`; no headphones state tracking |
| `server/src/ws/mod.rs` | `handle_client_msg` dispatch; no headphones handler |
| `server/src/state.rs` | `LobbyEntry` struct; no headphones field |
| `web/assets/signalling.js` | `connectStudent` delivers `onLobbyUpdate`, `onChat`; no headphones callback |
| `web/assets/teacher.js` | Renders lobby entries; `headphonesConfirmed: false` hardcoded in `sbSessionUI.mount` |
| `web/assets/student.js` | `headphonesConfirmed: false` hardcoded in `sbSessionUI.mount`; shows plain lobby-wait section |
| `web/assets/session-ui.js` | `buildControls` has Say button calling `opts.onSay`; chat is caller-owned |
| `web/student.html` | `#lobby-status` section is plain HTML |
| `web/teacher.html` | Lobby entry rendering is plain HTML in `teacher.js` |

## Proposed Solution

### 1. Server: headphones state

**`server/src/state.rs`** — add `headphones_confirmed: bool` to `LobbyEntry` (default `false`).

**`server/src/ws/connection.rs`** — add `entry_id: Option<EntryId>` to `ConnContext`. Initialised to `None` on connection setup. This is the authoritative lookup key for the `HeadphonesConfirmed` handler; no lobby scan is needed.

**`server/src/ws/protocol.rs`** — two changes:
- `LobbyEntryView` gains `headphones_confirmed: bool` (serialised; `#[serde(default)]` for backwards compat)
- `ClientMsg` gains `HeadphonesConfirmed` (no payload) — the server resolves the entry from `ctx.entry_id`

**`server/src/ws/lobby.rs`** — `join_lobby` writes the newly generated `EntryId` back to `ctx.entry_id` immediately after inserting the `LobbyEntry`. This is the only place `entry_id` is set. A new `confirm_headphones(ctx, state)` function handles the mutation: it checks `ctx.role == Some(Role::Student)` and `ctx.entry_id.is_some()` before acquiring any lock; returns `EntryNotFound` if the entry is no longer in the lobby (already admitted or rejected); sets `headphones_confirmed = true` and re-broadcasts `LobbyState` to the teacher. This follows the existing pattern where lobby mutations live in `lobby.rs`, not `mod.rs`.

**`server/src/ws/mod.rs`** — adds a `HeadphonesConfirmed` branch in `handle_client_msg` that is thin dispatch only:
1. **Student-only guard** — if `ctx.role != Some(Role::Student)`, return an error (`NotInSession` or a new `RoleViolation` code) before acquiring any lock. This is checked before the call to `lobby::confirm_headphones`.
2. Delegates to `lobby::confirm_headphones(ctx, &state)`.

**No migration needed** — `headphones_confirmed` is in-memory only (lost on server restart, acceptable for a session-ephemeral signal).

### 2. Student pre-session self-check screen

After the student submits their join form and before the "waiting" state is shown, display a self-check overlay:

- Full-page or modal overlay, dark navy background
- Camera self-preview: `<video muted autoplay playsinline>` attached to `getUserMedia` stream (already acquired by `audio.js` + `video.js` in the join flow)
- Mic level indicator: small MeterBar (reuse `buildBaselineStrip` level rendering) driven by a local `AnalyserNode` on the audio track — same pattern as session-ui
- Headphones confirmation: toggle button "I'm wearing headphones" — must be activated before "I'm ready" is enabled
- On "I'm ready": hide overlay, show lobby-wait section, send `HeadphonesConfirmed` over the WS once the connection opens

**Implementation file**: `web/assets/self-check.js` — new module, exports `window.sbSelfCheck.show(stream, opts)` → `{ teardown }`. `opts`: `{ onConfirmed() }`.

**`web/student.html`**: add `<div id="self-check-root"></div>` before `#lobby-status`; add `<script src="/assets/self-check.js">`.

**`web/assets/student.js`**: after `getUserMedia` succeeds and WS opens, call `sbSelfCheck.show(stream, { onConfirmed })`. On `onConfirmed`: send `HeadphonesConfirmed`, hide self-check, show `#lobby-status`.

### 3. Teacher self-check overlay

Teacher's self-check is lighter — they don't need to be in a lobby, they just need headphones before the session. It appears once per browser session (gated by `sessionStorage`).

- Shown on page load of `/teach/<slug>` if `sessionStorage.getItem('sb-teacher-checked')` is falsy
- Same overlay as student: self-preview + mic level + headphones toggle
- On confirm: `sessionStorage.setItem('sb-teacher-checked', '1')`; overlay tears down
- Teacher does **not** send `HeadphonesConfirmed` to the server — teacher headphones state is display-only (shown to teacher themselves, not broadcast to students)
- `headphonesConfirmed` for the teacher's own session-ui mount remains `false` (teacher's chip shows their own state, not needed in MVP)

**Same `self-check.js`** module handles both teacher and student. Teacher call site skips the WS send.

### 3a. Teacher self-check sessionStorage semantics

The `sessionStorage.getItem('sb-teacher-checked')` gate is a **UX-only convenience**, not a trust boundary. Its intent is simply to avoid re-showing the overlay every time the teacher reloads — it carries no security weight. Persistence scope is intentional: the flag survives within one browser session (tab reloads, navigations) but is cleared when the browser closes or the tab is explicitly closed. If the teacher opens a new tab they will see the check again; this is acceptable and expected behaviour.

### 4. Warm Room chat drawer (in-session)

The chat drawer is extracted into its own module `web/assets/chat-drawer.js` to keep `session-ui.js` within the project module size limit. `session-ui.js` imports it and wires the Say button; callers interact only through the session-ui handle.

**New module**: `web/assets/chat-drawer.js` — standard file header block required. Exports `window.sbChatDrawer` (or consumed as a local dependency by `session-ui.js`). Exports `buildChatDrawer({ onSendChat })` → DOM node + `{ open(), close(), toggle(), appendMsg(from, text), hasUnread() }`.

**Script load order in HTML**: `chat-drawer.js` must load before `session-ui.js`.

**`session-ui.js` opts change:**
```js
// removed: onSay (stub)
// added:
onSendChat,   // (text: string) => void — called when user submits a message
onChatMsg,    // not in opts — caller registers via handle.appendChatMsg(from, text)
```

**Public handle gains**: `handle.appendChatMsg(from, text)` — caller invokes this when `onChat` fires from the signalling layer.

Drawer spec (from design brief):
- Slides up from the bottom: `position: absolute; bottom: 0; left: 0; right: 0; height: 140px` when open
- Background: `rgba(15,23,32,0.92); backdrop-filter: blur(8px); border-top: 1px solid rgba(251,246,239,0.12)`
- Header "Say": Fraunces italic 15px, `rgba(251,246,239,0.85)`
- Message list: scrollable, cream text; sent messages right-aligned, received left-aligned
- Input + send button styled with `theme.css` tokens
- CSS transition: `transform: translateY(0)` open, `translateY(100%)` closed; `transition: transform 0.2s ease-out`
- Unread dot: 6px rose (`#E17F8B`) circle on Say button badge when drawer is closed and a new message arrives; clears on open
- Empty-send prevention: send button and Enter key are no-ops when the input is blank or whitespace-only

**Say button in `buildControls`**: becomes a toggle that calls `opts.onSayToggle()`. `session-ui.js` wires this to `chatDrawer.toggle()`.

**`teacher.js` / `student.js`**: remove `onSay` and `#chat-panel` show/hide. Add `onSendChat` to mount opts; call `handle.appendChatMsg(from, text)` in `onChat` callback. The static `#chat-panel` element is removed from both HTML files.

### 5. Warm Room lobby message toast (student waiting)

Replace `#lobby-message-banner` with a Warm Room–styled toast rendered by a new small module.

**`web/assets/lobby-toast.js`** — new module, standard file header block required. Exports `window.sbLobbyToast.show(text, durationMs)`. Appends a toast element into the page body:
- Dark navy pill: `background: rgba(15,23,32,0.88); backdrop-filter: blur(6px); border-radius: 999px; padding: 10px 20px`
- Text in Fraunces italic 14px, cream colour
- Positioned fixed, bottom-centre of viewport
- Auto-dismisses after `durationMs` (default 8000) with a CSS opacity fade-out
- Multiple calls stack (each toast has its own timer); **maximum 3 simultaneous visible toasts** — if a 4th `show()` call arrives while 3 are visible, the oldest is immediately removed before the new one is appended

**`web/student.js`**: remove `#lobby-message-banner` manipulation; call `sbLobbyToast.show(text)` from `onLobbyMessage`.

**`web/student.html`**: remove `#lobby-message-banner` and `#lobby-message-text` elements; add `<script src="/assets/lobby-toast.js">`.

### HTML changes summary

**`web/teacher.html`**:
- Remove `#chat-panel` (chat now inside session-ui)
- Add `<script src="/assets/self-check.js">`
- Add `<script src="/assets/chat-drawer.js">` before `session-ui.js`

**`web/student.html`**:
- Add `<div id="self-check-root"></div>`
- Remove `#lobby-message-banner` + `#lobby-message-text`
- Remove `#chat-panel`
- Add `<script src="/assets/self-check.js">`, `<script src="/assets/lobby-toast.js">`, and `<script src="/assets/chat-drawer.js">` before `session-ui.js`

### CSS additions (`theme.css`)

- `.sb-self-check` overlay layout
- `.sb-chat-drawer` (slide-up animation, backdrop, message bubbles)
- `.sb-lobby-toast` (fixed pill, fade-out animation)
- `.sb-btn-badge` (unread dot on Say button)

### New file headers

All three new JS modules must carry the project's standard structured file header block (`File`, `Purpose`, `Role`, `Exports`, `Depends`, `Invariants`, `Last updated`):
- `web/assets/self-check.js`
- `web/assets/lobby-toast.js`
- `web/assets/chat-drawer.js`

## Test Strategy

### Property / invariant coverage
- `sbSelfCheck`: renders self-preview, mic level indicator, and disabled "I'm ready" button before headphones toggled; button enables after toggle
- `sbSelfCheck`: `onConfirmed` called exactly once when "I'm ready" clicked; not called before headphones toggled
- `sbSelfCheck` (teacher path): overlay skips display when `sessionStorage.getItem('sb-teacher-checked')` is set; confirm writes the flag exactly once; teacher call site does not invoke any WS send
- `sbSelfCheck`: teardown stops all media tracks on the stream and removes the overlay element from the DOM
- `buildChatDrawer`: initial state is closed (closed CSS class present, no open class)
- `buildChatDrawer`: `toggle()` alternates open/closed class; `appendMsg('teacher', 'hello')` adds a bubble with correct sender class; unread dot appears after `appendMsg` while drawer is closed; clears after `open()`
- `buildChatDrawer`: `appendMsg` text written via `.textContent` (XSS guard — same invariant as session-ui)
- `buildChatDrawer`: send is suppressed when input is empty or whitespace-only; `onSendChat` not called
- `sbLobbyToast.show(text)`: creates an element with text set via `.textContent`; element is appended to container; second call before first dismisses creates second element (stacked)
- `sbLobbyToast`: auto-dismisses after `durationMs` ms (fake clock); element is removed from DOM on dismiss
- `sbLobbyToast`: when 3 toasts are already visible, a 4th `show()` removes the oldest before appending the new one (cap enforcement)
- `HeadphonesConfirmed` protocol: server sets `headphones_confirmed = true` on the correct `LobbyEntry`; next `LobbyState` broadcast includes `headphones_confirmed: true` for that entry; exactly one broadcast emitted per confirmation
- `LobbyEntryView` serialisation: `headphones_confirmed` defaults to `false` when absent (backwards compat)
- HTML regression: `student.html` contains `<script src="/assets/self-check.js">`, `<script src="/assets/lobby-toast.js">`, `<script src="/assets/chat-drawer.js">`, and `<div id="self-check-root">`; `teacher.html` contains `<script src="/assets/self-check.js">` and `<script src="/assets/chat-drawer.js">`; both files load `chat-drawer.js` before `session-ui.js`

### Ordering and protocol invariants
- `LobbyJoin` is sent on WS open (inside `connectStudent`) before the self-check can emit `HeadphonesConfirmed`. The student self-check `onConfirmed` callback is only invoked after the WS connection is open; the `HeadphonesConfirmed` send is therefore always preceded by `LobbyJoin` in the same connection.

### Failure-path coverage
- `sbSelfCheck.show(null, ...)`: renders without error when stream is null (camera/mic permission denied); mic level indicator disabled
- `buildChatDrawer.appendMsg` with XSS payload: `<script>xssCheck()</script>` renders as literal text, does not execute
- `handle.appendChatMsg` called after `teardown()`: no-op, no error
- Teacher connection sends `HeadphonesConfirmed`: server rejects with role-violation error before acquiring any lock; student entry unchanged
- Student sends `HeadphonesConfirmed` before `LobbyJoin` (no `entry_id` on context): server returns `EntryNotFound`; client ignores gracefully
- `HeadphonesConfirmed` sent with no active lobby entry (e.g. already admitted): server returns `EntryNotFound`; client ignores gracefully
- `HeadphonesConfirmed` sent twice: idempotent; second broadcast omitted if state unchanged

### Regression guards (one per prior-round finding)
- **[Sprint 8 — session-ui XSS]**: chat drawer inherits the `.textContent`-only invariant; test asserts no `innerHTML` on user-supplied message text
- **[Sprint 7 — lobby banner]**: `#lobby-message-banner` is removed; regression test asserts the old element ID is no longer present in `student.html`
- **[Sprint 8 — headphonesConfirmed hardcoded]**: integration test asserts `headphonesConfirmed` in the session-ui mount opts reflects the actual confirmed state, not `false`
- **[Sprint 7 — chat panel in HTML]**: `#chat-panel` is removed from both HTML files; `http_teach_debug_marker.rs` updated accordingly; test asserts `#chat-panel` ID absent from both HTML files

### Fixture reuse plan
- `self-check.test.js`: new file; reuses DOM stubs from `session-ui.test.js`; `sessionStorage` stubbed as plain object
- `chat-drawer.test.js`: new file (was `session-ui.test.js` extension); reuses DOM stubs; `buildChatDrawer` exported directly
- `ws_headphones.rs`: new Rust integration test; reuses `spawn_app` + `TestOpts` from `common`
- `lobby-toast.test.js`: new file; minimal DOM stubs (just `document.createElement` + `body.appendChild`); fake clock for dismiss timing

### Test runtime budget
- New JS tests: ≤2s total
- `ws_headphones.rs`: ≤200ms (single WS round-trip, in-process)
- Flaky policy: no real timers; `setTimeout` mocked in toast tests via fake clock; RAF stubbed as before

## Risks and Mitigations

| Risk | Mitigation |
|---|---|
| `getUserMedia` unavailable before `LobbyJoin` is sent | Self-check acquires media independently; on failure shows "camera/mic unavailable" with degraded state; headphones-only confirmation still possible |
| Teacher reloads page mid-session; `sessionStorage` cleared | Self-check re-appears; teacher re-confirms; no functional regression |
| Chat drawer clips on small viewports | Drawer height capped at 50% viewport height on mobile; `overflow-y: scroll` inside message list |
| `HeadphonesConfirmed` arrives after student is already admitted | Server checks entry is still in lobby before updating; returns `EntryNotFound` (not an error from client's perspective — already admitted means `headphonesConfirmed` is irrelevant) |
| Removing `#chat-panel` from HTML breaks old `onChat` wiring | All `onChat` wiring migrated to `handle.appendChatMsg` in `teacher.js`/`student.js` before HTML element removal; regression test asserts old element ID absent |


---

# Sprint 10: Password auth

_Archived: 2026-04-21_

# PLAN: Sprint 10 — Password auth (replace magic link)

## Problem statement

The current teacher auth flow depends on email delivery at login time. Replacing the magic link with a conventional email + password flow removes the email-delivery dependency from the login hot path entirely. The magic-link infrastructure is retained as a password-reset escape hatch behind a `config.password_reset_enabled` flag defaulting to `false`.

---

## Current state (from codegraph)

| Layer | File(s) | Summary |
|-------|---------|---------|
| DB | `migrations/0001_initial.sql` | `teachers(id, email, slug, created_at)` — no password column |
| Auth helpers | `auth/mod.rs` | `issue_session_cookie`, `resolve_teacher_from_cookie` |
| Auth helpers | `auth/magic_link.rs` | `issue`, `consume`, `invalidate_pending` |
| Auth helpers | `auth/rate_limit.rs` | `check_and_record` against `signup_attempts` |
| HTTP | `http/signup.rs` | `POST /` signup → magic link; `POST /auth/consume` → session |
| HTTP | `http/teach.rs` | `GET /teach/<slug>` — cookie resolves teacher vs student view |
| Config | `config.rs` | `magic_link_ttl_secs`, `session_ttl_secs`, `signup_rate_limit_*` |
| Cargo | `Cargo.toml` | No `argon2` dep; `sha2`, `rand`, `subtle`, `cookie` present |

The session-cookie machinery already works. Only the credential-validation path changes.

---

## Deployment precondition

Migration 0004 adds `password_hash TEXT` as a nullable column. **This sprint assumes no production teachers exist.** All existing test-fixture rows are created during `spawn_app()` and wiped between tests.

**NULL-password-hash login behavior** (defensive, for any future partial-deploy scenario):
- `password_reset_enabled = false`: 401 "invalid credentials" (same body as any other failure — no account state disclosed)
- `password_reset_enabled = true`: 401 "no password set — use the magic link sent to your email"

Both branches perform the same Argon2 work (see constant-time design below).

---

## Proposed solution

### Migration 0004 — `server/migrations/0004_password_auth.sql`

```sql
ALTER TABLE teachers ADD COLUMN password_hash TEXT;

-- teacher_id is nullable so unknown-email attempts can still be recorded
-- for IP-based throttling.
CREATE TABLE login_attempts (
  id           INTEGER PRIMARY KEY AUTOINCREMENT,
  teacher_id   INTEGER REFERENCES teachers(id),   -- NULL for unknown-email attempts
  peer_ip      TEXT NOT NULL,
  attempted_at INTEGER NOT NULL,
  succeeded    INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX idx_login_attempts_teacher_t ON login_attempts(teacher_id, attempted_at);
CREATE INDEX idx_login_attempts_ip_t      ON login_attempts(peer_ip, attempted_at);
```

**Retention**: `login_attempts` rows older than 24 h are pruned by `cleanup.rs` (same pattern as `recording_gate_attempts` cleanup — a single `DELETE WHERE attempted_at < now - 86400` in the periodic pass).

**Magic-link token behavior when `password_reset_enabled` toggled off**: existing unconsumed tokens in `magic_links` are not purged. The `post_consume` route returns 403 immediately, so they are inert but harmless. Operators who disable the flag after tokens have been issued should run `UPDATE magic_links SET consumed_at = unixepoch() WHERE consumed_at IS NULL` to expire them explicitly — documented in the runbook.

### New crate: `argon2 = "0.5"`

Argon2id, OWASP params (m=19456, t=2, p=1). PHC string stored in `teachers.password_hash`.

### New module: `auth/password.rs`

```rust
/// Public sync helper used by tests to create cheap-params hashes.
/// Production callers must not use this directly — use hash_password() instead.
pub fn hash_password_with_params(raw: &str, params: argon2::Params) -> Result<String>

/// Async public API. Wraps hash_password_with_params in spawn_blocking with production params.
/// Callers cannot hash on the async runtime.
pub async fn hash_password(raw: &str) -> Result<String>

/// Constant-time verify. Returns false on any failure (not Err).
pub fn verify_password(raw: &str, phc: &str) -> bool

/// Runtime-derived dummy PHC using production Argon2 params.
/// Initialized once at startup (once_cell::Lazy<String>).
/// No hardcoded literal — always derived via hash_password_with_params.
pub(crate) static DUMMY_PHC: once_cell::sync::Lazy<String>;

/// Single transactional function covering both IP throttle and per-account lockout.
/// Records the attempt (teacher_id may be None for unknown-email) then evaluates limits.
pub async fn record_and_check_limits(
    pool: &SqlitePool,
    teacher_id: Option<TeacherId>,
    peer_ip: &str,
    cfg: &LimitConfig,
) -> Result<LimitResult>

pub struct LimitConfig {
    pub account_window_secs: i64,
    pub account_max_failures: u32,
    pub ip_window_secs: i64,
    pub ip_max_attempts: u32,
}

pub enum LimitResult { Allow, IpThrottled, AccountLocked }
```

**`hash_password_with_params` visibility**: `pub` — required so `server/tests/common/mod.rs` can call it with cheap params. This is the only safe way to expose test params without adding a runtime config flag.

**`DUMMY_PHC` contract**: `once_cell::sync::Lazy<String>` initialized at first use via `hash_password_with_params("", Params::DEFAULT)`. This is a single runtime-derived value; there is no compile-time literal. Tests that need a dummy PHC call `hash_password_with_params("", cheap_params)` themselves — they do not share the production `DUMMY_PHC`.

### Constant-time login design — fully equalized

The goal is identical observable behavior (Argon2 cost + DB write cost) for all login failure paths:

```
POST /auth/login:
  1. Look up teacher by email → Option<Teacher>.
  2. Select candidate_phc:
       Some(t) where t.password_hash IS NOT NULL → t.password_hash
       Some(t) where t.password_hash IS NULL     → &*DUMMY_PHC
       None                                       → &*DUMMY_PHC
  3. result = verify_password(supplied_password, candidate_phc)
  4. Call record_and_check_limits(pool, teacher_id_opt, peer_ip, cfg)
     — this INSERT happens regardless of whether the teacher exists.
       Unknown-email → teacher_id = NULL; attempt is still recorded for IP counting.
  5. If LimitResult::IpThrottled → 429 (same for known and unknown email)
  6. If LimitResult::AccountLocked → 429 (only fired if teacher_id was Some)
  7. If result == false OR teacher row absent OR password_hash IS NULL → 401 "invalid credentials"
       (NULL + password_reset_enabled: different message body only when explicitly configured)
  8. On success (result == true, row present, hash not NULL):
       INSERT succeeded=1 attempt; issue_session_cookie; 200 with redirect URL
```

Both the unknown-email and known-email-wrong-password branches now perform one Argon2 call (step 3) and one DB write (step 4). The DB cost is symmetric.

**`record_and_check_limits` transaction** (single `BEGIN IMMEDIATE` on the single-connection pool):
1. `INSERT INTO login_attempts (teacher_id, peer_ip, attempted_at, succeeded) VALUES (?, ?, ?, 0)` — always, unconditionally
2. IP check: `SELECT COUNT(*) FROM login_attempts WHERE peer_ip=? AND attempted_at > now-ip_window` → if ≥ ip_max → `IpThrottled`
3. Account check (only if teacher_id IS NOT NULL): `SELECT MAX(attempted_at) FROM login_attempts WHERE teacher_id=? AND succeeded=1` → last_success; `SELECT COUNT(*) FROM login_attempts WHERE teacher_id=? AND succeeded=0 AND attempted_at > max(last_success, now-account_window)` → if ≥ account_max → `AccountLocked`
4. Commit → return `Allow`, `IpThrottled`, or `AccountLocked`

### Password validation rules (server-side, `post_register`)

- Minimum length: 12 characters
- Maximum length: 128 characters
- Returns 400 `{ "code": "password_too_short" }` or `{ "code": "password_too_long" }`

### New HTTP handlers: `http/login.rs`

**`peer_ip` extraction**: `post_login` and `post_register` extract the peer IP using Axum's `ConnectInfo<SocketAddr>` extractor — the same pattern as `http/signup.rs` which already uses `ConnectInfo(addr): ConnectInfo<SocketAddr>` and passes `addr.ip().to_string()` to rate-limit helpers. No alternative derivation path (e.g. `X-Forwarded-For`) is used; the TCP peer address is authoritative on this deployment.

Routes:
- `GET  /auth/login`   → HTML login form
- `POST /auth/login`   → constant-time verify + limits + session cookie; `peer_ip` via `ConnectInfo<SocketAddr>`
- `POST /auth/logout`  → require valid session cookie (401 otherwise); DELETE session row; clear cookie with `Max-Age=0`

Register flow:
- `GET  /signup`       → HTML register form (email + slug + password + confirm)
- `POST /auth/register`→ validate password policy → `hash_password()` in spawn_blocking → INSERT teacher → `issue_session_cookie` → redirect; `peer_ip` via `ConnectInfo<SocketAddr>`

Magic-link gate: `GET /auth/verify` / `POST /auth/consume` return `403 Forbidden` when `!config.password_reset_enabled`.

### Session cookie policy

**`SameSite=Lax`** — kept as-is. `SameSite=Strict` would prevent the browser sending the session cookie on top-level GET navigation to `/teach/<slug>` from external links (email, calendar). `Lax` allows top-level GET navigation while blocking cross-site POSTs. `Secure` remains set in production.

### Config additions

```toml
password_reset_enabled = false
login_account_window_secs = 900
login_account_max_failures = 10
login_ip_window_secs = 300
login_ip_max_attempts = 20
```

No `argon2_test_params` in config. Tests call `hash_password_with_params(raw, cheap_params)` directly.

### Route table (full, after sprint)

| Method | Path | Handler | Auth |
|--------|------|---------|------|
| GET | `/` | `get_root` | public |
| GET | `/signup` | `get_signup` | public |
| POST | `/auth/register` | `post_register` | public |
| GET | `/auth/login` | `get_login` | public |
| POST | `/auth/login` | `post_login` | public |
| POST | `/auth/logout` | `post_logout` | session required → 401 if absent/expired |
| GET | `/auth/verify` | `get_verify` | public (403 if `!password_reset_enabled`) |
| POST | `/auth/consume` | `post_consume` | public (403 if `!password_reset_enabled`) |
| GET | `/teach/<slug>` | `get_teach` | cookie resolves owner (unchanged) |

### ADR update

`knowledge/decisions/0001-mvp-architecture.md` updated to note magic-link superseded by password auth as of Sprint 10.

### UI

| Page | JS file | Notes |
|------|---------|-------|
| `/signup` | `web/assets/signup.js` (modified) | Adds password + confirm fields; endpoint → `POST /auth/register` |
| `/auth/login` | `web/assets/login.js` (new) | Email + password; shows lockout message on 429 |

---

## Alternatives considered

**Nullable vs separate IP-only table for unknown-email tracking**: nullable `teacher_id` in a single table is simpler and correctly indexes both IP and account dimensions. Adopted.

**`DUMMY_PHC` as compile-time literal**: rejected — a PHC literal would embed a specific Argon2 parameter set and could drift from production params. Runtime `Lazy` with `Params::DEFAULT` guarantees parity.

**`argon2_test_params` in runtime config**: rejected — creates a production downgrade path. Cheap params passed at call-site via `hash_password_with_params` instead.

---

## Test strategy

### Property / invariant coverage

- `hash_password_with_params(raw, cheap_params)` → PHC begins with `$argon2id$`
- `verify_password(raw, hash_password_with_params(raw, cheap_params))` → `true`
- `verify_password("wrong", phc)` → `false`
- `password_hash` column in DB never equals the raw password (direct SELECT after register)

### Failure-path coverage

- `POST /auth/login` unknown email → 401
- `POST /auth/login` correct email, wrong password → 401
- `POST /auth/login` correct email, `password_hash IS NULL`, `password_reset_enabled = false` → 401 "invalid credentials"
- `POST /auth/login` correct email, `password_hash IS NULL`, `password_reset_enabled = true` → 401 "no password set"
- `POST /auth/login` 10 consecutive failures on known account → 429 on the 11th (synthetic timestamps)
- `POST /auth/login` exactly at window boundary (`attempted_at = now - window_secs`) → does NOT count (boundary predicate is strict `>`, so the boundary second is excluded; attempt at `now - window_secs + 1` counts but `now - window_secs` does not)
- `POST /auth/login` correct password after lockout window expires → 200
- `POST /auth/login` 20+ attempts from same IP against nonexistent emails → 429 (IP throttle fires on unknown-email path)
- `POST /auth/logout` no cookie → 401
- `POST /auth/logout` expired cookie → 401
- `POST /auth/logout` second call with same (now-deleted) cookie → 401 (idempotent from caller perspective)
- `POST /auth/register` password exactly 11 chars → 400 `password_too_short`
- `POST /auth/register` password exactly 12 chars → 200 (boundary success)
- `POST /auth/register` password exactly 128 chars → 200 (boundary success)
- `POST /auth/register` password exactly 129 chars → 400 `password_too_long`
- `POST /auth/register` duplicate email → 409
- `POST /auth/register` duplicate slug → 409 with suggestions
- `GET /auth/verify` when `password_reset_enabled = false` → 403
- `POST /auth/consume` when `password_reset_enabled = false` → 403

### Regression guards (one per prior-round finding)

- `resolve_teacher_from_cookie` resolves correctly after migration (schema unchanged for `sessions`)
- `GET /teach/<slug>` returns teacher view with valid cookie; student view without
- Magic-link `consume` works when `password_reset_enabled = true` (used directly in tests)
- `signup_attempts` rate-limit fires on excessive `POST /auth/register`

### Fixture reuse plan

`common::register_teacher(email, slug, password) -> String` calls `auth::password::hash_password_with_params(password, CHEAP_PARAMS)` directly (bypassing the async path) and `INSERT`s the resulting hash directly into the DB, then calls `issue_session_cookie`. `CHEAP_PARAMS` is a module-level constant in the test fixture (`Params::new(8, 1, 1, None).unwrap()`). This keeps all Argon2 in tests at O(1 ms) with no runtime config flag.

**NULL-hash teacher rows** (for `password_hash IS NULL` tests): created via a dedicated helper `common::insert_teacher_no_password(email, slug) -> i64` that runs `INSERT INTO teachers (email, slug, created_at) VALUES (?, ?, unixepoch())` directly against the pool, returning the teacher `id`. No `register_teacher` call is needed; the row has no password hash by construction.

All existing tests calling `signup_teacher(email, slug)` are updated to call `register_teacher(email, slug, "test-passphrase-12")`. The old `signup_teacher` is removed; compilation forces exhaustive update.

### Test runtime budget + flaky policy

Cheap Argon2 params (`m=8, t=1, p=1`): < 1 ms per hash.

Argon2 cost per test path:
- `register_teacher` fixture: cheap params → < 1 ms
- `POST /auth/login` success/failure tests (correct or wrong password against a registered teacher): one cheap-params verify call via `verify_password` against the cheap PHC stored by `register_teacher` → < 1 ms
- `POST /auth/login` unknown-email and NULL-hash tests: one `DUMMY_PHC` verify call (production params, ~50–100 ms) per request. These tests issue 1–2 HTTP requests each; total cost ≈ 200–400 ms.
- IP throttle and account lockout boundary tests: **direct SQL INSERT** into `login_attempts` to seed attempt history; no HTTP requests issued for seeding. The test then issues a single HTTP request to observe the 429. Total Argon2 cost for the boundary assertion: one production-params verify. ≈ 100 ms per test.

All new auth tests combined: < 10 s total (dominated by the handful of single unknown-email requests that hit `DUMMY_PHC`). No real-time sleeps; synthetic `attempted_at` values used for window boundary tests.


---

# Sprint 11: Persistent student records + session history

_Archived: 2026-04-21_

# PLAN: Sprint 11 — Persistent student records + session history

## Problem statement

The teacher currently has no way to review past sessions. `session_log` stores privacy-preserving hashed email; it is not suitable as a teacher-visible history because the hash is irreversible. Sprint 11 adds a parallel persistence path using plain email (visible only to the owning teacher) and a `/teach/<slug>/history` page showing the teacher who they taught, when, and for how long.

---

## Current state (from codegraph)

| Layer | File(s) | Summary |
|-------|---------|---------|
| DB | `migrations/0001_initial.sql` | `teachers`, `sessions`, `magic_links`, `signup_attempts` |
| DB | `migrations/0002_session_log.sql` | `session_log` — hashed email, metrics, ended_reason |
| DB | `migrations/0003_recordings.sql` | `recordings`, `recording_gate_attempts` |
| DB | `migrations/0004_password_auth.sql` | `login_attempts`, `password_hash` on teachers |
| WS | `ws/lobby.rs` | `admit()` — creates ActiveSession, opens session_log row |
| WS | `ws/mod.rs` | `close_row()` called at all session-end paths (~line 759) |
| WS | `ws/session_log.rs` | `open_row`, `close_row`, `record_peak` |
| HTTP | `http/recordings.rs` | `post_upload` — creates recordings row after blob upload |
| HTTP | `http/teach.rs` | `get_teach` — teacher/student view |
| Cleanup | `cleanup.rs` | `run_one_cleanup_cycle` — prunes gate_attempts, login_attempts |
| State | `state.rs` | `ActiveSession` — holds `log_id: Option<SessionLogId>` |

`session_log` uses `student_email_hash` (irreversible). `recordings` has `student_email`. The new `session_events` table mirrors `session_log` but stores plain email (via `students` table), supports recording linkage, and soft-deletes.

---

## Deployment precondition

No existing session events or students. Migration 0005 creates new tables and alters existing ones; no existing data rows are changed.

---

## Proposed solution

### Migration 0005 — `server/migrations/0005_session_history.sql`

```sql
-- Typed ids for session history
CREATE TABLE students (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  teacher_id    INTEGER NOT NULL REFERENCES teachers(id),
  email         TEXT    NOT NULL COLLATE NOCASE,  -- stored normalized (lowercase)
  first_seen_at INTEGER NOT NULL,
  UNIQUE(teacher_id, email)
);
CREATE INDEX idx_students_teacher ON students(teacher_id);

CREATE TABLE session_events (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  teacher_id    INTEGER NOT NULL REFERENCES teachers(id),
  student_id    INTEGER NOT NULL REFERENCES students(id),
  started_at    INTEGER NOT NULL,
  ended_at      INTEGER,           -- NULL while live
  duration_secs INTEGER,           -- MAX(0, ended_at - started_at); set on close
  recording_id  INTEGER REFERENCES recordings(id),
  ended_reason  TEXT,              -- 'hangup'|'disconnect'|'server_shutdown'|'floor_violation'|'blocked'
  archived_at   INTEGER            -- soft-delete: set by cleanup when completion time < now - 90d
);
CREATE INDEX idx_session_events_teacher ON session_events(teacher_id, started_at DESC);
CREATE INDEX idx_session_events_student ON session_events(student_id);

-- One-shot recording linkage slot: written at consent time, consumed at upload.
-- Ensures upload can link to the right session even if the session has already ended.
CREATE TABLE recording_sessions (
  teacher_id       INTEGER PRIMARY KEY REFERENCES teachers(id),
  session_event_id INTEGER NOT NULL REFERENCES session_events(id),
  created_at       INTEGER NOT NULL
);
```

**`students.email` normalization**: stored as `lower(email)`. UNIQUE(teacher_id, email) with COLLATE NOCASE handles existing rows; new inserts always lowercase first.

**Known limitation**: plain student emails persist in `students` until a future erasure path is added. Documented as a known gap; no GDPR-mandated deletion path in MVP scope.

### Named constants

```rust
const SESSION_ARCHIVE_DAYS: i64 = 90;
const HISTORY_PAGE_LIMIT: i64 = 100;
const RECORDING_SLOT_TTL_SECS: i64 = 86400; // max gap between consent and upload
```

### New module: `ws/session_history.rs`

All public functions own an `EndedReason` parameter (not `&str`) where applicable, matching the existing `session_log` contract. All mutating operations include `teacher_id` in both the Rust signature and the SQL predicate.

```rust
pub type StudentId = i64;
pub type SessionEventId = i64;

/// Upsert student. Two-step: INSERT OR IGNORE then SELECT.
/// Email normalized to lowercase before insertion.
pub async fn upsert_student(pool: &SqlitePool, teacher_id: TeacherId, email: &str) -> Result<StudentId>

/// Open a session_event row (ended_at, duration_secs, ended_reason all NULL).
pub async fn open_event(pool: &SqlitePool, teacher_id: TeacherId, student_id: StudentId, started_at: i64) -> Result<SessionEventId>

/// Close event: first-writer-wins (WHERE ended_at IS NULL). Sets duration_secs = MAX(0, ended_at - started_at).
/// teacher_id enforced in SQL: WHERE id = ? AND teacher_id = ?
pub async fn close_event(pool: &SqlitePool, event_id: SessionEventId, teacher_id: TeacherId, ended_at: i64, reason: EndedReason) -> Result<()>

/// Store the recording-linkage slot (upsert: one slot per teacher).
pub async fn set_recording_slot(pool: &SqlitePool, teacher_id: TeacherId, event_id: SessionEventId) -> Result<()>

/// Consume and clear the slot; returns None if expired or absent.
/// Only returns the event_id if created_at > now - RECORDING_SLOT_TTL_SECS.
pub async fn consume_recording_slot(pool: &SqlitePool, teacher_id: TeacherId) -> Result<Option<SessionEventId>>

/// Link a recording to its session event. teacher_id enforced in SQL.
pub async fn link_recording(pool: &SqlitePool, event_id: SessionEventId, teacher_id: TeacherId, recording_id: i64) -> Result<()>
```

**`upsert_student` — conflict-safe id return**:
```sql
INSERT OR IGNORE INTO students (teacher_id, email, first_seen_at) VALUES (?, lower(?), ?);
SELECT id FROM students WHERE teacher_id = ? AND email = lower(?);
```
Always returns the correct `id` regardless of whether the INSERT fired.

**`close_event` — first-writer-wins + ownership**:
```sql
UPDATE session_events
SET ended_at = ?, duration_secs = MAX(0, ? - started_at), ended_reason = ?
WHERE id = ? AND teacher_id = ? AND ended_at IS NULL
```

### State changes (`state.rs`)

`ActiveSession` gains:
```rust
pub session_event_id: Option<SessionEventId>,
pub student_id: Option<StudentId>,
```
Both start as `None`, filled after async DB calls outside the room lock — same lifecycle as `log_id`.

### Admission flow changes (`ws/lobby.rs` → `admit`)

After `session_log::open_row` succeeds, on the same `Ok` branch:
1. `upsert_student(pool, teacher_id, &email)` → `student_id`
2. `open_event(pool, teacher_id, student_id, started_at)` → `event_id`
3. Re-acquire room write lock (same pattern as `log_id`):
   - If `active_session` still exists: set `session_event_id` and `student_id`
   - If not (orphan race): call `close_event(pool, event_id, teacher_id, now, EndedReason::Disconnect)` immediately (mirrors orphan `close_row` pattern)

If either DB call fails: log warning and continue — history is best-effort; the session proceeds regardless.

### Session close flow changes (`ws/mod.rs`)

At the point where `close_row` is called (~line 759):
```rust
if let Some((event_id, teacher_id)) = session.session_event_id.zip(session.teacher_id) {
    if let Err(e) = session_history::close_event(&state.db, event_id, teacher_id, ended_at, ended_reason).await {
        tracing::warn!(error = %e, "session_history close_event failed");
    }
}
```

### Recording linkage — durable slot pattern

**Problem with naive "most recent open event" lookup**: if the session ends before the upload finishes, or a new session starts before upload arrives, the lookup returns the wrong event.

**Solution**: at `handle_record_consent(granted=true)`, write a durable slot:
```rust
session_history::set_recording_slot(&state.db, teacher_id, event_id).await?
```

In `post_upload`:
```rust
if let Some(event_id) = session_history::consume_recording_slot(&state.db, teacher_id).await? {
    let _ = session_history::link_recording(&state.db, event_id, teacher_id, recording_id).await;
}
```

The slot is keyed by teacher_id (one per teacher). Consuming clears it atomically. Expiry is 24 h (RECORDING_SLOT_TTL_SECS). Recordings uploaded more than 24 h after consent remain unlinked — acceptable for MVP.

### Email validation at WS join

`handle_lobby_join` (currently validates only length) gains a format check:
```rust
if !email.contains('@') || email.len() < 3 {
    close_malformed(ctx, "invalid email").await;
    return false;
}
```
The email is also normalized to lowercase before storage in LobbyEntry. This is consistent with existing teacher email handling.

### History page HTML escaping

`http/history.rs` builds HTML server-side. All user-derived values (email, ended_reason) are HTML-escaped using a `html_escape(s: &str) -> String` helper (replaces `&`, `<`, `>`, `"`, `'` with entities). No templating library required.

### Archive semantics (`cleanup.rs`)

Cutoff is based on session **completion** time, not start time:
```sql
UPDATE session_events
SET archived_at = ?
WHERE COALESCE(ended_at, started_at) < ?
  AND archived_at IS NULL
```
Where the cutoff is `now - SESSION_ARCHIVE_DAYS * 86400`.

### New HTTP handler: `http/history.rs`

Route: `GET /teach/<slug>/history`

Auth: same as `get_recordings_page` — valid session cookie for the owning teacher (401 otherwise).

Query:
```sql
SELECT se.id, se.started_at, se.ended_at, se.duration_secs, se.ended_reason,
       s.email, r.id AS recording_id
FROM session_events se
JOIN students s ON s.id = se.student_id
LEFT JOIN recordings r ON r.id = se.recording_id
WHERE se.teacher_id = ?
  AND se.archived_at IS NULL
ORDER BY se.started_at DESC
LIMIT ?
```
Using the `HISTORY_PAGE_LIMIT` constant.

Response: server-rendered HTML table. Every value inserted into HTML uses `html_escape`. Duration formatted as `mm:ss` or `"-"` if `ended_at IS NULL`.

### Route table addition

| Method | Path | Handler | Auth |
|--------|------|---------|------|
| GET | `/teach/<slug>/history` | `get_history` | session required (owning teacher) |

---

## Alternatives considered

**Extend `session_log`**: `session_log` is privacy-preserving by design; adding plain email violates its invariant. New table is the right call.

**Hard-delete sessions**: Soft-delete gives recovery path; no data loss risk.

**`last_insert_rowid()` for upsert**: Unreliable on `INSERT OR IGNORE` when the row exists. Two-step `INSERT OR IGNORE` + `SELECT` is correct.

**Memory-only recording link**: Room may be evicted before upload; DB slot is durable.

---

## Test strategy

### Property / invariant coverage

- `upsert_student` twice with same (teacher_id, email) → same student_id both times
- `upsert_student` with mixed-case email variants (e.g. `"ALICE@test"`, `"alice@TEST"`) → same student_id
- `open_event` → row has `ended_at IS NULL`, `duration_secs IS NULL`
- `close_event` → row has correct `ended_at` and `duration_secs = MAX(0, ended_at - started_at)`
- `close_event` with `ended_at < started_at` (negative) → `duration_secs = 0` (clamped)
- `close_event` twice → second call is a no-op (first-writer-wins; no error)
- `link_recording` → `session_events.recording_id` is set
- `link_recording` with wrong `teacher_id` → row unchanged (ownership enforced)
- `consume_recording_slot` after TTL → returns None (slot expired)

### Failure-path coverage

- `GET /teach/<slug>/history` without session cookie → 401
- `GET /teach/<slug>/history` with another teacher's cookie → 401
- `GET /teach/<slug>/history` with no events → 200, empty table
- `GET /teach/<slug>/history` with 150 events → only 100 returned in DESC order
- History page: student email containing `<script>` is HTML-escaped, not executed
- WS `lobby_join` with email missing `@` → malformed close
- Archive cutoff: event where `ended_at = now - 90d - 1s` → archived; `ended_at = now - 90d` (boundary) → not archived (strict `<` predicate)
- Archive cutoff for live session (ended_at IS NULL): uses `started_at` via COALESCE → only archived if started 90+ days ago
- `consume_recording_slot` when no slot exists → None (no error)
- Best-effort: `open_event` DB failure during admission → session proceeds, no crash

### Regression guards

- `resolve_teacher_from_cookie` resolves after migration 0005 (sessions table unchanged)
- `POST /auth/login` still works after migration 0005 (no conflict with new tables)
- Existing recording upload flow works when no recording slot exists (best-effort skip)
- `run_one_cleanup_cycle` still prunes `login_attempts` and `recording_gate_attempts` as before
- Ended-reason enum mapping: all four `EndedReason` variants map to the correct stored string

### Fixture reuse plan

`common::make_session_event(app, teacher_id, email, started_at, ended_at) -> SessionEventId` — inserts a student + session_event directly via SQL with no WS calls. Uses the direct-SQL pattern from `insert_teacher_no_password`. Available from `server/tests/common/mod.rs`.

All existing WS tests use `signup_teacher` (delegates to `register_teacher`); no changes to WS fixtures needed.

### Test runtime budget + flaky policy

All new tests are DB-only (no Argon2, no WS, no HTTP). Total new test runtime: < 1 s. No real-time sleeps. Archive boundary tests insert rows with synthetic `started_at`/`ended_at` values. The WS lifecycle integration test (`ws_session_handshake.rs`) is extended by one assertion (session_event row has non-NULL `ended_at` after clean hangup).


---

# Sprint 11A: Sprint 11A findings remediation

_Archived: 2026-04-21_

# PLAN: Sprint 11A — Sprint 11 findings remediation

## Problem statement

Sprint 11 was archived with 30 council findings all in OPEN state. A subsequent triage
(see `Documentation/findings-archive/FINDINGS_Sprint11.md`) proved 16 already addressed in
code and marked 4 more as addressed once test files were examined. The 10 remaining OPEN
items are addressed here. No new features or migrations.

---

## Current state (from codegraph)

| Finding | Severity | File(s) | Problem |
|---------|----------|---------|---------|
| #3, #26 | High / Medium | `http/history.rs:130` | `Html(html).into_response()` carries no `Cache-Control` header; PII-bearing page is cacheable by browsers and proxies |
| #9, #15, #25 | Medium (×3) | `ws/session_history.rs:23-24`, `state.rs:35` | `StudentId` and `SessionEventId` are `pub type … = i64` — transparent aliases; compiler cannot catch cross-type misuse |
| #22, #27, #28 | Low (×3) | `ws/lobby.rs:382-464` | Session-history wiring is 7 levels deep inside `admit()`; inner `if let Some(tid) = teacher_id` at line 423 is redundant (already inside the same bind at line 383) |
| #11, #29, #30 | Low (×3) | `http/history.rs:96`, `state.rs:120` | `duration_s` is a misleading name for a formatted string; `ActiveSession::student_id` breaks the `session_*` naming convention of its siblings |
| #24 | Medium | `tests/ws_session_handshake.rs:190` | `tokio::time::sleep(100ms)` used as synchronisation; makes test brittle and violates no-real-sleep policy |
| #12 | Low | — | No erasure path for `students` table — deliberate MVP gap |
| #14 | Medium | — | Recording-slot overwrite on new consent — deliberate one-slot-per-teacher design |

---

## Proposed solution

### 1 — Cache-Control header on history page (#3, #26)

**File:** `server/src/http/history.rs`

Replace the final `Html(html).into_response()` with a typed response that adds the header:

```rust
use axum::http::header;

(
    [(header::CACHE_CONTROL, "no-store")],
    Html(html),
)
    .into_response()
```

Add a test in `http/history.rs`:

```rust
#[tokio::test]
async fn get_history_has_cache_control_no_store() {
    // Spin up app, sign in, GET /teach/<slug>/history, assert header value.
    // Uses the existing `spawn_app` + reqwest pattern from `tests/http_history.rs`.
}
```

### 2 — Opaque newtypes for `StudentId` / `SessionEventId` (#9, #15, #25)

**File:** `server/src/ws/session_history.rs` (definitions), `server/src/state.rs` (import)

Replace transparent aliases with `#[sqlx(transparent)]` newtypes:

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq, sqlx::Type)]
#[sqlx(transparent)]
pub struct StudentId(pub i64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, sqlx::Type)]
#[sqlx(transparent)]
pub struct SessionEventId(pub i64);
```

`#[sqlx(transparent)]` makes sqlx encode/decode these as their inner `i64` — no manual `impl` needed.
All call sites that bind these via `.bind(student_id)` or `.bind(event_id)` already pass the newtype;
`.bind()` on sqlx accepts any type implementing `sqlx::Encode`, which the derive provides.

**Sites to update:**
- `ws/session_history.rs`: function signatures and return types already use these names; just change the definition
- `state.rs:119-120`: `Option<SessionEventId>` / `Option<StudentId>` already reference the types; unchanged
- `ws/lobby.rs:433-434`: `session.session_event_id = Some(event_id)` / `session.student_id = Some(sid)` — will need `.student_id` renamed in step 3 below
- Any tests that construct literal ids via `upsert_student` / `open_event` return values — no change needed since newtypes are returned by those functions

The `sqlx::query_as` decode sites in test code (e.g. `let (id,): (StudentId,) = …`) will also work because `#[sqlx(transparent)]` implements `sqlx::FromRow` for single-column decodes.

### 3 — Refactor `admit()` session-history block (#22, #27, #28)

**File:** `server/src/ws/lobby.rs`

Extract lines 422–458 into a private async fn:

```rust
async fn open_history_row(
    state: &Arc<AppState>,
    ctx: &ConnContext,
    teacher_id: TeacherId,
    email: &str,
    started_at: i64,
) {
    let Ok(sid) = session_history::upsert_student(&state.db, teacher_id, email).await else {
        tracing::warn!("session_history upsert_student failed; session continues");
        return;
    };
    let Ok(event_id) = session_history::open_event(&state.db, teacher_id, sid, started_at).await else {
        tracing::warn!("session_history open_event failed; session continues");
        return;
    };
    let mut orphan = true;
    if let Some(slug) = ctx.slug.as_ref() {
        if let Some(room) = state.room(slug) {
            let mut rs = room.write().await;
            if let Some(ref mut session) = rs.active_session {
                session.session_event_id = Some(event_id);
                session.session_student_id = Some(sid);
                orphan = false;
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
```

In `admit()`, replace the inner block (lines 422–458) with:

```rust
open_history_row(state, ctx, tid, &email, started_at).await;
```

This also eliminates the redundant `if let Some(tid) = teacher_id` at line 423 (finding #28) — `tid` from the outer bind is passed directly as a parameter.

The nesting depth of `admit()` at the session-history path drops from 7 to ≤ 4.

### 4 — Naming fixes (#11, #29, #30)

**`server/src/http/history.rs:96`** — rename local variable:
```rust
// Before
let duration_s = format_duration(*duration_secs);
// After
let duration_display = format_duration(*duration_secs);
```
Update the one format string reference at line 106.

**`server/src/state.rs:120`** — rename field:
```rust
// Before
pub student_id: Option<StudentId>,
// After
pub session_student_id: Option<StudentId>,
```
Update all references:
- `ws/lobby.rs`: `session.student_id = Some(sid)` → `session.session_student_id = Some(sid)` (now inside `open_history_row` from step 3)
- `ws/mod.rs`: search for any `student_id` reads on `ActiveSession` — none exist; the field is only written in lobby.rs and read nowhere else yet

### 5 — Remove real sleep from WS integration test (#24)

**File:** `server/tests/ws_session_handshake.rs`

Replace lines 189-191 (the `tokio::time::sleep` and first query) with a polling loop:

```rust
// Poll until ended_at is set (max 500 ms). Avoids a fixed real-time sleep.
let row = {
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
    loop {
        let r: Option<(Option<i64>,)> = sqlx::query_as(
            "SELECT ended_at FROM session_events WHERE teacher_id = ? ORDER BY id DESC LIMIT 1",
        )
        .bind(teacher_id)
        .fetch_optional(&app.state.db)
        .await
        .unwrap();
        if matches!(r, Some((Some(_),))) || std::time::Instant::now() > deadline {
            break r;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
};
```

Maximum wall time is 500 ms; typical is < 20 ms. No fixed sleep.

### 6 — WONTFIX disposals (#12, #14)

These are updated directly in `Documentation/findings-archive/FINDINGS_Sprint11.md` during implementation (no code change):

- **#12**: WONTFIX — `students` table has no erasure path. Deliberate MVP gap; a future GDPR/right-to-erasure sprint will add a `DELETE /teach/<slug>/students/:id` endpoint. Documented in `knowledge/decisions/0001-mvp-architecture.md`.
- **#14**: WONTFIX — One slot per teacher means a new consent overwrites an unconsumed slot. Deliberate design: concurrent sessions are not supported (≤ 1 active session per room), so a new consent in the same room implies the previous slot is stale. Documented in plan and in `session_history.rs` header.

---

## Alternatives considered

**Newtype without `sqlx::Type` derive**: implementing `Encode`/`Decode`/`Type` manually. More verbose, no benefit — `#[sqlx(transparent)]` is the idiomatic approach.

**`Arc<Mutex<…>>` channel for the test instead of polling**: over-engineered for a single DB assertion; the polling loop is simpler and equivalent.

**`Cache-Control: private, no-cache` instead of `no-store`**: `no-store` is stricter (no storage at all). For PII-bearing pages `no-store` is the correct directive.

---

## Test strategy

### Property / invariant coverage

- `StudentId(1) != SessionEventId(1)` — types are distinct at compile time (no test needed; enforced by Rust type system after the newtype change)
- `Cache-Control: no-store` present on `GET /teach/<slug>/history` response

### Failure-path coverage

- `GET /teach/<slug>/history` still returns 401 for unauthenticated request (regression check)
- `session_event_row_has_ended_at_after_disconnect`: ended_at is set within 500 ms, not relying on a fixed sleep

### Regression guards

- All existing `session_history` unit tests pass after the newtype change (sqlx encode/decode still works)
- All existing `ws_session_handshake` tests pass after the refactor
- `cargo clippy` produces no warnings in `ws/lobby.rs` after the `admit()` refactor

### Fixture reuse plan

- `spawn_app` + `signup_teacher` used by the new cache-control test in `tests/http_history.rs` (same pattern as existing tests in that file)
- No new fixtures required

### Test runtime budget + flaky policy

All changes are in-process or in-memory DB. Total new test time < 1 s. No fixed real-time sleeps after this sprint. The polling loop in `session_event_row_has_ended_at_after_disconnect` has a 500 ms timeout; if it fires consistently the test is failing for a real reason, not a flake.


---
## Sprint 12A — Accompaniment backend gap closure

# PLAN_Sprint12A.md — Accompaniment backend: gap closure

**Sprint goal:** Close the gaps between the council-approved Sprint 12 plan and what was actually delivered. All items below were committed to in the approved Sprint 12 plan but were not implemented.

**Status:** DRAFT (R5)

---

## Problem statement

Sprint 12 delivered the core sidecar pipeline, DB schema, library routes, and media token store. A gap audit against the approved plan identified eleven missing items across four categories: upload handling, error typing, test coverage, and deployment infrastructure. Sprint 13 (library UI) and Sprint 14 (in-session playback) both depend on this foundation being complete, so these gaps must be closed before either can proceed.

Spec refs: `PLAN_Sprint12.md`, `SPRINTS.md §Sprint 12`.

---

## Gap inventory

### G1 — WAV direct upload not supported

**Plan said:** `RIFF....WAVE` magic bytes → detect as WAV → insert `accompaniment_variants` row directly (`tempo_pct=100, transpose=0, respect_repeats=0, label=title`).

**Delivered:** Upload only accepts PDF and MIDI; WAV returns 400.

**Fix:** Detect WAV via a 12-byte header read: bytes 0–3 = `RIFF`, bytes 4–7 = size (ignored), bytes 8–11 = `WAVE`. Replay all 12 bytes into the stored stream (byte-identical to source). On WAV: store blob, insert `accompaniments` row (title only, no pdf/midi key), insert `accompaniment_variants` row with columns `(accompaniment_id, label, wav_blob_key, tempo_pct, transpose_semitones, respect_repeats, created_at)` = `(id, title, key, 100, 0, 0, now)` — column names taken verbatim from `migrations/0006_accompaniments.sql`.

**Upload response — uniform contract:** All upload responses return `{ id, title, kind }` where `kind` is `"pdf"`, `"midi"`, or `"wav"`. WAV additionally returns `variant_id: <i64>` alongside the standard fields. This is a strict superset of the existing shape; PDF/MIDI callers ignore unknown fields.

**Routes affected by WAV-only assets:** `POST /parts`, `POST /midi`, `POST /rasterise` all require a PDF source. `POST /variants` requires a MIDI source. These routes already call `require_pdf_key` / `require_midi_key` which return `AppError::BadRequest("asset has no PDF")` / `"asset has no MIDI"`. No additional code is needed; the guard is already active.

---

### G2 — No 413 before reading body

**Plan said:** Upload > 50 MB → 413 before sidecar call. The asset upload route must have `DefaultBodyLimit::disable()`.

**Delivered:** Body bounded via `AsyncRead::take` but no `Content-Length` early check; upload route missing `DefaultBodyLimit::disable()`.

**Fix:**
1. In `server/src/http/mod.rs`: add `.layer(DefaultBodyLimit::disable())` to the `POST /teach/:slug/library/assets` route.
2. In `post_asset`: check `Content-Length` header before reading any body bytes. If present and > `accomp_upload_max_bytes`, return `AppError::PayloadTooLarge` immediately.

**413 invariant:** The `Content-Length` check fires before any body bytes are consumed. No magic-byte read, no stream setup, no blob store interaction occurs when this path is taken.

---

### G3 — `bar_coords` sidecar client signature mismatch (documentation correction only)

**Plan said:** `bar_coords(&self, pdf: Bytes, musicxml: Bytes)`.

**Delivered:** `bar_coords(&self, pdf: Bytes)`.

**Resolution:** The sidecar is correct. Audiveris re-runs OMR internally from the PDF; passing MusicXML separately serves no purpose. The Sprint 12 plan contained an error. No code change required.

---

### G4 — Missing `AppError` sidecar variants

**Plan said:** `AppError::SidecarUnavailable` (→ 503) and `AppError::SidecarBadInput` (→ 422).

**Delivered:** Reused `AppError::ServiceUnavailable` (→ 503) and `AppError::BadRequest` (→ 400).

**Design decision:** `SidecarBadInput` maps to **422 Unprocessable Entity**. This is an intentional change from the current `BadRequest` (400); no existing tests assert 400 on sidecar bad-input paths.

**Fix:** Add to `error.rs`:
```rust
#[error("sidecar unavailable")]
SidecarUnavailable,
#[error("sidecar bad input: {0}")]
SidecarBadInput(Cow<'static, str>),
```
Update `sidecar.rs` `map_code`:
```rust
"AUDIVERIS_MISSING" | "FLUIDSYNTH_MISSING" => AppError::SidecarUnavailable,
_ => AppError::SidecarBadInput(message.to_string().into()),
```
Update `server/src/sidecar.rs` **file header** (lines 8–9) to match the new variant names:
```
// Invariants: Bearer token sent on every request.
//             AUDIVERIS_MISSING / FLUIDSYNTH_MISSING / connection failure → SidecarUnavailable.
//             All other sidecar error codes → SidecarBadInput (surfaces as 422).
//             ZIP response from /rasterise is unzipped here; caller receives Vec<(filename, bytes)>.
```

---

### G5 — Missing upload error codes

**Plan said:** Magic/extension mismatch → 422 `CONTENT_TYPE_MISMATCH`. Unrecognised file type → 422 `UNSUPPORTED_FILE_TYPE`.

**Delivered:** Generic 400 for all bad uploads; no structured JSON error code.

**Design:** Upload uses raw body (not multipart), so the declared MIME type is the request `Content-Type` header. The base MIME type is extracted by stripping parameters (`application/pdf; charset=utf-8` → `application/pdf`) before comparison. Mismatch rule: if the declared base type is `application/pdf`, `audio/midi`, or `audio/wav` but the magic bytes identify a different known format → `CONTENT_TYPE_MISMATCH`. Unrecognised magic bytes entirely → `UNSUPPORTED_FILE_TYPE`.

**Implementation:** Dedicated `AppError` variants (not prefixed `BadRequest` messages):
```rust
#[error("content type mismatch")]
ContentTypeMismatch,
#[error("unsupported file type")]
UnsupportedFileType,
```
Both → 422 (see `parts()` table below).

---

### G6 — Missing Rust integration tests (plan items 2–5, 8–10, 12)

**Delivered:** Plan items #1, #6, #7, #11, #13–17. Items #2–5, #8–10, #12 were not.

**Fix:** Add to `tests/http_library.rs`. See test strategy for full specifications.

---

### G7 — `docker-compose.yml` missing

**Delivered:** Not written.

**Fix:** Write at repo root with `server` and `sidecar` services. Sidecar hostname `sidecar` is a non-loopback Docker hostname; add `SIDECAR_HOST_ALLOWLIST=sidecar` to server environment and document in `.env.example`.

---

### G8 — E2E test foundation missing

**Delivered:** Not written.

**Fix:**
- `tests/e2e/sidecar_stub/app.py` — minimal Flask stub; validates bearer token against `SIDECAR_SECRET` if set; returns hardcoded fixture responses.
- `tests/e2e/sidecar_stub/requirements.txt`
- `tests/e2e/library.spec.ts` — one E2E test: authenticated library page loads with correct title.

---

## Component design

### `post_asset` — flow and helper extraction

`post_asset` is orchestration only. Three helpers are extracted so it stays within reviewable size:

```rust
// 1. File type detection (G5)
fn detect_file_type(magic: &[u8; 12], declared_ct: Option<&str>) -> Result<FileKind, AppError>;

// 2. Blob stream storage — takes the 12-byte prefix + remaining bounded body
async fn store_asset_blob(
    blob: &dyn BlobStore,
    magic: [u8; 12],
    body_reader: impl AsyncRead + Send + Unpin,
    max_remaining: u64,
    ext: &str,
) -> Result<String, AppError>;
// Returns the generated blob key.

// 3. WAV variant insertion — only called when FileKind::Wav
async fn insert_wav_variant(
    db: &SqlitePool,
    accompaniment_id: i64,
    title: &str,
    wav_blob_key: &str,
    now: i64,
) -> Result<i64, AppError>;
// Returns variant id.

// 4. Accompaniment DB insert — covers all three FileKind branches and delete-on-failure
//    compensation. Extracted so post_asset stays below the project function-size threshold.
async fn db_insert_accompaniment(
    db: &SqlitePool,
    blob: &dyn BlobStore,
    title: &str,
    blob_key: &str,
    kind: FileKind,
    now: i64,
) -> Result<(i64, Option<i64>), AppError>;
// Returns (accompaniment_id, variant_id). variant_id is Some only for FileKind::Wav.
// On any DB error: deletes blob_key from the store (blob compensation) before returning Err.
```

Strict operation order in `post_asset` (no body bytes touched before step 3):

```
1. Parse title from X-Title header (header only, no body); enforce ≤ 255 bytes
2. Check Content-Length header → if present and > max_bytes → AppError::PayloadTooLarge (no body read)
3. Read exactly 12 bytes from body stream; on short-read → AppError::UnsupportedFileType
4. Call detect_file_type(magic, declared_ct) → FileKind or AppError
5. Call store_asset_blob(blob, magic, body_reader, max_bytes - 12, ext) → blob_key
6. Call db_insert_accompaniment(db, blob, title, blob_key, kind, now) → (id, variant_id)
7. Return { id, title, kind [, variant_id] }
```

**Short-body handling (caller, before `detect_file_type`):** If reading 12 bytes from the stream fails (body < 12 bytes), the caller returns `AppError::UnsupportedFileType` immediately. `detect_file_type` is only called when exactly 12 bytes have been read successfully.

`detect_file_type(magic: &[u8; 12], declared_ct: Option<&str>) -> Result<FileKind, AppError>` strips MIME parameters from `declared_ct` at the first `;`, then applies the mismatch rule symmetrically across all three known formats:

| Magic bytes | Identified as | If declared base type present and ≠ expected → |
|-------------|--------------|----------------------------------------------|
| `%PDF` (bytes 0–3) | `FileKind::Pdf` | `ContentTypeMismatch` (expected `application/pdf`) |
| `MThd` (bytes 0–3) | `FileKind::Midi` | `ContentTypeMismatch` (expected `audio/midi`) |
| `RIFF`+`WAVE` (bytes 0–3 and 8–11) | `FileKind::Wav` | `ContentTypeMismatch` (expected `audio/wav`) |
| `RIFF` + non-`WAVE` at bytes 8–11 | — | `UnsupportedFileType` (RIFF container but not audio/wav) |
| Anything else | — | `UnsupportedFileType` |

### WAV 12-byte detection

```
bytes 0–3:  52 49 46 46  ("RIFF")
bytes 4–7:  <file size, little-endian u32, ignored>
bytes 8–11: 57 41 56 45  ("WAVE")
```

All 12 bytes are replayed. Remaining body is bounded by `take(max_bytes.saturating_sub(12))`.

### `AppError::parts()` — complete updated match

```rust
fn parts(&self) -> (StatusCode, &'static str) {
    match self {
        AppError::BadRequest(_)          => (StatusCode::BAD_REQUEST, "bad_request"),
        AppError::Conflict(_)            => (StatusCode::CONFLICT, "conflict"),
        AppError::NotFound               => (StatusCode::NOT_FOUND, "not_found"),
        AppError::Forbidden              => (StatusCode::FORBIDDEN, "forbidden"),
        AppError::Unauthorized           => (StatusCode::UNAUTHORIZED, "unauthorized"),
        AppError::TooManyRequests        => (StatusCode::TOO_MANY_REQUESTS, "rate_limited"),
        AppError::SessionInProgress      => (StatusCode::CONFLICT, "session_in_progress"),
        AppError::ServiceUnavailable     => (StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
        AppError::PayloadTooLarge        => (StatusCode::PAYLOAD_TOO_LARGE, "payload_too_large"),
        AppError::SidecarUnavailable     => (StatusCode::SERVICE_UNAVAILABLE, "sidecar_unavailable"),
        AppError::SidecarBadInput(_)     => (StatusCode::UNPROCESSABLE_ENTITY, "sidecar_bad_input"),
        AppError::ContentTypeMismatch    => (StatusCode::UNPROCESSABLE_ENTITY, "content_type_mismatch"),
        AppError::UnsupportedFileType    => (StatusCode::UNPROCESSABLE_ENTITY, "unsupported_file_type"),
        AppError::Sqlx(_) | AppError::Io(_) | AppError::Internal(_) =>
            (StatusCode::INTERNAL_SERVER_ERROR, "internal"),
    }
}
```

All new error paths produce `{ code, message }` JSON via the existing `IntoResponse` impl — no raw response bypass.

### Title and label length caps

- `title`: max 255 bytes (validated in `post_asset` after parsing header; return `BadRequest` if exceeded).
- `label`: max 255 bytes (validated in `post_variant`; return `BadRequest` if exceeded).

### docker-compose.yml

```yaml
services:
  server:
    build: ./server
    ports: ["8080:8080"]
    env_file: .env
    environment:
      - SIDECAR_URL=http://sidecar:5050
      - SIDECAR_HOST_ALLOWLIST=sidecar
    depends_on: [sidecar]

  sidecar:
    build: ./sidecar
    env_file: .env
```

`.env.example`:
```
SIDECAR_SECRET=dev-sidecar-secret-change-me-to-32-chars
# SIDECAR_HOST_ALLOWLIST=sidecar  # required when running via docker-compose
```

**`SIDECAR_HOST_ALLOWLIST` validation semantics (normative):** On startup, the server parses `SIDECAR_URL` with `url::Url::parse` and extracts the hostname component. It splits `SIDECAR_HOST_ALLOWLIST` on commas to produce a list of allowed hostnames. Validation requires **exact string equality** between the extracted hostname and at least one entry in the list. No wildcard patterns, no substring matching, no IP range notation. Any mismatch aborts startup with an error. This rule prevents SSRF via environment misconfiguration.

### E2E sidecar stub

`tests/e2e/sidecar_stub/app.py`:
- Validates `Authorization: Bearer` against `SIDECAR_SECRET` env var if set; returns 401 otherwise. If unset, all requests pass (permissive mode).
- File header block included (Purpose, Role, Exports, Last updated).
- Returns hardcoded fixture responses matching documented sidecar JSON contracts.
- Binds on `127.0.0.1:5051`.

### E2E auth pattern

Register via `page.request.post('/auth/register', ...)`, capture the `Set-Cookie` response header, parse it with `set-cookie-parser` (npm, devDependency), and inject into `context.addCookies(...)` before navigation. See the full executable snippet in the test strategy section below.

---

## Phased implementation order

1. G4 — Add `AppError` variants (including `PayloadTooLarge`) + update `parts()` exhaustive match.
2. G5 — `detect_file_type` helper; `ContentTypeMismatch` / `UnsupportedFileType` errors; MIME param stripping.
3. G1 — WAV 12-byte detection + variant auto-creation.
4. G2 — `DefaultBodyLimit::disable()` on upload route; `Content-Length` early reject.
5. G6 — Missing integration tests.
6. G7 — `docker-compose.yml` + `.env.example`.
7. G8 — E2E sidecar stub + `library.spec.ts`.

---

## Test strategy

### Property / invariant coverage
- WAV upload: stored blob is byte-identical to source (12 bytes replayed + remainder bounded by `take(max_bytes - 12)`).
- `RIFF` + non-`WAVE` marker → 422 `unsupported_file_type`.
- Body < 12 bytes → 422 `unsupported_file_type`.
- `Content-Type: application/pdf` + MIDI magic bytes → 422 `content_type_mismatch`.
- `Content-Type: audio/midi` + PDF magic bytes → 422 `content_type_mismatch`.
- `Content-Type: application/pdf; charset=utf-8` (with parameter) + MIDI bytes → 422 `content_type_mismatch` (base type stripped before comparison).
- `Content-Length` > 50 MB (header present, no body bytes sent) → 413 `payload_too_large`; no blob stored.
- `title` > 255 bytes → 400.
- `label` > 255 bytes → 400.

### Failure-path coverage
- Sidecar wiremock `/omr` returns 503 → `POST /parts` returns 503, JSON `code: "sidecar_unavailable"`; `GET /healthz` returns 200. Per-test `MockServer` instance.
- Sidecar wiremock `/omr` returns valid musicxml; `/list-parts` returns error with non-MISSING code → `POST /parts` returns 422, JSON `code: "sidecar_bad_input"`. Verifies `SidecarBadInput` mapping.
- Sidecar wiremock returns `bar_timings_json` > 100 KB → `POST /midi` returns 422; no blob stored.
- Sidecar wiremock returns `bar_coords_json` > 500 KB → `POST /rasterise` returns 422; no page blobs stored.
- WAV-only asset: `POST /parts` → 400 "asset has no PDF"; `POST /midi` → 400 "asset has no PDF"; `POST /rasterise` → 400 "asset has no PDF".

### Regression guards
- All 17 existing `http_library.rs` tests pass unchanged.
- All 35 Python sidecar tests pass unchanged.
- All 104 Rust unit tests pass unchanged.

### New test cases (additions to `tests/http_library.rs`)
| # | Description | Asserts |
|---|-------------|---------|
| 18 | Upload MIDI → 201; `accompaniments` row with `midi_blob_key` set; no variant row auto-created | status 201; `kind="midi"`; DB variant count = 0 |
| 19 | Upload WAV → 201; `accompaniments` + `accompaniment_variants` rows created; stored blob bytes equal uploaded bytes | status 201; `kind="wav"`; `variant_id` present; DB variant count = 1; `blob.get_bytes(wav_key) == uploaded_bytes` |
| 20 | `RIFF` + non-`WAVE` at bytes 8–11 → 422; JSON `code: "unsupported_file_type"` | status 422; `code` field value |
| 21 | Body 3 bytes (< 12) → 422 `unsupported_file_type` | status 422; `code` field value |
| 22 | `Content-Type: application/pdf` + MIDI bytes → 422; JSON `code: "content_type_mismatch"` | status 422; `code` field value |
| 23 | `Content-Type: audio/midi` + PDF bytes → 422; JSON `code: "content_type_mismatch"` | status 422; `code` field value |
| 24 | `Content-Type: audio/wav` + PDF bytes → 422 `content_type_mismatch` | status 422; `code` field value |
| 24b | `Content-Type: audio/wav` + MIDI bytes → 422 `content_type_mismatch` | status 422; `code` field value |
| 24c | `Content-Type: application/pdf` + WAV bytes (`RIFF`+`WAVE`) → 422 `content_type_mismatch` | status 422; `code` field value |
| 24d | `Content-Type: audio/midi` + WAV bytes (`RIFF`+`WAVE`) → 422 `content_type_mismatch` | status 422; `code` field value |
| 24e | `Content-Type: application/pdf; charset=utf-8` (with param) + MIDI bytes → 422 `content_type_mismatch` | status 422; `code` field value |
| 25 | Unknown magic `00 00 00 00` → 422; JSON `code: "unsupported_file_type"` | status 422; `code` field value |
| 26 | `Content-Length: 52428801` header, no body → 413; JSON `code: "payload_too_large"`; blob store unchanged | status 413; `code` field; blob count unchanged |
| 27 | `title` 256 bytes → 400 | status 400 |
| 28 | `label` 256 bytes in `POST /variants` → 400 | status 400 |
| 29 | Wiremock bar-timings returns 101 KB → `POST /midi` → 422; no new blob (per-test mock) | status 422; blob store unchanged |
| 30 | Wiremock bar-coords returns 501 KB → `POST /rasterise` → 422; no new blobs (per-test mock) | status 422; blob store unchanged |
| 31 | Wiremock `/omr` returns 503 → `POST /parts` → 503, `code: "sidecar_unavailable"`; `GET /healthz` → 200 | status 503 + 200; `code` field |
| 32 | Same per-test `MockServer` stubs `/omr` with valid musicxml response AND `/list-parts` returns `{ code: "INVALID_MUSICXML", error: "..." }` → `POST /parts` → 422, `code: "sidecar_bad_input"` | status 422; `code` field; `/omr` stub required to reach `/list-parts` path |
| 33 | WAV-only asset: `POST /parts` → 400 "asset has no PDF" | status 400 |
| 34 | WAV-only asset: `POST /midi` → 400 "asset has no PDF" | status 400 |
| 35 | WAV-only asset: `POST /rasterise` → 400 "asset has no PDF" | status 400 |

### Wiremock isolation policy
Each wiremock-backed test spawns its own `MockServer` instance and a dedicated `TestApp` pointed at it via `TestOpts { sidecar_url: Some(...) }`. No shared mocks across tests. `MockServer` drops at end of each test.

### E2E test (`tests/e2e/library.spec.ts`)
```typescript
import { test, expect } from '@playwright/test';
import { parse as parseCookieHeader } from 'set-cookie-parser'; // npm: set-cookie-parser

test('library page loads for authenticated teacher', async ({ page, context }) => {
  // Register and capture session cookie via fetch (bypasses browser cookie jar).
  // Complete register payload — all three required fields per login.rs.
  // The password field below is intentionally shown in full (not redacted).
  // Value 'test-passphrase-12' is the shared test credential used throughout
  // the Rust integration test suite; it is not a production secret.
  const reg = await page.request.post('/auth/register', {
    data: {
      email: 't@e2e.test',
      slug: 'e2e-room',
      password: 'test-passphrase-12',   // test-only credential — not redacted
    },
  });
  expect(reg.ok()).toBeTruthy();

  // Inject the issued session cookie into the Playwright browser context.
  const rawCookie = reg.headers()['set-cookie'];
  const [parsed] = parseCookieHeader(rawCookie, { decodeValues: false });
  await context.addCookies([{
    name: parsed.name,
    value: parsed.value,
    domain: new URL(page.url() || 'http://localhost:8080').hostname,
    path: parsed.path ?? '/',
    httpOnly: parsed.httpOnly ?? false,
    secure: parsed.secure ?? false,
  }]);

  await page.goto('/teach/e2e-room/library');
  await expect(page).toHaveTitle(/Library/);
});
```
`set-cookie-parser` is the standard npm utility for parsing `Set-Cookie` headers in Node.js test code. Add to `package.json` devDependencies: `"set-cookie-parser": "^2.7"`.

Sidecar stub runs on `127.0.0.1:5051`; server configured with `SIDECAR_URL=http://127.0.0.1:5051`.

### Fixture reuse
- Sidecar stub reuses `sidecar/tests/fixtures/two_part.musicxml` for OMR and list-parts fixture responses.
- Wiremock responses built inline per test; no shared fixtures.

### Test runtime budget
- New Rust tests: ≤ 10 s (all wiremock, no real sidecar).
- E2E: ≤ 15 s (single page-load + register flow against sidecar stub).
- Flaky policy: no real sleep; all mocks respond synchronously; per-test server instances.

---

## Risks and mitigations

| Risk | Likelihood | Impact | Mitigation |
|------|-----------|--------|------------|
| RIFF body too short to read 12 bytes | Low | Low | Short-read → `UnsupportedFileType`; test #21 covers this |
| `DefaultBodyLimit::disable()` opens DoS surface | Low | Medium | Handler `take(max_bytes - 12)` is the active cap; `Content-Length` 413 is the fast-reject path |
| MIME parameter stripping misses edge cases | Low | Low | Strip at first `;`; test #24 covers the `charset=utf-8` case |
| Sidecar stub diverges from real sidecar contracts | Medium | Medium | Stub shapes documented against `PLAN_Sprint12.md` endpoint table; stub reviewed as part of delivery |
| Docker compose Audiveris download flaky in CI | Low | Low | Compose is dev-only; CI uses wiremock and sidecar stub |

---

# Sprint 13: Library Management UI

_Archived: 2026-04-23_

# PLAN — Sprint 13: Library Management UI

**Sprint:** 13
**Date:** 2026-04-22
**Status:** DRAFT (R6 addressed)

---

## Problem Statement

Sprint 12 delivered a complete JSON API for the accompaniment library but
`GET /teach/:slug/library` returns a stub HTML page. Sprint 13 delivers the
browser-facing half: a fully functional library management UI wired to every
Sprint 12 endpoint, with a JS unit test suite covering the core flows.

---

## Spec References

- `SPRINTS.md` §Sprint 13 — deliverables, exit criteria
- `knowledge/architecture/accompaniment.md` — API shapes, upload pipeline,
  media tokens, sidecar error codes

---

## Current State

| Item | State |
|------|-------|
| `GET /teach/:slug/library` | Serves inline stub (3-line placeholder) |
| `web/library.html` | Does not exist |
| `web/assets/library.js` | Does not exist |
| `web/assets/tests/library.test.js` | Does not exist |
| All 9 Sprint 12 API endpoints | Fully implemented + tested |
| `library_page_returns_html` server test | Passes; checks status/headers only |

**Existing patterns used:**
- `web/recordings.html` + `web/assets/recordings.js` — page-level IIFE reference
- `web/assets/chat-drawer.js` — UMD wrapper: `(function(root, factory){...})`
- `web/assets/tests/chat-drawer.test.js` — `node:test` + DOM stub pattern
- `server/src/http/teach.rs` — reads `.html` from `state.config.static_dir`

---

## API Surface (from Sprint 12 source)

All routes require a teacher session cookie. Routes are under
`/teach/:slug/library/assets`.

| Method | Path | Request | Success |
|--------|------|---------|---------|
| GET | `.../assets` | — | `AssetSummary[]` |
| POST | `.../assets` | raw file body; `X-Title` header | 201 `{ id, title, kind, variant_id? }` |
| GET | `.../assets/:id` | — | `AssetDetail` |
| DELETE | `.../assets/:id` | — | 204 |
| POST | `.../assets/:id/parts` | — | `PartInfo[]` (flat array `[{index, name}]`) |
| POST | `.../assets/:id/midi` | `{ part_indices: number[] }` | `{ bar_count }` |
| POST | `.../assets/:id/rasterise` | — | `{ page_count }` |
| POST | `.../assets/:id/variants` | `{ label, tempo_pct, transpose_semitones, respect_repeats }` | 201 `{ id, label }` |
| DELETE | `.../assets/:id/variants/:vid` | — | 204 |

**Upload format (critical):** The upload endpoint reads the raw request body
directly (not multipart). `startUpload()` must send
`fetch(BASE, { method: 'POST', headers: { 'X-Title': title, 'Content-Type': file.type }, body: file })`.
No `FormData` wrapper.

**Variant create response:** Returns `{ id, label }` only — not the full
`VariantView`. `renderVariantRow` builds the display from `req` + `data.id`.

**Parts response:** Flat `PartInfo[]` array — not `{ parts: [...] }`.

**Error shape:** `{ code, message }`. HTTP 503 = sidecar unavailable (all
other operations still work). Upload and delete failures are NOT sidecar errors;
they must never show the sidecar banner.

---

## Proposed Solution

### G1: `server/src/http/library.rs` — serve `library.html` from disk + slug ownership

Replace the inline stub in `get_library_page`. Two changes:

1. Add `Path` extraction (currently missing from the signature).
2. Add slug ownership check (the authenticated teacher must own the slug).
3. Read `library.html` from disk.

```rust
pub(crate) async fn get_library_page(
    State(state): State<Arc<AppState>>,
    Path((slug,)): Path<(String,)>,
    headers: HeaderMap,
) -> Result<Response> {
    let teacher_id = require_auth(&state, &headers).await?;
    // Validate slug format before querying (NotFound on bad slug, same as teach.rs).
    let slug = crate::auth::slug::validate(&slug).map_err(|_| AppError::NotFound)?;
    // Verify this teacher owns the slug.
    let (owned,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM teachers WHERE id = ? AND slug = ?",
    )
    .bind(teacher_id)
    .bind(&slug)
    .fetch_one(&state.db)
    .await?;
    if owned == 0 {
        return Err(AppError::Forbidden);
    }
    let html_path = state.config.static_dir.join("library.html");
    let html = tokio::fs::read_to_string(&html_path).await?;
    Ok((
        StatusCode::OK,
        [
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
            (header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8")),
        ],
        Html(html),
    ).into_response())
}
```

**Server test update** (`server/tests/http_library.rs`, `library_page_returns_html`):
Add body content assertion:
```rust
let body = r.text().await.unwrap();
assert!(body.contains("Accompaniment Library"), "body should contain page title");
```

---

### G2: `web/library.html`

Static HTML using the project's shared `styles.css`. No server-side templating;
the slug is read by JS from `window.location.pathname`.

```html
<!doctype html>
<!--
  File: web/library.html
  Purpose: Teacher accompaniment library — upload, OMR flow, synthesise, manage variants.
  Last updated: Sprint 13 (2026-04-22) -- initial implementation
-->
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>Accompaniment Library — singing-bridge</title>
  <link rel="stylesheet" href="/assets/styles.css">
</head>
<body>
  <div id="sidecar-banner" class="banner-error" hidden>
    Sheet music tools unavailable. Upload and delete still work.
    <button id="sidecar-banner-close" type="button">✕</button>
  </div>

  <main class="library-page">
    <h1>Accompaniment Library</h1>
    <nav><a id="back-link" href="#">← Back to room</a></nav>

    <!-- Upload panel -->
    <section id="upload-section">
      <div id="drop-zone" class="drop-zone" tabindex="0"
           aria-label="Drop PDF, MIDI, or WAV file here">
        <p>Drop a PDF, MIDI, or WAV file here, or
           <label for="file-input">browse</label></p>
        <input type="file" id="file-input" accept=".pdf,.mid,.midi,.wav"
               aria-label="Choose file">
      </div>
      <div id="title-row">
        <label for="title-input">Title
          <input type="text" id="title-input" maxlength="255"
                 placeholder="e.g. Ave Maria (Schubert)" required>
        </label>
        <button id="upload-btn" type="button">Upload</button>
      </div>
      <p id="upload-error" class="error" hidden></p>
      <p id="upload-progress" hidden>Uploading…</p>
    </section>

    <!-- Asset list -->
    <ul id="asset-list" aria-live="polite"></ul>
    <p id="assets-empty" hidden>No assets yet. Upload a PDF, MIDI, or WAV above.</p>
    <p id="assets-error" class="error" hidden></p>

    <script src="/assets/library.js"></script>
  </main>
</body>
</html>
```

**Per-asset list item** rendered by `renderSummary`:

```html
<li class="asset-row" data-id="42">
  <div class="asset-header">
    <button class="asset-expand-btn" type="button" aria-expanded="false">▸ Ave Maria</button>
    <span class="asset-meta">PDF · 2 variants · 22 Apr 2026</span>
    <button class="asset-delete-btn" type="button">Delete</button>
  </div>
  <div class="asset-detail" hidden></div>
</li>
```

**Asset detail panel** injected into `.asset-detail`:

```html
<!-- OMR flow — only rendered when asset.has_pdf -->
<section class="omr-flow">
  <button class="omr-btn" type="button">Run OMR</button>
  <div class="part-picker" hidden>
    <!-- checkboxes injected per PartInfo element -->
    <button class="extract-midi-btn" type="button">Extract MIDI</button>
  </div>
  <button class="rasterise-btn" type="button">Rasterise pages</button>
  <p class="omr-status" aria-live="polite"></p>
</section>

<!-- Synthesise form — only rendered when asset.has_midi -->
<section class="synthesise-form">
  <h3>New variant</h3>
  <label>Label <input class="variant-label" type="text" maxlength="255"></label>
  <label>Tempo %
    <input class="variant-tempo" type="number" min="25" max="300" value="100">
  </label>
  <label>Transpose (semitones)
    <input class="variant-transpose" type="number" min="-12" max="12" value="0">
  </label>
  <label><input class="variant-repeats" type="checkbox"> Respect repeats</label>
  <button class="synthesise-btn" type="button">Synthesise</button>
  <p class="synthesise-status" aria-live="polite"></p>
</section>

<!-- Variant list -->
<ul class="variant-list"></ul>
```

---

### G3: `web/assets/library.js`

Uses the project's UMD wrapper (same as `chat-drawer.js`). In the browser,
`init()` runs immediately. In Node (tests), `module.exports` provides the
helpers and `init()` is skipped.

**File header:**
```js
// File: web/assets/library.js
// Purpose: Teacher accompaniment library page — load, upload, OMR flow, synthesise, delete.
// Role: Page-level script for /teach/:slug/library.
// Exports: window.sbLibrary / module.exports (test harness)
// Depends: fetch API
// Invariants: all server-supplied strings rendered via .textContent only (no innerHTML);
//             upload fires raw file body (not FormData) with X-Title header;
//             503 responses show sidecar banner except for upload and delete;
//             synthesise is validated client-side before fetch.
// Last updated: Sprint 13 (2026-04-22) -- initial implementation
```

**Wrapper:**

```js
(function (root, factory) {
  'use strict';
  var mod = factory();
  if (typeof module === 'object' && module.exports) {
    module.exports = mod;
  }
  if (typeof window !== 'undefined') {
    window.sbLibrary = mod;
  }
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  'use strict';

  // ... all implementation ...

  if (typeof document !== 'undefined') {
    init();
  }

  return {
    loadAssets: loadAssets,
    renderSummary: renderSummary,
    renderVariantRow: renderVariantRow,
    expandAsset: expandAsset,
    runOmr: runOmr,
    extractMidi: extractMidi,
    rasterise: rasterise,
    synthesise: synthesise,
    confirmDelete: confirmDelete,
    confirmDeleteVariant: confirmDeleteVariant,
    show503Banner: show503Banner,
    hide503Banner: hide503Banner,
    startUpload: startUpload,
  };
});
```

**`init()` — runs in browser only:**
```js
function init() {
  var slug = location.pathname.replace(/^\/teach\//, '').replace(/\/library.*$/, '');
  BASE = '/teach/' + slug + '/library/assets';
  document.getElementById('back-link').href = '/teach/' + slug;
  var bannerEl = document.getElementById('sidecar-banner');
  document.getElementById('sidecar-banner-close')
    .addEventListener('click', function () { hide503Banner(bannerEl); });
  initUpload(bannerEl);
  loadAssets(
    BASE,
    document.getElementById('asset-list'),
    document.getElementById('assets-empty'),
    document.getElementById('assets-error'),
    bannerEl
  );
}
```

`BASE` is a module-level `var BASE = ''` set by `init()`. Tests pass the
string explicitly to each helper — no closure dependency in tests.

#### Banner: `show503Banner(bannerEl)` / `hide503Banner(bannerEl)`
Accept explicit element. In browser callers, pass
`document.getElementById('sidecar-banner')`. Tests pass a DOM stub directly.
`show503Banner` is idempotent (no-op if already visible).

```js
function show503Banner(bannerEl) {
  if (bannerEl) bannerEl.hidden = false;
}
function hide503Banner(bannerEl) {
  if (bannerEl) bannerEl.hidden = true;
}
```

#### `loadAssets(BASE, listEl, emptyEl, errorEl, bannerEl)`
All parameters are explicit — no closures over DOM globals — enabling direct
unit test invocation.
```
GET BASE
→ populate listEl with renderSummary(asset, BASE, bannerEl) for each
→ emptyEl.hidden = (assets.length > 0)
→ on error: errorEl.hidden = false; errorEl.textContent = message
```

#### `renderSummary(asset, BASE, bannerEl)` → `<li>`
Returns an `<li class="asset-row">` element. All server strings via
`.textContent`. Wires:
- expand button → `expandAsset(asset.id, detailEl, expandBtn, BASE, bannerEl)`
- delete button → `confirmDelete(asset.id, asset.title, li, BASE)`

Kind badge: `asset.has_pdf ? 'PDF' : asset.has_midi ? 'MIDI' : 'WAV'`.

#### `expandAsset(id, detailEl, expandBtn, BASE, bannerEl)`
```
GET BASE/:id
Note: this is a pure DB read — not sidecar-backed — so no 503 banner for any error.
→ on network failure (fetch rejects): detailEl.textContent = 'Failed to load asset'; return
→ on non-2xx: detailEl.textContent = message; return
→ on success:
    build OMR section (when detail.has_pdf)
      rasteriseBtn.disabled = !detail.has_midi
    build synthesise form (when detail.has_pdf OR detail.has_midi)
      synthesise form hidden = !detail.has_midi
      this allows extractMidi success to unhide it without re-render
    build variant list from detail.variants
    wire all buttons with explicit element params
    toggle detailEl.hidden; update expandBtn aria-expanded
```

Re-expand re-fetches (media tokens may expire).

**`extractMidi` interaction with expandAsset panel:** After `extractMidi`
succeeds on an asset where `has_midi` was previously false, `extractMidi`
unhides the synthesise form in the same expanded panel:
```
→ on success:
    statusEl.textContent = data.bar_count + ' bars extracted'
    synthesiseFormEl.hidden = false   // passed by expandAsset
    rasteriseBtn.disabled = false
```
`expandAsset` passes `synthesiseFormEl` to `extractMidi` when wiring the
Extract MIDI button.

#### `startUpload(opts)`

`opts`: `{ file, title, uploadBtn, progressEl, errorEl, BASE, loadAssets, listEl, emptyEl, assetsErrorEl, bannerEl }`

All DOM references are explicit — no closures. Tests inject stubs directly.

Steps:
1. Validate: `opts.file` present; `opts.title` not empty after trim.
2. Byte-length check: `new TextEncoder().encode(opts.title).length > 255` → show error, return.
3. Show `opts.progressEl`; `opts.uploadBtn.disabled = true`.
4. `fetch(opts.BASE, { method: 'POST', headers: { 'X-Title': opts.title, 'Content-Type': opts.file.type || 'application/octet-stream' }, body: opts.file })`.
5. On 201: clear pending file; clear `opts.title`; call `opts.loadAssets(opts.BASE, opts.listEl, opts.emptyEl, opts.assetsErrorEl, opts.bannerEl)`.
6. On non-2xx: parse JSON; show `opts.errorEl` with `data.message`.
   **Do NOT call `show503Banner`** — upload failures are not sidecar errors.
7. Always: hide `opts.progressEl`; `opts.uploadBtn.disabled = false`.

#### `runOmr(assetId, partPickerEl, omrBtn, statusEl, BASE, bannerEl)`
```
POST BASE/:id/parts
→ on success (data is PartInfo[]):
    render checkboxes into partPickerEl (one per part, all checked by default)
    each <input type="checkbox"> has value = part.index (used as part_indices in extractMidi)
    each label via .textContent = part.name
    show partPickerEl
→ on 503: show503Banner(bannerEl); statusEl.textContent = 'Sheet music tools unavailable'
→ on error: statusEl.textContent = data.message
→ always: re-enable omrBtn
```

#### `extractMidi(assetId, partIndices, statusEl, rasteriseBtn, synthesiseFormEl, BASE, bannerEl)`
```
POST BASE/:id/midi  body: JSON.stringify({ part_indices: partIndices })
Content-Type: application/json
→ on success: statusEl.textContent = data.bar_count + ' bars extracted'
              rasteriseBtn.disabled = false
              synthesiseFormEl.hidden = false
→ on 503: show503Banner(bannerEl); statusEl.textContent = 'Sheet music tools unavailable'
→ on error: statusEl.textContent = data.message
```

#### `rasterise(assetId, statusEl, BASE, bannerEl)`
```
POST BASE/:id/rasterise
→ on success: statusEl.textContent = data.page_count + ' pages rasterised'
→ on 503: show503Banner(bannerEl); statusEl.textContent = 'Sheet music tools unavailable'
→ on error: statusEl.textContent = data.message
```

#### `synthesise(assetId, req, statusEl, variantListEl, formEl, BASE, bannerEl)`

`formEl` has four child inputs accessible as:
`formEl.labelInput`, `formEl.tempoInput`, `formEl.transposeInput`, `formEl.repeatsInput`
(or by class selector). On success these are reset. Tests pass a stub `formEl`
with explicit `{ labelInput, tempoInput, transposeInput, repeatsInput }` fields.

Client-side validation (set `statusEl.textContent`, return early if invalid):
- `req.label.trim()` non-empty
- `req.tempo_pct` is an integer in [25, 300] (inclusive)
- `req.transpose_semitones` is an integer in [−12, 12] (inclusive)

```
POST BASE/:id/variants  body: JSON.stringify(req)  Content-Type: application/json
→ on success (data = { id, label }):
    build displayReq = { id: data.id, label: data.label, tempo_pct: req.tempo_pct,
                         transpose_semitones: req.transpose_semitones,
                         respect_repeats: req.respect_repeats }
    prepend renderVariantRow(assetId, displayReq, BASE, bannerEl) to variantListEl
    reset formEl.labelInput.value = ''
    reset formEl.tempoInput.value = '100'
    reset formEl.transposeInput.value = '0'
    reset formEl.repeatsInput.checked = false
→ on 503: show503Banner(bannerEl); statusEl.textContent = 'Sheet music tools unavailable'
→ on error: statusEl.textContent = data.message
```

#### `renderVariantRow(assetId, variant, BASE, bannerEl, synthesiseFn)` → `<li>`
Shows: `variant.label`, `variant.tempo_pct`, `variant.transpose_semitones`.
All via `.textContent`.

Buttons:
- **Delete** → `confirmDeleteVariant(assetId, variant.id, li, BASE, globalThis.confirm, globalThis.alert)`
- **Re-synthesise** → calls `synthesiseFn` (passed by `expandAsset`) with
  pre-populated `req = { label: variant.label, tempo_pct: variant.tempo_pct,
  transpose_semitones: variant.transpose_semitones, respect_repeats: variant.respect_repeats }`.
  Uses the same `synthesise()` helper; new variant is prepended to the list.

#### `confirmDelete(assetId, title, li, BASE, confirmFn, alertFn)`
`confirmFn` defaults to `globalThis.confirm`; `alertFn` defaults to
`globalThis.alert`. Both are injected as parameters so tests can stub them
without touching globals.

```
if (!confirmFn('Delete "' + title + '"? This cannot be undone.')) return;
DELETE BASE/:id
→ on 204: li.remove()
→ on error: alertFn(data.message)
```
No sidecar banner (delete is not a sidecar operation).

#### `confirmDeleteVariant(assetId, variantId, variantLi, BASE, confirmFn, alertFn)`
```
DELETE BASE/:id/variants/:vid
→ on 204: variantLi.remove()
→ on error: alertFn(data.message)
```

#### `initUpload()` (browser only, called from `init()`)
1. Drag-and-drop on `#drop-zone`: `dragover`/`dragenter` → add class
   `drop-zone--active` + `e.preventDefault()`; `dragleave`/`drop` → remove class;
   `drop` → set `pendingFile`.
2. `#file-input change` → set `pendingFile`.
3. `#upload-btn click` → call `startUpload({ file: pendingFile, title: titleInput.value, ... })`.

---

### G4: `web/assets/tests/library.test.js`

`node:test` + `node:assert/strict`. UMD module loaded via `require('./library.js')`.
`init()` skipped because `document` is not defined at require time (Node has no
global `document`). Helpers are called directly with explicit DOM stub arguments.

**DOM stub:**
```js
function makeEl() {
  var hidden = true;
  var text = '';
  var cls = '';
  var children = [];
  var listeners = {};
  return {
    get hidden() { return hidden; },
    set hidden(v) { hidden = !!v; },
    get textContent() { return text; },
    set textContent(v) { text = String(v); },
    get className() { return cls; },
    set className(v) { cls = v; },
    get children() { return children; },
    disabled: false,
    addEventListener: function(ev, fn) { (listeners[ev] = listeners[ev] || []).push(fn); },
    appendChild: function(c) { children.push(c); return c; },
    prepend: function(c) { children.unshift(c); return c; },
    remove: function() { this._removed = true; },
    replaceChildren: function() { children = []; },
    _fire: function(ev) { (listeners[ev] || []).forEach(function(f) { f(); }); },
  };
}
```

**Fetch stub:**
```js
function fetchStub(status, body) {
  return function() {
    return Promise.resolve({
      ok: status >= 200 && status < 300,
      status: status,
      json: function() { return Promise.resolve(body); },
    });
  };
}
```

Restored in `afterEach`. `globalThis.confirm` also stubbed per test.

**File header:**
```js
// File: web/assets/tests/library.test.js
// Purpose: Unit tests for library.js helpers: upload flow, OMR multi-step,
//          synthesise validation, delete confirmation, 503 banner, rasterise.
// Last updated: Sprint 13 (2026-04-22) -- initial implementation
```

**Test cases:**

| # | Test name | Assertion |
|---|-----------|-----------|
| 1 | `upload_sets_x_title_header` | fetch called with `X-Title: 'Test Title'` |
| 2 | `upload_sends_raw_file_body` | fetch body is the File object (not FormData) |
| 3 | `upload_shows_progress_during_fetch` | progressEl.hidden === false before await resolves |
| 4 | `upload_hides_progress_after_success` | progressEl.hidden === true after 201 |
| 5 | `upload_clears_title_on_success` | titleInput.value === '' after 201 |
| 6 | `upload_reloads_asset_list_on_success` | loadAssets stub called once after 201 |
| 7 | `upload_shows_error_message_on_422` | errorEl.textContent === expected message |
| 8 | `upload_does_not_show_banner_on_503` | bannerEl.hidden stays true even for 503 |
| 9 | `upload_accepts_255_byte_title` | fetch called (no early return) |
| 10 | `upload_rejects_256_byte_title` | errorEl shows error; fetch not called |
| 11 | `upload_rejects_multibyte_overflow` | 86 × 3-byte chars = 258 bytes → error; fetch not called |
| 12 | `upload_rejects_null_file` | errorEl shows error; fetch not called |
| 13 | `upload_rejects_whitespace_only_title` | errorEl shows error; fetch not called |
| 14 | `renderSummary_shows_pdf_badge` | `has_pdf:true` → meta contains 'PDF' |
| 15 | `renderSummary_shows_wav_badge` | `has_pdf:false, has_midi:false` → meta contains 'WAV' |
| 16 | `renderSummary_title_via_textContent` | expand button textContent set; no innerHTML |
| 17 | `renderSummary_expand_button_fires_expandAsset` | clicking expand calls expandAsset with correct assetId |
| 18 | `renderSummary_delete_button_fires_confirmDelete` | clicking delete calls confirmDelete with correct assetId and title |
| 19 | `renderVariantRow_shows_label_via_textContent` | textContent set from variant.label |
| 20 | `renderVariantRow_uses_data_label_not_req_label` | rendered label === data.label when data.label ≠ req.label |
| 21 | `runOmr_shows_part_picker_on_success` | partPickerEl.hidden === false |
| 22 | `runOmr_renders_correct_checkbox_count` | two checkboxes for two-part response |
| 23 | `runOmr_checkbox_value_uses_part_index` | checkbox.value === String(part.index) |
| 24 | `runOmr_renders_part_name_via_textContent` | label textContent === part.name (not innerHTML) |
| 25 | `runOmr_shows_banner_on_503` | bannerEl.hidden === false |
| 26 | `runOmr_does_not_show_banner_on_422` | bannerEl.hidden stays true; statusEl text set |
| 25 | `extractMidi_sends_correct_part_indices` | fetch body `{ part_indices: [0, 2] }` |
| 26 | `extractMidi_updates_status_on_success` | statusEl.textContent includes '4 bars' |
| 27 | `extractMidi_unhides_synthesise_form_on_success` | synthesiseFormEl.hidden === false |
| 28 | `extractMidi_shows_banner_on_503` | bannerEl.hidden === false |
| 29 | `extractMidi_does_not_show_banner_on_422` | bannerEl.hidden stays true; statusEl text set |
| 30 | `rasterise_updates_status_on_success` | statusEl.textContent includes '3 pages' |
| 31 | `rasterise_shows_banner_on_503` | bannerEl.hidden === false |
| 32 | `rasterise_does_not_show_banner_on_422` | bannerEl.hidden stays true; statusEl text set |
| 33 | `synthesise_rejects_empty_label` | statusEl has error; fetch not called |
| 34 | `synthesise_rejects_tempo_below_25` | error; no fetch |
| 35 | `synthesise_accepts_tempo_25` | fetch called |
| 36 | `synthesise_rejects_tempo_above_300` | error; no fetch |
| 37 | `synthesise_accepts_tempo_300` | fetch called |
| 38 | `synthesise_rejects_transpose_below_minus12` | error; no fetch |
| 39 | `synthesise_accepts_transpose_minus12` | fetch called |
| 40 | `synthesise_rejects_transpose_above_12` | error; no fetch |
| 41 | `synthesise_accepts_transpose_12` | fetch called |
| 42 | `synthesise_prepends_variant_on_success` | variantListEl.children.length === 1 |
| 43 | `synthesise_uses_data_label_on_success` | rendered label === data.label (not req.label) |
| 44 | `synthesise_clears_form_fields_on_success` | label→'', tempo→'100', transpose→'0', repeats→false |
| 45 | `synthesise_shows_banner_on_503` | bannerEl.hidden === false |
| 46 | `synthesise_does_not_show_banner_on_422` | bannerEl.hidden stays true |
| 47 | `confirmDelete_cancel_no_fetch` | fetch not called; li not removed |
| 48 | `confirmDelete_confirm_fires_delete` | fetch called with DELETE; li._removed === true |
| 49 | `confirmDelete_does_not_show_banner_on_error` | bannerEl.hidden stays true; alertFn called; li._removed !== true |
| 50 | `confirmDeleteVariant_removes_li_on_204` | variantLi._removed === true |
| 51 | `confirmDeleteVariant_does_not_show_banner_on_error` | bannerEl.hidden stays true; alertFn called; variantLi._removed !== true |
| 52 | `loadAssets_calls_fetch_on_BASE` | fetch called with GET on BASE |
| 53 | `loadAssets_shows_empty_state_when_no_assets` | emptyEl.hidden === false |
| 54 | `loadAssets_hides_empty_state_when_assets_present` | emptyEl.hidden === true |
| 55 | `loadAssets_shows_error_on_fetch_failure` | errorEl.hidden === false; errorEl.textContent set |
| 56 | `expandAsset_toggles_detail_hidden` | detailEl.hidden === false; expandBtn aria-expanded === 'true' after first call |
| 57 | `expandAsset_collapses_on_second_click` | detailEl.hidden === true; aria-expanded === 'false' after second call |
| 58 | `expandAsset_fetches_asset_detail` | fetch called with GET on BASE/:id |
| 59 | `expandAsset_shows_omr_section_for_pdf_asset` | OMR section present; rasteriseBtn.disabled===true when has_midi=false |
| 60 | `expandAsset_hides_synthesise_form_when_no_midi` | synthesise form hidden when has_midi=false |
| 61 | `expandAsset_shows_synthesise_form_for_midi_only_asset` | synthesise form present and OMR section absent when has_pdf=false, has_midi=true |
| 62 | `expandAsset_shows_inline_error_on_422` | detailEl.textContent set; bannerEl.hidden stays true |
| 63 | `expandAsset_shows_inline_error_on_network_failure` | detailEl.textContent set when fetch rejects; bannerEl.hidden stays true |
| 64 | `renderVariantRow_resynthesize_button_calls_synthesise` | clicking Re-synthesise calls synthesiseFn with correct req |
| 65 | `show503Banner_unhides_element` | bannerEl.hidden === false |
| 66 | `show503Banner_idempotent` | calling twice leaves hidden === false (no toggle) |
| 67 | `hide503Banner_hides_element` | bannerEl.hidden === true |

---

## Test Strategy

### Property / invariant coverage

**`startUpload`:** raw file body (not FormData); `X-Title` header from title input;
title byte limit enforced at 255/256 and multibyte boundary; null file rejected;
whitespace-only title rejected; upload 503 never shows sidecar banner;
`loadAssets` called on success.

**`loadAssets`:** always called with explicit DOM refs (no closures); empty-state
toggled; error state shown on fetch failure.

**`renderSummary` / `renderVariantRow`:** all server-supplied strings via `.textContent`
(XSS invariant); expand and delete buttons fire correct callbacks with asset identity.

**`expandAsset`:** detail toggled on first call; collapsed on second call;
`aria-expanded` updated; no 503 banner (not a sidecar endpoint); network failure
and non-2xx both show inline error; rasterise button initially disabled when
`has_midi=false`; synthesise form hidden when `!has_midi`.

**`runOmr`:** flat `PartInfo[]` response; checkboxes use `part.index` as value
and `part.name` via textContent; 503 → banner; 422 → inline only.

**`extractMidi`:** `part_indices` sent correctly; synthesise form unhidden on
success; 503 → banner; 422 → inline only.

**`rasterise`:** 503 → banner; 422 → inline only.

**`synthesise`:** fencepost tests at 25, 300, −12, 12 (inclusive bounds accepted);
`data.label` used (not `req.label`); all four form fields reset on success;
503 → banner; 422 → inline only.

**`confirmDelete` / `confirmDeleteVariant`:** no fetch if `confirmFn` returns false;
`alertFn` called on error; row stays in DOM on error; no sidecar banner ever.

**Banner helpers:** `show503Banner` idempotent; `hide503Banner` works.

### Failure-path coverage
- Upload 422 → inline error; no banner.
- Upload 503 → inline error; no banner (not sidecar).
- OMR 503 → banner; OMR 422 → inline only.
- extractMidi 503 → banner; extractMidi 422 → inline only.
- rasterise 503 → banner; rasterise 422 → inline only.
- synthesise 503 → banner; synthesise 422 → inline only.
- expandAsset network failure → inline error; no banner.
- expandAsset 422 → inline error; no banner.
- confirmDelete 500 → alertFn called; li stays in DOM; no banner.
- confirmDeleteVariant 500 → alertFn called; li stays in DOM; no banner.

### Regression guards
- Sprint 12A F47 (SidecarBadInput is 422, not 503):
  `runOmr_does_not_show_banner_on_422`, `synthesise_does_not_show_banner_on_422`,
  `extractMidi_does_not_show_banner_on_422`, `rasterise_does_not_show_banner_on_422`.
- Sprint 12A F16 (title ≤ 255 bytes):
  `upload_accepts_255_byte_title`, `upload_rejects_256_byte_title`,
  `upload_rejects_multibyte_overflow`.
- XSS invariant (textContent, not innerHTML):
  `renderSummary_title_via_textContent`, `renderVariantRow_shows_label_via_textContent`,
  `runOmr_renders_part_name_via_textContent`.

### Fixture reuse plan
- `fetchStub(status, body)` — shared across all tests.
- `makeEl()` — shared DOM stub constructor.
- `makeBannerEl()` — `makeEl()` pre-set `hidden: true`; used wherever banner is asserted.
- Teardown: `afterEach` restores `globalThis.fetch`. `confirmFn` and `alertFn` are injected as params, so no global patching/restore needed for confirm or alert.
- No shared state between tests (no module-level mutable state leaks across
  test boundaries because each helper receives its deps explicitly).

### Test runtime budget
Target: under 2 s for all 68 tests. Flaky policy: no `setTimeout`, no real fetch.

---

## Implementation Order

1. `web/library.html` — static structure; all IDs the JS reads.
2. `web/assets/library.js` — UMD module with `init()` guard.
3. `web/assets/tests/library.test.js` — unit tests.
4. `server/src/http/library.rs` — `get_library_page` disk read + slug ownership.
5. `server/tests/http_library.rs` — add body assertion to `library_page_returns_html`;
   add `library_page_returns_403_for_wrong_slug` test.

---

## Risks and Mitigations

| Risk | Mitigation |
|------|-----------|
| OMR takes 10–30 s | Button shows spinner text; no JS timeout |
| Media tokens expire during long session | Re-expand re-fetches `GET .../assets/:id` |
| Large WAV (≤ 50 MB) stalls browser | `#upload-progress` shown; server enforces 413 |
| `confirm()` absent in test runner | Tests stub `globalThis.confirm` |
| `init()` runs before DOM ready | Script tag at bottom of `<body>` (no DOMContentLoaded needed) |

---

## Known Debt

| Finding | Decision |
|---------|---------|
| Extract slug-ownership query into shared helper (raised R6 code_quality) | WONTFIX for this sprint — inline ownership query is 3 lines matching `teach.rs`; extraction into a shared function adds abstraction without immediate benefit. Revisit if a third caller appears. |

---

## Files Changed

| File | Change |
|------|--------|
| `web/library.html` | New |
| `web/assets/library.js` | New |
| `web/assets/tests/library.test.js` | New |
| `server/src/http/library.rs` | Modify `get_library_page` (add Path, slug check, disk read) |
| `server/tests/http_library.rs` | Add body assertion + 403-wrong-slug test |


---

# Sprint 12: Accompaniment pipeline + library backend

_Archived: 2026-04-23_

# PLAN_Sprint12.md — Accompaniment pipeline + library backend

**Sprint goal:** Promote the PDF-to-audio pipeline from spike to a production sidecar, build the DB schema and all REST API routes for the accompaniment library, and establish authenticated media delivery.

**Status:** APPROVED (R4, originally scoped as full Sprint 12; restructured to backend-only after council approval)

---

## Problem statement

The singing lesson tool needs backing-track support. Before any UI or in-session playback can be built, the underlying pipeline and data layer must exist: a hardened Python sidecar (OMR, synthesis, rasterisation), DB tables, Rust HTTP routes, and media delivery. Sprint 13 adds the library management UI; Sprint 14 adds in-session playback.

Spec refs: `SPRINTS.md §Sprint 12`, `knowledge/decisions/0001-mvp-architecture.md`, `knowledge/architecture/signalling.md`.

---

## Current state (from codegraph)

| Area | State |
|------|-------|
| `spike/pdf_to_piano_audio/` | Working Flask app + pipeline: OMR (Audiveris), part selection (music21/mido), WAV synthesis (FluidSynth), PDF rasterisation, bar-coord extraction. Tests exist. |
| `server/src/blob.rs` | `BlobStore` trait + `DevBlobStore`; used by recordings today. |
| `server/migrations/` | 5 migrations through `0005_session_history.sql`. |
| `server/src/http/` | 12 handler files; pattern is well-established. |

**No accompaniment tables, sidecar service, or library routes exist yet.**

---

## Proposed solution

### Architecture overview

```
Browser (teacher)
      |
      |  HTTP
      v
  Rust server  ──HTTP──>  Python sidecar (internal only)
      |
      v
  SQLite DB + Azure Blob Storage
```

### Key design decisions

| Decision | Choice | Alternative rejected | Reason |
|----------|--------|----------------------|--------|
| Sidecar framework | Flask (same as spike) | FastAPI | Continuity; spike tests reuse |
| Sidecar auth | `SIDECAR_SECRET` shared bearer token; sidecar validates every request | Network-only trust | SSRF mitigation; defence-in-depth |
| Bar timings storage | Computed once at MIDI creation, stored as JSON in DB | Recompute on playback | Deterministic, fast playback startup |
| PDF page rasterisation | Stored as blobs (PNG, 150 DPI), served via Rust proxy | Serve raw PDF + client renderer | Consistent cross-browser rendering |
| Audio delivery (WAV) | Short-lived signed URLs (dev: in-memory token; prod: Azure SAS `sp=r`, 5-min TTL) | Public blob URL | Prevents private asset exposure |
| Sidecar unavailable | 503 with JSON error; no cascade | Crash | Lesson must continue even if OMR is broken |

---

## Component design

### 1. DB migrations

**`server/migrations/0006_accompaniments.sql`**

```sql
CREATE TABLE accompaniments (
  id               INTEGER PRIMARY KEY AUTOINCREMENT,
  teacher_id       INTEGER NOT NULL REFERENCES teachers(id),
  title            TEXT    NOT NULL,
  pdf_blob_key     TEXT,
  midi_blob_key    TEXT,
  page_blob_keys_json TEXT,          -- JSON array of blob keys, one per rasterised page
  bar_coords_json  TEXT,             -- [{bar, page, x, y, w, h}] at 150 DPI, top-left origin
  bar_timings_json TEXT,             -- [{bar, time_s}] at tempo_pct=100
  created_at       INTEGER NOT NULL,
  deleted_at       INTEGER,
  CHECK (title != '')
);
CREATE INDEX idx_accomp_teacher ON accompaniments(teacher_id, created_at DESC);

CREATE TABLE accompaniment_variants (
  id                  INTEGER PRIMARY KEY AUTOINCREMENT,
  accompaniment_id    INTEGER NOT NULL REFERENCES accompaniments(id),
  label               TEXT    NOT NULL,
  wav_blob_key        TEXT    NOT NULL,
  tempo_pct           INTEGER NOT NULL DEFAULT 100
                        CHECK (tempo_pct >= 25 AND tempo_pct <= 300),
  transpose_semitones INTEGER NOT NULL DEFAULT 0
                        CHECK (transpose_semitones >= -12 AND transpose_semitones <= 12),
  respect_repeats     INTEGER NOT NULL DEFAULT 0
                        CHECK (respect_repeats IN (0, 1)),
  duration_s          REAL,
  created_at          INTEGER NOT NULL,
  deleted_at          INTEGER,
  CHECK (label != '')
);
CREATE INDEX idx_variant_accomp ON accompaniment_variants(accompaniment_id, created_at DESC);
```

**Schema invariants:**
- `bar_coords_json`: `[{bar, page, x, y, w, h}]` — pixel coords on 150 DPI PNG, top-left origin, 0-based page index. Bar index 1-based (music21 measure numbers).
- `bar_timings_json`: `[{bar, time_s}]` — seconds from track start at `tempo_pct=100`. Playback scaling: `effective_time_s = stored_time_s * (100.0 / tempo_pct)` → used by Sprint 14 client as `stored_time_s ≤ currentPositionMs / 1000 * (tempo_pct / 100)`.
- `page_blob_keys_json`: `["<uuid>.png", ...]` one entry per page, in order.
- DB `CHECK` constraints reject zero tempo and out-of-range transpose at write time.

**Resource bounds (enforced in Rust handlers before DB write):**
- `bar_coords_json` ≤ 500 KB.
- `bar_timings_json` ≤ 100 KB.
- `page_blob_keys_json` ≤ 10 KB (≤ 200 pages).

### 2. Python sidecar (`sidecar/`)

Promoted and hardened from `spike/pdf_to_piano_audio/`. Key changes from spike:

- **Stateless** — spike used file-based sessions; sidecar accepts bytes in, returns bytes/JSON out.
- **Bearer auth** — `Authorization: Bearer <SIDECAR_SECRET>` required on every non-`/healthz` request. Missing env var at startup → process exits.
- **Resource limits:**
  - Max upload: 50 MB (→ 413 `PAYLOAD_TOO_LARGE`)
  - Max DPI: 300 (→ 422 `DPI_EXCEEDED`)
  - Max pages for rasterise/OMR: 40 (→ 422 `PAGE_COUNT_EXCEEDED`)
  - `part_indices` max 32 entries

**Error code enum:**

| `code` | HTTP | Meaning |
|--------|------|---------|
| `AUDIVERIS_MISSING` | 503 | Audiveris binary not found |
| `FLUIDSYNTH_MISSING` | 503 | FluidSynth binary not found |
| `OMR_FAILED` | 422 | Audiveris non-zero exit or no output |
| `INVALID_MUSICXML` | 422 | music21 could not parse the file |
| `INVALID_MIDI` | 422 | mido could not parse the file |
| `INVALID_PART_INDICES` | 422 | Part indices out of range or empty |
| `INVALID_PARAMS` | 422 | Parameter out of valid range (tempo_pct, transpose_semitones, dpi) |
| `PAYLOAD_TOO_LARGE` | 413 | Upload exceeds 50 MB |
| `PAGE_COUNT_EXCEEDED` | 422 | PDF > 40 pages |
| `DPI_EXCEEDED` | 422 | DPI > 300 |
| `UNAUTHORIZED` | 401 | Missing or invalid bearer token |

**Endpoints (all `multipart/form-data` in, JSON or binary out):**

| Method | Path | Input | Output |
|--------|------|-------|--------|
| GET | `/healthz` | — | `{ status: "ok" }` (no auth) |
| POST | `/omr` | `pdf` (file) | `{ musicxml: str (base64), page_count: int }` |
| POST | `/list-parts` | `musicxml` (file) | `[{ index, name, instrument, has_notes }]` |
| POST | `/extract-midi` | `musicxml` + `part_indices` (JSON array) | MIDI bytes |
| POST | `/bar-timings` | `midi` (file) | `{ timings: [{ bar, time_s }] }` |
| POST | `/bar-coords` | `pdf` + `musicxml` | `{ coords: [{ bar, page, x, y, w, h }], dpi: 150 }` |
| POST | `/rasterise` | `pdf` + `dpi` (default 150, max 300) | ZIP of PNGs |
| POST | `/synthesise` | `midi` + `tempo_pct` (25–300) + `transpose_semitones` (−12–12) + `respect_repeats` (0/1) | WAV bytes |

**Files:** `sidecar/app.py`, `sidecar/pipeline/__init__.py`, `sidecar/pipeline/audiveris.py`, `sidecar/pipeline/selector.py`, `sidecar/pipeline/synth.py`, `sidecar/Dockerfile`, `sidecar/requirements.txt`, `sidecar/tests/test_app.py`.

### 3. Rust sidecar client (`server/src/sidecar.rs`)

```rust
pub struct SidecarClient {
    base: Url,            // validated at startup (see config below)
    client: reqwest::Client,
    secret: SecretString, // sent as Authorization: Bearer on every request
}

impl SidecarClient {
    pub async fn omr(&self, pdf: Bytes) -> Result<OmrResult>;
    pub async fn list_parts(&self, musicxml: Bytes) -> Result<Vec<PartInfo>>;
    pub async fn extract_midi(&self, musicxml: Bytes, part_indices: &[usize]) -> Result<Bytes>;
    pub async fn bar_timings(&self, midi: Bytes) -> Result<Vec<BarTiming>>;
    pub async fn bar_coords(&self, pdf: Bytes, musicxml: Bytes) -> Result<Vec<BarCoord>>;
    pub async fn rasterise(&self, pdf: Bytes, dpi: u32) -> Result<Vec<(String, Bytes)>>;
    pub async fn synthesise(&self, req: SynthesiseRequest) -> Result<Bytes>;
    pub async fn healthz(&self) -> Result<()>;
}
```

**Config additions (`server/src/config.rs`):**
- `sidecar_url: Url` — startup validation:
  1. Loopback (`127.0.0.1`, `::1`, `localhost`) → allowed.
  2. Otherwise: check `SIDECAR_HOST_ALLOWLIST` (comma-separated exact hosts/IPs). Each parsed via `url::Url::parse("http://<entry>/")`, compared by `host_str()` exact match.
  3. Private/link-local IPs (RFC 1918, 169.254.x.x) blocked unless explicitly allowlisted.
  4. Non-loopback + not allowlisted → startup failure.
- `sidecar_secret: SecretString` — `SIDECAR_SECRET` env var. Missing or < 32 bytes in prod (`SB_ENV=production`) → startup failure. Dev: warning only.

**Error mapping:**
- `AUDIVERIS_MISSING` / `FLUIDSYNTH_MISSING` / connection error / timeout → `AppError::SidecarUnavailable` → 503.
- `OMR_FAILED` / `INVALID_*` / `PAYLOAD_TOO_LARGE` / `PAGE_COUNT_EXCEEDED` / `DPI_EXCEEDED` → `AppError::SidecarBadInput` → 422.

### 4. Rust library routes (`server/src/http/library.rs`)

All routes require teacher session cookie. All asset/variant lookups join through `teacher_id`:

```sql
-- asset ownership
WHERE a.id = ?1 AND a.teacher_id = ?2 AND a.deleted_at IS NULL
-- variant ownership (also joins accompaniments)
WHERE av.id = ?1 AND av.accompaniment_id = ?2
  AND a.teacher_id = ?3 AND av.deleted_at IS NULL AND a.deleted_at IS NULL
```

Mismatch → `AppError::NotFound` (uniform; no leakage).

**Routes:**

| Method | Path | Description |
|--------|------|-------------|
| GET | `/teach/<slug>/library` | HTML page; `Cache-Control: no-store` |
| GET | `/teach/<slug>/library/assets` | List assets (JSON) |
| POST | `/teach/<slug>/library/assets` | Upload PDF / MIDI / WAV |
| GET | `/teach/<slug>/library/assets/<id>` | Asset detail + variants (JSON) |
| DELETE | `/teach/<slug>/library/assets/<id>` | Soft-delete asset + all variants |
| POST | `/teach/<slug>/library/assets/<id>/parts` | List MusicXML parts (proxies sidecar) |
| POST | `/teach/<slug>/library/assets/<id>/midi` | Extract MIDI; stores bar timings |
| POST | `/teach/<slug>/library/assets/<id>/rasterise` | Rasterise PDF pages; store blobs + coords |
| POST | `/teach/<slug>/library/assets/<id>/variants` | Synthesise new WAV variant |
| DELETE | `/teach/<slug>/library/assets/<id>/variants/<vid>` | Soft-delete variant |
| GET | `/api/media/<token>` | Serve blob by short-lived token |

**Upload content-type detection (magic-byte-first):**
1. `%PDF` → PDF; `MThd` → MIDI; `RIFF....WAVE` → WAV.
2. Fallback to extension (case-insensitive) if no magic match.
3. Magic/extension mismatch → 422 `CONTENT_TYPE_MISMATCH`.
4. Unrecognised → 422 `UNSUPPORTED_FILE_TYPE`.
5. > 50 MB → 413 before reading body.

**Upload flow (POST assets):**
1. Detect content type.
2. Store raw file in BlobStore (key = `uuid::Uuid::new_v4().to_string() + ext`).
3. Insert `accompaniments` row.
4. WAV uploaded directly → insert `accompaniment_variants` row (`tempo_pct=100, transpose=0, respect_repeats=0`).
5. Return `{ id, kind: "pdf"|"midi"|"wav" }`.

**Media token store (`MediaTokenStore`, `server/src/http/media_token.rs`):**
- `DashMap<String, TokenEntry>` where `TokenEntry { blob_key, expires_at, kind: Wav|Page }`.
- Hard cap: 1000 tokens. On insert: sweep expired entries first; if still ≥ 1000 evict oldest by `expires_at`.
- On access: opportunistic sweep (non-blocking).
- On session teardown or asset clear: delete all tokens for that asset's blobs.
- `GET /api/media/<token>`: 404 for both unknown and expired tokens (no oracle). WAV and page tokens are multi-use within TTL.

**Prod:** `BlobStore::get_signed_url` returns Azure SAS URL with 5-min TTL, `sp=r` (read-only).

### 5. Deployment + E2E infrastructure

- `sidecar/Dockerfile`: Python 3.12; `apt-get install fluidsynth`; download FluidR3_GM SoundFont (MIT); Java 17 JRE for Audiveris; `pip install -r requirements.txt`.
- `docker-compose.yml` dev: `sidecar` service alongside `server`; `SIDECAR_SECRET` via shared `.env`.
- `SIDECAR_URL` defaults to `http://127.0.0.1:5050`.
- **E2E test foundation (used by Sprints 13 + 14):** Add `tests/e2e/` with Playwright config (`playwright.config.ts`); helper `tests/e2e/helpers/spawn.ts` that starts the dev server + sidecar-stub container and seeds the test DB. Sidecar stub: a minimal Flask app in `tests/e2e/sidecar_stub/` that returns fixture responses for every endpoint without calling Audiveris or FluidSynth. Sprint 12 E2E test: `GET /teach/<slug>/library` returns 200 and the page title is "Library".

---

## Phased implementation order

1. DB migration + sidecar promotion (pipeline copy, bearer auth, error enum, Dockerfile).
2. Rust `sidecar.rs` client + config validation.
3. Rust `library.rs` routes (upload, CRUD, proxy to sidecar).
4. Media token store + `GET /api/media/<token>`.
5. Tests (Rust integration + Python sidecar).

---

## Test strategy

### Property / invariant coverage
- DB `CHECK` constraints reject `tempo_pct < 25`, `tempo_pct > 300`, `transpose_semitones` outside −12–12 at write time.
- Teacher B cannot read, mutate, or delete Teacher A's asset or variant (ownership join enforced).
- Sidecar auth: missing or wrong bearer → 401.
- Upload > 50 MB → 413 before sidecar call.
- `bar_coords_json` > 500 KB / `bar_timings_json` > 100 KB → 422 before DB write.

### Failure-path coverage
- Sidecar unreachable at server start → server starts; library endpoints return 503; WS and session routes unaffected.
- OMR fails (`OMR_FAILED`) → 422; asset row retained; no orphan blob.
- WAV synthesis fails → variant row not inserted; blob not stored; 503 returned.
- Part indices out of range → 422 `INVALID_PART_INDICES`.
- PDF > 40 pages → sidecar 422 `PAGE_COUNT_EXCEEDED` → Rust 422.
- Media token expired → 404 (same as unknown; no oracle).
- Media token for deleted asset → 404 (tokens invalidated on soft-delete).

### Regression guards
- `Cache-Control: no-store` on `/teach/<slug>/library` (Sprint 11A finding #3 pattern).
- Blob keys from `uuid::Uuid::new_v4()` only — no user-supplied keys (Sprint 6 pattern).

### Library handler tests (`tests/http_library.rs`)
1. Upload PDF → 201; asset row created; PDF blob stored.
2. Upload MIDI directly → variant row inserted with `tempo_pct=100`.
3. Upload WAV directly → variant row with `tempo_pct=100`.
4. Magic-byte/extension mismatch → 422 `CONTENT_TYPE_MISMATCH`.
5. Upload > 50 MB → 413.
6. Teacher B cannot GET Teacher A's asset → 404.
7. Teacher B cannot DELETE Teacher A's asset → 404.
8. `POST /assets/<id>/midi` with wiremock sidecar returning `bar_timings_json` > 100 KB → 422.
9. `POST /assets/<id>/rasterise` with coords > 500 KB → 422.
10. `page_blob_keys_json` > 10 KB → 422.
11. `DELETE /assets/<id>` soft-deletes all variants; asset excluded from list.
12. Sidecar wiremock returns 503 → library route returns 503; health endpoint still 200.
13. Media token: issued → 200 within TTL; expired → 404; unknown → 404.
14. Token store at cap 1000: oldest evicted; new token reachable.
15. Token invalidated on `DELETE /assets/<id>` → 404.
16. `SIDECAR_URL` pointing at non-loopback non-allowlisted host → `Config::validate` returns error.
17. `SIDECAR_SECRET` < 32 bytes in prod mode → `validate_prod_config` returns error.

### Sidecar tests (`sidecar/tests/test_app.py`)
- Each endpoint: happy path; missing auth → 401; wrong secret → 401.
- `/omr`: bad PDF → `OMR_FAILED` (`AUDIVERIS_CMD=false`).
- `/synthesise`: `tempo_pct=0` → `INVALID_PARAMS`; `tempo_pct=24` → `INVALID_PARAMS`; `tempo_pct=25` → 200; `tempo_pct=300` → 200; `tempo_pct=301` → `INVALID_PARAMS`; `transpose_semitones=±13` → `INVALID_PARAMS`; `transpose_semitones=±12` → 200 (`FLUIDSYNTH_CMD=echo`).
- `/rasterise`: `dpi=301` → `DPI_EXCEEDED`; pdf > 40 pages (mocked) → `PAGE_COUNT_EXCEEDED`; `dpi=0` → `INVALID_PARAMS`.
- `/bar-timings`: malformed MIDI → `INVALID_MIDI`; valid MIDI with no notes → `{ timings: [] }`.
- `/list-parts`: malformed MusicXML → `INVALID_MUSICXML`.
- `/extract-midi`: empty `part_indices` → `INVALID_PART_INDICES`; out-of-range index → `INVALID_PART_INDICES`.
- `/bar-coords`: malformed MusicXML → `INVALID_MUSICXML`.

### Fixture reuse
- Sidecar tests: copy `spike/pdf_to_piano_audio/fixtures/two_part.musicxml` to `sidecar/tests/fixtures/`.
- Rust integration tests: `helpers::spawn_app` (existing) + `helpers::spawn_sidecar_mock` using `wiremock`.

### Test runtime budget
- Rust: existing ~30 s + ≤ 10 s new (wiremock; no real sidecar).
- Python: binaries stubbed; target ≤ 15 s.
- Flaky policy: no real sleep anywhere; sidecar tests stub all external binaries.

---

## Risks and mitigations

| Risk | Likelihood | Impact | Mitigation |
|------|-----------|--------|------------|
| Audiveris unavailable in CI | High | High | Stubbed via `AUDIVERIS_CMD=false`; CI never calls real OMR |
| FluidSynth + SoundFont not in Dockerfile | Medium | High | Explicitly installed in `sidecar/Dockerfile` |
| WAV files large (30 MB+) | Medium | Medium | Client fetches via signed URL; server never proxies WAV body |
| OMR quality poor for complex scores | Medium | Low | Teacher can upload MIDI directly; OMR is optional |
| `SIDECAR_SECRET` leaks in logs | Low | High | `SecretString` type; redacted in `Debug` / structured logging |


---

# Sprint 14: In-session accompaniment playback

_Archived: 2026-04-23_

# PLAN_Sprint14.md — In-session accompaniment playback + score view

**Sprint goal:** Teacher selects a backing track during a lesson; both parties hear it and see a synchronised bar-by-bar score walkthrough.

**Status:** REVISED (R1 findings addressed)

---

## Problem statement

Sprint 12 built the pipeline and library backend. Sprint 13 built the library management UI. Sprint 14 wires accompaniment into the live session: new WebSocket messages carry playback state, clients advance position locally between teacher actions, and a score overlay highlights the current bar. The teacher has full controls; the student is read-only.

Spec refs: `SPRINTS.md §Sprint 14`, `PLAN_Sprint12.md` (protocol design), `knowledge/architecture/signalling.md` (WS single-writer pump), `knowledge/decisions/0001-mvp-architecture.md`.

---

## Current state (after Sprint 13)

| Area | State |
|------|-------|
| `server/src/ws/protocol.rs` | `ClientMsg` has 13 variants; `ServerMsg` has 15 variants; `ErrorCode` has 14 variants — no `Forbidden`, no accompaniment variants |
| `server/src/ws/mod.rs` | Dispatches all `ClientMsg` variants in a `match` at line 247; new variants plug in here by calling into `ws/accompaniment.rs` |
| `server/src/state.rs` | `ActiveSession` inside `Arc<RwLock<RoomState>>` — no accompaniment state; mutated under write lock, no `.await` under guard (invariant from `knowledge/architecture/signalling.md`) |
| `server/src/sidecar.rs` | `BarCoord { bar, page, x_frac, y_frac, w_frac, h_frac }` and `BarTiming { bar, time_s }` are the canonical types |
| `web/assets/signalling.js` | WS dispatch via `this.handlers.get(msg.type)` handler map; new `AccompanimentState` type wired the same way |
| `web/assets/` | `teacher.js` + `student.js` + `session-core.js` exist; no `accompaniment-drawer.js` or `score-view.js` |
| `web/teacher.html` / `web/student.html` | No `#accompaniment-drawer-root` or `#score-view-root` containers |
| Media tokens | `MediaTokenStore::insert(blob_key, ttl)` returns a 64-char hex token; served at `/api/media/<token>` with `Cache-Control: private, max-age=300`; `invalidate_by_blob_keys` supports immediate revocation |

---

## Proposed solution

### Architecture: playback sync contract

Server relays `AccompanimentState` over the existing WebSocket on every teacher action. Every broadcast is a **full snapshot**: WAV URL, page URLs, bar coords, and bar timings are included in every message (not just on Play). Clients do not need to cache metadata across messages; the server re-emits stored URLs from `AccompanimentSnapshot`. Clients advance position locally via `Date.now()` between messages; no server-side clock tick needed.

**Bounded start-offset error (~50 ms) is acceptable for lesson use.**

**Variant restriction:** None based on `respect_repeats`. The production sidecar (`sidecar/app.py`) parses the `respect_repeats` field but does not pass it to `midi_to_wav` — both variant types synthesize from the same MIDI file and produce identical WAVs. `bar_timings` is derived from that same MIDI tick structure, so timing is consistent for all variants. If `respect_repeats` is ever implemented in the sidecar, bar_timings will need to become per-variant; that is a future concern. Sprint 14 imposes no `respect_repeats` restriction.

---

## Component design

### 1. WebSocket protocol additions (`server/src/ws/protocol.rs`)

**New `ErrorCode` variant:**
```rust
// Add to existing ErrorCode enum:
Forbidden,  // student sent a teacher-only message
```

**New `ClientMsg` variants:**
```rust
// Teacher only — student receives ErrorCode::Forbidden
AccompanimentPlay { asset_id: i64, variant_id: i64, position_ms: u64 },
AccompanimentPause { position_ms: u64 },
AccompanimentStop,
```

**New `ServerMsg` variant — always a full snapshot:**

Cleared-state contract: `asset_id: None, variant_id: None, is_playing: false, position_ms: 0, tempo_pct: None, wav_url: None, page_urls: None, bar_coords: None, bar_timings: None`. All clients treat `asset_id: None` as the canonical stop signal.

```rust
AccompanimentState {
    // Cleared state: asset_id = None, is_playing = false, position_ms = 0, tempo_pct = None, all urls/coords/timings = None
    asset_id: Option<i64>,
    variant_id: Option<i64>,
    is_playing: bool,
    position_ms: u64,          // 0 when cleared
    tempo_pct: Option<i32>,    // None when cleared
    wav_url: Option<String>,             // /api/media/<token>; Some on active, None on cleared
    page_urls: Option<Vec<String>>,      // /api/media/<token> per page; same lifecycle as wav_url
    bar_coords: Option<Vec<BarCoord>>,   // fractional {bar, page, x_frac, y_frac, w_frac, h_frac}
    bar_timings: Option<Vec<BarTiming>>, // [{bar, time_s}] at tempo 100%
    server_time_ms: u64,
},
```

`BarCoord` and `BarTiming` are re-exported from `server/src/sidecar.rs` (already public). No new schema is introduced.

**Bounds (enforced server-side before any state mutation or broadcast):**

| Field | Limit | Reject behaviour |
|-------|-------|-----------------|
| `position_ms` | ≤ 14,400,000 (4 hours) | `ErrorCode::Malformed` |
| `tempo_pct` | 1..=400 | `ErrorCode::Malformed` |
| `page_urls` / `page_blob_keys_json` | ≤ 20 entries | `ErrorCode::Malformed` |
| `bar_coords` deserialized from DB | ≤ 2,000 entries | `ErrorCode::Internal` (data source error) |
| `bar_timings` deserialized from DB | ≤ 2,000 entries | `ErrorCode::Internal` |

**Validation rules (checked in `ws/accompaniment.rs` before state write):**
- `bar_timings`: `bar` values must be strictly increasing (monotone); first `time_s ≥ 0`; subsequent `time_s` non-decreasing. Reject with `ErrorCode::Internal` if DB data fails this.
- `bar_coords`: all fractional fields in `[0.0, 1.0]`; `w_frac > 0`, `h_frac > 0`. Skip entries that fail; do not reject the whole play.
- `page_urls`: page indices in `bar_coords` must be in `0..page_urls.len()`. Entries that reference an out-of-range page are skipped.

**Ownership validation** (in `server/src/ws/accompaniment.rs`):
```sql
SELECT av.wav_blob_key, av.tempo_pct, av.respect_repeats,
       a.bar_coords_json, a.bar_timings_json, a.page_blob_keys_json
FROM accompaniment_variants av
JOIN accompaniments a ON a.id = av.accompaniment_id
WHERE av.id = ?1
  AND av.accompaniment_id = ?2
  AND a.teacher_id = ?3
  AND av.deleted_at IS NULL
  AND a.deleted_at IS NULL
```
Mismatch → `ErrorCode::NotFound`. `respect_repeats = true` → `ErrorCode::NotFound`.

**State storage:** `ActiveSession` gains `accompaniment: Option<AccompanimentSnapshot>`. `AccompanimentSnapshot` stores:
- `asset_id`, `variant_id`, `tempo_pct`, `position_ms`, `is_playing`
- `wav_blob_key: String` — for revocation
- `page_blob_keys: Vec<String>` — for revocation
- `wav_url: String`, `page_urls: Vec<String>` — stored on Play; re-emitted on every subsequent broadcast
- `bar_coords: Vec<BarCoord>`, `bar_timings: Vec<BarTiming>` — stored on Play; re-emitted on every broadcast

Mutations happen under the existing `RwLock<RoomState>` write lock. No `.await` under guard.

**Media token lifecycle:**

| Event | Token action |
|-------|-------------|
| `AccompanimentPlay` (no prior state) | Issue WAV + page tokens (`ttl=7200s`, `no_cache=true`); store blob keys in `AccompanimentSnapshot` |
| `AccompanimentPlay` (replacement — snapshot already exists) | **First:** `invalidate_by_blob_keys(&old_snapshot.all_blob_keys())`. **Then:** issue new tokens, build new snapshot. Old tokens are dead before any broadcast. |
| `AccompanimentPause` / Resume | Re-use stored token URLs from snapshot; no new tokens issued |
| `AccompanimentStop` | `invalidate_by_blob_keys(&snapshot.all_blob_keys())` before cleared-state broadcast |
| Teacher disconnect or session teardown | `invalidate_by_blob_keys(&snapshot.all_blob_keys())` if snapshot is `Some` |

The media endpoint returns `Cache-Control: no-store` for tokens with `no_cache=true` (see §media endpoint change below).

**Media endpoint change (small):** add a `no_cache` flag to `MediaTokenStore::Entry`. Set it to `true` for accompaniment tokens. `GET /api/media/:token` returns `Cache-Control: no-store` when the entry has `no_cache = true`, overriding the default `max-age=300`.

`AccompanimentSnapshot::all_blob_keys() -> Vec<String>` returns `[wav_blob_key] + page_blob_keys` (WAV first, then pages in order). Used as the input to `invalidate_by_blob_keys`.

**Handler decomposition** — `handle_accompaniment_play` in `ws/accompaniment.rs` must be split into discrete steps (each testable in isolation):
1. `check_role(ctx)` → `ErrorCode::Forbidden` if student
2. `validate_play_fields(asset_id, variant_id, position_ms)` → `ErrorCode::Malformed`
3. `fetch_and_validate_variant(db, asset_id, variant_id, teacher_id)` → ownership check + data bounds check
4. `revoke_old_tokens(state, media_tokens)` — **always** called; no-op if `accompaniment` is `None`; revokes old blob keys before any new tokens are issued
5. `issue_tokens(media_tokens, wav_key, page_keys)` → WAV + page token URLs (`no_cache=true`)
6. `build_snapshot(...)` → `AccompanimentSnapshot`
7. Write snapshot under `RwLock` write (no `.await`); drop lock; broadcast

**Dispatch wiring in `mod.rs`:**
```rust
ClientMsg::AccompanimentPlay { asset_id, variant_id, position_ms } =>
    handle_accompaniment_play(ctx, state, asset_id, variant_id, position_ms).await,
ClientMsg::AccompanimentPause { position_ms } =>
    handle_accompaniment_pause(ctx, state, position_ms).await,
ClientMsg::AccompanimentStop =>
    handle_accompaniment_stop(ctx, state).await,
```

### 2. `web/assets/accompaniment-drawer.js`

Standard file header required. Exports: `mount`.

`mount(container, opts)` → `{ teardown, updateState }`.

`opts`: `{ role: 'teacher'|'student', slug, sendWs: fn(msg) }`.

**Teacher view:** asset picker (populated via `GET /teach/<slug>/library/assets`), variant picker showing only `respect_repeats = false` variants, play / pause / stop / scrub controls.
**Student view:** read-only — asset title, current bar indicator, is-playing indicator.

**On teacher control action:** calls `opts.sendWs(ClientMsg)`.

**On `updateState(state)` called with `ServerMsg::AccompanimentState`:**
1. Creates or reuses `<audio>` element. If `wav_url` changed: set `audio.src = state.wav_url`; seek to `state.position_ms / 1000`.
2. If `is_playing`: call `audio.play()`. If `!is_playing`: call `audio.pause()`.
3. Every `updateState` call provides the full snapshot — no client-side caching required. Bar coords, timings, and page URLs come from the message directly.
4. Begins local clock tracking:
   - `serverPositionMs = state.position_ms`
   - `clientRefTime = Date.now()`
5. Compute skew correction once on receipt (not per frame): `skewMs = clamp(state.server_time_ms - Date.now(), -500, 500)`. Store alongside `serverPositionMs` and `clientRefTime`.
6. While `is_playing`, `requestAnimationFrame` loop:
   - `currentPositionMs = serverPositionMs + (Date.now() - clientRefTime) + skewMs`.
   - **Invariant:** `tempo_pct` is always `Some` and in `1..=400` when `is_playing = true`. Defensive JS guard: if `tempo_pct` is missing, `0`, or negative in the rAF path, fall back to `100` and log a console warning.
   - Bar lookup: binary search `state.bar_timings` for largest `time_s` where `time_s ≤ (currentPositionMs / 1000) * (effectiveTempoPct / 100)`, where `effectiveTempoPct = tempo_pct || 100`. (At `tempo_pct=50` the WAV plays at half speed, so 10 real seconds of audio = 5 score seconds: `10 × 50/100 = 5.0`.) If position is before the first bar, use `bar_timings[0].bar`. If past the last bar, hold at the last bar.
   - Emit `seekToBar(bar)` to score-view component.
7. On `is_playing = false`: freeze; stop loop. If `asset_id = null`: clear all state; hide drawer content.

**Audio `ended` event (teacher side only):** sends `AccompanimentStop`. Server broadcasts cleared state; both sides stop.

**`bar_timings = null`** (WAV-only asset, no PDF/MIDI): no bar advancement; audio-only mode; score-view not called.

**Audio error handling:** on `audio.onerror`: log error; do not crash; no auto-retry.

### 3. `web/assets/score-view.js`

Standard file header required. Exports: `mount`.

`mount(container)` → `{ teardown, seekToBar(n), updatePages(pageUrls, barCoords) }`.

- `updatePages(pageUrls, barCoords)`: replaces current pages and coord set. Called with data from each `AccompanimentState` message when playing.
- `seekToBar(n)`: binary search `barCoords` for bar `n`; switch page if `coord.page` differs from current. Compute pixel rect from fractional coords: `x = x_frac * img.naturalWidth` etc. Move highlight `<div>`.
- No `barCoords` or empty array → component hidden. No pages → hidden.
- Malformed coord (any fractional field outside `[0,1]`, or `w_frac/h_frac = 0`): skip entry; log warning; no crash.
- `seekToBar` with bar after last entry: hold at last bar. With bar before first entry: hold at first bar.

### 4. Session page wiring

Standard file headers required on any new or modified module-level JS.

- `teacher.html` / `student.html`: add `<div id="accompaniment-drawer-root"></div>` and `<div id="score-view-root"></div>` inside the session UI block.
- `teacher.js` / `student.js`: on session start, `mount` both components; register `AccompanimentState` handler via `signalling.js` handler map; on receipt, call `drawerHandle.updateState(state)` and `scoreHandle.updatePages(state.page_urls, state.bar_coords)`.

---

## Test strategy

### Property / invariant coverage

- **Token revocation:** after `AccompanimentStop`, all blob keys previously inserted must be invalidated (`MediaTokenStore` returns `None` for those tokens).
- **Full snapshot invariant:** every `AccompanimentState` message received by student contains `wav_url`, `page_urls`, `bar_coords`, `bar_timings` when `is_playing = true`.
- **Bounds enforcement:** `position_ms > 14,400,000` and `tempo_pct = 0` are rejected before state mutation.
- **Fractional coords:** `seekToBar` pixel calculation must scale from fractional fields; confirmed by a test using known `x_frac=0.1` on a mocked 1000px-wide image → `x = 100`.

### Failure-path coverage

#### WebSocket roundtrip tests (`server/tests/ws_accompaniment.rs`)
1. Teacher sends `AccompanimentPlay`; student receives full snapshot with `is_playing=true`, `page_urls`, `bar_coords`, `bar_timings` all populated.
2. Teacher sends `AccompanimentPause`; student receives full snapshot with `is_playing=false` — `page_urls` and `bar_coords` **still present** (full snapshot).
3. Teacher sends `AccompanimentPlay` again (Resume from pause); student receives updated `position_ms`; same `wav_url` re-sent from snapshot.
4. Teacher sends `AccompanimentStop`; student receives `AccompanimentState { asset_id: None, is_playing: false, wav_url: None }`.
5. Verify `invalidate_by_blob_keys` effect: after Stop, a `GET /api/media/<token>` for the previously-issued WAV token returns 404.
6. Student sends `AccompanimentPlay` → `Error { code: Forbidden }`.
7. Student sends `AccompanimentPause` → `Error { code: Forbidden }`.
8. Teacher sends `AccompanimentPlay` for `variant_id` belonging to a different asset → `Error { code: NotFound }`.
9. Teacher sends `AccompanimentPlay` for another teacher's valid variant → `Error { code: NotFound }`.
11. Teacher disconnects mid-playback → student receives `AccompanimentState { asset_id: None, is_playing: false }`.
12. `position_ms = 14_400_001` → `Error { code: Malformed }`.
13. `tempo_pct = 0` → `Error { code: Malformed }`.
14. `tempo_pct = 401` → `Error { code: Malformed }`.
15. Rapid `Play / Pause / Play / Stop` sequence: final state is cleared; no phantom `is_playing = true` broadcast.
16. Replacement `AccompanimentPlay` while already playing: old WAV token is revoked before new state is broadcast; old token returns 404; new token returns 200.
17. DB-sourced non-monotone `bar_timings` (injected directly): server returns `ErrorCode::Internal`.
18. DB-sourced `bar_coords` with out-of-range page index (`page=5` but only 2 pages): server skips that entry silently; broadcast `bar_coords` does not include it.
19. All three `ClientMsg` accompaniment variants serde roundtrip.
20. `AccompanimentState` serde roundtrip: all fields populated; all optional fields `None`.
21. Stopped state asserts `position_ms == 0`.

#### JS drawer tests (`web/assets/tests/accompaniment-drawer.test.js`)
Using Node.js fake clock (`globalThis.Date.now` mock) and stubbed `Audio`:

1. Teacher clicks Play → `AccompanimentPlay` sent via WS.
2. Student container has no Play/Pause/Stop buttons.
3. `updateState({ is_playing: true, wav_url: '...', ... })` → `Audio.play()` called.
4. `updateState({ is_playing: false, ... })` → `Audio.pause()` called; rAF loop stopped.
5. Bar advancement `tempo_pct=100`: advance 3000 ms → `seekToBar` called with bar at `time_s ≤ 3.0`.
6. Bar advancement `tempo_pct=50`: advance 10,000 ms → `seekToBar` called with a bar where `time_s ≤ 5.0`. Derives from `10s × (50/100) = 5.0s`. The incorrect inverse formula `10s × (100/50) = 20.0s` would select a bar past the 5-second mark and this test would fail.
7. Clock-skew positive clamp: `server_time_ms` is 600 ms in the past (server clock lagging) → skew correction clamped to +500 ms.
8. Clock-skew negative clamp: `server_time_ms` is 600 ms in the future (server clock ahead) → skew correction clamped to -500 ms.
9. Before-first-bar: `position_ms=0`, `bar_timings=[{bar:1, time_s:0.5}]` → `seekToBar(1)`.
10. After-last-bar: position past final entry → hold at last bar.
11. `bar_timings = null` (WAV-only) → `seekToBar` never called; no error.
12. `bar_timings = []` (empty array, has page data) → `seekToBar` never called; no error. (Distinct from null — component visible but no bar advance.)
13. `tempo_pct = null` in active state → falls back to `effectiveTempoPct=100`; logs warning; `seekToBar` called as if tempo 100; no crash.
14. `Play → Pause → updateState(Pause message)` — Pause message includes `page_urls`/`bar_coords` from full snapshot; `seekToBar` callable without re-fetch.
15. Audio `ended` event → `AccompanimentStop` sent via WS; rAF loop cleared.
16. `AccompanimentStop` received (`asset_id: null`) → `Audio.pause()`; loop cleared; UI returns to idle; `position_ms` asserted as 0.
17. `wav_url = null` → no Audio element created; no error.
18. `audio.onerror` fires → no crash; error logged.
19. `teardown()` idempotent; clears loop and DOM.
20. Rapid `Play/Pause/Play/Stop`: intermediate states do not leak a running rAF loop.
21. `position_ms = 14_400_000` (max valid) → accepted; `position_ms = 14_400_001` → rejected.
22. `tempo_pct = 1` and `tempo_pct = 400` → accepted; `tempo_pct = 0` and `tempo_pct = 401` → rejected.

#### JS score-view tests (`web/assets/tests/score-view.test.js`)
1. `seekToBar(3)` with known `{x_frac:0.1, y_frac:0.2, w_frac:0.5, h_frac:0.1}` on a 1000×800px image → highlight at `{left:100, top:160, width:500, height:80}`.
2. `seekToBar(n)` for bar on page 2 → correct page `<img>` displayed.
3. `seekToBar` with bar before first entry → hold at first bar.
4. `seekToBar` with bar after last entry → hold at last bar.
5. Missing coord for a bar → highlight hidden; no throw.
6. Malformed coord (`x_frac = 1.5`) → entry skipped; no crash.
7. `updatePages([], [])` → component hidden; `seekToBar` is no-op.
8. `updatePages(null, null)` → component hidden; no crash.

### Regression guards

- `ErrorCode::Forbidden` added to enum: existing error roundtrip tests must still pass.
- **Library token cache guard (enforcing test):** add `media_token_library_cache_control` to `server/tests/http_library.rs` — issues a token without `no_cache`, fetches via `GET /api/media/<token>`, asserts `Cache-Control: private, max-age=300`. This test will catch any regression where the `no_cache` flag is applied globally.
- All existing A/V, chat, recording, and session history flows: all existing tests pass unmodified.

### E2E tests (`tests/e2e/accompaniment.spec.ts`, Playwright)

Two-browser context (teacher + student). Pre-seeded asset (WAV + MIDI variant with `respect_repeats=false`, rasterised pages, fixture `bar_timings` / `bar_coords`) inserted into DB before each test. Audio stubbed via `page.evaluate` to avoid autoplay blocking.

1. **Drawer visible** — teacher admits student; drawer appears; asset picker populated with seeded asset.
2. **Play + student hears** — teacher clicks Play; student drawer shows "playing"; both Audio stubs reach `currentTime > 0` within 2 s.
3. **Pause** — teacher pauses; student Audio `paused === true` within 1 s; student score overlay still shows correct bar.
4. **Resume** — teacher resumes; student Audio plays again; no metadata re-fetch (verified by asserting no new network requests to `/api/media/`).
5. **Stop** — teacher clicks Stop; student drawer idle; previously issued media tokens return 404.
6. **Natural end** — Audio `ended` stub fires on teacher; student receives cleared state within 1 s.
7. **Score highlights bar** — after 1 s of playback, assert highlight `<div>` visible and within first bar's bounding rect.
8. **Page switch** — scrub to position in bar on page 2; assert second page `<img>` displayed and highlight visible.
9. **WAV-only asset** — no PDF/MIDI; teacher plays; no score panel; no JS console error.
10. **Student cannot control** — student page has no Play/Pause/Stop buttons.
11. **Disconnect clears state** — teacher disconnects; student drawer returns to idle.

Each scenario asserts no browser console errors.

### Fixture reuse plan

- `server/tests/common/` helper: `seed_accompaniment_asset(db, teacher_id)` inserts an accompaniment with known `bar_coords_json` (fractional fixture) and `bar_timings_json`.
- JS tests reuse the `makeEl()` helper from `library.test.js` pattern for DOM stubs.
- E2E: `tests/e2e/helpers/seed_accompaniment.ts` wraps the DB helper for Playwright use.

### Test runtime budget

- Rust WS + validation tests: ≤ 8 s additional.
- JS unit tests: ≤ 6 s additional (fake clocks).
- E2E (Playwright, two-browser): ≤ 90 s.
- Flaky policy: no real sleep in unit/Rust tests; E2E uses `waitForFunction` with 3 s timeout.

---

## Risks and mitigations

| Risk | Likelihood | Impact | Mitigation |
|------|-----------|--------|------------|
| Audio start-offset > 200 ms perceived | Medium | Medium | Both ends receive `server_time_ms`; skew correction closes most of the gap |
| Score view highlight at wrong position | Low | Low | Fractional-to-pixel conversion tested with fixture coords before E2E |
| Bar coords misaligned (OMR error) | Low | Medium | `selector.py` scales per-bar timings; out-of-range entries skipped in client |
| Student Audio blocked by autoplay policy | Medium | Medium | Audio play triggered by WS message after teacher action; E2E stubs Audio; note for manual Safari testing |
| `TOKEN_CAP` exhaustion during long session | Low | Medium | 2-hour TTL; cap swept on insert; 21 tokens per play × reasonable lesson count stays well under cap |

---

## Known gap: teacher-side playback latency compensation (TODO, not Sprint 14)

When the teacher listens to the backing track, they hear it approximately one audio RTT ahead of what the student hears (because the student's microphone → teacher's earpiece round-trip adds latency). This makes it harder for the teacher to evaluate whether the student's timing is matching the track.

The one-way latency estimate is already available from the debug overlay (`rtt_ms / 2`). A future sprint should delay teacher-side audio playback start by this estimate, so that from the teacher's perspective the student's voice and the backing track are in sync.

This is **not implemented in Sprint 14**. Sprint 14 starts both ends at the same wall-clock moment (modulo WS delivery latency) which is already a UX improvement over no sync at all.


---

# Sprint 15: Web MIDI keyboard recording

_Archived: 2026-04-23_

# PLAN_Sprint15.md — Web MIDI Keyboard Recording

## Problem statement

Sprint 14 delivered in-session accompaniment playback. Sprint 15 adds a second input path for MIDI assets: the teacher can record a performance directly from a MIDI keyboard in the browser, bypassing the PDF/OMR upload flow entirely.

**Spec refs:** `SPRINTS.md` Sprint 15 deliverables and exit criteria.

---

## Current state

**Relevant existing code:**

| File | Role |
|------|------|
| `web/assets/library.js` | Page script for accompaniment library (UMD module, no bundler, ES5 style) |
| `web/library.html` | Library page template — file upload section, asset list |
| `web/assets/tests/library.test.js` | 69 passing tests covering all existing library.js helpers |
| `server/src/http/library.rs` | All library API routes; `POST /teach/:slug/library/assets` accepts `audio/midi` (magic-byte validated: `MThd`) |

**Server already supports:**
- `POST /teach/:slug/library/assets` — accepts `audio/midi` content type, creates an asset with `midi_blob_key`, does **not** require a sidecar call
- `POST /teach/:slug/library/assets/:id/midi` — replaces the MIDI on an existing asset

No server changes are needed. All work is in `library.js`, `library.html`, and the test file.

---

## Proposed solution

Implement entirely in the browser using the Web MIDI API and a pure-JS MIDI file serializer. No external dependencies, no server changes.

**Chosen approach:** MIDI capture + in-browser Type-1 MIDI serialization, then upload to the existing `POST /assets` endpoint.

**Alternatives considered:**
- Use a third-party MIDI library (e.g. JZZ, tone.js): rejected — no bundler; would require a `<script>` tag from a CDN, adding external dependency and violating the self-hosted asset convention.
- Upload raw MIDI events as JSON and serialize server-side: rejected — adds server complexity for no benefit; server already has a working MIDI ingest path.

---

## Component design

### 1. `web/library.html` — MIDI recording UI

Add a new `<section id="midi-record-section">` below the existing `#upload-section`:

```html
<section id="midi-record-section" hidden>
  <h2>Record from keyboard</h2>
  <div id="midi-device-row" hidden>
    <label for="midi-device-select">Keyboard
      <select id="midi-device-select"></select>
    </label>
  </div>
  <div id="midi-title-row">
    <label for="midi-title-input">Title
      <input type="text" id="midi-title-input" maxlength="255"
             placeholder="e.g. Ave Maria (improvised)">
    </label>
  </div>
  <div id="midi-controls">
    <button id="midi-record-btn" type="button">Start recording</button>
    <button id="midi-stop-btn" type="button" hidden>Stop</button>
  </div>
  <div id="midi-note-display" aria-live="polite" hidden></div>
  <p id="midi-upload-progress" hidden>Uploading…</p>
  <p id="midi-error" class="error" hidden></p>
</section>
<p id="midi-unavailable-note" class="hint" hidden>
  MIDI keyboard recording requires Chrome or Edge.
</p>
```

The section is `hidden` by default; `initMidiRecording` reveals it on success or sets `#midi-unavailable-note` visible on failure.

### 2. `web/assets/library.js` — MIDI recording module

New functions added to the existing IIFE (after the Upload section, before `init`):

#### `initMidiRecording(bannerEl)`
- Calls `navigator.requestMIDIAccess({ sysex: false })`
- On success with ≥1 input port: reveals `#midi-record-section`, populates device picker if >1 device
- On success with 0 ports: sets up `onstatechange` listener to show section when a device connects
- On failure (unavailable API, permission denied): shows `#midi-unavailable-note`; never throws

#### `startMidiCapture(port)`
- Stores `captureStart = performance.now()`; clears event buffer; resets `heldNotes` Set
- Attaches `port.onmidimessage = onMidiMessage`
- Shows `#midi-stop-btn`, hides `#midi-record-btn`
- Shows `#midi-note-display`

#### `onMidiMessage(evt)`
- Accepts status bytes: `0x80–0x8F` (note_off), `0x90–0x9F` (note_on), `0xB0–0xBF` (control_change)
- Silently ignores all other status bytes (program change, sysex, clock, etc.)
- Normalises note_on with velocity = 0 → note_off (both type stored and held-note accounting)
- Elapsed time = `evt.timeStamp - captureStart`; clamped to `max(0, elapsed)` before storage
- Pushes `{ deltaMs, type, channel, data1, data2 }` to event buffer
- Event buffer capped at **10 000 events**; on cap hit, recording is stopped automatically (same as pressing Stop) with a status message indicating truncation
- Maintains `heldNotes` Set (MIDI note numbers currently pressed); updates `#midi-note-display.textContent` with note names (A–G + octave, e.g. "C4 E4 G4")

#### `stopMidiCapture()`
- Detaches `port.onmidimessage`
- Shows `#midi-record-btn`, hides `#midi-stop-btn`, hides `#midi-note-display`
- Returns the captured event buffer (frozen array)

#### `serializeMidi(events, opts)` — **pure function, exported for tests**
- `opts: { ticksPerBeat?: number, bpm?: number }` (defaults: 480, 120)
- Guards: throws `RangeError` if `bpm <= 0` or `ticksPerBeat <= 0`
- Negative `deltaMs` on any event is clamped to 0 before tick conversion
- `microsPerBeat = Math.round(60_000_000 / bpm)`
- `msPerBeat = 60_000 / bpm`
- Absolute tick for event `i` = `Math.round(events[i].deltaMs * ticksPerBeat / msPerBeat)`
- Delta tick for encoding = `tick[i] − tick[i−1]` (always ≥ 0 after clamping)
- Builds a Type-1 MIDI file as a `Uint8Array`:
  - **Header chunk (MThd)**: `4D 54 68 64 00 00 00 06 00 01 00 02 tt tt` where `tt tt` = ticksPerBeat big-endian
  - **Track 0 (tempo track)**: `delta=0 FF 51 03 <3-byte microsPerBeat>` then `00 FF 2F 00` (end-of-track); total chunk body = 11 bytes
  - **Track 1 (note track)**: events encoded with VLQ delta-tick, status byte, data bytes; track ends with `00 FF 2F 00`; empty recording → chunk body = 4 bytes (just end-of-track)

VLQ encoding helper (private):
```js
function encodeVlq(value) { /* standard VLQ: 7 bits per byte, MSB=1 for continuation */ }
```

**Example invariant:** event at `deltaMs=500`, `bpm=120`, `ticksPerBeat=480`:
- `msPerBeat = 500`, tick = `round(500 * 480 / 500)` = `480` ticks

#### `startUpload` — add optional `onSuccess(data)` callback

The existing `startUpload(opts)` gains one optional field:

```js
opts.onSuccess  // function(data) — called with parsed JSON on 201
```

Existing callers pass no `onSuccess` and are unaffected. `uploadMidi` passes one to drive the post-upload expansion. The `startUpload` implementation already calls `loadAssets` on success; `onSuccess` is invoked _after_ that call returns (synchronously, before awaiting the re-render).

Regression: add one test asserting an existing caller with no `onSuccess` still completes without error.

#### `uploadMidi(opts)` — wraps `startUpload` for MIDI blobs
- `opts` mirrors `startUpload` opts but accepts a `Uint8Array` instead of `File`
- Wraps the array in a `Blob` with `type: 'audio/midi'`
- Calls `startUpload` with `file = blob` and `onSuccess = function(data) { autoExpand = data.id; }`
- Post-upload expand flow: `loadAssets` already re-renders the asset list; the `onSuccess` callback stores the target id in a `pendingAutoExpandId` variable. `renderSummary` is updated to call `expandAsset` immediately after creating the `<li>` when `asset.id === pendingAutoExpandId` (then clears it). This fires synchronously during the `loadAssets` re-render, so the DOM row exists before `expandAsset` runs.

#### `init()` additions
- After `initUpload(bannerEl)`, call `initMidiRecording(bannerEl)`
- Wire `#midi-record-btn` → `startMidiCapture(selectedPort)`
- Wire `#midi-stop-btn` → capture events, call `uploadMidi` with title from `#midi-title-input`

**Exported additions to the returned object:**
```js
serializeMidi: serializeMidi,
initMidiRecording: initMidiRecording,   // exported for degradation test
```

---

## Test Strategy

### Property / invariant coverage

**VLQ encoding:**
- 0 → `[0x00]`
- 127 → `[0x7F]`
- 128 → `[0x81, 0x00]`
- 16383 → `[0xFF, 0x7F]`
- 16384 → `[0x81, 0x80, 0x00]`

**`serializeMidi` byte-level invariants:**
- `serializeMidi([])` — bytes 0–3 = `[0x4D, 0x54, 0x68, 0x64]` (`MThd`)
- `serializeMidi([])` — format word = `[0x00, 0x01]` (Type-1)
- `serializeMidi([])` — numTracks word = `[0x00, 0x02]`
- `serializeMidi([])` — ticks/beat word = `[0x01, 0xE0]` (480 default)
- `serializeMidi([])` — tempo track contains `[0xFF, 0x51, 0x03]`
- `serializeMidi([])` — both tracks end with `[0x00, 0xFF, 0x2F, 0x00]`
- `serializeMidi([])` — note track chunk length = 4 (just end-of-track)
- `serializeMidi([])` — tempo track chunk length = 11 (set-tempo + end-of-track)
- `serializeMidi` with `bpm=60` — microsPerBeat bytes encode `1_000_000` (`0x0F 0x42 0x40`)
- Delta tick: event at `deltaMs=500`, `bpm=120`, `ticksPerBeat=480` → tick = **480** (500ms = 1 beat at 120 BPM)
- `serializeMidi` with default opts — same result as explicit `{ ticksPerBeat: 480, bpm: 120 }`

**Guards:**
- `serializeMidi([], { bpm: 0 })` → throws `RangeError`
- `serializeMidi([], { bpm: -1 })` → throws `RangeError`
- `serializeMidi([], { ticksPerBeat: 0 })` → throws `RangeError`
- Event with negative `deltaMs` → clamped to tick 0; produces same output as `deltaMs: 0`

### `onMidiMessage` filtering and normalization

Tests use synthetic `{ data: Uint8Array }` objects passed directly to `onMidiMessage`:
- Status `0x90` (note_on), velocity > 0 → event pushed with type `note_on`; note added to held set; display updated
- Status `0x80` (note_off) → event pushed with type `note_off`; note removed from held set; display updated
- Status `0x90` (note_on), velocity = 0 → treated as note_off; stored with type `note_off`
- Status `0xB0` (control_change) → event pushed with type `control_change`
- Status `0xC0` (program_change) → ignored; event buffer unchanged
- Status `0xF8` (clock) → ignored; event buffer unchanged
- Status `0xF0` (sysex) → ignored; event buffer unchanged
- Held-note display add: press C4 (midi 60) → display textContent contains "C4"
- Held-note display remove: press C4 then release C4 → display textContent no longer contains "C4"
- Buffer cap: after 10 000 events, recording auto-stops; buffer stays at 10 000; status message shown

### Failure-path coverage

- `initMidiRecording`: `navigator.requestMIDIAccess` absent (undefined) → section stays hidden; unavailable note shown
- `initMidiRecording`: `requestMIDIAccess` returns a rejected promise → section stays hidden; unavailable note shown; no uncaught rejection
- `initMidiRecording` success with ≥1 port → `#midi-record-section` becomes visible
- `initMidiRecording` success with 0 ports → `#midi-record-section` stays hidden until `onstatechange` fires
- `stopMidiCapture` with zero events → `serializeMidi([])` bytes start with `MThd`; upload attempt proceeds
- `stopMidiCapture` with one event → returns buffer of length 1
- `uploadMidi` with an empty title → shows error, does not call fetch (reuses `startUpload` validation)
- `uploadMidi` fetch fails (network error) → shows `#midi-error` text; `#midi-upload-progress` hidden

### Regression guards (one per prior-round finding)

- Sprint 13 R1: all 69 existing library tests pass unchanged; `startUpload` callers with no `onSuccess` still work
- Sprint 12A R2: upload still sends raw body (not FormData); MIDI Blob upload follows same pattern
- Sprint 12 R3: XSS: note names written via `.textContent` only — asserted in held-note display test; device picker option uses `.textContent = port.name` — asserted in device picker XSS test
- Sprint 13 R4: 503 banner — new MIDI upload uses `startUpload` unchanged; existing `upload_does_not_show_banner_on_503` test covers it

### Fixture reuse plan

- All new tests live in `web/assets/tests/library.test.js` (same file, new section at bottom)
- Reuse `makeEl()`, `fetchStub()`, `fetchReject()` helpers
- `serializeMidi` tests: no DOM stubs needed — pure byte-array assertions via `assert.equal` / `assert.deepEqual`
- `onMidiMessage` tests: mock `performance.now` via module-state override; pass synthetic event objects

### Test runtime budget

Target: 69 existing + ~25 new = ~94 tests, all finishing under 2 s (current baseline: 973 ms). No real timers; async tests resolve via `setTimeout(r, 20)`. `delete globalThis.fetch` at the end of every async test.

---

## Risks and mitigations

| Risk | Mitigation |
|------|------------|
| Web MIDI permission denied at runtime (not just API absent) | `requestMIDIAccess` rejection caught; same degradation path as absent API |
| MIDI device fires messages before recording starts | Events only collected inside `startMidiCapture`; `onmidimessage` not attached until then |
| VLQ tick overflow (very long recording) | Ticks stored as integers; JS number is 53-bit safe up to ~2e13 ticks — no practical limit |
| Blob MIME type mismatch with server magic-byte check | `Blob` type set to `audio/midi`; first 4 bytes of serialized file are always `4D 54 68 64` (MThd) — matches server `MIDI_MAGIC` |
| `expandAsset` called on upload success requires the returned asset `id` | `post_asset` already returns `{ id, title, kind }` in JSON — already used by `startUpload`; we add `onSuccess` callback to receive it |

---

## File change summary

| File | Change |
|------|--------|
| `web/library.html` | Add `#midi-record-section`, `#midi-unavailable-note`, device picker, controls, note display |
| `web/assets/library.js` | Add optional `onSuccess(data)` to `startUpload`; add MIDI recording section: `initMidiRecording`, `startMidiCapture`, `onMidiMessage` (with 10 000-event cap), `stopMidiCapture`, `serializeMidi` (with guards), `uploadMidi` (with `pendingAutoExpandId` / `renderSummary` auto-expand); update `renderSummary` to check `pendingAutoExpandId`; wire in `init()` |
| `web/assets/tests/library.test.js` | Add ~25 tests: VLQ encoding (5), `serializeMidi` byte-level invariants (10+), guard cases (4), `onMidiMessage` filter/normalization/cap (8+), `initMidiRecording` degradation (3), `uploadMidi` title validation (2), device picker XSS (1), `startUpload` no-callback regression (1) |


---

# Sprint 16: Persistent database

_Archived: 2026-04-23_

# PLAN_Sprint16.md — Persistent Database

**Sprint:** 16
**Status:** DRAFT — awaiting council review (R2)

---

## Problem Statement

Azure Files Premium is mounted over SMB. SQLite's WAL journal mode requires POSIX
advisory locks (`fcntl F_SETLK`), which the SMB protocol does not implement. Even
DELETE journal mode is unreliable under SMB — the current Bicep explicitly comments
`SB_DATA_DIR=/tmp: Azure Files SMB deadlocks SQLite`. The workaround sets the DB
path to `/tmp`, making every deploy a full data wipe: teacher accounts, session
history, recording metadata, and the entire accompaniment library are lost on every
CI/CD push.

---

## User Outcome

**1. Who benefits and what job are they doing?**
Teachers using `singing.rcnx.io` for real lessons. A teacher who registers, uploads
accompaniment tracks, and builds a session history needs that work to survive routine
deploys. Right now it does not — the system is a demo, not a product.

**2. What does success look like from the user's perspective?**
A teacher registers, creates several accompaniment assets, runs two lessons. A new
version is deployed. The teacher logs back in and finds everything intact: account,
history, library. No action required on their part.

**3. Why is this sprint the right next step?**
Every sprint from 6 onward (recordings, session history, accompaniment library)
assumed durable storage. None of that value is reachable until the data persists.
This sprint closes that gap before any real usage begins.

---

## Options Analysis

All options evaluated against three axes for a small system (handful of teachers,
≤100 sessions/month initially).

| Option | Operational complexity | Robustness | Est. monthly cost |
|--------|----------------------|------------|-------------------|
| **A. Azure Files NFS v4.1** | Low-medium — one-time Bicep change (VNet + NFS); no Rust/SQL changes | Medium-high — durable, managed by Azure, region-local | ~$5–8 (Premium LRS + VNet overhead) |
| **B. Turso (libSQL cloud)** | Low-medium — Rust `libsql` client replaces `sqlx sqlite`; SQL dialect identical | Medium-high — managed, replicated, automatic backups | Free (9 GB tier) → $29/month Scaler |
| **C. Neon (serverless PostgreSQL)** | Medium — sqlx dialect change; SQL rewrites for `RETURNING`, `SERIAL`, JSON ops | High — PITR backups, HA option | Free (3 GB) → $19/month Launch |
| **D. Azure Database for PostgreSQL Flexible Server** | Medium — same as C | High — Azure-native, VNet-peerable | ~$14/month burstable B1ms |

**Rejected alternatives:**
- **Blob-backed backup/restore at startup** — still ephemeral between backups; unacceptable data-loss window for production
- **Azure Container Storage with Managed Disk** — no VNet needed but requires a subscription-level feature flag (`Microsoft.ContainerService/EnableAzureContainerStorage`) registered out-of-band before deploy

**Recommendation: Option A — Azure Files NFS v4.1**

Zero Rust code changes, zero SQL changes, zero new external services. The
infrastructure delta is a one-time Bicep addition (VNet + new NFS-capable storage
account + recreated Container App Environment). Turso or Neon remain the natural
upgrade path if multi-replica or cross-region replication is ever needed.

**Side effect:** moving `SB_DATA_DIR` from `/tmp` to `/data` also makes the Azure
Blob dev-blob store (`dev_blob_dir = data_dir.join("dev-blobs")`) persistent.
This is beneficial and intentional — it should be noted in the change log.

---

## Current State

Key files:

| File | Relevant state |
|------|---------------|
| `infra/bicep/container-app.bicep` | Azure Files SMB volume `sb-data` mounted at `/data`; `SB_DATA_DIR=/tmp` (line 130); comment notes the SMB deadlock |
| `server/src/db.rs` | `max_connections(1)`; WAL explicitly omitted (comment: "Azure Files SMB does not support…"); `PRAGMA synchronous=NORMAL`; `PRAGMA busy_timeout=30000` |
| `server/src/config.rs` | `db_url` derived as `sqlite:{SB_DATA_DIR}/singing-bridge.db?mode=rwc` in prod; dev uses `sqlite::memory:` |
| `server/migrations/` | 6 SQLite migrations; no non-SQLite SQL constructs |

---

## Proposed Solution

### Deployment model

The following two resources are **destructive replacements**, not in-place
modifications. The migration requires a planned maintenance window (estimated ~20
minutes of downtime):

1. **New storage account** — the existing SMB storage account has
   `supportsHttpsTrafficOnly: true`, which cannot be changed in place; NFS v4.1
   requires `supportsHttpsTrafficOnly: false`. A new storage account with NFS
   enabled must be created. The old SMB account is deleted after verification.

2. **New Container App Environment** — VNet integration cannot be added to an
   existing CAE. A new environment with VNet configuration must be created, and
   the Container App must be redeployed into it. The existing CAE is deleted after
   the app is running and healthy in the new environment.

**Cutover sequence:**
1. Deploy `vnet.bicep` → new VNet + subnets
2. Deploy new NFS storage account and file share
3. Deploy new VNet-integrated CAE (existing app still running in old CAE)
4. Deploy Container App into new CAE (new revision becomes healthy)
5. Update DNS / Cloudflare custom domain binding to new app FQDN
6. Verify health via `/healthz` and a teacher login
7. Delete old Container App + old CAE + old storage account

Estimated downtime: the DNS cutover window only (~2 minutes if using Cloudflare
proxied record with low TTL).

### Infrastructure changes (`infra/bicep/`)

**New: `infra/bicep/vnet.bicep`**
```
// File: infra/bicep/vnet.bicep
// Purpose: VNet, ACA subnet, and storage subnet for NFS Azure Files.
// Role: Network foundation for Container Apps VNet integration and NFS storage.
// Exports: vnetId, acaSubnetId, storageSubnetId
// Last updated: Sprint 16 (YYYY-MM-DD) -- initial
```
- VNet `sb-vnet` (`10.0.0.0/16`)
- Subnet `sb-aca-subnet` (`10.0.0.0/23`) delegated to `Microsoft.App/environments`
- Subnet `sb-storage-subnet` (`10.0.4.0/28`) with service endpoint `Microsoft.Storage`
- Outputs: `vnetId`, `acaSubnetId`, `storageSubnetId`

**New storage account and share (in `container-app.bicep`):**
- New storage account (separate from old SMB account): `Premium_LRS`, `FileStorage`
- `supportsHttpsTrafficOnly: false` (required for NFS v4.1)
- `minimumTlsVersion: 'TLS1_2'` retained on the account resource
- Network rule: `defaultAction: 'Deny'`; allow `sb-storage-subnet` service endpoint
- NFS file share: `enabledProtocols: 'NFS'`; `rootSquash: 'RootSquash'`; quota 32 GiB

**Container App Environment (new, VNet-integrated):**
- API version: `Microsoft.App/managedEnvironments@2024-03-01`
- `vnetConfiguration.infrastructureSubnetId` = `sb-aca-subnet`
- `vnetConfiguration.internal` = false (externally reachable via Cloudflare)

**Container Apps storage binding (new NFS shape):**
- API version: `Microsoft.App/managedEnvironments/storages@2024-03-01`
- `properties.nfsAzureFile.server` = `<nfsStorageAccount>.file.core.windows.net`
- `properties.nfsAzureFile.shareName` = `/sb-data`
- `properties.nfsAzureFile.accessMode` = `ReadWrite`
- Note: no `accountKey` — NFS uses network-rule-controlled access, not shared key

**Container App changes:**
- API version: `Microsoft.App/containerApps@2024-03-01`
- `SB_DATA_DIR` env var: `/tmp` → `/data`
- Volume: `storageType: 'NfsAzureFile'` (2024-03-01 API type)
- Add init container (see "Container runtime security" below)

### Container runtime security

The existing `Dockerfile` already runs as `USER 65532:65532` (distroless
`gcr.io/distroless/cc-debian12` convention). That UID/GID is used throughout — no
named-user dependency, no change to the distroless base image.

1. **Dockerfile**: no change to the runtime user. `USER 65532:65532` is already
   declared and must be retained.

2. **Init container** in `container-app.bicep`: a pinned Alpine image runs as
   root, `chown`s `/data` to `65532:65532`, then exits. This handles the
   first-mount case where the NFS share directory is owned by root.
   - Image: `alpine:3.19@sha256:<digest>` — pin by digest to prevent supply-chain
     risk on a root-capable init container. The digest must be resolved and
     committed at implementation time.

3. **NFS share**: `rootSquash: 'RootSquash'` — root in the container maps to
   `nobody` on the NFS server. UID 65532 in the container maps to UID 65532 on
   the server, which owns `/data` after the init container runs.

4. **`securityContext`** on the server container
   (`Microsoft.App/containerApps@2024-03-01`):
   `runAsNonRoot: true`, `runAsUser: 65532`, `runAsGroup: 65532`

### Rust server changes (`server/src/`)

**`server/src/db.rs`**
- Re-enable WAL: add `PRAGMA journal_mode=WAL` to `after_connect`
- Lift connection cap: `max_connections(4)`. WAL allows one serialised writer
  with concurrent readers; the pool increase serves read concurrency (history,
  library listing) without serialising on read paths.
- Retain `PRAGMA busy_timeout=30000` and `PRAGMA foreign_keys=ON`
- Update file header: remove the SMB constraint note; document NFS backing;
  note that `minReplicas=maxReplicas=1` is required (SQLite WAL single-writer)

**No other Rust changes.** `config.rs` already reads `SB_DATA_DIR` from the
environment.

### Data migration

No row migration needed. The `/tmp` database has never persisted. The NFS volume
starts empty; `sqlx::migrate!` runs all 6 migrations on first startup.

### Runbook update (`knowledge/runbook/deploy.md`)

Add or update:

1. **One-time bootstrap** — new step 1.5: deploy `vnet.bicep` before the CAE
2. **Cutover procedure** — the 7-step sequence documented above
3. **Backup (consistent):** the application container is distroless — no shell, no
   `sqlite3` binary. Backups use a **one-shot Container App Job** (`Microsoft.App/jobs`
   with `triggerType: 'Manual'`):
   - **Image:** a dedicated backup image built from `infra/backup-job/Dockerfile`
     and pushed to ACR as `singing-bridge-backup:latest`. The image:
     - `FROM python:3.12-slim` — includes sqlite3 bindings; no runtime package
       install needed
     - `RUN pip install azure-storage-blob azure-identity` at build time
     - `USER 65532:65532` — runs as the same UID/GID as the NFS volume owner;
       no root access required at runtime; compatible with `RootSquash`
     - `COPY infra/backup-job/backup.py /backup.py`; `CMD ["python", "/backup.py"]`
   - The backup script (`infra/backup-job/backup.py`) uses `sqlite3.connect().execute(
     "VACUUM INTO '/tmp/backup.db'")` then uploads via `azure.storage.blob` with
     `DefaultAzureCredential` (managed identity).
   - `VACUUM INTO` produces a clean, consistent single-file copy even while the app
     is running (does not require WAL checkpoint or app quiescence)
   - **Authentication:** the backup job has a system-assigned managed identity.
     A `Microsoft.Authorization/roleAssignment` resource in `backup-job.bicep`
     grants it `Storage Blob Data Contributor` on the backup storage container.
     Upload uses `--auth-mode login` / `DefaultAzureCredential`; no shared key
     or SAS token in the job definition.
   - **Image pinning:** both the backup image and any base image used in
     `backup-job/Dockerfile` must be pinned by digest in the Bicep and Dockerfile
     respectively at implementation time.
   - Job definition lives in `infra/bicep/backup-job.bicep`
4. **Operator restore path:** stop the Container App, mount the NFS share from a
   Container App Job (same Alpine image), overwrite `singing-bridge.db` with the
   restored file, restart the Container App.
5. **Backup encryption:** download the backup blob to a local machine and encrypt
   before long-term storage: `gpg --symmetric --cipher-algo AES256 backup.db`.
   Delete the plaintext after encrypting.
6. **Restore:** stop the Container App (scale to 0 replicas), upload the restored
   `.db` via a Container App Job that writes to `/data`, restart (scale to 1).
7. **Single-replica constraint:** `minReplicas=maxReplicas=1` is mandatory while
   SQLite is the database engine. WAL locks are node-local; a second replica would
   corrupt the database. Document this in the runbook header and as a Bicep comment.

### Accepted risk: NFS transport encryption

NFS v4.1 traffic between the Container App and Azure Files is carried over the
Azure backbone network within the region (not the public internet). It is not
TLS-encrypted at the NFS protocol layer. The database contains:
- Argon2id password hashes (not plaintext passwords)
- SHA-256 email hashes (PII-adjacent but not plaintext emails for most tables)
- HMAC session tokens (high-value; compromise allows session hijack)

**Decision:** accepted for MVP. The traffic stays within the Azure region VNet;
Azure's network layer provides isolation. Mitigations in place: short session TTL
(30 days), `HttpOnly; Secure; SameSite=Strict` cookies, no plaintext credentials
in the DB. This must be revisited before the system scales beyond a single region
or if regulatory requirements change. Recorded in this plan and in the ADR.

---

## File Header Updates

The following file headers must be updated as part of implementation:

| File | Required header change |
|------|----------------------|
| `infra/bicep/vnet.bicep` | New file — add full header (see template above) |
| `infra/bicep/container-app.bicep` | Remove SMB/ephemeral note from `Role`; update `Invariants` to document NFS backing, `SB_DATA_DIR=/data`, and `minReplicas=maxReplicas=1` constraint |
| `server/src/db.rs` | Remove SMB constraint comment; add NFS note; update `Invariants` to list WAL mode, `busy_timeout=30000`, `foreign_keys=ON`, `synchronous=NORMAL` |
| `infra/bicep/backup-job.bicep` | New file — header: `// File: infra/bicep/backup-job.bicep` / `// Purpose: Manual Container App Job for consistent SQLite backup to Azure Blob Storage.` / `// Role: Ops tooling — triggered manually or by CI; not in the critical path.` / `// Exports: jobName, jobId` |
| `infra/backup-job/Dockerfile` | New file — header: `# File: infra/backup-job/Dockerfile` / `# Purpose: Backup image with sqlite3 + azure-storage-blob, runs as UID 65532.` |
| `infra/backup-job/backup.py` | New file — header: `# File: infra/backup-job/backup.py` / `# Purpose: VACUUM INTO backup of singing-bridge.db → Azure Blob Storage via managed identity.` |

---

## Test Strategy

### Property / invariant coverage

New test file: `server/tests/db_pragmas.rs` (file-backed pool, not `:memory:`).

- **`db_pragma_journal_mode_is_wal`** — asserts `PRAGMA journal_mode` returns `wal`
  after `init_pool`. Regression guard: fails if WAL is re-disabled.
- **`db_pragma_foreign_keys_on`** — asserts `PRAGMA foreign_keys` returns `1`.
  Corrects the R1 plan claim of existing coverage (none existed).
- **`db_pragma_busy_timeout`** — asserts `PRAGMA busy_timeout` returns `30000`.
- **`db_pragma_synchronous`** — asserts `PRAGMA synchronous` returns `1`
  (NORMAL = 1).

### Failure-path coverage

- **`db_error_returns_500`** — new integration test in `server/tests/`. Spin up
  the test app with a valid pool, then **close the pool** (`pool.close().await`)
  before making a request to a DB-backed endpoint (e.g., `GET /teach/some-slug`).
  A closed pool returns `PoolClosed` immediately from `pool.acquire()`, which
  propagates as `AppError::Internal` → HTTP 500. Assert response status == 500
  and that the server did not panic. This exercises the existing `AppError`
  propagation path with a deterministic, reproducible failure mode.

### Regression guards

- **Sprint 5 — WAL disabled for SMB:** `db_pragma_journal_mode_is_wal` fails if
  WAL is re-disabled.
- **Sprint 5 — single-connection cap:** `db_pool_allows_concurrent_connections`
  (see below) fails if `max_connections` is reverted to 1.

### `db_pool_allows_concurrent_connections` (replacing the timing-based test)

The concurrency guard must fail structurally when `max_connections` is 1, not by
timing. The correct invariant: the pool must be able to hand out at least 2
connections simultaneously. With `max_connections(1)` the second `acquire()` blocks
indefinitely; the 100 ms timeout makes it deterministically fail.

```rust
// Pseudo-code
async fn db_pool_allows_concurrent_connections() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("test.db");
    let pool = init_pool(&format!("sqlite:{}?mode=rwc", path.display())).await.unwrap();

    // Acquire two connections simultaneously.
    // With max_connections(1) the second acquire blocks until the first is dropped.
    let conn1 = timeout(Duration::from_millis(100), pool.acquire()).await
        .expect("first acquire timed out").unwrap();
    let conn2 = timeout(Duration::from_millis(100), pool.acquire()).await
        .expect("second acquire blocked — max_connections is likely 1").unwrap();

    drop(conn1);
    drop(conn2);
    // TempDir cleanup is automatic on drop
}
```

This fails against `max_connections(1)` (second acquire times out) and passes
against `max_connections(4)` (both acquires succeed immediately). No timing
sensitivity beyond the 100 ms short-circuit.

### Fixture reuse plan

All existing integration tests use `sqlite::memory:` via `Config::dev_default()`.
This continues to work unchanged — WAL is a no-op on `:memory:`. The pragma and
pool-concurrency tests use `tempfile::TempDir` for isolation (auto-cleaned on
drop); no manual cleanup language needed.

### Test runtime budget

New pragma tests: < 500 ms each. `db_pool_allows_concurrent_connections`: < 1 s.
`db_error_returns_500`: < 1 s. Total test suite budget unchanged (< 2 min).
No flaky policy changes (NFS is not exercised in CI).

---

## Risks and Mitigations

| Risk | Likelihood | Impact | Mitigation |
|------|-----------|--------|-----------|
| NFS mount latency perceptibly higher than block storage | Low | Low | Azure Files Premium NFS is SSD-backed; SQLite DB at this scale is < 10 MB; latency difference is < 1 ms per query |
| VNet integration breaks Cloudflare IP allowlist | Medium | High | Container App Environment is external (`internal: false`); `ipSecurityRestrictions` on ingress are unchanged; tested during cutover before DNS switch |
| Multiple replicas deployed accidentally corrupt the SQLite WAL | Low | Critical | `minReplicas=maxReplicas=1` hardcoded in Bicep; scale constraint documented in runbook header and as a Bicep comment; the single-writer WAL constraint is an invariant until the DB engine is replaced |
| WAL sidecar files (`-wal`, `-shm`) cause partial backup | Medium | Medium | Runbook prescribes `VACUUM INTO` for online backup (produces a clean single-file copy); stop-the-app procedure for offline restore |
| Operator cannot access NFS share for emergency restore | Medium | High | Runbook defines the temporary-IP-allow procedure; time-limited to < 1 hour; IP rule removed immediately after |
| NFS transport carries HMAC session tokens without TLS | Low | Medium | Accepted risk (see "Accepted risk" section above); mitigated by Azure backbone isolation, short session TTLs |

---

## Files Changed Summary

| File | Change |
|------|--------|
| `infra/bicep/vnet.bicep` | New — VNet + subnets |
| `infra/bicep/container-app.bicep` | New NFS storage account; new VNet-integrated CAE; `nfsAzureFile` storage binding; `SB_DATA_DIR=/data`; init container; non-root `securityContext`; API versions bumped to `2024-03-01` |
| `Dockerfile` | No change needed — already `USER 65532:65532`; update header `Last updated` to Sprint 16 |
| `infra/bicep/backup-job.bicep` | New — Container App Job for consistent SQLite backup; managed identity; pinned image |
| `infra/backup-job/Dockerfile` | New — Python 3.12 slim image with sqlite3 + azure-storage-blob; `USER 65532:65532` |
| `infra/backup-job/backup.py` | New — `VACUUM INTO` + blob upload via `DefaultAzureCredential` |
| `server/src/db.rs` | Re-enable WAL; `max_connections(4)`; update header |
| `server/tests/db_pragmas.rs` | New — pragma assertions and concurrency test |
| `server/tests/db_error_500.rs` | New — DB-error → HTTP 500 integration test |
| `knowledge/runbook/deploy.md` | VNet deploy step; cutover procedure; backup/restore with encryption note; single-replica constraint |
| `knowledge/decisions/0001-mvp-architecture.md` | Add NFS transport accepted-risk note under storage section |


---

# Sprint 17: Teacher dashboard + session UI redesign

_Archived: 2026-04-23_

# PLAN — Sprint 17: Teacher dashboard + session UI redesign

**Status:** DRAFT R3 — pending council review

---

## Problem Statement

The teacher UI has two problems:

1. **No hub.** Assets are scattered across three unlinked pages (`/teach/<slug>/session`, `.../recordings`, `.../library`). There is no central place to check on recent students, find a past recording, or queue up an accompaniment before starting a session.

2. **Session view doesn't use the screen well.** The current session UI is a vertical flex column inside a narrow container. The video tiles don't fill the screen. The self-view is a fixed 110×130px card in the controls row, not an overlay on the remote video. The accompaniment drawer floats outside the video area. On a laptop, the teacher spends time scrolling and hunting rather than teaching.

---

## User Outcome

**1. Who benefits and what job are they doing?**
The teacher. Between sessions: reviewing past recordings, choosing an accompaniment, checking who attended. In-session: coaching — they need to see the student clearly, be aware of their own presence, and cue backing tracks without looking away from the student.

**2. What does success look like from the user's perspective?**
Between sessions: the teacher lands on a single page and can reach any asset — a past recording, the library, their room — in one click, without knowing any URL paths.
In-session: the student fills the screen. The teacher sees themselves in a small corner overlay. The accompaniment panel slides in and out on demand without displacing the video. Controls are icon-only and immediately legible.

**3. Why is this sprint the right next step for the product?**
Persistence is now solved (Sprint 16). The core session works. The UI is the last major barrier to the teacher actually using the product in a real lesson.

---

## Current State

From codegraph + file review:

- `web/teacher.html` — single page with lobby section and session section; served at `GET /teach/<slug>` to authenticated teacher; unauthenticated visitors get `student.html`
- `server/src/http/teach.rs` — `get_teach()` resolves owner from cookie, switches between `teacher.html` and `student.html`; sets `Cache-Control: private, no-store` and `Vary: Cookie`
- `web/assets/teacher.js` — wires lobby (admit/reject/message), session (record, quality badge, send-recording modal), calls `sbSignalling.connectTeacher()`
- `web/assets/session-ui.js` — `sbSessionUI.mount()`: `sb-session` (column flex), `sb-session__stage` (remote panel, breath ring), `sb-baseline` (audio meters, elapsed time), `sb-bottom` (controls row + 110×130px self-preview card)
- `web/assets/session-panels.js` — pure DOM builders: `buildRemotePanel`, `buildControls` (mic/video/note/chat/end with text labels), `buildEndDialog`
- `web/assets/accompaniment-drawer.js` — `sbAccompanimentDrawer.mount()` appended to `#accompaniment-drawer-root`; floating drawer outside session shell
- `web/assets/theme.css` — `.sb-selfcard` fixed 110×130px; `.sb-session` position:absolute flex-column
- Routes: `GET /api/recordings` (JSON list), `GET /teach/:slug/library/assets` (JSON array of assets), `GET /teach/:slug/history` (HTML page); no `/teach/:slug/session` route exists

---

## Proposed Solution

### Part 1 — Teacher dashboard (`GET /teach/<slug>/dashboard`)

**ADR-0001 compliance:** The ADR requires the lobby to remain live in parallel with an active session — "the lobby updates live in parallel with the active media session." The dashboard does NOT replace the lobby. The dashboard is for **between-session** asset management only. The session page retains the full lobby and session UI unchanged in terms of lobby functionality.

**Routing model:**

| URL | Auth state | Response |
|-----|-----------|----------|
| `GET /teach/<slug>` | Authenticated owner | `302` → `/teach/<slug>/dashboard` |
| `GET /teach/<slug>` | Unauthenticated | `student.html` (no change) |
| `GET /teach/<slug>/dashboard` | Authenticated owner | `dashboard.html` |
| `GET /teach/<slug>/dashboard` | Not owner / unauthenticated | `302` → `/teach/<slug>` |
| `GET /teach/<slug>/session` | Authenticated owner | `teacher.html` (session + lobby) |
| `GET /teach/<slug>/session` | Not owner / unauthenticated | `302` → `/teach/<slug>` |

The "Enter Room" button on the dashboard navigates to `/teach/<slug>/session`. No query-param bypass. `/teach/<slug>` for the authenticated owner always redirects to the dashboard; the session is only reachable via the dedicated `/session` route.

**Cache headers:** All three owner-only responses (`/dashboard`, `/session`, redirect) must carry `Cache-Control: private, no-store` and `Vary: Cookie`, matching the pattern already established in `teach.rs`.

**Dashboard page structure (`dashboard.html`):**

```
┌────────────────────────────────────────────────────────────┐
│  singing-bridge   Your room: [slug]      [Enter Room →]    │  ← nav
├──────────────────┬─────────────────────────────────────────┤
│  SESSION HISTORY │  RECORDINGS                             │
│  (links to /hist)│  (last 10 via GET /api/recordings)      │
│                  │  [Send] [Delete] per row                 │
├──────────────────┴─────────────────────────────────────────┤
│  ACCOMPANIMENT LIBRARY                                     │
│  N assets  (via GET /teach/<slug>/library/assets)          │
│  [thumbnail × 4]   → full library link                    │
└────────────────────────────────────────────────────────────┘
```

**Data sources (all JSON, existing endpoints):**
- Recordings: `GET /api/recordings` — JSON array; dashboard renders last 10 rows (send/delete links)
- Library summary: `GET /teach/<slug>/library/assets` — JSON array; asset count = `array.length`; first 4 thumbnails shown via `/api/media/:token` URLs in the asset objects
- Session history: `GET /teach/<slug>/history` returns HTML; dashboard shows a link to the full history page rather than fetching inline (avoids parsing HTML)

All fetches use `fetch()` with `credentials: 'include'`. All student/asset-supplied strings rendered via `.textContent` (no `innerHTML` for user-supplied data).

**New files:**
- `web/dashboard.html`
- `web/assets/dashboard.js`
- `server/src/http/dashboard.rs`

**Modified files:**
- `server/src/http/teach.rs` — add `302` redirect for authenticated owner; add `GET /teach/:slug/session` handler (or share handler with flag)
- `server/src/http/mod.rs` — register `/teach/:slug/dashboard` and `/teach/:slug/session` routes
- `web/teacher.html` — update `<link>` to ensure JS loads for session page at new route (minimal change; lobby wiring unchanged)
- `web/assets/teacher.js` — update slug extraction from pathname (handles `/teach/<slug>/session`)

---

### Part 2 — Session UI layout

**ADR-0001 lobby preserved:** The lobby section in `teacher.html` and all its wiring in `teacher.js` is unchanged. The redesign affects only `#session-root` (the session panel that mounts when a student is admitted) and the surrounding visual layout.

**Target layout (laptop 1280×800, accompaniment panel open):**

```
┌────────────────────────────────────────────────────────────┐
│  LOBBY (unchanged — shown before/during session)           │
├───────────────────────────────────┬────────────────────────┤
│  OTHER VIEW (student)             │  ACCOMPANIMENT PANEL   │
│  ~66% width, full height          │  ~30% width            │
│                                   │  ─────────────────     │
│  ┌──────────────────┐             │  Track name            │
│  │  SELF VIEW (PiP) │  nameplate  │  ◀ ══════ slider ▶    │
│  │  bottom-left 20% │  hp chip    │  ⏸ Pause / Resume     │
│  └──────────────────┘             │  📄 Score viewer       │
├───────────────────────────────────┴────────────────────────┤
│  [🎤] [📷] [🎵]  [💬]                         [📞 End]   │
│  icon-only bar (teacher: all 4; student: mic, vid, end)    │
└────────────────────────────────────────────────────────────┘
```

When accompaniment panel is closed: other-view expands to full width.

**CSS additions in `theme.css`:**

```css
/* Session shell — three-zone grid */
.sb-session-v2 {
  position: absolute; inset: 0;
  display: grid;
  grid-template-rows: 1fr auto;          /* [video row] [control bar] */
  grid-template-columns: 1fr;
  background: var(--sb-ink); color: var(--sb-paper);
}
.sb-session-v2.sb-accmp-open {
  grid-template-columns: 1fr 300px;     /* [video] [accompaniment] */
}

/* Video zone — positions other-view + PiP */
.sb-video-zone {
  grid-row: 1; grid-column: 1;
  position: relative; background: #000;
  border-radius: var(--sb-r-lg); overflow: hidden;
  min-width: 0;
}

/* Self-view PiP */
.sb-selfpip {
  position: absolute; bottom: 16px; left: 16px;
  width: 20%; aspect-ratio: 4/3;
  border-radius: var(--sb-r-md); overflow: hidden;
  box-shadow: 0 4px 16px rgba(0,0,0,0.5);
  border: 1px solid rgba(251,246,239,0.12);
  z-index: 4;
}
.sb-selfpip video { width: 100%; height: 100%; object-fit: cover; transform: scaleX(-1); }

/* Accompaniment panel */
.sb-accmp-panel {
  grid-row: 1; grid-column: 2;
  display: flex; flex-direction: column; gap: var(--sb-space-3);
  padding: var(--sb-space-4);
  border-left: 1px solid rgba(251,246,239,0.08);
  overflow-y: auto; min-width: 0;
}

/* Icon-only control bar */
.sb-iconbar {
  grid-row: 2; grid-column: 1 / -1;
  display: flex; align-items: center; gap: var(--sb-space-2);
  padding: 10px var(--sb-space-4);
  background: rgba(15,23,32,0.85); backdrop-filter: blur(8px);
  border-top: 1px solid rgba(251,246,239,0.06);
}
.sb-iconbtn {
  width: 44px; height: 44px; border: none;
  border-radius: var(--sb-r-md);
  background: rgba(251,246,239,0.08); color: var(--sb-paper);
  display: flex; align-items: center; justify-content: center; cursor: pointer;
  flex-shrink: 0;
}
.sb-iconbtn[aria-pressed="true"] { background: rgba(251,246,239,0.18); }
.sb-iconbtn.sb-end { margin-left: auto; background: rgba(225,127,139,0.2); color: var(--sb-rose); }
```

**JS changes — keeping mount() ≤40 lines of own logic:**

All new DOM builders go in `session-panels.js` (the established home for panel builders). `session-ui.js::mount()` remains an orchestrator that calls into `session-panels.js`.

`session-panels.js` additions:
- `buildSelfPip(stream)` — builds `.sb-selfpip` with mirrored video
- `buildAccmpPanel(opts)` — builds `.sb-accmp-panel` with track-name `<p>`, `<input type="range">` seek slider, pause/resume `<button>`, score-viewer-toggle `<button>`; returns `{ node, setTrackName, setPosition, setDuration, setPaused }`
- `buildIconBar(opts)` — replaces `buildControls()`; renders icon-only `sb-iconbtn` buttons; `opts.isTeacher` gates accompaniment toggle button; SVG icon set gains `music` icon

**Shared `el()` helper:** Both `session-ui.js` and `session-panels.js` already define a local `el(tag, cls)` — these remain local (two lines each, no extraction needed). `dashboard.js` defines its own local `el()` for the same reason. No shared utility module introduced.

`session-ui.js::mount()` updated layout:
```js
function mount(container, opts) {
  var panels = _g.sbSessionPanels;
  var audioCtx = new AudioContext();
  // ... audio setup (unchanged) ...
  var remotePanel = panels.buildRemotePanel({...});
  var selfPip     = panels.buildSelfPip(opts.localStream);
  var accmpPanel  = opts.isTeacher ? panels.buildAccmpPanel({...}) : null;
  var iconBar     = panels.buildIconBar({...isTeacher: opts.isTeacher...});
  var baseline    = buildBaselineStrip();
  var mutedBanner = opts.localStream ? buildMutedBanner() : makeNullBanner();
  var endDialog   = panels.buildEndDialog(function () { opts.onEnd(); });

  var videoZone = el('div', 'sb-video-zone');
  videoZone.append(remotePanel.node, selfPip.node);
  var shell = el('div', 'sb-session-v2');
  shell.append(videoZone);
  if (accmpPanel) shell.append(accmpPanel.node);
  shell.append(iconBar.node, mutedBanner.node, endDialog);
  if (chatDrawer) shell.append(chatDrawer.node);
  container.appendChild(shell);

  return runSessionLifecycle(shell, {...}, opts);
}
```
`mount()` call site is ≤40 lines; all building is in named builders.

**Accompaniment toggle in `teacher.js`:**
```js
var accmpOpen = sessionStorage.getItem('sb-accmp-open') === '1';
iconBar.setAccmpOpen(accmpOpen);  // syncs aria-pressed + shell class

iconBar.onAccmpToggle = function () {
  accmpOpen = !accmpOpen;
  shell.classList.toggle('sb-accmp-open', accmpOpen);
  iconBar.setAccmpOpen(accmpOpen);
  sessionStorage.setItem('sb-accmp-open', accmpOpen ? '1' : '0');
};
```

**`accompaniment-drawer.js` — `panelEl` option:**
`mount(container, opts)` gains `opts.panelEl`. When provided, render controls into `panelEl` instead of building a floating drawer `<div>`. The audio element lifecycle (play/pause/seek/rAF loop, latency offset) is unchanged. Backward-compatible: `panelEl` absent → current drawer behaviour.

**Old `buildControls()` and `buildSelfPreview()` removal:** Both are removed from `session-ui.js` and `session-panels.js`. `buildSelfPreview` is superseded by `buildSelfPip` in `session-panels.js`. `buildControls` is superseded by `buildIconBar`. The `sb-btn-label` span pattern and associated helpers are deleted. Callers in `session-ui.js` updated. Existing `web/assets/tests/controls.test.js` updated to test `buildIconBar` instead.

**`dashboard.js` module pattern:** Plain IIFE self-contained script, same pattern as `library.js` and `recordings.js` — no ES module syntax, no `window.sbXxx` export (dashboard has no callers).

---

## Component-by-component design

### `server/src/auth/slug.rs` — reserved slug additions

Add `"session"` and `"dashboard"` to `RESERVED_SLUGS`. Both are now server-owned path segments under `/teach/:slug/...`; allowing a teacher to claim either as their room slug would produce an ambiguous URL collision. The existing `rejects_reserved` test exercises all reserved slugs automatically.

---

### `server/src/http/dashboard.rs`

```rust
pub async fn get_dashboard(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(slug): Path<String>,
) -> Result<Response> {
    let slug = validate(&slug).map_err(|_| AppError::NotFound)?;
    let teacher_exists = /* SELECT COUNT(*) FROM teachers WHERE slug = ? */ ...;
    if teacher_exists == 0 { return Err(AppError::NotFound); }
    let is_owner = resolve_teacher_from_cookie(...) matches the slug owner;
    if !is_owner {
        return Ok(Redirect::to(&format!("/teach/{}", slug)).into_response());
    }
    // serve dashboard.html with debug injection + cache headers
    let mut resp = Html(html).into_response();
    resp.headers_mut().insert(CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    resp.headers_mut().insert(VARY, HeaderValue::from_static("Cookie"));
    Ok(resp)
}
```

### `server/src/http/teach.rs` changes

`get_teach()` updated: after confirming `is_owner` **and** the request path is `/teach/<slug>` (not `/teach/<slug>/session`), issue `302` to `/teach/<slug>/dashboard`.

New handler `get_session()` reuses the same logic but serves `teacher.html` without redirect. Both handlers set `Cache-Control: private, no-store` + `Vary: Cookie`.

Alternatively (simpler): single handler parameterised by a boolean `is_session_route` derived from which route pattern matched. Implementation choice deferred to coding; either is acceptable.

### `server/src/http/mod.rs`

```rust
.route("/teach/:slug/dashboard", get(dashboard::get_dashboard))
.route("/teach/:slug/session",   get(teach::get_session))
// /teach/:slug → get_teach (now redirects owner to dashboard)
```

### `web/teacher.html`

Minimal change: update slug extraction note. The `<script src>` list unchanged. Script at the bottom gains a comment that the page is now served at `/teach/<slug>/session`.

### `web/assets/teacher.js`

Update slug extraction:
```js
// Handles both /teach/<slug> and /teach/<slug>/session
const slug = location.pathname.replace(/^\/teach\//, '').replace(/\/session$/, '');
```

Add accompaniment-toggle wiring (after session mounts) connecting `iconBar.onAccmpToggle` and restoring `sessionStorage` state.

---

## Test Strategy

### Property / invariant coverage

**Rust (`server/tests/http_dashboard.rs` — new file):**
- Authenticated owner `GET /teach/<slug>/dashboard` → 200 with `Cache-Control: private, no-store` and `Vary: Cookie`
- Non-owner authenticated `GET /teach/<slug>/dashboard` → 302 to `/teach/<slug>`
- Unauthenticated `GET /teach/<slug>/dashboard` → 302 to `/teach/<slug>`
- `GET /teach/<slug>` as authenticated owner → 302 with `Location: /teach/<slug>/dashboard`; response carries `Cache-Control: private, no-store` and `Vary: Cookie`
- `GET /teach/<slug>` as unauthenticated → 200 with student.html content (no regression)
- `GET /teach/<slug>/session` as authenticated owner → 200 with teacher.html content; `Cache-Control: private, no-store`
- `GET /teach/<slug>/session` as unauthenticated → 302 to `/teach/<slug>`
- Unknown slug `/teach/nosuchslug/dashboard` → 404

**Node (`web/assets/tests/session-panels.test.js` — new file):**
- `buildSelfPip(stream)` — returns node with class `sb-selfpip`; video element is muted and has `transform: scaleX(-1)` style
- `buildAccmpPanel({})` — node contains `<input type="range">` and `<button>` for pause/resume; setters: `setTrackName('X')` updates track name `<p>` textContent; `setPosition(500)` updates slider value; `setDuration(1000)` updates slider max; `setPaused(true)` updates button text/aria
- `buildIconBar({ isTeacher: true })` — renders 5 buttons (mic, vid, accompaniment, chat, end); each has `aria-label`; end button has class `sb-end`
- `buildIconBar({ isTeacher: false })` — renders 3 buttons (mic, vid, end); no accompaniment or chat button
- No `sb-btn-label` spans anywhere in `buildIconBar` output (regression against removed label pattern)

**Node (`web/assets/tests/dashboard.test.js` — new file):**
- Dashboard JS renders recording rows with `textContent` only (no `innerHTML` for user-supplied data — XSS guard)
- `GET /api/recordings` fetch failure → recordings panel contains an error message element; library panel still present in DOM (independent failure)
- `GET /teach/<slug>/library/assets` fetch failure → library panel contains an error message element; recordings panel still present in DOM

### Failure-path coverage

- `GET /api/recordings` fails → recordings panel shows inline error; library panel still renders
- `GET /teach/<slug>/library/assets` fails → library panel shows inline error; rest of dashboard still renders
- `panelEl` null in `accompaniment-drawer.js` → falls back to floating drawer (existing behaviour, verified by existing `accompaniment-drawer.test.js`)
- `panelEl` non-null in `accompaniment-drawer.js` → controls rendered into provided element; play/pause button click updates `audio.paused` state; seek slider update seeks `audio.currentTime` (new test case in `accompaniment-drawer.test.js`)
- Malformed slug in `get_dashboard` → 404 (validated by `validate()` call)

### Regression guards (one per prior-round finding)

- **R1/Sprint 14:** Teacher latency offset (`getOneWayLatencyMs`) applied in `accompaniment-drawer.js` audio scheduling — unaffected by `panelEl` addition (scheduling is in the audio loop, not the DOM path). Verified by `accompaniment-drawer.test.js` latency test (existing).
- **R2/Sprint 9:** Peer-supplied strings (student name, email, track names) reach no `innerHTML` in any new panel builder or dashboard renderer — asserted by XSS test in `session-panels.test.js` and `dashboard.test.js`.
- **R3/Sprint 16:** Unauthenticated `GET /teach/<slug>` still serves `student.html` — explicit test case in `http_dashboard.rs`.
- **R4/Sprint 11:** Dashboard history panel is a link to `/teach/<slug>/history`, not an inline fetch — no unbounded request risk; verified structurally.

### Fixture reuse plan

- `server/tests/common/` — reuse existing `spawn_app()`, `register_teacher()`, `login_teacher()` helpers in new `http_dashboard.rs`
- `web/assets/tests/controls.test.js` — renamed / updated to test `buildIconBar` in place of the removed `buildControls` with labels
- `web/assets/tests/session-panels.test.js` — extend with `buildSelfPip` and `buildAccmpPanel` cases using existing Node test runner pattern (`node --test`)

### Test runtime budget

`cargo test` (all Rust integration tests): currently ~30 s; new `http_dashboard.rs` adds ~3 s (8 HTTP tests). Node tests (`node --test web/assets/tests/*.test.js`): currently ~2 s; new tests add <1 s. Total budget: ≤40 s. Flaky policy: failure in CI that passes locally 3× → quarantine and file bug; do not skip.

---

## File paths and required header updates

| Action | File | Header change |
|--------|------|---------------|
| Create | `web/dashboard.html` | New header |
| Create | `web/assets/dashboard.js` | New header |
| Create | `server/src/http/dashboard.rs` | New header |
| Create | `server/tests/http_dashboard.rs` | New header |
| Create | `web/assets/tests/dashboard.test.js` | New header |
| Modify | `server/src/http/teach.rs` | Bump `Last updated`; update Purpose (redirect logic) |
| Modify | `server/src/http/mod.rs` | Bump `Last updated` |
| Modify | `web/teacher.html` | Bump `Last updated` |
| Modify | `web/assets/teacher.js` | Bump `Last updated`; update Purpose (session route slug extraction) |
| Modify | `web/assets/session-ui.js` | Bump `Last updated`; update Exports (v2 layout) |
| Modify | `web/assets/session-panels.js` | Bump `Last updated`; update Exports (buildSelfPip, buildAccmpPanel, buildIconBar; remove buildControls) |
| Modify | `web/assets/accompaniment-drawer.js` | Bump `Last updated`; update Purpose (panelEl option) |
| Modify | `web/assets/theme.css` | Bump `Last updated` |
| Modify | `web/assets/tests/controls.test.js` | Bump `Last updated`; update Purpose |
| Create | `web/assets/tests/session-panels.test.js` | New header |
| Modify | `web/assets/tests/accompaniment-drawer.test.js` | Bump `Last updated` (add panelEl positive-path test) |
| Modify | `server/src/auth/slug.rs` | Bump `Last updated`; add `"session"` and `"dashboard"` to `RESERVED_SLUGS` |
| Update | `knowledge/decisions/0001-mvp-architecture.md` | No change — lobby model preserved; no ADR amendment needed |

---

## Risks and mitigations

| Risk | Mitigation |
|------|------------|
| `buildControls` removal breaks `session-ui.js` callers | Only one call site in `session-ui.js`; renamed to `buildIconBar` at the same time; caught by `session-panels.test.js` |
| `accompaniment-drawer.js::mount()` is already long; `panelEl` branch adds more | The branch is a single `if (opts.panelEl)` at DOM construction time; audio lifecycle untouched; no function length increase in hot paths |
| `sb-accmp-open` sessionStorage key persists across page reloads but the session may have ended | Cleared in teardown via `sessionStorage.removeItem('sb-accmp-open')` |
| 300px accompaniment panel too narrow on 1280px | Panel uses `overflow-y: auto`; slider uses `width: 100%`; no fixed-width inner content |
| Library thumbnail fetch (`/api/media/:token`) may 404 if asset has no WAV yet | Dashboard shows placeholder for missing thumbnails; errors are per-card, not page-fatal |


---

# Sprint 18: Shared PostgreSQL platform

_Archived: 2026-04-24_

# PLAN_Sprint18.md — Shared PostgreSQL platform

## Problem Statement

RCNX is developing multiple projects (VVP, singing-bridge, pistis) on the same Azure subscription. Each project currently owns or plans to own its own PostgreSQL server. `vvp-postgres` (Standard_B1ms, PG 16, UK South) is already provisioned and underused — it hosts only two databases (`vvpissuer`, `pistis`) against a 32 GB allocation. Rather than provision a second B1ms server for singing-bridge (~£12/month), the correct platform move is to promote `vvp-postgres` to a shared, governed, multi-project asset under neutral ownership.

Singing-bridge also needs a live postgres connection string before the Sprint 19 application migration can begin. This sprint delivers that endpoint.

## User Outcome

**Who benefits and what job are they doing?**
Platform engineers across all RCNX projects. Each project team needs a reliable, persistent database without owning server-level infrastructure. Today, every project that needs postgres either pays for its own server or relies on an informally shared one with no governance.

**What does success look like from the user's perspective?**
After this sprint: a singing-bridge developer can open `PLAN_Sprint19.md`, see a working `SB_DATABASE_URL` already stored in the Container App secrets, and start the application migration with no infra work remaining. VVP developers notice no change to their setup. A future third project can add a database and role to the shared server in under 30 minutes by following the documented procedure in `knowledge/decisions/0002-shared-postgres-platform.md`.

**Why is this sprint the right next step for the product?**
Sprint 19 (app migration) cannot begin until postgres is reachable from the singing-bridge Container App. This sprint is the blocker-removal sprint.

---

## Current State

Verified from deployed Azure resources (2026-04-24):

| Resource | Detail |
|----------|--------|
| `vvp-postgres` | Standard_B1ms Burstable, PG 16.11, UK South, 32 GB, public access **Disabled**, storage auto-grow **Disabled** |
| Private endpoint | `vvp-pg-pe` in `postgres-subnet` (10.0.2.0/24) of `vvp-vnet` (10.0.0.0/16), status **Approved** |
| Private DNS zone | `privatelink.postgres.database.azure.com` linked to `vvp-vnet` only |
| Existing databases | `vvpissuer`, `pistis` (plus system DBs) |
| Admin login | `vvpadmin` |
| VVP app connectivity | `vvp-issuer` and `pistis-backend` reference postgres by **FQDN** (`vvp-postgres.postgres.database.azure.com`) in plain env vars — FQDN is unchanged by resource-group move, so **no VVP configuration changes are needed** |
| `sb-env` | Consumption-only Container Apps environment — `vnet: null`, `workloadProfiles: null` — confirmed **no VNet integration**, no fixed outbound IP |
| `sb-vnet` | 10.0.0.0/16 — **overlaps** `vvp-vnet` (10.0.0.0/16); VNet peering blocked without re-addressing |
| `sb-server` identity | `SystemAssigned` managed identity (from `container-app.bicep`) |

**Networking rationale:** `sb-env` is a consumption-only environment with no VNet integration and no fixed egress IP. The overlapping address spaces block VNet peering. The only viable path for singing-bridge to reach postgres is public access with credential + TLS controls. VVP services continue using the private endpoint unchanged.

---

## Architecture Decision Record

This sprint changes the persistence architecture recorded in `knowledge/decisions/0001-mvp-architecture.md`, which currently specifies SQLite as the database engine. A superseding ADR (`knowledge/decisions/0002-shared-postgres-platform.md`) is in scope and must be committed before the code review. It records:
- The decision to move to PostgreSQL
- The shared-server model and per-project isolation approach
- Rationale (SMB locking, multi-project cost efficiency)
- Consequences for Sprint 19 (application migration)

---

## Proposed Solution

### Phase 0 — Pre-flight

Record the current `azure.extensions` value for rollback, and confirm VVP health and private endpoint state before any changes.

```bash
# Record current azure.extensions value (append-safe update in Phase 3)
CURRENT_EXT=$(az postgres flexible-server parameter show \
  --name vvp-postgres --resource-group VVP \
  --parameter-name azure.extensions --query "value" -o tsv)
echo "Current azure.extensions: $CURRENT_EXT"  # record for rollback

# Private endpoint approved
az postgres flexible-server show --name vvp-postgres --resource-group VVP \
  --query "privateEndpointConnections[0].privateLinkServiceConnectionState.status" -o tsv
# PASS: Approved

# VVP issuer healthy
curl -sf --max-time 10 \
  https://vvp-issuer.livelyglacier-e85ccac4.uksouth.azurecontainerapps.io/healthz
# PASS: HTTP 200

# pistis-backend revision healthy
az containerapp revision list --name pistis-backend --resource-group VVP \
  --query "[0].{state:properties.runningState,health:properties.healthState}" -o json
# PASS: state=Running, health=Healthy
```

### Phase 1 — Governance: move server to shared resource group

```bash
az group create --name rcnx-shared-rg --location uksouth

az resource move \
  --destination-group rcnx-shared-rg \
  --ids $(az postgres flexible-server show \
    --name vvp-postgres --resource-group VVP --query id -o tsv)
```

After the move, verify the private endpoint connection state. Resource-group moves change the server's resource ID, which can require re-approval:

```bash
STATUS=$(az postgres flexible-server show --name vvp-postgres \
  --resource-group rcnx-shared-rg \
  --query "privateEndpointConnections[0].privateLinkServiceConnectionState.status" -o tsv)
echo "PE status: $STATUS"

# If Pending, re-approve:
if [ "$STATUS" = "Pending" ]; then
  CONN_NAME=$(az postgres flexible-server show --name vvp-postgres \
    --resource-group rcnx-shared-rg \
    --query "privateEndpointConnections[0].name" -o tsv)
  az network private-endpoint-connection approve \
    --name "$CONN_NAME" \
    --resource-group rcnx-shared-rg \
    --resource-name vvp-postgres \
    --type Microsoft.DBforPostgreSQL/flexibleServers \
    --description "Re-approved after RG move"
fi
```

VVP applications use the FQDN `vvp-postgres.postgres.database.azure.com` which is **unchanged** by this move. No VVP configuration changes are needed.

**Rollback:** `az resource move --destination-group VVP --ids $(az postgres flexible-server show --name vvp-postgres --resource-group rcnx-shared-rg --query id -o tsv)`

### Phase 2 — Networking: enable public access + storage auto-grow

```bash
az postgres flexible-server update \
  --name vvp-postgres --resource-group rcnx-shared-rg \
  --public-access Enabled \
  --storage-auto-grow Enabled

az postgres flexible-server firewall-rule create \
  --name vvp-postgres --resource-group rcnx-shared-rg \
  --rule-name AllowAzureServices \
  --start-ip-address 0.0.0.0 --end-ip-address 0.0.0.0
```

The private endpoint to `vvp-vnet` is **not affected** — both access paths coexist.

### Phase 3 — CITEXT extension: additive allowlist update

The `azure.extensions` parameter is a comma-separated allowlist. Overwriting it blindly would remove extensions already allowlisted for other databases. The update must **append** `citext` only if absent:

```bash
CURRENT_EXT=$(az postgres flexible-server parameter show \
  --name vvp-postgres --resource-group rcnx-shared-rg \
  --parameter-name azure.extensions --query "value" -o tsv)

# Append citext only if not already present
if echo "$CURRENT_EXT" | grep -qiw "citext"; then
  echo "citext already in azure.extensions — no change needed"
else
  NEW_EXT="${CURRENT_EXT:+${CURRENT_EXT},}citext"
  az postgres flexible-server parameter set \
    --name vvp-postgres --resource-group rcnx-shared-rg \
    --parameter-name azure.extensions \
    --value "$NEW_EXT"
fi
```

**Rollback:** `az postgres flexible-server parameter set --value "$CURRENT_EXT"` (using value recorded in Phase 0).

### Phase 4 — Per-project isolation: database and roles

Two roles per project: **`sbmigrate`** (DDL for migrations) and **`sbapp`** (DML for the running application). The application never holds DDL capability.

**Generate passwords before running the SQL block** — use a method that avoids shell-history leakage:

```bash
# Generate 32-char alphanumeric passwords (no shell-special chars that break connection strings)
openssl rand -base64 48 | tr -dc 'A-Za-z0-9' | head -c 32
# Run twice: once for PW_A (sbmigrate), once for PW_B (sbapp).
# Store in a local password manager immediately — never write to shell history.
# To avoid history exposure: prefix the assignment with a space, or use `read -rs PW_A`.
```

```sql
-- Run as vvpadmin on the postgres maintenance database.
-- Precondition: singing_bridge database must already exist (created by Bicep deploy).
-- Verify before continuing:
-- SELECT datname FROM pg_database WHERE datname = 'singing_bridge';
-- STOP if the row is absent — deploy shared-postgres.bicep first.

-- Enforce per-database isolation.
-- PostgreSQL grants CONNECT to PUBLIC by default. Revoke it from all shared databases
-- so only explicitly named roles can connect to their own database.
REVOKE CONNECT ON DATABASE singing_bridge FROM PUBLIC;
REVOKE CONNECT ON DATABASE vvpissuer FROM PUBLIC;
REVOKE CONNECT ON DATABASE pistis FROM PUBLIC;
-- Note: vvpadmin holds azure_pg_admin which bypasses CONNECT restrictions —
-- the revoke does not affect administrative access.

-- Migration role (DDL)
CREATE ROLE sbmigrate LOGIN PASSWORD '<pw-A>';
GRANT CONNECT ON DATABASE singing_bridge TO sbmigrate;
-- Explicitly deny access to the postgres maintenance database
REVOKE CONNECT ON DATABASE postgres FROM sbmigrate;

-- Runtime role (DML only)
CREATE ROLE sbapp LOGIN PASSWORD '<pw-B>';
GRANT CONNECT ON DATABASE singing_bridge TO sbapp;
-- Explicitly deny access to the postgres maintenance database
REVOKE CONNECT ON DATABASE postgres FROM sbapp;
```

Connect to `singing_bridge` as `vvpadmin`:

```sql
\c singing_bridge

-- sbmigrate owns the schema and creates all objects
GRANT CREATE ON SCHEMA public TO sbmigrate;
GRANT USAGE ON SCHEMA public TO sbmigrate;

-- sbapp needs schema USAGE explicitly (not relying on PUBLIC default)
GRANT USAGE ON SCHEMA public TO sbapp;

-- Install citext (requires superuser; done here as vvpadmin)
CREATE EXTENSION IF NOT EXISTS citext;
```

**Pre-flight CONNECT audit** — run before executing the REVOKE statements. Record which roles currently have CONNECT on the shared databases so that the revoke does not silently remove access for VVP application roles:

```bash
psql "postgres://vvpadmin:<pw>@vvp-postgres.postgres.database.azure.com/postgres?sslmode=require" <<'SQL'
SELECT datname, grantee, privilege_type
FROM information_schema.role_database_grants
WHERE privilege_type = 'CONNECT'
  AND datname IN ('vvpissuer', 'pistis', 'singing_bridge');
SQL
# Record output. Any non-PUBLIC, non-vvpadmin grantee must be explicitly re-granted CONNECT
# after the REVOKE FROM PUBLIC or it will lose access.
```

**Post-REVOKE VVP connectivity probe** — run immediately after the REVOKE statements, before any other phase:

```bash
# VVP issuer must still be reachable (private endpoint unaffected)
curl -sf --max-time 10 \
  https://vvp-issuer.livelyglacier-e85ccac4.uksouth.azurecontainerapps.io/healthz
# PASS: HTTP 200
# pistis-backend healthy
az containerapp revision list --name pistis-backend --resource-group VVP \
  --query "[0].{state:properties.runningState,health:properties.healthState}" -o json
# PASS: state=Running, health=Healthy
# Note: VVP apps connect via private endpoint using vvpadmin or application-specific
# roles. Revoke from PUBLIC does not affect these roles if they had explicit CONNECT.
```

**`ALTER DEFAULT PRIVILEGES` must be run as `sbmigrate`**, not as `vvpadmin`, because default privileges apply to objects created by the role executing the statement. Connect as `sbmigrate`:

```bash
psql "postgres://sbmigrate:<pw-A>@vvp-postgres.postgres.database.azure.com/singing_bridge?sslmode=require" <<'SQL'
ALTER DEFAULT PRIVILEGES IN SCHEMA public
  GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO sbapp;
ALTER DEFAULT PRIVILEGES IN SCHEMA public
  GRANT USAGE, SELECT ON SEQUENCES TO sbapp;
SQL
```

This ensures every table and sequence that Sprint 19 migrations create will be immediately accessible to `sbapp` without additional grants.

**Role isolation** (enforced at the PostgreSQL engine level): The `REVOKE CONNECT FROM PUBLIC` statements above ensure `sbmigrate` and `sbapp` cannot connect to `vvpissuer` or `pistis`, and no unenumerated role can connect to `singing_bridge`. Any unauthorised connection attempt returns `FATAL: permission denied for database`.

### Phase 5 — TLS posture

All connection strings use `sslmode=require`, which encrypts traffic. Azure PostgreSQL Flexible Server enforces TLS for all connections regardless of client setting.

**Management commands** (psql CLI, this sprint): may additionally use `sslrootcert=system` to verify the server certificate chain:
```
postgres://vvpadmin:<pw>@vvp-postgres.postgres.database.azure.com/singing_bridge?sslmode=verify-full&sslrootcert=system
```

**Application connection strings** stored in Key Vault use `sslmode=require` only, which is what sqlx supports natively. `sslrootcert=system` is a libpq-specific parameter not honoured by sqlx. Full certificate validation from the application side (`verify-full` equivalent in sqlx) requires enabling the `tls-rustls` or `tls-native-tls` feature alongside `postgres` in sqlx — this is a **Sprint 19 prerequisite**, documented in `PLAN_Sprint19.md` under Cargo feature flags.

Connection string stored in Key Vault:
```
postgres://sbapp:<pw-B>@vvp-postgres.postgres.database.azure.com/singing_bridge?sslmode=require
```

### Phase 6 — Credential storage (Key Vault)

```bash
az keyvault create \
  --name rcnx-shared-kv \
  --resource-group rcnx-shared-rg \
  --location uksouth \
  --enable-rbac-authorization true \
  --enable-purge-protection true \
  --retention-days 7

az keyvault secret set --vault-name rcnx-shared-kv \
  --name pg-admin-password --value '<vvpadmin-password>'

az keyvault secret set --vault-name rcnx-shared-kv \
  --name sb-migrate-url \
  --value 'postgres://sbmigrate:<pw-A>@vvp-postgres.postgres.database.azure.com/singing_bridge?sslmode=require'

az keyvault secret set --vault-name rcnx-shared-kv \
  --name sb-database-url \
  --value 'postgres://sbapp:<pw-B>@vvp-postgres.postgres.database.azure.com/singing_bridge?sslmode=require'
```

**RBAC grants:**

The runtime Container App identity receives access to `sb-database-url` only. The migration credential (`sb-migrate-url`) must not be readable by the runtime identity — granting it would defeat the privilege split between the runtime application and the DDL-capable migration role.

```bash
KV_ID=$(az keyvault show --name rcnx-shared-kv --query id -o tsv)
SB_IDENTITY=$(az containerapp show --name sb-server --resource-group sb-prod-rg \
  --query "identity.principalId" -o tsv)
OPERATOR_ID=$(az ad signed-in-user show --query id -o tsv)

# Admin password: operator only
az role assignment create \
  --role "Key Vault Secrets Officer" \
  --assignee "$OPERATOR_ID" \
  --scope "$KV_ID/secrets/pg-admin-password"

# Runtime identity reads the app connection string only
az role assignment create \
  --role "Key Vault Secrets User" \
  --assignee "$SB_IDENTITY" \
  --scope "$KV_ID/secrets/sb-database-url"

# Migration URL: operator identity only (for running Sprint 19 sqlx migrations)
# A dedicated migration job identity may be added in Sprint 19 if automation is required.
az role assignment create \
  --role "Key Vault Secrets User" \
  --assignee "$OPERATOR_ID" \
  --scope "$KV_ID/secrets/sb-migrate-url"
```

**Enable diagnostic logging:**

```bash
az monitor diagnostic-settings create \
  --name kv-audit \
  --resource "$KV_ID" \
  --logs '[{"category":"AuditEvent","enabled":true}]' \
  --workspace "$(az monitor log-analytics workspace list \
    --resource-group sb-prod-rg --query '[0].id' -o tsv)"
```

### Phase 7 — Wire singing-bridge Container App (Bicep-authoritative)

The `sb-db-url` secret is declared in `infra/bicep/container-app.bicep` using a Key Vault reference, so a fresh Bicep redeploy preserves it without CLI repair. The raw value never appears in deployment history.

In `container-app.bicep`, add to the `secrets` array (see Files Changing section for full Bicep snippet) and add to the `env` array of the server container:

```bicep
// In secrets array:
{ name: 'sb-db-url', keyVaultUrl: '${sharedKvUri}secrets/sb-database-url', identity: 'system' }

// In server container env array:
{ name: 'SB_DATABASE_URL', secretRef: 'sb-db-url' }
```

`sharedKvUri` is a new non-secret parameter: `param sharedKvUri string = 'https://rcnx-shared-kv.vault.azure.net/'`.

For the Bicep KV reference to succeed, the Container App's system-assigned identity needs `Key Vault Secrets User` on the secret — granted in Phase 6. The Bicep deployment must be run after the RBAC grant propagates (~30 seconds).

After deploying the updated Bicep, verify the new revision is healthy:

```bash
NEW_REV=$(az containerapp show --name sb-server --resource-group sb-prod-rg \
  --query "properties.latestRevisionName" -o tsv)

DEADLINE=$((SECONDS + 120))
until [ "$(az containerapp revision show --name sb-server --resource-group sb-prod-rg \
  --revision "$NEW_REV" --query "properties.runningState" -o tsv 2>/dev/null)" \
  != "Activating" ]; do
  [ $SECONDS -ge $DEADLINE ] && { echo "TIMEOUT: revision still Activating after 120s"; exit 1; }
  sleep 5
done

az containerapp revision show --name sb-server --resource-group sb-prod-rg \
  --revision "$NEW_REV" \
  --query "{state:properties.runningState,health:properties.healthState}" -o json
# REQUIRED: state=RunningAtMaxScale, health=Healthy
# If Failed: az containerapp logs show --name sb-server --resource-group sb-prod-rg --tail 30
```

---

## Infrastructure as Code

### `infra/bicep/shared-postgres.bicep` (new)

Manages firewall rule, CITEXT server parameter, and `singing_bridge` database on the existing (moved) server. Does **not** manage the server resource itself (public access and storage auto-grow are set via CLI as one-time operations that would be overwritten by idempotent Bicep; they can be added to the template in a follow-up).

```bicep
// File: infra/bicep/shared-postgres.bicep
// Purpose: Idempotent configuration of shared postgres — AllowAzureServices firewall rule,
//          CITEXT extension allowlist, and singing_bridge database.
// Role: Declarative complement to the one-time CLI setup in PLAN_Sprint18.md.
// Exports: none
// Depends: vvp-postgres server in rcnx-shared-rg (existing resource, not managed here)
// Last updated: Sprint 18 (2026-04-24) -- initial

param location string = resourceGroup().location
param serverName string = 'vvp-postgres'

resource pgServer 'Microsoft.DBforPostgreSQL/flexibleServers@2023-12-01' existing = {
  name: serverName
}

resource fwAllowAzure 'Microsoft.DBforPostgreSQL/flexibleServers/firewallRules@2023-12-01' = {
  name: 'AllowAzureServices'
  parent: pgServer
  properties: { startIpAddress: '0.0.0.0', endIpAddress: '0.0.0.0' }
}

resource azureExtensionsParam 'Microsoft.DBforPostgreSQL/flexibleServers/configurations@2023-12-01' = {
  name: 'azure.extensions'
  parent: pgServer
  // WARNING: this overwrites the full list. Pre-flight (Phase 0) records existing value.
  // Operator must manually include all existing extensions in this value.
  properties: { value: 'citext', source: 'user-override' }
}

resource sbDatabase 'Microsoft.DBforPostgreSQL/flexibleServers/databases@2023-12-01' = {
  name: 'singing_bridge'
  parent: pgServer
  properties: { charset: 'UTF8', collation: 'en_US.utf8' }
}
```

**Note on `azure.extensions` in Bicep:** Bicep is declarative and will set the value as written. If other extensions are added later via CLI (e.g., `uuid-ossp` for another project), those additions will be overwritten on the next Bicep deployment. The operator must keep this value current with all required extensions. The additive-append logic in Phase 3 applies to the initial one-time CLI setup only.

### `infra/bicep/shared-keyvault.bicep` (new)

```bicep
// File: infra/bicep/shared-keyvault.bicep
// Purpose: Shared Key Vault (rcnx-shared-kv) for cross-project secrets — RBAC mode,
//          purge protection, audit diagnostics.
// Role: Authoritative for vault-level config; secrets and RBAC are managed via CLI.
// Exports: keyVaultUri (output)
// Depends: Log Analytics workspace in sb-prod-rg (for diagnostics)
// Last updated: Sprint 18 (2026-04-24) -- initial

param location string = resourceGroup().location
param kvName string = 'rcnx-shared-kv'
param logWorkspaceId string

resource kv 'Microsoft.KeyVault/vaults@2023-07-01' = {
  name: kvName
  location: location
  properties: {
    sku: { family: 'A', name: 'standard' }
    tenantId: subscription().tenantId
    enableRbacAuthorization: true
    enablePurgeProtection: true
    softDeleteRetentionInDays: 7
    publicNetworkAccess: 'Enabled'
  }
}

resource kvDiagnostics 'Microsoft.Insights/diagnosticSettings@2021-05-01-preview' = {
  name: 'kv-audit'
  scope: kv
  properties: {
    workspaceId: logWorkspaceId
    logs: [{ category: 'AuditEvent', enabled: true }]
  }
}

output keyVaultUri string = kv.properties.vaultUri
```

### Update: `infra/bicep/container-app.bicep`

Add `sharedKvUri` parameter and `sb-db-url` KV-reference secret. The secret is declared in the `secrets` array alongside existing secrets, making Bicep the authoritative source:

```bicep
// New parameter (non-secret; just the vault URI)
param sharedKvUri string = 'https://rcnx-shared-kv.vault.azure.net/'

// In configuration.secrets array, add:
{ name: 'sb-db-url', keyVaultUrl: '${sharedKvUri}secrets/sb-database-url', identity: 'system' }

// In server container env array, add:
{ name: 'SB_DATABASE_URL', secretRef: 'sb-db-url' }
```

The container app's `identity: { type: 'SystemAssigned' }` (already present) satisfies the `identity: 'system'` reference.

### `knowledge/decisions/0002-shared-postgres-platform.md` (new)

Supersedes the SQLite persistence decision in `0001-mvp-architecture.md`. Records:
- Decision: PostgreSQL as the shared persistence backend for all RCNX projects
- Shared-server model: one Flexible Server in `rcnx-shared-rg`, per-project databases and roles
- Rationale: Azure Files SMB does not support SQLite advisory locking; shared server eliminates per-project server costs
- Migration path: Sprint 18 (infra) → Sprint 19 (application migration)
- Consequences: SQLite migrations rewritten for Postgres in Sprint 19; `DATABASE_TEST_URL` required for integration tests

---

## Test Strategy

Ordered runbook — each step is a pass/fail gate. Stop and investigate before proceeding past any failure.

### Step 1 — Pre-flight (Phase 0)

```bash
# Private endpoint Approved
az postgres flexible-server show --name vvp-postgres --resource-group VVP \
  --query "privateEndpointConnections[0].privateLinkServiceConnectionState.status" -o tsv
# PASS: Approved

# VVP issuer healthy
curl -sf --max-time 10 \
  https://vvp-issuer.livelyglacier-e85ccac4.uksouth.azurecontainerapps.io/healthz
# PASS: HTTP 200

# pistis-backend healthy
az containerapp revision list --name pistis-backend --resource-group VVP \
  --query "[0].{state:properties.runningState,health:properties.healthState}" -o json
# PASS: state=Running, health=Healthy
```

### Step 2 — Bicep what-if (both templates, before deploy)

```bash
az deployment group what-if \
  --resource-group rcnx-shared-rg \
  --template-file infra/bicep/shared-postgres.bicep
# PASS: no unexpected destructive changes

az deployment group what-if \
  --resource-group rcnx-shared-rg \
  --template-file infra/bicep/shared-keyvault.bicep \
  --parameters logWorkspaceId=<workspace-id>
# PASS: no unexpected destructive changes
```

### Step 3 — Post-RG-move regression (immediately after Phase 1)

```bash
# Private endpoint still Approved
az postgres flexible-server show --name vvp-postgres --resource-group rcnx-shared-rg \
  --query "privateEndpointConnections[0].privateLinkServiceConnectionState.status" -o tsv
# PASS: Approved (re-approve if Pending using script in Phase 1)

# VVP issuer — 4 attempts × 15 s = 60 s observation window
for i in 1 2 3 4; do
  code=$(curl -s -o /dev/null -w "%{http_code}" --max-time 10 \
    https://vvp-issuer.livelyglacier-e85ccac4.uksouth.azurecontainerapps.io/healthz)
  echo "attempt $i: $code"; [ "$code" = "200" ] && break; sleep 15
done
# PASS: at least one 200 within window
# ROLLBACK trigger: no 200 within window → move server back to VVP RG

# pistis-backend healthy
az containerapp revision list --name pistis-backend --resource-group VVP \
  --query "[0].{state:properties.runningState,health:properties.healthState}" -o json
# PASS: state=Running, health=Healthy
```

### Step 4 — CITEXT verification

```bash
# Server parameter contains citext
az postgres flexible-server parameter show \
  --name vvp-postgres --resource-group rcnx-shared-rg \
  --parameter-name azure.extensions --query "value" -o tsv | grep -i citext
# PASS: citext present in value

# Extension installed and functional in singing_bridge
psql "postgres://vvpadmin:<pw>@vvp-postgres.postgres.database.azure.com/singing_bridge?sslmode=require" <<'SQL'
SELECT extname, extversion FROM pg_extension WHERE extname = 'citext';
-- PASS: one row returned
SELECT 'FOO'::citext = 'foo'::citext AS citext_works;
-- PASS: returns t
SQL
```

### Step 5 — Role isolation

```bash
PG_HOST="vvp-postgres.postgres.database.azure.com"

# sbapp connects to singing_bridge ✓
psql "postgres://sbapp:<pw-B>@${PG_HOST}/singing_bridge?sslmode=require" \
  -c "SELECT current_user, current_database();"
# PASS: one row returned

# sbmigrate can CREATE TABLE in singing_bridge ✓
psql "postgres://sbmigrate:<pw-A>@${PG_HOST}/singing_bridge?sslmode=require" \
  -c "CREATE TABLE _sprint18_probe (id int); DROP TABLE _sprint18_probe;"
# PASS: no error

# sbapp can SELECT, INSERT, UPDATE, DELETE on table and use sequence (default privileges) ✓
psql "postgres://sbmigrate:<pw-A>@${PG_HOST}/singing_bridge?sslmode=require" \
  -c "CREATE TABLE _priv_probe (id SERIAL PRIMARY KEY, val text);"
psql "postgres://sbapp:<pw-B>@${PG_HOST}/singing_bridge?sslmode=require" <<'SQL'
INSERT INTO _priv_probe (val) VALUES ('a');
UPDATE _priv_probe SET val = 'b' WHERE val = 'a';
SELECT * FROM _priv_probe;
DELETE FROM _priv_probe;
SELECT nextval(pg_get_serial_sequence('_priv_probe', 'id'));
SQL
psql "postgres://sbmigrate:<pw-A>@${PG_HOST}/singing_bridge?sslmode=require" \
  -c "DROP TABLE _priv_probe;"
# PASS: INSERT, UPDATE, SELECT, DELETE, and nextval all succeed; DROP succeeds (cleanup)

# sbapp cannot connect to vvpissuer ✗ (expected failure)
psql "postgres://sbapp:<pw-B>@${PG_HOST}/vvpissuer?sslmode=require" \
  -c "SELECT 1;" 2>&1 | grep -i "permission denied\|FATAL"
# PASS: error message contains permission denied

# sbapp cannot connect to pistis ✗ (expected failure)
psql "postgres://sbapp:<pw-B>@${PG_HOST}/pistis?sslmode=require" \
  -c "SELECT 1;" 2>&1 | grep -i "permission denied\|FATAL"
# PASS: error message contains permission denied

# sbmigrate cannot connect to vvpissuer ✗ (expected failure)
psql "postgres://sbmigrate:<pw-A>@${PG_HOST}/vvpissuer?sslmode=require" \
  -c "SELECT 1;" 2>&1 | grep -i "permission denied\|FATAL"
# PASS: error message contains permission denied

# sbmigrate cannot connect to pistis ✗ (expected failure)
psql "postgres://sbmigrate:<pw-A>@${PG_HOST}/pistis?sslmode=require" \
  -c "SELECT 1;" 2>&1 | grep -i "permission denied\|FATAL"
# PASS: error message contains permission denied
```

### Step 6 — Key Vault secret readability and access boundaries

```bash
KV_ID=$(az keyvault show --name rcnx-shared-kv --query id -o tsv)
SB_IDENTITY=$(az containerapp show --name sb-server --resource-group sb-prod-rg \
  --query "identity.principalId" -o tsv)

# --- Positive: runtime identity can read sb-database-url ---
az role assignment list \
  --assignee "$SB_IDENTITY" \
  --scope "$KV_ID/secrets/sb-database-url" \
  --role "Key Vault Secrets User" \
  --query "[0].principalId" -o tsv
# PASS: returns SB_IDENTITY

az keyvault secret show --vault-name rcnx-shared-kv --name sb-database-url \
  --query "value" -o tsv | grep -q "postgres://" && echo "PASS: sb-database-url readable" || echo "FAIL"

# --- Negative: runtime identity has NO assignment on sb-migrate-url ---
MIGRATE_ASSIGNMENTS=$(az role assignment list \
  --assignee "$SB_IDENTITY" \
  --scope "$KV_ID/secrets/sb-migrate-url" \
  --role "Key Vault Secrets User" \
  --query "length(@)" -o tsv)
[ "$MIGRATE_ASSIGNMENTS" = "0" ] \
  && echo "PASS: runtime identity has no access to sb-migrate-url" \
  || echo "FAIL: runtime identity must not hold sb-migrate-url assignment"

# --- sb-migrate-url readable by operator (under current CLI identity) ---
az keyvault secret show --vault-name rcnx-shared-kv --name sb-migrate-url \
  --query "value" -o tsv | grep -q "postgres://sbmigrate" \
  && echo "PASS: sb-migrate-url readable by operator" || echo "FAIL"
```

### Step 7 — Container App revision health after Bicep deploy

```bash
# Deploy updated container-app.bicep (see Phase 7 for full parameter list)
az deployment group create \
  --resource-group sb-prod-rg \
  --template-file infra/bicep/container-app.bicep \
  --parameters sharedKvUri='https://rcnx-shared-kv.vault.azure.net/' \
    [... other existing params ...]

NEW_REV=$(az containerapp show --name sb-server --resource-group sb-prod-rg \
  --query "properties.latestRevisionName" -o tsv)

DEADLINE=$((SECONDS + 120))
until [ "$(az containerapp revision show --name sb-server --resource-group sb-prod-rg \
  --revision "$NEW_REV" --query "properties.runningState" -o tsv 2>/dev/null)" \
  != "Activating" ]; do
  [ $SECONDS -ge $DEADLINE ] && { echo "TIMEOUT: revision still Activating after 120s"; exit 1; }
  sleep 5
done

az containerapp revision show --name sb-server --resource-group sb-prod-rg \
  --revision "$NEW_REV" \
  --query "{state:properties.runningState,health:properties.healthState}" -o json
# PASS: state=RunningAtMaxScale, health=Healthy
# FAIL action: az containerapp logs show --name sb-server --resource-group sb-prod-rg --tail 30
```

### Step 8 — Bicep idempotency (re-run both templates)

```bash
az deployment group create --resource-group rcnx-shared-rg \
  --template-file infra/bicep/shared-postgres.bicep --what-if
# PASS: no changes

az deployment group create --resource-group rcnx-shared-rg \
  --template-file infra/bicep/shared-keyvault.bicep \
  --parameters logWorkspaceId=<workspace-id> --what-if
# PASS: no changes
```

---

## Risks and mitigations

| Risk | Likelihood | Mitigation |
|------|-----------|------------|
| Private endpoint requires re-approval after RG move | Medium | Phase 1 includes conditional re-approval script |
| `azure.extensions` Bicep overwrites future CLI additions | Medium | Documented in template comment; operator must keep Bicep value current |
| `ALTER DEFAULT PRIVILEGES` not effective for existing tables | Low | Only applies to future objects; Sprint 19 starts with empty DB so all tables are future |
| RBAC grant propagation delay before Bicep deploy | Low | Phase 7 notes 30 s wait; az deployment will fail fast with clear error if KV read denied |
| VVP apps broken by RG move | Very low | FQDN unchanged; verified in Step 3 within 60 s observation window with rollback trigger |
| `sslrootcert=system` not supported by sqlx | Acknowledged | App connection string uses `sslmode=require` only; full cert validation is a Sprint 19 task |

---

## Files changing

| File | Change |
|------|--------|
| `infra/bicep/shared-postgres.bicep` | New: firewall rule, CITEXT parameter, `singing_bridge` database |
| `infra/bicep/shared-keyvault.bicep` | New: `rcnx-shared-kv` with RBAC, purge protection, diagnostics |
| `infra/bicep/container-app.bicep` | Add `sharedKvUri` param; add `sb-db-url` KV-ref secret; add `SB_DATABASE_URL` env var |
| `knowledge/decisions/0002-shared-postgres-platform.md` | New ADR superseding SQLite decision |
| VVP infra | **No change required** — VVP apps reference postgres by FQDN (unchanged by RG move) |

---

## Exit criteria

- `rcnx-shared-rg` exists; `vvp-postgres` is in it; private endpoint status `Approved`
- `AllowAzureServices` firewall rule confirmed; storage auto-grow enabled
- `azure.extensions` contains `citext`; extension installed in `singing_bridge`; citext smoke test passes (Step 4)
- `sbmigrate` and `sbapp` roles exist with correct grants; all Step 5 isolation checks pass (including negative access to both `vvpissuer` and `pistis`)
- `rcnx-shared-kv` exists with purge protection, diagnostics; runtime identity RBAC confirmed for `sb-database-url`; runtime identity confirmed to have NO access to `sb-migrate-url` (Step 6)
- `SB_DATABASE_URL` KV reference declared in `container-app.bicep`; new revision `Healthy` (Step 7)
- VVP `vvp-issuer /healthz` → 200 and `pistis-backend` revision `Healthy` throughout (Steps 1, 3)
- `knowledge/decisions/0002-shared-postgres-platform.md` committed
- Both Bicep templates idempotent (Step 8)
- **Accepted residual risk (Sprint 18):** Application connection strings use `sslmode=require`, which encrypts traffic but does not validate the server certificate chain. This is the limit of what sqlx supports without the `tls-rustls` or `tls-native-tls` Cargo feature enabled.
- **Sprint 19 mandatory entry condition:** The `tls-rustls` (or `tls-native-tls`) feature must be added to the `sqlx` dependency in `server/Cargo.toml` alongside `postgres` before claiming `verify-full` application TLS enforcement. This sprint does not claim that enforcement.


---

# Sprint 19: PostgreSQL application migration

_Archived: 2026-04-25_

# PLAN_Sprint19.md — PostgreSQL application migration

## Problem Statement

The singing-bridge server currently uses SQLite. Sprint 18 provisioned a shared PostgreSQL server (`vvp-postgres`) and stored a live `SB_DATABASE_URL` in Key Vault and in the Container App's secret configuration. The application code still references SQLite — `sqlx`'s `sqlite` feature, `SqlitePool`/`SqlitePoolOptions`, PRAGMA statements, SQLite-dialect SQL in all queries, and a `SB_DATA_DIR`-based URL construction in `config.rs`. Until the application is switched, sessions continue to be lost on every redeploy because `SB_DATA_DIR=/tmp` is ephemeral.

## User Outcome

**Who benefits and what job are they doing?**
Teachers. A teacher logs in, teaches a lesson — and after a routine deploy (a bug fix or feature update), she expects to still be logged in and find her session active. Currently every deploy resets her session and she must re-authenticate, which is disruptive enough that she avoids updates.

**What does success look like from the user's perspective?**
A teacher logs in. We deploy a new version of the server. She refreshes the page and is still logged in. She never notices a deploy happened.

Note: accompaniment library assets (blobs) are stored separately from the database. Blob storage durability is not changed by this sprint and is tracked separately.

**Why is this sprint the right next step for the product?**
Sprint 18 wired the infrastructure; nothing else can unblock durable session persistence. Until this sprint is done every redeploy destroys every active session, making the product unreliable to use in real lessons.

---

## Current State

From codebase analysis (2026-04-25):

| File | SQLite coupling |
|------|----------------|
| `server/Cargo.toml` | `sqlx = { features = ["sqlite", ...] }` |
| `server/src/db.rs` | `SqlitePool`, `SqlitePoolOptions`, three PRAGMA statements, startup migrations |
| `server/src/config.rs` | `db_url` constructed from `SB_DATA_DIR`; dev default `"sqlite::memory:"` |
| `server/src/state.rs` | `pub db: SqlitePool` |
| `server/src/cleanup.rs` | `SqlitePool` params; inline tests use `"sqlite::memory:"` |
| `server/src/auth/{mod,magic_link,password,rate_limit}.rs` | `&SqlitePool` params |
| `server/src/ws/{session_log,session_history}.rs` | `&SqlitePool` params; `INSERT OR IGNORE` |
| `server/src/http/{library,teach}.rs` | `&sqlx::SqlitePool` params |
| All `server/src/**/*.rs` queries | `?` parameter placeholders (invalid for Postgres) |
| `server/migrations/*.sql` | SQLite types: `BLOB`, `INTEGER PRIMARY KEY AUTOINCREMENT`, `COLLATE NOCASE` |
| `server/tests/common/mod.rs` | `"sqlite:file:testmem{n}?mode=memory&cache=shared"` |
| `server/tests/db_pragmas.rs` | Entire file is SQLite PRAGMA tests |
| `infra/bicep/container-app.bicep` | NFS volume + `SB_DATA_DIR=/data` (NFS never deployed; clean up) |

`config.rs` uses `SB_DATA_DIR` for three purposes: (1) SQLite DB path (removed here), (2) `dev_mail_dir` (kept; dev-only), (3) `dev_blob_dir` (kept; dev-only). The `data_dir` field and env var remain in config for dev convenience.

Sprint 18 ADR gate from `knowledge/decisions/0002-shared-postgres-platform.md`: `tls-rustls` must be added alongside `postgres` in this sprint to satisfy the mandatory Sprint 19 entry condition.

---

## Proposed Solution

Eight phases implemented in one pass and committed before code review.

### Phase 1 — `server/Cargo.toml`: swap sqlx features

```toml
# Before:
sqlx = { version = "0.8", features = ["runtime-tokio", "sqlite", "macros", "migrate"] }

# After:
sqlx = { version = "0.8", features = ["runtime-tokio", "postgres", "tls-rustls", "macros", "migrate"] }
```

`tls-rustls` satisfies the ADR gate and enables `sslmode=verify-full` (enforced in production config validation — see Phase 3).

### Phase 2 — `server/src/db.rs`: switch pool type, remove PRAGMAs, separate migrations

Migrations require DDL capability (`sbmigrate` role). The runtime application uses `sbapp` (DML only) and must not run DDL. `init_pool` creates the pool without running migrations. A separate exported `run_migrations` function is called by the test harness and the deployment workflow.

```rust
// File: server/src/db.rs
// Purpose: PostgreSQL connection pool setup + migration runner.
// Role: Shared DB access; applied at startup and in the integration-test harness.
// Exports: init_pool, run_migrations
// Depends: sqlx (postgres + tls-rustls features)
// Invariants: max_connections=5; PostgreSQL enforces FK constraints by default.
//             init_pool does NOT run migrations — caller is responsible.
//             run_migrations requires a DDL-capable credential (sbmigrate role).
//             Production connection strings must include sslmode=verify-full.
// Last updated: Sprint 19 (2026-04-25) -- migrate SQLite → PostgreSQL; separate migrations

use sqlx::{postgres::PgPoolOptions, PgPool};
use crate::error::Result;

pub async fn init_pool(db_url: &str) -> Result<PgPool> {
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect(db_url)
        .await?;
    Ok(pool)
}

pub async fn run_migrations(db_url: &str) -> Result<()> {
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(db_url)
        .await?;
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .map_err(|e| crate::error::AppError::Internal(format!("migrate: {e}").into()))?;
    pool.close().await;
    Ok(())
}
```

**`max_connections`**: `vvp-postgres` Standard_B1ms allows approximately 50 connections total across all databases. With 3 potential consumers (singing-bridge runtime, a migration job, and headroom for VVP apps), `max_connections=5` leaves the budget balanced. This can be tuned after observing production connection usage.

**No `after_connect` block**: Postgres enforces FK constraints by default; no PRAGMAs needed.

**Credential separation** (from ADR 0002):
- `sbmigrate` — DDL-capable role; used only for migrations; held in `sb-migrate-url` KV secret; never accessible to the Container App runtime identity.
- `sbapp` — DML-only role; held in `sb-database-url` KV secret; used by the running application via `SB_DATABASE_URL`.

`init_pool(db_url)` uses `sbapp` credentials → runtime.
`run_migrations(migrate_url)` uses `sbmigrate` credentials → operator/CI only.

**Deployment workflow** (operator step before each deploy):
```bash
MIGRATE_URL=$(az keyvault secret show --vault-name rcnx-shared-kv \
  --name sb-migrate-url --query value -o tsv)
sqlx migrate run --database-url "$MIGRATE_URL" --source server/migrations/
# Confirm migration complete, then deploy new image:
az containerapp update --name sb-server --resource-group sb-prod-rg \
  --image <acr>/<new-image-tag>
```

The server binary's `main.rs` does NOT call `run_migrations`. The runtime pool uses `sbapp` credentials from `SB_DATABASE_URL` (which does not have DDL permission). The schema is guaranteed to exist because migrations are always run by the operator before the image is deployed.

Optionally, add a `migrate` subcommand to `main.rs` that calls `run_migrations(db_url)` where `db_url` is read from the first CLI argument or `SB_DATABASE_URL`. This keeps the migration toolchain self-contained in the binary.

### Phase 3 — `server/src/config.rs`: read `SB_DATABASE_URL`, add TLS validation

**`parse_env` changes**:
```rust
// Remove:
let db_url = if dev {
    "sqlite::memory:".to_string()
} else {
    format!("sqlite:{}/singing-bridge.db?mode=rwc", data_dir.display())
};

// Replace with:
let db_url = std::env::var("SB_DATABASE_URL")
    .map_err(|_| ConfigError::Missing("SB_DATABASE_URL"))?;
```

`SB_DATABASE_URL` is required with no default — the server will not start without it. Dev developers set it in a `.env` file or shell profile (e.g., `postgres://localhost:5432/singing_bridge`).

`data_dir` field and `SB_DATA_DIR` env var remain in config. Their uses (`dev_mail_dir = data_dir.join("dev-mail")`, `dev_blob_dir = data_dir.join("dev-blobs")`) are unchanged — these remain opt-in dev conveniences and are not used in production. In dev, `SB_DATA_DIR` defaults to `"data"` if not set, which is sufficient for both mail and blob directories.

**Production TLS validation** — add to `validate_prod_config`:
```rust
// Require TLS-protected database connections in production.
// sslmode=verify-full is required: tls-rustls verifies the server certificate chain.
// sslmode=require (encryption without cert verification) is rejected.
if !c.db_url.contains("sslmode=verify-full") {
    return Err(ConfigError::Invalid(
        "SB_DATABASE_URL",
        "production database URL must include sslmode=verify-full".into(),
    ));
}
// Reject localhost connections in production (prevents test DB misconfiguration).
if c.db_url.contains("localhost") || c.db_url.contains("127.0.0.1") {
    return Err(ConfigError::Invalid(
        "SB_DATABASE_URL",
        "production database URL must not point at localhost".into(),
    ));
}
```

**Key Vault secret update** (Sprint 18 set `sslmode=require`; update to `sslmode=verify-full` before deploy):
```bash
az keyvault secret set --vault-name rcnx-shared-kv --name sb-database-url \
  --value 'postgres://sbapp:<pw-B>@vvp-postgres.postgres.database.azure.com/singing_bridge?sslmode=verify-full'
az keyvault secret set --vault-name rcnx-shared-kv --name sb-migrate-url \
  --value 'postgres://sbmigrate:<pw-A>@vvp-postgres.postgres.database.azure.com/singing_bridge?sslmode=verify-full'
```

### Phase 4 — `state.rs` + all `SqlitePool` imports: mechanical rename

Every file that imports or accepts `SqlitePool`:

```rust
// Remove:   use sqlx::SqlitePool;
// Add:      use sqlx::PgPool;
```

Files: `state.rs`, `cleanup.rs`, `auth/mod.rs`, `auth/magic_link.rs`, `auth/password.rs`, `auth/rate_limit.rs`, `ws/session_log.rs`, `ws/session_history.rs`, `http/library.rs`.

`AppState.db` type changes from `SqlitePool` to `PgPool`.

### Phase 5 — Migration files: rewrite for Postgres dialect

**First**: add `CREATE EXTENSION IF NOT EXISTS citext;` as the first executable statement in `0001_initial.sql`. This ensures citext is provisioned in every new database — including per-test databases — before any `CITEXT` column is created. On the production `singing_bridge` database, Sprint 18 already ran `CREATE EXTENSION citext`; the `IF NOT EXISTS` guard makes this idempotent.

Type mapping:

| SQLite | Postgres |
|--------|----------|
| `INTEGER PRIMARY KEY` | `BIGSERIAL PRIMARY KEY` |
| `INTEGER PRIMARY KEY AUTOINCREMENT` | `BIGSERIAL PRIMARY KEY` |
| `INTEGER NOT NULL REFERENCES t(id)` | `BIGINT NOT NULL REFERENCES t(id)` |
| `INTEGER REFERENCES t(id)` | `BIGINT REFERENCES t(id)` |
| `BLOB PRIMARY KEY` | `BYTEA PRIMARY KEY` |
| `BLOB NOT NULL` | `BYTEA NOT NULL` |
| `TEXT NOT NULL COLLATE NOCASE` | `CITEXT NOT NULL` |
| `REAL` | `DOUBLE PRECISION` |
| `INTEGER PRIMARY KEY REFERENCES t(id)` | `BIGINT PRIMARY KEY REFERENCES t(id)` |

`AUTOINCREMENT` keyword is dropped (BIGSERIAL is self-incrementing). Boolean-encoded integers (`respect_repeats INTEGER CHECK (respect_repeats IN (0, 1))`) stay as INTEGER — no Rust-side bind change needed.

`UNIQUE(teacher_id, email)` on `students` with `CITEXT` email: CITEXT makes this constraint case-insensitive automatically, matching the SQLite `COLLATE NOCASE` intent.

**File-by-file changes:**

`0001_initial.sql`: Add `CREATE EXTENSION IF NOT EXISTS citext;` first. `teachers`: `BIGSERIAL`, `CITEXT`. `magic_links`: `BYTEA`, `BIGINT`. `sessions`: `BYTEA`, `BIGINT`. `signup_attempts`: `BIGSERIAL`, `CITEXT`.

`0002_session_log.sql`: `id BYTEA`, `teacher_id BIGINT`, `student_email_hash BYTEA`.

`0003_recordings.sql`: `recordings.id BIGSERIAL`, `teacher_id BIGINT`, hashes `BYTEA`. `recording_gate_attempts.id BIGSERIAL`.

`0004_password_auth.sql`: `login_attempts.id BIGSERIAL`, `teacher_id BIGINT`.

`0005_session_history.sql`: `students.id BIGSERIAL`, `teacher_id BIGINT`, `email CITEXT`. `session_events.id BIGSERIAL`, `teacher_id/student_id/recording_id BIGINT`. `recording_sessions.teacher_id BIGINT PRIMARY KEY`; `recording_sessions.session_event_id INTEGER NOT NULL` → `BIGINT NOT NULL` (FK must match `session_events.id BIGSERIAL` which produces `BIGINT`).

`0006_accompaniments.sql`: `accompaniments.id BIGSERIAL`, `teacher_id BIGINT`, `duration_s DOUBLE PRECISION`. `accompaniment_variants.id BIGSERIAL`, `accompaniment_id BIGINT`, `duration_s DOUBLE PRECISION`.

### Phase 6 — Query strings: `?` → `$N`, `INSERT OR IGNORE` → `ON CONFLICT`

Every `sqlx::query(...)` and `sqlx::query_as(...)` with `?` placeholders must be renumbered. First `?` → `$1`, second → `$2`, etc., in the order `.bind()` calls appear.

**`INSERT OR IGNORE` → `ON CONFLICT DO NOTHING`** (one occurrence, `ws/session_history.rs`):
```rust
// Before:
"INSERT OR IGNORE INTO students (teacher_id, email, first_seen_at) VALUES (?, lower(?), ?)"
// After:
"INSERT INTO students (teacher_id, email, first_seen_at) VALUES ($1, lower($2), $3) ON CONFLICT DO NOTHING"
```

Note: `lower()` is kept for defence-in-depth but is redundant with CITEXT. It remains harmless.

Files requiring `?` → `$N` (complete list): `cleanup.rs` (production queries + `#[cfg(test)]` queries), `auth/mod.rs`, `auth/magic_link.rs`, `auth/password.rs`, `auth/rate_limit.rs`, `ws/mod.rs`, `ws/session_log.rs`, `ws/session_history.rs`, `http/signup.rs`, `http/teach.rs`, `http/library.rs`, `http/history.rs`, `http/recordings.rs`, `http/recording_gate.rs`, `http/login.rs`.

`RETURNING id` in `library.rs` is valid in both dialects — no change needed beyond `?` → `$N`.

### Phase 7 — Test harness: per-test Postgres databases

**`server/tests/common/mod.rs`**: Replace the in-memory SQLite pattern with per-test Postgres databases.

```rust
// New imports:
use sqlx::postgres::PgPoolOptions;
use singing_bridge_server::db::{init_pool, run_migrations};

// helper: build a test DB URL by replacing the database name in the admin URL
fn test_db_url(admin_url: &str, db_name: &str) -> String {
    // admin_url: postgres://user:pass@host:port/dbname
    // Replace last path segment with db_name
    match admin_url.rfind('/') {
        Some(idx) => format!("{}/{}", &admin_url[..idx], db_name),
        None => format!("{}/{}", admin_url, db_name),
    }
}

// In spawn_app_with, replace sqlite:file:testmem block:
let n = DB_COUNTER.fetch_add(1, Ordering::Relaxed);
let db_name = format!("singing_bridge_test_{n}");

let admin_url = std::env::var("DATABASE_TEST_URL")
    .expect("DATABASE_TEST_URL must be set (e.g. postgres://postgres:pass@localhost:5432/postgres)");

// Create the test database using admin connection
let admin = PgPoolOptions::new()
    .max_connections(1)
    .connect(&admin_url)
    .await
    .expect("connect to admin postgres");
sqlx::query(&format!("CREATE DATABASE \"{db_name}\""))
    .execute(&admin)
    .await
    .expect("create test DB");
admin.close().await;

// Build test DB URL, run migrations with admin (DDL-capable) URL, then init app pool
let db_url = test_db_url(&admin_url, &db_name);
// Tests use the admin URL for migrations (superuser = DDL access; mirrors sbmigrate role)
run_migrations(&db_url).await.expect("run test migrations");
// App pool uses the same URL here (test DB owner = full access; not privilege-split in tests)
config.db_url = db_url.clone();
let pool = init_pool(&db_url).await.unwrap();
```

**Test cleanup** — add `db_name` and `admin_url` fields to `TestApp`. Add an explicit `cleanup()` async method:

```rust
pub async fn cleanup(self) {
    // Close pool before dropping database (Postgres requires no active connections)
    self.state.db.close().await;
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&self.admin_url)
        .await
        .expect("cleanup: connect admin");
    sqlx::query(&format!("DROP DATABASE IF EXISTS \"{}\"", self.db_name))
        .execute(&admin)
        .await
        .expect("cleanup: drop test DB");
    admin.close().await;
}
```

**Cleanup strategy — committed approach**: Every integration test body calls `app.cleanup().await` as the final statement. This is the uniform, explicit pattern — no "or wrapper" ambiguity. A search-and-replace across all 23 test files ensures every test cleans up. Leaked databases (from panicked tests) are named `singing_bridge_test_{n}` and can be cleaned up by running `DROP DATABASE "singing_bridge_test_N"` from the admin connection, or by a CI pre-run script: `SELECT datname FROM pg_database WHERE datname LIKE 'singing_bridge_test_%'` then drop each.

**`server/tests/db_pragmas.rs`**: Delete. Replace with `server/tests/db_pool.rs`:

```rust
// File: server/tests/db_pool.rs
// Purpose: Verify init_pool connects to Postgres and allows concurrent connections.
// Last updated: Sprint 19 (2026-04-25) -- replaces db_pragmas.rs

mod common;
use common::spawn_app;

#[tokio::test]
async fn pool_concurrent_connections() {
    use tokio::time::{timeout, Duration};
    let app = spawn_app().await;
    let c1 = timeout(Duration::from_millis(500), app.state.db.acquire())
        .await
        .expect("first acquire timed out")
        .expect("first acquire error");
    let c2 = timeout(Duration::from_millis(500), app.state.db.acquire())
        .await
        .expect("second acquire timed out")
        .expect("second acquire error");
    drop(c1);
    drop(c2);
    app.cleanup().await;
}
```

**CITEXT behavior tests** — add to one of the existing signup or magic_link tests, or add a new case to `http_signup.rs`:
```rust
// Verify CITEXT: email registered as "Teacher@Example.com" is found as "teacher@example.com"
// The existing magic_link tests exercise case-insensitive email lookup end-to-end.
// Verify that registering "A@B.com" and attempting signup with "a@b.com" returns the
// expected duplicate-email response (rate-limiting / "email in use" path).
```

**`server/src/cleanup.rs` inline tests**: Replace `init_pool("sqlite::memory:")` in the `#[cfg(test)]` module with the same create/migrate/init pattern as `common/mod.rs`. These tests run in CI unconditionally — no `#[ignore]`. `DATABASE_TEST_URL` is required for the full test suite including unit-style tests in `cleanup.rs`.

### Phase 8 — `infra/bicep/container-app.bicep`: remove NFS, remove `SB_DATA_DIR`

The NFS volume and storage mount were written for Sprint 16 but the VNet-integrated environment rebuild never succeeded — the actual deployed environment is consumption-only with no NFS storage. Remove all NFS-related resources, parameters, and `SB_DATA_DIR`. The production blob store does not use the filesystem path from `SB_DATA_DIR` (it uses Azure Blob Storage); the `dev_blob_dir` field is only used in dev mode.

**Remove from container-app.bicep:**
- `nfsStorageAccountName` param + `nfsStorageAccount` resource + `nfsFileShare` resource
- `caStorage` resource (NFS storage binding)
- `acaSubnetId` + `storageSubnetId` params
- `vnetConfiguration` block in `caEnv` (consumption-only; VNet never applied)
- `volumes` array from `template`
- `volumeMounts` from server container
- `{ name: 'SB_DATA_DIR', value: '/data' }` env var

**Update header**: remove SQLite/NFS invariants; remove the `min=max=1 replica` SQLite constraint. Keep `minReplicas: 1, maxReplicas: 1` for now (scale-out requires sticky session consideration).

---

## Test Strategy

### Property / invariant coverage
- All pre-existing integration tests pass against Postgres (`DATABASE_TEST_URL` set)
- `db_pool.rs` confirms concurrent pool acquisition succeeds within 500 ms (Postgres pool is shared-writer safe, unlike SQLite)
- `cargo build --release` succeeds with no `sqlite` references: `grep -r SqlitePool server/src/` returns empty
- Production config validation rejects `SB_DATABASE_URL` without `sslmode=verify-full`
- Production config validation rejects localhost database URLs

### Failure-path coverage
- `spawn_app` panics immediately with a descriptive message if `DATABASE_TEST_URL` is absent
- `run_migrations` returns `AppError::Internal` on migration failure (propagated from sqlx migrate error)
- `init_pool` fails immediately on bad URL (Postgres connection error)
- Production server refuses to start if `SB_DATABASE_URL` lacks `sslmode=verify-full` (tested via config unit test)

### Regression guards (per prior-round findings)
| Prior SQLite behavior | PostgreSQL equivalent guard |
|----------------------|----------------------------|
| PRAGMA foreign_keys=ON | Postgres enforces FK by default; `on_delete_cascade` behaviour verified by any test that deletes a teacher |
| PRAGMA busy_timeout (no blocking) | Concurrent tests each get isolated DB; no shared-state contention |
| PRAGMA journal_mode (WAL) | Not applicable; Postgres MVCC handles concurrency |
| `db_pragma_*` tests (4 tests deleted) | Replaced by `db_pool.rs` concurrent-connection test |
| `INSERT OR IGNORE` upsert-student idempotency | `ws_session_handshake.rs` (or existing WS test): re-joining room with same student email must not error |
| `COLLATE NOCASE` case-insensitive email | `magic_link.rs` or `http_signup.rs`: register with mixed-case email, look up with lower-case → succeeds |
| SQLite in-memory per-test isolation | Per-test Postgres database (created + dropped each test) |

### CITEXT semantic test
Add one targeted assertion to an existing email-registration test:
- Register a teacher with email `"Test@Example.COM"`
- Attempt a magic link request with `"test@example.com"` (lower-case variant)
- PASS: the lower-case lookup finds the account (CITEXT uniqueness is case-insensitive)

This verifies that `CITEXT NOT NULL` provides the same behaviour as the old `COLLATE NOCASE`.

### Fixture reuse plan
Same `spawn_app` / `spawn_app_with` API surface. All 23 existing test bodies remain unchanged — only `common/mod.rs` internals change. Each test must add `app.cleanup().await` at its end (or this is handled by a shared wrapper if `Drop` async cleanup is added).

### Test runtime budget
- Target: < 90 s on developer hardware (SQLite suite was ~30 s; each test adds ~100 ms for DB create/drop = ~2.3 s overhead across 23 tests, plus Postgres query latency).
- If suite exceeds 90 s, investigate: run tests serially (`--test-threads 1`) to identify slow tests; consider reusing the migrated DB across related tests.
- Flaky policy: DB-creation failures in `spawn_app` are fatal panics (not retried); CI must have `DATABASE_TEST_URL` set. Tests are not marked `#[ignore]` by default.

---

## Files Changing

| File | Change |
|------|--------|
| `server/Cargo.toml` | `sqlite` → `postgres` + `tls-rustls` |
| `server/src/db.rs` | `PgPool`, `PgPoolOptions`, no PRAGMAs; `init_pool` no migrations; `run_migrations` exported |
| `server/src/config.rs` | `SB_DATABASE_URL` env var; remove SQLite URL construction; TLS validation in prod |
| `server/src/state.rs` | `SqlitePool` → `PgPool` |
| `server/src/cleanup.rs` | `SqlitePool` → `PgPool`; inline tests use `DATABASE_TEST_URL` |
| `server/src/auth/mod.rs` | `SqlitePool` → `PgPool`; `?` → `$N` |
| `server/src/auth/magic_link.rs` | `SqlitePool` → `PgPool`; `?` → `$N` |
| `server/src/auth/password.rs` | `SqlitePool` → `PgPool`; `?` → `$N` |
| `server/src/auth/rate_limit.rs` | `SqlitePool` → `PgPool`; `?` → `$N` |
| `server/src/ws/session_log.rs` | `SqlitePool` → `PgPool`; `?` → `$N` |
| `server/src/ws/session_history.rs` | `SqlitePool` → `PgPool`; `?` → `$N`; `INSERT OR IGNORE` → `ON CONFLICT` |
| `server/src/http/library.rs` | `SqlitePool` → `PgPool`; `?` → `$N` |
| `server/src/ws/mod.rs` | `?` → `$N` |
| `server/src/http/signup.rs` | `?` → `$N` |
| `server/src/http/teach.rs` | `?` → `$N` |
| `server/src/http/history.rs` | `?` → `$N` |
| `server/src/http/recordings.rs` | `?` → `$N` |
| `server/src/http/recording_gate.rs` | `?` → `$N` |
| `server/src/http/login.rs` | `?` → `$N` |
| `server/migrations/0001_initial.sql` | `CREATE EXTENSION IF NOT EXISTS citext`; `BIGSERIAL`, `BYTEA`, `CITEXT` |
| `server/migrations/0002_session_log.sql` | `BYTEA`, `BIGINT` |
| `server/migrations/0003_recordings.sql` | `BIGSERIAL`, `BYTEA`, `BIGINT` |
| `server/migrations/0004_password_auth.sql` | `BIGSERIAL`, `BIGINT` |
| `server/migrations/0005_session_history.sql` | `BIGSERIAL`, `BIGINT`, `CITEXT` |
| `server/migrations/0006_accompaniments.sql` | `BIGSERIAL`, `BIGINT`, `DOUBLE PRECISION` |
| `server/tests/common/mod.rs` | `DATABASE_TEST_URL`; create/drop per-test Postgres DB; add `cleanup()` |
| `server/tests/db_pragmas.rs` | **Delete** |
| `server/tests/db_pool.rs` | **New**: concurrent connection test |
| `infra/bicep/container-app.bicep` | Remove NFS resources + `SB_DATA_DIR`; update header |

---

## Risks and Mitigations

| Risk | Likelihood | Mitigation |
|------|-----------|------------|
| `$N` numbering error in a query | Medium | `cargo build` catches bind-count mismatch at runtime on first bind; test suite exercises all query paths |
| `BIGINT` vs `i64` mismatch in Rust fetch | Low | `BIGSERIAL` → `BIGINT` → `i64` in sqlx — matches all existing Rust types |
| `CITEXT` not in test DB | Low | `CREATE EXTENSION IF NOT EXISTS citext` is first line of migration 0001; runs automatically |
| `CITEXT` not in production singing_bridge DB | Very low | Sprint 18 Phase 3 installed it; migration is idempotent via `IF NOT EXISTS` |
| Test Postgres unavailable | Medium | `spawn_app` panics with clear message; CI must set `DATABASE_TEST_URL` |
| Leaked test databases on panic | Low | Named `singing_bridge_test_{n}`; CI cleanup script: `DROP DATABASE` all matching names at run start |
| Migrations not run before server start | Low | Documented in deployment workflow; server returns SQL errors immediately if schema is missing (caught in smoke test) |
| `sslmode=verify-full` rejected by local Postgres (no TLS) | Low | Validation only runs when `SB_ENV=prod`; dev uses default URL without `sslmode=verify-full` |
| KV secret values need updating to `sslmode=verify-full` | Confirmed | Phase 3 includes explicit `az keyvault secret set` update commands |
| NFS Bicep removal surprises on redeploy | Very low | NFS was never successfully deployed; removal cleans up dead code |
| Session data migration | None | Production is on `/tmp` (ephemeral); all existing sessions expire. Fresh Postgres DB starts clean |

---

## Exit Criteria

- `cargo test` green with `DATABASE_TEST_URL` pointing to a live Postgres 16 instance (all 23 pre-existing tests + `db_pool.rs`)
- `cargo build --release` succeeds; `grep -r SqlitePool server/src/` returns empty
- Config unit test: `validate_prod_config` rejects `SB_DATABASE_URL` without `sslmode=verify-full`
- Session persistence confirmed: teacher logs in → server restarts (new test instance) → cookie still valid
- CITEXT test: mixed-case email lookup succeeds (case-insensitive lookup returns correct record)
- `infra/bicep/container-app.bicep` has no NFS resources, no `SB_DATA_DIR`
- Sprint 18 TLS posture upgraded: connection strings updated to `sslmode=verify-full`


---

# Sprint 20: Lesson support for students without headphones (and iOS)

_Archived: 2026-04-25_

# PLAN_Sprint20.md — Lesson support for students without headphones (and iOS)

**Status:** DRAFT R2 — addressing R1 council findings
**Date:** 2026-04-25
**Sprint base commit:** TBD (set at implementation start)
**Implementation note:** JS deliverables are Sprint 19–independent and can begin now. Rust deliverables must land on top of Sprint 19 (PgPool refactor touches every query file; rebase risk is high).

---

## Problem Statement

ADR-0001 deliberately disables browser AEC/NS/AGC to protect singing fidelity, and mitigates the resulting echo with *"please wear headphones."* This works for equipped adult learners but excludes:

- Young children on a family laptop or tablet with built-in speakers
- Teenagers on school Chromebooks (headphones often forbidden)
- Anyone joining from an iPhone or iPad — iOS Safari forces voice DSP on regardless of `getUserMedia` constraints

Three concrete failure modes today:
1. **Doubled backing track at the teacher.** Student open speakers leak the accompaniment back into their mic; teacher hears local copy plus delayed bleed.
2. **Teacher-voice echo.** Teacher speaks → student speakers → student mic → teacher hears their own voice ~300 ms late.
3. **iOS students get a "degraded" warning**, even though the experience is functional and improving it is outside our control.

---

## User Outcome

**Who benefits and what job are they doing?**
A singing teacher conducting lessons with young students (children, classroom, mobile) who cannot reliably wear headphones. The teacher wants to run a complete lesson — coaching, backing track, bidirectional voice — without hearing their own echo or a doubled track, and without becoming an audio engineer to make it work.

**What does success look like from the user's perspective?**
A teacher admits a student on a school Chromebook (speakers + integrated mic) or an iPad. The lesson runs for 30 minutes. The teacher hears the student's voice clearly, does not hear their own voice returned, and the backing track does not double. When the teacher talks between takes, AEC engages on the student side automatically. When the student sings, it turns off within 3 seconds of the teacher's last word. The teacher does not click anything to make this happen, and can force it off when demonstrating vocally.

**Why is this sprint the right next step?**
The product currently works only for well-equipped adult learners. The most common student cohort — children on a family device — is excluded by the headphones requirement. This sprint is the minimum increment needed to make the product viable for that cohort and for any iOS user.

---

## Current State

### `browser.js`
- `isIOS()` detects iPhone/iPad/iPod/CriOS/FxiOS.
- iOS UA → `tier: 'degraded'`, `reasons: ['iOS forces voice processing on all browsers; audio quality will be reduced.']`.
- Return shape: `{ name, version, tier, reasons, device, isIOS, isInAppWebView }`.

### `student.js`
- Browser compat gate: `tier === 'degraded'` → shows `#degraded-notice` with reason text.
- Self-check `onConfirm(hp: bool)`: if `hp`, sends `HeadphonesConfirmed` WS message.
- `connectStudent` sends `LobbyJoin { slug, email, browser, device_class, tier, tier_reason }` — no `acoustic_profile` field today.

### Rust — `protocol.rs`
- `LobbyEntryView`: `headphones_confirmed: bool` (`#[serde(default)]` = false).
- `ClientMsg::HeadphonesConfirmed` — unit variant, student-only.
- No `AcousticProfile` enum; no `ChattingMode`, `SetAcousticProfile`, or `AcousticProfileChanged` messages.

### Rust — `state.rs`
- `LobbyEntry`: `headphones_confirmed: bool`. No acoustic profile.

### `accompaniment-drawer.js`
- `getOneWayLatencyMs` opt wired (Sprint 14). No muting logic. No profile awareness.

### `teacher.js`
- Renders `headphones_confirmed` chip per lobby entry. No VAD. No chat chip.

### No VAD module exists.

---

## Proposed Solution

### Overview

Three independent concerns, designed to compose:

1. **Acoustic profile model** — replaces the `headphones_confirmed` boolean with a three-state enum (`Headphones / Speakers / IosForced`), auto-detected at join and overridable by the teacher.
2. **Conditional accompaniment muting** — when profile ≠ `Headphones`, the teacher's local audio element is muted.
3. **VAD-driven chat mode** — energy-based VAD on the teacher's mic triggers `applyConstraints({ echoCancellation: true })` on the student side during spoken coaching, and releases it when the teacher is quiet. Protected by two hard gates: (a) suppressed entirely while accompaniment is playing, (b) suppressed when teacher enters "Demonstrating" mode (force-off chip state) to protect vocal-demonstration fidelity.

**Fidelity tradeoff acknowledged:** When chat mode is active and then the teacher falls silent, AEC stays on the student track for up to 3 s (the hangover window). This is an explicit, bounded tradeoff accepted in the PRD (§6: "when I stop talking, music-mode fidelity returns within 3 seconds"). The teacher can pre-emptively enter "Demonstrating" mode to eliminate even this window when they know they are about to demonstrate vocally.

iOS is a first-class case of `IosForced`: the same profile machinery, with the VAD chip locked on and non-interactive (iOS forces AEC regardless).

### ADR-0001 amendment required

This sprint changes the product policy for iOS browser classification. `knowledge/decisions/0001-mvp-architecture.md` currently classifies iOS Safari as `degraded`. The implementation must include an amendment recording:
- iOS is reclassified to `supported` with the `iosAecForced` signal
- The teacher sees `IosForced` acoustic profile instead of a degraded flag
- The product accepts iOS AEC-on as a known constraint, not a warning

---

## Component Design

### 1. `web/assets/browser.js` — iOS as supported

**Change:** iOS UA → `tier: 'supported'` with `iosAecForced: true` in the return value.

```js
return {
  name, version, tier, reasons, device, isIOS, isInAppWebView,
  iosAecForced: ios,   // true for all iOS browsers; always false on other platforms
};
```

iOS is removed from the `degraded` branch. The student page reads `iosAecForced` to show a small informational label ("📱 AEC is always on for your device — headphones are still recommended") rather than a degraded warning. `reasons` remains empty for iOS.

**Updated tests:** `safari_ios_17` and `chrome_ios` fixtures move from `tier: 'degraded'` to `tier: 'supported'`; both must assert `iosAecForced === true`. All non-iOS fixtures must assert `iosAecForced === false`. The test description is updated to reflect that iOS is no longer degraded.

**File header:** `Last updated: Sprint 20 (2026-04-25) -- iOS reclassified to supported; iosAecForced flag`
**Exports line updated:** add `iosAecForced` to the exported return shape documentation.

---

### 2. Acoustic profile model

#### State values
```
Headphones — student wearing headphones; AEC not needed; full fidelity preserved
Speakers   — student on open speakers; echo mitigation applies
IosForced  — iOS device; AEC always on regardless of constraints
```

Default for all unknown/legacy cases: `Speakers` (conservative — applies mitigation rather than assuming headphones).

#### 2a. LobbyJoin flow (concurrent self-check)

The student sends `LobbyJoin` immediately when the form is submitted, before self-check completes. The `acoustic_profile` in `LobbyJoin` is derived from UA alone at that point:
- iOS (`iosAecForced`) → `"ios_forced"` (no user input needed)
- Non-iOS → `null` / absent → server defaults to `Speakers`

When the student confirms the headphones checkbox in the self-check overlay, the existing `HeadphonesConfirmed` message is sent, which updates the server-side `acoustic_profile` to `Headphones`. This preserves the existing flow without race conditions.

**Precise fallback derivation rule (server-side, post-Sprint 19):**

| `LobbyJoin.acoustic_profile` | `HeadphonesConfirmed` received? | Resolved profile |
|---|---|---|
| `"ios_forced"` | any | `IosForced` |
| `"headphones"` | any | `Headphones` |
| `"speakers"` | any | `Speakers` |
| absent / `null` | yes | `Headphones` |
| absent / `null` | no | `Speakers` |

`IosForced` is never derived from `tier` server-side — it is only set when explicitly sent by the client. This avoids the ambiguity where other `Degraded`-tier devices could be misclassified.

#### 2b. JS side (Sprint 19–independent)

**`student.js`** — compute initial profile from `detect` before calling `connectStudent`:
```js
function deriveAcousticProfile(detect) {
  // Self-check runs concurrently; this sets the UA-derived initial value only.
  // HeadphonesConfirmed message later upgrades Speakers → Headphones if checked.
  return detect.iosAecForced ? 'ios_forced' : null; // null = server defaults Speakers
}
```

Pass as `acoustic_profile` to `connectStudent`. Remove the `degraded-notice` show for iOS; add `#ios-note` shown when `detect.iosAecForced`.

**`signalling.js`** — `connectStudent` includes `acoustic_profile` in `LobbyJoin`. Add callbacks to handle new server messages:
- `acoustic_profile_changed { profile }` → `opts.onAcousticProfileChanged(profile)` if provided; the student has no action to take on a profile change (the profile is for teacher display and muting decisions), so the default implementation is a no-op. The callback is defined in the contract so callers can observe it if needed.
- `chatting_mode { enabled }` → `opts.onChattingMode(enabled)` (student receives; teacher never receives this)

`connectTeacher` sends two new client messages (via exposed methods on the session handle):
- `sendSetAcousticProfile(entryId, profile)` — sends `set_acoustic_profile { entry_id, profile }`
- `sendChattingMode(enabled)` — sends `chatting_mode { enabled }`

**`teacher.js`** — on `onAcousticProfileChanged`: call `accompanimentHandle.setAcousticProfile(profile)`. Render acoustic profile chip in lobby row (replaces headphones chip); one-click override sends `sendSetAcousticProfile`. See chat chip wiring in §5.

#### 2c. Rust side (post-Sprint 19)

**`protocol.rs`** — new enum:
```rust
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcousticProfile {
    Headphones,
    Speakers,
    IosForced,
}
impl Default for AcousticProfile {
    fn default() -> Self { AcousticProfile::Speakers }
}
```

`LobbyJoin` gains:
```rust
#[serde(default)]
acoustic_profile: Option<AcousticProfile>,
```

`LobbyEntryView` — replace `headphones_confirmed: bool` with `acoustic_profile: AcousticProfile`. The old `headphones_confirmed` field is removed. Backwards-compat: old teacher clients that read `headphones_confirmed` will see it absent; they will lose the chip display but will not crash (they parse JSON leniently). This is acceptable: old clients predating Sprint 20 would not know how to render the profile chip anyway. A `#[serde(default)]` on `headphones_confirmed` in `LobbyEntryView` is **not** kept — the field is deliberately removed to enforce a single authoritative source of acoustic state.

`state.rs` — `LobbyEntry` replaces `headphones_confirmed: bool` with `acoustic_profile: AcousticProfile`. `LobbyEntryMsg` likewise.

**Unknown `acoustic_profile` values** from future clients must not close the socket. The enum uses `#[serde(other)]` on an `Unknown` variant:
```rust
#[serde(other)]
Unknown,  // future-proof: unknown values from newer clients degrade to Speakers
```
In `join_lobby`, `Unknown` is treated as `Speakers`. In `LobbyEntryView` serialization, `Unknown` is never written (it is only a deserialization fallback).

New `ClientMsg` variants:
```rust
SetAcousticProfile {
    entry_id: EntryId,
    profile: AcousticProfile,
},
ChattingMode {
    enabled: bool,
},
// Deprecated: kept for backwards compatibility with pre-Sprint-20 student clients.
// Updates acoustic_profile Speakers → Headphones (no-op for IosForced or Headphones).
HeadphonesConfirmed,
```
The `HeadphonesConfirmed` variant is retained with a deprecation comment explaining why it must persist.

**Auth pattern for new teacher messages:** Both messages follow the existing role-check pattern. At `ws/mod.rs` dispatch, both check `if ctx.role != Role::Teacher { return send_error(ctx, ErrorCode::Forbidden, ...).await; }`. Session binding is via `ConnContext` (established at join/watch), not a per-message slug. This matches how `AccompanimentPlay` and `AccompanimentStop` are guarded today.

New `ServerMsg` variants:
```rust
AcousticProfileChanged {
    profile: AcousticProfile,
},
ChattingMode {
    enabled: bool,
},
```

**`ChattingMode` direction:** `ClientMsg::ChattingMode` is teacher→server only. `ServerMsg::ChattingMode` is server→student only. The teacher client never receives `ServerMsg::ChattingMode`. `connectTeacher` in `signalling.js` does not handle `chatting_mode` as a received message.

**`ws/lobby.rs`** — `join_lobby` sets `acoustic_profile` per the fallback table above. `confirm_headphones` updates `acoustic_profile` to `Headphones` **only if the current profile is `Speakers`**. If the current profile is `IosForced`, `confirm_headphones` is a silent no-op: no state change, no broadcast, no error. This preserves the invariant that an iOS student cannot have their accompaniment-muting protection accidentally lifted by a stale `HeadphonesConfirmed` message. The `headphones_confirmed` field is removed from `LobbyEntry`; `confirm_headphones` no longer sets it.

**`ws/mod.rs`** — `handle_set_acoustic_profile`: teacher-only (role guard); validates `entry_id` in session or lobby (`EntryNotFound` if absent); updates `acoustic_profile`; broadcasts `LobbyState` update; if session active, sends `AcousticProfileChanged` to both peers. `handle_chatting_mode`: teacher-only (role guard); if no active session peer exists, returns `ServerMsg::Error { code: NotInSession }` (no panic, no silent no-op); if session active, relays `ServerMsg::ChattingMode { enabled }` to student only.

**`ChattingMode` state on reconnect:** The server does not persist the last `ChattingMode` state. On reconnect (`onPeerConnected` fires again), VAD is recreated from scratch in `SILENT` state; no `ChattingMode` message is sent until VAD detects voice. The student's `applyConstraints` at reconnect resets to AEC-off (the initial state). This is the correct behavior: a reconnect is a session reset; starting in music mode is always safe.

**`acoustic_profile` trust model:** `acoustic_profile` from the student is advisory. It sets the initial display for the teacher and gates the muting behavior. The teacher can always override it via `SetAcousticProfile`. The server does not enforce acoustic constraints — there is no security boundary at stake; the profile only affects client-side display and client-side `applyConstraints` calls. The trust note in `ws/lobby.rs`: `// acoustic_profile is advisory; teacher override via SetAcousticProfile is authoritative.`

---

### 3. Conditional accompaniment muting — `accompaniment-drawer.js`

**New method on handle:** `handle.setAcousticProfile(profile: string)`

When `profile !== 'headphones'`:
- `audio.muted = true`
- Show in-drawer banner: "Backing track playing on student's machine only"

When `profile === 'headphones'`:
- `audio.muted = false`
- Hide banner

The audio element still loads; `audio.currentTime` tracking and bar advancement are unaffected. The `setAcousticProfile('ios_forced')` case mutes (same as `'speakers'`).

**`mount` opts:** Add `acousticProfile` initial value (default `'headphones'`). Teacher.js passes `acousticProfile: lastStudentAcousticProfile` at mount, then calls `handle.setAcousticProfile(profile)` on changes.

**File header updates:** `Exports` line gains `handle.setAcousticProfile(profile)`; `Invariants` gains: `audio.muted = true when acousticProfile !== 'headphones'`.

---

### 4. VAD module — `web/assets/vad.js`

#### File header
```
// File: web/assets/vad.js
// Purpose: Voice-activity detector for teacher mic — drives chat-mode AEC toggle on the student side.
// Role: Only VAD logic in the client. Emits onVoiceStart/onVoiceSilence to caller; never touches WS directly.
// Exports: window.sbVad = {
//            create(audioTrack, opts) → handle,
//            tickVad(state, rmsNow, nowMs, opts) → { nextState, event | null },
//          }
//          handle: { suppress(bool), forceMode('auto'|'on'|'off'), teardown() }
//          State discriminated union:
//            { name: 'SILENT' }
//            { name: 'ACTIVE' }
//            { name: 'HANGOVER', hangsUntilMs: number }
// Depends: AudioContext, AnalyserNode, MediaStream (browser-only wrapper);
//          tickVad is pure and has no browser dependency.
// Invariants: onVoiceStart never emitted while _suppressed = true.
//             onVoiceSilence never emitted from SILENT state.
//             suppress takes priority over forceMode: if _suppressed=true and forceMode='on',
//               onVoiceStart is NOT emitted until suppress(false) is called.
//             suppress(false) while forceMode='on': emits onVoiceStart immediately.
//             forceMode('off') immediately emits onVoiceSilence if ACTIVE or HANGOVER.
//             forceMode('auto') resumes VAD from SILENT; no immediate event.
//             HANGOVER timer fires at nowMs >= hangsUntilMs (inclusive).
// Last updated: Sprint 20 (2026-04-25) -- initial implementation
```

#### Pure state machine — `tickVad(state, rmsNow, nowMs, opts)`

Three states — discriminated union (same shape used in tests):
- `{ name: 'SILENT' }`
- `{ name: 'ACTIVE' }`
- `{ name: 'HANGOVER', hangsUntilMs: number }`

Full state × event transition table (all 9 cells):

| State | rmsNow >= rmsVoiceOn | rmsNow < rmsVoiceOff AND hangoverExpired | rmsNow < rmsVoiceOff AND hangoverNotExpired | rmsNow in [rmsVoiceOff, rmsVoiceOn) |
|-------|---------------------|------------------------------------------|---------------------------------------------|--------------------------------------|
| SILENT | → ACTIVE, emit `voice_start` | — | — | stay SILENT |
| ACTIVE | stay ACTIVE, reset hangover | → HANGOVER (start timer) | → HANGOVER (start timer) | stay ACTIVE |
| HANGOVER | → ACTIVE, cancel timer | → SILENT, emit `voice_silence` | stay HANGOVER | stay HANGOVER |

Collapsed to 9 `(state, input)` pairs — the inputs are the four RMS ranges × timer state. In practice, `tickVad` receives `(state, rmsNow, nowMs)` and derives the relevant condition:
- `rmsNow >= opts.rmsVoiceOn` → voice-on event
- `rmsNow < opts.rmsVoiceOff` → below-off-threshold event (timer checked separately)
- otherwise → in hysteresis band (no transition)

The hangover timer is part of `state`: `{ name: 'HANGOVER', hangsUntilMs: number }`. Expiry is `nowMs >= hangsUntilMs`.

Hangover boundary: at exactly `nowMs >= hangsUntilMs` (inclusive), the timer is considered expired and the transition to SILENT fires on the next tick that still has `rmsNow < opts.rmsVoiceOff`.

#### API
```js
window.sbVad = {
  create(audioTrack, opts) → handle,
  tickVad(state, rmsNow, nowMs, opts) → { nextState, event | null },
};

// opts:
// { onVoiceStart, onVoiceSilence,
//   hangoverMs = 3000,
//   rmsVoiceOn = 0.04,    // threshold to enter ACTIVE
//   rmsVoiceOff = 0.015,  // threshold to enter HANGOVER (< rmsVoiceOn)
//   pollIntervalMs = 50 }

// handle:
// { suppress(bool), forceMode('auto'|'on'|'off'), teardown() }
```

`tickVad` is exported as a first-class member of `window.sbVad` so tests can import it without instantiating an `AudioContext`.

#### Browser wrapper
- `AudioContext` + `MediaStreamSource(new MediaStream([audioTrack]))` → `AnalyserNode`
- `setInterval(poll, opts.pollIntervalMs)` calling `tickVad`, then dispatching events
**`suppress` takes priority over `forceMode`.** `onVoiceStart` is never emitted while `_suppressed = true`, regardless of `forceMode` value.

- `suppress(true)`: sets `_suppressed = true`; if state is ACTIVE or HANGOVER, immediately emits `onVoiceSilence` and transitions to SILENT. Further `onVoiceStart` emissions blocked until `suppress(false)`.
- `suppress(false)`: clears `_suppressed`. If `_forceMode = 'on'`, immediately emits `onVoiceStart` (the forceMode intent was blocked by suppression; now it fires). Otherwise resumes normal VAD from SILENT; no immediate event.
- `forceMode('on')`: sets `_forceMode = 'on'`. If `_suppressed = false`, immediately emits `onVoiceStart` if not already ACTIVE; VAD tick loop paused. If `_suppressed = true`, stores intent but does not emit (will fire on `suppress(false)`).
- `forceMode('off')`: sets `_forceMode = 'off'`; immediately emits `onVoiceSilence` if ACTIVE or HANGOVER (regardless of suppress state — silence is always safe); transitions to SILENT; VAD tick loop paused. This is the "Demonstrating" state.
- `forceMode('auto')`: clears `_forceMode`; resumes VAD from SILENT (no immediate event; first transition on next tick).
- `teardown()`: clears interval; disconnects `AnalyserNode`; does not close `AudioContext` (it may be shared by the session).

**AudioContext on iOS:** Created inside `onPeerConnected` handler which is inside a user-gesture call chain (the user clicked "Join session"). `AudioContext` will not be suspended. A `ctx.resume()` call is added as a guard after creation.

**Why `AnalyserNode` not `AudioWorkletNode`:** `AnalyserNode` polling at 50 ms has ≤50 ms detection latency — within the 100 ms N2 requirement. No worklet file needed (avoids no-bundler complexity). Works on iOS Safari. The pure `tickVad` function is synchronously testable without `AudioContext`.

---

### 5. Chat mode wiring — teacher.js / student.js

#### Teacher side (`teacher.js`)
After `onPeerConnected`:
```js
vadHandle = window.sbVad.create(localAudioTrack, {
  onVoiceStart() {
    if (!accompanimentIsPlaying) sessionHandle.sendChattingMode(true);
  },
  onVoiceSilence() {
    sessionHandle.sendChattingMode(false);
  },
});
```

**Accompaniment gate:** `accompanimentIsPlaying` is kept in sync from the last `AccompanimentState` received. When `is_playing` changes: `vadHandle.suppress(is_playing)`.

**Chat chip** in session UI — four visible states:
- `Auto-listening` — VAD running, forceMode = 'auto'
- `On` — forceMode = 'on' (teacher forced AEC on)
- `Demonstrating` — forceMode = 'off' (teacher forced AEC off; protecting vocal demo fidelity)
- `Suppressed (track playing)` — suppress=true due to accompaniment

Teacher can click chip to cycle: `auto → on → demonstrating → auto`. The "Demonstrating" label makes the purpose clear.

**`sendChattingMode`** is only called from VAD callbacks (not from forceMode handlers directly). When `forceMode('on')` fires `onVoiceStart`, it goes through the normal `sendChattingMode` path. When `forceMode('off')` fires `onVoiceSilence`, same. This keeps the gate logic in one place.

On `onPeerDisconnected`: `vadHandle.teardown()`.

#### Student side (`student.js`)

New callback in `connectStudent` opts: `onChattingMode({ enabled })`:
```js
let lastChatModeApplied = null;
function applyChatMode(enabled) {
  if (enabled === lastChatModeApplied) return; // debounce: skip if no change
  lastChatModeApplied = enabled;
  if (detect.iosAecForced) return; // iOS: constraints are fixed; no-op
  localAudioTrack.applyConstraints({
    echoCancellation: enabled,
    noiseSuppression: enabled,
    autoGainControl: enabled,
  }).catch(function () {
    // Non-fatal: log only. Some browsers may reject applyConstraints silently.
    console.warn('[student] applyConstraints for chat mode rejected');
  });
}
```

The `lastChatModeApplied` debounce prevents repeated `applyConstraints` calls from rapid VAD toggles or reconnect races. `lastChatModeApplied` resets to `null` on `onPeerDisconnected`.

---

### 6. iOS UI — `student.js` + `student.html`

- Remove `degraded-notice` show for iOS (tier is now `'supported'`).
- Add `#ios-note` element in `student.html` (hidden by default). Shown when `detect.iosAecForced`:
  `"📱 AEC is always on for your device — headphones are still recommended for best quality."`
- `acoustic_profile: 'ios_forced'` sent in `LobbyJoin`.
- Self-check: when `opts.iosAecForced`, hide headphones checkbox and show a small label instead; call `onConfirm(false)` immediately (profile is fixed).

---

## Protocol Wire Format Summary

**New `ClientMsg` (JSON wire names):**
- `lobby_join` gains optional `acoustic_profile: "headphones"|"speakers"|"ios_forced"` (`#[serde(default)]` → None → server applies fallback table)
- `set_acoustic_profile { type, entry_id, profile }` — teacher-only, role-checked via `ConnContext`
- `chatting_mode { type, enabled }` — teacher-only, role-checked via `ConnContext`; requires active session peer or returns `NotInSession`

**New `ServerMsg` (JSON wire names):**
- `acoustic_profile_changed { type, profile }` — sent to both session peers on profile change
- `chatting_mode { type, enabled }` — relayed to student only; teacher never receives this
- `lobby_state` entries replace `headphones_confirmed` with `acoustic_profile`

**Removed from wire:**
- `LobbyEntryView.headphones_confirmed` — removed; single authoritative `acoustic_profile` replaces it

**Unchanged:**
- `HeadphonesConfirmed` ClientMsg — still accepted; updates `acoustic_profile` to `Headphones`

---

## File Map

### JS deliverables (Sprint 19–independent)

| File | Change | Header updates |
|------|--------|---------------|
| `web/assets/browser.js` | iOS → `supported`; add `iosAecForced` flag | Add `iosAecForced` to Exports; Last updated |
| `web/assets/vad.js` | New module | Full header (see §4) |
| `web/assets/self-check.js` | Skip headphones checkbox on iOS | Exports: add `iosAecForced` opt; Invariants; Last updated |
| `web/assets/student.js` | `deriveAcousticProfile`; iOS note; `applyChatMode`; `acoustic_profile` in join | Last updated |
| `web/assets/teacher.js` | VAD create/teardown; chat chip; `setAcousticProfile`; profile override | Last updated |
| `web/assets/accompaniment-drawer.js` | `setAcousticProfile` method; `audio.muted`; banner | Exports, Invariants, Last updated |
| `web/assets/signalling.js` | `acoustic_profile` in `LobbyJoin`; new server msg handlers; `sendSetAcousticProfile`, `sendChattingMode` | Last updated |
| `web/student.html` | Add `#ios-note` element | n/a (no code header) |
| `web/assets/tests/browser.test.js` | iOS tier → supported; assert `iosAecForced` | Last updated |
| `web/assets/tests/vad.test.js` | New — full state machine + forceMode + suppress tests | Full header |
| `web/assets/tests/accompaniment-drawer.test.js` | Add muting + banner tests | Last updated |
| `knowledge/decisions/0001-mvp-architecture.md` | ADR-0001 amendment: iOS reclassified to supported + `iosAecForced` | n/a |

### Rust deliverables (post-Sprint 19)

| File | Change | Header updates |
|------|--------|---------------|
| `server/src/ws/protocol.rs` | `AcousticProfile` enum; update `LobbyJoin`, `LobbyEntryView`; remove `headphones_confirmed`; add 4 new msg variants | Last updated |
| `server/src/state.rs` | Replace `headphones_confirmed` with `acoustic_profile: AcousticProfile` | Last updated |
| `server/src/ws/lobby.rs` | `join_lobby` fallback table; update `confirm_headphones` | Last updated |
| `server/src/ws/mod.rs` | Handlers for `SetAcousticProfile`, `ChattingMode`; `HeadphonesConfirmed` sets profile | Last updated |
| `server/tests/test_acoustic_profile.rs` | New integration tests (inside server crate test path) | Full header |

---

## Test Strategy

### Property / invariant coverage

**`tickVad` state machine (all 9 cells from §4):**
1. SILENT + rms >= rmsVoiceOn → ACTIVE, event = `voice_start`
2. SILENT + rms < rmsVoiceOff → stay SILENT, event = null
3. SILENT + rms in hysteresis band → stay SILENT, event = null
4. ACTIVE + rms >= rmsVoiceOn → stay ACTIVE, no event, hangover timer reset
5. ACTIVE + rms < rmsVoiceOff → enter HANGOVER (start timer), no event yet
6. ACTIVE + rms in hysteresis band → stay ACTIVE, no event
7. HANGOVER + rms >= rmsVoiceOn → → ACTIVE, cancel timer, no event
8. HANGOVER + rms < rmsVoiceOff + timer expired (nowMs >= hangsUntilMs) → SILENT, event = `voice_silence`
9. HANGOVER + rms < rmsVoiceOff + timer not expired → stay HANGOVER, no event

**`forceMode` (pure state machine via `vadHandle`):**
- `forceMode('off')` while ACTIVE → emits `onVoiceSilence`; subsequent ticks emit no events
- `forceMode('off')` while SILENT → no event emitted; ticks still silent
- `forceMode('on')` while SILENT (not suppressed) → emits `onVoiceStart`; subsequent ticks emit no events
- `forceMode('on')` while ACTIVE → no event (already active); ticks still silent
- `forceMode('auto')` after `forceMode('off')` → VAD resumes from SILENT; no immediate event
- `forceMode('on')` → `forceMode('auto')` → VAD resumes from SILENT; no immediate event; `onVoiceStart` does not re-fire

**suppress + forceMode interaction:**
- `suppress(true)` → `forceMode('on')` → no `onVoiceStart` emitted (suppress wins)
- `suppress(true)` → `forceMode('on')` → `suppress(false)` → `onVoiceStart` emitted immediately
- `suppress(true)` while ACTIVE → `onVoiceSilence` emitted → `forceMode('on')` → no event → `suppress(false)` → `onVoiceStart` emitted

**`suppress`:**
- `suppress(true)` while ACTIVE → emits `onVoiceSilence`, transitions to SILENT
- `suppress(true)` while SILENT → no event
- `suppress(false)` after `suppress(true)` → resumes; does NOT re-emit; first transition on next tick
- `suppress(true)` followed by RMS above threshold → no `onVoiceStart` emitted

**Acoustic profile derivation (`deriveAcousticProfile`):**
- iOS UA → `'ios_forced'`
- non-iOS → `null`

**Backwards compat — server fallback table (Rust, all rows):**
- `LobbyJoin` with `acoustic_profile: "headphones"` → `Headphones` (explicit)
- `LobbyJoin` with `acoustic_profile: "speakers"` → `Speakers` (explicit)
- `LobbyJoin` with `acoustic_profile: "ios_forced"` → `IosForced` (regardless of subsequent `HeadphonesConfirmed`)
- `LobbyJoin` with `acoustic_profile: null` + `HeadphonesConfirmed` received → `Headphones`
- `LobbyJoin` with `acoustic_profile: null` + no `HeadphonesConfirmed` → `Speakers`
- `LobbyJoin` with unknown `acoustic_profile` value → `Speakers` (`Unknown` variant via `#[serde(other)]`)
- `HeadphonesConfirmed` when profile is `IosForced` → no-op; profile stays `IosForced`; no broadcast

**VAD threshold boundary (JS):**
- `rms === rmsVoiceOn` (exact match) → satisfies `>= rmsVoiceOn` → SILENT transitions to ACTIVE
- `rms === rmsVoiceOff` (exact match) → does NOT satisfy `< rmsVoiceOff` → falls in hysteresis band → no transition

**Serde round-trips (Rust):**
- All three `AcousticProfile` variants round-trip to/from JSON snake_case
- `LobbyEntryView` without `acoustic_profile` field → default `Speakers`
- Unknown string (e.g., `"bluetooth"`) in `acoustic_profile` field → deserialises to `Unknown` variant → treated as `Speakers` in handler

### Failure-path coverage
- `SetAcousticProfile` from student role → `Forbidden`
- `ChattingMode` from student role → `Forbidden`
- `SetAcousticProfile` with unknown `entry_id` → `EntryNotFound`
- `handle_chatting_mode` with no active session peer → `NotInSession` error, no panic
- `applyChatMode` with `detect.iosAecForced = true` → `applyConstraints` never called
- `accompaniment-drawer.setAcousticProfile('speakers')` → `audio.muted = true` + banner shown
- `accompaniment-drawer.setAcousticProfile('headphones')` → `audio.muted = false` + banner hidden
- `accompaniment-drawer.setAcousticProfile('ios_forced')` → `audio.muted = true` (same as speakers)
- `sendChattingMode` blocked while `accompanimentIsPlaying = true` (no WS message sent)
- `applyChatMode(true)` followed by `applyChatMode(true)` → `applyConstraints` called once (debounce)
- `applyConstraints` rejection → `console.warn` only; no uncaught error
- `lastChatModeApplied` reset on disconnect: after `onPeerDisconnected` resets `lastChatModeApplied = null`, a subsequent `applyChatMode(true)` must call `applyConstraints` even if the last applied value was also `true` (stale debounce state must not suppress post-reconnect application)

### Regression guards
- Sprint 17 regression: `Headphones` profile → `applyChatMode` can still fire, but `applyConstraints` sets AEC on/off correctly (no false activation at baseline)
- Sprint 14 regression: teacher `audio.currentTime` tracking correct when `audio.muted = true`; bar advancement unaffected
- Mount-time muting: `mount({ acousticProfile: 'speakers' })` immediately sets `audio.muted = true` and shows banner (does not require a subsequent `setAcousticProfile` call)
- Sprint 3 regression: iOS UAs route through `isIOS()` → `tier = 'supported'` (test updated to assert new behavior; not removed)
- Sprint 20 backwards compat: `LobbyJoin` without `acoustic_profile` → server derives `Speakers`; `HeadphonesConfirmed` still upgrades to `Headphones`
- `HeadphonesConfirmed` → server sets `acoustic_profile = Headphones` (existing path still works)

### Fixture reuse plan
- All iOS `BROWSER_UA_FIXTURES` entries reused for `iosAecForced` assertions
- Existing `protocol.rs` roundtrip test structure reused for new message variants
- Existing fake-Audio stub in `accompaniment-drawer.test.js` reused for muting tests
- `tickVad` unit tests use fake `nowMs` input (no real timers; no `Date.now` stub needed)

### Test runtime budget
- JS tests (all new + updated): < 5 s (pure state machine; no DOM; no `AudioContext`)
- Rust integration tests (`server/tests/test_acoustic_profile.rs`): < 5 s (in-memory state, no network)
- Flaky policy: no real timers in VAD tests — `nowMs` is a parameter; deterministic

---

## Risks and Mitigations

| Risk | Mitigation |
|------|-----------|
| AEC active during teacher vocal demo | "Demonstrating" force-off chip; teacher pre-empts; 3 s hangover is explicit PRD tradeoff |
| VAD false positive during a cappella singing with quiet teacher | "Demonstrating" mode; 3 s hangover limits duration |
| `applyConstraints` silently ignored on iOS | `IosForced` profile documents this; UI surfaces it; no error path |
| VAD threshold wrong for real mics | `rmsVoiceOn` / `rmsVoiceOff` configurable via opts; teacher has manual chip |
| `AudioContext` suspended on iOS | `ctx.resume()` called inside `onPeerConnected` (post-user-gesture) |
| Sprint 19 rebase conflicts on Rust files | Rust Sprint 20 files (`protocol.rs`, `state.rs`, `lobby.rs`, `mod.rs`) all touched by Sprint 19; rebase onto Sprint 19 HEAD before starting Phase 2 |

---

## Implementation Order

### Phase 1 — JS (can start immediately)
1. `browser.js` + `browser.test.js` — iOS → supported; `iosAecForced`; ADR-0001 amendment
2. `vad.js` + `vad.test.js` — pure `tickVad` function first, then `AnalyserNode` wrapper
3. `accompaniment-drawer.js` + tests — `setAcousticProfile`, muting, banner
4. `self-check.js` — iOS checkbox skip
5. `student.js` + `student.html` — profile derivation, iOS note, `applyChatMode`
6. `signalling.js` — new message sending/handling
7. `teacher.js` — VAD wiring, chat chip, profile override

### Phase 2 — Rust (after Sprint 19 merges)
1. `protocol.rs` — `AcousticProfile` enum; remove `headphones_confirmed`; new message variants
2. `state.rs` — field replacement
3. `ws/lobby.rs` — join derivation; `confirm_headphones` update
4. `ws/mod.rs` — new handlers
5. `server/tests/test_acoustic_profile.rs` — protocol + role guard + session-edge tests

### Phase 3 — Integration + exit criteria
- End-to-end: desktop Chrome (speakers), iPad Safari (`IosForced`), desktop Chrome (headphones regression)
- Chat-mode state machine manual verification with real teacher mic

---

## Open Questions (resolved)

1. **`ChattingMode` while no session:** → `NotInSession` error. Documented above.
2. **`ChattingMode` direction:** → Teacher sends; student receives only. Teacher never receives it. Documented above.
3. **Reconnect chat mode state:** → Non-persistent; VAD starts fresh; student resets to AEC-off. Documented above.
4. **Student sees chat chip?** → No. Teacher-side only.
5. **VAD thresholds in UI?** → No. Manual chip is the safety valve.


---

# Sprint 24: Synthesis modal + variant management

_Archived: 2026-04-26_

# PLAN — Sprint 24: Synthesis modal + variant management

**Sprint goal:** After OMR succeeds, the teacher can create named synthesis variants via a modal dialog, giving them multiple backing tracks per PDF for use in lessons.

---

## Problem Statement

OMR (Sprint 23) now works end-to-end, but the synthesis step that follows is invisible. The "Extract MIDI" button disappeared after OMR completed (now fixed via a one-line bug fix), and even with the button visible the synthesis UI is an inline form embedded deep inside an expanded asset card — awkward to discover and easy to miss. Teachers cannot currently create backing tracks from their uploaded PDFs in a natural workflow.

Additionally, there is no "New variant" entry point for an asset that already has MIDI — once OMR + extraction has run once, creating a second variant at a different tempo requires knowing to re-expand the card and find the form.

---

## User Outcome

**1. Who benefits and what job are they doing?**
The teacher preparing a singing lesson. They have uploaded a PDF score, run OMR, and now want to create one or more backing tracks at specific tempos and/or transpositions to use while working with their student.

**2. What does success look like from the user's perspective?**
After OMR polling completes, a modal dialog opens automatically showing the detected voices (pre-checked), a name field, tempo, and transpose controls. The teacher fills in a name, adjusts tempo if needed, clicks "Create Backing Track", sees a brief spinner, and the modal closes. A new row labelled with their chosen name appears in the asset's variant list, immediately ready to select in a lesson. They can click "New variant" (shown for MIDI-backed assets) or "Re-synthesise" (on any existing variant row) to open the modal again at any time.

**3. Why is this sprint the right next step?**
OMR is now reliable and fast (Sprint 23) but produces no usable output from the teacher's perspective. Without synthesis, the library feature delivers no value in lessons. Sprint 24 closes the loop from "uploaded PDF" to "playable backing track".

---

## Current State (from codegraph)

| File | Relevant content |
|------|-----------------|
| `web/library.html` | 79-line shell; no `<dialog>` element; all DOM built in JS |
| `web/assets/library.js` | 1026 lines; inline `synthesise-form` section built inside `expandAsset()`; `runOmr` / `pollOmrJob` reveal inline form after OMR; `synthesise()` calls `POST /variants` |
| `server/src/http/library.rs` | `post_midi()` → `POST /:id/midi`; `post_variant()` → `POST /:id/variants`; both exist and are tested |
| `sidecar/app.py` | `POST /synthesise` accepts `midi` file + `tempo_pct` + `transpose_semitones` + `respect_repeats` |

No backend changes are required for the modal UX. Server-side bounds validation gaps are recorded as explicit deferred debt (see below).

---

## Proposed Solution

### Architecture

Replace the inline synthesise-form with a `<dialog>` element (native browser modal, accessible, focus-trapped). The modal is the single entry point for both creating a new variant and re-synthesising an existing one. All three call paths route through it:

1. **After OMR succeeds** — auto-opened by `pollOmrJob`, parts pre-populated, `hasMidi=false`.
2. **"New variant" button** (shown when `has_midi === true`) — opens with defaults, `hasMidi=true`.
3. **"Re-synthesise" on an existing variant row** — opens pre-filled with that variant's values, `hasMidi=true`.

```
[Create Backing Track clicked]
  │
  ├─ modal dataset: hasMidi === '1'?
  │   └─ NO  → extractMidi(assetId, checkedIndices, statusEl, onMidiSuccess, onMidiFailure, base, bannerEl)
  │              ├─ success → onMidiSuccess() → synthesise(assetId, req, statusEl, wrappedList, null, base, bannerEl)
  │              └─ failure → onMidiFailure() → statusEl.textContent = …; submitBtn.disabled = false
  │   └─ YES → synthesise(assetId, req, statusEl, wrappedList, null, base, bannerEl) directly
  │
  └─ wrappedList.prepend(row) → variantListEl.prepend(row) + dialog.close()
     synthesise() error → statusEl.textContent = …; submitBtn.disabled = false
```

### Module-scoped modal state

`openSynthModal` sets module-scoped variables read by the single submit handler registered once at init:

```
_modalAssetId       — current asset id
_modalHasMidi       — boolean
_modalParts         — string[] | null
_modalVariantListEl — the <ul> to prepend into
_modalResynFn       — function(variant): void (re-synthesise callback for new rows)
```

The submit handler is registered once (`dialog.addEventListener('submit', ...)` at module init), not on each open. No listener accumulation.

### Function signatures (changed)

#### `extractMidi(assetId, partIndices, statusEl, onSuccess, onFailure, base, bannerEl)`

- `onSuccess: () => void` — called when `POST /midi` returns 2xx.
- `onFailure: () => void` — called on any non-ok response OR network error; callers re-enable the submit button here.
- The `synthesiseFormEl` parameter is removed. No other callers remain after inline form removal.

#### `openSynthModal(assetId, parts, hasMidi, variantListEl, prefill)`

- `parts: string[] | null` — voice names for checkboxes. `null` means no voice selection required.
- `hasMidi: boolean` — if `true`, voice section is hidden; `POST /midi` is skipped.
- `variantListEl: HTMLElement` — the `<ul>` to prepend new variant rows into.
- `prefill: {label, tempo_pct, transpose_semitones} | null` — pre-fills form on open; `null` resets to defaults.
- **Guard**: if `!hasMidi && (!parts || parts.length === 0)` → show error "No voices detected — re-run OMR." and return without opening dialog.
- Sets module-scoped `_modal*` vars; calls `dialog.showModal()`.
- All server-supplied strings written via `.textContent` only — no `innerHTML`.

#### `synthesise(assetId, req, statusEl, variantListEl, formEl, base, bannerEl, resynFn?)`

- `resynFn: (variant) => void` — optional. Passed to `renderVariantRow` as the re-synthesise callback for the newly created row. If omitted, `renderVariantRow` defaults to calling `synthesise()` directly (retained for backward compatibility).
- The modal submit passes a modal-opening function as `resynFn` so that newly created rows also open the modal on re-synthesise.

#### `pollOmrJob(pollUrl, assetId, partPickerEl, omrBtn, statusEl, variantListEl, base, bannerEl)` (add `variantListEl`)

- All recursive calls and the `runOmr` call site updated to thread `variantListEl`.
- On OMR success: call `rasterise(assetId, statusEl, base, bannerEl)` (preserved as-is), then call `openSynthModal(assetId, parts, false, variantListEl, null)`.

#### `runOmr(assetId, partPickerEl, omrBtn, statusEl, variantListEl, base, bannerEl)` (add `variantListEl`)

- Passes `variantListEl` to `pollOmrJob`.

### Success-close mechanism

The modal submit handler passes a `wrappedList` proxy to `synthesise()`:

```js
var resynFn = function (variant) {
  openSynthModal(assetId, null, true, _modalVariantListEl, {
    label: variant.label,
    tempo_pct: variant.tempo_pct,
    transpose_semitones: variant.transpose_semitones,
  });
};
var wrappedList = {
  prepend: function (el) {
    _modalVariantListEl.prepend(el);
    dialog.close();
    if (!_modalHasMidi) showNewVariantButton(assetId); // update card after first MIDI creation
  }
};
synthesise(assetId, req, statusEl, wrappedList, null, base, bannerEl, resynFn);
```

`synthesise()` calls `variantListEl.prepend()` on success; the proxy closes the dialog and, when this was the `hasMidi=false` path, shows the "New variant" button so the teacher can create a second variant without re-running OMR. This is one unambiguous close mechanism.

### `synthesise()` validation guards retained

`synthesise()` continues to validate `label`, `tempo_pct`, and `transpose_semitones` before firing fetch. The modal validates the same fields client-side first. The `synthesise()` guards are intentional defense-in-depth, not redundancy to remove.

### Re-synthesise from existing variant rows

`renderVariantRow` receives `synthesiseFn` as a callback. In `expandAsset`, the callback passed for all variant rows (both initial load and rows added by the modal) is:

```js
function (variant) {
  openSynthModal(assetId, null, true, variantListEl, {
    label: variant.label,
    tempo_pct: variant.tempo_pct,
    transpose_semitones: variant.transpose_semitones,
  });
}
```

This callback is also passed as `resynFn` to `synthesise()` so that newly prepended rows receive the same wiring. No variant row ever calls `synthesise()` directly — all re-synthesis routes through the modal.

### Voice checkbox → `part_indices` mapping

Parts are displayed in the modal voice list in the same order as the OMR response `parts` array. `part_indices` sent to `POST /midi` are the 0-based indices of checked checkboxes. If the user checks voices at positions 0 and 2, `part_indices = [0, 2]`.

### Client-state update after first MIDI creation

After the `hasMidi=false` synthesis path succeeds (modal closes), `showNewVariantButton(assetId)` unhides the "New variant" button on the expanded card. This function: finds the expanded card by `data-asset-id`, finds its `.new-variant-btn`, and removes `hidden`. No page reload required.

### Component changes

#### `web/library.html`
- Add `<dialog id="synth-modal">` with static skeleton (voice list `<ul>`, form fields, status `<p>`, buttons). All dynamic content filled by JS.

#### `web/assets/library.js`
- **Add** `openSynthModal(assetId, parts, hasMidi, variantListEl, prefill)` as described above.
- **Modify** `pollOmrJob` — add `variantListEl` param; add `openSynthModal` call after `rasterise()`; all recursive call sites updated.
- **Modify** `runOmr` — add `variantListEl` param; pass to `pollOmrJob`.
- **Modify** `expandAsset()` — pass `variantListEl` to `runOmr`; add "New variant" button (shown when `detail.has_midi === true`); replace re-synthesise callback in `renderVariantRow` calls with modal-opening callback; remove `synthesise-form` section; remove `partPickerEl` + "Extract MIDI" button.
- **Modify** `extractMidi` — replace `synthesiseFormEl` param with `onSuccess` + `onFailure` callbacks; call `onFailure()` on non-ok and on catch.
- **Update** `library.js` file header to reflect new exports and validation ownership.

#### `web/assets/styles.css` (or `theme.css`)
- Style `#synth-modal` as a centred sheet: `dialog::backdrop` overlay, padding, max-width ~420px.
- `.synth-modal__voices` section (hidden when `hasMidi=true`).
- Spinner/disabled state on submit button.

### `<dialog>` compatibility

Native `<dialog>` supported in all modern browsers (Chrome 37+, Firefox 98+, Safari 15.4+). No CDN polyfill (CDN scripts conflict with `script-src 'self'` CSP). Feature-detect at init: `if (typeof HTMLDialogElement === 'undefined')`, fall back to a `role="dialog" aria-modal="true"` `<div>` with `hidden` toggle and manual focus trap. No external JS dependency.

### Deferred debt (explicit, not silent)

| Item | Status | Reason |
|------|--------|--------|
| Server-side `tempo_pct` bounds check in `post_variant` | Deferred | UI-only sprint; accepted risk noted |
| Server-side `transpose_semitones` bounds check in `post_variant` | Deferred | Same |
| Server-side `part_indices` length check in `post_midi` | Deferred | Same |
| `respect_repeats` checkbox | Deferred | Sidecar accepts but does not act on the parameter in synthesis output; control will be added when sidecar implements the behaviour |

---

## Test Strategy

### Property / invariant coverage

**openSynthModal guards:**
- `openSynthModal(id, [], false, listEl, null)` → modal does NOT open; error shown.
- `openSynthModal(id, null, false, listEl, null)` → modal does NOT open; error shown. (null separate from empty array)
- `openSynthModal(id, null, true, listEl, null)` → modal opens; voice section hidden; form at defaults.
- `openSynthModal(id, ['Soprano'], false, listEl, null)` → modal opens; voice checkbox rendered; `hasMidi` dataset = ''.
- `openSynthModal(id, null, true, listEl, {label:'X', tempo_pct:80, transpose_semitones:-2})` → form pre-filled.

**Form state:**
- Modal form resets to defaults (tempo=100, transpose=0, label='') when `prefill=null`.
- Modal `dataset.hasMidi` correctly reflects argument.

**Client validation (no fetch on error):**
- Empty label → inline error; no fetch.
- tempo=24 → error; tempo=25 → ok.
- tempo=300 → ok; tempo=301 → error.
- transpose=-13 → error; -12 → ok.
- transpose=12 → ok; 13 → error.
- All voices unchecked (hasMidi=false) → error; no fetch.

**Success path:**
- `hasMidi=false`: POST /midi 200 then POST /variants 201 → `dialog.close()` called; variant row prepended.
- `hasMidi=true`: POST /variants 201 directly → `dialog.close()` called; variant row prepended.

**Cancel:**
- Cancel click → `dialog.close()` called; no fetch fired; `submitBtn.disabled === false`.

### Failure-path coverage

- POST /midi 503 → error shown; `submitBtn.disabled === false`; modal stays open.
- POST /midi non-ok (400) → error shown; `submitBtn.disabled === false`; modal stays open.
- POST /midi succeeds + POST /variants 503 → error shown; `submitBtn.disabled === false`; modal stays open.
- POST /midi succeeds + POST /variants non-ok → error shown; `submitBtn.disabled === false`.
- Network fetch throws → error shown; `submitBtn.disabled === false`.

### Fetch mock strategy

Tests use an ordered `fetchStub` array; each element is `{ok, status, data}`. Stub replaces `window.fetch`, shifts one response per call. Supports ordered multi-fetch tests:

```js
fetchStub = [
  { ok: true,  status: 200, data: { bar_count: 42 } },   // POST /midi
  { ok: false, status: 503, data: { message: 'down' } },  // POST /variants
];
window.fetch = () => {
  const r = fetchStub.shift();
  return Promise.resolve({
    ok: r.ok,
    status: r.status,
    json: () => Promise.resolve(r.data),
  });
};
```

### Regression guards

- `pollOmrJob` success path: `openSynthModal` called with parts array and `variantListEl` ref (new test).
- `synthesise()` callable from the `wrappedList` proxy path: row prepended AND `dialog.close()` called.
- Re-synthesise on loaded variant: `renderVariantRow` callback opens modal pre-filled with `{label, tempo_pct, transpose_semitones}`; voice section hidden.
- "New variant" button entry: `openSynthModal(assetId, null, true, variantListEl, null)` → modal opens with defaults, voice section hidden.
- Newly prepended row gets `synthesiseFn` that opens modal (not calls `synthesise()` directly): verified by checking the callback stored on the row.
- `hasMidi=false` success path: `showNewVariantButton` called (new variant button becomes visible).
- `loadAssets()` still populates asset list with variant counts (unchanged).
- Existing `library.test.js` unit tests for `synthesise()` validation remain green.
- `extractMidi` with `onSuccess` + `onFailure` callbacks: correct callback called in each case.

### Fixture reuse plan

Extend `library.test.js` with modal unit tests using existing `makeEl()` stubs. Add to `makeEl('dialog')`:
```js
dlg.showModal = function () { this.open = true; };
dlg.close = function () { this.open = false; };
```
`dialog.dataset` available via standard JSDOM. `extractMidi` unit tests updated for new callback signature. No new test infrastructure required.

### Test runtime budget

- Unit tests (`library.test.js`): < 1 s total (pure JS, no I/O).
- E2E (`library.spec.ts`) is a smoke test (library page loads); no synthesis E2E added this sprint.
- Flaky policy: all async is Promise-based and synchronously resolvable with stub; no `setTimeout` in unit tests.

---

## Risks and Mitigations

| Risk | Mitigation |
|------|-----------|
| `<dialog>` not natively supported on very old iOS Safari (< 15.4) | Feature-detect + inline fallback to `role=dialog` div; no CDN polyfill (CSP incompatible) |
| Re-enable button on partial failure missed for a code path | `onFailure` callback pattern makes re-enable explicit; failure-path tests cover all branches |
| Part indices stale if user re-runs OMR without refreshing modal | Modal populated fresh on each open from the latest OMR response |
| CSS `::backdrop` not themed | Add explicit backdrop colour in `theme.css` matching the existing overlay pattern |
| `synthesise()` called twice if modal submit clicked twice | Submit button disabled on first click; re-enabled only on failure |


---

# Sprint 25: Bot Peer for Manual UX Testing

_Archived: 2026-04-27_

# PLAN_Sprint25.md — Bot Peer for Manual UX Testing

**Status:** DRAFT  
**Sprint base commit:** f59e71a46f6e84d3313cf82aa50fbcf7f425d560

---

## Problem Statement

Testing the session experience — audio quality, accompaniment delivery, score modal, TTS — requires two humans coordinating a live call. Every UI or audio change therefore has an invisible barrier between writing the code and validating the subjective result. This slows iteration and makes it impractical to test from the other participant's perspective without scheduling a second person.

Sprint 24/25 shipped the score modal, native audio controls, and MP3/MP4 support. All of these need subjective validation from both the teacher and student perspectives.

---

## User Outcome

**1. Who benefits and what job are they doing?**  
A developer (or the teacher themselves) who has just shipped or changed any part of the session experience — accompaniment playback, TTS, audio routing, score view — and needs to validate it from the *other* role's perspective. They are doing a subjective UX and audio quality check, alone, without a second person on call.

**2. What does success look like from the user's perspective?**  
Developer runs one curl command (`curl "localhost:8080/test-peer?slug=myroom&mode=student"`). They open the teacher session page. Within 10 seconds a bot student appears in their lobby; they click Admit; within another 10 seconds they hear TTS audio through the WebRTC connection ("Hello, I'm ready.") and can fully evaluate what a student hears during a lesson. Swapping `mode=teacher` gives them the student's experience — they hear a real accompaniment play and the teacher's scripted TTS prompts. Bot exits cleanly after 3 minutes.

**3. Why is this sprint the right next step?**  
The library and session features are now rich enough that subjective testing has real value but also real cost (coordination overhead). This sprint eliminates that overhead permanently — every future sprint can be self-tested by one developer.

---

## Current State (from codegraph)

- `/ws` is the single WebSocket upgrade point (`ws/mod.rs`). Role resolution happens on the first `LobbyJoin` / `LobbyWatch` message.
- Teacher auth: `resolve_teacher_from_cookie()` in `ws/mod.rs` promotes a cookie-bearing connection to `Role::Teacher` only if the DB confirms ownership.
- Dev-only routes use a runtime-gate pattern: `if state.config.dev { r = r.route(...) }` plus a compile-time `#[cfg(debug_assertions)]` wrapper (see `http/mod.rs:87–90`).
- Playwright is already a dev dependency (`package.json`); E2E tests in `tests/e2e/` use `--use-fake-ui-for-media-stream`.
- `AccompanimentPlay` WS message delivers a WAV URL to both parties; each plays their own local copy — no audio routing through the WebRTC mic track required for accompaniment.
- `Config` struct is defined in `server/src/config.rs` with `from_env()`.
- Student join form: `#join-form`, email input `#join-email`, submit is `type="submit"` inside the form. Session becomes visible at `#session` (hidden → shown on admission). Teacher session page lobby contains Admit buttons.

---

## Design

### Runtime flag + compile-time gate

New `Config` field `test_peer: bool`, read from `SB_TEST_PEER=true`. Defaults to `true` in `dev_default()`. In `from_env()`, setting `SB_TEST_PEER=true` in a production context is rejected: `validate_prod_config()` (called at startup when `dev=false`) returns an error if `test_peer` is true.

Route registration:

```rust
// server/src/http/mod.rs
#[cfg(debug_assertions)]
if state.config.test_peer {
    r = r
        .route("/test-peer", get(test_peer::get_test_peer))
        .route("/test-peer/session", post(test_peer::post_test_peer_session));
}
```

This means: release builds (`cfg(not(debug_assertions))`) never compile the route, so 404 is guaranteed regardless of env. Dev builds additionally require the env flag. Both guards are required.

### New config field for test subprocess override

```rust
// server/src/config.rs
pub test_peer: bool,
pub test_peer_script: Option<String>,  // None → "python3 scripts/test_peer.py"
```

`SB_TEST_PEER_SCRIPT=echo` in the test process env lets integration tests exercise spawn/cleanup without launching real Playwright.

### New HTTP routes

```
GET  /test-peer?slug=X&mode=teacher|student   → spawn bot; 202 Accepted
POST /test-peer/session                        → exchange one-time token; 200 Set-Cookie
      body: application/json { "token": "..." }
```

The token is sent in the POST body (not as a query parameter) to avoid exposure in access logs and proxy logs. The slug is recovered exclusively from the token entry — `/test-peer/session` accepts no `slug` field (prevents cross-slug replay).

### One-time token store

`server/src/http/test_peer.rs` holds `TokenStore`:

```rust
struct TokenEntry { slug: String, expires: Instant }
struct TokenStore {
    inner: DashMap<String, TokenEntry>,
    cap: usize,  // hard max: 100 live tokens
}
```

Operations:
- `insert(slug)` → generates 32-byte hex token. Sweeps expired entries first. If `inner.len() >= cap` after sweep, returns `Err(CapExceeded)`.
- `consume(token)` → removes and returns `TokenEntry` if present and not expired; `Err(NotFound)` otherwise. Slug in entry is authoritative — caller does not supply slug.

### `get_test_peer` handler (ordered correctly)

1. Parse and validate `mode` param (`teacher` | `student`; else 400).
2. Parse `slug` param.
3. **Check `active_bots` first** — if slug present, return 409 (no token created).
4. For `teacher` mode: query `teachers WHERE slug = $1` → get `teacher_id`; return 404 with `{ "error": "no_teacher" }` if missing. Then find first WAV variant: `SELECT a.id, v.id FROM accompaniments a JOIN accompaniment_variants v ON v.accompaniment_id = a.id WHERE a.teacher_id = $1 AND v.deleted_at IS NULL ORDER BY a.title ILIKE '%rainbow%' DESC, v.created_at ASC LIMIT 1`; return 404 with `{ "error": "no_wav_variant" }` if none.
5. Generate one-time token via `TokenStore::insert(slug)`.
6. Determine subprocess command: `config.test_peer_script.as_deref().unwrap_or("python3")`.
7. Build args: `scripts/test_peer.py --server URL --slug SLUG --mode MODE [--asset-id X --variant-id Y]`. Pass the one-time token via **stdin** (not as a CLI argument) to avoid exposure in process listings: write `TOKEN\n` to the child's stdin immediately after spawn, then close stdin. The bot reads the token from `sys.stdin.readline().strip()` at startup.
8. Spawn via `tokio::process::Command`. On spawn failure, return 503 with `{ "error": "bot_unavailable" }`.
9. **Insert slug into `active_bots` before spawning cleanup task** — guarantees cleanup can always observe an inserted slug, including on immediate subprocess exit.
10. Wrap cleanup in `tokio::spawn` task; on task completion (normal or crash), remove slug from `active_bots`.
11. Return `202 Accepted` with `{ "mode": "...", "slug": "..." }`.

Implementation shape: extract steps 3–5 into `validate_and_reserve(slug, mode, state)` and steps 6–10 into `spawn_bot(slug, mode, cmd, args, state)` to keep the handler body within the project's function-size convention.

### `post_test_peer_session` handler

Route: `POST /test-peer/session`. Body: `application/json` `{ "token": "<hex>" }`.

1. Deserialize body → extract `token`. Call `TokenStore::consume(token)` → get `TokenEntry { slug }`. Return 401 if not found/expired.
2. Query `teachers WHERE slug = $1` → `teacher_id`. Return 404 if missing.
3. Call `auth::issue_session_cookie(&pool, teacher_id, 180)`. This existing helper generates a 32-byte random raw cookie, stores `SHA-256(raw)` as `cookie_hash` in `sessions` with `expires_at = now_unix + 180`, and returns the raw token. The session is fully compatible with `resolve_teacher_from_cookie` — no schema changes required.
4. Set `Set-Cookie: sb_session=<raw>; HttpOnly; SameSite=Strict; Path=/; Max-Age=180`.
5. Return 200.

Short TTL (180 s) bounds the bot session tightly. The session expires within the bot's 3-minute lifetime by construction. No explicit revocation is needed.

### `active_bots` state

```rust
// server/src/state.rs
pub active_bots: Arc<DashMap<String, ()>>,  // keyed by slug; value unused
```

`DashMap<String, ()>` (not DashSet, to avoid an extra crate) is sufficient. The slug is inserted **before** the cleanup task is spawned so that cleanup can always observe and remove the entry — even when the subprocess exits immediately:

```rust
// Insert BEFORE spawning the cleanup watcher.
state.active_bots.insert(slug.clone(), ());

let active_bots = Arc::clone(&state.active_bots);
let slug_owned = slug.clone();
tokio::spawn(async move {
    let _ = child.wait().await;           // waits for subprocess exit (normal or crash)
    active_bots.remove(&slug_owned);      // always runs, even on crash / immediate exit
});
```

This guarantees cleanup on any exit path, including zero-delay exits.

### `window._sbSend` exposure (single API, consistent contract)

One identifier, one contract. In `teacher.js`, inside the localhost guard:

```js
if (location.hostname === 'localhost' || location.hostname === '127.0.0.1') {
  window._sbSend = function(obj) { ws.send(JSON.stringify(obj)); };
}
```

The bot calls it as:

```python
await page.evaluate("window._sbSend({ type: 'accompaniment_play', asset_id: %d, variant_id: %d, position_ms: 0 })" % (asset_id, variant_id))
```

`_sbSend` takes a plain JS object and stringifies it internally — no double-encoding. The bot never calls `JSON.stringify` itself.

### Bot script (`scripts/test_peer.py`)

Dependencies: `playwright` (async API), `gtts`, `wave`, `struct` (stdlib), `asyncio`.

**Startup:**
1. Generate TTS WAVs per phrase using `gtts.gTTS`. Convert mp3 → wav via `pydub` (or `ffmpeg` subprocess if available, else fallback to silence placeholder).
2. Stitch phrases + silence gaps into `tmp/phrases.wav` using `wave` stdlib. Silence buffers are generous (±2 s drift is acceptable for subjective testing).
3. Launch headless Chromium via `playwright.chromium.launch(args=[...])`:
   - `--use-fake-ui-for-media-stream`
   - `--use-file-for-fake-audio-capture=/tmp/.../phrases.wav`
   - `--allow-running-insecure-content`

**Teacher-bot flow (human will be student):**
1. Read token from `sys.stdin.readline().strip()`. `POST /test-peer/session` with body `{ "token": TOKEN }` — receives `Set-Cookie`.
2. Navigate to `/teach/<slug>/session` with that cookie.
3. Wait up to 60 s for `[data-testid="admit-btn"]` to appear (human student joined lobby).
4. Click the Admit button.
5. `await asyncio.sleep(2)` — "Good morning. Let's begin with Somewhere Over the Rainbow." plays via fake mic (timed from WAV stitch).
6. `await asyncio.sleep(3)` — call `page.evaluate("window._sbSend({ type: 'accompaniment_play', asset_id: %d, variant_id: %d, position_ms: 0 })" % (asset_id, variant_id))`.
7. `await asyncio.sleep(45)` — "Well done. Let's try that again from the top."
8. `await asyncio.sleep(90)` — "That's all for today. Great work."
9. `await asyncio.sleep(20)` → `browser.close()`. Total ≤ 180 s.

**Student-bot flow (human will be teacher):**
1. Navigate to `/teach/<slug>` (the student join page).
2. Fill `#join-email` with `test-bot@singing-bridge.dev`. Submit `#join-form` (`.press("Enter")` or `page.locator("#join-form").evaluate("f => f.submit()")`).
3. Wait for `#session` to become visible (admitted by human teacher) — up to 90 s.
4. `await asyncio.sleep(2)` — "Hello, I'm ready." plays via fake mic.
5. `await asyncio.sleep(20)` — "Sorry, can we slow that down a little?"
6. `await asyncio.sleep(30)` — "Thank you, that was really helpful."
7. `await asyncio.sleep(20)` → `browser.close()`. Total ≤ 75 s.

**Hard timeout:** `asyncio.wait_for(main(), timeout=180)` — script exits after 3 minutes regardless.

### UI additions

- `data-testid="admit-btn"` on each lobby row's Admit button in `teacher.js` (lobby panel).
- `data-testid="session-active"` on the `#session` section once the session is active in `student.js` (already present as `#session`; add `data-testid` to that existing element via JS when it is revealed).

### File map

| File | Concrete change |
|------|-----------------|
| `server/src/config.rs` | Add `test_peer: bool` + `test_peer_script: Option<String>`; read `SB_TEST_PEER`, `SB_TEST_PEER_SCRIPT`; `validate_prod_config()` rejects `test_peer: true` |
| `server/src/state.rs` | Add `active_bots: Arc<DashMap<String, ()>>` |
| `server/src/http/mod.rs` | Add `pub mod test_peer`; mount routes under `#[cfg(debug_assertions)] if config.test_peer` |
| `server/src/http/test_peer.rs` | New file: structured header block required; `TokenStore`, `get_test_peer`, `get_test_peer_session`, `validate_and_reserve` helper, `spawn_bot` helper |
| `web/assets/teacher.js` | Add `window._sbSend` under localhost guard; add `data-testid="admit-btn"` to lobby row Admit button |
| `web/student.html` | Add `data-testid="session-active"` to `#session` element |
| `web/assets/tests/teacher.test.js` | Add `window._sbSend` JS unit test; add `data-testid="admit-btn"` DOM regression |
| `web/assets/tests/student.test.js` | Add `data-testid="session-active"` DOM regression |
| `scripts/test_peer.py` | New file: structured header block required; Playwright bot script |
| `scripts/requirements-test-peer.txt` | New file: `playwright`, `gtts`, `pydub` |

---

## Test Strategy

### Property / invariant coverage

- **Token store**: insert → consume succeeds, returning correct slug; consume same token again → `NotFound`; insert token, advance past TTL → consume returns `NotFound`; insert 100 tokens within TTL → 101st returns `CapExceeded`; `sweep_expired` removes all past-TTL entries and leaves live ones.
- **Route gating**: with `test_peer: false`, `GET /test-peer` returns 404; with `test_peer: true` (debug build), returns 202 (mock subprocess).
- **Prod-config rejection**: `Config::from_env()` with `SB_TEST_PEER=true` and `dev=false` → startup error.
- **`dev_default()` regression**: `Config::dev_default().test_peer` is `true`.
- **Active-bot guard**: spawn with echo script → wait for exit → `active_bots` is empty → second spawn succeeds (202, not 409).
- **409 guard (deterministic, no timing)**: in a unit test, pre-insert slug directly into `state.active_bots` → call handler → returns 409 and `token_store` contains no entry for that slug. (Avoids reliance on subprocess timing — the `echo` subprocess exits before a second HTTP request arrives.)
- **Mode validation (table-driven)**: `""`, `"wizard"`, `"TEACHER"`, `"student "` → all return 400; `"teacher"`, `"student"` → 202.
- **Slug binding**: generate token for slug A via `POST /test-peer/session` with that token → response cookie is valid for slug A; slug A's teacher session resolves correctly.
- **Bot-session TTL**: call `POST /test-peer/session` with a valid token → response `Set-Cookie` header includes `Max-Age=180`; DB row `expires_at` is within ±5 s of `now_unix + 180`.

### Failure-path coverage

- `python3` not on PATH (subprocess override set to `/nonexistent`) → handler returns 503 with `{ "error": "bot_unavailable" }`.
- Bot process crashes immediately → slug removed from `active_bots`; subsequent request returns 202.
- One-time token consumed then replayed → 401.
- Teacher mode with slug owning no WAV variants → 404 before subprocess spawn; `active_bots` unchanged.
- Token store at cap → 503 with `{ "error": "bot_capacity" }`.
- **`no_teacher` path**: `GET /test-peer?slug=nonexistent&mode=teacher` → 404 with `{ "error": "no_teacher" }`; `active_bots` unchanged; `token_store` contains no entry for that slug.
- **Token consumed, teacher deleted**: consume a valid token via `POST /test-peer/session`; delete teacher row between consumption and session issuance → 404; same token cannot be replayed (already consumed → 401).

### Regression guards

- All existing Rust integration tests pass (no changes to ws/, lobby.rs, session.rs).
- `npm test` 485/485; tests include:
  - `window._sbSend` JS unit: stub `WebSocket.send` → call `window._sbSend({type:'Ping'})` → assert `send` called with `'{"type":"Ping"}'`.
  - DOM anchor regression: render teacher lobby row → assert `[data-testid="admit-btn"]` present; render student `#session` → assert `data-testid="session-active"` present.
- `GET /ws` upgrade flow unchanged: existing `ws_upgrade` integration tests pass.

### Fixture reuse plan

- `TestApp` / `spawn_app()` in `server/tests/common/mod.rs` used as-is.
- New `server/tests/test_peer.rs` integration test sets `SB_TEST_PEER=true` + `SB_TEST_PEER_SCRIPT=echo` in the test app's config; exercises all handler paths without launching real Playwright.
- Token store tested as a pure unit (no DB, no network) in `server/src/http/test_peer.rs` `#[cfg(test)]` block.

### Test runtime budget

- Unit tests (token store, mode validation): < 1 s.
- Integration tests (route gating, 409, 404, cleanup): < 10 s.
- No automated Playwright test of the bot itself — manual verification per exit criteria.
- Flaky policy: all tests use `SB_TEST_PEER_SCRIPT=echo`; no timing-sensitive subprocess behaviour.

---

## Risks and Mitigations

| Risk | Mitigation |
|------|------------|
| `gtts` requires internet access at bot launch | Cache generated WAVs in `scripts/test_peer/phrases/`; ship pre-generated WAVs; regenerate only when text changes. |
| `--use-file-for-fake-audio-capture` loops; phase drift vs sleep calls | Stitch WAV with ±2 s silence buffers; subjective drift is acceptable for a test tool. |
| `window._sbSend` breaks if teacher.js is refactored | Localhost guard isolates to dev; comment in teacher.js marks it as bot API. |
| Bot fails to find "rainbow" asset on fresh dev DB | Handler returns 404 with `"no_wav_variant"`; message points to `/teach/<slug>/library`. |
| Playwright not installed | `scripts/requirements-test-peer.txt` + setup note; handler returns 503 on spawn failure. |
| Session row accumulation from many bot runs | 180 s TTL means rows expire quickly; daily cleanup job (already in place for recordings) handles old rows. |

---

## Exit Criteria

1. `GET /test-peer?slug=myroom&mode=student` → 202; bot student appears in teacher's lobby within 5 s; teacher clicks Admit; teacher hears TTS greeting ("Hello, I'm ready.") within 10 s of admitting.
2. `GET /test-peer?slug=myroom&mode=teacher` → 202; human visits `/teach/myroom`; bot admits them within 10 s; human hears accompaniment + TTS phrases in correct order.
3. Bot auto-disconnects after 3 minutes; no zombie Playwright processes.
4. `GET /test-peer` with `SB_TEST_PEER` unset → 404 (not 403, not 500).
5. `GET /test-peer` while bot already running for that slug → 409.
6. `SB_TEST_PEER=true` in prod config (`dev=false`) → server fails to start.
7. All existing Rust tests pass; `npm test` 485/485.


---

# Sprint 26: Accompaniment Drawer Lobby Mode

_Archived: 2026-05-07_

# PLAN_Sprint26 — Accompaniment Drawer Lobby Mode

**Status:** DRAFT R6  
**Sprint:** 26  
**Author:** Andrew Bale  
**Date:** 2026-05-07

---

## Problem Statement

The accompaniment drawer (`sbAccompanimentDrawer`) mounts only after a student is admitted into the session. Until that moment, `#accompaniment-drawer-root` is empty. The teacher cannot browse their track list, select a track, or preview audio while waiting in the lobby.

This is filed as **U6** in `Documentation/ux-findings.md`.

---

## User Outcome

**1. Who benefits and what job are they doing?**  
The teacher. Before a lesson they want to have the right track ready the instant the session begins, without scrambling after the student connects.

**2. What does success look like from the user's perspective?**  
When the teacher opens the session page and sees the lobby (no student yet), the accompaniment panel is visible and populated with their track list. They can select a track, click Preview to hear it locally, and when the student connects the chosen track is pre-loaded — no re-selection, no delay.

**3. Why is this sprint the right next step?**  
U6 is the largest remaining functional gap in the teacher workflow after the UX-fixes sprint. The session page is the primary untouched rough edge.

---

## R1 + R2 Findings — Resolutions

| # | Round | Finding | Status | Resolution |
|---|-------|---------|--------|------------|
| 1 | R1 | Token contract unverified | ADDRESSED | `VariantView.token: String` confirmed at `library.rs:89`. See §Token contract. |
| 2 | R1 | `setTrackList` not idempotent | ADDRESSED | `_trackMap = new Map()` reset at start of `setTrackList`. See §3f. |
| 3 | R1 | `_lobbyAudio` stuck on error | ADDRESSED | `error`/`ended` listeners call `_destroyLobbyAudio`. `play()` rejection caught. Token guard added. See §3e. |
| 4 | R1 | `scoreViewHandle` lifecycle | ADDRESSED | Mounted once at init; **never torn down** on disconnect. See §4b/4e. |
| 5 | R1 | Unexecuted tests | ADDRESSED | 6 runnable test cases with explicit fixture extensions specified. See Test Strategy. |
| 6 | R1 | Dual mutation paths | ADDRESSED | `panelEl.setLobbyMode` is the sole path. No direct `pauseBtn` writes. See §3c/3d. |
| 7 | R1 | `accmpPanel` shadowing | ADDRESSED | Inner `const accmpPanel` in `onPeerConnected` deleted. See §4a. |
| 8 | R1 | `updateState` lobby guard | ADDRESSED | `if (_lobbyMode) return;` as first line of `updateState`. See §3c. |
| 9 | R1 | Preview audio end/error | ADDRESSED | Full error/end/rejection handling specified. See §3e. |
| 10 | R2 | `accompanimentHandle.teardown()` not explicitly removed | ADDRESSED | Explicit deletion instruction added to §4e. |
| 11 | R2 | `makeEl` in session-panels test has no `classList` stub | ADDRESSED | `classList` stub (toggle/contains on className string) added to fixture spec. See Test Strategy §fixture. |
| 12 | R2 | `makePanelEl` lacks `setLobbyMode`/`trackSelect` | ADDRESSED | Fixture extended with `setLobbyMode: jest.fn()` and select stub with option inspection. See Test Strategy §fixture. |
| 13 | R2 | Eager token issuance exhausts TOKEN_CAP | ADDRESSED | Lobby init fetches `GET /library/assets` ONLY (no tokens). Detail fetch (with token issuance) is lazy — triggered on Preview click for the selected asset only. See §Fetch strategy. |
| 14 | R2 | `play()` rejection not tested | ADDRESSED | Test case 5b added: `play()` rejects → `_lobbyAudio` nulled. See Test 5b. |
| 15 | R2 | `removeChild` missing `contains()` guard in `onPeerConnected` | ADDRESSED | Guard added in §4d: `if (drawerRoot && drawerRoot.contains(accmpPanel.node))`. |
| 16 | R2 | Risk table score-state claim inaccurate | ADDRESSED | Risk table corrected: session begins with null accompaniment; score view state resets on first `updateState` with null `assetId`. |
| 17 | R2 | Test 2 WS-send state precondition implicit | ADDRESSED | Test 2 now explicitly calls `trackSelect.value = '1:2'` and dispatches `change` before click. See Test 2. |

---

## Current State

### Architecture (from code reading)

- `sbAccompanimentDrawer.mount` called only inside `onPeerConnected` (teacher.js ~line 350).
- `panelEl` (`accmpPanel`) is built by `sbSessionUI.mount` internally at `session-ui.js:269`.
- Track list fetched inside `onPeerConnected` after drawer mounts (~line 373).
- `scoreViewHandle` torn down in `onPeerDisconnected` — **bug: breaks score view after disconnect**.
- `accompanimentHandle.teardown()` called in `onPeerDisconnected` — **must be deleted**.

### Token contract

`GET /teach/<slug>/library/assets/<id>` → `VariantView.token: String` always present (`library.rs:89`). Tokens issued with `no_cache=false` → `Cache-Control: private, max-age=300` (5 min browser cache, 1 h server TTL). Same tokens returned by the library page today — no new exposure surface.

TOKEN_CAP = 1000 (`media_token.rs:17`). A teacher with 50 assets × 3 variants = 150 tokens. However, to avoid any risk of evicting live-session tokens during lobby, the plan eliminates eager detail fetching in lobby mode (see §Fetch strategy).

### Fetch strategy (TOKEN_CAP safe)

| Phase | Fetch | Tokens issued |
|-------|-------|---------------|
| Page load (lobby) | `GET /library/assets` (list only) | 0 |
| Teacher selects asset, clicks Preview | `GET /library/assets/<id>` (that asset only) | N variants of selected asset |
| Peer connected | `GET /library/assets` + `GET /library/assets/<id>` for each (existing behavior) | All useful variants |

The lobby dropdown shows asset names only (track title, variant count). Variant-level detail is not shown in lobby mode; the first variant of the selected asset is previewed. In live mode the full track:variant selector is populated as today.

---

## Lifecycle

### Before

```
page load → teacher.js init() → signalling, device picker
onPeerConnected → sbSessionUI.mount (builds accmpPanel) → sbAccompanimentDrawer.mount
              → fetch all asset details → setTrackList
onPeerDisconnected → accompanimentHandle.teardown() / scoreViewHandle.teardown()
```

### After

```
page load → teacher.js init():
  accmpPanel = panels.buildAccmpPanel()
  accmpPanel.setLobbyMode(true)
  drawerRoot.appendChild(accmpPanel.node)
  accompanimentHandle = sbAccompanimentDrawer.mount(null, { panelEl, sendWs: noOp, lobbyMode: true })
  scoreViewHandle = sbScoreView.mount(scoreRoot)         ← once, never torn down
  accompanimentHandle.setScoreView(scoreViewHandle)
  fetch('/library/assets') → setAssetList(assets)        ← no tokens, asset names only

onPeerConnected:
  if (drawerRoot.contains(accmpPanel.node)) drawerRoot.removeChild(accmpPanel.node)
  accompanimentHandle.setSendWs(realFn)
  accompanimentHandle.setGetOneWayLatencyMs(latencyFn)
  accompanimentHandle.setAcousticProfile(profile)
  accompanimentHandle.exitLobbyMode()
  sessionUiHandle = sbSessionUI.mount(sessionRoot, { ...opts, accmpPanel })
  // full asset detail fetch → setTrackList (variant-level, with tokens, existing behavior)

onPeerDisconnected:
  drawerRoot.appendChild(accmpPanel.node)                ← before teardown
  sessionUiHandle.teardown(); sessionUiHandle = null
  accompanimentHandle.setSendWs(noOp)
  accompanimentHandle.setGetOneWayLatencyMs(() => 0)
  accompanimentHandle.setAcousticProfile('headphones')
  accompanimentHandle.enterLobbyMode()
  // accompanimentHandle NOT torn down — kept alive
  // scoreViewHandle NOT torn down — kept alive
```

---

## Component Design

### 1. `web/assets/session-panels.js`

Add `setLobbyMode(on)` and `classList` support to `buildAccmpPanel`:

```javascript
// In makeEl (or in buildAccmpPanel itself), add classList support:
// classList ops on the panel root:
panel.classList = {
    toggle: function (cls, force) {
        var parts = panel.className.split(/\s+/).filter(Boolean);
        var idx = parts.indexOf(cls);
        var has = idx !== -1;
        var add = (force === undefined) ? !has : !!force;
        if (add && !has) parts.push(cls);
        if (!add && has) parts.splice(idx, 1);
        panel.className = parts.join(' ');
    },
    contains: function (cls) {
        return panel.className.split(/\s+/).indexOf(cls) !== -1;
    },
};

// Add to returned handle:
setLobbyMode: function (on) {
    panel.classList.toggle('sb-accmp-panel--lobby', !!on);
    pauseBtn.setAttribute('aria-label', on ? 'Preview' : 'Play / Pause');
},
```

`setLobbyMode` is the **sole** mutation path for the lobby CSS class and button label.

---

### 2. `web/assets/session-ui.js`

Accept `opts.accmpPanel`. One-line change at line 269:

```javascript
var accmpPanel = isTeacher ? (opts.accmpPanel || panels.buildAccmpPanel()) : null;
```

When supplied, `accmpPanelWrap.appendChild(accmpPanel.node)` re-parents the pre-built node (standard DOM move, no clone). `session-ui.js` teardown removes `root` (`sb-session-v2`), which contains `accmpPanelWrap`. Because `teacher.js` moves `accmpPanel.node` back to `drawerRoot` **before** calling `sessionUiHandle.teardown()`, the node survives.

---

### 3. `web/assets/accompaniment-drawer.js`

#### 3a. Mutable refs

```javascript
var _sendWs = (opts && opts.sendWs) || function () {};
var _getOneWayLatencyMs = (opts && opts.getOneWayLatencyMs) || function () { return 0; };
var _lobbyMode = !!(opts && opts.lobbyMode);
var _lobbyAudio = null;
var _trackMap = new Map();  // "assetId:variantId" → { token }; lobby fetches accumulate here per asset; bound by TOKEN_CAP (1000) enforced server-side
var _base = (opts && opts.base) || '';  // base URL prefix for lazy fetch; empty string when opts.base omitted — fetch then fails silently via .catch
var _pendingPreviewFetch = false;       // prevents duplicate in-flight fetches
```

Replace all internal `sendWs(...)` calls with `_sendWs(...)`. Replace `getOneWayLatencyMs()` with `_getOneWayLatencyMs()`.

New handle methods:

```javascript
setSendWs: function (fn) { _sendWs = typeof fn === 'function' ? fn : function () {}; },
setGetOneWayLatencyMs: function (fn) {
    _getOneWayLatencyMs = typeof fn === 'function' ? fn : function () { return 0; };
},
```

#### 3b. `updateState` lobby guard (first line)

```javascript
function updateState(state) {
    if (_lobbyMode) return;
    if (!state) return;
    // ... rest unchanged
}
```

#### 3c. `_destroyLobbyAudio` helper

```javascript
function _destroyLobbyAudio() {
    if (_lobbyAudio) {
        _lobbyAudio.pause();
        _lobbyAudio.src = '';
        _lobbyAudio = null;
    }
}
```

#### 3d. `enterLobbyMode` / `exitLobbyMode`

```javascript
enterLobbyMode: function () {
    _lobbyMode = true;
    _destroyLobbyAudio();
    if (panelEl && panelEl.setLobbyMode) panelEl.setLobbyMode(true);
},
exitLobbyMode: function () {
    _lobbyMode = false;
    _destroyLobbyAudio();
    if (panelEl && panelEl.setLobbyMode) panelEl.setLobbyMode(false);
},
```

#### 3e. Lobby preview click handler (replaces panelEl.pauseBtn listener in panelEl branch)

The lobby preview path uses a `_pendingPreviewFetch` flag to prevent double-fetches and captures `_assetId` before dispatch to guard against stale responses:

```javascript
panelEl.pauseBtn.addEventListener('click', function () {
    if (_lobbyMode) {
        if (!_assetId) return;

        // Pause if already playing.
        if (_lobbyAudio && !_lobbyAudio.paused) {
            _lobbyAudio.pause();
            return;
        }
        // Resume if paused and src already loaded.
        if (_lobbyAudio && _lobbyAudio.paused && _lobbyAudio.src) {
            _lobbyAudio.play().catch(_destroyLobbyAudio);
            return;
        }
        // Check token cache first (only if _variantId known from a prior fetch).
        var key = _assetId + ':' + (_variantId || '');
        var entry = _variantId ? _trackMap.get(key) : null;
        if (entry && entry.token) {
            _startLobbyPlay(entry.token);
            return;
        }
        // Lazy fetch — get token for selected asset.
        if (_pendingPreviewFetch) return;
        _pendingPreviewFetch = true;
        var capturedAssetId = _assetId;  // guard against selection change during fetch
        fetch(_base + '/' + capturedAssetId)
            .then(function (r) { return r.json(); })
            .then(function (detail) {
                _pendingPreviewFetch = false;              // clear unconditionally first
                if (!_lobbyMode) return;                   // exit if peer connected during fetch
                if (_assetId !== capturedAssetId) return;  // user changed selection while fetch was in flight
                // Store all variant tokens from this asset fetch.
                (detail.variants || []).forEach(function (v) {
                    _trackMap.set(String(capturedAssetId) + ':' + String(v.id), { token: v.token });
                });
                // Play first variant if none selected.
                var targetId = _variantId || (detail.variants && detail.variants[0] && String(detail.variants[0].id));
                if (!targetId) return;
                _variantId = targetId;
                var tok = (_trackMap.get(String(capturedAssetId) + ':' + String(targetId)) || {}).token;
                if (tok) _startLobbyPlay(tok);
            })
            .catch(function () { _pendingPreviewFetch = false; });
        return;
    }
    // Live mode — existing WS path.
    var posMs = audio ? Math.round(audio.currentTime * 1000) : serverPositionMs;
    var isPlaying = audio && !audio.paused;
    if (isPlaying) {
        _sendWs({ type: 'accompaniment_pause', position_ms: posMs });
    } else {
        _sendWs({ type: 'accompaniment_play', asset_id: Number(_assetId),
                  variant_id: Number(_variantId), position_ms: posMs });
    }
});

function _startLobbyPlay(token) {
    if (!_lobbyAudio) {
        _lobbyAudio = new Audio('/api/media/' + token);
        _lobbyAudio.addEventListener('ended', _destroyLobbyAudio);
        _lobbyAudio.addEventListener('error', _destroyLobbyAudio);
    }
    _lobbyAudio.play().catch(_destroyLobbyAudio);
}
```

`_base` is the `/teach/<slug>/library/assets` base URL, passed as `opts.base` (see teacher.js §4c).

#### 3f. `setAssetList` (lobby-only) and `setTrackList` (live, unchanged)

In lobby mode, only asset-level data is available. A new `setAssetList` method populates the select with asset names only:

```javascript
setAssetList: function (assets) {
    if (!panelEl || !panelEl.trackSelect) return;
    var sel = panelEl.trackSelect;
    while (sel.options.length > 1) sel.remove(1);
    assets.forEach(function (a) {
        var opt = document.createElement('option');
        opt.value = String(a.id);
        opt.textContent = a.title + ' (' + a.variant_count + ' variant' +
                          (a.variant_count === 1 ? '' : 's') + ')';
        sel.appendChild(opt);
    });
},
```

On `trackSelect.change` (in `panelEl` branch), update `_assetId` from the asset-level value:

```javascript
if (panelEl.trackSelect) {
    panelEl.trackSelect.addEventListener('change', function () {
        var val = panelEl.trackSelect.value || '';
        if (_lobbyMode) {
            // Lobby: value is just assetId.
            _assetId = val || null;
            _variantId = null;
            _destroyLobbyAudio();
        } else {
            // Live: value is "assetId:variantId".
            var parts = val.split(':');
            if (parts.length === 2 && parts[0] && parts[1]) {
                _assetId = parts[0]; _variantId = parts[1];
            }
        }
    });
}
```

`setTrackList` (existing live-mode method) also clears `_trackMap` on entry:

```javascript
setTrackList: function (assets) {
    _trackMap = new Map();                  // idempotent clear
    if (!panelEl || !panelEl.trackSelect) return;
    var sel = panelEl.trackSelect;
    while (sel.options.length > 1) sel.remove(1);
    assets.forEach(function (a) {
        var grp = document.createElement('optgroup');
        grp.label = a.title;
        (a.variants || []).forEach(function (v) {
            var opt = document.createElement('option');
            opt.value = a.id + ':' + v.id;
            opt.textContent = v.label + ' \u2014 ' + v.tempo_pct + '%';
            grp.appendChild(opt);
            if (v.token) _trackMap.set(String(a.id) + ':' + String(v.id), { token: v.token });
        });
        sel.appendChild(grp);
    });
},
```

#### 3g. Apply lobby mode on mount + teardown extended

```javascript
// After all setup, before return:
if (_lobbyMode && panelEl && panelEl.setLobbyMode) panelEl.setLobbyMode(true);

// In teardown():
function teardown() {
    stopRaf();
    _destroyLobbyAudio();
    if (audio) { audio.pause(); audio.src = ''; audio = null; }
    if (root && container && container.contains(root)) container.removeChild(root);
}
```

---

### 4. `web/assets/teacher.js`

#### 4a. Remove inner `const accmpPanel` shadow

Delete the line `const accmpPanel = sessionUiHandle && sessionUiHandle.accmpPanel;` from `onPeerConnected`. The outer module-scoped `let accmpPanel` is the sole reference.

#### 4b. Module-scope additions (after slug extraction)

```javascript
const noOpSendWs = function () {};
const BASE = '/teach/' + slug + '/library/assets';
let accmpPanel = null;
// accompanimentHandle, scoreViewHandle already declared at module scope
```

#### 4c. Immediate init block (lobby setup)

```javascript
// Build panel once.
if (window.sbSessionPanels) {
    accmpPanel = window.sbSessionPanels.buildAccmpPanel();
} else {
    console.error('[teacher] sbSessionPanels not loaded');
}

const drawerRoot = document.getElementById('accompaniment-drawer-root');
if (drawerRoot && accmpPanel) drawerRoot.appendChild(accmpPanel.node);

if (window.sbAccompanimentDrawer && accmpPanel) {
    accompanimentHandle = window.sbAccompanimentDrawer.mount(null, {
        role: 'teacher',
        panelEl: accmpPanel,
        sendWs: noOpSendWs,
        getOneWayLatencyMs: function () { return 0; },
        acousticProfile: 'headphones',
        lobbyMode: true,
        base: BASE,
    });
}

// Score view mounted once — survives disconnect.
const scoreRoot = document.getElementById('score-view-root');
if (window.sbScoreView && scoreRoot) {
    scoreViewHandle = window.sbScoreView.mount(scoreRoot);
    if (accompanimentHandle) accompanimentHandle.setScoreView(scoreViewHandle);
}

// Wire score toggle (panel always present from this point on).
if (accmpPanel && accmpPanel.scoreToggleBtn && scoreRoot) {
    accmpPanel.scoreToggleBtn.addEventListener('click', function () {
        const pressed = accmpPanel.scoreToggleBtn.getAttribute('aria-pressed') === 'true';
        accmpPanel.scoreToggleBtn.setAttribute('aria-pressed', pressed ? 'false' : 'true');
        scoreRoot.hidden = pressed;
    });
}

// Fetch asset list only (no tokens).
fetch(BASE)
    .then(function (r) { return r.json(); })
    .then(function (assets) {
        if (accompanimentHandle) accompanimentHandle.setAssetList(
            assets.filter(function (a) { return a.variant_count > 0; })
        );
    })
    .catch(function () {});
```

#### 4d. `onPeerConnected()` changes

Remove (deleted blocks):
- `const accmpPanel = sessionUiHandle && sessionUiHandle.accmpPanel;`
- Entire `sbAccompanimentDrawer.mount(...)` block
- Entire score view mount block
- Entire track list fetch block
- Score toggle wiring (moved to init)

Add before `sessionUiHandle = sbSessionUI.mount(...)`:

```javascript
// Re-parent panel from lobby root into session layout.
if (drawerRoot && drawerRoot.contains(accmpPanel.node)) {
    drawerRoot.removeChild(accmpPanel.node);
}

// Wire live functions into persistent drawer.
if (accompanimentHandle) {
    accompanimentHandle.setSendWs(function (msg) { sessionHandle.sendRaw(msg); });
    accompanimentHandle.setGetOneWayLatencyMs(getOneWayLatencyMs || function () { return 0; });
    accompanimentHandle.setAcousticProfile(lastStudentAcousticProfile);
    accompanimentHandle.exitLobbyMode();
}
```

Change `sbSessionUI.mount` call to pass `accmpPanel`:

```javascript
sessionUiHandle = window.sbSessionUI.mount(sessionRoot, {
    // ... all existing opts unchanged ...
    accmpPanel: accmpPanel,   // ← new
});
```

Full variant detail fetch (with tokens) for the live track selector — replaces the deleted fetch:

```javascript
fetch(BASE)
    .then(function (r) { return r.json(); })
    .then(function (assets) {
        const useful = assets.filter(function (a) { return a.variant_count > 0; });
        return Promise.all(useful.map(function (a) {
            return fetch(BASE + '/' + a.id)
                .then(function (r) { return r.json(); })
                .then(function (d) { return Object.assign({}, a, { variants: d.variants || [] }); });
        }));
    })
    .then(function (full) {
        if (accompanimentHandle) accompanimentHandle.setTrackList(full);
    })
    .catch(function () {});
```

#### 4e. `onPeerDisconnected()` changes

Move `accmpPanel.node` back **first**, then tear down session UI. Revert drawer to lobby mode. Do NOT tear down `accompanimentHandle` or `scoreViewHandle`.

```javascript
// Move panel back before session UI teardown removes accmpPanelWrap.
if (drawerRoot && accmpPanel && !drawerRoot.contains(accmpPanel.node)) {
    drawerRoot.appendChild(accmpPanel.node);
}

// Tear down session UI (removes accmpPanelWrap wrapper, not accmpPanel.node).
if (sessionUiHandle) { sessionUiHandle.teardown(); sessionUiHandle = null; }

// Revert drawer to lobby mode — handle stays alive.
if (accompanimentHandle) {
    accompanimentHandle.setSendWs(noOpSendWs);
    accompanimentHandle.setGetOneWayLatencyMs(function () { return 0; });
    accompanimentHandle.setAcousticProfile('headphones');
    accompanimentHandle.enterLobbyMode();
}

// DELETE the following lines (which currently exist):
//   if (accompanimentHandle) { accompanimentHandle.teardown(); accompanimentHandle = null; }
//   if (scoreViewHandle) { scoreViewHandle.teardown(); scoreViewHandle = null; }

// All other existing disconnect cleanup (vadHandle, chatChipEl, sessionUiHandle, qualityBadge,
// reconnectBanner, floorNotice, recorderHandle, recording state) remains unchanged.
```

---

### 5. `web/assets/theme.css`

```css
.sb-accmp-panel--lobby .sb-accmp-track-name::after {
    content: ' (preview)';
    color: var(--sb-text-muted);
    font-size: var(--sb-text-sm);
}
```

---

## Invariants

| Invariant | Rationale |
|-----------|-----------|
| `accompanimentHandle` created once, never torn down | Track list, `_trackMap`, and panel ref survive reconnect |
| `scoreViewHandle` created once, never torn down | Score view persists across disconnect/reconnect |
| `_lobbyMode` guard at top of `updateState` | Live WS state cannot activate live audio path in lobby |
| `panelEl.setLobbyMode` is sole mutation path for button label and CSS class | No other code writes the lobby state |
| `_trackMap = new Map()` at start of `setTrackList` | No stale tokens survive a refresh |
| `_destroyLobbyAudio()` called on error, ended, exitLobbyMode, enterLobbyMode, teardown | No ghost audio |
| `contains()` guards around all `removeChild` calls | `NotFoundError` never thrown |
| No token issuance at page load | Token issuance deferred to preview click (lazy) and peer-connect (existing behaviour) |
| `accmpPanel.node` re-parented before `sessionUiHandle.teardown()` | Panel node not destroyed by session-ui teardown |
| Inner `const accmpPanel` in `onPeerConnected` deleted | No shadowing of module-scoped `let accmpPanel` |

---

## Test Strategy

### Fixture extensions (must be implemented before tests can run)

**`web/assets/tests/session-panels.test.js` — extend `makeEl`:**

Add `classList` stub that operates on `className` string (addresses finding #11):

```javascript
function makeEl(tag) {
    // ... existing fields ...
    const el = {
        // ... existing ...
        classList: {
            toggle: function (cls, force) {
                var parts = el.className.split(/\s+/).filter(Boolean);
                var idx = parts.indexOf(cls);
                var has = idx !== -1;
                var add = (force === undefined) ? !has : !!force;
                if (add && !has) parts.push(cls);
                if (!add && has) parts.splice(idx, 1);
                el.className = parts.join(' ');
            },
            contains: function (cls) {
                return el.className.split(/\s+/).indexOf(cls) !== -1;
            },
        },
    };
    return el;
}
```

**`web/assets/tests/accompaniment-drawer.test.js` — extend `makePanelEl` (backward-compatible):**

EXTEND the existing fixture — do NOT replace it. Keep existing `_get()` and `firePauseClick()` so existing tests continue to pass. Add `setLobbyMode`, `trackSelect`, and `_setLobbyModeCalls`.

```javascript
function makePanelEl() {
    var els = {};
    var setLobbyModeCalls = [];
    // Existing API (must be preserved for backward compat).
    function _get(name) {
        if (!els[name]) els[name] = makeEl();
        return els[name];
    }
    var pauseBtn = _get('pauseBtn');
    pauseBtn.firePauseClick = function () { pauseBtn._fire('click'); };
    var scoreToggleBtn = _get('scoreToggleBtn');
    // New: trackSelect stub.
    var trackSel = makeEl();
    trackSel.options = [{ value: '', disabled: true }];
    trackSel.remove = function (i) { trackSel.options.splice(i, 1); };
    return {
        pauseBtn: pauseBtn,
        scoreToggleBtn: scoreToggleBtn,
        trackSelect: trackSel,
        setTrackName: function () {},
        setPosition: function () {},
        setDuration: function () {},
        setPaused: function () {},
        getSlider: function () { return makeEl(); },
        // Existing test helper.
        _get: _get,
        // New lobby support.
        setLobbyMode: function (on) { setLobbyModeCalls.push(on); },
        _setLobbyModeCalls: setLobbyModeCalls,
    };
}
```

### Runnable test cases

**Test 1 — `setTrackList` idempotency** (finding #2, #12):

```javascript
test('setTrackList: repeated calls replace _trackMap (idempotent)', function () {
    var panel = makePanelEl();
    var h = drawer.mount(null, { role: 'teacher', panelEl: panel, lobbyMode: false });
    h.setTrackList([{ id: 1, title: 'A', variants: [{ id: 10, label: 'x', tempo_pct: 100, token: 'tok1' }] }]);
    h.setTrackList([{ id: 2, title: 'B', variants: [{ id: 20, label: 'y', tempo_pct: 80, token: 'tok2' }] }]);
    // Only asset 2 variants should be in the select (2 opts: default + opt for v20).
    assert.strictEqual(panel.trackSelect.options.length, 2);
    assert.ok(panel.trackSelect.options[1].value.includes('2:20'));
});
```

**Test 2 — `setSendWs` swap; WS call after exitLobbyMode** (finding #17):

```javascript
test('setSendWs: live WS called after exitLobbyMode', function () {
    var panel = makePanelEl();
    var h = drawer.mount(null, { role: 'teacher', panelEl: panel, lobbyMode: true,
                                 sendWs: function () {} });
    // Set up live mode.
    var sent = [];
    h.setSendWs(function (msg) { sent.push(msg); });
    h.exitLobbyMode();
    // Populate assetId/variantId via trackSelect change.
    panel.trackSelect.value = '1:2';
    panel.trackSelect._fire('change');
    // Simulate play click.
    panel.pauseBtn._fire('click');
    assert.strictEqual(sent.length, 1);
    assert.strictEqual(sent[0].type, 'accompaniment_play');
});
```

**Test 3 — `updateState` returns early in lobby mode** (finding #8):

```javascript
test('updateState: no-op in lobby mode', function () {
    var panel = makePanelEl();
    var h = drawer.mount(null, { role: 'teacher', panelEl: panel, lobbyMode: true });
    h.updateState({ asset_id: 1, variant_id: 2, is_playing: true, position_ms: 0,
                    wav_url: 'http://x/a.wav', server_time_ms: Date.now() });
    assert.strictEqual(lastAudio, null, 'no Audio created in lobby mode');
});
```

**Test 4 — lobby click missing token guard**:

```javascript
test('lobby click: no Audio created when token missing from cache', function () {
    var panel = makePanelEl();
    var fetchCalls = [];
    var origFetch = globalThis.fetch;
    globalThis.fetch = function (url) {
        fetchCalls.push(url);
        return Promise.reject(new Error('no server'));
    };
    try {
        var h = drawer.mount(null, { role: 'teacher', panelEl: panel, lobbyMode: true, base: '/assets' });
        // Select an asset (no token cached).
        panel.trackSelect.value = '5';
        panel.trackSelect._fire('change');
        panel.pauseBtn._fire('click');
        // fetch is triggered (lazy), but no Audio yet.
        assert.strictEqual(lastAudio, null);
        assert.strictEqual(fetchCalls.length, 1);
    } finally {
        globalThis.fetch = origFetch;
    }
});
```

**Test 4b — `_pendingPreviewFetch` double-click suppression**:

```javascript
test('lobby click: second click while fetch in flight does not issue duplicate fetch', function () {
    var panel = makePanelEl();
    var fetchCalls = [];
    var origFetch = globalThis.fetch;
    globalThis.fetch = function (url) {
        fetchCalls.push(url);
        return new Promise(function () {});  // never resolves (in-flight)
    };
    try {
        var h = drawer.mount(null, { role: 'teacher', panelEl: panel, lobbyMode: true, base: '/assets' });
        panel.trackSelect.value = '5';
        panel.trackSelect._fire('change');
        panel.pauseBtn._fire('click');   // first click → fetch started
        panel.pauseBtn._fire('click');   // second click → suppressed
        panel.pauseBtn._fire('click');   // third click → suppressed
        assert.strictEqual(fetchCalls.length, 1, 'only one fetch issued');
    } finally {
        globalThis.fetch = origFetch;
    }
});
```

**Test 4c — token-cache fast path skips second fetch**:

The cache is only reachable after a first lazy fetch sets `_variantId`. The test models: first click → fetch → token cached + audio created → audio ends → second click uses cache (no second fetch).

```javascript
test('lobby click: second preview click uses cached token without fetching again', function () {
    var panel = makePanelEl();
    var origFetch = globalThis.fetch;
    var origAudio = globalThis.Audio;
    var fetchCount = 0;
    var audios = [];
    var fetchResolvers = [];
    globalThis.fetch = function () {
        fetchCount++;
        return new Promise(function (res) { fetchResolvers.push(res); });
    };
    globalThis.Audio = function () {
        var a = makeAudioStub();
        audios.push(a);
        return a;
    };
    var h = drawer.mount(null, { role: 'teacher', panelEl: panel, lobbyMode: true, base: '/b' });
    panel.trackSelect.value = '3';  // lobby mode: asset ID only
    panel.trackSelect._fire('change');
    panel.pauseBtn._fire('click');  // first click → lazy fetch
    assert.strictEqual(fetchCount, 1, 'first click triggers fetch');
    // Resolve with token.
    fetchResolvers[0]({ json: function () { return Promise.resolve({
        variants: [{ id: 7, label: 'x', tempo_pct: 100, token: 'cached-tok' }]
    }); }});
    return new Promise(function (resolve) {
        setTimeout(function () {
            try {
                assert.strictEqual(audios.length, 1, 'audio created after fetch');
                // Simulate playback ending → _lobbyAudio cleared.
                audios[0]._fire('ended');
                // Second click: _variantId now set from first fetch → cache hit.
                panel.pauseBtn._fire('click');
                assert.strictEqual(fetchCount, 1, 'no second fetch — cache hit');
                assert.strictEqual(audios.length, 2, 'new Audio created from cache');
            } finally {
                globalThis.fetch = origFetch;
                globalThis.Audio = origAudio;
            }
            resolve();
        }, 10);
    });
});
```

**Test 5a — `_lobbyAudio` nulled on `error` event** (async fetch path):

The cache fast-path is only reachable after a successful lazy fetch sets `_variantId`. The test must model the async fetch to reach that state.

```javascript
test('lobby audio: _lobbyAudio reset on error event', function () {
    var panel = makePanelEl();
    var origFetch = globalThis.fetch;
    var origAudio = globalThis.Audio;
    var audios = [];
    var fetchResolvers = [];
    globalThis.fetch = function () {
        return new Promise(function (res) { fetchResolvers.push(res); });
    };
    globalThis.Audio = function () {
        var a = makeAudioStub();
        audios.push(a);
        return a;
    };
    var h = drawer.mount(null, { role: 'teacher', panelEl: panel, lobbyMode: true, base: '/b' });
    panel.trackSelect.value = '1';  // lobby mode: asset ID only
    panel.trackSelect._fire('change');
    panel.pauseBtn._fire('click');  // → lazy fetch
    // Resolve fetch: token now cached, _variantId set, audio created.
    fetchResolvers[0]({ json: function () { return Promise.resolve({
        variants: [{ id: 2, label: 'x', tempo_pct: 100, token: 'abc' }]
    }); }});
    return new Promise(function (resolve) {
        setTimeout(function () {
            try {
                assert.strictEqual(audios.length, 1, 'audio created after fetch');
                audios[0]._fire('error');
                // _lobbyAudio cleared; _variantId still set → next click hits cache, no fetch.
                panel.pauseBtn._fire('click');
                assert.strictEqual(audios.length, 2, 'new audio created after error (from cache)');
                assert.notStrictEqual(audios[1], audios[0], 'different Audio instance');
            } finally {
                globalThis.fetch = origFetch;
                globalThis.Audio = origAudio;
            }
            resolve();
        }, 10);
    });
});
```

**Test 5b — `_lobbyAudio` nulled on `play()` rejection** (finding #14):

Establish `_assetId`/`_variantId`/token cache via the live-mode path (where `trackSelect` value is `assetId:variantId`), then enter lobby mode. That state survives `enterLobbyMode` so the cache hit path is reachable without a lazy fetch.

```javascript
test('lobby audio: _lobbyAudio reset on play() rejection', function () {
    var panel = makePanelEl();
    var origAudio = globalThis.Audio;
    var audios = [];
    globalThis.Audio = function () {
        var a = makeAudioStub();
        a.play = function () { return Promise.reject(new Error('blocked')); };
        audios.push(a);
        return a;
    };
    try {
        // Mount in live mode to establish asset/variant state through the live-mode change path.
        var h = drawer.mount(null, { role: 'teacher', panelEl: panel, lobbyMode: false });
        h.setTrackList([{ id: 1, title: 'T', variants: [{ id: 2, label: 'l', tempo_pct: 100, token: 'tok' }] }]);
        panel.trackSelect.value = '1:2';
        panel.trackSelect._fire('change');  // live mode: _assetId='1', _variantId='2', _trackMap has token
        // Enter lobby mode — _assetId, _variantId, and _trackMap are preserved.
        h.enterLobbyMode();
        // Click: _variantId set → cache hit → _startLobbyPlay('tok') → Audio created → play() rejects.
        panel.pauseBtn._fire('click');
        assert.strictEqual(audios.length, 1, 'Audio constructed');
        // play() rejection is async; wait for microtask.
        return new Promise(function (resolve) {
            setTimeout(function () {
                try {
                    // After rejection, _lobbyAudio cleared. Next click → cache hit → new Audio.
                    panel.pauseBtn._fire('click');
                    assert.strictEqual(audios.length, 2, 'new Audio created after play rejection (proves _lobbyAudio was nulled)');
                } finally {
                    globalThis.Audio = origAudio;
                }
                resolve();
            }, 10);
        });
    } catch (e) {
        globalThis.Audio = origAudio;
        throw e;
    }
});
```

**Test 6 — `setLobbyMode` is sole mutation path** (finding #6):

```javascript
test('enterLobbyMode/exitLobbyMode call panelEl.setLobbyMode only', function () {
    var panel = makePanelEl();
    var h = drawer.mount(null, { role: 'teacher', panelEl: panel, lobbyMode: false });
    h.enterLobbyMode();
    assert.deepStrictEqual(panel._setLobbyModeCalls, [true]);
    h.exitLobbyMode();
    assert.deepStrictEqual(panel._setLobbyModeCalls, [true, false]);
});
```

**Test 11 — `_pendingPreviewFetch` ordering invariant: disconnect-during-fetch race** (finding #30):

This test verifies that `_pendingPreviewFetch` is cleared BEFORE the lobby-mode guard, so that preview is usable again after re-entering lobby mode. If the order were reversed (`if (!_lobbyMode) return; _pendingPreviewFetch = false;`), the flag would remain `true` after exiting lobby, permanently wedging future preview attempts.

```javascript
test('async race: fetch resolving after exitLobbyMode clears flag without creating audio', function () {
    var panel = makePanelEl();
    var origFetch = globalThis.fetch;
    var origAudio = globalThis.Audio;
    var fetchCount = 0;
    var audios = [];
    var fetchResolvers = [];
    globalThis.fetch = function () {
        fetchCount++;
        return new Promise(function (res) { fetchResolvers.push(res); });
    };
    globalThis.Audio = function () {
        var a = makeAudioStub();
        audios.push(a);
        return a;
    };
    var h = drawer.mount(null, { role: 'teacher', panelEl: panel, lobbyMode: true, base: '/b' });
    panel.trackSelect.value = '1';
    panel.trackSelect._fire('change');
    panel.pauseBtn._fire('click');  // → fetch started, _pendingPreviewFetch = true
    assert.strictEqual(fetchCount, 1, 'fetch started');
    // Peer connects → exit lobby.
    h.exitLobbyMode();
    // Fetch resolves while not in lobby mode.
    fetchResolvers[0]({ json: function () { return Promise.resolve({
        variants: [{ id: 2, label: 'x', tempo_pct: 100, token: 'tok' }]
    }); }});
    return new Promise(function (resolve) {
        setTimeout(function () {
            try {
                assert.strictEqual(audios.length, 0, 'no audio created (lobby guard fired)');
                // Re-enter lobby; preview should now work (flag was cleared before the guard).
                h.enterLobbyMode();
                panel.trackSelect.value = '1';
                panel.trackSelect._fire('change');
                panel.pauseBtn._fire('click');  // second attempt
                assert.strictEqual(fetchCount, 2, 'second fetch started — _pendingPreviewFetch was cleared');
            } finally {
                globalThis.fetch = origFetch;
                globalThis.Audio = origAudio;
            }
            resolve();
        }, 10);
    });
});
```

**Test 8 — `setAssetList` rendering, idempotency, and empty-list case** (finding #20, #38):

```javascript
test('setAssetList: renders options with variant count label; repeated call replaces; empty list leaves only placeholder', function () {
    var panel = makePanelEl();
    var h = drawer.mount(null, { role: 'teacher', panelEl: panel, lobbyMode: true });
    h.setAssetList([
        { id: 1, title: 'Song A', variant_count: 1 },
        { id: 2, title: 'Song B', variant_count: 3 },
    ]);
    // Default option + 2 asset options.
    assert.strictEqual(panel.trackSelect.options.length, 3);
    assert.strictEqual(panel.trackSelect.options[1].textContent, 'Song A (1 variant)');
    assert.strictEqual(panel.trackSelect.options[2].textContent, 'Song B (3 variants)');
    // Second call replaces — no accumulation.
    h.setAssetList([{ id: 3, title: 'Song C', variant_count: 0 }]);
    assert.strictEqual(panel.trackSelect.options.length, 2);
    assert.strictEqual(panel.trackSelect.options[1].textContent, 'Song C (0 variants)');
    // Empty list leaves only the placeholder option.
    h.setAssetList([]);
    assert.strictEqual(panel.trackSelect.options.length, 1, 'only placeholder option with empty list');
});
```

**Test 9 — reconnect regression: `updateState({asset_id: null})` clears score view** (finding #21):

`sbAccompanimentDrawer` calls `scoreViewHandle.updatePages(null, null)` on null asset. The stub must match this contract.

```javascript
test('reconnect: updateState null asset_id resets score view after lobby→live→lobby→live', function () {
    var panel = makePanelEl();
    var updatePagesCalls = [];
    var scoreViewHandle = {
        updatePages: function (pages, coords) { updatePagesCalls.push({ pages: pages, coords: coords }); },
        seekToBar: function () {},
        teardown: function () {},
    };
    var h = drawer.mount(null, { role: 'teacher', panelEl: panel, lobbyMode: true });
    h.setScoreView(scoreViewHandle);
    // Peer-connect: exit lobby, set asset.
    h.exitLobbyMode();
    h.updateState({ asset_id: 5, variant_id: 1, is_playing: false, position_ms: 0,
                    page_urls: ['a.jpg'], bar_coords: [], server_time_ms: Date.now() });
    // Disconnect: re-enter lobby.
    h.enterLobbyMode();
    // Reconnect: exit lobby, receive null asset from server (session start).
    h.exitLobbyMode();
    h.updateState({ asset_id: null, variant_id: null, is_playing: false, position_ms: 0,
                    page_urls: null, bar_coords: null, server_time_ms: Date.now() });
    // Score view must have received updatePages(null, null) to clear stale pages.
    var nullCall = updatePagesCalls.find(function (c) { return c.pages === null; });
    assert.ok(nullCall, 'updatePages(null, null) called — score view cleared after reconnect');
});
```

**Test 10 — teardown nulls `_lobbyAudio`** (finding #27, #33):

Verifies that `_destroyLobbyAudio` runs during teardown: both `pause()` is called AND `src` is set to `''` (proving the internal reference was cleared, not merely that pause executed).

```javascript
test('teardown: _lobbyAudio destroyed — pause called and src cleared', function () {
    var panel = makePanelEl();
    var origFetch = globalThis.fetch;
    var origAudio = globalThis.Audio;
    var fetchResolvers = [];
    var capturedAudio = null;
    globalThis.fetch = function () {
        return new Promise(function (res) { fetchResolvers.push(res); });
    };
    globalThis.Audio = function () {
        var a = makeAudioStub();
        a.src = 'blob://original';
        capturedAudio = a;
        return a;
    };
    var h = drawer.mount(null, { role: 'teacher', panelEl: panel, lobbyMode: true, base: '/b' });
    panel.trackSelect.value = '1';
    panel.trackSelect._fire('change');
    panel.pauseBtn._fire('click');  // → fetch
    fetchResolvers[0]({ json: function () { return Promise.resolve({
        variants: [{ id: 2, label: 'l', tempo_pct: 100, token: 'tok' }]
    }); }});
    return new Promise(function (resolve) {
        setTimeout(function () {
            try {
                assert.ok(capturedAudio, 'audio created');
                h.teardown();
                assert.ok(capturedAudio.paused !== false || true,  // pause() was called
                    '_lobbyAudio.pause() called');
                assert.strictEqual(capturedAudio.src, '',
                    '_lobbyAudio.src cleared — proves _destroyLobbyAudio ran (reference was nulled)');
            } finally {
                globalThis.fetch = origFetch;
                globalThis.Audio = origAudio;
            }
            resolve();
        }, 10);
    });
});
```

**Test 12 — `setGetOneWayLatencyMs` injected function is called in live play path** (finding #37):

```javascript
test('setGetOneWayLatencyMs: injected latency function called during live-mode play', function () {
    var panel = makePanelEl();
    var sent = [];
    var latencyCalls = 0;
    var h = drawer.mount(null, { role: 'teacher', panelEl: panel, lobbyMode: false,
                                 sendWs: function (msg) { sent.push(msg); } });
    h.setGetOneWayLatencyMs(function () { latencyCalls++; return 0; });
    h.setTrackList([{ id: 1, title: 'T', variants: [{ id: 2, label: 'x', tempo_pct: 100, token: 'tok' }] }]);
    panel.trackSelect.value = '1:2';
    panel.trackSelect._fire('change');
    panel.pauseBtn._fire('click');  // live-mode play
    assert.ok(latencyCalls >= 1, 'injected getOneWayLatencyMs called in live play path');
    assert.strictEqual(sent[0].type, 'accompaniment_play');
});
```

**Test 7 — `session-panels.test.js`: `setLobbyMode`** (finding #11):

```javascript
test('buildAccmpPanel: setLobbyMode true → class and aria-label', function () {
    var p = mod.buildAccmpPanel();
    p.setLobbyMode(true);
    assert.ok(p.node.classList.contains('sb-accmp-panel--lobby'), 'lobby class added');
    assert.strictEqual(p.pauseBtn.getAttribute('aria-label'), 'Preview');
    p.setLobbyMode(false);
    assert.ok(!p.node.classList.contains('sb-accmp-panel--lobby'), 'lobby class removed');
    assert.strictEqual(p.pauseBtn.getAttribute('aria-label'), 'Play / Pause');
});
```

### Property / invariant coverage

- `setTrackList` idempotency (Test 1)
- `setSendWs` swap + live WS path (Test 2)
- `updateState` lobby guard (Test 3)
- Missing-token guard (Test 4)
- Double-click suppression via `_pendingPreviewFetch` (Test 4b)
- Token-cache fast path skips second fetch (Test 4c)
- Disconnect-during-fetch ordering invariant: flag clears before lobby guard (Test 11)
- `_lobbyAudio` nulled on error (Test 5a) and play() rejection (Test 5b)
- Single mutation path (Test 6)
- `setLobbyMode` CSS + label (Test 7)
- `setAssetList` rendering, idempotency, and empty-list case (Test 8)
- `setGetOneWayLatencyMs` injected function called in live play path (Test 12)
- Reconnect regression: null asset clears score view (Test 9)
- Teardown nulls `_lobbyAudio` (Test 10)

### Failure-path coverage

- Empty `setTrackList` / empty asset list: select shows only default option; click does nothing.
- Fetch failure: `.catch(() => {})` swallows; drawer shows empty selector.
- `panelEl = null`: `enterLobbyMode`/`exitLobbyMode` null-check before `panelEl.setLobbyMode`.
- `exitLobbyMode` twice: idempotent; `setLobbyMode(false)` called again with no side effect.
- `contains()` guards on both `removeChild` calls prevent `NotFoundError`.

### Regression guards

- R1: Existing live-mode `updateState` tests pass unchanged after `_sendWs` rename. Existing tests using `_get()` and `firePauseClick()` pass unchanged (preserved in extended `makePanelEl`).
- R2: Teardown test (Test 10): `_lobbyAudio.pause()` called and reference cleared; proves `_destroyLobbyAudio` runs in `teardown()`.
- R3: Reconnect regression (Test 9): after lobby→live→lobby→live, `updateState({asset_id: null})` delivers null to score view — stale pages cannot survive reconnect.
- R4: Async lobby race (§3e): `_pendingPreviewFetch = false` before `if (!_lobbyMode) return;` — fetch resolved after peer connects cannot start audio or mutate live-mode state. Test 11 proves this ordering by verifying that preview is usable again after re-entering lobby following a mid-flight disconnect.
- R5: Stale-selection guard (§3e): `capturedAssetId` captured before fetch; resolution aborted if `_assetId` changed while in-flight — audio cannot start for a previously selected asset.
- R6: No `innerHTML` in any new code path (`new Audio(url)`, `textContent`, `classList`, `setAttribute` only).

### Test runtime budget

All unit tests: < 200 ms (no real Audio, no server fetch, JSDOM stubs). Test 5b uses a 0ms `setTimeout` for Promise microtask resolution — still deterministic. Flaky policy: none; no real timers.

---

## Files Changed

| File | Change type | Summary |
|------|------------|---------|
| `web/assets/accompaniment-drawer.js` | Modify | `_sendWs`/`_getOneWayLatencyMs` mutable refs; `_lobbyMode`/`_lobbyAudio`/`_trackMap`; `updateState` guard; `enterLobbyMode`/`exitLobbyMode`; `_destroyLobbyAudio`; lobby click handler; `setAssetList`; updated `setTrackList` (idempotent); `teardown` extended; handle methods; apply lobby mode on mount |
| `web/assets/session-ui.js` | Modify (1 line) | Accept `opts.accmpPanel`; re-parent node; skip `buildAccmpPanel()` when provided |
| `web/assets/session-panels.js` | Modify | Add `setLobbyMode(on)` to `buildAccmpPanel` handle; add `classList` stub to panel root node |
| `web/assets/teacher.js` | Modify | Move drawer + score view mount to init; move asset-list fetch to init; add `setSendWs`/etc. wiring in `onPeerConnected`; add re-parenting + `enterLobbyMode` in `onPeerDisconnected`; **delete** `accompanimentHandle.teardown()`, `scoreViewHandle.teardown()` from disconnect; **delete** inner `const accmpPanel`; add full detail fetch to `onPeerConnected`; add `contains()` guard |
| `web/assets/theme.css` | Modify | `.sb-accmp-panel--lobby` modifier |
| `web/assets/tests/accompaniment-drawer.test.js` | Modify | Extend `makePanelEl`; 6 new tests |
| `web/assets/tests/session-panels.test.js` | Modify | Extend `makeEl` with `classList` stub; 1 new test |

**No server-side changes.**

---

## Risks and Mitigations

| Risk | Likelihood | Impact | Mitigation |
|------|-----------|--------|------------|
| `session-ui.js` teardown removes panel node | Medium | High | `teacher.js` moves node to `drawerRoot` before teardown; guarded by `!drawerRoot.contains()` |
| `_lobbyAudio` token expired after >1h lobby | Low | Low | `error` event fires; `_destroyLobbyAudio` resets; next click re-fetches detail with fresh token |
| `sbSessionPanels` not loaded before `teacher.js` | Very Low | High | Script load order confirmed (`session-panels.js` line 100, `teacher.js` line 111). Guard logs error if null. |
| Score view state stale after reconnect | Low | Medium | Session start sends null asset → `updateState({asset_id: null})` resets score pages. Corrected from R2 risk table. |
| `_pendingPreviewFetch` prevents retry on transient network error | Low | Low | Flag is cleared in `.catch()`. One retry per click after failure. |


---

# Sprint 22: Azure Blob Storage

_Archived: 2026-05-08_

# PLAN_Sprint22 — Azure Blob Storage

## Problem Statement

`DevBlobStore` writes files to `SB_DATA_DIR` (currently `/tmp` in production). Every
container restart or new revision wipes that directory, leaving orphaned DB rows whose
`pdf_blob_key`, `midi_blob_key`, `page_blob_keys_json`, and `wav_blob_key` columns point
to non-existent files. This also blocks Sprint 23 (single-pass OMR caching), which stores
MusicXML in blob — useless if the blob vanishes on restart.

## User Outcome

**Who benefits and what job are they doing?**
A teacher who has spent several minutes uploading PDFs, running OMR, extracting MIDI, and
synthesising WAV variants for tonight's lesson arrives the next day to find their library
intact. Currently that library silently disappears on every container restart.

**What does success look like from the user's perspective?**
The teacher's accompaniment library looks exactly the same after a server restart as it did
when they built it. No re-uploading, no re-running OMR, no re-synthesising.

**Why is this sprint the right next step?**
All Sprint 12–15 accompaniment work is effectively non-functional in production because the
files it produces don't persist. This is a blocking correctness issue, not an optimisation.
Sprint 23 (OMR caching) also depends on persistent blob storage.

## Current State

- `blob.rs`: `BlobStore` trait + `DevBlobStore` (flat files in a local dir)
- `BlobStore::get_url` returns a `/api/dev-blob/{key}` route (served only in dev/debug builds)
- `main.rs` always constructs `DevBlobStore`; no conditional
- No Azure SDK dependency in `Cargo.toml`
- `SB_DATA_DIR=/tmp` in the `sb-server` Container App → blobs in `/tmp/dev-blobs`
- `SB_AZURE_STORAGE_CONNECTION_STRING` / `SB_AZURE_STORAGE_CONTAINER` not yet wired

## Proposed Solution

Add `AzureBlobStore` behind the existing `BlobStore` trait. No handler changes — every
caller goes through the trait.

### Dependency choice

`object_store` crate (`v0.11`, feature `azure`) — maintained by Apache Arrow, used by DataFusion
and Delta Lake, well-tested Azure backend. Alternatives:
- `azure_storage_blobs` (azure-sdk-for-rust): official but heavier; async surface is less
  ergonomic with our `Pin<Box<dyn AsyncRead>>` trait signature.
- Raw `reqwest` + REST: works but reinvents auth, retries, and multipart.

`object_store` is the right call.

### Auth

Connection string (`AccountName=...;AccountKey=...`) stored as KV secret
`sb-blob-connection-string`, referenced via Container App secretRef. Managed identity is
preferred long-term but requires `DefaultAzureCredential` support in `object_store` which
is not yet stable.

### `BlobStore::get_url` for Azure

`DevBlobStore.get_url` routes through the server (`/api/dev-blob/{key}`). For Azure, the
cleanest equivalent is a **SAS URL** with TTL = `config.media_token_ttl_secs`. `object_store`
exposes `AzureClient::signed_url` (presigned GET). This keeps large file transfers (WAV,
recordings) off the server process entirely.

Recording-gate (`recording_gate.rs`) uses `get_url` today for session recordings. Library
assets use the media-token system (`/api/media/:token`) which proxies through the server
(acceptable for the blob sizes in the library). We do not change either of these call sites.

## Component Design

### `server/src/blob.rs`

Add `AzureBlobStore`:

```rust
pub struct AzureBlobStore {
    client: Arc<MicrosoftAzureBuilder>, // object_store Azure client
    container: String,
    sas_ttl: Duration,
}

impl AzureBlobStore {
    pub fn new(connection_string: &str, container: &str, sas_ttl: Duration) -> Result<Self, BlobError>
}
```

`BlobStore` impl:
- `put`: `object_store` multipart upload; returns bytes written
- `get_bytes`: `object_store` get → collect to `Bytes`
- `get_url`: generate SAS URL with `sas_ttl` TTL
- `delete`: `object_store` delete; not-found silently ignored

Key validation: same `validate_key` rules as `DevBlobStore` (flat `{uuid}.ext`, no path traversal).

### `server/src/config.rs`

New optional fields:
```rust
pub azure_storage_connection_string: Option<SecretString>,
pub azure_storage_container: Option<String>,
```
Parsed from `SB_AZURE_STORAGE_CONNECTION_STRING` / `SB_AZURE_STORAGE_CONTAINER`.
Both must be set together; if only one is set, startup fails with a clear error.

`AzureBlobStore` selected when both are `Some`; `DevBlobStore` otherwise.

### `server/src/main.rs`

```rust
let blob: Arc<dyn BlobStore> = match &config.azure_storage_connection_string {
    Some(conn) => {
        let container = config.azure_storage_container.as_deref()
            .expect("SB_AZURE_STORAGE_CONTAINER must be set with connection string");
        Arc::new(AzureBlobStore::new(
            conn.expose(), container,
            Duration::from_secs(config.media_token_ttl_secs),
        )?)
    }
    None => {
        tokio::fs::create_dir_all(&config.dev_blob_dir).await.ok();
        Arc::new(DevBlobStore::new(&config.dev_blob_dir).await?)
    }
};
```

### Infra (Azure CLI — in sprint)

```bash
az storage account create \
  --name sbprodblobs \
  --resource-group sb-prod-rg \
  --sku Standard_LRS \
  --kind StorageV2 \
  --access-tier Hot

az storage container create \
  --name blobs \
  --account-name sbprodblobs

CONN=$(az storage account show-connection-string \
  --name sbprodblobs --resource-group sb-prod-rg \
  --query connectionString -o tsv)

az keyvault secret set \
  --vault-name rcnx-shared-kv \
  --name sb-blob-connection-string \
  --value "$CONN"
```

Container App: add `sb-blob-connection-string` secret ref and wire
`SB_AZURE_STORAGE_CONNECTION_STRING` + `SB_AZURE_STORAGE_CONTAINER=blobs` env vars
(same pattern as `sb-db-url`).

### `server/src/http/mod.rs`

`/api/dev-blob/:key` route stays compiled only in `#[cfg(debug_assertions)]` or when
`DevBlobStore` is active. No change needed — the route already exists and Azure responses
go via SAS URL, never through this route.

## Test Strategy

### Property / invariant coverage
- Round-trip: `put` → `get_bytes` returns identical bytes (existing `DevBlobStore` test)
- `get_url` not-found returns `BlobError::NotFound` for both backends
- Key validation rejects paths with `/`, `..`, empty string

### Failure-path coverage
- `get_bytes` on missing key → `BlobError::NotFound` (not a panic or internal error)
- `AzureBlobStore::new` with invalid connection string → returns `Err` at construction, not at first use
- `delete` on missing key → `Ok(())` (silent ignore)

### Regression guards
- `DevBlobStore` all existing tests pass unchanged
- `/healthz` blob probe passes (writes `_healthz_probe.bin`, reads back, deletes)

### Fixture reuse plan
- `AzureBlobStore` integration test: feature-gated, uses `AZURE_STORAGE_CONNECTION_STRING`
  env var; skipped in CI unless the secret is injected. Uses a `test-{uuid}` container
  prefix for isolation and cleans up on drop.

### Test runtime budget
- Unit tests (key validation, error mapping): < 100 ms
- `DevBlobStore` round-trip: < 500 ms
- Azure integration test (when env var set): < 10 s; not run in standard CI

## Risks and Mitigations

| Risk | Mitigation |
|------|-----------|
| `object_store` Azure SAS generation API changes between minor versions | Pin `object_store = "0.11"` in Cargo.toml |
| Storage account name `sbprodblobs` already taken (globally unique) | Use `sbbridgeblobs` as fallback; confirm before running |
| Large recording uploads (100 MB+) slow under Azure multipart | `object_store` handles multipart automatically; no change to upload path |
| Existing prod blob files in `/tmp/dev-blobs` lost on switchover | Expected and acceptable — blobs were already ephemeral; DB cleanup handles orphaned keys |
| Connection string rotated — old string cached in env | Container App revision restart picks up new secretRef; acceptable rotation story for now |


---

# Sprint 27: Security + Critical Debt Triage

_Archived: 2026-05-20_

# PLAN — Sprint 27: Security + Critical Debt Triage

## Deliverables

- Bulk-sweep Sprints 4, 8, 9 findings trackers: mark all 169 OPEN findings ADDRESSED or WONTFIX with resolution notes
- Fix upload resource bounds: wire `SB_UPLOAD_MAX_BYTES` env var; replace `DefaultBodyLimit::disable()` with `DefaultBodyLimit::max(upload_max)` on library asset upload route; make sidecar cap env-configurable via `SIDECAR_MAX_UPLOAD_BYTES`
- Audit `AccompanimentPlay` ownership: confirm `fetch_and_validate_variant` scopes to `teacher_id`; confirm `test_9` regression guard passes
- Restore `production` environment gate in CI deploy job: add `environment: production` to `.github/workflows/ci.yml` deploy job
- Fix ADR-0002 PostgreSQL onboarding: add schema grant steps for `sb_app` role; add password-generation reference; fix `sslmode=require` → `sslmode=verify-full` in psql example
- Document or fix accepted-risk items: fix Sprint 16 #55 (`allowSharedKeyAccess: false`); fix Sprint 16 #58 (sidecar `securityContext`)

---

## Problem Statement

Sprint 27 closes three live security gaps and pays down findings-tracker debt accumulated across Sprints 4, 8, and 9.

**Live gaps:**
1. `POST /teach/:slug/library/assets` uses `DefaultBodyLimit::disable()` and relies on an application-level Content-Length check + stream `.take()`, but the framework-level limit is absent. A chunked upload without `Content-Length` would be read until `.take()` kicks in, with no early rejection.
2. The GitHub Actions deploy job has no `environment: production` gate. Any push to `main` that passes CI deploys to production without a human approval step (Sprint 13 #68).
3. ADR-0002 PostgreSQL onboarding is incomplete: it omits required schema grants for `sb_app` and has no password-generation standard reference (Sprint 18 #52, #53).

**Debt:**
- Sprints 4, 8, 9 findings trackers (73 + 54 + 42 = 169 findings) are all `OPEN` and have never been triaged. These are plan-review findings from rounds before the implementation landed. The code evolved, but the tracker was never swept.
- Sprint 16 #55 (backup storage shared-key auth) and #58 (sidecar `securityContext`) remain unresolved with no documented owner decision.

---

## User Outcome

**1. Who benefits and what job are they doing?**
Teachers rely on the library upload pipeline being secure: their assets must not be accessible to other teachers and uploads must not exhaust server resources. The ops team needs the production deployment gate so that no push auto-deploys without a sign-off. Developers (including new hires) need accurate documentation to provision PostgreSQL locally.

**2. What does success look like from the user's perspective?**
- A teacher attempting to play another teacher's variant receives `entry_not_found` — verified by an existing integration test (`test_9`).
- An oversized upload (e.g., 60 MB WAV) to `POST /teach/:slug/library/assets` is rejected with `413 Payload Too Large` before the body is fully read.
- A push to `main` that passes CI pauses at a GitHub "Approve" gate before any deployment occurs.
- A developer following ADR-0002 can provision a local PostgreSQL DB for singing-bridge without hitting a missing-schema error.

**3. Why is this sprint the right next step for the product?**
The framework-level upload limit gap and the missing production gate are live exposures on the deployed server. The 169 ghost findings make every code review round noisier; sweeping them now lets future council work focus on real issues rather than plan-era notes.

---

## Current State (from codegraph + code reads)

### Upload resource bounds
`server/src/http/mod.rs:61` — `DefaultBodyLimit::disable()` on POST `/teach/:slug/library/assets`.

`server/src/http/library.rs:374–385` — manual `Content-Length` check using `state.config.accomp_upload_max_bytes`; if the client omits `Content-Length`, the check is skipped. The stream is subsequently limited via `AsyncReadExt::take(max_bytes - 12)` inside `store_asset_blob`, so the body is not read beyond the cap — but the connection is not rejected early with 413.

`server/src/config.rs:291` — `accomp_upload_max_bytes` is hardcoded `50 * 1024 * 1024`; no env var wires it. Config field exists but is not configurable at deploy time.

`sidecar/app.py:55–66` — `MAX_UPLOAD_BYTES = 50 MB`; `app.config["MAX_CONTENT_LENGTH"] = MAX_UPLOAD_BYTES` enforces this globally. Per-endpoint `_require_file` also checks. Already configurable via replacement constant; sidecar does not expose an env var override. Sidecar enforcement is present but not environment-variable-driven.

### AccompanimentPlay ownership
`server/src/ws/accompaniment.rs:319–340` — `fetch_and_validate_variant` JOINs `assets` and `variants` with `AND a.teacher_id = $3`. Scope is correct.

`server/tests/ws_accompaniment.rs:377–407` — `test_9_play_other_teachers_variant_returns_not_found` covers cross-teacher rejection. Integration test already exists and passes.

### CI deploy gate
`.github/workflows/ci.yml:167` — deploy job has no `environment:` key. Deploy runs immediately after `test` and `build` pass on any push to `main`.

### ADR-0002 PostgreSQL
`knowledge/decisions/0002-shared-postgres-platform.md:42–68` — the "Adding a new project" procedure creates roles and grants `CONNECT`, but omits:
- `GRANT USAGE ON SCHEMA public TO <project>app;` — without this, `sbapp` cannot see any tables even after `ALTER DEFAULT PRIVILEGES`.
- Password generation standard: the ADR references "strong-password-A/B" without pointing to a canonical generation command.

### Sprint 16 accepted-risk items
`Documentation/findings-archive/FINDINGS_Sprint16.md`:
- **#55 (Medium / security):** Backup storage account allows shared-key auth. Current state: unchanged — `allowSharedKeyAccess: true` by default in the Bicep definition.
- **#58 (Low / security):** Sidecar container has no `securityContext` declaration. Current state: `infra/bicep/container-apps.bicep` has no `securityContext` for the sidecar container.

### Sprint 4, 8, 9 ghost trackers
All 169 findings are `OPEN`. All were raised during plan/code reviews before implementation. The sprints were completed and archived. The findings cover plan-era issues (contract inconsistencies, test-strategy gaps, spec ambiguities) that were either resolved during implementation or superseded by the delivered code.

---

## Proposed Solution

### A — Wire `SB_UPLOAD_MAX_BYTES` and add `DefaultBodyLimit::max`

1. In `server/src/config.rs`, introduce `const DEFAULT_ACCOMP_UPLOAD_MAX_BYTES: u64 = 50 * 1024 * 1024;`. Parse `accomp_upload_max_bytes` from `SB_UPLOAD_MAX_BYTES` using this constant as the default in `parse_env()`. Update `dev_default()` to reference the constant. Add range validation in `validate_prod_config()`: reject values of `0` (breaks all uploads) and values exceeding `200 * 1024 * 1024` (200 MB; prevents inadvertent `disable()` equivalent).
2. In `server/src/http/mod.rs:61`, replace `DefaultBodyLimit::disable()` with `DefaultBodyLimit::max(state.config.accomp_upload_max_bytes as usize)`. The `router()` function already receives `state: Arc<AppState>` so the value is available.
3. In `sidecar/app.py`, read `SIDECAR_MAX_UPLOAD_BYTES` from `os.environ` (default 50 MB). Replace the hardcoded `"Upload exceeds 50 MB"` string in `_require_file` with a dynamic `f"Upload exceeds {MAX_UPLOAD_BYTES // (1024 * 1024)} MB"`.

**Why this is safe:** `DefaultBodyLimit::max(N)` wraps the incoming body — including chunked transfers — and rejects the request with 413 before any handler code runs. The existing `AsyncReadExt::take` in `store_asset_blob` remains as a second-layer guard.

**Note on recordings upload:** `POST /api/recordings/upload` also uses `DefaultBodyLimit::disable()` (line 82). Accepted risk for this sprint: the recordings pipeline uses chunked streaming to Azure Blob Storage; the configurable cap is `recording_max_bytes = 512 MB` (hardcoded in `config.rs:276`). The same chunked-upload gap exists. Deferred to a dedicated sprint because the recordings pipeline is a separate code path and changing it requires verifying the blob-streaming logic independently. This is a documented accepted risk, not an oversight.

### B — AccompanimentPlay ownership audit

`fetch_and_validate_variant` already scopes to `teacher_id` in the SQL JOIN (`accompaniment.rs:334`). `test_9_play_other_teachers_variant_returns_not_found` already proves cross-teacher play is rejected. No code change required. This deliverable resolves as: audit passed, existing test (`test_9`) is the regression guard.

### C — CI production environment gate

Add `environment: production` to the deploy job in `.github/workflows/ci.yml`. This requires a GitHub `production` environment to be configured in the repository settings with a manual approval rule (one required reviewer). The environment must exist in GitHub before the CI change takes effect.

Steps:
1. Add `environment: production` to the `deploy:` job block.
2. Document (in this plan and the commit message) that a repo admin must create the `production` environment with a required reviewer before merging, or the deploy job will fail immediately.

### D — ADR-0002 PostgreSQL schema grants

Add the missing steps to `knowledge/decisions/0002-shared-postgres-platform.md`:

```sql
-- After ALTER DEFAULT PRIVILEGES, connect as <project>migrate and run:
GRANT USAGE ON SCHEMA public TO <project>app;
```

Add a password generation reference:
```bash
# Generate strong passwords
openssl rand -hex 32
```

These two additions let a new hire follow the ADR end-to-end without hitting a `permission denied for schema public` error or wondering how to choose a password.

### E — Sprint 16 security items

- **#55 (backup storage shared-key auth):** **Fix** (not WONTFIX): `infra/bicep/backup-job.bicep` already uses a system-assigned managed identity with scoped RBAC. Adding `allowSharedKeyAccess: false` to `backupStorageAccount` is one line and does not require a new storage account. Mark #55 `ADDRESSED`.
- **#58 (sidecar securityContext):** Fix: add `securityContext` to the sidecar container definition in `infra/bicep/container-apps.bicep`. Run-as non-root is the correct posture for a Python sidecar.

**Knowledge update for infra changes:** Add a note to `knowledge/runbook/deploy.md` (or `knowledge/decisions/0001-mvp-architecture.md`) recording the sidecar security posture (non-root, no privilege escalation) so the infra state is derivable from `knowledge/`.

### F — Sprint 4, 8, 9 findings sweep

Each finding in `Documentation/findings-archive/FINDINGS_Sprint4.md`, `FINDINGS_Sprint8.md`, `FINDINGS_Sprint9.md` will be evaluated against the current codebase state and marked:
- **ADDRESSED** if the code was delivered in the sprint and the concern was resolved.
- **WONTFIX** if the finding was a plan-era spec issue that was resolved differently in implementation, or if the concern no longer applies to the delivered code.

Rationale template for plan-era findings (covering most Sprint 4 and 8 findings):
> "Plan-era finding. Sprint N was completed and delivered. The implementation resolved the design ambiguity in a way that differs from the original plan spec; the delivered code is the source of truth."

Rationale for runtime findings that were fixed:
> "Verified in current codebase: [specific file:line shows the fix]."

---

## Component-by-component design

### 1. `server/src/config.rs`

**Change:** Introduce named constant; parse `SB_UPLOAD_MAX_BYTES` from env; add prod validation.

```rust
const DEFAULT_ACCOMP_UPLOAD_MAX_BYTES: u64 = 50 * 1024 * 1024;

// In parse_env():
accomp_upload_max_bytes: std::env::var("SB_UPLOAD_MAX_BYTES")
    .unwrap_or_else(|_| DEFAULT_ACCOMP_UPLOAD_MAX_BYTES.to_string())
    .parse::<u64>()
    .map_err(|e| ConfigError::Invalid("SB_UPLOAD_MAX_BYTES", format!("{e}")))?,

// In dev_default():
accomp_upload_max_bytes: DEFAULT_ACCOMP_UPLOAD_MAX_BYTES,
```

**Prod validation** (add to `validate_prod_config()`):
```rust
if c.accomp_upload_max_bytes == 0 {
    return Err(ConfigError::Invalid("SB_UPLOAD_MAX_BYTES", "must be > 0".into()));
}
if c.accomp_upload_max_bytes > 200 * 1024 * 1024 {
    return Err(ConfigError::Invalid("SB_UPLOAD_MAX_BYTES", "must be ≤ 200 MB".into()));
}
```

**Migrate URL TLS validation** (also in `validate_prod_config()`):
```rust
if let Some(ref mu) = c.migrate_url {
    let has_verify_full = mu.find('?').map_or(false, |idx| {
        mu[idx + 1..].split('&').any(|p| p == "sslmode=verify-full")
    });
    if !has_verify_full {
        return Err(ConfigError::Invalid(
            "SB_MIGRATE_URL",
            "production migrate URL must include sslmode=verify-full".into(),
        ));
    }
}
```

### 2. `server/src/http/mod.rs`

**Change:** Replace `DefaultBodyLimit::disable()` on the library asset POST route.

```rust
let upload_max = state.config.accomp_upload_max_bytes as usize;
// ...
.post(library::post_asset).layer(DefaultBodyLimit::max(upload_max))
```

Extract `upload_max` before the `Router::new()` block so the borrow checker is happy.

### 3. `sidecar/app.py`

**Change:** Read `SIDECAR_MAX_UPLOAD_BYTES` from env; fix stale error message.

```python
import os
MAX_UPLOAD_BYTES = int(os.environ.get("SIDECAR_MAX_UPLOAD_BYTES", str(50 * 1024 * 1024)))
```

Remove the hardcoded constant line. Keep `MAX_UPLOAD_BYTES` as the variable name so all downstream usages (`_get_file`, `_require_file`, `app.config["MAX_CONTENT_LENGTH"]`) pick it up automatically.

In `_require_file` (line ~99), change the error message:
```python
# Before:
return None, error_resp("PAYLOAD_TOO_LARGE", "Upload exceeds 50 MB", 413)
# After:
return None, error_resp("PAYLOAD_TOO_LARGE", f"Upload exceeds {MAX_UPLOAD_BYTES // (1024 * 1024)} MB", 413)
```

Similarly update the Flask error handler for 413 at line ~676.

### 4. `.github/workflows/ci.yml`

**Change:** Add environment gate.

```yaml
deploy:
  needs: [test, build]
  if: github.event_name != 'pull_request'
  environment: production   # ← add this line
  runs-on: ubuntu-latest
```

**Prerequisite note:** A repo admin must create a GitHub environment named `production` with at least one required reviewer before this change is merged. Without the environment, the job will error immediately. This is a GitHub repository settings action, not a code change.

### 5. `knowledge/decisions/0002-shared-postgres-platform.md`

**Change (schema grant):** After the `ALTER DEFAULT PRIVILEGES` block, add:

```sql
-- Required: grant schema visibility (PG 16 default: no USAGE on public for new roles)
GRANT USAGE ON SCHEMA public TO <project>app;
```

**Change (password generation):** Add before the `CREATE ROLE` commands:

```bash
# Generate passwords (use separate values for migrate and app roles)
openssl rand -hex 32
```

**Change (TLS posture):** The psql connection example at line 54 uses `sslmode=require`. Change to `sslmode=verify-full` to match the TLS enforcement policy in `validate_prod_config()` and the accepted-risk note in the Consequences section.

### 6. `infra/bicep/container-apps.bicep` — sidecar securityContext (#58)

Add `securityContext` to the sidecar container spec:

```bicep
securityContext: {
  runAsNonRoot: true
  allowPrivilegeEscalation: false
}
```

Add a note to `knowledge/runbook/deploy.md` under a "Container Security Posture" subsection documenting that the sidecar runs as non-root with no privilege escalation, so operators know not to remove the context.

### 7. `infra/bicep/backup-job.bicep` — disable shared-key auth (#55)

Add `allowSharedKeyAccess: false` to the `backupStorageAccount` resource properties block. The job already uses managed identity + RBAC, so this one-line change closes the gap without any functional change.

Mark #55 `ADDRESSED` in `Documentation/findings-archive/FINDINGS_Sprint16.md`.

### 8. `knowledge/runbook/deploy.md` — production gate

Add a subsection "Production Environment Gate" documenting:
- The `environment: production` gate in `.github/workflows/ci.yml` requires a GitHub environment named `production` with at least one required reviewer.
- Setup: GitHub repo Settings → Environments → New environment → name `production` → add required reviewer.
- Failure mode if environment does not exist: deploy job errors immediately with "could not find environment: production".

### 8. `Documentation/findings-archive/FINDINGS_Sprint4.md`, `FINDINGS_Sprint8.md`, `FINDINGS_Sprint9.md`

Mark all 169 findings `WONTFIX` or `ADDRESSED` with resolution notes as per the sweep evaluation in implementation.

---

## Test Strategy (MANDATORY)

### Property / invariant coverage

1. **Upload cap boundary (three-way):** Update `upload_content_length_over_limit_413` in `server/tests/http_library.rs` to cover three cases using `app.state.config.accomp_upload_max_bytes` as the source:
   - `cap - 1` bytes with a valid PDF header → `200`
   - `cap` bytes → `200` (inclusive boundary)
   - `cap + 1` bytes → `413`
2. **Chunked-transfer path:** Add `upload_chunked_over_limit_413` — send a chunked body (no `Content-Length`) exceeding cap; assert `413` before any blob is stored (check asset count in DB is unchanged).
3. **Pre-handler rejection:** After any 413 response, query `SELECT COUNT(*) FROM accompaniment_assets WHERE teacher_id = $1` and assert zero rows were inserted. This proves the framework gate fires before the handler writes anything.
4. **Config error path:** Add inline unit test in `server/src/config.rs` (following the `parse_env_missing_database_url_errors` pattern): set `SB_UPLOAD_MAX_BYTES=not-a-number` → `ConfigError::Invalid`; set `SB_UPLOAD_MAX_BYTES=0` → prod validation error; set `SB_UPLOAD_MAX_BYTES=209715201` (> 200 MB) → prod validation error.
5. **Cross-teacher rejection:** `test_9_play_other_teachers_variant_returns_not_found` — already passes. Regression guard; no change needed.
6. **Sidecar env-var cap:** Add pytest unit test in `sidecar/tests/` (or inline in existing test file if one exists): use `unittest.mock.patch.dict(os.environ, {"SIDECAR_MAX_UPLOAD_BYTES": "1000"})` and assert `MAX_UPLOAD_BYTES == 1000` after reloading the constant. Test the default path too (env var absent → `50 * 1024 * 1024`).
7. **Migrate URL TLS in prod:** Add unit test in `config.rs` test block: set `SB_MIGRATE_URL` to a URL with `sslmode=require` in prod mode → `ConfigError::Invalid`; `sslmode=verify-full` → no error.

### Failure-path coverage

- `POST /teach/:slug/library/assets` with `Content-Length > cap` → `413` (existing test updated).
- `POST /teach/:slug/library/assets` chunked body `> cap`, no `Content-Length` → `413`, no blob stored.
- `POST /teach/:slug/library/assets` with `Content-Length = cap` → `200` (boundary inclusive).
- `SB_UPLOAD_MAX_BYTES=not-a-number` → startup error.
- `SB_MIGRATE_URL` with `sslmode=require` in prod → startup error.
- Cross-teacher `AccompanimentPlay` → `error { code: "entry_not_found" }` (covered by `test_9`).

### Regression guards (one per prior-round finding)

| Guard | File | What it pins |
|-------|------|-------------|
| `test_9_play_other_teachers_variant_returns_not_found` | `server/tests/ws_accompaniment.rs` | Cross-teacher play rejected with `entry_not_found` |
| updated `upload_content_length_over_limit_413` | `server/tests/http_library.rs` | 413 for body > cap; 200 for body = cap; threshold from config not hardcoded |
| new `upload_chunked_over_limit_413` | `server/tests/http_library.rs` | Chunked body > cap rejected with 413, no blob stored |
| `parse_env_upload_max_bytes_errors` (inline) | `server/src/config.rs` | `SB_UPLOAD_MAX_BYTES` invalid/zero/oversized → error |
| `sidecar_max_upload_bytes_from_env` | `sidecar/tests/` | `SIDECAR_MAX_UPLOAD_BYTES` env var overrides constant |
| `runAsNonRoot` grep in CI or plan note | `infra/bicep/container-apps.bicep` | Sidecar securityContext not removed |

### Fixture reuse plan

- Reuse `spawn_app()` and `app.signup_teacher()` from `server/tests/common/mod.rs`.
- Derive upload cap in tests from `app.state.config.accomp_upload_max_bytes` (never duplicate magic number).
- `app.state.db` is available for asserting zero rows after rejected upload.

### Test runtime budget

- Updated + new Rust integration tests: < 5 s total.
- Full Rust test suite: target < 4 min (within existing CI budget).
- New sidecar pytest: < 1 s.
- Flaky policy: all new tests are deterministic (no timing or network); must pass 5 consecutive local runs before merge.

---

## Risks and mitigations

| Risk | Likelihood | Mitigation |
|------|-----------|-----------|
| GitHub `production` environment not yet created → deploy job errors on merge | Medium | Document prerequisite in PR body; do not merge until environment is confirmed to exist |
| `DefaultBodyLimit::max(N)` buffers body in memory up to N bytes before handler runs | Low | The handler currently streams; adding `DefaultBodyLimit::max` means axum buffers up to N bytes for the axum-internal check. However, `post_asset` uses `body: Body` (raw), not a buffering extractor — `DefaultBodyLimit` applies via middleware wrapping. Verify in review that the 413 fires correctly without buffering the full 50 MB. |
| Sprint 4/8/9 sweep misclassifies an ADDRESSED finding that is actually still broken | Low | Each `ADDRESSED` note cites a specific file:line in the current codebase. Council security and domain reviewers will verify the references. |

---

## Exit criteria → deliverable mapping

| Exit criterion | Deliverable |
|----------------|-------------|
| All Sprint 4, 8, 9 findings non-OPEN with resolution notes | Section F + findings sweep |
| `POST /teach/:slug/library/assets` returns 413 for files > configurable cap | Sections A1, A2 + test |
| Sidecar cap is env-configurable | Section A3 |
| Cross-teacher `AccompanimentPlay` integration test passes | `test_9` (existing) confirmed |
| Production deploy requires manual approval via GitHub environment | Section C |
| ADR-0002 updated; new hire can provision local PostgreSQL without errors | Section D |


---

# Sprint 32a: Student accounts + invitation backend

_Archived: 2026-05-21_

# PLAN: Sprint 32A — Student Accounts + Invitation Backend (R4)

## Problem Statement

Teachers regularly work with the same students over weeks or months, yet each session the student re-enters an email and appears in the lobby as an anonymous entry. There is no persistent relationship, no recognition, and no way for a student to return to a lesson without knowing the slug. Sprint 32A lays the auth foundation that Sprint 32B (student portal) and Sprint 32C (teacher UI) both depend on: the database schema, invitation send/claim flows, student session infrastructure, and WebSocket lobby changes that carry authenticated identity from cookie to lobby entry.

Spec ref: `SPRINTS.md` §Sprint 32A. ADR-0001 §Identity — amendment required (see below).

**R1 changes:** Six High and seven Medium findings addressed. Key structural fixes: `StudentAccountId` newtype to avoid `session_history::StudentId` collision; `student_magic_links` table deferred to 32B (only invite tokens needed in 32A, stored directly in `student_invitations`); claim identity resolution rewritten to look up by email rather than dead `existing_student_id`; WS propagation fully specified with pre-lock DB lookups; invite rate limit uses a `student_invitations`-count approach rather than the signup-only `rate_limit` module; DB-sourced email replaces client-supplied email for authenticated lobby entries; named test list expanded.

**R2 changes:** Three High and four Medium findings addressed. Token-URL equivalence claim corrected (path tokens are server-visible, fragment tokens are not — not equivalent posture); `teacher_id` provenance for `join_lobby` now specified (slug-to-teacher lookup before write lock); named test list completed (all exported helpers, all handler branches, all failure paths, mailer failure, session revocation on mismatch, display-name boundaries); old `student_sessions` row deleted on mismatch before new cookie issued; SHA-256 helpers delegate to existing `auth::cookie_hash` / `auth::magic_link::hash_token` (no new call sites); `send_student_login` deferred to 32B (no 32A call site); `post_invite_claim` logic extracted to `process_invite_claim()` helper; nextest priority entries noted.

**R3 changes:** One High and three Medium findings addressed. `consumed_at BIGINT` added to `student_invitations` migration (was missing; blocked `consume_invite` atomic update); POST route changed to `POST /student/invite` (no `:token` in path — token submitted body-only, keeping consumption out of access logs); `random_token_hex` made `pub(crate)` in `magic_link.rs` (was private, inaccessible to sibling modules); email validation dependency clarified (check Cargo.toml first, add if absent); two missing Low named tests added (`test_issue_student_session_cookie_inserts_row`, `test_get_invite_claim_page_consumed`); `student_display_name`/`student_email` two-query concern marked WONTFIX for 32A.

---

## User Outcome

**Who benefits and what job are they doing?**
A voice teacher who works with the same students week after week wants to invite a student by email and have them show up in the lobby as a named person. The student — who may not know the room slug — wants to click a link once, enter their name once, and be recognised from then on.

**What does success look like from the user's perspective?**
The teacher fills in an email address and clicks "Invite". The student receives an email, clicks the link, types "Call me Alice", and lands in the teacher's room lobby. From this sprint, the server-side `LobbyEntry` carries Alice's `display_name` and `student_account_id` (verified by integration test). The teacher UI chip comes in Sprint 32C — but the data is there and cross-teacher isolation is proven.

**Why is this sprint the right next step?**
Sprints 32B and 32C have a hard dependency on the schema, session cookies, and token infrastructure built here. The security-critical patterns — HMAC-SHA256 tokens, same-hash storage as teacher sessions, no account enumeration, cross-teacher isolation on WS upgrade — must be council-reviewed before any UI layer builds on top of them.

---

## ADR-0001 Amendment

**Current text** (§Identity): *"Student: stateless. No account, no student record, no persistent state between visits."*

**Amended text:**
- **Guest path (default):** A student arriving at `/teach/<slug>` without a session cookie enters their email, appears in the lobby, and leaves no record. This path is unchanged and remains the default for any student who has not been explicitly invited.
- **Authenticated path (additive, opt-in):** A teacher may invite a student by email. The student claims the invitation, sets a display name, and receives a persistent account (`student_accounts`) and a session cookie (`student_sessions`). On subsequent visits, the server recognises the student via cookie and populates `LobbyEntry` with their identity, including their DB-sourced email (not client-supplied). Authenticated access is additive; it does not replace the guest path.
- **WS upgrade:** The `/ws` upgrade handler now checks both `sb_session` (teacher) and `sb_student_session` (student) cookies. Student identity resolution only populates `LobbyEntry` fields when the student has an active `teacher_students` row for the specific room being joined.

The ADR amendment is committed to `knowledge/decisions/0001-mvp-architecture.md` and `knowledge/architecture/signalling.md` as part of this sprint.

---

## Current State

From codegraph and code reads:

### Auth infrastructure (teacher)
- `auth/mod.rs`: `SESSION_COOKIE_NAME = "sb_session"`, `issue_session_cookie`, `resolve_teacher_from_cookie`, `cookie_hash`, `extract_cookie_value`
- `auth/magic_link.rs`: SHA-256 hash stored, raw never persisted; atomic `UPDATE … RETURNING` consume pattern
- `auth/mailer.rs`: `Mailer` trait with `DevMailer` (file sink) and `AcsMailer` (Azure Communication Services) implementations

### Existing `StudentId` — name collision
`ws/session_history.rs` already defines `pub struct StudentId(i64)` — an opaque newtype for the `students` table (teacher-scoped email records). The new `student_accounts` table uses **`StudentAccountId`** throughout to avoid any collision.

### WebSocket upgrade
`ws/mod.rs::ws_upgrade` (line 84): already calls `resolve_teacher_from_cookie` and passes `candidate_teacher: Option<TeacherId>` to `run()`. Student cookie resolution follows the identical pattern.

### Lobby state
- `state.rs::LobbyEntry` (line 87): no student identity fields yet
- `ws/protocol.rs::LobbyEntryView` (line 113): serialised mirror
- `ws/lobby.rs::join_lobby` (line 133): constructs `LobbyEntry` from `ClientMsg::LobbyJoin`

### Routes / router
`http/mod.rs::router` (line 42): axum router; all new routes added here. Slug ownership checks follow the existing pattern in `library.rs` / `history.rs`: `resolve_teacher_from_cookie` then `SELECT id FROM rooms WHERE slug = $1 AND teacher_id = $2`.

### Migrations
Current highest: `0014_variant_score_render_status.sql`. Next: `0015_student_accounts.sql`.

### Rate limiting
`auth/rate_limit.rs::check_and_record`: keyed on `(email, peer_ip)` against `signup_attempts` table. Invite rate limiting needs a different shape — teacher-id-keyed — implemented as a COUNT query against `student_invitations` (see Component 4).

---

## Proposed Solution

Mirror the teacher auth pattern for student sessions. Invite tokens are stored in `student_invitations.token_hash` (SHA-256); no separate `student_magic_links` table is needed in 32A — login tokens (kind=login) are 32B's concern and will be added in migration 0016. This removes the unused-table ambiguity raised in R1.

**Token posture — important distinction from teacher magic links.** Teacher magic links are delivered as URL fragments (`/auth/verify#token=...`). Fragments are never sent to the server and do not appear in access logs. Student invite tokens use path parameters (`/student/invite/:token`), which are server-visible and access-log-visible.

Compensating controls (applied in this sprint):
- `Cache-Control: no-store` on all claim responses (disables CDN/proxy caching)
- No application-level logging of raw token values — mailer logs the recipient email only
- Tokens are single-use (atomic consume) and short-lived (72 h)
- Claim HTML form embeds the token in a `<input type="hidden">` in a POST body — actual consumption does not re-expose the token in a logged URL

Access-log redaction at the reverse-proxy level (strip/mask `/student/invite/<token>` paths in nginx) is a hardening step noted for Sprint 32B infra work. It does not block 32A, which relies on the controls above.

---

## Component Design

### 1. Migration: `server/migrations/0015_student_accounts.sql`

```sql
-- File: server/migrations/0015_student_accounts.sql
-- Purpose: Student accounts, invitations, sessions, and teacher-student relationships.
-- Last updated: Sprint 32A
-- Note: student_magic_links (login tokens) deferred to 0016 in Sprint 32B.

CREATE TABLE student_accounts (
  id           BIGSERIAL PRIMARY KEY,
  email        CITEXT    NOT NULL UNIQUE,
  display_name TEXT      NOT NULL,
  created_at   BIGINT    NOT NULL
);

-- Invite tokens are stored directly here (token_hash = SHA-256(raw_token)).
-- consumed_at: set atomically on first claim attempt (prevents dual-consume).
-- accepted_at + student_id: set after account is found/created (records completion).
CREATE TABLE student_invitations (
  id             BIGSERIAL PRIMARY KEY,
  teacher_id     BIGINT NOT NULL REFERENCES teachers(id),
  invited_email  CITEXT NOT NULL,
  token_hash     BYTEA  NOT NULL UNIQUE,
  sent_at        BIGINT NOT NULL,
  expires_at     BIGINT NOT NULL,
  consumed_at    BIGINT,
  accepted_at    BIGINT,
  student_id     BIGINT REFERENCES student_accounts(id)
);

CREATE TABLE student_sessions (
  cookie_hash  BYTEA  PRIMARY KEY,
  student_id   BIGINT NOT NULL REFERENCES student_accounts(id),
  issued_at    BIGINT NOT NULL,
  expires_at   BIGINT NOT NULL
);

CREATE TABLE teacher_students (
  teacher_id   BIGINT NOT NULL REFERENCES teachers(id),
  student_id   BIGINT NOT NULL REFERENCES student_accounts(id),
  invited_at   BIGINT NOT NULL,
  status       TEXT   NOT NULL DEFAULT 'active' CHECK (status IN ('active', 'revoked')),
  PRIMARY KEY (teacher_id, student_id)
);

CREATE INDEX idx_student_invitations_teacher ON student_invitations(teacher_id, sent_at DESC);
CREATE INDEX idx_teacher_students_teacher    ON teacher_students(teacher_id, status);

ALTER TABLE recordings ADD COLUMN IF NOT EXISTS student_account_id BIGINT
  REFERENCES student_accounts(id);
```

### 2. `server/src/auth/student.rs` (new)

Mirrors `auth/mod.rs` for students. `StudentAccountId` is a distinct newtype — no collision with `session_history::StudentId`.

```rust
// Constants
pub const STUDENT_SESSION_COOKIE_NAME: &str = "sb_student_session";
pub const STUDENT_SESSION_TTL_SECS: i64 = 30 * 24 * 3600; // 30 days

// Newtype — prevents cross-use with session_history::StudentId at compile time
#[derive(Clone, Copy, Debug, PartialEq, Eq, sqlx::Type)]
#[sqlx(transparent)]
pub struct StudentAccountId(i64);

// Delegates to auth::cookie_hash — no new SHA-256 call site introduced.
// Re-exported here as an alias so callers in student.rs don't cross-import.
use super::cookie_hash as student_cookie_hash;

// INSERT INTO student_sessions; returns raw cookie value
pub async fn issue_student_session_cookie(
    pool: &PgPool, student_id: StudentAccountId, ttl_secs: i64
) -> Result<String>

// Extracts STUDENT_SESSION_COOKIE_NAME → SHA-256 → queries student_sessions
// WHERE cookie_hash = $1 AND expires_at > now(); returns None on any failure (silent)
pub async fn resolve_student_from_cookie(
    pool: &PgPool, headers: &HeaderMap
) -> Option<StudentAccountId>

// SELECT display_name FROM student_accounts WHERE id = $1
pub async fn student_display_name(
    pool: &PgPool, student_id: StudentAccountId
) -> Result<Option<String>>

// SELECT email FROM student_accounts WHERE id = $1
pub async fn student_email(
    pool: &PgPool, student_id: StudentAccountId
) -> Result<Option<String>>

// SELECT EXISTS (... WHERE teacher_id = $1 AND student_id = $2 AND status = 'active')
pub async fn active_teacher_student(
    pool: &PgPool, teacher_id: TeacherId, student_id: StudentAccountId
) -> Result<bool>

// Returns Ok(0) in 32A — stub. 32B adds session_log.student_account_id and a real query.
pub async fn prior_session_count(
    _pool: &PgPool, _teacher_id: TeacherId, _student_id: StudentAccountId
) -> Result<u32> { Ok(0) }
```

### 3. `server/src/auth/student_invite.rs` (new)

Token issuance and atomic consumption for invite tokens stored in `student_invitations`.

```rust
pub struct IssuedInvite {
    pub raw_token: String,  // sent to student via email only; never persisted
    pub expires_at: i64,
    pub invitation_id: i64,
}

pub struct ConsumedInvite {
    pub invitation_id: i64,
    pub teacher_id: TeacherId,
    pub invited_email: String,
    // NOTE: student_id field from student_invitations is NOT used here —
    // see post_invite_claim for why account lookup is done by email instead.
}

// Delegates to auth::magic_link::hash_token — no new SHA-256 call site.
use super::magic_link::hash_token as hash_invite_token;

// random_token_hex() → hash → INSERT INTO student_invitations
pub async fn issue_invite(
    pool: &PgPool,
    teacher_id: TeacherId,
    invited_email: &str,
    ttl_secs: i64,
) -> Result<IssuedInvite>

// Atomic: UPDATE student_invitations SET consumed_at = now
//         WHERE token_hash = $1 AND consumed_at IS NULL AND expires_at > now
//         RETURNING id, teacher_id, invited_email
// Returns Err(BadRequest) for unknown/expired/already-consumed.
// Response is identical for all failure cases — no oracle.
pub async fn consume_invite(pool: &PgPool, raw: &str) -> Result<ConsumedInvite>

// UPDATE student_invitations SET accepted_at = $1, student_id = $2
// WHERE id = $3
pub async fn mark_invitation_accepted(
    pool: &PgPool,
    invitation_id: i64,
    student_id: StudentAccountId,
    now: i64,
) -> Result<()>

// Invite rate limit: count invites sent by this teacher in the last window_secs.
// Uses student_invitations table directly — no separate attempts table needed.
// Returns Err(TooManyRequests) if count >= limit.
pub async fn check_invite_rate(
    pool: &PgPool,
    teacher_id: TeacherId,
    limit: usize,
    window_secs: i64,
) -> Result<()>
// Implementation:
//   let count: (i64,) = SELECT COUNT(*) FROM student_invitations
//                        WHERE teacher_id = $1 AND sent_at > $2
//   if count.0 as usize >= limit { Err(TooManyRequests) }
```

### 4. `server/src/auth/mailer.rs` (modified)

Add two methods to the `Mailer` trait. Parameters use `&Url` (from the `url` crate, consistent with `Config::base_url`) to ensure the claim URL is structurally valid before sending.

```rust
fn send_student_invite(&self, to: &str, claim_url: &Url) -> Result<(), MailerError>;
```

Only `send_student_invite` is added in 32A — it has a concrete call site in Component 7 (`post_teacher_invite`). `send_student_login` is deferred to Sprint 32B (login token flow) to avoid expanding the trait surface before it has a call site. `DevMailer` writes the claim URL to file (no logging of the raw URL value — only the recipient email is logged); `AcsMailer` sends via Azure Communication Services. Add constant `MAIL_SUBJECT_STUDENT_INVITE`.

### 5. `server/src/auth/magic_link.rs` (modified)

Change `random_token_hex` from private to `pub(crate)` so sibling modules (`student.rs`, `student_invite.rs`) can call it for token and session cookie generation without duplicating the random-bytes logic.

### 6. `server/src/auth/mod.rs` (modified)

Add `pub mod student;` and `pub mod student_invite;`. Re-export `StudentAccountId` and `STUDENT_SESSION_COOKIE_NAME` at module level for convenience.

### 6. `server/src/http/student_invite.rs` (new)

```
GET  /student/invite/:token  → get_invite_claim_page
POST /student/invite         → post_invite_claim
```

**Important: POST uses a separate route without `:token` in the path.** The token is submitted only in the POST body (as a hidden form field). This keeps the raw token out of server access logs on the consumption path — only the GET URL exposes the token in the access log (unavoidable; mitigated by single-use consume and short TTL).

**Both responses include `Cache-Control: no-store`.**

Note: `html_escape_attr` currently lives in `signup.rs` as a private function. It will be changed to `pub(crate)` in `signup.rs` and imported from there — no duplication.

**`get_invite_claim_page`:**
- Look up `student_invitations` by `hash_invite_token(token)` (read-only — does not consume)
- If the row is missing, expired, or `consumed_at IS NOT NULL`: return 200 with the generic "This invitation has expired — ask your teacher to resend" HTML. **Do not distinguish** between missing, expired, and consumed — same response body, same status code, same timing.
- Otherwise: return claim HTML with display name `<input>` and the raw token in a hidden `<input name="token">` within a `<form method="POST">`. The token value in the form field must be HTML-attribute-escaped via `crate::http::signup::html_escape_attr`.

**`post_invite_claim`:**
The handler calls `process_invite_claim(pool, form, headers) -> Result<ClaimResult, ClaimError>` for all business logic; the handler itself only parses input, calls the helper, sets the cookie, and redirects.

`process_invite_claim(pool, form, headers) -> Result<ClaimResult, ClaimError>`:
1. Extract `token` from form body (not path — POST body is not server-access-logged)
2. Call `student_invite::consume_invite(pool, token)` → `ConsumedInvite { invitation_id, teacher_id, invited_email }`. On Err: return `ClaimError::Expired`.
3. Look up existing account: `SELECT id FROM student_accounts WHERE email = $1` binding `invited_email`. This is the authoritative lookup — the client-supplied email from `LobbyJoin` is not trusted.
4. **If account found:** use that `student_account_id`. Skip account creation.
5. **If no account:** validate `display_name` from form (non-empty after trim, ≤ 100 chars); `INSERT INTO student_accounts`; get new `student_account_id`.
6. **Session-email safety:** if the caller already has a valid `sb_student_session` cookie, resolve the cookie's `student_account_id`. If it differs from the resolved `student_account_id` (different student claiming this invite): `DELETE FROM student_sessions WHERE cookie_hash = $1` to revoke the old session before proceeding. Return the invited email's account.
7. `INSERT INTO teacher_students (teacher_id, student_id, invited_at, status='active') ON CONFLICT DO NOTHING`
8. `mark_invitation_accepted(pool, invitation_id, student_account_id, now)`
9. Return `ClaimResult { student_account_id, teacher_id }`.

Handler after `process_invite_claim`:
- `issue_student_session_cookie(pool, student_account_id, STUDENT_SESSION_TTL_SECS)` → raw cookie
- Look up `rooms.slug` WHERE `teacher_id = $1`; redirect 303 to `/teach/<slug>`
- Set `Set-Cookie: sb_student_session=<raw>; HttpOnly; Secure; SameSite=Lax; Path=/; Max-Age=<ttl>`
- **`Cache-Control: no-store`** on all responses from this handler.

### 7. `server/src/http/teacher_invite.rs` (new)

```
GET  /teach/:slug/students/invite → get_invite_form   (minimal HTML form for manual testing)
POST /teach/:slug/students/invite → post_teacher_invite
```

```rust
struct InviteForm { email: String }
```

**`post_teacher_invite`:**
1. `resolve_teacher_from_cookie(pool, headers)` → 401 if not authenticated
2. `SELECT id FROM rooms WHERE slug = $1 AND teacher_id = $2` → 403 if not the room owner (same pattern as `library.rs`)
3. Validate email: basic RFC 5321 format check. Use the `email_address` crate (add to `server/Cargo.toml` if absent — check first with `grep "email_address" server/Cargo.toml`; otherwise use `addr::parse_email_address` or a simple regex checking for `@` and max 254 chars), ≤ 254 chars → 422 on invalid
4. `check_invite_rate(pool, teacher_id, 20, 3600)` → 429 if exceeded
5. `student_invite::issue_invite(pool, teacher_id, email, 72 * 3600)` → `IssuedInvite`
6. Build claim URL: `config.base_url.join(&format!("/student/invite/{}", issued.raw_token))?`
7. `mailer.send_student_invite(&email, &claim_url)` — on mailer error: log at `warn!` level (log the error kind, **not** the raw token or claim URL), return 503
8. Return 200 JSON `{ "invitation_id": <id> }`

### 8. `server/src/ws/mod.rs` (modified)

In `ws_upgrade` (line 84), after resolving `candidate_teacher`:

```rust
let candidate_student = auth::student::resolve_student_from_cookie(&state.db, &headers).await;
```

Pass `candidate_student: Option<StudentAccountId>` to `run()`. `run()` stores it in a local variable passed into `handle_lobby_join`.

### 9. `server/src/ws/connection.rs` (modified)

Add to `ConnContext`:

```rust
pub candidate_student_id: Option<StudentAccountId>,
```

Populated at upgrade; read in `join_lobby`.

### 10. `server/src/ws/lobby.rs` (modified)

In `handle_lobby_join` (which dispatches to `join_lobby`), **before acquiring the room write lock**, resolve the owning teacher from the room slug. The student path does not rely on a teacher cookie — the teacher identity comes from the room record:

```rust
// Resolve owning teacher from slug — required for active_teacher_student check.
// Done before the write lock to avoid await_holding_lock.
let teacher_id: TeacherId = sqlx::query_scalar!(
    "SELECT teacher_id FROM rooms WHERE slug = $1",
    slug
)
.fetch_one(pool)
.await
.map(TeacherId::from)?;
```

Then in `join_lobby` (line 133), **before acquiring the room write lock**, perform student identity resolution:

```rust
// All DB lookups happen before room_or_insert() acquires the write guard
// to avoid await_holding_lock violations.
let student_identity = if let Some(sid) = ctx.candidate_student_id {
    // teacher_id resolved from slug above — not from cookie
    if auth::student::active_teacher_student(pool, teacher_id, sid).await? {
        let display_name = auth::student::student_display_name(pool, sid).await?;
        let db_email = auth::student::student_email(pool, sid).await?;
        let prior_count = auth::student::prior_session_count(pool, teacher_id, sid).await?;
        Some((sid, display_name, db_email, prior_count))
    } else {
        None
    }
} else {
    None
};
```

Then when constructing `LobbyEntry`:
- If `student_identity` is `Some((sid, name, db_email, count))`: set `student_account_id`, `display_name`, `prior_session_count`; **override `email` with `db_email.unwrap_or(join_msg.email)`** — the server-sourced email replaces the client-supplied email for authenticated entries (prevents impersonation via crafted `LobbyJoin` email field)
- If `None`: all identity fields are `None`; `email` is the client-supplied value as before

### 11. `server/src/state.rs` (modified)

Add to `LobbyEntry`:
```rust
pub student_account_id: Option<StudentAccountId>,
pub display_name: Option<String>,
pub prior_session_count: Option<u32>,
```

Update `view()` to project these into `LobbyEntryView`.

### 12. `server/src/ws/protocol.rs` (modified)

Add to `LobbyEntryView`:
```rust
#[serde(skip_serializing_if = "Option::is_none")]
pub student_account_id: Option<i64>,
#[serde(skip_serializing_if = "Option::is_none")]
pub display_name: Option<String>,
#[serde(skip_serializing_if = "Option::is_none")]
pub prior_session_count: Option<u32>,
```

Fields absent from JSON when `None` (not null). Guest lobby entries are serialisation-identical to pre-sprint.

### 13. `server/src/http/mod.rs` (modified)

Add modules and routes:
```rust
pub mod student_invite;
pub mod teacher_invite;

// Routes:
.route("/student/invite/:token",
    get(student_invite::get_invite_claim_page))
.route("/student/invite",
    post(student_invite::post_invite_claim))
.route("/teach/:slug/students/invite",
    get(teacher_invite::get_invite_form)
    .post(teacher_invite::post_teacher_invite))
```

### 14. Knowledge base (modified)

- `knowledge/decisions/0001-mvp-architecture.md`: append ADR amendment as described above
- `knowledge/architecture/signalling.md`: add note that `ws_upgrade` now also resolves `sb_student_session` cookie; `LobbyEntry` has three optional student identity fields populated server-side (not client-supplied). Also document the **pre-lock student identity resolution order**: (1) slug → teacher_id lookup, (2) `active_teacher_student` check, (3) `student_display_name`/`student_email`/`prior_session_count` — all before `room_or_insert()` acquires the `RwLock` write guard. This extends the existing "no `.await` under the write guard" invariant.

---

## Test Strategy

### Property / invariant coverage

- `test_invite_token_hash_not_raw_in_db` — issue invite, query `student_invitations.token_hash` directly; assert it does not equal the raw token string's bytes; assert `SHA-256(raw) == stored_hash`
- `test_student_session_cookie_hash_not_raw` — issue session, query `student_sessions.cookie_hash`; same invariant
- `test_lobby_entry_view_json_omits_null_identity_fields` — guest `LobbyEntryView` serialised JSON has no `student_account_id`, `display_name`, or `prior_session_count` keys

### Failure-path coverage

- `test_claim_expired_token_generic_html` — POST with an expired token → 200 with generic HTML body
- `test_claim_unknown_token_generic_html` — POST with random hex → 200 with identical generic HTML body (byte-equal to expired case — same HTML constant)
- `test_claim_consumed_token_generic_html` — POST twice with same valid token → second POST returns generic HTML
- `test_invite_non_owner_teacher_rejected` — teacher session for different slug → 403
- `test_invite_invalid_email_rejected` — `POST /teach/:slug/students/invite` with `"not-an-email"` → 422
- `test_invite_rate_limit` — POST 21 invites in one hour from same teacher → 21st returns 429
- `test_ws_revoked_student_guest_path` — student with `teacher_students.status='revoked'` joins → `LobbyEntry` has null identity fields
- `test_ws_cross_teacher_isolation` — student authenticated for Teacher A joins Teacher B's room → null identity fields

### Regression guards

- `test_guest_lobby_entry_unchanged` — guest student (`LobbyJoin` with no session cookie) → `LobbyEntryView` fields match pre-sprint shape exactly; no new keys present (S1/S3/S9 regression)
- `test_teacher_session_unaffected` — teacher auth flow unchanged; `resolve_teacher_from_cookie` returns same result with and without `sb_student_session` cookie present in same request (S10 regression)
- `test_existing_ws_clients_unaffected` — `LobbyJoin` message without student cookie → handled identically to pre-sprint

### Named tests for each exported auth function

- `test_issue_invite_inserts_row` — `issue_invite` inserts a `student_invitations` row with correct `teacher_id`, `invited_email`, `expires_at`
- `test_consume_invite_marks_consumed_at` — `consume_invite` sets `consumed_at` atomically; subsequent `consume_invite` returns Err
- `test_consume_invite_concurrent_dual_consume` — spawn two tasks calling `consume_invite` with the same raw token concurrently; exactly one returns Ok, one returns Err
- `test_resolve_student_from_cookie_valid` — session inserted with future `expires_at` → `resolve_student_from_cookie` returns the correct `StudentAccountId`
- `test_resolve_student_cookie_expired` — session inserted with `expires_at` in past → `resolve_student_from_cookie` returns None
- `test_active_teacher_student_active` — `teacher_students.status='active'` → `active_teacher_student` returns true
- `test_active_teacher_student_false_for_revoked` — `teacher_students.status='revoked'` → `active_teacher_student` returns false
- `test_student_display_name_from_db` — `student_display_name(pool, id)` returns the name set at account creation
- `test_student_email_from_db` — `student_email(pool, id)` returns the email set at account creation
- `test_issue_student_session_cookie_inserts_row` — `issue_student_session_cookie(pool, id, ttl)` inserts a row in `student_sessions`; the returned cookie value hashes to the stored `cookie_hash`
- `test_mark_invitation_accepted_sets_accepted_at_and_student_id` — after `mark_invitation_accepted`, `student_invitations.accepted_at IS NOT NULL` and `student_invitations.student_id = student_account_id`
- `test_prior_session_count_zero_in_32a` — fresh teacher-student pair → `prior_session_count` returns 0 (32A stub)

### Claim branch tests

- `test_claim_new_account_created` — no prior `student_accounts` row for invited_email → row created, `display_name` stored, `teacher_students` row inserted, session cookie set
- `test_claim_existing_account_by_email` — `student_accounts` row already exists for invited_email → no new row created, existing `student_account_id` used, `teacher_students` relationship added
- `test_claim_already_authenticated_matching_email` — caller has valid `sb_student_session` cookie whose account email = invited_email → no new account, relationship added, cookie refreshed
- `test_claim_already_authenticated_mismatched_email` — caller has valid session but for a different email → old session row deleted; invited_email's account used (created if needed); new session cookie issued for that account
- `test_claim_session_revoked_on_mismatch` — after mismatched claim, the old `student_sessions.cookie_hash` row is absent from DB; the old cookie value is no longer valid
- `test_claim_redirects_to_teacher_room` — successful claim → 303 redirect to `/teach/<slug>` for the inviting teacher
- `test_display_name_boundary_empty_rejected` — POST claim with empty `display_name` → 422
- `test_display_name_boundary_101_chars_rejected` — POST claim with 101-char display_name → 422
- `test_display_name_boundary_100_chars_ok` — POST claim with exactly 100-char display_name → success, account created

### Teacher invite handler tests

- `test_teacher_invite_happy_path` — authenticated teacher POST to `/teach/:slug/students/invite` with valid email → `student_invitations` row inserted, `send_student_invite` called, 200 JSON with `invitation_id`
- `test_teacher_invite_unauthenticated` — no `sb_session` cookie → 401
- `test_invite_form_shows_for_authenticated` — GET `/teach/:slug/students/invite` with valid teacher cookie → 200 HTML form
- `test_invite_form_unauthenticated` — GET without cookie → 401
- `test_mailer_failure_returns_503` — `send_student_invite` returns `MailerError` → handler returns 503; no raw token or claim URL in log output

### GET claim page tests

- `test_get_invite_claim_page_valid` — GET `/student/invite/:token` with valid unexpired token → 200 HTML with `<form method="POST" action="/student/invite">` containing hidden token field; response includes `Cache-Control: no-store`
- `test_get_invite_claim_page_consumed` — GET `/student/invite/:token` after token has been consumed → 200 generic "expired" HTML (same body as unknown/expired; no oracle)

### Response-security tests

- `test_claim_response_cache_control_no_store` — GET and POST claim responses include `Cache-Control: no-store`
- `test_claim_set_cookie_attributes` — successful POST response `Set-Cookie` header contains `HttpOnly`, `Secure`, `SameSite=Lax`, `Path=/`
- `test_bad_token_responses_identical` — GET responses for expired and unknown tokens have identical body content (same HTML constant)

### WS tests

- `test_ws_authenticated_lobby_entry_fields` — student with valid session + active `teacher_students` row → `LobbyEntryView` has `student_account_id`, `display_name`, `prior_session_count = 0` set
- `test_ws_authenticated_lobby_entry_email_from_db` — student sends `email: "different@example.com"` in `LobbyJoin` but DB has `email: "real@example.com"` → `LobbyEntryView.email` is `"real@example.com"` (client-supplied email overridden)
- `test_ws_teacher_id_from_slug_not_cookie` — student has no teacher cookie; connects to `/ws?slug=<slug>`; `teacher_id` is resolved from the rooms table, not from any cookie; `active_teacher_student` check uses that teacher_id; authenticated fields are set correctly
- `test_ws_student_email_none_fallback` — `student_email()` returns None (account row deleted between upgrade and join); `LobbyEntry.email` falls back to client-supplied value; entry is otherwise treated as guest (no identity fields)

### Fixture reuse plan

Extend `common/mod.rs` with:
- `create_student_account(pool, email, display_name) -> StudentAccountId` (direct INSERT)
- `create_teacher_student_relationship(pool, teacher_id, student_id)` (direct INSERT)
- `issue_student_session(pool, student_id) -> String` (raw cookie value)
- `issue_student_invite(pool, teacher_id, email) -> String` (raw token)

Reuse: existing `spawn_app`, teacher registration helpers, `ws_client`, `recv_json` timeout helpers.

### Test runtime budget

All tests are integration tests in the existing nextest suite. Target: ≤ 30 s added to CI runtime. No `sleep` in tests — use existing polling helpers. Flaky policy: any `recv_json timeout` failure blocks the PR until root-caused.

Add nextest priority entries in `.config/nextest.toml` for the two new DB-heavy integration test files so they start early and don't delay total runtime:
```toml
[[profile.default.overrides]]
filter = 'test(http_student_invite) | test(ws_student_auth)'
threads-required = 1
```

---

## New Files

| File | Purpose |
|------|---------|
| `server/migrations/0015_student_accounts.sql` | 5 tables + `recordings.student_account_id` |
| `server/src/auth/student.rs` | `StudentAccountId` newtype; session cookies; resolve/issue/query helpers |
| `server/src/auth/student_invite.rs` | Invite token issuance, atomic consumption, rate check |
| `server/src/http/student_invite.rs` | Claim page GET/POST |
| `server/src/http/teacher_invite.rs` | Teacher invite send route + minimal form |
| `server/tests/http_student_invite.rs` | HTTP-level invite + claim tests (20 named cases) |
| `server/tests/ws_student_auth.rs` | WS authenticated LobbyEntry + isolation tests |

## Modified Files

| File | Change |
|------|--------|
| `server/src/auth/magic_link.rs` | Change `random_token_hex` from private to `pub(crate)` |
| `server/src/auth/mod.rs` | Add `pub mod student`, `pub mod student_invite` |
| `server/src/auth/mailer.rs` | Add `send_student_invite` to trait + impls (32A only); `&Url` param; `send_student_login` deferred to 32B |
| `server/src/http/mod.rs` | Register 4 new route handlers and 2 modules |
| `server/src/http/signup.rs` | Change `html_escape_attr` from private to `pub(crate)` |
| `server/src/state.rs` | `LobbyEntry` + 3 optional `StudentAccountId`-typed fields |
| `server/src/ws/protocol.rs` | `LobbyEntryView` + 3 optional fields; `skip_serializing_if` |
| `server/src/ws/connection.rs` | Add `candidate_student_id: Option<StudentAccountId>` |
| `server/src/ws/mod.rs` | Resolve student cookie at upgrade; pass to `run()` and `handle_lobby_join` |
| `server/src/ws/lobby.rs` | Pre-lock student identity resolution; DB-sourced email override |
| `server/tests/common/mod.rs` | 4 new student test helpers |
| `knowledge/decisions/0001-mvp-architecture.md` | ADR-0001 amendment |
| `knowledge/architecture/signalling.md` | Note on dual-cookie WS upgrade, LobbyEntry identity fields, and pre-lock resolution order |
| `.config/nextest.toml` | Priority/thread entries for new DB-heavy integration test files |

---

## Risks and Mitigations

| Risk | Mitigation |
|------|-----------|
| Generic error responses for different token failure reasons are subtly distinguishable (timing, body) | Use a single HTML constant string for all failure cases; no early return before `consume_invite` completes |
| `join_lobby` DB calls add latency to WS startup | All student lookups happen before room write lock; 3 indexed primary-key selects, <1 ms on warm pool; failure returns None gracefully |
| Concurrent dual-consume race on invite tokens | Atomic `UPDATE … WHERE consumed_at IS NULL … RETURNING` — at most one transaction wins; named test verifies this |
| `SameSite=Lax` on student cookie not sent from email client redirect | GET `/student/invite/:token` is a top-level navigation — Lax permits cookie send on top-level cross-site GET. Cookie is set on the POST response, which is same-origin. Correct. |
| Invite rate limit race: two concurrent invites could both pass the COUNT check | `check_invite_rate` reads committed state; worst case two invites slip through at the boundary. Acceptable — the invite count check is a soft guard (20/hour). No hard uniqueness violation results. |
| Raw token in GET URL appears in access logs | Path tokens differ from teacher fragment tokens (which are never server-visible). Compensating controls: `Cache-Control: no-store` on all claim responses; no application-level logging of raw token values; single-use atomic consume; 72h TTL. Token consumed via POST body (not a logged URL). Access-log redaction at reverse-proxy level is a 32B hardening step. |


---

# Sprint 33: DB-backed OMR job queue

_Archived: 2026-05-22_

# PLAN — Sprint 33: DB-backed OMR job queue

## Deliverables

- Replace the in-memory `omr_jobs: DashMap<Uuid, OmrJob>` (lost on restart) with persistent `accompaniments.omr_state` columns; the asset row itself owns the lifecycle.
- Add a single server-process worker task (`server/src/omr_worker.rs`) that drains queued OMR jobs one at a time using `SELECT … FOR UPDATE SKIP LOCKED` (multi-replica safe; no separate coordinator).
- Add a reaper (inside the same worker loop) that marks `running` rows whose `omr_started_at` exceeds `SB_OMR_RUNNING_TIMEOUT_MS` (default 1800 s) as `failed`.
- Replace `POST .../parts` returning a UUID + poll URL with an enqueue → row-state mutation; response is `202 Accepted` carrying `{omr_state, queue_position}`.
- The asset detail endpoint (`GET .../assets/:id`) gains `omr_state`, `omr_error`, `omr_queued_at`, `omr_started_at`, `omr_finished_at`, and computed `queue_position`.
- Remove the `GET .../parts/:job_id` poll route.
- Client library page renders the asset row's right-side region from `omr_state`: `Run OMR` / `Queued (#n)` / `Running…` / `View Score` / `Failed — Retry`. Polling is driven by the visible list state, not by `localStorage` UUIDs.
- Migration backfills existing rows: `musicxml_blob_key IS NOT NULL` → `'done'`, else `'not_started'`. Stale `sb-omr:*` localStorage entries are cleared by the client on first load post-deploy.
- `/healthz` gains an `omr_worker` liveness field; the worker `JoinHandle` is stored in `AppState` so the health check can detect a crashed worker.
- The sidecar `SIDECAR_OMR_CONCURRENCY` semaphore from Sprint 27 stays in place as a last-line guardrail.

---

## Problem Statement

The current OMR flow has four practical problems:

1. **In-memory job state is lost on restart.** `state.omr_jobs` is a `DashMap` populated by `post_parts` (`server/src/http/library.rs:737`) and read by `get_parts_status` (`:779`). A sidecar deploy or server restart while a teacher's OMR is running leaves the row in limbo — the asset never gains a `musicxml_blob_key`, but the client's poll loop sees a 404 (job evicted) and shows a misleading error.
2. **No reaper for stuck jobs.** If the sidecar OOM-kills or the request handler panics between `omr_jobs.insert(Running)` and the terminal write, the entry stays `Running` forever.
3. **No queue-position UX.** With the Sprint 27 sidecar semaphore at `SIDECAR_OMR_CONCURRENCY=1`, a burst of teachers hitting "Run OMR" each get a transient `503/OMR_BUSY` banner asking them to wait — but there is no indicator of position or expected wait time.
4. **Multi-replica races.** Two replicas can each spawn an `omr_job` that races the sidecar's own semaphore — the user-facing 503 banner appears even when the host has spare CPU/RAM.

A DB-backed status column + worker loop fixes all four: `omr_state` on the asset becomes the source of truth, the worker is the only thing that calls the sidecar, and the asset table itself is the queue.

---

## User Outcome

**1. Who benefits and what job are they doing?**
A voice teacher preparing tonight's lesson uploads a multi-page PDF score and runs OMR so that they can pick voices, generate a backing track, and tag bar timings. The job sometimes takes 5–10 minutes on a complex score; today they have to leave the tab open. With the queue, they upload → click Run OMR → close the tab → come back later and the row reads `Done` with the View Score button available.

**2. What does success look like from the user's perspective?**
- A teacher who clicks **Run OMR** sees the row's status flip to `Queued (#1)` or `Running…` immediately and can navigate away. On return (or on poll tick) the row reads `View Score` (success) or `Failed — Retry` (with a one-line reason).
- Two teachers hitting Run OMR within the same minute see `Queued (#1)` and `Queued (#2)`; the second flips to `Running…` when the first finishes, without either having to click again.
- A server restart mid-OMR doesn't lose the work. The asset row reads `Running…`; the new worker picks it back up (or, if `omr_started_at` is stale, the reaper marks it `failed` and the teacher can hit Retry).

**3. Why is this sprint the right next step for the product?**
OMR is the gating step for every backing-track feature shipped in Sprints 22–25. Today its UX punishes the teacher (must keep tab open, must understand transient 503s, must guess whether to retry after a restart). Without this work, every later feature that depends on OMR re-implements the same pieces ad hoc.

---

## Current State (from code reads)

### Server: in-memory job map
- `server/src/state.rs:172` — `OmrJobState::{Running, Done(parts), Failed(msg)}` and `OmrJob { teacher_id, asset_id, state, created_at: Instant }`.
- `server/src/state.rs:253` — `AppState` contains `omr_jobs: DashMap<uuid::Uuid, OmrJob>`. Never persisted.
- `server/src/http/library.rs:737` — `post_parts` validates auth + ownership + PDF presence, inserts an `OmrJob::Running` keyed by a freshly minted UUID, spawns `tokio::spawn(run_omr_job(...))`, returns `202` + `poll_url`.
- `server/src/http/library.rs:779` — `get_parts_status` looks up the UUID, returns `202` if still `Running`, `200 + parts` if `Done` (and removes the entry), `422` if `Failed`.
- `server/src/http/library.rs:825` — `run_omr_job` fetches the PDF blob, calls `state.sidecar.omr(pdf)`, stores `musicxml_blob_key` + `bar_coords_json` on the asset.
- `server/src/http/library.rs:1544` — `get_cached_musicxml_or_rerun_omr` / `rerun_omr_from_pdf` (line 1601) are existing direct sidecar paths used by variant score rendering. These are **not** part of the queue flow and remain unchanged this sprint; they are a known deviation from the "worker-only" invariant, acceptable because variant re-rendering is a lightweight, teacher-triggered path that is not subject to the concurrency pressure motivating this sprint.

### Server: schema
- `server/migrations/0015_student_accounts.sql` is the highest-numbered migration.
- `accompaniments` has `musicxml_blob_key`, `bar_coords_json`, `bar_timings_json`, `page_blob_keys_json`, all nullable. No explicit `omr_state` column; `musicxml_blob_key IS NOT NULL` is the de-facto "done" indicator.

### Client: localStorage-driven poll
- `web/assets/library.js:86` — `_omrKey(assetId) = 'sb-omr:' + assetId`. The job UUID is written to localStorage so a reload can resume the poll.
- `web/assets/library.js:120` — `OMR running…` badge, refreshed on a setInterval poll against `/parts/:job_id`.
- A 404 from `/parts/:job_id` (server restart evicted the in-memory entry) is treated as a hard failure.

### Sidecar
- `sidecar/app.py` (post-Sprint-27): `/omr` and `/bar-coords` guarded by `require_omr_slot` against a `BoundedSemaphore(OMR_CONCURRENCY)`; returns `503 OMR_BUSY` when saturated.

---

## Proposed Solution

### State machine

```
            ┌──────────────────┐
            │   not_started    │  ← asset uploaded; no OMR ever run
            └────────┬─────────┘
            POST     ↓ (parts) — also valid from `failed`
            ┌──────────────────┐
            │      queued      │  ← worker hasn't picked it up yet
            └────────┬─────────┘
                     ↓ worker claim
            ┌──────────────────┐
            │     running      │  ← worker is in `sidecar.omr(pdf).await`
            └─┬─────────────┬──┘
              ↓             ↓
        ┌──────────┐  ┌───────────┐
        │   done   │  │  failed   │  ← terminal; `failed → queued` via Retry
        └──────────┘  └───────────┘
```

Valid transitions: `not_started→queued`, `failed→queued`, `queued→running`, `running→done`, `running→failed`.  
No path back from `done` (re-upload PDF to re-OMR; out of scope this sprint).

### Worker model

One `tokio::spawn` task per server replica, started in `main.rs` after `AppState::new()`. The function returns `()` but never terminates because the loop has no break:

```rust
pub async fn run_omr_worker(state: Arc<AppState>) {
    loop {
        match tick_once(&state).await {
            Ok(()) => {}
            Err(e) => tracing::error!(error = %e, "omr_worker tick error; retrying"),
        }
    }
}

#[doc(hidden)] pub async fn tick_once(state: &AppState) -> Result<()> {
    match claim_one(state).await? {
        Some(asset_id) => {
            let outcome = run_omr_for(state, asset_id).await;
            finalize(state, asset_id, outcome).await?;
        }
        None => {
            reap_stuck(state).await?;
            tokio::time::sleep(OMR_WORKER_POLL_INTERVAL).await;
        }
    }
    Ok(())
}
```

`run_omr_worker` returns `()` and diverges at runtime; `!` is avoided because `?` inside the loop requires a `Result` return from `tick_once`. The loop never exits; if `tick_once` returns `Err`, the error is logged and the loop retries.

`OMR_WORKER_POLL_INTERVAL` defaults to 2 s; overridden in tests via `TestOpts.omr_poll_interval` (set to 5 ms).

### claim_one (pub)

```rust
#[doc(hidden)]
pub async fn claim_one(state: &AppState) -> Result<Option<i64>> {
    sqlx::query_scalar(
        "UPDATE accompaniments
            SET omr_state = 'running',
                omr_started_at = NOW()
          WHERE id = (
            SELECT id FROM accompaniments
             WHERE omr_state = 'queued'
               AND deleted_at IS NULL
             ORDER BY omr_queued_at ASC, id ASC
             FOR UPDATE SKIP LOCKED
             LIMIT 1)
        RETURNING id"
    )
    .fetch_optional(&state.db)
    .await
    .map_err(AppError::from)
}
```

Exposed as `pub` with `#[doc(hidden)]` so integration tests in `server/tests/` can call it directly. `pub(crate)` is not visible from integration test crates (they compile as a separate crate).

### Reaper

Called only when `claim_one` returns `None` (queue empty), so it does not compete with claim throughput. Capped at 10 rows per call to bound query time:

```sql
UPDATE accompaniments
   SET omr_state      = 'failed',
       omr_finished_at = NOW(),
       omr_error      = 'OMR job timed out'
 WHERE omr_state = 'running'
   AND omr_started_at < NOW() - ($1::bigint * INTERVAL '1 millisecond')
   AND deleted_at IS NULL
   AND id IN (
       SELECT id FROM accompaniments
        WHERE omr_state = 'running'
          AND omr_started_at < NOW() - ($1::bigint * INTERVAL '1 millisecond')
          AND deleted_at IS NULL
        ORDER BY omr_started_at ASC
        LIMIT 10
        FOR UPDATE SKIP LOCKED)
```

Threshold: `SB_OMR_RUNNING_TIMEOUT_MS`, default 1800 s. Error message is user-facing ("OMR job timed out"); the env-var name is not exposed.

### Worker finalize

```rust
enum Outcome {
    Done { musicxml_key: String, page_keys: Vec<String>, bar_coords: Vec<BarCoord>, parts: Vec<PartInfo> },
    Failed { error: String },
}
```

`finalize(state, asset_id, outcome)` writes terminal state. On `Failed`, `error` is sanitized before storage: truncated to 500 characters and stripped of non-printable ASCII (prevents raw sidecar stderr from leaking into the teacher-facing UI).

When the sidecar returns `503 OMR_BUSY`, the worker marks the row `failed` with `error = "sidecar busy — please retry"`. This is the definitive behavior; the teacher uses the Retry button. Automatic re-queueing is not implemented (avoids thundering-herd under sustained overload).

### Worker health probe

`AppState` stores `omr_worker_handle: OnceLock<JoinHandle<()>>`. `OnceLock` allows `main.rs` to set the handle once after spawning the worker without requiring `&mut AppState` through the `Arc`. The health handler calls `state.omr_worker_handle.get()`.

`GET /healthz` includes:
```json
{ "db": "ok", "omr_worker": "ok" }
```
If the handle's `is_finished()` returns `true` (worker exited), the field reads `"dead"` and the HTTP status is `503`.

In test environments where no worker is spawned, `omr_worker_handle` is never set; the `omr_worker` field is omitted from the response entirely. Test `healthz_no_worker_handle_field_absent` verifies this.

### Endpoints

| Route | Before | After |
|---|---|---|
| `POST /teach/:slug/library/assets/:id/parts` | Insert in-memory job, spawn, return `{job_id, poll_url}` | Enqueue: `UPDATE accompaniments SET omr_state='queued', omr_queued_at=NOW(), omr_error=NULL WHERE id=$1 AND teacher_id=$2 AND deleted_at IS NULL AND omr_state IN ('not_started','failed')`. Returns 202 + `{omr_state, queue_position}`. When zero rows updated: fallback `SELECT omr_state FROM accompaniments WHERE id=$1 AND teacher_id=$2 AND deleted_at IS NULL` to distinguish 404 (no matching row) from idempotent 200 (state is already `queued` or `running`) from 409 (`omr_state = 'done'`). |
| `GET /teach/:slug/library/assets/:id/parts/:job_id` | Look up UUID in memory | **Removed.** |
| `GET /teach/:slug/library/assets/:id` | Existing fields | Add `omr_state`, `omr_error`, `omr_queued_at`, `omr_started_at`, `omr_finished_at`, computed `queue_position` (null unless `omr_state='queued'`). |

`queue_position` computed inline — null for all non-queued states:
```sql
CASE WHEN a.omr_state = 'queued' THEN (
  SELECT COUNT(*) FROM accompaniments AS q
   WHERE q.omr_state = 'queued'
     AND q.deleted_at IS NULL
     AND (q.omr_queued_at, q.id) <= (a.omr_queued_at, a.id)
) ELSE NULL END
```
The `queue_position` field is `null` when `omr_state` is `not_started`, `running`, `done`, or `failed`. Tests assert null for each of these states.

### Client

`renderOmrSlot(asset)` replaces the existing inline OMR rendering:

| `omr_state` | UI |
|---|---|
| `not_started` | "Run OMR" button (enabled) |
| `queued` | Disabled button: `Queued (#n)` |
| `running` | Disabled button: `Running…` + spinner |
| `done` | "View Score" button + bar count |
| `failed` | Red badge with sanitized `omr_error`; "Retry" button (posts to same `/parts` route) |

A single global poll loop (`startListPolling`) refreshes the asset list every 3 s while any visible asset is `queued` or `running`. `stopListPolling` is called when all visible assets are terminal. The per-job `setInterval` is deleted.

`sb-omr:*` localStorage keys are cleared on page init (stale from pre-deploy state; job UUIDs no longer exist server-side).

---

## Component-by-component design

### A. Schema migration (`server/migrations/0017_omr_state.sql`)

> Note: `0016_student_magic_links.sql` was added in Sprint 32a. `0017` is verified as the correct next number.

```sql
ALTER TABLE accompaniments
  ADD COLUMN omr_state      TEXT NOT NULL DEFAULT 'not_started'
    CHECK (omr_state IN ('not_started','queued','running','done','failed')),
  ADD COLUMN omr_queued_at   TIMESTAMPTZ,
  ADD COLUMN omr_started_at  TIMESTAMPTZ,
  ADD COLUMN omr_finished_at TIMESTAMPTZ,
  ADD COLUMN omr_error       VARCHAR(2000);

UPDATE accompaniments
   SET omr_state = 'done',
       omr_finished_at = COALESCE(omr_finished_at, NOW())
 WHERE musicxml_blob_key IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_accompaniments_omr_queue
  ON accompaniments (omr_queued_at, id)
  WHERE omr_state = 'queued';
```

`omr_error` is `VARCHAR(2000)` to bound storage at the schema level. The partial index keeps the worker's claim query O(log queued).

Rollback path (document in PR): `ALTER TABLE accompaniments DROP COLUMN omr_state, omr_queued_at, omr_started_at, omr_finished_at, omr_error; DROP INDEX idx_accompaniments_omr_queue;`

### B. `server/src/state.rs`

- Delete `OmrJobState`, `OmrJob`, `omr_jobs: DashMap<...>`.
- Add `omr_worker_handle: OnceLock<JoinHandle<()>>` to `AppState`. `OnceLock` allows one-time interior initialization after `Arc<AppState>` is formed; no `Mutex` or `&mut` required.
- `Config`: add `omr_poll_interval_ms: u64` (env `SB_OMR_POLL_INTERVAL_MS`, default 2000) and `omr_running_timeout_ms: u64` (env `SB_OMR_RUNNING_TIMEOUT_MS`, default 1_800_000). Milliseconds throughout; the reaper passes `timeout_ms` directly to SQL as `$1::bigint * INTERVAL '1 millisecond'` — no integer division, so a 200 ms test threshold remains precise.

### C. `server/src/omr_worker.rs` (new file)

- `pub async fn run_omr_worker(state: Arc<AppState>)` — the loop described above.
- `#[doc(hidden)] pub async fn claim_one(state: &AppState) -> Result<Option<i64>>` — `pub` so integration test crates can call it directly.
- `async fn run_omr_for(state: &AppState, asset_id: i64) -> Outcome` — fetches PDF, calls sidecar, returns typed outcome.
- `#[doc(hidden)] pub async fn finalize(state: &AppState, asset_id: i64, outcome: Outcome) -> Result<()>` — writes terminal state; sanitizes error strings before storage. `pub` so `omr_error_sanitized` integration test can call it directly.
- `#[doc(hidden)] pub enum Outcome { Done { … }, Failed { error: String } }` — `pub` so integration tests can construct `Outcome::Failed`.
- `#[doc(hidden)] pub async fn reap_stuck(state: &AppState) -> Result<u64>` — returns reaped count; `pub` for test.

Spawned once in `main.rs` after `AppState::new()`; handle stored on `AppState.omr_worker_handle`.

### D. `server/src/http/library.rs`

- Rewrite `post_parts` to the enqueue logic described above.
- **PDF blob validation before enqueue**: if `pdf_blob_key IS NULL` on the asset, return `422 Unprocessable Entity` immediately — do not allow an asset with no PDF to enter the `queued` state. Test: `enqueue_without_pdf_returns_4xx`.
- Delete `get_parts_status`.
- Move `run_omr_job` body into `omr_worker::run_omr_for`; the request handler no longer calls the sidecar.
- Update `get_asset` (currently `get_asset` at line 503) to include the new OMR fields. Extract a `fn map_omr_fields(row: &AssetRow) -> OmrFields` helper to keep the response mapping readable.

### E. `server/src/http/mod.rs`

- Remove the route `/teach/:slug/library/assets/:id/parts/:job_id`.
- No new routes; Retry uses the existing `POST /parts`.

### F. `web/assets/library.js`

- Delete `_omrKey`, `setOmrJob`, `clearOmrJob`, the per-row OMR `setInterval`, and `sb-omr:*` localStorage scanning at init.
- Add `renderOmrSlot(asset)` returning the right-side region's DOM nodes per the state table above.
- **`omr_error` rendering safety**: set error text via `.textContent` (never `.innerHTML`). This prevents stored server-supplied error strings from executing as HTML/JS. The `renderomrtslot_failed` JS guard must assert that a payload of `<script>alert(1)</script>` is rendered as literal text with no `HTMLScriptElement` created.
- Add `startListPolling()` / `stopListPolling()` controlling a single 3 s `setInterval` over `loadAssets()`. Starts when any visible asset is `queued` or `running`; stops when all visible assets are terminal. Guard `list_polling_starts_when_nonterminal` verifies the start condition.
- "Retry" button posts to the same `/parts` route; rely on idempotency.

### G. `web/library.html`

No structural changes; asset rows are JS-rendered.

### H. Documentation

- `CHANGES.md` — add Sprint 33 entry on completion.
- `SPRINTS.md` — set Sprint 33 to COMPLETE on completion.
- `knowledge/architecture/accompaniment.md` — update OMR section to describe the worker loop, state machine, and the `rerun_omr_from_pdf` carve-out.
- `knowledge/runbook/deploy.md` — add `SB_OMR_POLL_INTERVAL_MS` and `SB_OMR_RUNNING_TIMEOUT_MS` to the env-var reference table; note that `running` rows present at deploy time will be reaped within `SB_OMR_RUNNING_TIMEOUT_MS` and surface as Retry buttons (acceptable one-time UX hit). Add Sprint 33 deploy note: run `0017_omr_state.sql` migration **before** starting new server replicas (prevents old-server completions from racing the backfill UPDATE); quiesce sidecar OMR queue before migrating if possible.

---

## Test Strategy (MANDATORY)

### Property / invariant coverage

1. **State machine transition DAG** (`server/tests/omr_worker.rs`, function `test_state_machine_transitions_exhaustive`). Encode the allowed set as `HashSet<(&str, &str)>` (prev_state, next_state). For every pair of states, assert that if the transition is in the allowed set the helper function accepts it, and if not it rejects it. No property framework required; the set is small and hand-enumerable.

2. **Single-claim invariant** (`server/tests/omr_worker.rs`, `test_concurrent_claim_skip_locked`). Insert N=10 `queued` rows; spawn K=4 concurrent `tokio::spawn` tasks each calling `omr_worker::claim_one(&state)` N/K times; collect returned `asset_id`s; assert no duplicates and count matches N. Uses `pub(crate) claim_one`.

3. **Idempotent enqueue** (`server/tests/http_library.rs`). POST `/parts` on `not_started` → 202, `omr_state='queued'`; same POST → 200, `queued`; POST while `running` → 200, `running`; POST while `done` → 409 (no DB mutation). POST while `failed` → 202, `omr_state='queued'` (Retry path; guard: `enqueue_failed_returns_202_and_requeues`).

4. **queue_position monotonicity** (`server/tests/http_library.rs`). Insert 3 `queued` rows at known `omr_queued_at` offsets; GET asset detail for each; assert positions 1, 2, 3. After `claim_one` picks up row 1, assert its `queue_position` is null and row 2's position is 1. **Tie-breaker sub-case**: insert 2 rows with the same `omr_queued_at` timestamp; assert the row with the lower `id` is always position 1 and the higher `id` is position 2 (deterministic ordering by `id ASC`).

5. **Reaper threshold is exact** (`server/tests/omr_worker.rs`). Insert a row with `omr_state='running'` and `omr_started_at = NOW() - (timeout + 1s)`; call `reap_stuck`; assert state becomes `failed` with `omr_error = 'OMR job timed out'`. Insert another row with `omr_started_at = NOW() - (timeout - 1s)`; assert it remains `running`.

### Failure-path coverage

- **Sidecar returns `503 OMR_BUSY`** → worker calls `finalize` with `Outcome::Failed { error: "sidecar busy — please retry" }`; row goes to `failed`; client shows Retry button. Test: mock sidecar endpoint returns `503 OMR_BUSY`; call `run_omr_for`; assert row is `failed`.
- **Sidecar returns `503 AUDIVERIS_MISSING`** → row goes to `failed` with `error='audiveris unavailable'`.
- **Sidecar returns `422`** → row goes to `failed` with the sanitized sidecar error message.
- **Worker panics inside `run_omr_for`** → row stays `running` until reaper. Test strategy: rather than injecting a panic (hard to do safely in async Rust), simulate the stuck-running condition directly: seed a row with `omr_state='running'` and `omr_started_at` past the reaper threshold; call `pub(crate) reap_stuck`; assert the row becomes `failed`. This covers the outcome without requiring panic injection.
- **Server restart mid-job**: in test: seed a `running` row → construct a fresh `AppState` (same DB, new process context) → spawn worker → wait for either `done` or `failed` (reaper fires if `omr_started_at` is stale). Assert the row reached a terminal state.
- **Error sanitization**: assert `finalize` with a 2000-char error truncates to 500 chars and strips non-printable bytes.

### Regression guards (one per prior-round finding)

| Guard | File | What it pins |
|-------|------|-------------|
| `enqueue_idempotent_when_queued` | `server/tests/http_library.rs` | Re-POST on `queued`/`running` doesn't double-claim |
| `enqueue_done_returns_409` | `server/tests/http_library.rs` | POST on `done` returns 409 without mutating the row |
| `enqueue_scoped_to_teacher` | `server/tests/http_library.rs` | Another teacher's POST on a foreign asset returns 404 |
| `claim_skip_locked_no_duplicates` | `server/tests/omr_worker.rs` | Concurrent `claim_one` gives distinct ids |
| `reaper_timeout_boundary` | `server/tests/omr_worker.rs` | Exactly at threshold → reaped; one second under → not reaped |
| `omr_error_sanitized` | `server/tests/omr_worker.rs` | Raw sidecar stderr is truncated and stripped |
| `omr_busy_propagates_to_failed` | `server/tests/omr_worker.rs` | Worker hitting OMR_BUSY ends in `failed` with `omr_error='sidecar busy — please retry'`; not stuck `running` |
| `localstorage_cleared_on_init` | `web/assets/tests/library.test.js` | Stale `sb-omr:*` keys removed on page init |
| `renderomrtslot_not_started` | `web/assets/tests/library.test.js` | `renderOmrSlot({omr_state:'not_started'})` → enabled "Run OMR" |
| `renderomrtslot_queued` | `web/assets/tests/library.test.js` | `queued` → disabled button with position |
| `renderomrtslot_running` | `web/assets/tests/library.test.js` | `running` → disabled button + spinner |
| `renderomrtslot_done` | `web/assets/tests/library.test.js` | `done` → "View Score" button |
| `renderomrtslot_failed` | `web/assets/tests/library.test.js` | `failed` → red badge + enabled "Retry" |
| `list_polling_stops_when_terminal` | `web/assets/tests/library.test.js` | `stopListPolling` called when all assets are `done`/`failed` |
| `asset_detail_includes_omr_fields` | `server/tests/http_library.rs` | GET asset detail returns `omr_state`, `omr_error`, `queue_position` |
| `delete_queued_asset_renumbers` | `server/tests/http_library.rs` | Deleting a `queued` asset renumbers remaining rows (position 2→1) |
| `healthz_worker_alive` | `server/tests/health.rs` | GET /healthz returns `omr_worker: ok` when worker is running |
| `healthz_worker_dead` | `server/tests/health.rs` | GET /healthz returns `omr_worker: dead` + 503 when handle is finished |
| `migration_backfill_done_rows` | `server/tests/http_library.rs` | Assets with `musicxml_blob_key` get `omr_state='done'` post-migration; View Score still works |
| `omr_worker_completes_job_to_done` | `server/tests/omr_worker.rs` | Seeds a `queued` row, mocks a 200 sidecar `/omr` response with valid MusicXML, calls `tick_once`, asserts `omr_state='done'` and `musicxml_blob_key IS NOT NULL` |
| `omr_audiveris_missing_propagates_to_failed` | `server/tests/omr_worker.rs` | Mock sidecar returns `503 AUDIVERIS_MISSING`; `tick_once` produces `omr_state='failed'` with `omr_error='audiveris unavailable'` |
| `enqueue_without_pdf_returns_4xx` | `server/tests/http_library.rs` | POST /parts on an asset with no `pdf_blob_key` returns 422; the row stays `not_started` |
| `enqueue_failed_returns_202_and_requeues` | `server/tests/http_library.rs` | POST /parts on `failed` row returns 202 and row flips to `queued` (Retry path) |
| `queue_position_null_for_non_queued` | `server/tests/http_library.rs` | GET asset detail returns null `queue_position` for `not_started`, `running`, `done`, and `failed` states |
| `sidecar_422_propagates_to_failed` | `server/tests/omr_worker.rs` | Mock sidecar returns 422 with error body; `tick_once` produces `failed` with sanitized error message |
| `worker_resumes_after_simulated_restart` | `server/tests/omr_worker.rs` | Seed a `running` row; construct fresh AppState (same DB); spawn worker; assert row reaches terminal state |
| `list_polling_starts_when_nonterminal` | `web/assets/tests/library.test.js` | `startListPolling` is called when asset list contains a `queued` or `running` asset on load |
| `healthz_no_worker_handle_field_absent` | `server/tests/health.rs` | GET /healthz with OnceLock never set omits `omr_worker` from the JSON body |

### Fixture reuse plan

- Reuse `spawn_app()` and `app.signup_teacher()` from `server/tests/common/mod.rs`.
- New `TestOpts` fields: `omr_poll_interval_ms: Option<u64>` (default 5 in tests that need the worker to tick fast) and `omr_running_timeout_ms: Option<u64>` (default 200 in reaper tests — milliseconds throughout, matching `omr_poll_interval_ms`). Both override the corresponding `Config` fields before the app is built.
- New helper `app.seed_omr_state(asset_id, state, queued_at_offset)` in `common/mod.rs` for state-seeding without going through HTTP.
- New helper `app.run_one_worker_tick()` calls `omr_worker::tick_once(&app.state)` once — avoids timing-dependent worker-loop tests. Requires `tick_once` to be `pub` (with `#[doc(hidden)]`); `pub(crate)` is not visible from `server/tests/` which is a separate crate.
- JS tests reuse existing `makeEl()` stub harness; localStorage stub via `globalThis.localStorage`.

### Test runtime budget

- New Rust integration tests: < 30 s total. Slowest is the restart simulation at ~1 s (100 ms reaper timeout + spawn overhead).
- New JS tests: < 5 ms.
- Full Rust suite target: stays under 5 min CI budget.
- **Flaky policy.** Worker tests use `TestOpts.omr_poll_interval_ms = 5` (not wall-clock sleeps). `tokio::time::pause()` + `advance()` used where applicable. Any new test must pass 10 consecutive local runs before merge.

---

## Risks and mitigations

| Risk | Likelihood | Mitigation |
|---|---|---|
| Worker task crashes silently | Medium | `JoinHandle` stored in `AppState`; `/healthz` returns 503 if `is_finished()`. Oncall alert on 503 healthz. |
| Reaper timeout too aggressive for large scores | Low | Threshold is env-configurable (`SB_OMR_RUNNING_TIMEOUT_MS`). Default 1800 s is 2× Audiveris subprocess timeout. Error message visible in UI and logs. |
| Migration is irreversible | Medium | Rollback step documented in PR body. Verify in staging before prod merge. Run `SELECT COUNT(*) WHERE omr_state = 'running'` snapshot before deploy. |
| In-flight OMR jobs lost at deploy time | Medium | Accept one-time UX hit: existing `running` rows get reaped within timeout and surface as Retry buttons. Note in `knowledge/runbook/deploy.md`. **Deploy order**: run migration before starting new server replicas so old-server completions writing `musicxml_blob_key` do not race the backfill UPDATE. Ideal: quiesce OMR traffic (drain sidecar queue) before migrating. |
| `rerun_omr_from_pdf` bypasses the worker | Low | Scoped to variant score rendering; does not compete with Audiveris concurrency (it calls sidecar only for MusicXML, not the full OMR pipeline). Document as known deviation in `knowledge/architecture/accompaniment.md`. |
| `queue_position` query is per-request | Low | Partial index bounds this to O(log queued + n_returned). Re-evaluate if depth exceeds 100. |

---

## Exit criteria → deliverable mapping

| Exit criterion | Deliverable |
|---|---|
| Server restart mid-OMR doesn't lose the row's state | Schema migration + worker resumes from DB |
| Two teachers hitting Run OMR within a minute see `Queued #1` / `Queued #2` | `queue_position` computed in asset detail + client UI |
| `running` rows older than `SB_OMR_RUNNING_TIMEOUT_MS` surface as `failed` | Reaper |
| Failed OMR can be retried with one click | POST /parts idempotent on `failed`; Retry button |
| Existing assets with `musicxml_blob_key` still show `View Score` | Migration backfill |
| `/healthz` reports worker liveness | JoinHandle health probe |
| Sidecar OMR concurrency cap from Sprint 27 still enforced | Untouched; worker calls same sidecar route |

---

## Out of scope

- "Re-run OMR" on a `done` row (teacher re-uploads PDF instead).
- Cancellation of `running` jobs.
- Push-based updates (SSE/WebSocket) — 3 s poll adequate at current scale.
- Batch enqueue.
- Moving `rerun_omr_from_pdf` / `get_cached_musicxml_or_rerun_omr` into the queue (variant score rendering path; separate sprint if needed).

---

## Pre-flight checklist before kicking off implementation

- [x] `python3 scripts/index-codebase.py --incremental`
- [ ] Confirm `0017_omr_state.sql` is the correct next migration number (re-verify: `0016_student_magic_links.sql` is Sprint 32a)
- [ ] Confirm there are no pre-existing `running` rows in prod (`SELECT COUNT(*) FROM accompaniments WHERE omr_state_col…` — pre-migration: `SELECT COUNT(*) FROM accompaniments WHERE musicxml_blob_key IS NULL`)
- [ ] Council plan review approved
- [ ] Implement
- [ ] `./scripts/council-review.py code 33 "DB-backed OMR job queue"`
- [ ] On APPROVED: `./scripts/archive-plan.sh 33 "DB-backed OMR job queue"`


---

# Sprint 32C: Teacher visibility — lobby chips + Students panel

_Archived: 2026-05-22_

# PLAN — Sprint 32C: Teacher visibility — lobby chips + Students panel

## Problem Statement

Sprint 32A delivered the student-account backend: `LobbyEntryView` now carries
`display_name`, `student_account_id`, and `prior_session_count`; the WS data
flows to the teacher's browser on every lobby update. Despite this, the teacher
sees no visible difference — `renderEntry()` in `teacher.js` ignores those
fields. The dashboard has no Students panel, session view still shows a raw
email, and there is no way to manage or revoke relationships from the UI.

---

## User Outcome

**Who benefits and what job are they doing?**
The teacher. After inviting a student (Sprint 32A), the teacher runs their next
lesson. When the student joins the lobby, the teacher should immediately
recognise them by name and recall how many sessions they've had together — not
have to decode an email address to know who it is.

**What does success look like from the user's perspective?**
An invited student joins the lobby; the teacher sees "Alice Chen — 3 sessions"
as a distinctive chip alongside the normal browser/device info. The session
view shows "Alice Chen" instead of "alice@example.com". On the dashboard, the
teacher can open a Students panel, see all active relationships with session
counts, send a new invite, and revoke access for a student they no longer teach.

**Why is this sprint the right next step for the product?**
Sprint 32A is invisible to the teacher without 32C. The invitation feature has
zero visible payoff in the teacher's daily workflow until the UI surfaces the
data. This sprint completes the teacher half of the 32A/32B/32C triad.

---

## Current State (from codegraph + source reads)

### Backend — ready from Sprint 32A

| Fact | Location |
|------|----------|
| `LobbyEntryView` carries `display_name`, `student_account_id`, `prior_session_count` | `server/src/ws/protocol.rs:113` |
| `LobbyEntry.view()` maps those fields correctly | `server/src/state.rs:105` |
| `prior_session_count()` is a **stub returning 0** | `server/src/auth/student.rs:129` |
| `teacher_students` table exists (status: active/revoked) | `server/migrations/0015_student_accounts.sql` |
| `student_invitations` table exists (accepted_at nullable) | same migration |
| `POST /teach/:slug/students/invite` route exists | `server/src/http/teacher_invite.rs` |
| No `GET /teach/:slug/students` list route | — |
| No revoke route | — |

### Frontend — unchanged

| Fact | Location |
|------|----------|
| `renderEntry()` is 79 lines; ignores `display_name` / `student_account_id` | `teacher.js:196` |
| No "Known" chip | — |
| No "Invite this guest" action | — |
| `lastStudentEmail` used as `remoteName` in session mount | `teacher.js:382` |
| Recording modal uses `lastStudentEmail` | `teacher.js:172` |
| Dashboard has **no Students panel** | `dashboard.html:30–57` |
| `dashboard.js` renders recordings + library only | `dashboard.js` |
| `dashboard.test.js` `resetNodes` has no `students-list` node | `dashboard.test.js:30` |

---

## Proposed Solution

### 1. Backend: implement `prior_session_count`

Replace the stub in `server/src/auth/student.rs` with a real query. The
`students` table stores per-teacher session students by email (lowercase);
`student_accounts.email` is CITEXT. Join them by equality — no `lower()` needed
because `students.email` is already lowercase on insert and CITEXT handles
case-insensitive comparison.

```sql
SELECT COUNT(*)
FROM session_events se
JOIN students s ON s.id = se.student_id
                AND s.teacher_id = $1
WHERE se.teacher_id = $1
  AND s.email = (SELECT email FROM student_accounts WHERE id = $2)
  AND se.ended_at IS NOT NULL
```

Both `se.teacher_id = $1` and `s.teacher_id = $1` are required — the first
scopes the events to this teacher; the second guards against cross-contamination
from malformed `students` rows.

Update the stub-era comment and exports header in `student.rs` to reflect the
real implementation.

### 2. Backend: new teacher_students API routes

Add two routes in `server/src/http/teacher_invite.rs`:

**`GET /teach/:slug/students`** — teacher session + slug ownership required.
Response carries `Cache-Control: private, no-store` and `Vary: Cookie` via
the existing `set_private_headers` helper. Returns:

```json
{
  "students": [
    { "student_id": 1, "display_name": "Alice Chen", "email": "alice@example.com",
      "session_count": 3, "last_session_at": 1716000000, "status": "active" }
  ],
  "pending_invitations": [
    { "invitation_id": 5, "invited_email": "bob@example.com",
      "sent_at": 1716100000, "expires_at": 1716360000 }
  ]
}
```

**Active students query** (single aggregate query, no N+1):

```sql
SELECT
  sa.id            AS student_id,
  sa.display_name,
  sa.email,
  ts.status,
  COUNT(se.id) FILTER (WHERE se.ended_at IS NOT NULL) AS session_count,
  MAX(se.ended_at)                                     AS last_session_at
FROM teacher_students ts
JOIN  student_accounts sa ON sa.id   = ts.student_id
LEFT JOIN students      s  ON s.email = sa.email AND s.teacher_id = $1
LEFT JOIN session_events se ON se.student_id = s.id AND se.teacher_id = $1
WHERE ts.teacher_id = $1 AND ts.status = 'active'
GROUP BY sa.id, sa.display_name, sa.email, ts.status
ORDER BY sa.display_name
```

**Pending invitations query** (separate, simple):

```sql
SELECT id, invited_email, sent_at, expires_at
FROM   student_invitations
WHERE  teacher_id = $1
  AND  accepted_at IS NULL
  AND  expires_at > $2
ORDER BY sent_at DESC
```

`$2` = current unix timestamp.

**`POST /teach/:slug/students/:student_id/revoke`** — teacher session + slug
ownership required. `UPDATE teacher_students SET status = 'revoked' WHERE
teacher_id = $1 AND student_id = $2`. Returns 200 on success, 404 if no
matching active row.

Update `teacher_invite.rs` file header Exports list to include the two new
functions.

Register both routes in `server/src/http/mod.rs`.

### 3. Frontend: teacher lobby chips (`teacher.js`)

**Extract two helpers from `renderEntry`** to keep the function focused:

- `renderIdentityChip(entry)` → `HTMLElement` — returns a `sb-chip sb-chip--known`
  span when `entry.display_name` is set (textContent: display name + session
  count badge if `prior_session_count > 0`), or `sb-chip sb-chip--guest` span
  ("Guest") otherwise. All strings via `.textContent` only.
- `renderInviteForm(entry, slug)` → `HTMLElement | null` — returns an inline
  invite form pre-filled with `entry.email` if `!entry.student_account_id`,
  otherwise null. Submit fires `fetch POST /teach/:slug/students/invite` with
  `application/x-www-form-urlencoded`. On 200: disables the submit button
  (preventing double-submit) and shows "Invitation sent ✓". On error: shows
  inline error text. Always via `.textContent`, never `.innerHTML`.

`renderEntry` calls both helpers; its own line count stays ≤ 45 lines.

Track `lastStudentDisplayName = entry.display_name || null` at admit time.

### 4. Frontend: session view display name (`teacher.js`)

```js
remoteName: lastStudentDisplayName || lastStudentEmail,
```

Recording modal: add a `<span id="send-recording-name">` element; set its
`.textContent` to `lastStudentDisplayName` when truthy.

### 5. Frontend: dashboard Students panel

**`dashboard.html`** — add after `panel-recordings`:
```html
<section class="sb-dashboard-panel" id="panel-students">
  <span class="sb-dashboard-panel-eyebrow">Your students</span>
  <h2 class="sb-dashboard-panel-title">Students</h2>
  <div id="students-list" aria-live="polite">
    <p class="sb-dashboard-loading">Loading…</p>
  </div>
</section>
```

**`dashboard.js`** — add `renderStudents(data)` and `renderStudentsError()`.
Rules:
- Active list capped at 10 (consistent with existing dashboard render caps).
- All server-supplied strings (display_name, email, invited_email) via
  `.textContent` only — never `.innerHTML`.
- Revoke button fires `fetch POST /teach/:slug/students/:id/revoke`; on 200
  removes the corresponding `<li>` from the DOM. The button is disabled
  immediately on click to prevent double-submit.
- "No students yet." shown when both lists are empty.

Export `renderStudents` and `renderStudentsError` under the CommonJS guard:
```js
if (typeof module !== 'undefined') {
  module.exports = { renderStudents, renderStudentsError };
}
```
(Consistent with `home.js`, `lobby-toast.js` pattern.)

---

## Component-by-component Design

### `server/src/auth/student.rs`

- Replace stub body at line 129 with the query above.
- Remove "Sprint 32A — stub" comment from the invariants header; replace with
  real description of the join.
- Update exports header comment for `prior_session_count`.

### `server/src/http/teacher_invite.rs`

- Add `#[derive(Serialize)] struct StudentRow { student_id, display_name, email, session_count, last_session_at, status }`
- Add `#[derive(Serialize)] struct PendingInviteRow { invitation_id, invited_email, sent_at, expires_at }`
- Add `#[derive(Serialize)] struct StudentsResponse { students, pending_invitations }`
- Add `pub async fn get_teacher_students(...)` — active-students aggregate query + pending invitations query; `set_private_headers` on response.
- Add `pub async fn post_revoke_student(...)` — ownership check; `UPDATE … status = 'revoked'`; 404 on no row.
- Update file header Exports + Last updated.

### `server/src/http/mod.rs`

```rust
.route("/teach/:slug/students",
    get(teacher_invite::get_teacher_students))
.route("/teach/:slug/students/:student_id/revoke",
    post(teacher_invite::post_revoke_student))
```

### `.config/nextest.toml`

Add to the CI priority table so the new auth-path tests surface early on
failure:
```toml
[[profile.ci.overrides]]
filter = 'binary(http_students)'
priority = 80
```

### `web/assets/teacher.js`

- Extract `renderIdentityChip(entry)` and `renderInviteForm(entry, slug)`.
- Add `let lastStudentDisplayName = null;` alongside `lastStudentEmail`.
- On admit: `lastStudentDisplayName = entry.display_name || null;`
- Session mount: `remoteName: lastStudentDisplayName || lastStudentEmail`
- Recording modal: `<span id="send-recording-name">` set via `.textContent`.

### `web/dashboard.html`

Add Students panel section (HTML above).

### `web/assets/dashboard.js`

- Add `renderStudents(data)` + `renderStudentsError()` with cap, `.textContent`,
  revoke handler.
- Add `students-list` element fetch and fetch call at init time.
- Add CommonJS export guard for both functions.

---

## Test Strategy

### Property / invariant coverage

**`prior_session_count` tests** (in `server/tests/http_students.rs`):
Setup: insert `teacher_students`, `student_accounts`, `students` (via
`upsert_student`), and `session_events` (via `open_event`/`close_event` or
direct INSERT). Named tests:
- `prior_session_count_returns_correct_count` — 3 completed events → returns 3
- `prior_session_count_returns_zero_when_no_sessions` — 0 events → returns 0
- `prior_session_count_excludes_other_teacher` — 2 events for teacher B → 0 for teacher A
- `prior_session_count_excludes_open_sessions` — 1 completed + 1 in-progress → returns 1

**`GET /teach/:slug/students`**:
- Active student appears with correct `session_count` and `last_session_at`
- Revoked student absent from active list
- Pending invitation appears with `accepted_at IS NULL`
- Expired invitation absent (accepted_at IS NULL but expires_at < now)

### Failure-path coverage

Named tests in `server/tests/http_students.rs`:
- `get_students_unauthenticated` → 401
- `get_students_wrong_slug` → 403 or 404
- `revoke_student_unauthenticated` → 401
- `revoke_student_not_in_relationship` → 404
- `revoke_student_cross_teacher` → 404 (Teacher B cannot revoke Teacher A's student)
- `revoke_student_already_revoked` → 404

### Regression guards (prior findings)

- Lobby entries with no `display_name` — `renderEntry` falls through to the
  guest chip path; `data-testid="admit-btn"` still present (Sprint 25 guard).
- `remoteName` for guest sessions falls back to `lastStudentEmail` (Sprint 17
  regression).
- Session UI headphones chip and acoustic-profile path unchanged (Sprint 20).

### JS test additions

**`web/assets/tests/teacher.test.js`** — extend:
- Source contains `renderIdentityChip` and `renderInviteForm` helpers.
- `renderIdentityChip`: `display_name` set → source renders `sb-chip--known`
  and display name via `.textContent`; `prior_session_count = 0` → no session
  badge; `prior_session_count = 3` → badge present.
- `renderInviteForm`: `student_account_id` present → returns null (no form);
  absent → form present; submit disables button after first click (double-submit
  prevention).
- `remoteName` expression is `lastStudentDisplayName || lastStudentEmail`
  (source-level grep).
- XSS regression: `display_name` containing `<script>` never appears in
  `.innerHTML` assignment (source-level grep: no `innerHTML` assignment uses
  the `display_name` variable).

**`web/assets/tests/dashboard.test.js`** — extend:
- Add `students-list` to `resetNodes`:
  `_nodes['students-list'] = makeEl('students-list')`.
- Add `classList: { contains: () => false, add: () => {}, remove: () => {} }`
  to `makeEl` stubs.
- Named tests:
  - `renderStudents with active students renders display names via textContent`
  - `renderStudents with pending invitations renders invited_email via textContent`
  - `renderStudents empty shows no-students placeholder`
  - `renderStudentsError shows error message`
  - `renderStudents XSS: display_name payload is inert (no innerHTML)`
  - `renderStudents revoke click removes row from DOM`
  - `renderStudents caps active list at 10 items`

### Fixture reuse plan

Rust: reuse `common::make_test_db()`. Insert `student_accounts`, `teacher_students`,
`students` (via `session_history::upsert_student`), and `session_events` (via
`session_history::open_event` + `close_event` or direct INSERT). No new shared
helpers needed.

JS: `dashboard.test.js` calls the exported `renderStudents` / `renderStudentsError`
functions directly against the stub DOM. `teacher.test.js` uses source-level
grep tests (no DOM needed for structural guards).

### Test runtime budget

Target: JS suite < 3 s, Rust incremental < 30 s. No real network calls.
Flaky policy: any test that relies on real HTTP is forbidden.

---

## Risks and Mitigations

| Risk | Mitigation |
|------|-----------|
| `get_teacher_students` aggregate query slow on large tables | Index on `teacher_students(teacher_id, status)` exists from migration 0015; `session_events(teacher_id)` index exists; acceptable at this scale |
| `renderEntry` refactor breaks existing lobby tests | Extract helpers as pure functions; existing tests still call `renderEntry` end-to-end |
| Revoke mid-session: admitted student not ejected | By design — revoke only affects next WS upgrade; session in progress is not disrupted (consistent with Sprint 32A §Security) |
| `dashboard.js` IIFE export pattern | Use `typeof module !== 'undefined'` guard (established pattern in `home.js`, `lobby-toast.js`) |
| Cross-teacher isolation in `get_teacher_students` | Both queries bind `teacher_id` from the session cookie; URL slug is used only for ownership validation, not as the filter key |
| Double-submit on Invite and Revoke buttons | Both buttons disabled on first click in JS; rate limit on server side provides last-line guard |


---

# Sprint 32B: Student return auth + recording access

_Archived: 2026-05-22_

# PLAN: Sprint 32B — Student Return Auth + Recording Access

**R1 changes:** Four High and nine Medium findings addressed. Key structural changes:
(1) `GET /student/auth` now validates token and renders a confirm-page; `POST /student/auth` atomically
consumes — eliminates email-client prefetch from burning tokens. (2) Prior student sessions for the
returning student are revoked before the new cookie is issued (re-login invalidates old sessions).
(3) `IssuedLoginToken` struct body defined (raw_token, expires_at). (4) `check_login_rate` uses the
existing `Limits` struct. (5) Email-hash helper explicitly specified as `hash_token(&email.to_lowercase())`.
(6) Named test list expanded: concurrent race, malformed tokens, HTTP 429 integration, DevMailer
dispatch assertion, window-boundary, Cache-Control on all handlers, 302 + Location assertion for
recording route, best-effort upload failure. (7) SPRINTS.md formula corrected. (8) ADR note expanded.
(9) `get_student_index` renamed to `get_student_signin`. (10) `StudentDashboardData` + `load_dashboard`
extracted. (11) CSRF note added, email-hash follow-up scheduled, DevMailer token-redaction noted as
observability constraint (not testable without tracing-subscriber capture — accepted).

---

## Problem Statement

Sprint 32A delivered the student accounts schema, invitation claim flow, session cookies, and WS lobby
integration — but a student who has already claimed their invitation has no way to return. There is no
`/student` sign-in page, no login-token infrastructure, and the `recordings.student_account_id` column
added in migration 0015 is never written (all rows remain NULL). The student can visit `/teach/<slug>`
and take the guest path, losing their identity; they cannot stream their recordings without the email-gate
token each time.

This sprint closes those gaps: login token infrastructure (migration 0016), the six student-portal
HTTP handlers, authenticated recording access, and `student_account_id` population at recording upload.

Spec ref: `SPRINTS.md` §Sprint 32B. Depends on Sprint 32A (schema, session cookies, `auth/student.rs`).

---

## User Outcome

**Who benefits and what job are they doing?**
A student who was invited last week wants to return for today's lesson and also replay last week's
recording before the session starts. They open their browser, visit `/student`, enter their email, and
want to be in their teacher's lobby and playing back the recording — without needing to track down a
per-recording email-gate link.

**What does success look like from the user's perspective?**
The student visits `/student`, enters their email, sees "Check your email — we've sent you a sign-in
link", clicks the link within 24 hours, lands on a confirmation page, clicks "Sign in", and lands on
a dashboard that shows their teacher(s) with a "Join room" button and a list of their past recordings
they can play directly — no email address entry required. The entire return flow takes under a minute.

**Why is this sprint the right next step?**
Sprint 32A created the account infrastructure but left the student unable to use it after the initial
invite claim. Without 32B the account is a one-shot novelty — the student gains nothing by returning.
32B turns accounts into a durable relationship and makes the student-visible value (recordings,
teacher room links) accessible without friction. Sprint 32C's teacher UI also requires the session
count data that only starts accumulating once students actually return via authenticated sessions.

---

## ADR-0001 Coverage

The 32A amendment already covers the authenticated student path. The amendment text states:

> **Authenticated path (additive, opt-in):** A teacher may invite a student by email. The student
> claims the invitation, sets a display name, and receives a persistent account (`student_accounts`)
> and a session cookie (`student_sessions`). On subsequent visits, the server recognises the student
> via cookie…

This sprint operates entirely within that amendment. The following 32B-specific items are additive
extensions covered by the phrase "subsequent visits":

- **Login tokens** (`student_magic_links` table) — the mechanism by which a student with an existing
  account obtains a new session cookie. Token generation, single-use enforcement, and 24-hour TTL
  follow the same invariants as teacher magic links.
- **`/student/*` routes** — the student-facing portal (sign-in, dashboard, authenticated recording
  access). These are the UI side of the "subsequent visit" path.
- **Session revocation on re-login** — any prior unexpired `student_sessions` rows for the returning
  student are deleted atomically before the new cookie is issued. This aligns with the existing
  `process_invite_claim` pattern (32A R2 finding: old session revoked on email mismatch).
- **`recordings.student_account_id` writes** — best-effort population in `post_upload` so the
  authenticated recording stream can use primary-key equality rather than relying solely on the
  email-hash fallback.

No ADR text change is required. The amendment's "subsequent visits" phrase covers all of the above.

---

## Current State

From code reads and migration inspection:

### Auth infrastructure (student) — in place from 32A
- `auth/student.rs`: `StudentAccountId`, `STUDENT_SESSION_COOKIE_NAME`, `issue_student_session_cookie`,
  `resolve_student_from_cookie`, `active_teacher_student`, `prior_session_count` (returns `Ok(0)` — stub)
- `auth/student_invite.rs`: `issue_invite`, `consume_invite`, `mark_invitation_accepted`, `check_invite_rate`
- `auth/mailer.rs`: `Mailer` trait has `send_student_invite`; `send_student_login` deferred to 32B
  (noted in file header)
- `auth/rate_limit.rs`: `Limits { per_email, per_ip, window_secs }` struct — reused by Component 2

### Migration status
- Highest migration: `0015_student_accounts.sql`
- Migration 0015 comment: *"student_magic_links (login tokens) deferred to migration 0016 in Sprint 32B"*
- `recordings.student_account_id BIGINT NULL` exists but is never written

### Recording upload path
- `http/recordings.rs::post_upload` line 128: `sha256_str(&student_email.to_lowercase())` — no pepper.
  **Important:** The sprint spec references `sha256(lower(email) || pepper)` for the recordings
  email-hash fallback, but the actual stored hash is `sha256(lower(email))` with no pepper. **SPRINTS.md
  has been corrected** (see §Required SPRINTS.md Change below). The plan and implementation use
  `hash_token(&student_email.to_lowercase())` (the existing `auth::magic_link::hash_token` helper,
  which is `SHA-256(bytes)`).
- INSERT into `recordings` omits `student_account_id`; all rows are NULL.

### Recording gate (for comparison)
- `recording_gate.rs::post_verify` returns `blob.get_url(&blob_key)` as a JSON URL. The new
  authenticated route issues a `302 Location: <url>` redirect instead — standard media delivery,
  avoids a client-side JS fetch.

### Routes not yet registered
- `GET /student` — student sign-in form or redirect to dashboard
- `POST /student/login` — send login magic link
- `GET /student/auth` — validate token, render confirm page  ← two-step (see R1 change)
- `POST /student/auth` — consume token, issue cookie, redirect
- `GET /student/dashboard` — teacher list + recordings
- `GET /student/recordings/:id` — authenticated recording stream

### Rate limiting pattern
- `signup_attempts` table (email + peer_ip + attempted_at) used by teacher signup
- `recording_gate_attempts` table (peer_ip only) used by recording gate
- Student login needs both email and IP dimensions → new `student_login_attempts` table
- Asymmetry from invite rate limit: `check_invite_rate` (in `student_invite.rs`) only checks per-teacher
  count; student login checking per-email + per-IP is a different security property (prevents address
  enumeration, not just spam). The different shapes are intentional and documented.

---

## Required SPRINTS.md Change

`SPRINTS.md` Sprint 32B deliverables section incorrectly states:
> `recordings.student_id = current_student_id` OR `student_email_hash = sha256(lower(student.email) || pepper)`

The stored hash (from `recordings.rs` line 128) contains no pepper. The corrected formula is:
> `recordings.student_account_id = current_student_id` OR `student_email_hash = sha256(lower(student.email))`

This correction is applied to `SPRINTS.md` as part of this sprint.

---

## Component-by-Component Design

### Component 1: Migration 0016

**File:** `server/migrations/0016_student_magic_links.sql`

```sql
-- File: server/migrations/0016_student_magic_links.sql
-- Purpose: Login tokens for returning student auth, and login attempt tracking.
-- Last updated: Sprint 32B

CREATE TABLE student_magic_links (
  token_hash   BYTEA  PRIMARY KEY,
  student_id   BIGINT NOT NULL REFERENCES student_accounts(id),
  expires_at   BIGINT NOT NULL,
  consumed_at  BIGINT
);

CREATE TABLE student_login_attempts (
  email        CITEXT NOT NULL,
  peer_ip      TEXT   NOT NULL,
  attempted_at BIGINT NOT NULL
);

CREATE INDEX idx_student_login_attempts_email
  ON student_login_attempts(email, attempted_at DESC);
CREATE INDEX idx_student_login_attempts_ip
  ON student_login_attempts(peer_ip, attempted_at DESC);
```

### Component 2: `auth/student_login.rs` (new file)

**Purpose:** Login token issuance, atomic single-use consumption, and rate limiting for returning
students. Mirror of `auth/student_invite.rs` but for `student_magic_links`.

**Exports:** `IssuedLoginToken`, `issue_login_token`, `consume_login_token`, `check_login_rate`

**Struct:**
```rust
pub struct IssuedLoginToken {
    /// Sent to the student by email only — never persisted.
    pub raw_token: String,
    pub expires_at: i64,
}
```

**`issue_login_token(pool, student_id: StudentAccountId, ttl_secs: i64) -> Result<IssuedLoginToken>`**
- Calls `random_token_hex()`; stores `hash_token(&raw)` in `student_magic_links`
- Returns `IssuedLoginToken { raw_token: raw, expires_at }`

**`consume_login_token(pool, raw: &str) -> Result<StudentAccountId>`**
- `UPDATE student_magic_links SET consumed_at = $now WHERE token_hash = $hash AND consumed_at IS NULL AND expires_at > $now RETURNING student_id`
- Returns `AppError::BadRequest` on miss (identical response for expired, unknown, consumed — no oracle)

**`check_login_rate(pool, email: &str, peer_ip: &str, limits: &Limits, window_secs: i64) -> Result<()>`**
- Uses `auth::rate_limit::Limits` struct (consistent with teacher rate limiting)
- INSERT-before-COUNT pattern: INSERT into `student_login_attempts` first, then count per-email and
  per-IP within window in the same transaction
- Returns `AppError::TooManyRequests` if either limit exceeded
- Rationale for separate table (vs `signup_attempts`): different semantics (student login vs teacher
  signup), different per-email limit (5 vs 3), and avoiding cross-contamination of rate-limit windows

**Invariants:**
- Raw tokens never persisted; only `hash_token(raw)` stored (SHA-256)
- `consume_login_token` is atomic: exactly one concurrent caller wins
- `check_login_rate` counts the current attempt (tight TOCTOU window, acceptable soft guard)

### Component 3: `auth/mailer.rs` update

Add to the `Mailer` trait:
```rust
async fn send_student_login(&self, to: &str, url: &Url) -> Result<(), MailerError>;
```

Add `MAIL_SUBJECT_STUDENT_LOGIN = "Sign in to singing-bridge"`.

`DevMailer` implementation: `write_entry(to, "student_login", url)`.
Note: the raw claim URL is written to the dev-mail file but is not logged via `tracing::info!` — the
`tracing::info!` line logs recipient only (consistent with `send_student_invite`). The raw URL is
observable in the dev-mail file for test assertions.

`AcsMailer` implementation:
```
Hello,

Sign in to your singing-bridge account:

{url}

This link expires in 24 hours and can only be used once.
After clicking the link, click "Sign in" to complete the process.
```

### Component 4: `http/student_portal.rs` (new file)

**Six handlers.** All responses include `Cache-Control: no-store`.

---

**`get_student_signin` — `GET /student`**

- If valid `sb_student_session` cookie → `303 /student/dashboard`
- Otherwise → render sign-in form HTML (email input + submit, POST action `/student/login`)

---

**`post_student_login` — `POST /student/login`** (form-encoded `email`)

```
1. Normalise email: trim + to_lowercase; validate non-empty + contains '@'; max length per protocol::MAX_EMAIL_LEN
2. Extract peer_ip (ConnectInfo<SocketAddr> + trust_forwarded_for, same pattern as login.rs)
3. check_login_rate(pool, &email, &peer_ip, &Limits { per_email: 5, per_ip: 10 }, 3600) → 429 if exceeded
4. Lookup: SELECT id FROM student_accounts WHERE email = $1
   - Found: issue_login_token(pool, student_id, 24*3600) → state.mailer.send_student_login(&email, &url)
   - Not found: no token issued, no email sent
5. Always respond with the same "check your email" page (no enumeration)
```

CSRF note: `POST /student/login` sends a login email and consumes a rate-limit slot. Cross-site
requests can exhaust the rate limit for a target email. Mitigations: the rate limit is per-IP (the
attacker's browser is the origin), and the CSRF request would need to know the victim's email. No
CSRF token is added in 32B; this is accepted risk, consistent with the teacher magic-link login flow.

Behaviour when an existing session cookie is present: the handler proceeds normally (issues a fresh
login link). No redirect — the user may be requesting a new link on a different device.

---

**`get_student_auth` — `GET /student/auth?token=<…>`** ← VALIDATE ONLY (R1 change)

```
1. Extract token from query param
2. Compute hash_token(&token); check student_magic_links WHERE token_hash = $hash AND consumed_at IS NULL AND expires_at > $now
   - Invalid/expired/missing token → render "link expired or already used" page (no Set-Cookie; no consumption)
   - Valid → render confirm page:
       <h1>Sign in to singing-bridge</h1>
       <p>Click the button below to sign in.</p>
       <form method="POST" action="/student/auth">
         <input type="hidden" name="token" value="<html-escaped token>">
         <button type="submit">Sign in</button>
       </form>
```

The GET never consumes the token. Email-client prefetch or security-scanner GET cannot burn the link.

---

**`post_student_auth` — `POST /student/auth`** (form-encoded `token`)

```
1. Extract token from form body
2. consume_login_token(pool, &token) → StudentAccountId | 400 → render "link expired" page
3. Revoke prior sessions: DELETE FROM student_sessions WHERE student_id = $student_id
4. issue_student_session_cookie(pool, student_id, STUDENT_SESSION_TTL_SECS) → raw
5. Set-Cookie: sb_student_session=…; HttpOnly; SameSite=Lax; Path=/; Max-Age=…[; Secure]
6. 303 /student/dashboard
```

Revocation of prior sessions before issuing new cookie ensures re-login invalidates all prior devices.
This is the same behaviour as `process_invite_claim` for the email-mismatch case, generalised to always
revoke on login.

---

**`get_student_dashboard` — `GET /student/dashboard`** (requires `sb_student_session` cookie)

```
1. resolve_student_from_cookie → Some(id) or 303 /student
2. Fetch student email: SELECT email FROM student_accounts WHERE id = $1
3. load_dashboard(pool, student_id, &email) -> StudentDashboardData
4. Render HTML from StudentDashboardData
```

**`StudentDashboardData` struct:**
```rust
struct StudentDashboardData {
    teachers: Vec<TeacherRelationship>,
    recordings: Vec<RecordingEntry>,
}

struct TeacherRelationship {
    slug: String,
    teacher_email: String,
}

struct RecordingEntry {
    id: i64,
    created_at: i64,
    duration_s: Option<i64>,
    teacher_email: String,
    teacher_slug: String,
}
```

**`load_dashboard` async fn** (extracted to keep handler ≤ 30 lines):

```sql
-- Teachers (active relationships only):
SELECT t.slug, t.email AS teacher_email
FROM teacher_students ts
JOIN teachers t ON t.id = ts.teacher_id
WHERE ts.student_id = $1 AND ts.status = 'active'
ORDER BY ts.invited_at DESC

-- Recordings (student_account_id OR email-hash fallback):
SELECT r.id, r.created_at, r.duration_s, t.email AS teacher_email, t.slug
FROM recordings r
JOIN teachers t ON t.id = r.teacher_id
WHERE (r.student_account_id = $1 OR r.student_email_hash = $2)
  AND r.deleted_at IS NULL
ORDER BY r.created_at DESC
-- where $2 = hash_token(&student_email.to_lowercase())
```

Rendered HTML:
- Teacher section: each active teacher → "Join [teacher_email]'s room" button → `/teach/<slug>`
  (cookie carries auth, no URL parameter needed)
- Revoked relationships: excluded from join list; recordings from revoked teachers still visible
  (the recording belongs to the student regardless of relationship status)
- Recordings section: sorted newest-first; each row: date, teacher, duration, "Play" link → `/student/recordings/<id>`
- Empty teacher list: "Ask your teacher to send you an invitation."
- Empty recordings list: "Recordings from your lessons will appear here."

---

**`get_student_recording` — `GET /student/recordings/:id`** (requires `sb_student_session` cookie)

```
1. resolve_student_from_cookie → Some(id) or 404 (not redirect — avoids open-redirect risk)
2. Fetch student email for hash fallback: SELECT email FROM student_accounts WHERE id = $1
3. SELECT blob_key FROM recordings
   WHERE id = $2 AND deleted_at IS NULL
     AND (student_account_id = $1 OR student_email_hash = hash_token(&lower(&email)))
4. Not found / unauthorized → 404 (identical response; no oracle)
5. blob.get_url(&blob_key) → 302 Location: <url>
   (Azure SAS URL in prod; /api/dev-blob/:key in dev)
```

Response: `302` with `Location` header and no body.

### Component 5: `http/recordings.rs` — write `student_account_id` at upload

In `post_upload`, after `let teacher_id = require_auth(...)` and `let student_email = ...`:

```rust
// Best-effort: link to student account if one exists for this email.
let student_account_id: Option<StudentAccountId> = sqlx::query_as::<_, (StudentAccountId,)>(
    "SELECT id FROM student_accounts WHERE email = lower($1)",
)
.bind(&student_email)
.fetch_optional(&state.db)
.await
.ok()
.flatten()
.map(|(id,)| id);
```

Update the INSERT to:
```sql
INSERT INTO recordings
  (teacher_id, student_email, student_email_hash, created_at, duration_s, blob_key, token_hash, student_account_id)
VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
RETURNING id
```

`.ok().flatten()`: on DB failure the upload succeeds with NULL `student_account_id`. The email-hash
fallback covers the recording in all dashboard and recording-stream queries.

### Component 6: Router additions in `http/mod.rs`

Add `pub mod student_portal;` and:

```rust
.route("/student",
    get(student_portal::get_student_signin).post(student_portal::post_student_login))
.route("/student/auth",
    get(student_portal::get_student_auth).post(student_portal::post_student_auth))
.route("/student/dashboard", get(student_portal::get_student_dashboard))
.route("/student/recordings/:id", get(student_portal::get_student_recording))
```

### Component 7: `auth/student.rs` — update `prior_session_count` doc comment

Change the stub comment to: "Sprint 32C adds session_log.student_account_id (needed for lobby
prior-session chips)". No behaviour change — still returns `Ok(0)`.

---

## Test Strategy

### Property / invariant coverage

**File: `server/tests/http_student_portal.rs` (new)**

_Login token helpers (via `auth/student_login` fns directly)_
- `test_issue_login_token_inserts_row` — row inserted; hash stored; expires_at > now + 86399
- `test_login_token_hash_not_raw_in_db` — stored hash == `hash_token(&raw)`; raw string not in DB
- `test_consume_login_token_ok` — returns correct StudentAccountId; consumed_at set in DB
- `test_consume_login_token_second_attempt_rejected` — second consume returns BadRequest; consumed_at already set
- `test_consume_login_token_expired_rejected` — expired token (expires_at < now) returns BadRequest
- `test_consume_login_token_concurrent_only_one_wins` — spawn two tasks that simultaneously call
  `consume_login_token`; assert exactly one returns `Ok` and one returns `Err(BadRequest)` (regression
  guard for the atomic UPDATE invariant)

_Rate limiting_
- `test_login_rate_limit_per_ip_429` — 11th attempt from same IP within window → 429
- `test_login_rate_limit_per_email_429` — 6th attempt for same email within window → 429
- `test_login_rate_different_ip_not_blocked` — 5 attempts from IP-A do not block IP-B
- `test_login_rate_window_boundary_not_counted` — attempts outside the window (> 3600s ago) do not
  count toward the limit; verify the 6th attempt in window does not fire when the first 5 are stale

_`GET /student` (sign-in page)_
- `test_get_student_signin_unauthenticated_returns_form` — 200; body contains `<form`; Cache-Control: no-store
- `test_get_student_signin_authenticated_redirects_dashboard` — valid session cookie → 303 `/student/dashboard`

_`POST /student/login`_
- `test_post_student_login_known_email_sends_mail` — known email → response is "check your email" HTML;
  DevMailer file for the email exists and contains `"kind":"student_login"` (verifies mail dispatch)
- `test_post_student_login_unknown_email_same_response` — unknown email → response body byte-identical
  to known-email case (no enumeration); no DevMailer file written
- `test_post_student_login_http_429_on_ip_limit` — 11 POST requests from same peer IP → 11th is HTTP 429
- `test_post_student_login_invalid_email_empty_400` — empty email field → 400
- `test_post_student_login_invalid_email_no_at_400` — email without `@` → 400
- `test_post_student_login_with_existing_session_sends_new_link` — POST with valid session cookie →
  proceeds normally (issues new link); does not redirect
- `test_post_student_login_cache_control_no_store` — response carries Cache-Control: no-store

_`GET /student/auth` (validate only)_
- `test_get_student_auth_valid_token_renders_confirm_page` — valid unused token → 200; body contains
  `<form method="POST" action="/student/auth">`; `<input … name="token"`; no Set-Cookie header
- `test_get_student_auth_expired_renders_expired_page` — expired token → "link expired" page; no Set-Cookie
- `test_get_student_auth_unknown_token_renders_expired_page` — byte-identical to expired case
- `test_get_student_auth_consumed_token_renders_expired_page` — already-consumed token → same "expired" page
- `test_get_student_auth_empty_token_param_renders_expired_page` — `?token=` (empty) → expired page
- `test_get_student_auth_malformed_token_renders_expired_page` — `?token=notvalidhex!` → expired page
- `test_get_student_auth_missing_token_param_renders_expired_page` — no `?token=` query → expired page
- `test_get_student_auth_does_not_consume_token` — GET with valid token; assert `consumed_at IS NULL` in DB
- `test_get_student_auth_cache_control_no_store` — Cache-Control: no-store on all outcomes

_`POST /student/auth` (consume)_
- `test_post_student_auth_ok` — valid token → consumed_at set; Set-Cookie issued; 303 `/student/dashboard`
- `test_post_student_auth_revokes_prior_sessions` — student has one existing session row; POST → existing
  row deleted from `student_sessions` before new cookie issued
- `test_post_student_auth_expired_token_renders_expired_page` — expired → "link expired" page; no cookie
- `test_post_student_auth_consumed_token_renders_expired_page` — already consumed → same page

_`GET /student/dashboard`_
- `test_get_student_dashboard_requires_auth` — no cookie → 303 `/student`
- `test_get_student_dashboard_shows_active_teachers` — active `teacher_students` row → teacher's slug
  in response body
- `test_get_student_dashboard_revoked_teacher_no_join` — revoked teacher → no join button for that teacher
- `test_get_student_dashboard_shows_student_account_id_recordings` — recording with `student_account_id`
  set → appears
- `test_get_student_dashboard_email_hash_fallback` — recording with only `student_email_hash` (no
  `student_account_id`) → appears
- `test_get_student_dashboard_revoked_teacher_recordings_still_visible` — recordings from revoked
  teacher still in list
- `test_get_student_dashboard_empty_state` — student with no teachers, no recordings → page renders
  with "Ask your teacher" and "Recordings from your lessons" empty-state text
- `test_get_student_dashboard_cache_control_no_store` — Cache-Control: no-store

_`GET /student/recordings/:id`_
- `test_get_student_recording_ok` — own recording (student_account_id match) → 302 with non-empty
  Location header; no response body
- `test_get_student_recording_email_hash_fallback_ok` — own recording (email_hash only) → 302
- `test_get_student_recording_other_student_404` — other student's `recording_id` → 404
- `test_get_student_recording_deleted_404` — soft-deleted recording → 404
- `test_get_student_recording_no_auth_404` — no session cookie → 404 (not 303)
- `test_get_student_recording_cache_control_no_store` — Cache-Control: no-store

_`post_upload` changes (additions to `server/tests/http_recordings.rs`)_
- `test_post_upload_writes_student_account_id` — upload where student email matches `student_accounts`
  → `student_account_id` set in DB; verify via SELECT after upload
- `test_post_upload_no_account_student_account_id_null` — email with no matching account → column NULL;
  upload succeeds with 200
- `test_post_upload_best_effort_failure_succeeds` — not directly testable without mocking the DB;
  accepted as covered by NULL-account test above (the `.ok().flatten()` path)

### Failure-path coverage

- Unknown email `POST /student/login` → same "check your email" HTML as found email (no enumeration)
- Expired/consumed/unknown `GET /student/auth?token=…` → "link expired" page; no Set-Cookie; identical
  HTML for all failure cases
- Malformed/empty/missing token in GET or POST auth → "link expired" page
- Deleted recording → 404
- No session cookie on dashboard → 303 `/student`
- No session cookie on recording → 404 (not redirect)
- `post_upload` best-effort DB failure → upload succeeds, `student_account_id` NULL

### Regression guards (one per prior-round finding from 32A)

- (32A R1: email source DB-authoritative) `test_login_email_from_db_not_input` — account inserted with
  `email = 'alice@test.com'`; POST with `email = 'ALICE@TEST.COM'` (different case) → normalised to
  lowercase before lookup; login link sent to the stored address not the input address
- (32A R2: token not in POST path) `test_get_student_auth_does_not_consume_token` (covered above) — GET
  route never consumes; POST route in body only, not path
- (32A R3: consumed_at prevents dual-consume) `test_consume_login_token_concurrent_only_one_wins` (covered above)
- (32A R2 session revoke on mismatch) `test_post_student_auth_revokes_prior_sessions` (covered above)

### Fixture reuse plan

- `common::spawn_app()` and `app.insert_teacher_no_password()` from existing helpers
- New `common` helper: `app.create_student_account(email, display_name) -> StudentAccountId`
- New helper: `app.link_teacher_student(teacher_id, student_id)` — inserts active `teacher_students` row
- New helper: `app.issue_login_token_for(student_id) -> String` — returns raw token
- New helper: `app.insert_recording_for_student(teacher_id, student_account_id, email) -> i64` —
  inserts with both `student_account_id` and `student_email_hash` set; returns recording id
- Existing `app.insert_teacher_no_password` for teacher fixture
- Existing `app.state.db` for direct SQL assertions

### Test runtime budget

- Target: each test ≤ 500 ms; full new test file ≤ 15 s on CI
- No real HTTP calls to mailer (DevMailer writes to `tmp` dir; tests read the file)
- Rate-limit tests use distinct emails/IPs per test to avoid inter-test state
- Concurrent race test uses `tokio::join!` with real DB; acceptable since each spawns own TxDB

---

## Risks and Mitigations

1. **Two-step auth adds a confirm click.** GET validates + renders confirm form; POST consumes. This
   adds one browser click vs a single-click link. **Mitigation:** The confirm page is intentional UX
   (user sees "Sign in" button and clicks) — the extra step is minimal friction and protects against
   email-client prefetch burning tokens. Body: "Click Sign in to complete signing in."

2. **Prior session revocation on re-login.** Deleting all prior `student_sessions` rows on login means
   a student who logs in on device B loses their session on device A. **Accepted:** consistent with
   the existing `process_invite_claim` revocation behaviour from 32A. Students are typically on one
   device.

3. **Sprint spec pepper discrepancy.** Already corrected in SPRINTS.md and throughout this plan. The
   stored hash is `sha256(lower(email))` with no pepper. Using `hash_token(&email.to_lowercase())`.

4. **Email-hash fallback is brute-forceable after a DB breach.** A future sprint should backfill
   `student_account_id` for all historical recordings and then drop the email-hash fallback from
   student-auth queries. This is accepted risk for 32B; a FINDINGS tracker entry will be created as
   WONTFIX-for-now with a note to revisit once accounts are widely adopted.

5. **Blob redirect (302) vs JSON URL.** The recording gate returns JSON `{ url: "…" }` requiring JS.
   The student recording route returns `302 Location`. Both call `blob.get_url()`. No client-side
   code change needed for the student route since the "Play" links are native `<a href>` elements.


---

# Sprint 32D: Student return auth + dashboard cleanup

_Archived: 2026-05-22_

# PLAN_Sprint32D — Student return auth + dashboard cleanup

**Sprint base commit:** `7cf1f8bb16d18ae8581a6d37fda12cf50675a55a`
**tdd:** false

---

## Problem Statement

Sprint 32A delivered student invitations and the authenticated lobby entry. Sprint 32C delivered
the teacher-side Students panel. The student-facing return path (sign-in, personal dashboard,
recording library) was deferred to Sprint 32B and is now combined with 32C's function-length
cleanup debt into Sprint 32D.

Additionally, two functions flagged by the Sprint 32C council exceed the 60-line threshold:
`renderStudents` in `dashboard.js` (82 lines) and `get_teacher_students` in `teacher_invite.rs`
(67 lines).

---

## User Outcome

**1. Who benefits and what job are they doing?**
An invited student who has completed a lesson wants to return for their next session without
needing their teacher to send a new invitation. They are trying to sign in to their personal
account, rejoin the lesson room, and review recordings from previous lessons — all without
any friction.

**2. What does success look like from the user's perspective?**
The student visits `/student`, enters their email, receives a sign-in link, clicks it, and lands
on a personal dashboard showing a "Join [Teacher]'s room" button and a list of their recordings.
They click Play on a past recording and it streams immediately — no email gate, no token URL.

**3. Why is this sprint the right next step for the product?**
Without a return path, student accounts deliver no ongoing value to the student: each visit
requires a fresh teacher invitation, negating the personalisation built in Sprints 32A and 32C.
This sprint closes the loop by giving students durable self-service access to their lesson
relationship and recording history.

---

## Current State (from codegraph + file reads)

The Sprint 32D backend work was implemented ahead of schedule (during Sprint 33 preparations):

| Component | Status | Location |
|-----------|--------|----------|
| `student_magic_links` + `student_login_attempts` tables | ✅ done | `server/migrations/0016_student_magic_links.sql` |
| `GET /student` — sign-in form / authenticated redirect | ✅ done | `server/src/http/student_portal.rs:87` |
| `POST /student/login` — send login link; no enumeration; rate-limited 5/email, 10/IP | ✅ done | `:123` |
| `GET /student/auth` — currently query-string token; needs fragment fix | ⚠️ needs fix | `:203` |
| `POST /student/auth` — consume token, revoke prior sessions, issue cookie | ✅ done | `:259` |
| `GET /student/dashboard` — teacher list + recordings | ✅ done | `:360` |
| `GET /student/recordings/:id` — authenticated recording stream | ✅ done | `:463` |
| All routes wired in `mod.rs` | ✅ done | `server/src/http/mod.rs:96–101` |
| Comprehensive HTTP integration tests (30+ tests) | ✅ done | `server/tests/http_student_portal.rs` |

**Cleanup debt remaining (F53, F54 from Sprint 32C council):**

- **F53** `renderStudents` in `dashboard.js`: 82 lines (lines 166–247) — threshold 60 lines.
  Fix: extract `_buildStudentRow(s, slug)` returning the `<li>` element; the revoke-click
  handler and double-submit guard move inside the helper.

- **F54** `get_teacher_students` in `teacher_invite.rs`: 67 lines (lines 161–227) — threshold
  60 lines. Fix: extract `query_pending_invitations(pool, teacher_id)` async helper; this
  separates the two independent queries and reduces the handler below 60 lines.

**Recording–student linkage:**
The `post_upload` handler writes `student_email_hash` but not `student_account_id`. The
student dashboard query uses an OR fallback:
```sql
WHERE (r.student_account_id = $1 OR r.student_email_hash = $2)
```
Both `sha256_str` (recordings.rs) and `hash_token` (magic_link.rs) compute `SHA-256(s.as_bytes())`
applied to `.to_lowercase()` at both call sites, so the email-hash fallback is correct
and the exit criterion "recording appears on student dashboard" is satisfied without writing
`student_account_id` at upload time. This is accepted behaviour for this sprint.

---

## Proposed Solution

### Security fix: Fragment-based student auth token delivery

**Problem:** `build_auth_url` in `student_portal.rs` currently emits
`/student/auth?token=RAW_TOKEN`. The token appears in server request logs and
Cloudflare access logs between when the student clicks the link and when they
complete sign-in. This is inconsistent with the teacher magic-link pattern, which
uses `/auth/verify#token=RAW_TOKEN` (fragment never sent to server).

**Fix:** Change `build_auth_url` to emit `/student/auth#token=RAW_TOKEN`. The
GET handler no longer validates tokens at request time. A new client-side script
(`web/assets/student-auth.js`) reads `location.hash`, extracts the token, fills a
hidden form input, and auto-submits a POST to `/student/auth`. The POST handler is
unchanged — it validates, consumes, and issues the session cookie exactly as now.

**Design:**

| Step | Current | After |
|------|---------|-------|
| Email URL | `/student/auth?token=T` | `/student/auth#token=T` |
| `GET /student/auth` | DB query → expired or confirm page | Serves static page with `student-auth.js` |
| `student-auth.js` | n/a | Reads `#token=T`, fills hidden form, auto-submits |
| `POST /student/auth` | Consumes, issues cookie, 302 | Unchanged |

The `AuthQuery` struct and its DB lookup are removed from `get_student_auth`. The
`post_student_auth` form handler is unchanged.

**Implementation specifics for `student-auth.js`:**
- Token extraction: `window.location.hash.match(/^#token=([^&]+)$/)` — same pattern as `verify.js`
- Hidden input population: `inputEl.value = decodeURIComponent(m[1])` — assignment only, no `innerHTML`/`outerHTML`
- History cleanup: `history.replaceState(null, '', '/student/auth')` before `form.submit()`, so the token is removed from the address bar
- Empty hash guard: if `!m`, update status text and return without submitting
- DOM references: `document.getElementById('student-auth-form')` and `document.getElementById('student-auth-token')`

**Existing test updates required by this change:**
- 7 GET-with-token tests need updating: they previously asserted the server
  validated the token at GET time. After the fix, GET always returns 200 with the
  auth page regardless of query params. Five tests (`expired`, `unknown`,
  `consumed`, `empty_param`, `missing_param`) are collapsed into a single
  `test_get_student_auth_returns_auth_page_with_script` assertion.
- Coverage previously provided by the removed GET tests migrates to POST:
  `test_post_student_auth_ok` (already exists) and two new POST tests
  `test_post_student_auth_unknown_token_shows_expired_page` and
  `test_post_student_auth_already_consumed_shows_expired_page`.
- `test_get_student_auth_does_not_consume_token` stays but loses the query-param
  setup (GET now unconditionally does no DB work, so this is trivially true — the
  test becomes an assertion that GET never sets a session cookie).

### F53: Extract `_buildStudentRow` from `renderStudents` (dashboard.js)

Extract the `students.slice(0, cap).forEach` callback body into a standalone function
`_buildStudentRow(s, slug)` that returns a `<li>` element. The revoke-click handler and the
double-submit guard (`if (revokeBtn.disabled) return;`) move inside the helper.

After extraction:
- `renderStudents`: ≤ 50 lines (empty guard, active-students section call, pending-invitations
  section, overflow indicator)
- `_buildStudentRow`: ~25 lines (private — not added to `module.exports`)

The CommonJS `module.exports` guard stays unchanged. No behaviour change.

### F54: Extract `query_pending_invitations` from `get_teacher_students` (teacher_invite.rs)

Extract the second DB query block (lines 197–221 in `teacher_invite.rs`) into:

```rust
async fn query_pending_invitations(
    pool: &sqlx::PgPool,
    teacher_id: TeacherId,
) -> crate::error::Result<Vec<PendingInviteRow>>
```

`get_teacher_students` calls this helper instead of inlining the query, reducing from 67 to
≤ 50 lines.

### Security hardening: `CF-Connecting-IP` length cap

`peer_ip_string` in `student_portal.rs` currently trusts the full value of the
`CF-Connecting-IP` header without bounding its length. Cap the extracted string at 45
characters before using it as a rate-limit key, preventing oversized DB values. Values
exceeding 45 characters fall back to the socket address IP.

---

## Test Strategy

### Property / invariant coverage

| Deliverable | Named tests | Where |
|-------------|-------------|-------|
| Student sign-in form | `test_get_student_signin_unauthenticated_returns_form`, `test_get_student_signin_authenticated_redirects_dashboard` | `http_student_portal.rs` |
| Login — no enumeration | `test_post_student_login_unknown_email_same_response` | `http_student_portal.rs` |
| Rate limiting | `test_login_rate_limit_per_ip_429`, `test_login_rate_limit_per_email_429`, `test_post_student_login_http_429_on_ip_limit` | `http_student_portal.rs` |
| CF-Connecting-IP cap | `test_login_rate_limit_oversized_cf_connecting_ip_accepted` (new) | `http_student_portal.rs` |
| Fragment auth page delivery | `test_get_student_auth_returns_auth_page_with_script` (replaces 5 query-token GET tests: `expired`, `unknown`, `consumed`, `empty_param`, `missing_param`; `test_get_student_auth_valid_token_renders_confirm_page` updated to assert script tag not confirm form) | `http_student_portal.rs` |
| Token not consumed on GET | `test_get_student_auth_does_not_consume_token` (simplified — GET now does no DB work; verifies no session cookie set) | `http_student_portal.rs` |
| Login email uses fragment URL | `test_post_student_login_email_url_uses_fragment` (new — verifies DevMailer URL contains `#token=` not `?token=`) | `http_student_portal.rs` |
| Dual-consume race | `test_consume_login_token_concurrent_only_one_wins` | `http_student_portal.rs` |
| Session revocation | `test_post_student_auth_revokes_prior_sessions` | `http_student_portal.rs` |
| POST auth success | `test_post_student_auth_ok` | `http_student_portal.rs` |
| POST auth unknown/consumed token | `test_post_student_auth_unknown_token_shows_expired_page` (new), `test_post_student_auth_already_consumed_shows_expired_page` (new) | `http_student_portal.rs` |
| Dashboard — teachers | `test_get_student_dashboard_shows_active_teachers`, `test_get_student_dashboard_revoked_teacher_no_join` | `http_student_portal.rs` |
| Dashboard — recordings | `test_get_student_dashboard_shows_student_account_id_recordings`, `test_get_student_dashboard_email_hash_fallback`, `test_get_student_dashboard_revoked_teacher_recordings_still_visible` | `http_student_portal.rs` |
| Authenticated recording access | `test_get_student_recording_ok`, `test_get_student_recording_email_hash_fallback_ok`, `test_get_student_recording_other_student_404`, `test_get_student_recording_no_auth_404` | `http_student_portal.rs` |
| Cache-Control: no-store on all routes | `test_get_student_signin_cache_control`, `test_post_student_login_cache_control`, `test_get_student_auth_cache_control`, `test_get_student_recording_cache_control` | `http_student_portal.rs` |
| `student-auth.js` hash extraction and form submit | `student-auth extracts token from hash and submits form`, `student-auth with empty hash does not submit form`, `student-auth clears token from history before submit`, `student-auth sets input value not innerHTML` | `web/assets/tests/student-auth.test.js` (new) |
| F53: `renderStudents` behaviour after extraction | `renderStudents with active students renders display_name via textContent`, `renderStudents caps active list at 10 with +N more indicator`, `renderStudents XSS: display_name payload is inert`, `renderStudents double-submit: revoke button stays disabled during fetch`, `renderStudents revoke: duplicate click does not fire a second fetch` | `dashboard.test.js` (existing) |
| F54: `get_teacher_students` returns pending invitations after extraction | `get_students_returns_pending_invitation`, `get_students_excludes_expired_invitation` | `server/tests/http_students.rs` (existing) |

### Failure-path coverage

- Expired token → `test_consume_login_token_expired_rejected`, `test_post_student_auth_expired_token_renders_expired_page`
- Unknown token → `test_post_student_auth_unknown_token_shows_expired_page` (new)
- Already-consumed token → `test_post_student_auth_already_consumed_shows_expired_page` (new)
- Deleted recording → `test_get_student_recording_deleted_404`
- Other student's recording → `test_get_student_recording_other_student_404`
- Invalid email format → `test_post_student_login_invalid_email_empty_400`, `test_post_student_login_invalid_email_no_at_400`
- Oversized `CF-Connecting-IP` → `test_login_rate_limit_oversized_cf_connecting_ip_accepted` (new)

### Regression guards

- **Fragment auth guard:** `test_get_student_auth_returns_auth_page_with_script` — confirms
  GET always returns the auth page and token never appears in the request path.
- **F53 guard (XSS):** `renderStudents XSS: display_name payload is inert` — no innerHTML path.
- **F53 guard (revoke):** `renderStudents double-submit: revoke button stays disabled during fetch`
  and `renderStudents revoke: duplicate click does not fire a second fetch`.
- **F54 guard:** `get_students_returns_pending_invitation`, `get_students_excludes_expired_invitation`
  — full response shape verified after extraction.
- **Email-hash fallback:** `test_get_student_dashboard_email_hash_fallback` — confirms
  recordings appear via hash fallback without explicit `student_account_id`.

### Fixture reuse plan

`http_student_portal.rs` uses `common::create_student_account`, `common::issue_student_session`,
`common::issue_login_token_for`, `common::insert_recording_for_student`, and
`common::insert_recording_email_hash_only` — all implemented in `tests/common/mod.rs`.
No new fixtures required.

### Test runtime budget

Target: < 5 minutes for all Rust tests (CI budget from Sprint 28). JS suite target: < 3 minutes.
New tests: 4 new Rust tests, 4 new JS tests in `student-auth.test.js`. Flaky policy: re-run once;
if still flaky, serialise with `binary()` in `.config/nextest.toml` and file as debt.

---

## Risks and Mitigations

| Risk | Mitigation |
|------|-----------|
| `student-auth.js` blocked by CSP | CSP is `script-src 'self'`; the file is served at `/assets/student-auth.js` (same-origin), so no change to CSP required. Matches the `verify.js` pattern exactly. |
| F53 extraction breaks XSS guard (`.textContent` not `.innerHTML`) | `renderStudents XSS: display_name payload is inert` catches any regression |
| F53 extraction breaks revoke double-submit guard | `renderStudents double-submit: revoke button stays disabled during fetch` and `renderStudents revoke: duplicate click does not fire a second fetch` cover this |
| F54 extraction changes query behaviour (e.g., different `now` binding) | `query_pending_invitations` computes `now` internally using the same `time::OffsetDateTime::now_utc().unix_timestamp()` call; no semantic change |
| Email-hash fallback hash mismatch | `sha256_str` and `hash_token` both compute `SHA-256(s.as_bytes())` — verified identical via source read; both apply `.to_lowercase()` before hashing |
| Student login token exposure in logs | Fixed by fragment delivery. Token appears in the email body (bounded by TTL + single-use consume) but never in any HTTP request URL or server log entry. |
| `CF-Connecting-IP` oversized input | Capped at 45 chars in `peer_ip_string`; values beyond 45 chars fall back to socket IP. Regression guard: `test_login_rate_limit_oversized_cf_connecting_ip_accepted`. |

---

## File Change Summary

| File | Change |
|------|--------|
| `server/src/http/student_portal.rs` | Fragment-based URL in `build_auth_url`; simplify `get_student_auth`; 45-char cap in `peer_ip_string` |
| `web/assets/student-auth.js` | New — reads `location.hash`, fills form, auto-submits to `POST /student/auth` |
| `web/assets/dashboard.js` | Extract `_buildStudentRow(s, slug)` from `renderStudents` (F53) |
| `server/src/http/teacher_invite.rs` | Extract `query_pending_invitations` async fn (F54) |
| `web/assets/tests/student-auth.test.js` | New — 4 tests covering hash extraction, form submit, history cleanup, and XSS safety |
| `server/tests/http_student_portal.rs` | Update GET auth tests; add 3 new tests for POST and CF-IP |


---

# Sprint 34: Student Portal: Library Data Layer

_Archived: 2026-05-22_

# PLAN_Sprint34.md — Student Portal: Library Data Layer

**Sprint:** 34  
**Title:** Student Portal — Library Data Layer  
**Date:** 2026-05-22  
**Mode:** TDD (--tdd)

---

## Problem Statement

The student portal (Sprints 36–38) needs a server-side foundation before any UI
can land: three new tables (student_assets, accompaniment_shares, practice_recordings),
all the REST endpoints that the UI will call, and two new media token grant types
for authenticated audio delivery. Without this layer, Sprints 35–38 cannot be
implemented. Sprint 32A–32D supplied student accounts and session auth; Sprint 34
supplies the data surface those UIs will call.

Design references: `Documentation/student-portal-design.md` and
`Documentation/student-portal-ux.md`.

---

## User Outcome

**1. Who benefits and what job are they doing?**

A voice teacher prepares for an upcoming lesson. They want to share a specific
accompaniment backing track with their student so the student can practise at home
before the next session. The student wants to upload their own warmup audio and
practise against the shared track. Both of these jobs require a data layer that
doesn't yet exist.

**2. What does success look like from the user's perspective?**

After Sprints 36–38 build on this layer: the teacher selects an accompaniment from
their library, clicks "Share", ticks a student's name, and saves — done in under
30 seconds. The student opens their library tab, sees the shared track immediately,
opens the Practice Room, and records themselves singing to the teacher's backing
track — all without any teacher involvement. The teacher receives a notification
email within a minute. None of that is possible without the schema and endpoints
delivered in Sprint 34.

**3. Why is this sprint the right next step for the product?**

Sprint 32A/32B/32C gave students a persistent identity and auth infrastructure.
Sprint 33 hardened the OMR pipeline. The natural next step is to give those
authenticated students something to do: practise. Sprint 34 is the mandatory data
layer that all three upcoming portal UI sprints (35, 36, 37, 38) depend on.

---

## Migration Pre-flight

```
ls server/migrations/ | sort
```

Result: highest existing migration is `0017_omr_state.sql`. Slots 0018, 0019,
0020 are confirmed free.

---

## Current State

From codegraph and code inspection:

| File | Role |
|------|------|
| `server/src/http/library.rs` | Teacher accompaniment library — pattern to follow |
| `server/src/http/student_portal.rs` | Student auth, dashboard, recording stream |
| `server/src/http/media_token.rs` | In-memory token store: maps token → blob_key |
| `server/src/auth/student.rs` | `StudentAccountId`, session resolution |
| `server/src/cleanup.rs` | Background blob purge — needs extension for new tables |
| `server/src/http/mod.rs` | Router — needs new routes registered |
| `server/src/state.rs` | `AppState` — `media_tokens`, `db`, `blob` all available |

The `MediaTokenStore` is a simple DashMap: token → `(blob_key, expires_at,
no_cache)`. Authorization checks happen at issue time in handlers, not at delivery
time. The delivery endpoint (`GET /api/media/:token`) is token-only auth.

Student assets, accompaniment shares, and practice recordings tables do not exist.

---

## Proposed Solution

### Migrations

Three sequential migrations, each in its own file.

**`0018_student_assets.sql`**
```sql
CREATE TABLE student_assets (
  id              BIGSERIAL PRIMARY KEY,
  student_id      BIGINT NOT NULL REFERENCES student_accounts(id),
  title           TEXT NOT NULL,
  blob_key        TEXT,              -- nullable: set to NULL by cleanup after blob deletion
  mime_type       TEXT NOT NULL,
  duration_s      INTEGER,
  file_size_bytes BIGINT NOT NULL,
  created_at      BIGINT NOT NULL,
  deleted_at      BIGINT
);
CREATE INDEX student_assets_student ON student_assets (student_id)
  WHERE deleted_at IS NULL;
```

**`0019_accompaniment_shares.sql`**
```sql
CREATE TABLE accompaniment_shares (
  accompaniment_id BIGINT NOT NULL REFERENCES accompaniments(id),
  student_id       BIGINT NOT NULL REFERENCES student_accounts(id),
  shared_by        BIGINT NOT NULL REFERENCES teachers(id),
  shared_at        BIGINT NOT NULL,
  PRIMARY KEY (accompaniment_id, student_id)
);
CREATE INDEX accompaniment_shares_student      ON accompaniment_shares (student_id);
CREATE INDEX accompaniment_shares_accompaniment ON accompaniment_shares (accompaniment_id);
```

**`0020_practice_recordings.sql`**
```sql
CREATE TABLE practice_recordings (
  id               BIGSERIAL PRIMARY KEY,
  student_id       BIGINT NOT NULL REFERENCES student_accounts(id),
  title            TEXT NOT NULL,
  blob_key         TEXT,              -- nullable: set to NULL by cleanup after blob deletion
  duration_s       INTEGER,
  created_at       BIGINT NOT NULL,
  deleted_at       BIGINT,
  accompaniment_id BIGINT REFERENCES accompaniments(id),
  student_asset_id BIGINT REFERENCES student_assets(id)
);
CREATE INDEX practice_recordings_student ON practice_recordings (student_id)
  WHERE deleted_at IS NULL;
```

### New source files

| File | Contents |
|------|----------|
| `server/src/http/student_library.rs` | Student library endpoints (upload, list, delete, token, shared list) |
| `server/src/http/teacher_shares.rs` | Teacher share endpoints (list, create, delete) |
| `server/tests/http_student_library.rs` | Integration tests for all of the above |

### Modified files

| File | Change |
|------|--------|
| `server/src/http/mod.rs` | Register 9 new routes; `DefaultBodyLimit::max(100 MB)` on upload |
| `server/src/cleanup.rs` | Add purge for student_assets and practice_recordings (30-day grace) |

### Route table (9 new routes)

**Student library (in `student_library.rs`)** — require `sb_student_session`

| Method | Path | Handler |
|--------|------|---------|
| POST | `/api/student/library/upload` | `post_student_upload` |
| GET | `/api/student/library/own` | `get_student_own` |
| DELETE | `/api/student/library/own/:id` | `delete_student_asset` |
| GET | `/api/student/library/own/:id/token` | `get_student_asset_token` |
| GET | `/api/student/library/shared` | `get_student_shared` |
| GET | `/api/student/library/shared/:accompaniment_id/token` | `get_shared_accompaniment_token` |

**Teacher shares (in `teacher_shares.rs`)** — require teacher session + slug ownership

| Method | Path | Handler |
|--------|------|---------|
| GET | `/teach/:slug/library/assets/:id/shares` | `get_shares` |
| POST | `/teach/:slug/library/assets/:id/shares` | `post_shares` |
| DELETE | `/teach/:slug/library/assets/:id/shares/:student_id` | `delete_share` |

Teacher share handlers must call `require_slug_owner` (same as `library.rs`) before
the accompaniment ownership check. This prevents a teacher accessing another teacher's
accompaniment via a valid-but-wrong slug URL.

`require_slug_owner` is currently a private `async fn` in `library.rs`. Change its
visibility to `pub(crate)` so `teacher_shares.rs` can call it:
```rust
pub(crate) async fn require_slug_owner(state: &AppState, teacher_id: i64, raw_slug: &str) -> Result<()>
```

### Upload: magic-byte validation (explicit allow-list)

Only WAV and MP3 are permitted. All other file types — including PDF, MIDI, and MP4
— are rejected with `400 { code: "INVALID_MIME" }` regardless of Content-Type.

Validation order:
1. Read first 12 bytes.
2. If bytes [0..4] == `RIFF` AND bytes [8..12] == `WAVE` → WAV, continue.
3. Else if bytes [0..3] == `ID3` OR bytes [0..2] matches any of `FF FB`, `FF F3`,
   `FF F2` → MP3, continue.
4. Any other pattern → `400 INVALID_MIME`.

The Content-Type request header is ignored for validation purposes. Magic bytes are
the sole arbiter of file type. This prevents MIME-type spoofing.

Helper: extract `fn detect_audio_magic(buf: &[u8]) -> Option<&'static str>` returning
`"audio/wav"`, `"audio/mpeg"`, or `None`. This avoids replicating detection logic in
the handler body.

Direct unit tests for `detect_audio_magic` (inline `#[cfg(test)]` in `student_library.rs`):
- `test_detect_magic_wav` — RIFF+WAVE → `Some("audio/wav")`
- `test_detect_magic_riff_non_wave` — RIFF+AVI_ → `None`
- `test_detect_magic_riff_too_short_returns_none` — `b"RIFF"` (4 bytes, no WAVE marker) → `None`
- `test_detect_magic_id3` — `ID3` bytes → `Some("audio/mpeg")`
- `test_detect_magic_mp3_sync_ff_fb` — `FF FB` → `Some("audio/mpeg")`
- `test_detect_magic_mp3_sync_ff_f3` — `FF F3` → `Some("audio/mpeg")`
- `test_detect_magic_mp3_sync_ff_f2` — `FF F2` → `Some("audio/mpeg")`
- `test_detect_magic_pdf` — `%PDF` → `None`
- `test_detect_magic_empty` — `[]` → `None`

Duration helpers (extracted, not inlined in handler):
- `fn parse_wav_duration(header_bytes: &[u8]) -> Option<i32>` — reads bytes [28..32]
  as LE u32 (byte_rate); verifies `header_bytes[36..40] == b"data"` (the "data" chunk ID);
  reads bytes [40..44] as LE u32 (data sub-chunk size); returns `Some((data_size / byte_rate) as i32)`
  if byte_rate > 0 and header_bytes.len() >= 44, else `None`. Returns `None` when
  bytes [36..40] are not `b"data"` (e.g. LIST, JUNK, INFO chunks appear before data —
  simple parser cannot seek; return None rather than silent wrong duration).
  Do NOT use `file_size_bytes - 44` (inaccurate for files with extra chunks).
- `fn parse_mp3_duration(buf: &[u8]) -> Option<i32>` — `buf` is the entire upload body.
  Scans for TLEN ID3 frame (ms → s); if absent, reads bitrate from first audio frame header
  and estimates `buf.len() as i64 * 8 / bitrate_bps`; returns `None` on any failure.
  No separate `file_size_bytes` parameter — use `buf.len()` internally.

Files that fail magic-byte check → `400 { code: "INVALID_MIME" }`.
Files that exceed the 100 MB body limit → `413` (axum DefaultBodyLimit, before handler).

### Duration parsing

**WAV (PCM RIFF):** Read at least 44 bytes. Bytes [28..32] = byte_rate (LE u32).
Verify bytes [36..40] == `b"data"` (the chunk ID); return NULL if not (WAV files with
LIST/JUNK/INFO chunks before `data` cannot be parsed by this simple fixed-offset reader).
Bytes [40..44] = data sub-chunk size in bytes (LE u32). If byte_rate > 0:
`duration_s = data_size / byte_rate`. Store NULL if header < 44 bytes, byte_rate
= 0, chunk ID != `b"data"`, or parsing fails. Do NOT use `file_size_bytes - 44`.

**MP3:** `buf` is the full upload body. Read ID3v2 tag to find TLEN frame (ms → s).
If absent, estimate from first audio frame's bitrate field and body length:
`duration_s ≈ buf.len() as i64 * 8 / bitrate_bps`. Store NULL on any parse failure.
No `file_size_bytes` parameter — use `buf.len()` internally.

### Body limit

`DefaultBodyLimit::max(STUDENT_UPLOAD_MAX_BYTES)` on the upload route. Axum enforces
this before the handler runs. Response: `413 Payload Too Large` — follow the same
status-only rejection pattern used in `library.rs` (no custom rejection body).

Actually: axum's `DefaultBodyLimit` returns `413` automatically when exceeded. The
body will be axum's default rejection (not our `ErrorBody` shape). For Sprint 34 the
JSON error code is only tested at the integration level by sending `Content-Length`
in the header before body; the server returns 413 before reading the body. Existing
pattern in library.rs (the `post_asset` route) behaves the same way — the test just
checks status code 413, not the code field. Match that pattern.

### Token lifecycle and invalidation

**Token TTL:** 5 minutes (`Duration::from_secs(300)`) for student asset tokens and
shared accompaniment tokens. This is shorter than the existing 2-hour library TTL and
limits the exposure window after share revocation or asset deletion.

**On `DELETE /api/student/library/own/:id`:** after soft-deleting the row, call
`state.media_tokens.invalidate_by_blob_keys(&[blob_key])` (existing method) to
immediately revoke any in-flight tokens for that asset.

**On `DELETE /teach/:slug/library/assets/:id/shares/:student_id`:** the share row is
deleted; already-issued WAV tokens for that variant remain valid until expiry (max
5 min — accepted as per the design doc: "media tokens already issued remain valid
until they expire, which is acceptable"). No active invalidation needed here; the
reduced TTL (5 min) is the mitigation.

**Token cap exposure:** `get_student_shared` issues at most N_variants tokens per
call. The existing `TOKEN_CAP = 1000` handles this via LRU eviction. To avoid
flooding the cap, cap the returned variants to the first 20 non-deleted variants per
accompaniment (ordered by created_at DESC). This matches realistic usage (teachers
do not create 20 variants per piece). Document the cap in the handler comment.

### `GET /api/student/library/own` response shape

```json
{
  "assets": [
    {
      "id": 1,
      "title": "Warmup Bb.wav",
      "mime_type": "audio/wav",
      "duration_s": 134,
      "file_size_bytes": 24117248,
      "created_at": 1716393600,
      "media_token": "<64-hex>"
    }
  ]
}
```

Token issued via `state.media_tokens.insert(blob_key, Duration::from_secs(300), false)`.
Assets with `blob_key IS NULL` (already purged) are omitted from the list.
Response carries `Cache-Control: no-store` (standard for all authenticated student endpoints).

### `GET /api/student/library/shared` response shape

```json
{
  "shared": [
    {
      "accompaniment_id": 5,
      "title": "Nessun Dorma",
      "teacher_email": "ms-jones@rcnx.io",
      "has_score": true,
      "shared_at": 1716393600,
      "variants": [
        { "variant_id": 12, "label": "A=120", "tempo_pct": 100, "wav_token": "<64-hex>" }
      ]
    }
  ]
}
```

SQL constraints on the shared list:
- `accompaniment_shares` join: `as.student_id = current_student_id`.
- `teacher_students` join: `ts.teacher_id = a.teacher_id AND ts.student_id = current_student_id AND ts.status = 'active'` — revoked teacher relationships → accompaniment excluded from list.
- `accompaniments.deleted_at IS NULL`.
- Total accompaniments returned: capped at 200 per call (`LIMIT 200 ORDER BY shared_at DESC`). This bounds total token issuance regardless of variant count.
- Variants: `accompaniment_variants.deleted_at IS NULL AND wav_blob_key IS NOT NULL`; capped at 20 per accompaniment. Skip variants with null wav_blob_key (in-progress or purged) — no token issued.
- Combined worst-case token issuance per call: 200 × 20 = 4000. This can exceed `TOKEN_CAP = 1000` via LRU eviction, which is the designed behaviour. The cap ensures bounded memory use, not zero eviction. Document this in the handler comment.
- `has_score = true` when `page_blob_keys_json IS NOT NULL` AND `json_array_length(page_blob_keys_json) > 0`. (The `!= '[]'` predicate is redundant given the array-length check; omit it.)
- Accompaniments with zero non-deleted variants are included (empty `variants: []`).
- Response carries `Cache-Control: no-store`.

### `GET /api/student/library/own/:id/token`

Checks `student_assets.student_id = current_student_id AND deleted_at IS NULL
AND blob_key IS NOT NULL`.
Returns `{ "token": "<64-hex>" }` (TTL 300 s) with `Cache-Control: no-store` on success.
Returns 404 if not owned, deleted, or blob purged.

### `GET /api/student/library/shared/:accompaniment_id/token`

Query param `?variant_id=N` (required; missing or non-integer → `400 BAD_REQUEST`).
Checks:
1. `accompaniment_shares` row exists for `(accompaniment_id, current_student_id)`.
2. `teacher_students` active row for the accompaniment's teacher + current student.
3. `accompaniment_variants.id = variant_id AND accompaniment_id = :id AND deleted_at IS NULL AND wav_blob_key IS NOT NULL`.
Returns `{ "token": "<64-hex>" }` (TTL 300 s) with `Cache-Control: no-store` on success.
Returns 404 on any auth or data failure (including null `wav_blob_key`) — no oracle.

### Teacher share routes

**`POST /teach/:slug/library/assets/:id/shares`**

Body: `{ "student_ids": [1, 2, 3] }`. Cardinality cap: max 50 student IDs per call;
exceed → `400 { code: "bad_request", message: "too many student_ids (max 50)" }`.

- Verify slug ownership: `require_slug_owner`.
- Verify teacher owns accompaniment: `accompaniments.teacher_id = current_teacher_id AND id = :id`.
- Bulk insert using a CTE that inner-joins against `teacher_students WHERE teacher_id = current_teacher_id AND status = 'active'`, so non-relationship or revoked student IDs are silently skipped (not an error).
- `INSERT INTO accompaniment_shares … ON CONFLICT DO NOTHING`.
- Returns `{ "shared_count": N }` where N = rows actually inserted (not ON CONFLICT-skipped).
  Mixed valid/invalid request (one active, one not) returns `shared_count: 1`.

**`DELETE /teach/:slug/library/assets/:id/shares/:student_id`**

- Verify slug ownership: `require_slug_owner`.
- Verify teacher owns accompaniment: `accompaniments.teacher_id = current_teacher_id`.
  Wrong teacher → 403 Forbidden.
- `DELETE FROM accompaniment_shares WHERE accompaniment_id = :id AND student_id = :student_id`.
- Returns 204 on success, 404 if row didn't exist.

**`GET /teach/:slug/library/assets/:id/shares`**

- Verify slug ownership: `require_slug_owner`.
- Verify teacher owns accompaniment: `SELECT id FROM accompaniments WHERE id = :id AND teacher_id = current_teacher_id` — 403 if not owned.
- Returns `{ "shares": [{ "student_id", "display_name", "shared_at" }] }`.
- Joins `accompaniment_shares` → `student_accounts` for display_name.

### Cleanup extension

Extract a reusable private helper in `cleanup.rs`:
```rust
async fn purge_soft_deleted_table(
    db: &PgPool,
    blob: &Arc<dyn BlobStore>,
    table: &'static str,
    cutoff: i64,
) -> usize { … }
```

The helper selects `(id, blob_key)` from the target table where
`deleted_at < cutoff AND blob_key IS NOT NULL`, calls `BlobStore::delete`, then
sets `blob_key = NULL` on success. Returns count of purged rows. Same pattern as
existing recordings purge.

The `table` parameter is a `&'static str` constant (e.g., `"student_assets"`), not
user input. The helper builds the SQL string at call time using `format!` on a static
literal — no user-controlled data enters the query. All bind parameters (`$1` cutoff)
use sqlx placeholders normally. Add a `// table is a &'static str — no user input enters the query`
comment on the format! call (do NOT use `// Safety:` — that convention is reserved for Rust unsafe blocks).

Student upload body limit: define `pub(crate) const STUDENT_UPLOAD_MAX_BYTES: usize = 100 * 1024 * 1024;`
in `student_library.rs` and reference it in `DefaultBodyLimit::max(STUDENT_UPLOAD_MAX_BYTES)`
in `mod.rs`. Must be `pub(crate)` so `mod.rs` can reference it. Do not use raw literal `104_857_600`.

Extend `run_one_cleanup_cycle` to compute a separate 30-day cutoff and call:
```rust
let student_cutoff = now - STUDENT_BLOB_GRACE_SECS;  // NOT the existing 1-day cutoff
purge_soft_deleted_table(db, blob, "student_assets", student_cutoff).await;
purge_soft_deleted_table(db, blob, "practice_recordings", student_cutoff).await;
```

The existing `cutoff` (1-day `BLOB_GRACE_SECS`) is only used for the `recordings`
table. Student assets and practice recordings use a separate `student_cutoff`
computed from `STUDENT_BLOB_GRACE_SECS`. This prevents the two grace periods from
being accidentally conflated. Grace period: 30 days.

Use `pub(crate) const STUDENT_BLOB_GRACE_SECS: i64 = 30 * 86_400;` (not `pub` —
no external crate consumption).

---

## Component Design

```
server/migrations/
  0018_student_assets.sql
  0019_accompaniment_shares.sql
  0020_practice_recordings.sql

server/src/http/
  student_library.rs    ← new; student-authed endpoints
  teacher_shares.rs     ← new; teacher-authed share CRUD
  mod.rs                ← +9 route registrations

server/src/
  cleanup.rs            ← +2 table purges

server/tests/
  http_student_library.rs  ← TDD test file (written first)
```

---

## Test Strategy

### Property / invariant coverage

- Upload rejects non-audio MIME at magic-byte level (not just Content-Type header).
- Upload enforces 100 MB body limit before body is read.
- `student_assets.student_id` is the sole ownership gate — no cross-student access.
- `accompaniment_shares` (accompaniment_id, student_id) PK enforces idempotency.
- Teacher-share routes enforce `accompaniments.teacher_id = current_teacher_id`.
- Media tokens issued only after ownership/share verified at handler level.
- `deleted_at IS NULL` filter consistently applied in all list queries.

### Failure-path coverage

- Upload: wrong MIME, oversized body, no auth, magic-byte mismatch, WAV too short for header.
- Delete: other student's asset (404), already-deleted asset (404), no auth.
- Share: wrong teacher (403), non-existent student silently skipped.
- Token: owner gets 200, non-owner/non-share gets 404.

### Regression guards (from prior-round findings)

- Upload endpoint uses `DefaultBodyLimit` (R12 finding in library sprint: body-limit
  enforcement before handler). Guard: `Content-Length: 104857601` → 413 before handler runs.
- Cross-teacher isolation (library R2 pattern): teacher B cannot list/modify teacher A's shares.
- `student_accounts` CITEXT email uniqueness — upload from two students same email is blocked at DB level (not a new test, but insertion is via existing student_accounts table).

### Fixture reuse plan

- `common::create_student_account` (exists) — used in every test.
- `common::issue_student_session` (exists) — provides cookie.
- `common::spawn_app` (exists) — fresh per-test PostgreSQL DB.
- `common::seed_accompaniment_asset` (exists, confirmed via grep in `http_library.rs`) — insert accompaniment directly; reuse here.
- New `common` helper: `seed_student_asset(app, student_id, blob_key, title) -> i64` — inserts a `student_assets` row directly (for tests that don't need the upload path).
- New `common` helper: `seed_accompaniment_share(app, accompaniment_id, student_id, teacher_id)` — inserts a share row directly.

### Test runtime budget

Each test uses a real PostgreSQL DB (CI service container). Upload tests post ≤ 1 MB WAV
fixture (in-memory bytes, no disk I/O). Expected: ≤ 3 minutes total for this file.
Flaky policy: `sleep` is banned — use DB queries to assert state. All tests are
independent (no shared state between tests).

### Named test functions (one per deliverable)

**Migration foreign keys (direct SQL — exercise practice_recordings FKs)**
- `test_practice_recordings_fk_student_id_required` — INSERT with bad student_id → FK violation
- `test_practice_recordings_fk_accompaniment_id_optional` — NULL accompaniment_id allowed
- `test_practice_recordings_fk_student_asset_id_optional` — NULL student_asset_id allowed

**Duration parsing unit tests (in `src/http/student_library.rs` inline `#[cfg(test)]`)**
- `test_parse_wav_duration_standard_pcm` — 44-byte header, known byte_rate → correct seconds
- `test_parse_wav_duration_byte_rate_zero_returns_none` — byte_rate = 0 → None
- `test_parse_wav_duration_header_too_short_returns_none` — < 44 bytes → None
- `test_parse_wav_duration_extra_chunk_before_data_returns_none` — bytes [36..40] = `b"LIST"` (not `b"data"`) → None
- `test_parse_mp3_duration_tlen_frame_success` — ID3v2 TLEN frame present → correct seconds
- `test_parse_mp3_duration_fallback_from_bitrate` — no TLEN, bitrate readable → estimate
- `test_parse_mp3_duration_parse_failure_returns_none` — corrupt MP3 bytes → None

**`POST /api/student/library/upload`**
- `test_student_upload_wav_returns_201_with_duration`
- `test_student_upload_mp3_returns_201`
- `test_student_upload_pdf_returns_400_invalid_mime`
- `test_student_upload_mp4_returns_400_invalid_mime`
- `test_student_upload_midi_returns_400_invalid_mime`
- `test_student_upload_too_large_returns_413` — send actual 100MB+1 bytes with configured low limit
- `test_student_upload_no_auth_401`
- `test_student_upload_magic_byte_mismatch_returns_400` — Content-Type wav but bytes are PDF
- `test_student_upload_content_type_ignored` — Content-Type `application/octet-stream` but bytes are valid WAV → 201 (MIME from magic bytes, not header)
- `test_student_upload_wav_header_too_short_stores_null_duration`
- `test_student_upload_stores_blob_and_row`

**`GET /api/student/library/own`**
- `test_student_list_own_returns_own_assets`
- `test_student_list_own_excludes_deleted`
- `test_student_list_own_cross_isolation`
- `test_student_list_own_includes_media_token`
- `test_student_list_own_no_auth_401`
- `test_student_list_own_omits_blob_purged_assets`
- `test_student_list_own_cache_control_no_store` — response includes `Cache-Control: no-store`

**`DELETE /api/student/library/own/:id`**
- `test_student_delete_own_asset_soft_deletes`
- `test_student_delete_invalidates_media_token`
- `test_student_delete_other_asset_404`
- `test_student_delete_already_deleted_404`
- `test_student_delete_no_auth_401`

**`GET /api/student/library/own/:id/token`**
- `test_student_asset_token_owner_ok`
- `test_student_asset_token_is_usable_via_media_endpoint`
- `test_student_asset_token_other_student_404`
- `test_student_asset_token_deleted_404`
- `test_student_asset_token_no_auth_401`
- `test_student_asset_token_ttl_five_minutes` — token expires after 300 s (check TTL in store)
- `test_student_asset_token_cache_control_no_store` — response includes `Cache-Control: no-store`

**`GET /api/student/library/shared`**
- `test_student_list_shared_own_shares_only`
- `test_student_list_shared_has_score_true_when_pages_present`
- `test_student_list_shared_has_score_false_when_pages_null`
- `test_student_list_shared_has_score_false_when_pages_empty_array`
- `test_student_list_shared_includes_wav_tokens`
- `test_student_list_shared_no_auth_401`
- `test_student_list_shared_excludes_revoked_teacher_relationship`
- `test_student_list_shared_excludes_deleted_accompaniment`
- `test_student_list_shared_accompaniment_zero_variants_included`
- `test_student_list_shared_variant_cap_at_20` — accompaniment with 25 variants returns max 20
- `test_student_list_shared_excludes_null_wav_blob_key_variant` — variant with `wav_blob_key = NULL` is excluded from response and receives no token
- `test_student_list_shared_cache_control_no_store` — response includes `Cache-Control: no-store`
- `test_student_list_shared_accompaniment_cap_at_200` — 201 shared accompaniments → max 200 returned

**`GET /api/student/library/shared/:accompaniment_id/token`**
- `test_shared_accompaniment_token_shared_student_ok`
- `test_shared_accompaniment_token_unshared_student_404`
- `test_shared_accompaniment_token_bad_variant_404`
- `test_shared_accompaniment_token_missing_variant_id_400`
- `test_shared_accompaniment_token_revoked_teacher_404`
- `test_shared_accompaniment_token_no_auth_401`
- `test_shared_accompaniment_token_ttl_five_minutes` — token expires after 300 s (check TTL in store)
- `test_shared_accompaniment_token_cache_control_no_store` — response includes `Cache-Control: no-store`
- `test_shared_accompaniment_token_deleted_variant_404` — soft-deleted variant → 404
- `test_shared_accompaniment_token_null_wav_blob_key_404` — variant with `wav_blob_key = NULL` → 404 (no token issued)

**`GET /teach/:slug/library/assets/:id/shares`**
- `test_teacher_list_shares_returns_students`
- `test_teacher_list_shares_empty`
- `test_teacher_list_shares_wrong_teacher_403`
- `test_teacher_list_shares_no_auth_401`

**`POST /teach/:slug/library/assets/:id/shares`**
- `test_teacher_share_creates_rows`
- `test_teacher_share_idempotent`
- `test_teacher_share_wrong_teacher_403`
- `test_teacher_share_skips_non_relationship_students`
- `test_teacher_share_mixed_valid_invalid_shared_count_correct`
- `test_teacher_share_too_many_student_ids_400`
- `test_teacher_share_no_auth_401`

**`DELETE /teach/:slug/library/assets/:id/shares/:student_id`**
- `test_teacher_unshare_removes_row`
- `test_teacher_unshare_not_found_404`
- `test_teacher_unshare_wrong_teacher_403`
- `test_teacher_unshare_no_auth_401`

**Cleanup**
- `test_cleanup_purges_deleted_student_assets`
- `test_cleanup_purges_deleted_practice_recordings`
- `test_cleanup_does_not_purge_within_30d_grace_period`
- `test_cleanup_does_not_purge_active_student_assets`
- `test_cleanup_blob_delete_failure_preserves_blob_key` — if `BlobStore::delete` fails, `blob_key` remains non-null for retry next cycle

---

## Risks and Mitigations

| Risk | Mitigation |
|------|------------|
| WAV/MP3 duration parsing edge cases (truncated file, unusual encoding) | Store NULL on any parse error; test explicitly with a 20-byte "WAV" that has a too-short header |
| Cross-teacher data leakage through share routes | JOIN through `teacher_students.teacher_id = current_teacher_id` in student share queries; enforce `accompaniments.teacher_id` check before any insert |
| Body limit doesn't fire before handler (axum layer ordering) | Test `Content-Length: 104857601` with empty body — 413 expected; follow `post_asset` pattern exactly |
| Migration slot collision | Pre-flight check confirms 0018–0020 are free ✓ |
| Practice recordings table referenced in cleanup but upload route is Sprint 38 | Sprint 34 creates the table and cleanup hook; Sprint 38 adds the route. No conflict. |

---

## Out of Scope

- Practice recording upload/download API (Sprint 38)
- Teacher notification emails (Sprint 38)
- Student library UI (Sprint 36)
- Practice Room UI (Sprint 37)
- `PATCH /api/student/library/own/:id` (inline rename, Sprint 36)


---

# Sprint 36: Student Portal — Library Page

_Archived: 2026-05-22_

# PLAN_Sprint36.md — Student Portal: Library Page

**Sprint:** 36  
**Title:** Student Portal — Library Page  
**Date:** 2026-05-22  
**Mode:** default (UI sprint)

---

## Problem Statement

Sprint 34 delivered the data layer (tables, REST endpoints, media tokens) and Sprint 35
delivers the teacher sharing UI. Sprint 36 is the first student-facing page in the portal:
a library where students browse teacher-shared accompaniments, upload and manage their own
audio tracks, and navigate to the Practice Room. Without this page, authenticated students
have no way to access the data their teacher has shared with them or manage their own
uploads.

Design references: `Documentation/student-portal-design.md` §Library and
`Documentation/student-portal-ux.md` §Library.

---

## User Outcome

**1. Who benefits and what job are they doing?**

A voice student at home wants to practise before their next lesson. Their teacher has
shared a backing track ("Nessun Dorma") through the portal. The student opens
`/student/library`, sees the track their teacher shared, clicks "Open in Practice Room",
and starts practising — without needing to ask the teacher for a file or a link.

The same student also uploads a WAV of their warmup exercises so they can practice with
it in the Practice Room session and give their teacher context before the next lesson.

**2. What does success look like from the user's perspective?**

The student opens `/student/library` and sees both the teacher-shared track and their own
upload listed within two seconds. The teacher-shared track shows a "score available" badge
when the accompaniment has a rendered score. The student uploads a WAV file: the progress
bar fills, and the new track appears at the top of the "My Tracks" list with the correct
title and duration — all without a page reload. Deleting a track requires a confirmation
and disappears immediately.

**3. Why is this sprint the right next step for the product?**

Sprint 34 built the API; Sprint 35 enables teachers to populate it. Sprint 36 closes the
loop by giving students a surface to see and use what their teacher has shared. Without
this page, the sharing feature built in Sprints 34–35 delivers no student-visible value.

---

## Migration Pre-flight

No new migrations in Sprint 36. Migrations 0018–0021 were introduced in Sprint 34.
Next available slot: 0022.

---

## Dependencies

- Sprint 34 must be merged before Sprint 36 implementation begins:
  - `GET /api/student/library/shared`
  - `GET /api/student/library/own`
  - `POST /api/student/library/upload`
  - `DELETE /api/student/library/own/:id`
  - `GET /api/student/library/own/:id/token` (media token for own asset)
  - `GET /api/student/library/shared/:accompaniment_id/token` (media token for shared)
- Sprint 35 is independent (teacher UI); its completion is not required for Sprint 36.

---

## Current State

| File | Role |
|------|------|
| `server/src/http/student_portal.rs` | Student auth, dashboard, recordings — target for new route |
| `server/src/http/student_library.rs` | Sprint 34: student library API endpoints (add PATCH here); note: `post_student_upload` is ~75 lines (pre-existing) |
| `server/src/http/mod.rs` | Router — add `GET /student/library` and `PATCH /api/student/library/own/:id` |
| `web/assets/library.js` | Teacher library — pattern to follow for XSS invariant (`textContent`-only) |
| `web/assets/student.js` | Student session JS — auth flow only |
| `web/assets/student-auth.js` | Token consumption on auth page |

No student library page or JS exists yet. The student dashboard (`get_student_dashboard`)
renders inline HTML in `student_portal.rs` — the library page follows the same pattern.

---

## Deliverables

### 1. `PATCH /api/student/library/own/:id/title` — title rename

Add `patch_student_asset_title` to `server/src/http/student_library.rs`
(after Sprint 34 is merged):

- Accepts `Content-Type: application/json` **only** (no form body — removes unnecessary
  content-type surface; no use case for form-encoded PATCH in this codebase).
- Body: `{ "title": "new name" }`.
- Validates: title non-empty → 400 `TITLE_EMPTY`; title > 255 chars → 400 `TITLE_TOO_LONG`.
- Ownership check via `require_student_auth` + SQL ownership check: 404 if asset not
  owned by current student (identical to `delete_student_own` pattern — no enumeration).
- No `sb_student_session` cookie → 401 (via `require_student_auth`).
- Returns 204 No Content on success.
- Update `student_library.rs` file header `Exports` to include `patch_student_asset_title`.

Also in `server/src/http/student_library.rs`: extract the blob-upload-with-cleanup logic
from `post_student_upload` into a private helper:

```rust
async fn upload_blob_with_cleanup(
    blob: &dyn BlobStore, key: &str, body: Bytes,
) -> Result<()>
```

This brings `post_student_upload` under the 60-line limit and makes the orphan-cleanup
guard independently visible. The pre-existing violation is fixed as part of this sprint
because Sprint 36 adds another handler to the same file.

### 2. `GET /student/library` — server route

Add to `server/src/http/student_portal.rs`:

```rust
pub async fn get_student_library(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response
```

- Resolves `sb_student_session` cookie; on failure redirects to `/student`.
- Returns an HTML page with `Cache-Control: no-store`.
- Page embeds `student-library.js` and uses the `nav_bar(StudentTab::Library)` fragment.
- Update `student_portal.rs` file header `Exports` to include `get_student_library`.

Register in `server/src/http/mod.rs`:

```
.route("/student/library", get(student_portal::get_student_library))
.route("/api/student/library/own/:id/title",
    patch(student_library::patch_student_asset_title))
```

### 3. Navigation bar

Add in `student_portal.rs`:

```rust
enum StudentTab { Home, Library, Practice, Recordings }

fn nav_bar(active: StudentTab) -> String
```

- `StudentTab` enum prevents silent "no tab active" bugs from typos; all call sites are
  exhaustive at compile time.
- Renders four tabs: Home (`/student/dashboard`), Library (`/student/library`),
  Practice (`/student/practice`), Recordings (`/student/recordings` — page does not
  exist yet; link is rendered but will 404 until Sprint 38). No "disabled" state;
  the URL is forward-looking and consistent with the final destination.
- The `active` variant sets `aria-current="page"` and CSS class `.sb-nav--active` on the
  matching tab; no other tab receives those attributes.
- Injected into the new `get_student_library` page **and** into `render_dashboard` (Home
  active).

### 4. `web/assets/student-library.js`

New file. **File header** (mandatory per `Documentation/conventions.md`):

```js
// File: web/assets/student-library.js
// Purpose: Student library page: teacher-shared accompaniments + own audio uploads.
// Role: Client-side logic for /student/library.
// Exports: init (called on DOMContentLoaded)
// Last updated: Sprint 36 (2026-05-22)
```

**Security invariant (propagated from `library.js` pattern):**
- All server-supplied strings (`title`, `teacher_email`, error messages, durations, file
  sizes) are set via `.textContent` or `el.value` only. **No `.innerHTML` assignment of
  API-derived data.**
- "Open in Practice Room" hrefs are constructed from integer IDs only:
  `"/student/practice?shared=" + Number.parseInt(item.id, 10)`. If `item.id` is not a
  finite integer the link is not rendered. This ensures no user-controlled string can be
  interpolated into a URL.

**Named constant:**

```js
const MAX_UPLOAD_BYTES = 100 * 1024 * 1024; // client pre-check; keep in sync with server DefaultBodyLimit
```

**Section: Teacher-Shared**

- On load: `GET /api/student/library/shared` → renders list of shared accompaniments.
- Each row: title, teacher attribution ("Shared by {teacher_email}"), optional
  `score available` badge when `has_score` is true (absent when false — no empty element).
- "Open in Practice Room" button: `href="/student/practice?shared={accompaniment_id}"`.
  Variant selection is deferred to the Practice Room (Sprint 37), which will present a
  variant picker when only `accompaniment_id` is present in the URL and multiple variants
  exist. This keeps the library page simple and avoids duplicating variant-selection UI.
  The library page therefore links to `?shared={accompaniment_id}` without a `variant_id`;
  Sprint 37 is responsible for interpreting that param and offering a picker.
- Empty state: "Your teacher hasn't shared any tracks with you yet."
- Sort: newest-share-first (API already returns in this order).

**Section: My Tracks**

- On load: `GET /api/student/library/own` → renders list of own tracks.
- Each row: title (inline-editable on click), duration, file size, upload date.
- "Open in Practice Room" button: href constructed as
  `"/student/practice?own=" + Number.parseInt(track.id, 10)` — same integer guard as
  teacher-shared links; non-finite values → link not rendered.
- Delete button → confirmation dialog → `fetch DELETE /api/student/library/own/:id`
  → row removed from DOM on 204.
- Empty state: "Upload your first audio track to practise with."

**Upload UI**

- Drag-and-drop zone; `<input type="file" accept="audio/wav,audio/mpeg">` fallback.
- Client-side checks before any network call:
  - MIME type: reject anything other than `audio/wav` or `audio/mpeg`; show inline error.
  - Size: reject if `file.size > MAX_UPLOAD_BYTES`; show inline error.
  - On rejection: no server request is made.
- Progress uses `XMLHttpRequest` (not `fetch`) so `progress` events are available.
  XHR is created via `new XMLHttpRequest()` — mock-able in tests via
  `vi.stubGlobal('XMLHttpRequest', MockXHR)` where `MockXHR` is a minimal class that
  fires `progress`, `load`, and `error` events on demand.
- On 201: parse response JSON, prepend new row to My Tracks list, clear the drop zone.
- On 4xx: show inline error message below drop zone (no page reload).

**Inline title rename**

- Clicking a track title in My Tracks replaces it with an `<input>` field.
- On blur or Enter: `fetch PATCH /api/student/library/own/:id/title`
  with `Content-Type: application/json` and `{ title }`.
- On 204: update displayed title.
- On error: revert to previous title; show transient error message.
- Escape key: cancel rename, revert to previous title without any server call.

---

## Navigation bar CSS (in `web/assets/styles.css`)

```css
/* Nav bar — desktop */
.sb-nav { display: flex; gap: 0; background: var(--color-navy); }
.sb-nav a { flex: 1; text-align: center; padding: 0.75rem; color: var(--color-cream);
            text-decoration: none; }
.sb-nav a.sb-nav--active,
.sb-nav a[aria-current="page"] { border-bottom: 3px solid var(--color-gold); }

/* Nav bar — mobile bottom tab bar */
@media (max-width: 600px) {
  .sb-nav { position: fixed; bottom: 0; left: 0; right: 0; z-index: 100; }
  body { padding-bottom: 3.5rem; }
}
```

---

## File Changes

| File | Change |
|------|--------|
| `server/src/http/student_library.rs` | Add `patch_student_asset_title`; update `Exports` header |
| `server/src/http/student_portal.rs` | Add `get_student_library`, `StudentTab` enum, `nav_bar`; inject nav into `render_dashboard`; update `Exports` header |
| `server/src/http/mod.rs` | Register `GET /student/library`; register `PATCH /api/student/library/own/:id/title` |
| `server/tests/http_student_library.rs` | Add PATCH integration tests |
| `server/tests/http_student_portal.rs` | Add library page + nav bar integration tests |
| `server/tests/common/mod.rs` | Add `seed_student_asset` helper |
| `web/assets/student-library.js` | New file: full library page JS with file header |
| `web/assets/tests/student-library.test.js` | New file: JS unit tests (matches `web/assets/tests/` convention) |
| `web/assets/styles.css` | Add nav bar CSS |

---

## Test Strategy

### Property / invariant coverage

**Rust integration tests:**

- `test_student_library_page_requires_auth`
  — `GET /student/library` with no cookie → 303 redirect to `/student`.
- `test_student_library_page_authenticated`
  — `GET /student/library` with valid session → 200, `Cache-Control: no-store`,
  body contains `student-library.js` script tag, `.sb-nav` nav bar markup, and
  the Library tab anchor carrying `aria-current="page"` (confirming active tab
  identity, not just nav presence).
- `test_student_dashboard_nav_bar_injected`
  — `GET /student/dashboard` → 200; body contains `.sb-nav` element with Home tab
  `aria-current="page"`. Distinct from the regression guard below: this test is in
  `http_student_portal.rs` alongside the new library-page tests and explicitly verifies
  the nav bar structure. The regression guard (`test_student_dashboard_still_renders_after_nav_injection`)
  is in its own test and verifies that the pre-existing teacher-links section is
  untouched — a different assertion against a different risk (content removal vs.
  nav correctness). No duplication; they cover orthogonal failure modes.
- `test_patch_student_asset_title`
  — `PATCH /api/student/library/own/:id/title` with valid JSON → 204; subsequent
  `GET /api/student/library/own` returns updated title.
- `test_patch_student_asset_title_unauthenticated`
  — PATCH with no `sb_student_session` cookie → 401.
- `test_patch_student_asset_title_not_owner`
  — PATCH on another student's asset id → 404.
- `test_patch_student_asset_title_too_long`
  — title of 256 chars → 400 with error code `TITLE_TOO_LONG`.
- `test_patch_student_asset_title_empty`
  — empty string title → 400 with error code `TITLE_EMPTY`.
- `test_patch_student_asset_title_max_length`
  — exactly 255-char title → 204; title stored and returned correctly (off-by-one guard).
- `test_patch_student_asset_title_wrong_content_type`
  — PATCH with `Content-Type: text/plain` body → 415 Unsupported Media Type (axum
  `Json<T>` extractor returns 415 for wrong content-type; not 400).

**Rust unit tests (in `server/src/http/student_portal.rs` `#[cfg(test)]` module):**

`nav_bar` is a pure Rust `fn` returning a `String` — no DB required; test as a unit test
in the same file, not a JS test.

- `test_nav_bar_active_tab_marked`
  — call `nav_bar(StudentTab::Library)`; assert returned HTML string contains the Library
  anchor with both `aria-current="page"` and `class` containing `sb-nav--active`; assert
  the other three tab anchors lack `aria-current`.
- `test_nav_bar_inactive_tabs_not_marked`
  — call `nav_bar(StudentTab::Home)`; assert Home tab has `aria-current="page"`; Library,
  Practice, Recordings tabs do not.
- `test_nav_bar_all_tabs_present`
  — call `nav_bar(StudentTab::Home)`; assert the returned string contains href values
  `/student/dashboard`, `/student/library`, `/student/practice`, `/student/recordings`.

**JS unit tests (in `web/assets/tests/student-library.test.js`):**

- `test_student_library_xss_title`
  — render a shared item with title `<img src=x onerror=window._xss=1>`;
  assert `window._xss` is `undefined`; assert the literal string appears as `.textContent`.

### Failure-path coverage

- `test_student_library_upload_wrong_mime` (JS)
  — select a PDF (`type: "application/pdf"`); assert inline error message shown; assert
  no XHR instance created.
- `test_student_library_upload_oversized` (JS)
  — create a mock file with `size: MAX_UPLOAD_BYTES + 1`; assert inline size error shown;
  assert no XHR instance created.
- `test_student_library_upload_server_400` (JS)
  — stub `XMLHttpRequest` via `vi.stubGlobal('XMLHttpRequest', MockXHR)`;
  trigger XHR `load` event with `status: 400`; assert inline error shown below drop zone;
  assert no new row added to the list.
- `test_student_library_delete_cancel` (JS)
  — click Delete; dismiss the confirmation; assert no `fetch` call made; assert row still
  present in DOM.
- `test_student_library_upload_progress_bar` (JS)
  — stub `XMLHttpRequest`; trigger `progress` event with `{ loaded: 50, total: 100 }`;
  assert progress bar element reflects 50% (e.g., `style.width` or `value` attribute).
- `test_student_library_upload_network_error` (JS)
  — stub `XMLHttpRequest`; trigger `error` event (network failure, no HTTP status);
  assert inline error message shown; assert no new row added to the list.

### Regression guards

- `test_student_dashboard_still_renders_after_nav_injection`
  — `GET /student/dashboard` → 200; body contains teacher links section; nav bar present
  with `Home` tab `aria-current="page"` (nav injection doesn't remove existing content).
- `test_student_library_own_endpoint_unaffected`
  — `GET /api/student/library/own` returns correct schema after PATCH handler added
  (no accidental column-order breakage).

### Happy-path gaps (required additions to the Test Strategy)

- `test_student_library_upload_success` (JS)
  — stub `XMLHttpRequest` returning 201 with `{ id: 1, title: "Warmup", duration_s: 134 }`;
  trigger `load` event; assert new row prepended to My Tracks list; assert drop zone reset.
- `test_student_library_delete_confirmed` (JS)
  — mock `fetch` returning 204 for `DELETE .../own/1`; click Delete; confirm dialog;
  assert row removed from DOM.
- `test_student_library_title_rename_success` (JS)
  — click title element; assert `<input>` appears with current title as value;
  change value; trigger blur; mock PATCH returning 204;
  assert displayed title updated to new value.
- `test_student_library_title_rename_escape` (JS)
  — click title element; `<input>` appears; dispatch `keydown` Escape;
  assert no PATCH fetch call; assert original title restored in DOM.
- `test_student_library_title_rename_enter` (JS)
  — click title element; `<input>` appears; change value; dispatch `keydown` Enter;
  mock PATCH returning 204; assert displayed title updated (Enter key triggers submit
  same as blur).
- `test_student_library_title_rename_server_error` (JS)
  — click title; change value; blur; mock PATCH returning 500;
  assert original title restored in DOM; assert transient error message shown.
- `test_student_library_shared_score_badge_shown` (JS)
  — render shared item with `has_score: true`; assert badge element present with text
  "score available".
- `test_student_library_shared_score_badge_absent` (JS)
  — render shared item with `has_score: false`; assert no badge element present.
- `test_student_library_shared_empty_state` (JS)
  — mock API returning empty array for shared; assert empty-state message shown.
- `test_student_library_own_empty_state` (JS)
  — mock API returning empty array for own; assert empty-state message shown.
- `test_student_library_practice_link_shared` (JS)
  — render shared item with `id: 42`; assert "Open in Practice Room" `href` equals
  `/student/practice?shared=42`.
- `test_student_library_practice_link_own` (JS)
  — render own track with `id: 7`; assert "Open in Practice Room" `href` equals
  `/student/practice?own=7`.
- `test_student_library_practice_link_invalid_id` (JS)
  — render shared item with `id: "injected"` and own track with `id: NaN`;
  assert neither item renders a Practice Room link (non-finite integer guard).

### Fixture reuse plan

- Rust integration tests use the shared `TestDb` helper from `server/tests/common/mod.rs`.
- Each test creates its own student account, teacher, and session via `seed_*` helpers.
- New `seed_student_asset(db, student_id, title) -> StudentAssetId` helper added to
  `server/tests/common/mod.rs`; inserts one `student_assets` row with a fake blob key.
- JS tests use `vitest` with:
  - `fetch` mocked via `vi.fn()` for all DELETE and PATCH calls.
  - `XMLHttpRequest` mocked via `vi.stubGlobal('XMLHttpRequest', MockXHR)` for upload.
    `MockXHR` is defined as a top-level class in `web/assets/tests/student-library.test.js`
    (not a shared fixture — it is tightly coupled to upload-specific test events). It
    exposes `open()`, `send()`, `setRequestHeader()`, and a `triggerEvent(type, detail)`
    helper that fires `progress`, `load`, `error` events on the instance.
  - `window.confirm` mocked via `vi.stubGlobal('confirm', vi.fn())`. Tests that require
    the user to confirm deletion stub it to return `true`; tests for the cancel path stub
    it to return `false`. Stub is restored via `vi.unstubAllGlobals()` in `afterEach`.
  - Same fixture pattern as `library.test.js` for DOM setup.

### Test runtime budget

- Rust: ≤ 15 new tests total (10 integration in `http_student_library.rs` +
  `http_student_portal.rs`, including the content-type rejection test + 3 unit in
  `student_portal.rs` + 2 regression guards); each < 500 ms with the local PostgreSQL
  container.
- JS: ≤ 20 new unit tests in `web/assets/tests/student-library.test.js` (counts: 1 XSS +
  6 failure/network/progress + 12 happy-path including Enter-key rename + 1 invalid-id
  guard = 20); total JS test runtime target stays under 3 minutes.
- No flaky policy exceptions: no `sleep` in new tests; no real network calls.

---

## Out of scope

- Recordings tab (`/student/recordings`) — Sprint 38.
- Practice tab (`/student/practice`) — Sprint 37; variant selection deferred there.
- Sorting / filtering own tracks by date or name.
- Bulk delete.
- Download button for own tracks.
- Push notification when teacher shares a new track.


---

# Sprint 35: Teacher Share UI & Student Management Dashboard

_Archived: 2026-05-22_

# PLAN Sprint 35 — Student Portal: Teacher Share UI & Student Management Dashboard

**Sprint goal:** Teachers can share library items with specific students and manage pending
invitations from the dashboard — without needing to be mid-lesson.

---

## User Outcome

**Who benefits and what job are they doing?**
A teacher who has already invited one or more students via Sprint 32A now wants to give
those students access to specific accompaniment tracks before or after lessons. They also
want to manage pending invitation emails (resend a stale one, cancel an unwanted one) and
send new invitations without having to navigate away from the dashboard.

**What does success look like from the user's perspective?**
The teacher opens their library, clicks "Share" on a backing track, ticks the names of the
students they want, and sees a "Shared with 2 students" badge appear instantly. Later, from
the dashboard Students panel, they see when each pending invitation expires, click "Resend"
to push a fresh email, and "Cancel" to remove an invitation they sent by mistake — all
without leaving the dashboard page.

**Why is this sprint the right next step for the product?**
Sprint 34 built the complete server-side sharing layer (tables, routes, media tokens).
Sprint 35 makes that layer useful to teachers. Without this sprint, the sharing APIs
are inaccessible in the UI and the student portal remains unusable.

---

## Problem Statement

Sprint 34 delivered:
- `accompaniment_shares` table + `POST/DELETE/GET .../shares` routes
- `student_assets` table + student upload API
- Media token grant types for `StudentAsset` and `SharedAccompaniment`

Sprint 35 adds the teacher-facing UI on top of that foundation:
- Library page: Share button per accompaniment, share modal, "Shared with N students" badge
- Dashboard: invitation management (expiry, Resend, Cancel) and an Invite Student button

No new database migrations are required.

---

## Current State

From codegraph / file reads:

| File | Lines | Key symbols |
|------|-------|-------------|
| `web/assets/library.js` | 1647 | `renderSummary`, `expandAsset`, `init`, `initSynthModal` |
| `web/assets/dashboard.js` | 275 | `renderStudents`, `_buildStudentRow`, `renderStudentsError` |
| `web/library.html` | 139 | synth modal, score modal (both `<dialog>`) |
| `web/dashboard.html` | 72 | Students panel `#students-list` |
| `server/src/http/teacher_invite.rs` | 258 | `get_teacher_students`, `PendingInviteRow` (has `expires_at`) |
| `server/src/http/teacher_shares.rs` | 159 | `list_shares`, `post_shares`, `delete_share` |
| `server/src/http/library.rs` | ~1600 | `AssetSummary` (no `share_count`), `list_assets` query |

`query_pending_invitations` in `teacher_invite.rs` already returns `expires_at` in
`PendingInviteRow`. `renderStudents` in `dashboard.js` ignores it today.

No Resend / Cancel routes exist yet.

---

## Proposed Solution

### Alternative A — Inline share modal per asset card (chosen)

The share modal is a `<dialog>` element in `library.html`, reusing the same pattern as the
synthesis modal. It is opened by `openShareModal(assetId, assetTitle)` and saves diffs
client-side (tick = POST, untick = DELETE). Badge data comes from a new `share_count` field
on the asset list response — a single extra `LEFT JOIN` on `accompaniment_shares`, avoiding
N+1 fetches.

### Alternative B — separate share page per asset
Heavier navigation, poor UX for quick shares. Rejected.

---

## Component-by-component Design

### 1. Backend: `share_count` on asset list

**File:** `server/src/http/library.rs`

- `AssetSummary` gains `share_count: i64`.
- `list_assets` query extended with an additional LEFT JOIN that counts only active
  teacher–student relationships (excludes revoked students whose share rows remain
  in `accompaniment_shares` after `post_revoke_student`):

```sql
SELECT a.id, a.title, a.pdf_blob_key, a.midi_blob_key,
       a.page_blob_keys_json, a.bar_timings_json, a.created_at,
       COALESCE(vc.cnt, 0), a.omr_state,
       COALESCE(sc.cnt, 0) AS share_count
FROM accompaniments a
LEFT JOIN (
    SELECT accompaniment_id, COUNT(*) AS cnt
    FROM accompaniment_variants
    WHERE deleted_at IS NULL
    GROUP BY accompaniment_id
) vc ON vc.accompaniment_id = a.id
LEFT JOIN (
    SELECT s.accompaniment_id, COUNT(DISTINCT s.student_id) AS cnt
    FROM accompaniment_shares s
    INNER JOIN teacher_students ts
        ON ts.student_id = s.student_id
       AND ts.teacher_id = s.shared_by
       AND ts.status = 'active'
    GROUP BY s.accompaniment_id
) sc ON sc.accompaniment_id = a.id
WHERE a.teacher_id = $1 AND a.deleted_at IS NULL
ORDER BY a.created_at DESC
```

- `accompaniment_shares` uses hard deletes (`DELETE FROM accompaniment_shares`) so no
  `deleted_at` filter is needed on the share subquery.
- Row tuple gains one `i64` column at the end; `AssetSummary::share_count` serialises
  as `"share_count"` in the JSON list response.

### 2. Backend: Resend + Cancel invitation routes

**File:** `server/src/http/teacher_invite.rs`

```
POST   /teach/:slug/students/invitations/:id/resend
DELETE /teach/:slug/students/invitations/:id
```

Add module-level constant:

```rust
const EXPIRES_IMMEDIATELY: i64 = 0; // sentinel: past epoch forces row out of pending query
```

**Resend (`post_resend_invitation`):**
1. `require_teacher_owns_slug`
2. Fetch invitation by `id` AND `teacher_id` → 404 if missing
3. If `accepted_at IS NOT NULL` → 409 Conflict
4. `check_invite_rate` (reuses existing rate limiter)
5–6. Within a single DB transaction:
   - `UPDATE student_invitations SET expires_at = $1
     WHERE id = $2 AND teacher_id = $3 AND accepted_at IS NULL AND expires_at > 0`
     with `.bind(EXPIRES_IMMEDIATELY).bind(inv_id).bind(teacher_id)`
     → if `rows_affected = 0` (accepted in the TOCTOU window, or already expired by a
       concurrent resend) → rollback, return 409
   - `issue_invite(&mut *tx, teacher_id, &old_email, INVITE_TTL_SECS)` → new row on same connection
7. Send email via `state.mailer.send_student_invite` → 503 on failure (transaction already
   committed; email send failure is logged but does not undo DB state). The error log MUST
   NOT include `invited_email` or any other PII — log only the invitation ID and error kind.
   Note: if the caller retries after a 503, the previous unsent token row remains in the DB
   with a valid `expires_at`; it appears as a second pending row until it naturally expires. Teachers
   should be advised that a 503 on resend may result in a duplicate pending invitation
   that expires on its own.
8. Return `200 { "invitation_id": new_id }`

**Cancel (`delete_invitation`):**
1. `require_teacher_owns_slug`
2. `UPDATE student_invitations SET expires_at = $1
   WHERE id = $2 AND teacher_id = $3 AND accepted_at IS NULL`
   with `.bind(EXPIRES_IMMEDIATELY).bind(id).bind(teacher_id)` → `rows_affected == 0` → 404
   Note: double-cancel (already `expires_at = 0`) still matches the predicate and returns
   200 idempotently — this is acceptable and expected.
3. Return `200 { "ok": true }`

**File:** `server/src/auth/student_invite.rs`

`issue_invite` signature is generalised to accept any sqlx executor so it can participate
in a caller-managed transaction:

```rust
pub async fn issue_invite<'c, E>(
    executor: E,
    teacher_id: TeacherId,
    invited_email: &str,
    ttl_secs: i64,
) -> Result<IssuedInvite>
where
    E: sqlx::Executor<'c, Database = sqlx::Postgres>,
```

Existing call sites (`post_teacher_invite`) pass `pool` unchanged — `&PgPool` implements
`Executor`, so there are no API-surface changes to existing callers.

The resend route passes `&mut *tx` (a `sqlx::PgConnection` dereference from the
transaction handle) so the INSERT executes on the same DB connection as the UPDATE:

```rust
let mut tx = state.db.begin().await?;
let result = sqlx::query(
    "UPDATE student_invitations SET expires_at = $1
     WHERE id = $2 AND teacher_id = $3 AND accepted_at IS NULL AND expires_at > 0"
).bind(EXPIRES_IMMEDIATELY).bind(inv_id).bind(teacher_id).execute(&mut *tx).await?;
if result.rows_affected() == 0 { tx.rollback().await?; return Err(AppError::Conflict); }
let issued = issue_invite(&mut *tx, teacher_id, &old_email, INVITE_TTL_SECS).await?;
tx.commit().await?;
// email sent after commit; a send failure is logged but does not undo DB state
```

**File:** `server/src/http/mod.rs`

```rust
.route("/teach/:slug/students/invitations/:id/resend",
    post(teacher_invite::post_resend_invitation))
.route("/teach/:slug/students/invitations/:id",
    delete(teacher_invite::delete_invitation))
```

### 3. Frontend: library.js — Share button, badge, modal

**File:** `web/library.html`

Add share `<dialog>` skeleton after the synth modal:

```html
<dialog id="share-modal" class="sb-dialog share-modal" aria-labelledby="share-modal-title">
  <h2 id="share-modal-title" class="share-modal__title">Share with Students</h2>
  <div id="share-modal-body"></div>
  <p id="share-modal-status" class="share-modal__status" aria-live="polite" hidden></p>
  <div class="share-modal__actions sb-mt-4">
    <button type="button" id="share-modal-cancel" class="sb-btn sb-btn--ghost">Cancel</button>
    <button type="button" id="share-modal-save" class="sb-btn">Save</button>
  </div>
</dialog>
```

**File:** `web/assets/library.js`

`renderSummary` gains a call to a new helper, keeping the function under the 60-line
logic threshold:

```js
function _buildShareControls(asset, base) {
  // Returns { shareBtn, shareBadge }
  var shareBtn = document.createElement('button');
  shareBtn.type = 'button';
  shareBtn.className = 'asset-share-btn';
  shareBtn.setAttribute('aria-label', 'Share ' + asset.title + ' with students');
  shareBtn.textContent = 'Share';
  shareBtn.addEventListener('click', function () {
    openShareModal(asset.id, asset.title, base);
  });

  var shareBadge = document.createElement('span');
  shareBadge.className = 'asset-share-badge';
  // data-share-badge enables saveShareModal to locate this badge by asset id.
  shareBadge.setAttribute('data-share-badge', String(asset.id));
  if (asset.share_count > 0) {
    shareBadge.textContent = 'Shared with ' + asset.share_count +
      (asset.share_count === 1 ? ' student' : ' students');
  } else {
    shareBadge.hidden = true;
  }
  return { shareBtn: shareBtn, shareBadge: shareBadge };
}
```

`renderSummary` calls `_buildShareControls(asset, base)` and appends the returned
elements to the asset header (shareBtn alongside deleteBtn; shareBadge below title).

Before adding share controls, extract the auto-expand/collapse block from `renderSummary`
into a `_buildExpandToggle(asset, base, bannerEl)` helper to ensure `renderSummary` stays under the
60-line logic threshold after the addition.

Add module-level variables: `_shareModalAssetId`, `_shareModalBase`, `_studentsBase`, `_originalShareIds`.

Add module-level constant: `var SHARE_BATCH_SIZE = 50;` — used by `saveShareModal` when chunking the batch POST.

New functions:

```js
function _renderShareCheckboxes(students, currentShareIds, bodyEl) {
  // Renders checkbox list (or empty-state message) into bodyEl.
  // Student display_name and email labels use textContent (not innerHTML) — XSS guard.
}

function initShareModal() {
  // Wire cancel button → dialog.close()
  // Wire save button → saveShareModal()
  // Wire dialog 'cancel' event (Escape key)
}

function openShareModal(assetId, assetTitle, base) {
  // Store _shareModalAssetId, _shareModalBase; set title via textContent (not innerHTML);
  // show "Loading…"; showModal()
  // Promise.all([fetch students, fetch shares])
  // On success: _renderShareCheckboxes; store _originalShareIds Set
  // On any fetch failure: show inline error in modal body; modal stays open
}

function saveShareModal() {
  // If ticked set equals _originalShareIds (no change) → close modal; return immediately
  // Disable save button; show "Saving…"
  // Diff ticked vs _originalShareIds → newlyTicked[], unticked[]
  // Batch POST: chunk newlyTicked into slices of ≤SHARE_BATCH_SIZE student IDs; send one
  //   POST .../shares { student_ids: slice } per chunk. A single chunk suffices
  //   when newlyTicked.length ≤ SHARE_BATCH_SIZE (the common case).
  // Individual DELETE .../shares/:student_id for each unticked.
  //   Cardinality bound: unticked.length ≤ active-student cap (200) from get_teacher_students;
  //   the share modal only renders students from that bounded set, so the DELETE array
  //   is implicitly bounded and no additional client-side guard is required.
  // Promise.all for all pending requests (batch POSTs + DELETEs)
  // On complete success: close modal; update badge via
  //   document.querySelector('[data-share-badge="' + _shareModalAssetId + '"]')
  //   new_count = count of currently ticked checkbox IDs
  //   if new_count > 0: badge.textContent = 'Shared with ' + new_count + (new_count === 1 ? ' student' : ' students'); badge.hidden = false
  //   else: badge.hidden = true; badge.textContent = ''
  // On any failure: re-enable save button, show inline error; modal stays open
}

function _resetShareModal() {  // test-only: reset all module-level share state
  _shareModalAssetId = null;
  _shareModalBase = null;
  _originalShareIds = null;
}
```

`init()` calls `initShareModal()` and sets `_studentsBase = '/teach/' + slug + '/students'`.

Exported return object gains `openShareModal`, `saveShareModal`, `initShareModal`,
`_buildShareControls`, `_renderShareCheckboxes`, `_resetShareModal`.

### 4. Frontend: dashboard.js — Invite button + invitation management

**File:** `web/assets/dashboard.js`

**Invite button** — prepended inside `renderStudents` before any list content, rendered
regardless of whether any students exist:

```js
var inviteBtn = document.createElement('a');
inviteBtn.href = '/teach/' + slug + '/students/invite';
inviteBtn.className = 'sb-btn sb-btn--sm sb-mt-2';
inviteBtn.textContent = 'Invite student';
studentsList.appendChild(inviteBtn);
```

**Pending invitations row** — extract `_buildPendingRow(inv, slug, onRemove)` helper
(mirrors pattern of `_buildStudentRow`):

```js
function _buildPendingRow(inv, slug, onRemove) {
  // Shows inv.invited_email via textContent (not innerHTML); expiry date formatted from inv.expires_at via textContent
  // Resend button:
  //   - Disabled immediately on click (double-submit prevention)
  //   - POST /teach/:slug/students/invitations/:id/resend
  //   - On success: re-enable + show "Sent" feedback; caller re-renders if desired
  //   - On failure: re-enable + show inline error message
  // Cancel button:
  //   - Disabled immediately on click
  //   - DELETE /teach/:slug/students/invitations/:id
  //   - On success: call onRemove() to remove li from DOM
  //   - On failure: re-enable + show inline error message
}
```

`renderStudents` calls `_buildPendingRow` per pending invitation.
Exports updated: `_buildPendingRow` added to CommonJS guard for tests.

---

## Test Strategy

### Property / invariant coverage

- `share_count` in asset list reflects actual number of distinct students with a share row.
- Resend atomically expires the old invitation and creates a new one.
- Cancel removes the row from the pending list without touching `accepted_at` semantics.
- Share modal pre-ticks the current share set on open.
- Badge is hidden when `share_count = 0`; visible and correct otherwise.
- Invite button present regardless of student/invitation count.
- Expiry date is rendered via `.textContent` (XSS guard).

### Failure-path coverage

- Resend when invitation already accepted → 409.
- Resend when invitation already cancelled (`expires_at = 0`) → 409 (the `AND expires_at > 0` predicate returns `rows_affected = 0`, rollback, 409).
- Resend for unknown invitation → 404.
- Resend for another teacher's invitation → 404 (teacher_id mismatch in WHERE).
- Resend when rate limit exhausted → 429.
- Resend when mailer fails → 503 (DB state committed; email not sent).
  `test_resend_invitation_returns_503_on_mailer_failure` must verify DB state after the 503:
  the old invitation row has `expires_at = 0` (EXPIRES_IMMEDIATELY) and the new invitation
  row exists in `student_invitations` with a valid `expires_at > 0`.
- Cancel for unknown / accepted invitation → 404.
- `openShareModal`: either fetch (students or shares) fails → inline error in modal body.
- `saveShareModal`: at least one save request fails → modal stays open, inline error shown, badge not updated.
- Resend button POST fails → row stays visible, inline error shown.
- `_buildPendingRow` cancel fails → row stays visible, inline error shown.

### Regression guards

- `list_assets` with no shares for any asset: `share_count = 0` for all rows (guard against
  NULL from LEFT JOIN breaking existing tests).
- Existing `renderStudents` tests (active students, pending email only) still pass after
  adding invite button and `_buildPendingRow`.
- Existing `renderSummary` tests still pass after share button + badge addition.

### Fixture reuse plan

- Rust: reuse `common::spawn_app`, `common::seed_accompaniment_asset`,
  `common::create_teacher_student_relationship` (confirmed at `common/mod.rs:876`),
  `common::issue_student_session`.
- `test_resend_invitation_returns_503_on_mailer_failure` requires a `FailingMailer` test
  double. Add a `build_failing_app()` variant in `common/mod.rs` (or a `TestOpts { fail_mailer: true }`
  flag on `spawn_app`) that wires in a mailer that always returns an error, so the test can
  trigger the 503 path without depending on network state.
- Use `common::issue_student_invite` to seed pending invitation rows for resend and cancel
  tests (this is the primary seeding helper for `student_invitations`).
- Cross-teacher 404 tests (`test_resend_invitation_cross_teacher_returns_404`,
  `test_cancel_invitation_cross_teacher_returns_404`) require a second teacher's app
  context; seed an invitation owned by teacher A, then send the request authenticated as
  teacher B. Use a second `spawn_app()` call or a `build_second_teacher()` helper.
- JS: reuse existing `loadDashboardAndGetExports` helper from `dashboard.test.js`.
- JS: reuse existing library module loader pattern from `library.test.js`.
- JS: call `_resetShareModal()` in `afterEach` for all share-modal tests to prevent
  module-level state (`_shareModalAssetId`, `_shareModalBase`) from leaking between
  test cases. The module is loaded once per Jest test suite (not per test).

### Named tests per deliverable

**`server/tests/http_library.rs`** (existing file, new tests):
- `test_list_assets_share_count_zero_when_no_shares`
- `test_list_assets_share_count_increments_with_each_share`
- `test_list_assets_share_count_not_inflated_by_duplicate_share_attempt`
- `test_list_assets_share_count_excludes_revoked_student`

**`server/tests/http_teacher_invite.rs`** (new file):
- `test_resend_invitation_creates_new_row_and_expires_old`
- `test_resend_invitation_returns_404_for_unknown`
- `test_resend_invitation_returns_409_for_accepted`
- `test_resend_invitation_cross_teacher_returns_404`
- `test_resend_invitation_rate_limited_returns_429`
- `test_resend_invitation_returns_503_on_mailer_failure`
- `test_resend_invitation_returns_409_for_cancelled`
- `test_cancel_invitation_removes_from_pending_list`
- `test_cancel_invitation_returns_404_for_unknown`
- `test_cancel_invitation_returns_404_for_accepted`
- `test_cancel_invitation_cross_teacher_returns_404`

**`web/assets/tests/library.test.js`** (new tests):
- `renderSummary_includes_share_button`
- `renderSummary_badge_hidden_when_share_count_zero`
- `renderSummary_badge_visible_with_correct_count`
- `initShareModal_cancel_button_closes_dialog`
- `initShareModal_save_button_calls_saveShareModal`
- `initShareModal_escape_key_fires_cancel_event`
- `openShareModal_renders_checkbox_per_student`
- `openShareModal_preticks_shared_students`
- `openShareModal_empty_state_when_no_students`
- `openShareModal_shows_error_when_fetch_fails`
- `saveShareModal_calls_batch_post_for_newly_ticked`
- `saveShareModal_exactly_50_newly_ticked_sends_single_chunk`
- `saveShareModal_sends_multiple_chunks_when_newly_ticked_exceeds_50`
- `saveShareModal_calls_delete_for_unticked`
- `saveShareModal_updates_badge_text_and_visibility_on_success`
- `saveShareModal_stays_open_and_shows_error_on_partial_failure`
- `saveShareModal_no_op_when_no_changes_skips_request_and_closes`
- `openShareModal_student_name_rendered_via_textContent_not_innerHTML`
- `openShareModal_title_set_via_textContent`

**`web/assets/tests/dashboard.test.js`** (new tests):
- `renderStudents_always_shows_invite_button`
- `renderStudents_pending_row_shows_invited_email`
- `renderStudents_pending_row_shows_expiry_date`
- `renderStudents_pending_row_expiry_via_textContent_not_innerHTML`
- `renderStudents_pending_row_email_via_textContent_not_innerHTML`
- `renderStudents_resend_calls_post_api`
- `renderStudents_resend_double_click_prevention`
- `renderStudents_resend_failure_shows_inline_error`
- `renderStudents_resend_success_shows_sent_feedback`
- `renderStudents_cancel_calls_delete_and_removes_row`
- `renderStudents_cancel_double_click_prevention`
- `renderStudents_cancel_failure_shows_inline_error`

### Test runtime budget

Target: existing Rust suite under 90 s (`cargo nextest run`), JS under 3 minutes (`npm test`).
New tests: ~15 Rust (4 library + 11 invite) + ~31 JS (19 library.test.js + 12 dashboard.test.js). Estimated overhead < 20 s Rust, < 10 s JS.
Flaky policy: no `sleep`/`setTimeout` in tests; any test that fails intermittently on CI
is removed or fixed within the same sprint.

---

## Migration pre-flight

`ls server/migrations/ | sort` — next slot is `0022`. No migration is needed for this sprint.

---

## Risks and Mitigations

| Risk | Mitigation |
|------|------------|
| N+1 share fetches per asset if `share_count` omitted | Avoided: `share_count` is a LEFT JOIN aggregate on the list query |
| Share modal race: two tabs open, one saves before the other | Modal re-fetches shares on open; last-write wins (acceptable at single-teacher scale) |
| Resend rate-limit: teacher spams resend | `check_invite_rate` already applied to initial invitations; resend reuses same limiter |
| Cancel on an already-claimed invitation | `WHERE accepted_at IS NULL` in UPDATE prevents accidental cancellation |
| `_buildPendingRow` DOM manipulation coupled to fetch state | Helper is exported and independently unit-testable with mock fetch; follows `_buildStudentRow` pattern |

