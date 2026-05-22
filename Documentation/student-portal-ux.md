# Student Portal — UX Design

_singing-bridge · Designed 2026-05-22 · Sprints 34–38_

---

## Navigation model

The student dashboard gains a persistent top navigation bar. On mobile (≤ 600 px) this
renders as a bottom tab bar to keep thumb reach comfortable.

```
[ Home ]  [ Library ]  [ Practice ]  [ Recordings ]
```

Each tab is a full page load (no SPA routing). The active tab is highlighted. The nav
bar is absent from the in-lesson session page (`/teach/:slug`) to keep session UI clean.

---

## Home (`/student/dashboard`)

```
┌─────────────────────────────────────────────────┐
│  Hi, Sarah                                       │
│  Studying with Ms. Jones                         │
│                                                 │
│  ┌──────────────────┐  ┌──────────────────┐    │
│  │  Join a lesson   │  │ Start practicing  │    │
│  │  /teach/jones    │  │                   │    │
│  └──────────────────┘  └──────────────────┘    │
│                                                 │
│  Recent                                         │
│  ── Lesson · 20 May · Ms. Jones · 45 min  ▶    │
│  ── Practice · 22 May · Nessun Dorma · 3:47 ▶  │
│  ── Shared with you · Caro Mio Ben              │
└─────────────────────────────────────────────────┘
```

**"Join a lesson"** — links to `/teach/{slug}` for the student's teacher. Slug is fetched
from the teacher's current room via the existing `teacher_students` relationship. Button
label shows the slug so the student can confirm it is the right room.

**"Start practicing"** — links to `/student/practice`.

**Recent** — a unified feed of the three most recent events across recordings and library.
Each row is clickable: lesson recording → recordings page; practice recording → recordings
page; new share → library page.

---

## Library (`/student/library`)

```
┌─────────────────────────────────────────────────┐
│  Library                           [nav tabs]    │
│                                                 │
│  Teacher-Shared                                 │
│  ─────────────────────────────────────────────  │
│  🎵 Nessun Dorma (Puccini)                      │
│     Shared by Ms. Jones  ·  score available     │
│     [Open in Practice Room]                     │
│                                                 │
│  🎵 Caro Mio Ben (Giordani)                     │
│     Shared by Ms. Jones                         │
│     [Open in Practice Room]                     │
│                                                 │
│  My Tracks                                      │
│  ─────────────────────────────────────────────  │
│  ┌─────────────────────────────────────────┐   │
│  │  + Upload audio track                    │   │
│  │  WAV or MP3 · up to 100 MB              │   │
│  │  [Choose file]  or drag and drop         │   │
│  └─────────────────────────────────────────┘   │
│                                                 │
│  🎵 Warmup scale Bb.wav          22 May 2026    │
│     2:14 · 24 MB                                │
│     [Open in Practice Room]  [Delete]           │
└─────────────────────────────────────────────────┘
```

### Teacher-Shared section

- Sorted newest-share-first.
- Each row shows: track title, teacher attribution ("Shared by Ms. Jones"), and a
  "score available" badge if the accompaniment has rasterised pages.
- "Open in Practice Room" navigates to `/student/practice?shared=<accompaniment_id>`,
  pre-loading that track.
- Students cannot download, rename, or delete shared tracks.
- Empty state: "Your teacher hasn't shared any tracks with you yet."

### My Tracks section

**Upload UI:**
- Drag-and-drop zone that falls back to a file input on click.
- Client-side MIME check (`file.type`) and size check before upload begins.
- Progress bar during upload. On completion: new row appears at top of list.
- On error: inline message below the upload zone (not a page reload).
- Title defaults to the filename (without extension). Inline rename after upload.

**Own track row:**
- Shows title, duration, file size, upload date.
- "Open in Practice Room" navigates to `/student/practice?own=<student_asset_id>`.
- "Delete" — confirmation prompt: "Delete this track? This cannot be undone." Soft-deletes;
  row disappears immediately.

Empty state: "Upload your first audio track to practice with."

---

## Practice Room (`/student/practice`)

### Idle state (no recording in progress)

```
┌─────────────────────────────────────────────────┐
│  Practice Room                       [nav tabs]  │
│                                                 │
│  Track                                          │
│  ┌─────────────────────────────────────────┐   │
│  │ No track selected           [Select ▼]  │   │
│  └─────────────────────────────────────────┘   │
│                                                 │
│  Mic                                           │
│  ████████████░░░░░░░░  listening               │
│                                                 │
│  ┌──────────────────────────────────────┐      │
│  │          [● Start Recording]          │      │
│  └──────────────────────────────────────┘      │
└─────────────────────────────────────────────────┘
```

### Track picker (dropdown)

```
┌─ Select track ──────────────────────────────┐
│  — No track —                               │
│  ─ Teacher Shared ────────────────────────  │
│  Nessun Dorma (Puccini)                     │
│  Caro Mio Ben (Giordani)                    │
│  ─ My Tracks ─────────────────────────────  │
│  Warmup scale Bb.wav                        │
└─────────────────────────────────────────────┘
```

### With a track selected

```
┌─────────────────────────────────────────────────┐
│  Practice Room                       [nav tabs]  │
│                                                 │
│  Track                                          │
│  ┌─────────────────────────────────────────┐   │
│  │ Nessun Dorma (Puccini)      [Change ▼]  │   │
│  │ ▶ / ■  ━━━━━━━━━━━░░░░░░░  1:23 / 3:42 │   │
│  └─────────────────────────────────────────┘   │
│                                                 │
│  Score                                         │
│  ┌─────────────────────────────────────────┐   │
│  │ [rasterised score page, bar highlighted] │   │
│  │ [Show score / Hide score toggle]         │   │
│  └─────────────────────────────────────────┘   │
│                                                 │
│  Mic                                           │
│  ████████████░░░░░░░░  listening               │
│                                                 │
│  ┌──────────────────────────────────────┐      │
│  │          [● Start Recording]          │      │
│  └──────────────────────────────────────┘      │
└─────────────────────────────────────────────────┘
```

Score view:
- Appears only when a teacher-shared accompaniment with rasterised pages is selected.
- Driven by the audio playhead position using existing bar coordinate data.
- On mobile, score collapses behind a "Show score" toggle to preserve vertical space.
- Own uploads never show a score view.

### Recording in progress

```
│  ● 0:47              signal: ████████████░░    │
│                                                 │
│                      [■ Stop Recording]         │
```

- Timer counts up.
- Level meter updates in real time.
- Track continues playing (speaker only; only mic is captured).
- Navigation is blocked with a browser `beforeunload` warning.

### After stopping

```
│  ┌─────────────────────────────────────────┐   │
│  │  Save this recording?                    │   │
│  │                                          │   │
│  │  Title  [Practice — 22 May 2026      ]  │   │
│  │                                          │   │
│  │     [Save]          [Discard]            │   │
│  └─────────────────────────────────────────┘   │
```

- Save uploads the blob + title to `/api/student/practice/recordings`. Progress spinner
  shown during upload. On success: "Saved. Your teacher has been notified." Toast.
- Discard drops the in-memory blob. No server call.

---

## Recordings (`/student/recordings`)

```
┌─────────────────────────────────────────────────┐
│  Recordings                        [nav tabs]    │
│                                                 │
│  Lesson Recordings                              │
│  ─────────────────────────────────────────────  │
│  20 May 2026  ·  Ms. Jones  ·  45 min          │
│  [▶ Play]  [⬇ Download]                         │
│                                                 │
│  14 May 2026  ·  Ms. Jones  ·  38 min          │
│  [▶ Play]  [⬇ Download]                         │
│                                                 │
│  My Practice Recordings                        │
│  ─────────────────────────────────────────────  │
│  22 May 2026  ·  Nessun Dorma  ·  3:47        │
│  [▶ Play]  [⬇ Download]  [Delete]              │
│                                                 │
│  21 May 2026  ·  Warmup  ·  2:10               │
│  [▶ Play]  [⬇ Download]  [Delete]              │
└─────────────────────────────────────────────────┘
```

**Lesson Recordings** — existing system. Authenticated access via `sb_student_session`.
Play opens a native audio player. Download uses `Content-Disposition: attachment`.

**My Practice Recordings** — new. Same play and download. Delete is soft; row disappears
immediately with an undo toast ("Deleted. Undo" — 5 second window).

Empty states:
- No lesson recordings: "No lesson recordings yet. Recordings will appear here after
  your first lesson."
- No practice recordings: "No practice recordings yet. Go to Practice Room to get
  started."

---

## Teacher additions

### Library page — share button

Each accompaniment card gains a "Share" button alongside existing Edit and Delete:

```
🎵 Nessun Dorma         [Edit]  [Share ↗]  [Delete]
   Shared with 2 students
```

"Shared with N students" badge appears below the title when at least one share exists.
Badge is absent (not "Shared with 0 students") when no shares exist.

### Share modal

```
┌─ Share "Nessun Dorma" ──────────────────────┐
│ Choose students to give access:              │
│                                              │
│  ☑  Sarah Mitchell                          │
│  ☐  James Cooper                            │
│  ☑  Priya Sharma                            │
│                                              │
│  (no students yet — invite via Students tab) │
│                                              │
│                      [Cancel]  [Save]        │
└──────────────────────────────────────────────┘
```

- Modal shows all students in `teacher_students` with `status = 'active'`.
- Pre-ticked: students who already have a share for this accompaniment.
- Save calls `POST .../share` with the full new list, replacing prior shares atomically.
- Empty state (no students yet): explanatory message with link to the Students tab.

### Recording list — student practice filter

New filter row above the recording list:

```
Show: [All ▼]     options: All | Lessons | Student Practice
```

When "Student Practice" or "All" is selected, practice recordings from active students
appear in the list, sorted newest-first alongside lesson recordings. Each practice row
shows a "Solo" badge:

```
22 May 2026  ·  Sarah Mitchell  ·  Solo  ·  3:47
[▶ Play]
```

Teachers can play but not delete student practice recordings. Delete is the student's
action only.

---

## Mobile behaviour summary

| Screen | Mobile (≤ 600 px) adaptation |
|--------|------------------------------|
| Nav | Bottom tab bar; icon + label |
| Library upload | Full-width drop zone; file picker on tap |
| Practice Room | Score view collapsed behind toggle; controls full-width at bottom |
| Recordings | Full-width rows; Play / Download stacked vertically per row |
| Share modal | Full-screen sheet from bottom |
