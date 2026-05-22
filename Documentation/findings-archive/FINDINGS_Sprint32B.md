# Findings Tracker: Sprint 32b (code)

Editor: Update the **Status** and **Resolution** columns after addressing each finding.
Status values: `OPEN` | `ADDRESSED` | `VERIFIED` | `WONTFIX` | `REOPENED`

| # | Round | Severity | Lens | Tag | Finding | Status | Resolution | Routed |
|---|-------|----------|------|-----|---------|--------|------------|--------|
| 1 | R1 | High | security | student-login-magic-links | Student login magic links are consumed by `GET /student/auth`, exposing the flow to email-client prefetch and query-s... | OPEN |  | R1,R2 |
| 2 | R1 | High | test_quality | concurrent-token-consumption-has | Concurrent token consumption has no test despite being a stated invariant. Add a two-caller race test and assert exac... | OPEN |  | R1,R2 |
| 3 | R1 | High | test_quality | missing-malformed-token-query | Missing and malformed `token` query handling for `GET /student/auth` is untested. Add missing, empty, and non-hex tok... | OPEN |  | R1,R2 |
| 4 | R1 | High | test_quality | handler-level-rate-limiting | Handler-level rate limiting for `POST /student/login` is untested. Add an HTTP integration test that sends 11 request... | OPEN |  | R1,R2 |
| 5 | R1 | High | test_quality | known-email-login-does | Known-email login does not verify mail dispatch. Add a DevMailer assertion that a login email is written for the know... | OPEN |  | R1,R2 |
| 6 | R1 | Medium | security | magic-link-login-does | Magic-link login does not revoke existing student sessions. Delete existing `student_sessions` rows for the student b... | OPEN |  | R1,R2 |
| 7 | R1 | Medium | domain | adr-0001-coverage-asserted | ADR-0001 coverage is asserted without evidence. Quote the existing amendment text or add a Sprint 32B ADR amendment c... | OPEN |  | R1,R2 |
| 8 | R1 | Medium | domain | sprints | `SPRINTS.md` retains the wrong email-hash formula. Correct it to `sha256(lower(email))`; an inline implementation not... | OPEN |  | R1,R2 |
| 9 | R1 | Medium | code_quality | plan-references-sha256-lower | The plan references `sha256(lower(student_email))` but does not name an accessible helper. Specify `hash_token(&email... | OPEN |  | R1,R2 |
| 10 | R1 | Medium | code_quality | issuedlogintoken-exported-withou | `IssuedLoginToken` is exported without a defined struct body. Define its fields in the plan. (File: `server/src/auth/... | OPEN |  | R1,R2 |
| 11 | R1 | Medium | code_quality | check-login-rate-uses | `check_login_rate` uses flat limit parameters instead of the existing `Limits` struct. Use `limits: &Limits` for cons... | OPEN |  | R1,R2 |
| 12 | R1 | Medium | test_quality | cache-control | `Cache-Control: no-store` is asserted on only one handler. Add assertions for the remaining student portal handlers. ... | OPEN |  | R1,R2 |
| 13 | R1 | Medium | test_quality | invalid-email-input-post | Invalid email input for `POST /student/login` is untested. Add empty, bare-word, and malformed-address cases that ret... | OPEN |  | R1,R2 |
| 14 | R1 | Medium | test_quality | rate-limit-window-expiry | Rate-limit window expiry is untested. Add a boundary test proving attempts outside the window do not count. (File: `s... | OPEN |  | R1,R2 |
| 15 | R1 | Medium | test_quality | student-recording-tests-allow | Student recording tests allow either redirect or blob response despite the plan choosing redirect. Require HTTP 302, ... | OPEN |  | R1,R2 |
| 16 | R1 | Medium | test_quality | best-effort-upload-behavior | Best-effort upload behavior on account-lookup DB failure is untested. Add a test proving upload still succeeds with `... | OPEN |  | R1,R2 |
| 17 | R1 | Low | security | devmailer-login-url-redaction | DevMailer login URL redaction lacks a trace assertion. Add a test proving the login URL token is not logged. (File: `... | OPEN |  | R1,R2 |
| 18 | R1 | Low | security | post-student-login-has | `POST /student/login` has no CSRF protection. Add a signed, time-bounded form token if this endpoint must resist cros... | OPEN |  | R1,R2 |
| 19 | R1 | Low | security | email-hash-fallback-remains | Email-hash fallback remains brute-forceable after a DB breach. Schedule removal once `student_account_id` backfill co... | OPEN |  | R1,R2 |
| 20 | R1 | Low | test_quality | empty-dashboard-states-untested | Empty dashboard states are untested. Add a test for no teachers and no recordings. (File: `server/tests/http_student_... | OPEN |  | R1,R2 |
| 21 | R1 | Low | test_quality | post-student-login-with | `POST /student/login` with an existing session is unspecified. Define behavior and add a test. (File: `server/src/htt... | OPEN |  | R1,R2 |
| 22 | R1 | Low | code_quality | get-student-index-misleading | `get_student_index` is a misleading handler name. Rename it to `get_student_signin`. (File: `server/src/http/student_... | OPEN |  | R1,R2 |
| 23 | R1 | Low | code_quality | login-rate-limiting-uses | Login rate limiting uses a different persistence pattern than invite rate limiting without explanation. Document the ... | OPEN |  | R1,R2 |
| 24 | R1 | Low | code_quality | dashboard-handler-scope-too | Dashboard handler scope is too large for one handler. Extract `StudentDashboardData` and `load_dashboard`. (File: `se... | OPEN |  | R1,R2 |
| 25 | R2 | Medium | test_quality | fallback-recording-fixture-canno | The fallback recording fixture cannot create email-hash-only rows because `insert_recording_for_student` always write... | OPEN |  | R1,R2 |
| 26 | R2 | Medium | code_quality | check-login-rate-uncompilable | `check_login_rate` is uncompilable as specified. `window_secs` exists both inside `Limits` and as a separate paramete... | OPEN |  | R1,R2 |
| 27 | R2 | Medium | code_quality | student-login-route-registration | Student login route registration conflicts with the handler and form action. The form posts to `/student/login`, but ... | OPEN |  | R1,R2 |
| 28 | R2 | Low | test_quality | post-student-auth-lacks | `POST /student/auth` lacks an explicit `Cache-Control: no-store` test. Add `test_post_student_auth_cache_control_no_s... | OPEN |  | R1,R2 |
| 29 | R1 | High | test_quality | server-test-suite-cannot | The server test suite cannot compile because `student_login` is not exported, `Mailer` lacks `send_student_login`, an... | OPEN |  | R1 |
| 30 | R1 | High | test_quality | teacher | `teacher.test.js` Sprint-32C tests are source-scan only and provide no behavioral coverage for `renderIdentityChip` o... | OPEN |  | R1 |
| 31 | R1 | Medium | security | student-login-tokens-placed | Student login tokens are placed in the query string and can appear in server, CDN, and proxy logs for the full token ... | OPEN |  | R1 |
| 32 | R1 | Medium | security | prior-student-session-revocation | Prior student session revocation errors are silently discarded before issuing a new session. (File: `server/src/http/... | OPEN |  | R1 |
| 33 | R1 | Medium | code_quality | get-teacher-students-fetches | `get_teacher_students` fetches active students without a server-side limit. (File: `server/src/http/teacher_invite.rs... | OPEN |  | R1 |
| 34 | R1 | Medium | code_quality | student-login-attempts-has | `student_login_attempts` has no cleanup path and will grow without bound. (File: `server/src/cleanup.rs`, Location: `... | OPEN |  | R1 |
| 35 | R1 | Medium | code_quality | renderstudents-exceeds-project-f | `renderStudents` exceeds the project function-length threshold. (File: `web/assets/dashboard.js`, Location: `renderSt... | OPEN |  | R1 |
| 36 | R1 | Medium | test_quality | revoke-failure-behavior-untested | Revoke failure behavior is untested in `dashboard.test.js`. (File: `web/assets/tests/dashboard.test.js`) (Source: Tes... | OPEN |  | R1 |
| 37 | R1 | Medium | test_quality | dashboard-revoke-dom-removal | The dashboard revoke DOM-removal test name overstates its assertion. (File: `web/assets/tests/dashboard.test.js`, Loc... | OPEN |  | R1 |
| 38 | R1 | Medium | test_quality | prior-session-count-cross | `prior_session_count` cross-teacher isolation is untested. (File: `server/src/auth/student.rs`, Location: `prior_sess... | OPEN |  | R1 |
| 39 | R1 | Low | security | get-invite-form-interpolates | `get_invite_form` interpolates `slug` into HTML without escaping, relying on the current slug charset invariant. (Fil... | OPEN |  | R1 |
| 40 | R1 | Low | test_quality | test-login-token-hash | `test_login_token_hash_not_raw_in_db` contains a tautological assertion. (File: `server/tests/http_student_portal.rs`... | OPEN |  | R1 |
| 41 | R1 | Low | test_quality | http-student-portal-missing | `http_student_portal` is missing from the nextest priority list. (File: `.config/nextest.toml`) (Source: Test Quality... | OPEN |  | R1 |
| 42 | R1 | Low | code_quality | dashboard | `dashboard.js` has a misleading CommonJS exposure comment. (File: `web/assets/dashboard.js`, Location: line 265) (Sou... | OPEN |  | R1 |
