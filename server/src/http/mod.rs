// File: server/src/http/mod.rs
// Purpose: Router composition, middleware stack, response-security headers.
// Role: Only place routes are declared; shape of the HTTP surface.
// Exports: router
// Depends: axum, tower-http, tower
// Invariants: every HTML route carries the strict CSP; /auth/* carries
//             Cache-Control: no-store. /healthz body is fixed JSON.
//             /api/dev-blob/* is only compiled and mounted in debug builds + dev mode.
//             /api/media/:token is public — the token itself is the auth.
// Last updated: Sprint 36 (2026-05-22) -- student library page + PATCH title routes added

pub mod dashboard;
pub mod health;
pub mod history;
pub mod library;
pub mod login;
pub mod loopback;
pub mod media_token;
pub mod recording_gate;
pub mod recordings;
pub mod security_headers;
pub mod signup;
pub mod static_assets;
pub mod student_invite;
pub mod student_library;
pub mod student_portal;
pub mod synthetic_auth;
pub mod teacher_shares;
pub mod teach;
pub mod teacher_invite;
pub mod turn;
#[cfg(debug_assertions)]
pub mod test_peer;

use std::sync::Arc;

use axum::{
    extract::{DefaultBodyLimit, OriginalUri, State},
    middleware,
    response::{Html, IntoResponse},
    routing::{delete, get, patch, post},
    Router,
};

use crate::state::AppState;

pub fn router(state: Arc<AppState>) -> Router {
    let dev = state.config.dev;
    let upload_max = state.config.accomp_upload_max_bytes as usize;
    let student_upload_max = state.config.student_upload_max_bytes as usize;
    #[allow(unused_mut)]
    let mut r = Router::new()
        .route("/signup", get(login::get_signup_form))
        .route("/auth/register", post(login::post_register))
        .route("/auth/login", get(login::get_login).post(login::post_login))
        .route("/auth/logout", post(login::post_logout))
        .route("/auth/verify", get(signup::get_verify))
        .route("/auth/consume", post(signup::post_consume))
        .route("/teach/:slug", get(teach::get_teach))
        .route("/teach/:slug/dashboard", get(dashboard::get_dashboard))
        .route("/teach/:slug/session", get(teach::get_session))
        .route("/teach/:slug/history", get(history::get_history))
        .route("/teach/:slug/recordings", get(recordings::get_recordings_page))
        // Accompaniment library
        .route("/teach/:slug/library", get(library::get_library_page))
        .route("/teach/:slug/library/assets",
            get(library::list_assets)
            .post(library::post_asset).layer(DefaultBodyLimit::max(upload_max)))
        .route("/teach/:slug/library/assets/multi",
            post(library::post_asset_multi).layer(DefaultBodyLimit::max(upload_max * 8)))
        .route("/teach/:slug/library/assets/:id",
            get(library::get_asset).delete(library::delete_asset))
        .route("/teach/:slug/library/assets/:id/parts", post(library::post_parts))
        .route("/teach/:slug/library/assets/:id/midi", post(library::post_midi))
        .route("/teach/:slug/library/assets/:id/rasterise", post(library::post_rasterise))
        .route("/teach/:slug/library/assets/:id/variants", post(library::post_variant))
        .route("/teach/:slug/library/assets/:id/variants/:vid",
            delete(library::delete_variant))
        .route("/teach/:slug/library/assets/:id/variants/:vid/render-score",
            post(library::post_retry_variant_score))
        // Media token delivery (public — token is the auth)
        .route("/api/media/:token", get(library::get_media))
        .route("/loopback", get(loopback::get_loopback))
        .route("/ws", get(crate::ws::ws_upgrade))
        .route("/healthz", get(health::get_healthz))
        .route("/turn-credentials", get(turn::get_turn_credentials))
        .route("/", get(signup::get_root))
        // Recording API
        .route("/api/recordings/upload", post(recordings::post_upload)
            .layer(DefaultBodyLimit::disable()))
        .route("/api/recordings", get(recordings::get_list))
        .route("/api/recordings/:id/send", post(recordings::post_send))
        .route("/api/recordings/:id", delete(recordings::delete_recording))
        // Student gate
        .route("/recording/:token", get(recording_gate::get_recording_page))
        .route("/recording/:token/verify", post(recording_gate::post_verify))
        // Student invitation claim
        .route("/student/invite/:token", get(student_invite::get_invite_claim_page))
        .route("/student/invite", post(student_invite::post_invite_claim))
        // Student portal (sign-in, dashboard, authenticated recording access)
        .route("/student", get(student_portal::get_student_signin))
        .route("/student/login", post(student_portal::post_student_login))
        .route("/student/auth",
            get(student_portal::get_student_auth).post(student_portal::post_student_auth))
        .route("/student/dashboard", get(student_portal::get_student_dashboard))
        .route("/student/library", get(student_portal::get_student_library))
        .route("/student/recordings/:id", get(student_portal::get_student_recording))
        // Teacher invite send
        .route("/teach/:slug/students/invite",
            get(teacher_invite::get_invite_form).post(teacher_invite::post_teacher_invite))
        // Teacher students list and revoke
        .route("/teach/:slug/students",
            get(teacher_invite::get_teacher_students))
        .route("/teach/:slug/students/:student_id/revoke",
            post(teacher_invite::post_revoke_student))
        // Teacher invitation management (resend / cancel)
        .route("/teach/:slug/students/invitations/:id/resend",
            post(teacher_invite::post_resend_invitation))
        .route("/teach/:slug/students/invitations/:id",
            delete(teacher_invite::delete_invitation))
        // Teacher shares (accompaniment → student)
        .route("/teach/:slug/library/assets/:id/shares",
            get(teacher_shares::list_shares).post(teacher_shares::post_shares))
        .route("/teach/:slug/library/assets/:id/shares/:student_id",
            delete(teacher_shares::delete_share))
        // Student personal library
        .route("/api/student/library/upload",
            post(student_library::post_student_upload)
                .layer(DefaultBodyLimit::max(student_upload_max)))
        .route("/api/student/library/own",
            get(student_library::list_student_own))
        .route("/api/student/library/own/:id",
            delete(student_library::delete_student_own))
        .route("/api/student/library/own/:id/title",
            patch(student_library::patch_student_asset_title))
        .route("/api/student/library/own/:id/token",
            get(student_library::get_student_own_token))
        // Student shared library (teacher-granted accompaniments)
        .route("/api/student/library/shared",
            get(student_library::list_student_shared))
        .route("/api/student/library/shared/:accompaniment_id/token",
            get(student_library::get_student_shared_token))
        .merge(static_assets::routes(&state.config));

    // Dev-only blob serving (compile-time gated to debug builds).
    #[cfg(debug_assertions)]
    if dev {
        r = r.route("/api/dev-blob/:key", get(recordings::get_dev_blob));
    }

    // Synthetic-peer auth (not debug-gated; only mounted when secret is configured).
    if state.config.synthetic_peer_secret.is_some() {
        r = r.route("/api/synthetic-auth", post(synthetic_auth::post_synthetic_auth));
    }

    // Test-peer bot endpoint (compile-time gated; also requires SB_TEST_PEER=true).
    #[cfg(debug_assertions)]
    if state.config.test_peer {
        r = r
            .route("/test-peer", get(test_peer::get_test_peer))
            .route("/test-peer/session", post(test_peer::post_test_peer_session));
    }

    r.fallback(not_found)
     .layer(middleware::from_fn(move |req, next| {
        security_headers::apply_headers(dev, req, next)
    }))
    .with_state(state)
}

async fn not_found(
    State(state): State<Arc<AppState>>,
    OriginalUri(uri): OriginalUri,
) -> impl IntoResponse {
    let path = uri.path();
    match signup::serve_home(&state, Some(path)).await {
        Ok(html) => (axum::http::StatusCode::NOT_FOUND, Html(html)).into_response(),
        Err(_) => (
            axum::http::StatusCode::NOT_FOUND,
            Html(String::from("<!doctype html><html><body><h1>Page not found</h1><p><a href=\"/\">Go home</a></p></body></html>")),
        ).into_response(),
    }
}
