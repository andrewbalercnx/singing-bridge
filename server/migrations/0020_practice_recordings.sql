-- File: server/migrations/0020_practice_recordings.sql
-- Purpose: Student practice recordings (blob-backed, soft-deletable).
-- Last updated: Sprint 34 (2026-05-22)

CREATE TABLE practice_recordings (
  id               BIGSERIAL PRIMARY KEY,
  student_id       BIGINT NOT NULL REFERENCES student_accounts(id),
  title            TEXT NOT NULL,
  blob_key         TEXT,              -- nullable: nulled by cleanup after blob deletion
  duration_s       INTEGER,
  created_at       BIGINT NOT NULL,
  deleted_at       BIGINT,
  accompaniment_id BIGINT REFERENCES accompaniments(id),
  student_asset_id BIGINT REFERENCES student_assets(id)
);

CREATE INDEX practice_recordings_student ON practice_recordings (student_id)
  WHERE deleted_at IS NULL;
