-- Migration: 0022_extra_pdf_blob_keys
-- Allows an accompaniment asset to be backed by multiple ordered PDFs.
-- The first PDF is kept in pdf_blob_key (unchanged); additional parts go here.
ALTER TABLE accompaniments
    ADD COLUMN IF NOT EXISTS extra_pdf_blob_keys TEXT[] NOT NULL DEFAULT '{}';
