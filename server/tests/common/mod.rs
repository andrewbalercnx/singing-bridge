// File: server/tests/common/mod.rs
// Purpose: Shared test harness — spawn_app, dev-mail reader, WS client, TestOpts config overrides.
// Role: Keep integration-test bodies short and behaviour-focused. TestOpts allows per-test config
//       overrides (e.g. accomp_upload_max_bytes) without spawning a full production config.
// Last updated: Sprint 36 (2026-05-22) -- FailingMailer + mailer override; seed_student_asset uses time crate

#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

static DB_COUNTER: AtomicU64 = AtomicU64::new(0);
static TEMPLATE_DB: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

use dashmap::DashMap;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use argon2::Params;
/// A Mailer implementation that always returns an error. Injected via TestOpts::mailer to test
/// 503 paths and verify that transaction commits happen before the mailer is called.
pub struct FailingMailer;

#[async_trait::async_trait]
impl singing_bridge_server::auth::mailer::Mailer for FailingMailer {
    async fn send_magic_link(&self, _: &str, _: &url::Url) -> Result<(), singing_bridge_server::auth::mailer::MailerError> {
        Err(singing_bridge_server::auth::mailer::MailerError::Io(std::io::Error::other("test: mailer fail")))
    }
    async fn send_recording_link(&self, _: &str, _: &url::Url) -> Result<(), singing_bridge_server::auth::mailer::MailerError> {
        Err(singing_bridge_server::auth::mailer::MailerError::Io(std::io::Error::other("test: mailer fail")))
    }
    async fn send_token_disabled_notification(&self, _: &str, _: &url::Url) -> Result<(), singing_bridge_server::auth::mailer::MailerError> {
        Err(singing_bridge_server::auth::mailer::MailerError::Io(std::io::Error::other("test: mailer fail")))
    }
    async fn send_student_invite(&self, _: &str, _: &url::Url) -> Result<(), singing_bridge_server::auth::mailer::MailerError> {
        Err(singing_bridge_server::auth::mailer::MailerError::Io(std::io::Error::other("test: mailer fail")))
    }
    async fn send_student_login(&self, _: &str, _: &url::Url) -> Result<(), singing_bridge_server::auth::mailer::MailerError> {
        Err(singing_bridge_server::auth::mailer::MailerError::Io(std::io::Error::other("test: mailer fail")))
    }
}

use singing_bridge_server::{
    auth::{
        mailer::{DevMailer, Mailer},
        password::hash_password_with_params,
    },
    blob::{BlobStore, DevBlobStore},
    config::Config,
    db::{init_pool, run_migrations},
    http::{media_token::MediaTokenStore, router},
    sidecar::SidecarClient,
    state::AppState,
};
use sqlx::postgres::PgPoolOptions;
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;
use url::Url;

pub struct TestApp {
    pub addr: SocketAddr,
    pub base_url: Url,
    pub mail_dir: TempDir,
    pub blob_dir: TempDir,
    pub shutdown: CancellationToken,
    /// Wrapped in Option so Drop can take it (abort) without moving out of the struct.
    server_handle: Option<tokio::task::JoinHandle<()>>,
    pub state: Arc<AppState>,
    pub client: reqwest::Client,
    pub db_name: String,
    pub admin_url: String,
    /// Set to true by explicit `shutdown()` so the Drop impl skips double-cleanup.
    db_dropped: Arc<AtomicBool>,
}

/// Panic-safe cleanup: if the test panics before calling `shutdown()`, Drop
/// cancels the server and drops the per-test database via a dedicated runtime.
impl Drop for TestApp {
    fn drop(&mut self) {
        self.shutdown.cancel();
        if let Some(h) = self.server_handle.take() {
            h.abort();
        }
        if self.db_dropped.compare_exchange(
            false, true, Ordering::AcqRel, Ordering::Acquire,
        ).is_ok() {
            let db_name = self.db_name.clone();
            let admin_url = self.admin_url.clone();
            let pool = self.state.db.clone();
            // Do NOT call pool.close().await — same cross-runtime deadlock risk as
            // TestDb::Drop. DROP WITH (FORCE) terminates connections server-side.
            let _ = pool; // drop the pool reference; actual cleanup via FORCE below
            std::thread::spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("TestApp Drop runtime")
                    .block_on(async move {
                        if let Ok(admin) = PgPoolOptions::new()
                            .max_connections(1)
                            .connect(&admin_url)
                            .await
                        {
                            let _ = sqlx::query(
                                &format!("DROP DATABASE \"{db_name}\" WITH (FORCE)"),
                            )
                            .execute(&admin)
                            .await;
                            admin.close().await;
                        }
                    });
            })
            .join()
            .ok();
        }
    }
}

pub struct TestOpts {
    pub lobby_cap_per_room: usize,
    pub max_active_rooms: usize,
    pub signup_rate_limit_per_email: usize,
    pub signup_rate_limit_per_ip: usize,
    pub dev: bool,
    /// Override the static file directory (defaults to the workspace `web/`).
    pub static_dir: Option<std::path::PathBuf>,
    /// Override blob store (defaults to a temp-dir DevBlobStore).
    pub blob: Option<Arc<dyn BlobStore>>,
    /// Enable the magic-link password-reset escape hatch (default: false).
    pub password_reset_enabled: bool,
    /// Login rate-limit settings (default: very high to avoid interfering).
    pub login_ip_max_attempts: u32,
    pub login_account_max_failures: u32,
    /// Override sidecar base URL (defaults to config dev_default: 127.0.0.1:5050).
    pub sidecar_url: Option<url::Url>,
    /// Override test-peer subprocess command (default: real python3; use "echo" in tests).
    pub test_peer_script: Option<String>,
    /// Disable test-peer routes (default: enabled in dev_default).
    pub test_peer: Option<bool>,
    /// Override library asset upload cap (default: config dev_default = 50 MB).
    /// Use a small value in tests that need to exercise the size-limit gate without
    /// actually sending large bodies.
    pub accomp_upload_max_bytes: Option<u64>,
    /// Override student library upload cap (default: 100 MB).
    /// Use a small value in tests that need to exercise the student upload size-limit gate.
    pub student_upload_max_bytes: Option<u64>,
    /// Override OMR worker poll interval (ms). Default 5 ms in tests that need worker to tick fast.
    pub omr_poll_interval_ms: Option<u64>,
    /// Override OMR reaper timeout (ms). Default 200 ms in reaper boundary tests.
    pub omr_running_timeout_ms: Option<u64>,
    /// Trust `CF-Connecting-IP` as the peer IP (default: false — socket address used).
    pub trust_forwarded_for: bool,
    /// Override the mailer (defaults to DevMailer). Use FailingMailer to test 503 paths.
    pub mailer: Option<Arc<dyn singing_bridge_server::auth::mailer::Mailer>>,
}

impl Default for TestOpts {
    fn default() -> Self {
        Self {
            lobby_cap_per_room: 32,
            max_active_rooms: 1024,
            signup_rate_limit_per_email: 999_999,
            signup_rate_limit_per_ip: 999_999,
            dev: true,
            static_dir: None,
            blob: None,
            password_reset_enabled: false,
            login_ip_max_attempts: 999_999,
            login_account_max_failures: 999_999,
            sidecar_url: None,
            test_peer_script: Some("echo".to_string()),
            test_peer: None,
            accomp_upload_max_bytes: None,
            student_upload_max_bytes: None,
            omr_poll_interval_ms: None,
            omr_running_timeout_ms: None,
            trust_forwarded_for: false,
            mailer: None,
        }
    }
}

/// Fingerprint of all embedded migrations — used as part of the template DB name so
/// that a schema change automatically produces a new template without invalidating old ones.
fn migration_fingerprint() -> u64 {
    sqlx::migrate!("./migrations")
        .migrations
        .iter()
        .fold(0u64, |acc, m| {
            let csum = m.checksum.iter().copied()
                .fold(0u64, |a, b| a.wrapping_mul(257).wrapping_add(b as u64));
            acc.wrapping_add(m.version as u64).wrapping_add(csum)
        })
}

/// Return (or lazily create) the shared template database with all migrations applied.
///
/// The template name encodes the migration fingerprint, so a changed schema creates a
/// new template automatically.  A PostgreSQL session-level advisory lock coordinates
/// across concurrent nextest processes: only the first creates+migrates the template;
/// others wait, then see it exists and skip — crucially without connecting to it.
/// Avoiding a connection to the template when it already exists is what prevents the
/// deadlock where spawn_app_with's `CREATE DATABASE … TEMPLATE` (which locks the
/// template for new connections during the copy) races with a migration-check connection.
async fn ensure_template_db(admin_url: &str) -> String {
    if let Some(name) = TEMPLATE_DB.lock().unwrap().as_ref() {
        return name.clone();
    }
    let admin_url = admin_url.to_string();
    tokio::task::spawn_blocking(move || {
        let mut guard = TEMPLATE_DB.lock().unwrap();
        if let Some(name) = guard.as_ref() {
            return name.clone();
        }
        let fp = migration_fingerprint();
        let name = format!("singing_bridge_test_template_{fp:016x}");
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("template DB init runtime");
        rt.block_on(async {
            let admin = PgPoolOptions::new()
                .max_connections(1)
                .connect(&admin_url)
                .await
                .expect("template: connect admin");
            // Advisory lock serialises template creation across all concurrent processes.
            // Session-level: released automatically when admin connection closes.
            sqlx::query("SELECT pg_advisory_lock(9876543210)")
                .execute(&admin)
                .await
                .expect("template: advisory lock");
            let (exists,): (bool,) = sqlx::query_as(
                "SELECT EXISTS(SELECT 1 FROM pg_database WHERE datname = $1)"
            )
            .bind(&name)
            .fetch_one(&admin)
            .await
            .expect("template: check exists");
            if !exists {
                // First process: create + migrate. The fingerprint in the name guarantees
                // this template is fully migrated — no process ever connects to it again
                // for migration checks, eliminating the CREATE DATABASE … TEMPLATE deadlock.
                sqlx::query(&format!("CREATE DATABASE \"{name}\""))
                    .execute(&admin)
                    .await
                    .expect("template: create");
                let db_url = match Url::parse(&admin_url) {
                    Ok(mut u) => { u.set_path(&format!("/{name}")); u.to_string() }
                    Err(_) => match admin_url.rfind('/') {
                        Some(idx) => format!("{}/{}", &admin_url[..idx], name),
                        None => format!("{}/{}", admin_url, name),
                    },
                };
                run_migrations(&db_url).await.expect("template: run_migrations");
            }
            // Closing admin releases the advisory lock.
            admin.close().await;
        });
        *guard = Some(name.clone());
        name
    })
    .await
    .expect("ensure_template_db")
}

pub async fn spawn_app() -> TestApp {
    spawn_app_with(TestOpts::default()).await
}

/// Search upward from the current working directory for the workspace-root
/// `web/` directory. Used by the test harness — kept tiny so `spawn_app_with`
/// stays focused on wiring.
fn locate_web_dir() -> std::path::PathBuf {
    let mut probe = std::env::current_dir().expect("cwd");
    loop {
        let candidate = probe.join("web").join("teacher.html");
        if candidate.exists() {
            return probe.join("web");
        }
        if !probe.pop() {
            panic!("could not locate web/ dir from {:?}", std::env::current_dir());
        }
    }
}

pub async fn spawn_app_with(opts: TestOpts) -> TestApp {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = Url::parse(&format!("http://{addr}")).unwrap();
    let mail_dir = tempfile::tempdir().unwrap();

    // Create a unique per-test PostgreSQL database from the per-process template
    // (migrations already applied — no per-test migration overhead).
    let admin_url = std::env::var("DATABASE_TEST_URL")
        .expect("DATABASE_TEST_URL must be set for integration tests");
    let template = ensure_template_db(&admin_url).await;
    let n = DB_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let db_name = format!("singing_bridge_test_{pid}_{n}");

    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&admin_url)
        .await
        .expect("connect admin pool");
    // WITH (FORCE) terminates stale connections from a previous run on the same machine/PID.
    let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS \"{db_name}\" WITH (FORCE)"))
        .execute(&admin)
        .await;
    sqlx::query(&format!(
        "CREATE DATABASE \"{db_name}\" TEMPLATE \"{template}\""
    ))
    .execute(&admin)
    .await
    .expect("create test database from template");
    admin.close().await;

    let db_url = match Url::parse(&admin_url) {
        Ok(mut u) => {
            u.set_path(&format!("/{db_name}"));
            u.to_string()
        }
        Err(_) => match admin_url.rfind('/') {
            Some(idx) => format!("{}/{}", &admin_url[..idx], db_name),
            None => format!("{}/{}", admin_url, db_name),
        },
    };

    let mut config = Config::dev_default();
    config.bind = addr;
    config.base_url = base_url.clone();
    config.db_url = db_url.clone();
    config.dev_mail_dir = mail_dir.path().to_path_buf();
    config.static_dir = opts.static_dir.unwrap_or_else(locate_web_dir);
    config.lobby_cap_per_room = opts.lobby_cap_per_room;
    config.max_active_rooms = opts.max_active_rooms;
    config.signup_rate_limit_per_email = opts.signup_rate_limit_per_email;
    config.signup_rate_limit_per_ip = opts.signup_rate_limit_per_ip;
    config.dev = opts.dev;
    config.password_reset_enabled = opts.password_reset_enabled;
    config.login_ip_max_attempts = opts.login_ip_max_attempts;
    config.login_account_max_failures = opts.login_account_max_failures;
    if let Some(url) = opts.sidecar_url {
        config.sidecar_url = url;
    }
    if let Some(script) = opts.test_peer_script {
        config.test_peer_script = Some(script);
    }
    if let Some(tp) = opts.test_peer {
        config.test_peer = tp;
    }
    if let Some(cap) = opts.accomp_upload_max_bytes {
        config.accomp_upload_max_bytes = cap;
    }
    if let Some(cap) = opts.student_upload_max_bytes {
        config.student_upload_max_bytes = cap;
    }
    if let Some(ms) = opts.omr_poll_interval_ms {
        config.omr_poll_interval_ms = ms;
    }
    if let Some(ms) = opts.omr_running_timeout_ms {
        config.omr_running_timeout_ms = ms;
    }
    config.trust_forwarded_for = opts.trust_forwarded_for;

    let pool = init_pool(&db_url).await.unwrap();
    let mailer: Arc<dyn Mailer> = match opts.mailer {
        Some(m) => m,
        None => Arc::new(DevMailer::new(&config.dev_mail_dir).await.unwrap()),
    };
    let blob_dir = tempfile::tempdir().unwrap();
    let blob: Arc<dyn BlobStore> = match opts.blob {
        Some(b) => b,
        None => Arc::new(DevBlobStore::new(blob_dir.path()).await.unwrap()),
    };
    let shutdown = CancellationToken::new();

    let ws_join_rate_limits = std::sync::Arc::new(DashMap::new());
    let sweeper_shutdown = shutdown.clone();
    let sweeper_map = std::sync::Arc::clone(&ws_join_rate_limits);
    let ws_join_rate_sweeper = tokio::spawn(async move {
        sweeper_shutdown.cancelled().await;
        drop(sweeper_map);
    });
    let sidecar = Arc::new(SidecarClient::new(
        config.sidecar_url.clone(),
        config.sidecar_secret.clone(),
    ));
    let media_tokens = Arc::new(MediaTokenStore::new());

    let state = Arc::new(AppState {
        db: pool,
        config: config.clone(),
        mailer,
        blob,
        sidecar,
        media_tokens,
        omr_worker_handle: std::sync::OnceLock::new(),
        rooms: DashMap::new(),
        active_rooms: std::sync::atomic::AtomicUsize::new(0),
        shutdown: shutdown.clone(),
        ws_join_rate_limits,
        ws_join_rate_sweeper,
        turn_cred_rate_limits: std::sync::Arc::new(DashMap::new()),
        session_log_pepper: None,
        #[cfg(debug_assertions)]
        active_bots: std::sync::Arc::new(DashMap::new()),
        #[cfg(debug_assertions)]
        token_store: std::sync::Arc::new(singing_bridge_server::http::test_peer::TokenStore::new()),
    });

    let app = router(state.clone()).into_make_service_with_connect_info::<SocketAddr>();

    let (ready_tx, ready_rx) = oneshot::channel();
    let shutdown_for_task = shutdown.clone();
    let server_handle = tokio::spawn(async move {
        let _ = ready_tx.send(());
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                shutdown_for_task.cancelled().await;
            })
            .await;
    });
    let _ = ready_rx.await;

    let client = reqwest::Client::builder()
        .cookie_store(true)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    TestApp {
        addr,
        base_url,
        mail_dir,
        blob_dir,
        shutdown,
        server_handle: Some(server_handle),
        state,
        client,
        db_name,
        admin_url,
        db_dropped: Arc::new(AtomicBool::new(false)),
    }
}

impl TestApp {
    pub fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path.trim_start_matches('/'))
    }

    pub async fn get_html(
        &self,
        path: &str,
        cookie: Option<&str>,
    ) -> (reqwest::StatusCode, reqwest::header::HeaderMap, String) {
        let client = reqwest::Client::builder()
            .cookie_store(false)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let mut req = client.get(self.url(path));
        if let Some(c) = cookie {
            req = req.header("cookie", format!("sb_session={c}"));
        }
        let r = req.send().await.unwrap();
        let status = r.status();
        let headers = r.headers().clone();
        let body = r.text().await.unwrap_or_default();
        (status, headers, body)
    }

    /// Cheap Argon2 params used by all test fixtures — never in production.
    pub fn cheap_params() -> Params {
        Params::new(8, 1, 1, None).expect("valid cheap params")
    }

    /// Register a teacher via POST /auth/register using cheap Argon2 params
    /// injected directly into the DB, bypassing production hash cost.
    /// Returns the session cookie value.
    pub async fn register_teacher(&self, email: &str, slug: &str, password: &str) -> String {
        let hash = hash_password_with_params(password, Self::cheap_params())
            .expect("cheap hash");
        let created = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let (tid,): (i64,) = sqlx::query_as(
            "INSERT INTO teachers (email, slug, created_at, password_hash) VALUES ($1, $2, $3, $4) RETURNING id",
        )
        .bind(email)
        .bind(slug)
        .bind(created)
        .bind(&hash)
        .fetch_one(&self.state.db)
        .await
        .expect("insert teacher");
        let cookie = singing_bridge_server::auth::issue_session_cookie(
            &self.state.db,
            tid,
            self.state.config.session_ttl_secs,
        )
        .await
        .expect("issue session");
        cookie
    }

    /// Insert a teacher row with no password_hash (NULL). Used to test the
    /// NULL-hash login branch. Returns the teacher id.
    pub async fn insert_teacher_no_password(&self, email: &str, slug: &str) -> i64 {
        let created = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let (tid,): (i64,) = sqlx::query_as(
            "INSERT INTO teachers (email, slug, created_at) VALUES ($1, $2, $3) RETURNING id",
        )
        .bind(email)
        .bind(slug)
        .bind(created)
        .fetch_one(&self.state.db)
        .await
        .expect("insert teacher no password");
        tid
    }

    /// Insert a student + session_event row directly via SQL (no WS calls).
    pub async fn make_session_event(
        &self,
        teacher_id: i64,
        email: &str,
        started_at: i64,
        ended_at: Option<i64>,
    ) -> i64 {
        // Upsert student.
        sqlx::query(
            "INSERT INTO students (teacher_id, email, first_seen_at) VALUES ($1, lower($2), $3) ON CONFLICT DO NOTHING",
        )
        .bind(teacher_id)
        .bind(email)
        .bind(started_at)
        .execute(&self.state.db)
        .await
        .expect("upsert student");
        let (student_id,): (i64,) =
            sqlx::query_as("SELECT id FROM students WHERE teacher_id = $1 AND email = lower($2)")
                .bind(teacher_id)
                .bind(email)
                .fetch_one(&self.state.db)
                .await
                .expect("select student");

        let duration = ended_at.map(|e| (e - started_at).max(0));
        let ended_reason = ended_at.map(|_| "hangup");
        let (event_id,): (i64,) = sqlx::query_as(
            "INSERT INTO session_events (teacher_id, student_id, started_at, ended_at, duration_secs, ended_reason) \
             VALUES ($1, $2, $3, $4, $5, $6) RETURNING id",
        )
        .bind(teacher_id)
        .bind(student_id)
        .bind(started_at)
        .bind(ended_at)
        .bind(duration)
        .bind(ended_reason)
        .fetch_one(&self.state.db)
        .await
        .expect("insert session event");
        event_id
    }

    /// Legacy helper — delegates to register_teacher with a fixed password.
    /// All existing tests continue working; new tests should call register_teacher directly.
    pub async fn signup_teacher(&self, email: &str, slug: &str) -> String {
        self.register_teacher(email, slug, "test-passphrase-12").await
    }

    pub async fn signup(&self, email: &str, slug: &str) -> reqwest::Response {
        self.client
            .post(self.url("/auth/register"))
            .json(&serde_json::json!({"email": email, "slug": slug, "password": "test-passphrase-12"}))
            .send()
            .await
            .unwrap()
    }

    pub async fn latest_magic_link(&self, email: &str) -> Url {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(email.to_ascii_lowercase().as_bytes());
        let name = hex::encode(h.finalize());
        let path = self.mail_dir.path().join(format!("{name}.jsonl"));
        for _ in 0..20 {
            if path.exists() {
                let text = tokio::fs::read_to_string(&path).await.unwrap();
                let last = text.trim().lines().last().unwrap();
                #[derive(Deserialize)]
                struct Entry {
                    url: String,
                }
                let e: Entry = serde_json::from_str(last).unwrap();
                return Url::parse(&e.url).unwrap();
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        panic!("no magic link written");
    }

    pub async fn open_ws(
        &self,
        cookie: Option<&str>,
        origin: Option<&str>,
    ) -> tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    > {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let url = format!("ws://{}/ws", self.addr);
        let mut req = url.into_client_request().unwrap();
        let origin = origin
            .map(|s| s.to_string())
            .unwrap_or_else(|| self.base_url.origin().ascii_serialization());
        req.headers_mut().insert(
            reqwest::header::ORIGIN,
            origin.parse().unwrap(),
        );
        if let Some(c) = cookie {
            req.headers_mut().insert(
                reqwest::header::COOKIE,
                format!("sb_session={c}").parse().unwrap(),
            );
        }
        let (ws, _resp) = tokio_tungstenite::connect_async(req).await.unwrap();
        ws
    }

    /// Seed an accompaniment row's OMR state directly via SQL (bypasses HTTP for unit-test clarity).
    /// `timestamp_offset_ms` shifts the relevant timestamp (omr_queued_at for `queued`,
    /// omr_started_at for `running`) relative to NOW() (negative = in the past).
    pub async fn seed_omr_state(
        &self,
        asset_id: i64,
        state: &str,
        timestamp_offset_ms: i64,
    ) {
        let now = ::time::OffsetDateTime::now_utc();
        let ts = now + ::time::Duration::milliseconds(timestamp_offset_ms);
        match state {
            "queued" => {
                sqlx::query(
                    "UPDATE accompaniments SET omr_state = 'queued', omr_queued_at = $1, omr_error = NULL WHERE id = $2",
                )
                .bind(ts)
                .bind(asset_id)
                .execute(&self.state.db)
                .await
                .expect("seed_omr_state: queued");
            }
            "running" => {
                sqlx::query(
                    "UPDATE accompaniments SET omr_state = 'running', omr_started_at = $1 WHERE id = $2",
                )
                .bind(ts)
                .bind(asset_id)
                .execute(&self.state.db)
                .await
                .expect("seed_omr_state: running");
            }
            "failed" => {
                sqlx::query(
                    "UPDATE accompaniments SET omr_state = 'failed', omr_finished_at = NOW(), omr_error = 'seeded failure' WHERE id = $1",
                )
                .bind(asset_id)
                .execute(&self.state.db)
                .await
                .expect("seed_omr_state: failed");
            }
            other => panic!("seed_omr_state: unsupported state '{other}'"),
        }
    }

    /// Run exactly one OMR worker tick against the live test DB.
    /// Use in place of spawning the worker loop to avoid timing-dependent tests.
    pub async fn run_one_worker_tick(&self) {
        singing_bridge_server::omr_worker::tick_once(&self.state)
            .await
            .expect("tick_once");
    }

    /// Full teardown: stop the server, close the pool, and drop the per-test database.
    /// Safe to call explicitly; the Drop impl is the panic-safe fallback and skips
    /// double-cleanup when `shutdown()` has already run.
    pub async fn shutdown(mut self) {
        // Mark as done before async work so that when `self` is consumed at the
        // end of this function and Drop runs, it sees db_dropped = true and skips.
        self.db_dropped.store(true, Ordering::Release);
        self.shutdown.cancel();
        if let Some(h) = self.server_handle.take() {
            let _ = tokio::time::timeout(Duration::from_secs(3), h).await;
        }
        self.state.db.close().await;
        let admin_url = self.admin_url.clone();
        let db_name = self.db_name.clone();
        if let Ok(admin) = PgPoolOptions::new()
            .max_connections(1)
            .connect(&admin_url)
            .await
        {
            let _ = sqlx::query(&format!("DROP DATABASE \"{db_name}\" WITH (FORCE)"))
                .execute(&admin)
                .await;
            admin.close().await;
        }
    }
}

pub type Ws = tokio_tungstenite::WebSocketStream<
    tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
>;

/// A teacher with a signed-in session cookie and their room slug.
pub struct TeacherFixture {
    pub email: String,
    pub slug: String,
    pub cookie: String,
}

/// Sign up two teachers in the given app and return their fixtures.
/// Useful for cross-teacher authorization tests.
pub async fn make_two_teachers(app: &TestApp) -> (TeacherFixture, TeacherFixture) {
    let cookie_a = app.signup_teacher("teacher_a@test.com", "room-a").await;
    let cookie_b = app.signup_teacher("teacher_b@test.com", "room-b").await;
    (
        TeacherFixture {
            email: "teacher_a@test.com".into(),
            slug: "room-a".into(),
            cookie: cookie_a,
        },
        TeacherFixture {
            email: "teacher_b@test.com".into(),
            slug: "room-b".into(),
            cookie: cookie_b,
        },
    )
}

/// Seed fixture data for WS accompaniment tests.
pub struct AccompanimentFixture {
    pub asset_id: i64,
    pub variant_id: i64,
    pub wav_blob_key: String,
    pub page_blob_key: String,
}

/// Insert an accompaniment + variant into the DB and write stub blobs.
/// Returns IDs and blob keys for use in WS tests.
pub async fn seed_accompaniment_asset(app: &TestApp, teacher_id: i64) -> AccompanimentFixture {
    let wav_blob_key = format!("wav-test-{teacher_id}");
    let page_blob_key = format!("page-test-{teacher_id}");

    // Write stub blobs so the media endpoint can serve them.
    let wav_data: &'static [u8] = b"RIFF\x00\x00\x00\x00WAVEfake";
    let page_data: &'static [u8] = b"PNG_FAKE";
    app.state
        .blob
        .put(&wav_blob_key, Box::pin(std::io::Cursor::new(wav_data)))
        .await
        .expect("put wav blob");
    app.state
        .blob
        .put(&page_blob_key, Box::pin(std::io::Cursor::new(page_data)))
        .await
        .expect("put page blob");

    let page_blob_keys_json = serde_json::to_string(&[&page_blob_key]).unwrap();
    let bar_coords_json = serde_json::to_string(&serde_json::json!([
        {"bar": 1, "page": 0, "x_frac": 0.1, "y_frac": 0.2, "w_frac": 0.5, "h_frac": 0.1},
        {"bar": 2, "page": 0, "x_frac": 0.1, "y_frac": 0.4, "w_frac": 0.5, "h_frac": 0.1},
    ])).unwrap();
    let bar_timings_json = serde_json::to_string(&serde_json::json!([
        {"bar": 1, "time_s": 0.0},
        {"bar": 2, "time_s": 2.0},
    ])).unwrap();

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;

    // Single CTE inserts accompaniment + variant in one round-trip.
    let (asset_id, variant_id): (i64, i64) = sqlx::query_as(
        "WITH acc AS (
             INSERT INTO accompaniments
                 (teacher_id, title, page_blob_keys_json, bar_coords_json, bar_timings_json, created_at)
             VALUES ($1, 'Test Asset', $2, $3, $4, $5)
             RETURNING id
         )
         INSERT INTO accompaniment_variants
             (accompaniment_id, label, wav_blob_key, tempo_pct, transpose_semitones, respect_repeats, created_at)
         SELECT id, 'Normal', $6, 100, 0, 0, $7 FROM acc
         RETURNING accompaniment_id, id",
    )
    .bind(teacher_id)
    .bind(&page_blob_keys_json)
    .bind(&bar_coords_json)
    .bind(&bar_timings_json)
    .bind(now)
    .bind(&wav_blob_key)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .expect("insert accompaniment + variant");

    AccompanimentFixture { asset_id, variant_id, wav_blob_key, page_blob_key }
}

/// Establish a teacher+student session. Returns (teacher_ws, student_ws, teacher_id).
pub async fn make_session(
    app: &TestApp,
    slug: &str,
    cookie: &str,
) -> (Ws, Ws) {
    let mut teacher = app.open_ws(Some(cookie), None).await;
    send_ws(&mut teacher, &serde_json::json!({"type":"lobby_watch","slug":slug})).await;
    let lobby_init = recv_json(&mut teacher).await;
    assert_eq!(lobby_init["type"], "lobby_state", "expected initial lobby_state");

    let mut student = app.open_ws(None, None).await;
    send_ws(&mut student, &serde_json::json!({
        "type":"lobby_join","slug":slug,
        "email":"s@test.example","browser":"F/1","device_class":"desktop"
    })).await;

    let update = recv_json(&mut teacher).await;
    assert_eq!(update["type"], "lobby_state", "expected lobby_state with student");
    let entry_id = update["entries"][0]["id"].as_str().unwrap().to_string();
    send_ws(&mut teacher, &serde_json::json!({"type":"lobby_admit","slug":slug,"entry_id":entry_id})).await;

    let admitted = recv_json(&mut student).await;
    assert_eq!(admitted["type"], "admitted", "expected admitted for student");
    let pc_student = recv_json(&mut student).await;
    assert_eq!(pc_student["type"], "peer_connected", "expected peer_connected for student");
    let pc_teacher = recv_json(&mut teacher).await;
    assert_eq!(pc_teacher["type"], "peer_connected", "expected peer_connected for teacher");
    let lobby_update = recv_json(&mut teacher).await;
    assert_eq!(lobby_update["type"], "lobby_state", "expected lobby_state after admit");

    (teacher, student)
}

pub async fn send_ws(ws: &mut Ws, msg: &serde_json::Value) {
    ws.send(Message::Text(msg.to_string())).await.unwrap();
}

pub async fn recv_json(ws: &mut Ws) -> serde_json::Value {
    for _ in 0..20 {
        match tokio::time::timeout(Duration::from_secs(10), ws.next()).await {
            Ok(Some(Ok(Message::Text(s)))) => return serde_json::from_str(&s).unwrap(),
            Ok(Some(Ok(Message::Ping(_)))) | Ok(Some(Ok(Message::Pong(_)))) => continue,
            Ok(Some(Ok(Message::Close(frame)))) => {
                return serde_json::json!({
                    "__close_code": frame.as_ref().map(|f| f.code.into()).unwrap_or(0u16),
                    "__close_reason": frame.map(|f| f.reason.to_string()).unwrap_or_default(),
                });
            }
            Ok(Some(Ok(_))) => continue,
            Ok(Some(Err(e))) => panic!("ws error: {e}"),
            Ok(None) => panic!("ws closed unexpectedly"),
            Err(_) => panic!("recv_json timeout"),
        }
    }
    panic!("recv_json: no content");
}

// ---------------------------------------------------------------------------
// Student fixture helpers
// ---------------------------------------------------------------------------

use singing_bridge_server::auth::student::{
    issue_student_session_cookie, StudentAccountId, STUDENT_SESSION_TTL_SECS,
};

/// Direct-DB student account creation. Returns the StudentAccountId.
pub async fn create_student_account(app: &TestApp, email: &str, display_name: &str) -> i64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO student_accounts (email, display_name, created_at) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(email)
    .bind(display_name)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .expect("insert student account");
    id
}

/// Direct-DB teacher_students relationship creation.
pub async fn create_teacher_student_relationship(app: &TestApp, teacher_id: i64, student_id: i64) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    sqlx::query(
        "INSERT INTO teacher_students (teacher_id, student_id, invited_at, status)
         VALUES ($1, $2, $3, 'active') ON CONFLICT DO NOTHING",
    )
    .bind(teacher_id)
    .bind(student_id)
    .bind(now)
    .execute(&app.state.db)
    .await
    .expect("insert teacher_students");
}

/// Issue a real student session cookie via the auth module. Returns the raw cookie value.
pub async fn issue_student_session(app: &TestApp, student_id: i64) -> String {
    issue_student_session_cookie(
        &app.state.db,
        StudentAccountId(student_id),
        STUDENT_SESSION_TTL_SECS,
    )
    .await
    .expect("issue student session")
}

/// Issue a direct student invitation token (bypasses email). Returns the raw token.
pub async fn issue_student_invite(app: &TestApp, teacher_id: i64, email: &str) -> String {
    use singing_bridge_server::auth::student_invite::issue_invite;
    let issued = issue_invite(&app.state.db, teacher_id, email, 72 * 3600)
        .await
        .expect("issue student invite");
    issued.raw_token
}

/// Read the DevMailer JSONL for `email` and return the most recent URL with `kind`.
/// Returns `None` if no entry with the given kind exists.
pub async fn latest_mail_by_kind(app: &TestApp, email: &str, kind: &str) -> Option<url::Url> {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(email.to_ascii_lowercase().as_bytes());
    let name = hex::encode(h.finalize());
    let path = app.mail_dir.path().join(format!("{name}.jsonl"));
    for _ in 0..20 {
        if path.exists() {
            let text = tokio::fs::read_to_string(&path).await.unwrap_or_default();
            #[derive(Deserialize)]
            struct Entry { kind: String, url: String }
            for line in text.trim().lines().rev() {
                if let Ok(e) = serde_json::from_str::<Entry>(line) {
                    if e.kind == kind {
                        return url::Url::parse(&e.url).ok();
                    }
                }
            }
            return None;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    None
}

/// Issue a student login token and return the raw token string.
pub async fn issue_login_token_for(app: &TestApp, student_id: i64) -> String {
    use singing_bridge_server::auth::student_login::issue_login_token;
    let issued = issue_login_token(&app.state.db, StudentAccountId(student_id), 24 * 3600)
        .await
        .expect("issue_login_token_for");
    issued.raw_token
}

/// Insert a recording row linked to a student account. Returns the recording id.
pub async fn insert_recording_for_student(
    app: &TestApp,
    teacher_id: i64,
    student_id: i64,
    email: &str,
) -> i64 {
    use singing_bridge_server::auth::magic_link::hash_token;
    let email_hash = hash_token(&email.to_lowercase());
    let token_hash = hash_token(&format!("rec-token-{teacher_id}-{student_id}-{email}"));
    let blob_key = format!("rec-blob-{teacher_id}-{student_id}-{}", email.replace('@', "-"));
    let now = ::time::OffsetDateTime::now_utc().unix_timestamp();
    app.state
        .blob
        .put(&blob_key, Box::pin(std::io::Cursor::new(b"FAKE_RECORDING" as &[u8])))
        .await
        .expect("insert_recording_for_student: put blob");
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO recordings
             (teacher_id, student_email, student_email_hash, created_at, token_hash, student_account_id, blob_key)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         RETURNING id",
    )
    .bind(teacher_id)
    .bind(email)
    .bind(&email_hash)
    .bind(now)
    .bind(&token_hash)
    .bind(student_id)
    .bind(&blob_key)
    .fetch_one(&app.state.db)
    .await
    .expect("insert_recording_for_student");
    id
}

/// Insert a recording row with email hash only (no student_account_id). Returns the recording id.
pub async fn insert_recording_email_hash_only(
    app: &TestApp,
    teacher_id: i64,
    email: &str,
) -> i64 {
    use singing_bridge_server::auth::magic_link::hash_token;
    let email_hash = hash_token(&email.to_lowercase());
    let token_hash = hash_token(&format!("rec-hash-token-{teacher_id}-{email}"));
    let blob_key = format!("rec-blob-hash-{teacher_id}-{}", email.replace('@', "-"));
    let now = ::time::OffsetDateTime::now_utc().unix_timestamp();
    app.state
        .blob
        .put(&blob_key, Box::pin(std::io::Cursor::new(b"FAKE_RECORDING" as &[u8])))
        .await
        .expect("insert_recording_email_hash_only: put blob");
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO recordings
             (teacher_id, student_email, student_email_hash, created_at, token_hash, blob_key)
         VALUES ($1, $2, $3, $4, $5, $6)
         RETURNING id",
    )
    .bind(teacher_id)
    .bind(email)
    .bind(&email_hash)
    .bind(now)
    .bind(&token_hash)
    .bind(&blob_key)
    .fetch_one(&app.state.db)
    .await
    .expect("insert_recording_email_hash_only");
    id
}

/// Insert a `student_assets` row with a fake blob key. Returns the asset id.
/// Use in tests that need a pre-existing asset without going through the upload endpoint.
pub async fn seed_student_asset(app: &TestApp, student_id: i64, title: &str) -> i64 {
    let now = ::time::OffsetDateTime::now_utc().unix_timestamp();
    let blob_key = format!("seed-asset-{student_id}-{}", uuid::Uuid::new_v4());
    let (id,): (i64,) = sqlx::query_as(
        "INSERT INTO student_assets \
         (student_id, title, mime_type, file_size_bytes, blob_key, created_at) \
         VALUES ($1, $2, 'audio/wav', 1000, $3, $4) RETURNING id",
    )
    .bind(student_id)
    .bind(title)
    .bind(&blob_key)
    .bind(now)
    .fetch_one(&app.state.db)
    .await
    .expect("seed_student_asset");
    id
}

/// Open a WS connection with a student session cookie.
pub async fn open_ws_as_student(
    app: &TestApp,
    teacher_cookie: Option<&str>,
    student_cookie: &str,
) -> Ws {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let url = format!("ws://{}/ws", app.addr);
    let mut req = url.into_client_request().unwrap();
    req.headers_mut().insert(
        reqwest::header::ORIGIN,
        app.base_url.origin().ascii_serialization().parse().unwrap(),
    );
    let mut cookie_parts = vec![format!("sb_student_session={student_cookie}")];
    if let Some(tc) = teacher_cookie {
        cookie_parts.push(format!("sb_session={tc}"));
    }
    req.headers_mut().insert(
        reqwest::header::COOKIE,
        cookie_parts.join("; ").parse().unwrap(),
    );
    let (ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    ws
}
