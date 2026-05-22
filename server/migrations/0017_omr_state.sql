-- Sprint 33: DB-backed OMR job queue
-- Adds persistent omr_state lifecycle columns to accompaniments.
-- Backfills existing rows: musicxml_blob_key IS NOT NULL → 'done', else 'not_started'.
-- Run before starting new server replicas (prevents old-server completions from racing backfill).

ALTER TABLE accompaniments
  ADD COLUMN omr_state      TEXT NOT NULL DEFAULT 'not_started'
    CHECK (omr_state IN ('not_started','queued','running','done','failed')),
  ADD COLUMN omr_queued_at   TIMESTAMPTZ,
  ADD COLUMN omr_started_at  TIMESTAMPTZ,
  ADD COLUMN omr_finished_at TIMESTAMPTZ,
  ADD COLUMN omr_error       VARCHAR(2000);

UPDATE accompaniments
   SET omr_state      = 'done',
       omr_finished_at = COALESCE(omr_finished_at, NOW())
 WHERE musicxml_blob_key IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_accompaniments_omr_queue
  ON accompaniments (omr_queued_at, id)
  WHERE omr_state = 'queued';
