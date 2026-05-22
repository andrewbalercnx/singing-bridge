-- File: server/migrations/0021_nullable_wav_blob_key.sql
-- Purpose: Allow wav_blob_key to be NULL on accompaniment_variants.
--          NULL indicates synthesis is in progress, failed, or the blob was purged.
--          The shared-token handler already guards against NULL via IS NOT NULL.
-- Last updated: Sprint 34 (2026-05-22)

ALTER TABLE accompaniment_variants ALTER COLUMN wav_blob_key DROP NOT NULL;
