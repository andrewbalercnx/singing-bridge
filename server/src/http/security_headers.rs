// File: server/src/http/security_headers.rs
// Purpose: Strict CSP + browser-hardening headers on every response.
// Role: One place to audit the security posture of HTML responses.
// Exports: apply_headers middleware fn, EXPECTED_CSP
// Depends: axum
// Invariants: CSP is byte-equal to EXPECTED_CSP in the test assertion, except on a
//             response whose handler set its own (recording_gate);
//             HSTS only emitted outside dev.
// Last updated: Sprint 37 (2026-12-23) -- a handler may set its own CSP

use axum::{
    extract::Request,
    http::{header, HeaderName, HeaderValue},
    middleware::Next,
    response::Response,
};

pub const EXPECTED_CSP: &str = "default-src 'self'; script-src 'self'; connect-src 'self'; img-src 'self' data:; style-src 'self'; object-src 'none'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'";

pub async fn apply_headers(dev: bool, req: Request, next: Next) -> Response {
    let mut resp = next.run(req).await;
    let h = resp.headers_mut();
    // A handler may have set its own, wider policy (only the shared recording page does).
    h.entry(header::CONTENT_SECURITY_POLICY)
        .or_insert(HeaderValue::from_static(EXPECTED_CSP));
    h.insert(
        HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(
        HeaderName::from_static("x-frame-options"),
        HeaderValue::from_static("DENY"),
    );
    h.insert(
        HeaderName::from_static("permissions-policy"),
        HeaderValue::from_static("camera=(self), microphone=(self), geolocation=()"),
    );
    if !dev {
        h.insert(
            HeaderName::from_static("strict-transport-security"),
            HeaderValue::from_static("max-age=31536000; includeSubDomains"),
        );
    }
    resp
}
