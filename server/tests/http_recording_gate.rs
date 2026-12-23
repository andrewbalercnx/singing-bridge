// File: server/tests/http_recording_gate.rs
// Purpose: The shared recording page end to end, behind a forwarding ingress as in production.
// Last updated: Sprint 37 (2026-12-23) -- initial implementation

mod common;

use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use common::{spawn_app_with, TestApp, TestOpts};
use sha2::{Digest, Sha256};
use singing_bridge_server::blob::{BlobStore, Result as BlobResult};
use singing_bridge_server::http::security_headers::EXPECTED_CSP;
use tokio::io::AsyncRead;
use url::Url;

const STORAGE: &str = "https://storage.example";
const STUDENT: &str = "student@test.example";

/// Stands in for Azure: links point at another origin.
struct RemoteBlobs;

#[async_trait]
impl BlobStore for RemoteBlobs {
    async fn put(&self, _key: &str, _data: Pin<Box<dyn AsyncRead + Send>>) -> BlobResult<u64> {
        Ok(0)
    }
    async fn get_bytes(&self, _key: &str) -> BlobResult<Bytes> {
        Ok(Bytes::new())
    }
    async fn get_url(&self, key: &str, _base_url: &Url) -> BlobResult<Url> {
        Ok(Url::parse(&format!("{STORAGE}/{key}")).unwrap())
    }
    async fn delete(&self, _key: &str) -> BlobResult<()> {
        Ok(())
    }
    fn media_origin(&self) -> Option<String> {
        Some(STORAGE.to_string())
    }
}

/// A production-like app with one shared recording. Returns the app, the teacher's cookie and the link's token.
async fn app_with_recording() -> (TestApp, String, String) {
    let app = spawn_app_with(TestOpts {
        trust_forwarded_for: true,
        blob: Some(Arc::new(RemoteBlobs)),
        ..Default::default()
    })
    .await;
    let cookie = app.signup_teacher("teacher@test.example", "myroom").await;
    let token = [7u8; 32];
    sqlx::query(
        "INSERT INTO recordings (teacher_id, student_email, student_email_hash, created_at, blob_key, token_hash)
         SELECT id, $1, $2, 1, 'rec.webm', $3 FROM teachers WHERE slug = 'myroom'",
    )
    .bind(STUDENT)
    .bind(Sha256::digest(STUDENT.as_bytes()).to_vec())
    .bind(Sha256::digest(token).to_vec())
    .execute(&app.state.db)
    .await
    .unwrap();
    (app, cookie, hex::encode(token))
}

async fn verify(app: &TestApp, token: &str, email: &str, forwarded: &str) -> (u16, serde_json::Value) {
    let r = app
        .client
        .post(app.url(&format!("/recording/{token}/verify")))
        .header("X-Forwarded-For", forwarded)
        .json(&serde_json::json!({ "email": email }))
        .send()
        .await
        .unwrap();
    (r.status().as_u16(), r.json().await.unwrap_or_default())
}

#[tokio::test]
async fn right_email_opens_the_recording() {
    let (app, _, token) = app_with_recording().await;
    let (status, body) = verify(&app, &token, "Student@Test.example", "203.0.113.9").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["url"], format!("{STORAGE}/rec.webm"));
    app.shutdown().await;
}

#[tokio::test]
async fn three_wrong_emails_disable_the_link() {
    let (app, _, token) = app_with_recording().await;
    for expected in ["wrong_email", "wrong_email", "disabled"] {
        let (status, body) = verify(&app, &token, "other@test.example", "203.0.113.9").await;
        assert_eq!((status, body["error"].as_str()), (403, Some(expected)));
    }
    let (status, body) = verify(&app, &token, STUDENT, "203.0.113.9").await;
    assert_eq!((status, body["error"].as_str()), (403, Some("disabled")));
    app.shutdown().await;
}

#[tokio::test]
async fn made_up_forwarded_entries_dont_avoid_the_rate_limit() {
    let (app, _, _) = app_with_recording().await;
    let unknown = "0".repeat(64);
    let limit = app.state.config.gate_rate_limit_per_ip;
    for i in 0..limit {
        let (status, _) = verify(&app, &unknown, STUDENT, &format!("198.51.100.{i}, 203.0.113.9")).await;
        assert_eq!(status, 404);
    }
    let (status, _) = verify(&app, &unknown, STUDENT, "198.51.100.99, 203.0.113.9").await;
    assert_eq!(status, 429);
    let (status, _) = verify(&app, &unknown, STUDENT, "203.0.113.10").await;
    assert_eq!(status, 404, "another caller has their own limit");
    app.shutdown().await;
}

#[tokio::test]
async fn only_the_recording_page_may_play_media_from_storage() {
    let (app, _, token) = app_with_recording().await;
    let csp = |r: reqwest::Response| r.headers()["content-security-policy"].to_str().unwrap().to_string();
    let page = app.client.get(app.url(&format!("/recording/{token}"))).send().await.unwrap();
    assert_eq!(csp(page), format!("{EXPECTED_CSP}; media-src 'self' {STORAGE}"));
    let other = app.client.get(app.url("/auth/verify")).send().await.unwrap();
    assert_eq!(csp(other), EXPECTED_CSP);
    app.shutdown().await;
}

#[tokio::test]
async fn teacher_can_list_a_recording() {
    let (app, cookie, _) = app_with_recording().await;
    let r = app.client.get(app.url("/api/recordings")).header("cookie", format!("sb_session={cookie}")).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let list: serde_json::Value = r.json().await.unwrap();
    assert_eq!(list[0]["student_email"], STUDENT);
    app.shutdown().await;
}
