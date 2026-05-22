// File: server/src/http/teacher_shares.rs
// Purpose: Teacher share management endpoints — list, create, and delete student shares.
// Role: GET/POST /teach/:slug/library/assets/:id/shares,
//       DELETE /teach/:slug/library/assets/:id/shares/:student_id
// Exports: (handlers registered via http/mod.rs)
// Depends: axum, sqlx, AppState, library::require_slug_owner
// Last updated: Sprint 34 (2026-05-22) -- TDD red phase: stub module only
