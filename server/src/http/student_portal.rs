// File: server/src/http/student_portal.rs
// Purpose: Student-facing portal: sign-in form, login magic-link, token
//          validation/consumption, dashboard, and authenticated recording access.
// Role: Entry point for returning authenticated students.
// Exports: get_student_signin, post_student_login, get_student_auth,
//          post_student_auth, get_student_dashboard, get_student_recording
// Depends: axum, sqlx, auth::student, auth::student_login, auth::magic_link,
//          auth::rate_limit, auth::mailer, blob, http::signup::html_escape_attr
// Invariants: All responses include Cache-Control: no-store.
//             GET /student/auth never consumes the token (email-client prefetch safe).
//             POST /student/auth atomically consumes and revokes prior sessions.
//             POST /student/login response is identical for known and unknown email (no enumeration).
//             GET /student/recordings/:id returns 404 (not redirect) when unauthenticated.
//             Email-hash fallback uses hash_token(&lower(email)) — no pepper.
// Last updated: Sprint 33 (2026-05-22) -- warn on rate-limit DB errors (R1 fix)

use std::net::SocketAddr;
use std::sync::Arc;

use axum::{
    extract::{ConnectInfo, Path, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Response},
    Form,
};
use serde::Deserialize;

use crate::auth::magic_link::hash_token;
use crate::auth::rate_limit::Limits;
use crate::auth::student::{
    issue_student_session_cookie, resolve_student_from_cookie,
    StudentAccountId, STUDENT_SESSION_COOKIE_NAME, STUDENT_SESSION_TTL_SECS,
};
use crate::auth::student_login::{check_login_rate, consume_login_token, issue_login_token};
use crate::error::{AppError, Result};
use crate::http::signup::html_escape_attr;
use crate::state::AppState;

const LOGIN_RATE_LIMITS: Limits = Limits {
    per_email: 5,
    per_ip: 10,
    window_secs: 3600,
};

// ---------------------------------------------------------------------------
// Shared response helpers
// ---------------------------------------------------------------------------

fn no_store(mut resp: Response) -> Response {
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store"),
    );
    resp
}

fn html_no_store(body: impl Into<String>) -> Response {
    no_store(Html(body.into()).into_response())
}

const EXPIRED_PAGE: &str = concat!(
    "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">",
    "<title>Link expired — singing-bridge</title>",
    "<link rel=\"stylesheet\" href=\"/assets/styles.css\"></head>",
    "<body><main>",
    "<h1>Link expired</h1>",
    "<p>This sign-in link has expired or already been used.</p>",
    "<p><a href=\"/student\">Request a new link</a></p>",
    "</main></body></html>",
);

const CHECK_EMAIL_PAGE: &str = concat!(
    "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">",
    "<title>Check your email — singing-bridge</title>",
    "<link rel=\"stylesheet\" href=\"/assets/styles.css\"></head>",
    "<body><main>",
    "<h1>Check your email</h1>",
    "<p>If an account exists for that email address, we've sent a sign-in link.</p>",
    "<p>If you don't have an account yet, ask your teacher to send you an invitation.</p>",
    "</main></body></html>",
);

// ---------------------------------------------------------------------------
// GET /student — sign-in form or redirect
// ---------------------------------------------------------------------------

pub async fn get_student_signin(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if resolve_student_from_cookie(&state.db, &headers).await.is_some() {
        return no_store(
            (StatusCode::SEE_OTHER, [(header::LOCATION, "/student/dashboard")]).into_response(),
        );
    }
    html_no_store(SIGNIN_FORM_HTML)
}

const SIGNIN_FORM_HTML: &str = concat!(
    "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">",
    "<title>Sign in — singing-bridge</title>",
    "<link rel=\"stylesheet\" href=\"/assets/styles.css\"></head>",
    "<body><main>",
    "<h1>Sign in</h1>",
    "<form method=\"POST\" action=\"/student/login\">",
    "<label for=\"email\">Email address</label>",
    "<input id=\"email\" name=\"email\" type=\"email\" required autocomplete=\"email\">",
    "<button type=\"submit\">Send sign-in link</button>",
    "</form>",
    "<p>Don't have an account? Ask your teacher to send you an invitation.</p>",
    "</main></body></html>",
);

// ---------------------------------------------------------------------------
// POST /student/login — send login link (or silently do nothing for unknown email)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct LoginForm {
    pub email: String,
}

pub async fn post_student_login(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(form): Form<LoginForm>,
) -> Response {
    let email = form.email.trim().to_lowercase();

    // Basic format validation.
    if email.is_empty() || !email.contains('@') || email.len() > crate::ws::protocol::MAX_EMAIL_LEN {
        return no_store((StatusCode::BAD_REQUEST, Html("invalid email")).into_response());
    }

    let peer_ip = peer_ip_string(&state, &headers, addr);

    // Rate limit check.
    match check_login_rate(&state.db, &email, &peer_ip, &LOGIN_RATE_LIMITS).await {
        Err(crate::error::AppError::TooManyRequests) => {
            return no_store(
                (StatusCode::TOO_MANY_REQUESTS, Html("too many requests")).into_response(),
            );
        }
        Err(e) => {
            tracing::warn!(error = %e, "post_student_login: rate-limit DB error; returning check-email");
            return html_no_store(CHECK_EMAIL_PAGE);
        }
        Ok(()) => {}
    }

    // Lookup student account — proceed silently if not found (no enumeration).
    let row: Option<(StudentAccountId,)> = sqlx::query_as(
        "SELECT id FROM student_accounts WHERE email = $1",
    )
    .bind(&email)
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten();

    if let Some((student_id,)) = row {
        if let Ok(token) = issue_login_token(&state.db, student_id, 24 * 3600).await {
            let url = build_auth_url(&state.config.base_url, &token.raw_token);
            if let Ok(url) = url::Url::parse(&url) {
                let _ = state.mailer.send_student_login(&email, &url).await;
            }
        }
    }

    html_no_store(CHECK_EMAIL_PAGE)
}

fn build_auth_url(base: &url::Url, raw_token: &str) -> String {
    format!("{}/student/auth?token={}", base.as_str().trim_end_matches('/'), raw_token)
}

fn peer_ip_string(
    state: &AppState,
    headers: &HeaderMap,
    addr: SocketAddr,
) -> String {
    if state.config.trust_forwarded_for {
        headers
            .get("CF-Connecting-IP")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_string())
            .unwrap_or_else(|| addr.ip().to_string())
    } else {
        addr.ip().to_string()
    }
}

// ---------------------------------------------------------------------------
// GET /student/auth?token=… — validate only, render confirm page
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct AuthQuery {
    pub token: Option<String>,
}

pub async fn get_student_auth(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(query): axum::extract::Query<AuthQuery>,
) -> Response {
    let token = match query.token.as_deref().filter(|s| !s.is_empty()) {
        Some(t) => t.to_string(),
        None => return html_no_store(EXPIRED_PAGE),
    };

    // Validate without consuming.
    let hash = hash_token(&token);
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let valid = sqlx::query_as::<_, (Option<i64>, i64)>(
        "SELECT consumed_at, expires_at FROM student_magic_links WHERE token_hash = $1",
    )
    .bind(&hash)
    .fetch_optional(&state.db)
    .await
    .ok()
    .flatten()
    .map(|(consumed_at, expires_at)| consumed_at.is_none() && expires_at > now)
    .unwrap_or(false);

    if !valid {
        return html_no_store(EXPIRED_PAGE);
    }

    // Token is valid — render confirm form (POST will consume).
    let escaped_token = html_escape_attr(&token);
    let body = format!(
        concat!(
            "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">",
            "<title>Sign in — singing-bridge</title>",
            "<link rel=\"stylesheet\" href=\"/assets/styles.css\"></head>",
            "<body><main>",
            "<h1>Sign in to singing-bridge</h1>",
            "<p>Click the button below to complete signing in.</p>",
            "<form method=\"POST\" action=\"/student/auth\">",
            "<input type=\"hidden\" name=\"token\" value=\"{token}\">",
            "<button type=\"submit\">Sign in</button>",
            "</form></main></body></html>",
        ),
        token = escaped_token
    );
    html_no_store(body)
}

// ---------------------------------------------------------------------------
// POST /student/auth — consume token, revoke prior sessions, issue cookie
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
pub struct AuthForm {
    pub token: String,
}

pub async fn post_student_auth(
    State(state): State<Arc<AppState>>,
    Form(form): Form<AuthForm>,
) -> Response {
    let student_id = match consume_login_token(&state.db, &form.token).await {
        Ok(id) => id,
        Err(_) => return html_no_store(EXPIRED_PAGE),
    };

    // Revoke all prior sessions for this student before issuing a new one.
    let _ = sqlx::query("DELETE FROM student_sessions WHERE student_id = $1")
        .bind(student_id)
        .execute(&state.db)
        .await;

    let raw_cookie = match issue_student_session_cookie(&state.db, student_id, STUDENT_SESSION_TTL_SECS).await {
        Ok(c) => c,
        Err(_) => return html_no_store(EXPIRED_PAGE),
    };

    let secure = if state.config.require_secure_cookie() { "; Secure" } else { "" };
    let cookie_header = format!(
        "{STUDENT_SESSION_COOKIE_NAME}={raw_cookie}; HttpOnly; SameSite=Lax; \
         Path=/; Max-Age={STUDENT_SESSION_TTL_SECS}{secure}"
    );

    let mut resp = (StatusCode::SEE_OTHER, [(header::LOCATION, "/student/dashboard")]).into_response();
    if let Ok(v) = HeaderValue::from_str(&cookie_header) {
        resp.headers_mut().insert(header::SET_COOKIE, v);
    }
    no_store(resp)
}

// ---------------------------------------------------------------------------
// GET /student/dashboard — teacher list + recordings
// ---------------------------------------------------------------------------

struct TeacherRelationship {
    slug: String,
    teacher_email: String,
}

struct RecordingEntry {
    id: i64,
    created_at: i64,
    duration_s: Option<i64>,
    teacher_email: String,
}

struct StudentDashboardData {
    teachers: Vec<TeacherRelationship>,
    recordings: Vec<RecordingEntry>,
}

async fn load_dashboard(
    pool: &sqlx::PgPool,
    student_id: StudentAccountId,
    email: &str,
) -> Result<StudentDashboardData> {
    let teacher_rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT t.slug, t.email
         FROM teacher_students ts
         JOIN teachers t ON t.id = ts.teacher_id
         WHERE ts.student_id = $1 AND ts.status = 'active'
         ORDER BY ts.invited_at DESC",
    )
    .bind(student_id)
    .fetch_all(pool)
    .await?;

    let email_hash = hash_token(&email.to_lowercase());
    let recording_rows: Vec<(i64, i64, Option<i64>, String)> = sqlx::query_as(
        "SELECT r.id, r.created_at, r.duration_s, t.email
         FROM recordings r
         JOIN teachers t ON t.id = r.teacher_id
         WHERE (r.student_account_id = $1 OR r.student_email_hash = $2)
           AND r.deleted_at IS NULL
         ORDER BY r.created_at DESC",
    )
    .bind(student_id)
    .bind(&email_hash)
    .fetch_all(pool)
    .await?;

    Ok(StudentDashboardData {
        teachers: teacher_rows
            .into_iter()
            .map(|(slug, teacher_email)| TeacherRelationship { slug, teacher_email })
            .collect(),
        recordings: recording_rows
            .into_iter()
            .map(|(id, created_at, duration_s, teacher_email)| RecordingEntry {
                id,
                created_at,
                duration_s,
                teacher_email,
            })
            .collect(),
    })
}

pub async fn get_student_dashboard(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    let student_id = match resolve_student_from_cookie(&state.db, &headers).await {
        Some(id) => id,
        None => {
            return no_store(
                (StatusCode::SEE_OTHER, [(header::LOCATION, "/student")]).into_response(),
            );
        }
    };

    let email_row: Option<(String,)> =
        sqlx::query_as("SELECT email FROM student_accounts WHERE id = $1")
            .bind(student_id)
            .fetch_optional(&state.db)
            .await
            .ok()
            .flatten();

    let email = match email_row {
        Some((e,)) => e,
        None => {
            return no_store(
                (StatusCode::SEE_OTHER, [(header::LOCATION, "/student")]).into_response(),
            );
        }
    };

    let data = match load_dashboard(&state.db, student_id, &email).await {
        Ok(d) => d,
        Err(_) => {
            return no_store(
                (StatusCode::INTERNAL_SERVER_ERROR, Html("error loading dashboard")).into_response(),
            );
        }
    };

    let html = render_dashboard(&data);
    html_no_store(html)
}

fn render_dashboard(data: &StudentDashboardData) -> String {
    let mut buf = String::from(concat!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">",
        "<title>My lessons — singing-bridge</title>",
        "<link rel=\"stylesheet\" href=\"/assets/styles.css\"></head>",
        "<body><main>",
        "<h1>My lessons</h1>",
        "<section><h2>Your teachers</h2>",
    ));

    if data.teachers.is_empty() {
        buf.push_str("<p>Ask your teacher to send you an invitation.</p>");
    } else {
        buf.push_str("<ul>");
        for t in &data.teachers {
            let slug = html_escape_attr(&t.slug);
            let email = html_escape_attr(&t.teacher_email);
            buf.push_str(&format!(
                "<li><a href=\"/teach/{slug}\" class=\"btn\">Join {email}'s room</a></li>"
            ));
        }
        buf.push_str("</ul>");
    }

    buf.push_str("</section><section><h2>Recordings</h2>");

    if data.recordings.is_empty() {
        buf.push_str("<p>Recordings from your lessons will appear here.</p>");
    } else {
        buf.push_str("<ul>");
        for r in &data.recordings {
            let teacher = html_escape_attr(&r.teacher_email);
            let duration = r.duration_s
                .map(|s| format!("{}:{:02}", s / 60, s % 60))
                .unwrap_or_else(|| "—".to_string());
            let date = format_unix_date(r.created_at);
            buf.push_str(&format!(
                "<li>{date} — {teacher} — {duration} \
                 <a href=\"/student/recordings/{id}\">Play recording</a></li>",
                id = r.id
            ));
        }
        buf.push_str("</ul>");
    }

    buf.push_str("</section></main></body></html>");
    buf
}

fn format_unix_date(unix: i64) -> String {
    use time::OffsetDateTime;
    OffsetDateTime::from_unix_timestamp(unix)
        .map(|dt| format!("{}-{:02}-{:02}", dt.year(), dt.month() as u8, dt.day()))
        .unwrap_or_else(|_| "—".to_string())
}

// ---------------------------------------------------------------------------
// GET /student/recordings/:id — authenticated recording stream
// ---------------------------------------------------------------------------

pub async fn get_student_recording(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(recording_id): Path<i64>,
) -> Result<Response> {
    // No session → 404 (not redirect, avoids open-redirect risk).
    let student_id = match resolve_student_from_cookie(&state.db, &headers).await {
        Some(id) => id,
        None => return Err(AppError::NotFound),
    };

    let email_row: Option<(String,)> =
        sqlx::query_as("SELECT email FROM student_accounts WHERE id = $1")
            .bind(student_id)
            .fetch_optional(&state.db)
            .await?;

    let email = match email_row {
        Some((e,)) => e,
        None => return Err(AppError::NotFound),
    };

    let email_hash = hash_token(&email.to_lowercase());

    let row: Option<(String,)> = sqlx::query_as(
        "SELECT blob_key FROM recordings
         WHERE id = $1 AND deleted_at IS NULL
           AND (student_account_id = $2 OR student_email_hash = $3)",
    )
    .bind(recording_id)
    .bind(student_id)
    .bind(&email_hash)
    .fetch_optional(&state.db)
    .await?;

    let blob_key = match row {
        Some((k,)) => k,
        None => return Err(AppError::NotFound),
    };

    let url = state
        .blob
        .get_url(&blob_key, &state.config.base_url)
        .await
        .map_err(|_| AppError::NotFound)?;

    let mut resp = (StatusCode::FOUND, [(header::LOCATION, url.to_string().as_str())]).into_response();
    // Suppress body — 302 with Location header only.
    *resp.body_mut() = axum::body::Body::empty();
    Ok(no_store(resp))
}
