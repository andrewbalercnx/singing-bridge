-- File: server/migrations/0015_student_accounts.sql
-- Purpose: Student accounts, invitations, sessions, and teacher-student relationships.
-- Last updated: Sprint 32A
-- Note: student_magic_links (login tokens) deferred to migration 0016 in Sprint 32B.

CREATE TABLE student_accounts (
  id           BIGSERIAL PRIMARY KEY,
  email        CITEXT    NOT NULL UNIQUE,
  display_name TEXT      NOT NULL,
  created_at   BIGINT    NOT NULL
);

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
