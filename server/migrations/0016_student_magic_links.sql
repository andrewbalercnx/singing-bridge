-- File: server/migrations/0016_student_magic_links.sql
-- Purpose: Login tokens for returning student auth, and login attempt tracking for rate limiting.
-- Last updated: Sprint 32B

-- Login tokens: single-use, 24-hour TTL, stored as SHA-256 hash only.
CREATE TABLE student_magic_links (
  token_hash   BYTEA  PRIMARY KEY,
  student_id   BIGINT NOT NULL REFERENCES student_accounts(id),
  expires_at   BIGINT NOT NULL,
  consumed_at  BIGINT
);

-- Login attempt tracking for per-email and per-IP rate limiting.
CREATE TABLE student_login_attempts (
  email        CITEXT NOT NULL,
  peer_ip      TEXT   NOT NULL,
  attempted_at BIGINT NOT NULL
);

CREATE INDEX idx_student_login_attempts_email
  ON student_login_attempts(email, attempted_at DESC);
CREATE INDEX idx_student_login_attempts_ip
  ON student_login_attempts(peer_ip, attempted_at DESC);
