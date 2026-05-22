-- File: server/migrations/0018_student_assets.sql
-- Purpose: Student personal audio library — owned WAV/MP3 uploads.
-- Last updated: Sprint 34 (2026-05-22)

CREATE TABLE student_assets (
  id               BIGSERIAL PRIMARY KEY,
  student_id       BIGINT NOT NULL REFERENCES student_accounts(id),
  title            TEXT NOT NULL,
  mime_type        TEXT NOT NULL,
  file_size_bytes  BIGINT NOT NULL,
  duration_s       INTEGER,
  blob_key         TEXT,              -- nullable: nulled by cleanup after blob deletion
  created_at       BIGINT NOT NULL,
  deleted_at       BIGINT
);

CREATE INDEX student_assets_student ON student_assets (student_id)
  WHERE deleted_at IS NULL;
