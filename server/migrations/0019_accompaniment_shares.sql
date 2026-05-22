-- File: server/migrations/0019_accompaniment_shares.sql
-- Purpose: Teacher-to-student accompaniment share grants.
-- Last updated: Sprint 34 (2026-05-22)

CREATE TABLE accompaniment_shares (
  accompaniment_id BIGINT NOT NULL REFERENCES accompaniments(id),
  student_id       BIGINT NOT NULL REFERENCES student_accounts(id),
  shared_by        BIGINT NOT NULL REFERENCES teachers(id),
  shared_at        BIGINT NOT NULL,
  PRIMARY KEY (accompaniment_id, student_id)
);

CREATE INDEX accompaniment_shares_student       ON accompaniment_shares (student_id);
CREATE INDEX accompaniment_shares_accompaniment ON accompaniment_shares (accompaniment_id);
