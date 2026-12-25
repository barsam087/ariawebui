# AriaWebUI — Project Brief & Stack Decisions

> **Status:** implemented — see [PLAN.md](PLAN.md) for the phased plan / verification record and [USAGE.md](USAGE.md) for quick start, configuration, backups, and security notes.
> **Audience:** originally written as the brief for the implementing agent; kept as the stack/spec reference. New users should start with [USAGE.md](USAGE.md).
> **Implementation plan:** see [PLAN.md](PLAN.md) for the phase-by-phase execution plan (contracts, task checklists, verification gates).
> **One-liner:** a simple, self-hosted web UI for [aria2](https://github.com/aria2/aria2) with persistent download queues and scheduled downloads, shipped as **one small Docker container** that runs both `aria2c` and the web app.
>
> **Hard constraints (updated):** **low RAM, low CPU, small Docker image** are first-class requirements, not nice-to-haves. The backend language and container layout below were chosen for them. Do not reintroduce Python/Node runtimes into the final image.

---

## 1. Requirements

### Must have

| # | Requirement |
|---|-------------|
| R1 | Add downloads by HTTP/HTTPS/FTP URL, magnet link, `.torrent` upload, and Metalink upload. |
| R2 | Live view of active downloads: progress, speed, ETA, connections, files. Pause / resume / cancel. |
| R3 | **Queues**: named queues with per-queue concurrency caps, pause flags, and recurring open windows; jobs wait in a user-orderable queue; global cap defaults to 3. Works across restarts. |
| R4 | **Scheduled downloads**: a job can be set to start at a future date/time; optionally repeat (daily / weekly). Works across restarts. |
| R5 | **Single Docker container** containing both `aria2c` and the web UI/app. One published port (the web UI). |
| R6 | Persistent history of completed/failed jobs with error messages and retry. |
| R7 | Basic settings (max concurrent downloads, fallback global speed limits, seeding time) plus time-of-day bandwidth rules (weekly local-time windows overriding the fallback limits). |
| R8 | Single-user friendly: optional password gate, safe defaults, no manual aria2 configuration required. |
| R9 | **Resource budget:** image ≤ 60 MB on disk, idle container RSS ≤ 45 MB total, ~0 % CPU when idle (see §5). |

### Non-goals (do not build unless asked later)

- Multi-user accounts / per-user permissions.
- Connecting to remote/external aria2 daemons (we always spawn our own).
- RSS auto-downloaders, browser extension, media streaming, full file manager, torrent search.
- Kubernetes/HA, horizontal scaling. Single replica, single process, SQLite.

---

## 2. Stack decision (use this)

| Layer | Choice | Why |
|-------|--------|-----|
| **aria2** | `aria2c` 1.37.x via `apk add aria2` in the runtime image | The download engine. Spawned and supervised by the app as a child process. |
| **Backend** | **Rust** (stable, edition 2024) + **axum** + **tokio** | Single-digit-MB idle RSS, negligible CPU, one static binary. The backend is simple: REST + a few event-driven tasks + JSON-RPC client + SQLite. |
| **aria2 client** | **Own JSON-RPC client** over `reqwest` (`default-features = false`, `features = ["json"]` — no TLS, RPC is localhost HTTP) | ~150 lines for the ~20 methods we use. Drops any Python dependency; gives exact control over payload `keys` (less CPU/bandwidth). |
| **Persistence** | **SQLite** via **rusqlite** (`bundled` feature — compiles SQLite into the binary) behind one `Arc<Mutex<Connection>>` | No system lib, no runtime, no ORM. WAL mode, 2 MB cache. DB is the **source of truth** for jobs, queue, schedules, settings. |
| **Scheduling** | **Event-driven tokio task**: `sleep_until(next_due)` woken early by a `Notify` | Zero wakeups when nothing is scheduled. No cron/APScheduler/Celery/Redis. |
| **Queue dispatch** | **Event-driven tokio task** woken by `Notify` on job/slot changes | No busy tick loop. |
| **aria2 state sync** | **Adaptive poller task**: polls `aria2` at 1 s **only while at least one job is downloading**; fully off when idle | Polling is required for progress anyway; gating it makes idle CPU literally zero. |
| **Live updates** | `tokio::sync::broadcast` → **SSE** (`axum::response::Sse`) at `GET /api/events` | One-way, simple, no WebSocket plumbing. Deltas only (changed jobs + stats). |
| **Frontend** | **React 19 + TypeScript + Vite + Tailwind CSS v4**, static build served by axum via `tower-http::ServeDir` (SPA fallback to `index.html`) | No Node in the runtime image. Bundle (~90 KB gzipped) is noise vs the image size — don't switch frameworks "for size". |
| **Rust crates** | `axum`, `tokio`, `tokio-util` (CancellationToken), `serde`/`serde_json`, `reqwest`, `rusqlite` (bundled), `chrono` + `chrono-tz`, `tower-http` (ServeDir, CompressionLayer, TraceLayer), `tracing` + `tracing-subscriber`, `anyhow`, `thiserror`; dev: `tempfile` | Small, boring, well-known. Avoid heavy crates (`sqlx`, `openssl`, `regex`, `actix`, embedded TLS). |
| **Packaging** | Multi-stage `Dockerfile`: `node:24-alpine` (frontend build, discarded) → `rust:1-alpine` (static musl binary) → `alpine:3.22` runtime with `aria2`, `ca-certificates`, `tini` | ~40–55 MB on disk, ~20 MB compressed. No Python, no Node, no package manager in the final image. |
| **Tooling** | `cargo fmt`, `clippy -D warnings`, `cargo test`; binary has an `ariawebui healthcheck` subcommand | Healthcheck needs no `curl`/`wget` in the image. |

---

## 3. Why Rust, and alternatives considered

**Verdict: yes, Rust is a good choice here** — with the resource constraints it is the best fit among mainstream options, and this app is simple enough that Rust's usual costs stay small.

**What Rust buys us**

| | Rust (axum) | Python (FastAPI) | Go |
|---|---|---|---|
| Backend idle RSS | ~5–15 MB | ~70–120 MB | ~10–20 MB |
| Backend CPU during 1 s polling | microseconds per tick | ~10× the JSON parse/alloc cost | ~2–3× Rust |
| Runtime image (backend only) | 1 static binary, 8–14 MB | base + venv, ~150–200 MB | 1 static binary, 12–20 MB |
| Full image with aria2 (on disk) | **~40–55 MB** | ~210–250 MB | ~45–60 MB |
| Cold start | milliseconds | ~1 s | milliseconds |

**What it costs (plan for these, they are all small)**

- **Compile time.** First build of tokio+axum+reqwest+rusqlite is a few minutes; incremental builds are seconds. Mitigate in Docker with the dependency-caching pattern in §10 (or `cargo-chef`) and never rebuild from scratch locally without `target/` caching.
- **We write the aria2 client ourselves.** That is ~150 lines for the methods in §6, and it removes `aria2p` (Python-only) and `requests` from the picture. Net win for size and control.
- **musl/Alpine build needs C tooling for `rusqlite`'s bundled SQLite:** `apk add musl-dev gcc` in the builder stage only. The runtime image needs nothing.
- **Signal handling:** add `tini` as PID 1 (tiny, ~30 KB) and still handle `SIGTERM` in Rust for graceful aria2 shutdown.
- **More explicit code** (error enums, `Arc`/`Mutex` wiring). Keep it boring: concrete types, `anyhow` in handlers, `thiserror` for `AppError` with an `IntoResponse` impl.

**Alternatives rejected**

- **Python + FastAPI + aria2p** (the earlier draft): fastest to write, but the backend alone costs 70–120 MB RSS and ~150–200 MB of image. Fails R9. Do not use.
- **Go** (chi/echo + `modernc.org/sqlite`): legitimate close second — faster compiles, nearly the same footprint (slightly larger binary and RSS, GC pauses irrelevant here). Pick Go **only** if Rust compile times become a real blocker; the architecture in this README is language-agnostic.
- **Node/Next.js full-stack:** worst RAM and image size; rejected.
- **Static frontend talking straight to aria2 (AriaNg-style) with no backend:** tiny, but no persistent app-side queue, no scheduler, and the RPC secret would have to live in the browser. Rejected.

---

## 4. Architecture

```
 Browser ── HTTP /api/*  +  SSE /api/events ──►  ariawebui (Rust binary; tini as PID 1)
                                                   │
                                                   ├─ axum router ──► api handlers ──► JobService ──► SQLite /config/app.db
                                                   │                                  (Arc<Mutex<Connection>>)
                                                   ├─ scheduler task   : sleep until next scheduled_at (Notify-woken)
                                                   ├─ dispatcher task  : fill free slots from queue (Notify-woken)
                                                   ├─ poller task      : runs ONLY while jobs are downloading (1 s)
                                                   ├─ broadcast::Sender<Event> ──► SSE clients
                                                   └─ Aria2Gateway (JSON-RPC, 127.0.0.1:6800, token secret)
                                                          │ spawns + supervises child (restart on crash)
                                                          ▼
                                                       aria2c ──writes──► /downloads (volume)
```

**Key principles**

1. **Single container, one app process + one `aria2c` child.** The Rust app spawns `aria2c` on startup with `--stop-with-process=<own pid>` (so an orphan can never linger), restarts it with backoff if it exits unexpectedly, and shuts it down gracefully on `SIGTERM` (via `tini`). No supervisord/s6.
2. **No periodic work at idle.** Scheduler and dispatcher sleep on `Notify`; the poller is disabled when nothing is downloading. An idle container should show ~0.0 % CPU and no periodic log lines.
3. **SQLite is the source of truth** for jobs, queue order, schedules, and settings. aria2 is an execution engine we reconcile against on boot.
4. **All aria2 RPC stays inside the container** on `127.0.0.1:6800` with an auto-generated token secret. Only port 8080 is exposed; the browser never talks to aria2.
5. **One `Arc<Mutex<Connection>>` and one `Arc<Mutex<Jobs>>`-style state guard** coordinate API handlers, scheduler, dispatcher, and poller. SQLite queries take microseconds; **never hold the DB lock across `.await` on an aria2 RPC call.** Pattern: lock → read needed rows → drop lock → await RPC → lock → write results.
6. **Everything needed to re-submit a job lives in the DB** (`source`, `source_file`, `options`). That is what makes crash recovery trivial.

### How the tasks coordinate

| Task | Wakes on | Does |
|------|----------|------|
| **scheduler** | `sleep_until(next_scheduled_at)` or `schedule_notify` (create/edit/delete/start-now) | Moves due `scheduled` jobs → `queued`; advances/creates repeat occurrences; notifies dispatcher. |
| **dispatcher** | `dispatch_notify` (any job/slot/queue change, scheduler fire, poller completion) or `sleep_until(next queue-window boundary)` when a closed queue has queued work | Walk queues in `position` order; while the global queue is not paused and global active < `maxConcurrent`, for each queue with free per-queue cap (`queue.maxConcurrent ?? settings.maxConcurrent`): open, non-paused queues take the next `queued` job; paused/closed queues take only `queued` jobs explicitly marked `manual_start` by the user. Submit → save GID, status `downloading`; then notify poller. |
| **bandwidth** | `bandwidth_notify` (settings/rule mutation) or `sleep_until(next speed-rule boundary)`; otherwise parked | Compute `effective_limits(now, rules, fallback)` (first enabled matching rule by `position`) and call `changeGlobalOption` only when the effective download/upload pair changed. |
| **poller** | 1 s `interval` **only while** >=1 job is `downloading` (or just submitted and awaiting its first GID/metadata resolution); otherwise parked on a `Notify` from dispatcher/API | `tellActive` (with `keys`) -> reconcile progress/status -> on GID disappearance `tellStatus(gid)` for final state -> detect stalled active non-seeder jobs (zero speed for 60 s: `forceRemove` + `removeDownloadResult`, then failure/auto-retry) -> DB writes only on change -> broadcast deltas -> when active count drops, notify dispatcher. When nothing is downloading it exits/cancels its interval. |
| **SSE handler** | client connects | Send full snapshot (jobs + overview + queues from DB), then forward broadcast events; keepalive comment every 15 s. On `Lagged`, send `resync`. |

`aria2.pause` → `paused` frees a slot → notify dispatcher. Resume with a free slot calls `unpause` directly; with no free slot keeps the paused GID, sets status `queued`, and dispatcher unpauses it when a slot frees (see §7).

---

## 5. Resource budget & performance rules

| Metric | Budget | How to verify |
|--------|--------|---------------|
| Final image size (on disk) | **≤ 60 MB** (expect ~40–55) | `docker image inspect --format '{{.Size}}'` |
| Idle container RSS (total, all processes) | **≤ 45 MB** (app ≤ 12 MB, aria2 ≤ 25 MB typical) | `docker stats --no-stream` |
| Idle CPU | ~0.0 % (no periodic polling, no periodic log) | `docker stats` at idle |
| Active job (1 download, 1 UI, 1 s poll) — app CPU | < 1 % of a core | `docker stats` |
| App cold start to healthy | < 1 s | healthcheck timing |

**Rules (non-negotiable in review)**

1. **Adaptive polling only.** Poll `tellActive` with an explicit `keys` list every 1 s **only while a job is downloading or was just submitted and has no observed GID yet**. Don't poll `tellStopped`/`tellWaiting` on every tick: use `tellStatus(gid)` for a tracked GID that vanished from active (that returns `complete`/`error`/`removed` + error info). When no job is downloading, no RPC happens at all.
2. **Event-driven scheduler and dispatcher** (`Notify` + `sleep_until`), no 1 s tick loops. The scheduler must recompute its sleep when a job is created/edited/deleted (wake via `Notify`).
3. **DB writes only on change.** Keep last-known per-GID progress in memory; if progress/status didn't change since the last poll, skip the `UPDATE`. Progress changes → at most one small `UPDATE` per active job per second.
4. **SQLite pragmas on open:** `journal_mode=WAL`, `synchronous=NORMAL`, `busy_timeout=2000`, `cache_size=-2000` (2 MB), `mmap_size=0`, `foreign_keys=ON`. One connection, kept open.
5. **SSE deltas only.** Broadcast changed jobs + compact stats (`downloadSpeed`, `uploadSpeed`, active/waiting counts). Never resend the full job list every second. Bounded broadcast channel (e.g. 64); slow clients get `resync`.
6. **aria2 memory knobs** (see §6.1): `--disk-cache=4M` (or `0` for lowest RAM at the cost of syscalls; default is 16 MiB), `--max-download-result=200`, `--summary-interval=0`, `--console-log-level=warn`, `--log-level=warn`, `--file-allocation=none`. Don't use `--save-session`/`--input-file` (the DB is the source of truth).
7. **Rust release profile** (`backend/Cargo.toml`):
   ```toml
   [profile.release]
   opt-level = "z"
   lto = true
   codegen-units = 1
   panic = "abort"
   strip = true
   ```
   Expected binary 8–14 MB. No TLS stack in `reqwest` (localhost HTTP only). Don't pull in `tokio` `full` — enable only `rt-multi-thread`, `macros`, `net`, `time`, `sync`, `process`, `signal`, `io-util`. Consider `#[tokio::main(flavor = "multi_thread", worker_threads = 2)]` to cap threads on big hosts.
8. **Frontend:** no polling fallback (SSE + snapshot refetch on reconnect/error only); memoize job rows so a 1 s update doesn't re-render the whole list; serve hashed assets with `Cache-Control: immutable, max-age=31536000`, `index.html` with `no-cache`; optional gzip/brotli via `tower-http` `CompressionLayer`.
9. **Image hygiene:** no `curl`/`wget`/`bash`/`python`/`node` in the runtime image (Alpine busybox is there anyway; healthcheck uses the binary itself); `.dockerignore` excludes `target/`, `node_modules/`, `dist/`, `config/`, `downloads/`; frontend and Rust build stages are discarded.

---

## 6. aria2 integration reference (the part that bites)

### 6.1 Launching aria2c

The app passes the flags it controls on the command line (CLI overrides `--conf-path=/config/aria2.conf` if the user created one):

```
aria2c --enable-rpc=true
       --rpc-listen-all=false --rpc-listen-port=6800 --rpc-secret=<secret>
       --dir=/downloads --continue=true
       --disk-cache=4M                          # RAM knob: 0 = no cache, default 16M
       --max-concurrent-downloads=64            # app dispatcher enforces the real limit
       --max-download-result=200
       --file-allocation=none                   # avoid slow preallocation stalls
       --auto-file-renaming=true --allow-overwrite=false
       --bt-save-metadata=true
       --summary-interval=0 --console-log-level=warn --log-level=warn
       --log=/config/aria2.log
       --stop-with-process=<app pid>
       --daemon=false
```

- **Secret:** use `ARIA2_RPC_SECRET` env if set; else generate 32 random hex chars on first boot and persist to `/config/.rpc-secret` (mode 0600). Pass to aria2 via the config file or args, hand to the gateway. Never log it.
- **aria2.conf:** if `/config/aria2.conf` exists, pass `--conf-path` for user extras (DHT ports, BT settings, headers). App-controlled flags above are on the CLI so a user conf cannot override `enable-rpc`, `rpc-listen-*`, `dir`, `secret`, `stop-with-process`.
- **Readiness:** retry `aria2.getVersion` with backoff (up to ~15 s) before starting tasks.
- **Startup order:** spawn aria2c → wait for RPC → reconcile DB with aria2 (§7) → start scheduler → notify dispatcher → start poller lazily.
- **Supervision:** if the child exits unexpectedly, log it, clear GIDs of in-flight jobs after the next successful start (reconcile handles them as missing → re-queue), and respawn with backoff (1 s → 30 s cap). Don't crash the app.
- **Shutdown (`SIGTERM`/`SIGINT` via `tokio::signal::unix`):** set shutting-down flag, cancel scheduler/dispatcher/poller via `CancellationToken`, call `aria2.shutdown` (RPC), wait ≤ 5 s for exit, else `kill()`. Do not call `saveSession` (unused).
- **Log:** `tracing` to stdout with `EnvFilter` (`RUST_LOG=info` default, `warn` for noisy crates). Parse/surface aria2 startup errors.

### 6.2 JSON-RPC essentials

- Endpoint: `POST http://127.0.0.1:6800/jsonrpc`, JSON-RPC 2.0.
- With `--rpc-secret`, the **first parameter is `"token:<secret>"`** for every method.
- Methods we need: `aria2.addUri`, `aria2.addTorrent` (base64-encoded `.torrent`), `aria2.addMetalink` (base64), `aria2.tellStatus`, `aria2.tellActive`, `aria2.tellWaiting(offset, num)`, `aria2.tellStopped(offset, num)`, `aria2.pause`, `aria2.forcePause`, `aria2.unpause`, `aria2.remove`, `aria2.forceRemove`, `aria2.removeDownloadResult`, `aria2.purgeDownloadResult`, `aria2.getGlobalStat`, `aria2.getVersion`, `aria2.getGlobalOption`, `aria2.changeGlobalOption`, `aria2.shutdown`.
- **Status keys to request** (pass in `keys` to shrink payloads and parse cost): `gid, status, totalLength, completedLength, downloadSpeed, uploadSpeed, connections, numSeeders, seeder, dir, files, bittorrent, errorCode, errorMessage, followedBy, following, belongsTo, verifiedLength`.
- aria2 download statuses: `active`, `waiting`, `paused`, `error`, `complete`, `removed`.
- **`pause` vs `forcePause` / `remove` vs `forceRemove`:** the plain variants contact BitTorrent trackers and can stall for seconds. Use `forcePause`/`forceRemove` for snappy UI actions.
- **`addUri(uris, options)`**: `uris` is an array of mirrors for one file; multiple separate jobs = multiple calls. Per-download options: `dir` (absolute, must be under `/downloads`), `out` (filename), `max-download-limit`, `header`, `referer`, `user-agent`, `split`, `max-connection-per-server`, `seed-time`, `select-file`.
- **`addTorrent(base64, uris?, options?)`**: uploads are persisted under `/config/uploads/<job_id>.torrent` so retries and restart re-submission work. Same for `.metalink` → `/config/uploads/<job_id>.metalink`.
- **`changeGlobalOption`** only accepts a subset of options and **does not persist** across aria2 restarts. Keep settings in our DB and re-apply them on every boot.
- **`followedBy` (magnet / Metalink → torrent):** a magnet first produces a *metadata* download with its own GID; when metadata resolves, that entry gets `followedBy: [<real torrent GID>]` (aria2 returns a list of GIDs; the generated download has `following: <metadata GID>`) and the real download starts automatically. Our job tracks the followed GID once that target is visible in aria2 (active, waiting, or stopped entries); while it is not visible yet, keep polling the metadata GID and never overwrite `aria2_gid` with the unresolved target. Resolve `following`/`belongsTo` children when needed, never create a separate job for metadata downloads or entries whose `following`/`belongsTo` points at another GID, and clear `aria2_gid` on terminal transitions/removal.
- **Completion semantics for torrents:** with `--seed-time=0` (our default), a torrent finishes immediately after download and reports `complete`. If seeding is enabled (`seed-time > 0` or `seed-ratio`), `active` + `seeder=yes` means done downloading but still seeding — decide how that counts against `maxConcurrent` (default `seedTime=0` sidesteps this; if seeding is on, count seeding jobs as occupying a slot, or document the exception).
- **Resuming partial downloads:** `--continue=true` makes re-adding the same URI resume from the `.aria2` control file. Torrents resume via `--bt-save-metadata=true` + control files.
- **Existing files / duplicate downloads:** every per-download option map also forces `continue=true`, `allow-overwrite=true`, and `auto-file-renaming=false` (internal, not client-configurable), so re-adding a URI/file resumes or overwrites the target in place instead of failing or creating `name.1.bin`. If aria2 still reports `errorCode` 13 (file already exists), the poller and boot reconcile inspect the target file(s) under `downloadDir`: a complete file (size matches aria2's reported length) marks the job `completed`; a partial file re-queues it for an in-place resume (one bounded attempt is allowed even when `maxRetries=0`). The dispatcher also completes a re-queued job whose persisted `totalLength` matches an already-complete file on disk without resubmitting.
- **`errorCode`** values worth surfacing nicely: 2 timeout, 3 resource not found, 6 network problem, 13 file already exists, 22 HTTP response unexpected, 24 HTTP auth failed, 32 checksum failed. Store `errorCode` + `errorMessage` on the job and show both.

---

## 7. Data model

SQLite, UTC timestamps (epoch seconds — `INTEGER` — is compact and avoids timezone ambiguity). Enable WAL. Schema version in `PRAGMA user_version` with a tiny migrate function (no migration framework).

```sql
CREATE TABLE jobs (
  id               TEXT PRIMARY KEY,          -- uuid4 (uuid crate, v4 feature)
  kind             TEXT NOT NULL,             -- 'uri' | 'magnet' | 'torrent' | 'metalink'
  source           TEXT,                      -- JSON array of URIs (mirrors / magnet string)
  source_file      TEXT,                      -- '/config/uploads/<id>.torrent|.metalink' for uploads
  name             TEXT,                      -- display name; filled from bittorrent.info.name or files[0].path once known
  dir              TEXT NOT NULL DEFAULT '',  -- subdirectory under /downloads (validated, no traversal)
  queue_id         TEXT NOT NULL DEFAULT 'default', -- queues.id; validated in code (no FK via ALTER TABLE)
  options          TEXT NOT NULL DEFAULT '{}',-- JSON: per-download aria2 options (out, headers, limits…)
  status           TEXT NOT NULL,             -- scheduled | queued | downloading | paused | completed | failed | canceled
  position         INTEGER NOT NULL,          -- order within queued/scheduled lists (lower = earlier)
  manual_start     INTEGER NOT NULL DEFAULT 0, -- internal: queued job may start despite paused/closed queue
  paused_by_rule   INTEGER NOT NULL DEFAULT 0, -- internal: paused by a stop-downloads rule window
  retry_count      INTEGER NOT NULL DEFAULT 0, -- automatic retries consumed for this job
  scheduled_at     INTEGER,                   -- UTC epoch seconds; set while status='scheduled'
  repeat_rule      TEXT,                      -- NULL | 'daily' | 'weekly' (same local wall-clock time)
  timezone         TEXT NOT NULL DEFAULT 'UTC', -- IANA name from browser, e.g. 'Europe/Berlin' (for repeat calc)
  aria2_gid        TEXT,                      -- current tracked GID (may be a paused GID while 'queued')
  aria2_status     TEXT,                      -- raw aria2 status for debugging
  seeder           INTEGER NOT NULL DEFAULT 0,
  total_length     INTEGER NOT NULL DEFAULT 0,
  completed_length INTEGER NOT NULL DEFAULT 0,
  error_code       INTEGER,
  error_message    TEXT,
  created_at       INTEGER NOT NULL,
  started_at       INTEGER,
  finished_at      INTEGER,
  updated_at       INTEGER NOT NULL
);
CREATE INDEX jobs_status_pos ON jobs(status, position);
CREATE INDEX jobs_gid ON jobs(aria2_gid);
CREATE INDEX idx_jobs_queue ON jobs(queue_id, status, position);

CREATE TABLE settings (
  key   TEXT PRIMARY KEY,   -- 'maxConcurrent', 'maxOverallDownloadLimit', 'maxOverallUploadLimit', 'seedTime', 'queuePaused', 'split', 'maxConnectionPerServer', 'maxRetries'
  value TEXT NOT NULL       -- JSON-encoded
);

-- Schema v2 (PRAGMA user_version = 2): migration adds these tables plus
-- jobs.queue_id, seeds the built-in 'default' queue, and backfills old jobs.
-- Schema v3 (PRAGMA user_version = 3): adds jobs.manual_start and pauses all
-- existing queues; fresh databases seed the default queue paused.
-- Schema v4 (PRAGMA user_version = 4): adds speed_rules.stop_downloads and
-- jobs.paused_by_rule (tracks downloads paused by a stop-downloads rule).
-- Schema v5 (PRAGMA user_version = 5): adds jobs.retry_count (automatic
-- retry attempts consumed) and settings key 'maxRetries' (default 3, 0 = off).
CREATE TABLE queues (
  id TEXT PRIMARY KEY,                     -- 'default' or uuid-v4
  name TEXT NOT NULL,                      -- unique case-insensitively, trimmed, 1..64 chars
  position INTEGER NOT NULL,               -- dispatch order across queues
  paused INTEGER NOT NULL DEFAULT 1,       -- queues are stopped until explicitly started
  max_concurrent INTEGER,                  -- NULL = settings.maxConcurrent
  schedule_start INTEGER,                  -- minute of day 0..1440; NULL = always open
  schedule_end INTEGER,                    -- minute of day 0..1440, exclusive; may wrap
  schedule_days TEXT NOT NULL DEFAULT '',  -- "" = every day, else CSV "0,1,2,3,4,5,6" (0 = Sunday)
  timezone TEXT NOT NULL DEFAULT 'UTC',
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
CREATE UNIQUE INDEX idx_queues_name ON queues(name COLLATE NOCASE);

CREATE TABLE speed_rules (
  id TEXT PRIMARY KEY,                     -- uuid-v4
  name TEXT NOT NULL,
  position INTEGER NOT NULL,               -- evaluation order (first enabled match wins)
  enabled INTEGER NOT NULL DEFAULT 1,
  start_minute INTEGER NOT NULL,           -- 0..1440
  end_minute INTEGER NOT NULL,             -- 0..1440 exclusive, may wrap
  days TEXT NOT NULL DEFAULT '',           -- "" = every day, else CSV 0..6 (0 = Sunday)
  timezone TEXT NOT NULL DEFAULT 'UTC',
  download_limit INTEGER NOT NULL DEFAULT 0, -- bytes/s, 0 = unlimited
  upload_limit INTEGER NOT NULL DEFAULT 0,
  stop_downloads INTEGER NOT NULL DEFAULT 0, -- 1 = pause all downloads during the window
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);
```

- **Migrations** run automatically on boot in `db.rs::migrate`, in place and idempotently: v1 adds `queues`/`speed_rules`, creates the `default` queue, and backfills every existing job to `queue_id = 'default'`; v3 adds `jobs.manual_start` and pauses all existing queues; v4 adds `speed_rules.stop_downloads` and `jobs.paused_by_rule`; v5 adds `jobs.retry_count` and seeds `maxRetries = 3`. Fresh databases seed the `default` queue paused. New queues are created paused. `PRAGMA user_version` becomes `5`. Back up `config/` before upgrading.
- **Uploads** live in `/config/uploads/`; **downloads** in `/downloads` (never store download data in SQLite).
- `source_file` + `source` + `options` must contain everything needed to **re-submit** a job after a crash.
- `dir` subdirectory is optional; resolve to `/downloads/<dir>` and reject `..`, absolute paths, or anything escaping `/downloads`.

### Job state machine

```
 create ──┬─ (no scheduled_at, or in past) ───────────────► queued
          └─ (scheduled_at in future) ───────────────────► scheduled ──(due)──► queued

 queued ──(dispatcher: active < maxConcurrent & !queuePaused)──► downloading   [add* → save GID]
 queued ──(cancel)──► canceled

 downloading ──(user pause / forcePause)──► paused        [GID kept; does NOT occupy a concurrency slot]
 downloading ──(user cancel: forceRemove + removeDownloadResult)──► canceled
 downloading ──(aria2 complete)──► completed
 downloading ──(aria2 error)──► failed                     [store errorCode/errorMessage]

 paused ──(resume, slot free: unpause)──► downloading
 paused ──(resume, no slot: keep GID, status=queued; dispatcher unpauses when slot frees)──► queued
 paused ──(cancel: forceRemove + removeDownloadResult)──► canceled

 failed ──(retry)──► queued                                [clear GID/error, resubmit later]
 scheduled/queued/failed/completed/canceled ──(delete)──► row removed (+ removeDownloadResult if GID exists; files optional)
```

- **Active count** = jobs with `status='downloading'` **plus** `queued` jobs that still hold a paused GID (they already exist in aria2 and become active on unpause). Paused jobs don't count. aria2's own `--max-concurrent-downloads` is 64 so the app dispatcher is the only real limit.
- **Queue stopped/paused** is the per-queue default: new queues and the seeded `default` queue start stopped. Queues only promote their `queued` jobs automatically after `POST /api/queues/{id}/resume` and while inside their window.
- **`queuePaused` global toggle** (settings): dispatcher stops promoting every `queued` job, including manual starts; already-downloading jobs continue.
- **Pause frees the slot**, so another queued job may start. Intentional.
- **Stop-downloads bandwidth rule**: when the effective (first matching enabled) rule has `stopDownloads: true`, running downloads are force-paused and marked `paused_by_rule`, new starts are blocked (dispatcher and `resume` both check the effective rule), and queued/scheduled work waits. When the window ends, rule-paused jobs return to `queued` with their GID and resume through the normal queue/cap rules; manually paused or canceled jobs are never auto-resumed. A stop window cannot be overridden by `start-now`/`resume`; those stay queued until it ends.
- **`start-now`** on a `scheduled`/`queued` job: clear `scheduled_at`, move to the front of the queue, set internal `manual_start`, status `queued`, notify dispatcher. A queued job with `manual_start` may start even if its queue is stopped or closed, provided the global queue pause is off and global/per-queue caps allow it; the flag is consumed on dispatch/unpause and cleared on pause/cancel/retry/requeue/move/terminal transitions.
- **`resume`** on a paused job starts that one job directly (unpause) or re-queues it with `manual_start` when no slot is free, using the same manual override rules; it does not resume the queue.
- **Retry** re-submits from `source`/`source_file`; never reuse the failed GID and reset `retry_count` to 0.
- **Automatic retry / stalled downloads**: when an active job transitions to `failed` (aria2 error, GID disappears from aria2, add failure, or reconcile error) and `retry_count < settings.maxRetries`, the transition immediately re-queues the job (`status=queued`, `retry_count += 1`, GID/error/timestamps/progress cleared, appended to its queue, `manual_start`/`paused_by_rule` cleared). The dispatcher then starts it under normal queue/window/cap rules. `maxRetries=0` disables this. An active non-seeder download reporting `downloadSpeed == 0` for the stall timeout (60 s, or shorter when configured for tests) is force-removed from aria2 together with its download result and routed through the same failure/retry transition with message `download stalled`.

### Queue ordering

- Named queues (`queues` table, JSON `Queue`) are dispatched in `position` order. The built-in queue has id `default`; it can be renamed but never deleted. Queues are created stopped (`paused: true`) and the sidebar supports drag-and-drop plus up/down arrow reordering.
- Each queue has a pause flag, an optional per-queue cap (`maxConcurrent`, null = inherit `settings.maxConcurrent`), and an optional recurring local-time open window (`schedule`: `startMinute`/`endMinute` in 0..1440, exclusive end, may wrap midnight; `days` non-empty subset of 0..6 with 0 = Sunday; valid IANA `timezone`). For wrapped windows the day mask refers to the start day; DST gaps shift forward and ambiguous times pick the earlier instant.
- Per-queue `position` is an `INTEGER`; reorders go through `PUT /api/queues/{id}/order {ids:[...]}` (or the alias `PUT /api/queue/order` for the default queue), which rewrites the queue's positions inside one transaction. Queue order is rewritten by `PUT /api/queues/order {ids:[...]}` (permutation of all queue ids).
- New jobs append to the end of their queue's list (max position + 1). "Start now" prepends within its queue. Scheduled jobs become `queued` at the end of their queue when due (due jobs processed in `scheduled_at` order).
- Moving a job (`PATCH /api/jobs/{id}` with `queueId`, or deleting a queue with `?moveTo=`) appends it to the target queue. `queueId` edits are only allowed on jobs in `scheduled`/`queued`; deleting a non-empty queue requires a valid, different `moveTo` otherwise 409.
- Dispatcher: global `queuePaused` halts every queue; a queue is open when not paused and inside its window. New starts fill queues in `position` order respecting each queue's cap and the global `maxConcurrent` cap; earlier queues win and the global cap always wins. Closing a window never pauses running downloads — it only blocks new starts. Individually started jobs (`manual_start`) bypass only their own queue's stopped/closed state and still respect both caps and the global pause.

### Scheduling rules (be precise)

- **Timezone:** store UTC + the job's IANA `timezone` (sent by the browser from `Intl.DateTimeFormat().resolvedOptions().timeZone`). Browser converts `datetime-local` to UTC epoch before POSTing. Never compute "now" from local time — always UTC.
- **Scheduler task:** `next_due = SELECT MIN(scheduled_at) FROM jobs WHERE status='scheduled'`; `tokio::select!` between `sleep_until(next_due)` and `schedule_notify.notified()`. Past-due timestamps fire immediately. No polling.
- **Repeat (`daily` / `weekly`):** repeats at the same **local wall-clock time in the job's `timezone`** (DST-correct, via `chrono-tz`). Implementation: when a repeating job fires, in one transaction enqueue the occurrence (status `queued`, `scheduled_at=NULL`) **and** advance the job's own `scheduled_at` to the next future occurrence (status stays `scheduled`). One row per repeating job; the occurrence is a child copy that carries no `repeat_rule`. This avoids duplicate firing on restart.
- **Missed while offline (one-off):** if `scheduled_at` is in the past at boot → becomes `queued` immediately (do **not** skip).
- **Missed while offline (repeating):** fire **once** on boot if any occurrence was missed, then jump `scheduled_at` to the next future occurrence (no catch-up storm).
- Editing `scheduled_at` / `repeat_rule` / `timezone` is allowed only while status is `scheduled` or `queued`. Every such edit calls `schedule_notify.notify_one()`.

### Startup reconciliation (restart safety)

1. Spawn aria2c, wait for RPC.
2. Snapshot aria2: `tellActive`, all `tellWaiting`, recent `tellStopped`.
3. For every job in `downloading` / `paused` / (`queued` with a GID):
   - GID found in aria2 → sync `status`, progress counters, and advance `aria2_gid` through `followedBy`/`belongsTo` only when the target GID is present in the snapshot (active, waiting, or stopped); otherwise leave the metadata GID untouched and retry next poll.
   - GID found in `stopped` → copy final status/error into the job (→ `completed` / `failed`).
   - GID not found anywhere → reset to `queued`, clear `aria2_gid`; dispatcher re-submits (`--continue=true` resumes partial files; torrent re-adds from saved metadata/control files; uploads re-send from `source_file`).
4. Any `queued` job with a stale GID that isn't in aria2 → clear GID, normal dispatch.
5. Fire missed schedules per the rules above.
6. Re-apply settings to aria2 (`maxConcurrent`, speed limits, seed time, `split`, `max-connection-per-server`) via `changeGlobalOption`.
7. Notify dispatcher; start scheduling based on whether anything is downloading.

> We do **not** use aria2's `--input-file`/`--save-session`: aria2 starts with an empty list and the DB re-submits. One source of truth, no GID matching against session restores.

---

## 8. Backend design

### 8.1 Layout (under `backend/`)

```
Cargo.toml
Cargo.lock
src/
  main.rs            — CLI: `ariawebui serve` (default) | `ariawebui healthcheck`; tracing init
  config.rs          — env vars, paths, defaults
  db.rs              — open + pragmas, user_version migrations, typed row helpers
  state.rs           — AppState { db, settings cache, aria2 gateway, dispatch_notify, schedule_notify, schedule_changed?, events: broadcast::Sender<Event>, shutdown: CancellationToken }
  errors.rs          — AppError (thiserror) + IntoResponse
  aria2/
    process.rs       — build args, secret bootstrap, spawn, supervise/restart, graceful stop
    rpc.rs           — JSON-RPC over reqwest (json only, no TLS), token handling, RpcError
    gateway.rs       — typed methods, GID/followedBy resolution, models (DownloadStatus etc.)
  services/
    jobs.rs          — create/patch/delete, validation (dir safety, allowed options), transitions
    queues.rs        — named queue CRUD/validation, pause/resume, ordering, delete-with-move
    windows.rs       — DST-safe recurring window helpers shared by queues and speed rules
    bandwidth.rs     — effective speed-limit computation + sleep-until-boundary watcher task
    scheduler.rs     — sleep-until-due task, repeat/timezone math, missed-run handling
    dispatcher.rs    — queue-aware slot filling, unpause vs add*, notify wiring
    poller.rs        — adaptive poll loop, diffing, DB writes on change, event broadcast
  api/
    mod.rs           — router assembly, CSRF middleware, SPA fallback
    jobs.rs, queues.rs, queue.rs, speed_rules.rs, settings.rs, system.rs, events.rs, csrf.rs
  events.rs          — Event enum (Jobs, Stats, Queues, Resync), serialization
tests/               — integration tests (real aria2c when available)
```

- Keep `aria2::gateway` behind a small trait (`Aria2Api`) so API/service tests can use a fake; the real impl wraps the RPC client.
- Serialize API JSON with `serde` structs mirroring the DB rows + `#[serde(rename_all = "camelCase")]` (DB columns stay `snake_case`; the TS types mirror the camelCase JSON exactly). Timestamps are UTC epoch seconds; sizes/limits in bytes and bytes/s.

### 8.2 API surface (JSON; `/api` prefix)

| Method | Path | Purpose |
|--------|------|---------|
| GET | `/api/health` | `{ok, aria2:{connected, version}}` — used by `ariawebui healthcheck` |
| GET | `/api/overview` | global stats (speeds, counts, `queuePaused`, `aria2Connected`, `effectiveDownloadLimit`, `effectiveUploadLimit`, `effectiveStopDownloads`) |
| GET | `/api/jobs?status=…&queueId=…` | list jobs (`active` = scheduled+queued+downloading+paused; `history` = completed+failed+canceled); optional `queueId` filter |
| POST | `/api/jobs` | create. JSON `{kind: "uri"\|"magnet", uris: [..], dir?, queueId?, options?, scheduledAt?, repeat?, timezone?}` or `multipart/form-data` (`kind=torrent\|metalink`, `file`, optional `dir`, `queueId`, `options` (JSON string), `scheduledAt`, `repeat`, `timezone`). `queueId` defaults to `default`; unknown → 400. Returns created job. |
| PATCH | `/api/jobs/{id}` | edit any of `scheduledAt`, `repeat`, `timezone`, `dir`, `options`, `queueId` (only while scheduled/queued; 409 otherwise); moving appends to the target queue |
| POST | `/api/jobs/{id}/pause` \| `resume` \| `cancel` \| `retry` \| `start-now` | state actions per state machine; `start-now`/`resume` run that one job even while its queue is stopped/closed, subject to caps and the global pause |
| DELETE | `/api/jobs/{id}?deleteFiles=false` | remove row + aria2 result; optionally delete files under `/downloads` |
| POST | `/api/jobs/clear-completed` | body `{queueId?, deleteFiles?}`: remove all `completed` jobs (optionally scoped to one queue; unknown queue 404); returns `{ok, removed, filesDeleted}` |
| GET/POST | `/api/queues` | list queues ordered by `position, id` / create `{name, maxConcurrent?, schedule?}` (201, 409 duplicate name); new queues are created stopped (`paused: true`) |
| PATCH/DELETE | `/api/queues/{id}` | partial `{name?, maxConcurrent?, schedule?}` (null clears cap/schedule); delete requires `?moveTo=` while non-empty, default protected (409) |
| POST | `/api/queues/{id}/pause` \| `resume` | per-queue pause flag (running downloads continue) |
| POST | `/api/queues/{id}/stop-all` | stop the queue, clear manual-start overrides, and immediately pause all actively downloading jobs in it; returns `{ok, stopped}` |
| PUT | `/api/queues/order` | `{ids:[…]}` permutation of all queue ids → rewrites `position` 0..n |
| PUT | `/api/queues/{id}/order` | `{ids:[…]}` permutation of that queue's `queued` ids (per-queue positions) |
| PUT | `/api/queue/order` | alias for `PUT /api/queues/default/order` |
| POST | `/api/queue/pause` \| `/api/queue/resume` | global dispatch toggle |
| GET/POST | `/api/speed-rules` | list rules ordered by `position` / create `{name, enabled?, startMinute, endMinute, days, timezone, downloadLimit?, uploadLimit?, stopDownloads?}` (201, 409 duplicate name) |
| PATCH/DELETE | `/api/speed-rules/{id}` | partial update / delete a rule |
| PUT | `/api/speed-rules/order` | `{ids:[…]}` permutation of all rule ids → evaluation order |
| GET | `/api/speed-rules/active` | `{downloadLimit, uploadLimit, ruleId, stopDownloads}` currently effective |
| GET/PUT | `/api/settings` | read/write settings; live-apply via `changeGlobalOption`; overall limits are the fallback for speed rules |
| POST | `/api/aria2/restart` | gracefully stop and respawn the supervised `aria2c` child; jobs reconcile and saved settings/speed rules re-apply |
| GET | `/api/events` | SSE stream: `event: snapshot` (`{jobs, overview, queues}` full), then `jobs`, `stats`, `queues`, `resync` |

**Input rules:** batch add in the UI = one POST per line item; one POST with an array of mirrors = one job with multiple `uris`. Reject unknown option keys; whitelist per-download options. Torrent/metalink uploads ≤ 10 MB and validated minimally (bencode `d` prefix for torrents). Multipart body limit set in axum (`DefaultBodyLimit`).

### 8.3 Settings mapping

| Setting | Default | Effect |
|---------|---------|--------|
| `maxConcurrent` | 3 | global dispatcher cap; per-queue caps can be lower; aria2 `max-concurrent-downloads` stays 64 |
| `maxOverallDownloadLimit` | 0 (unlimited) | fallback `max-overall-download-limit` (bytes/s) when no speed rule matches; effective value applied to aria2 |
| `maxOverallUploadLimit` | 0 | fallback `max-overall-upload-limit`; overridden by matching speed rules |
| `seedTime` | 0 | `seed-time` (minutes); 0 = stop seeding right after torrent completes |
| `split` | 5 | connections per download (`split`), 1–16; set >1 with `maxConnectionPerServer` to download over multiple connections |
| `maxConnectionPerServer` | 5 | `max-connection-per-server`, 1-16; per-job options can override |
| `maxRetries` | 3 | automatic retries for failed or stalled downloads, 0-100; 0 disables. Manual retry resets the job's counter. Not an aria2 option. |
| `queuePaused` | false | global dispatcher toggle (separate from per-queue pause) |

Re-apply effective settings (including the active speed rule) on boot and after every aria2 respawn. Never rely on aria2 persisting runtime option changes. Speed rules and queue windows are resolved in each queue/rule's IANA timezone; DST gaps shift forward and ambiguous times use the earlier instant.

---

## 9. Frontend design

SPA: a dark download console with a left sidebar and one main downloads table. Keep it genuinely simple; this is a homelab tool. Icons come from `lucide-react` and styles from Tailwind v4 compiled into the bundle — nothing is fetched from a CDN, so the UI works fully air-gapped.

- **Sidebar (left, full height; off-canvas drawer below `xl`):** AriaWebUI logo, live download/upload speeds and connection state, the queue list in dispatch order with per-queue counts, drag-and-drop plus up/down arrow reordering, and a `+` ("Manage queues") button, and Settings at the bottom. Clicking a queue selects it as the *active queue*. A queue shows a spinner when it is running (`!paused && openNow`), a stop glyph when stopped, and a clock when outside its window.
- **Top bar:** active queue name and status pill, **Clear completed** (confirmation with optional "also delete files" for completed jobs in the active queue), a **Start queue / Stop queue** button for the active queue (start/stop that queue), a **Stop all** button (stop the queue and immediately pause every actively downloading job in it), and **Add download**. Global queue-paused, active-queue-stopped, and disconnected banners appear above the table; the stopped banner explains that individual jobs can still be started from the table.
- **Downloads table (active queue only):** columns `Type | Filename | Progress | Source | Download speed | Upload speed | Actions`. Type distinguishes Magnet, Direct, Torrent and Metalink (magnet detection is case-insensitive); Filename shows status and a details toggle; Progress shows a bar + percentage; Source shows the magnet/server link; Actions are Start (resume paused, start-now queued/scheduled, retry failed/canceled — works even when the queue is stopped), Stop (pause downloading, cancel queued/scheduled), Delete (inline confirmation with optional "also delete files"), queued ↑/↓ reorder controls, and the details toggle.
  - Column order is user-changeable: drag table headers, or use the left/right buttons in the **Columns** popover. Order is stored in the `awui_columns` cookie for that browser.
  - Queued jobs can be sorted in one action from the **Sort queue** popover (name, date added, size, or progress, ascending or descending). Sorting persists the new dispatch order through `PUT /api/queues/{id}/order`; equal keys keep their current relative order.
  - The expandable details row under each job preserves the advanced controls: full source links, folder, done/total, ETA, connections, errors, scheduled countdown + inline schedule/timezone/repeat edit, queued reorder ↑/↓ within the selected queue, move to another queue.
  - Multi-select for mass actions: each row and the table header have selection checkboxes (Shift-click a row checkbox to select a range; the header toggles all downloads in the active queue). Selected rows highlight and a small floating island at the bottom right shows the selected count with Clear, **Start** (resume paused, start queued/scheduled now, retry failed/canceled), **Stop** (pause downloading, cancel queued/scheduled), and **Delete** (asks for confirmation with optional "Also delete files from disk"). Only selected jobs that support an action are called; partial failures are reported in one toast. Switching queues clears the selection, deleted jobs drop out of it, and toasts lift above the island while it is visible.
- **Add download dialog:** paste URLs/magnets one per line or upload `.torrent`/`.metalink`; queue (pre-selected to the active queue), folder, speed limit, start time + repeat.
- **Settings dialog:** **General** (the settings table above; save applies live; clarifies overall limits are the speed-rule fallback; includes a confirmed **Restart aria2** action that gracefully respawns the child process) and **Bandwidth rules** (time-of-day speed rules: create/edit/reorder/delete, enable toggles, optional "Stop all downloads completely during this window" toggle, active rule + effective limits or stopped badge, fallback hint).
- **Queue management dialog:** create/rename/reorder queues (new queues are created stopped), per-queue cap, start/stop, window editor (times, day checkboxes, IANA timezone), delete with required "move jobs to" selector when non-empty. `openNow`/`nextChangeAt` are refreshed with one `setTimeout` per queue, never an interval.
- **State:** fetch initial `/api/jobs` + `/api/overview` + `/api/queues`; subscribe to `EventSource('/api/events')` (`snapshot` sets jobs/overview/queues, `jobs` merges, `queues` replaces the queue list, `stats` updates overview, `resync`/reconnect refetches snapshot). No login screen and no polling timer.
- **Formats:** bytes → human units, speed → `/s`, durations, local timezone for schedules with an explicit hint ("starts 21 Dec, 14:00 local"). Send `timezone` on schedule create/edit.
- **Perf:** memoize job rows (`React.memo`) keyed by job id + updated fields so the 1 s stream only re-renders active rows.
- **Vite dev proxy:** `/api` → `http://127.0.0.1:8000`. Tailwind v4 via `@tailwindcss/vite`.
- **Built output** (`frontend/dist`) is copied to `/app/static` in the image; axum serves hashed assets with immutable caching and falls back to `index.html` for non-`/api` routes.

---

## 10. Container, volumes, configuration

### Repo layout

```
/
├─ README.md                 ← this file
├─ Dockerfile
├─ docker-compose.yml
├─ .dockerignore             ← target/, node_modules/, dist/, config/, downloads/, .git/
├─ backend/
│  ├─ Cargo.toml
│  ├─ Cargo.lock             ← commit this
│  ├─ src/…
│  └─ tests/
└─ frontend/
   ├─ package.json
   ├─ vite.config.ts
   └─ src/…
```

### Dockerfile

```dockerfile
# syntax=docker/dockerfile:1

# 1) frontend (discarded after build)
FROM node:24-alpine AS web
WORKDIR /web
COPY frontend/package*.json ./
RUN npm ci
COPY frontend/ ./
RUN npm run build

# 2) backend: static musl binary (rust:*-alpine targets *-unknown-linux-musl natively)
FROM rust:1-alpine AS api
RUN apk add --no-cache musl-dev gcc
WORKDIR /src
COPY backend/Cargo.toml backend/Cargo.lock ./
# Dependency-caching trick: build with a stub main so deps land in this layer.
RUN mkdir src && echo 'fn main() {}' > src/main.rs \
 && cargo build --release --locked \
 && rm -rf src target/release/ariawebui* target/release/deps/ariawebui*
COPY backend/src ./src
RUN cargo build --release --locked

# 3) runtime: alpine + aria2 only
FROM alpine:3.22
RUN apk add --no-cache aria2 ca-certificates tini \
 && adduser -D -u 1000 -h /home/app app \
 && mkdir -p /config/uploads /downloads \
 && chown -R app:app /config /downloads
WORKDIR /app
COPY --from=api /src/target/release/ariawebui /usr/local/bin/ariawebui
COPY --from=web /web/dist /app/static
ENV APP_PORT=8080 CONFIG_DIR=/config DOWNLOAD_DIR=/downloads STATIC_DIR=/app/static \
    MAX_CONCURRENT_DOWNLOADS=3
VOLUME ["/config", "/downloads"]
EXPOSE 8080
USER app
ENTRYPOINT ["tini", "--"]
CMD ["ariawebui", "serve"]
```

- A stub-build can occasionally leave stale fingerprints; if the second `cargo build` doesn't rebuild your crate, switch to `cargo-chef` (same idea, maintained). Keep `Cargo.lock` committed and `--locked`.
- Building for `linux/arm64` from a non-arm host works via `docker buildx` under emulation (slow, one-time). Cross-compiling with `cross` is optional.
- Verify the alpine repo's `aria2` version at build time (1.36/1.37 is fine; nothing in this design needs a specific patch).

### docker-compose.yml

```yaml
services:
  ariawebui:
    build: .
    image: ariawebui:local
    container_name: ariawebui
    ports:
      - "8080:8080"
      # Optional, only if BitTorrent peer connectivity matters:
      # - "6881-6889:6881-6889/tcp"
      # - "6881-6889:6881-6889/udp"
    volumes:
      - ./config:/config        # app.db, uploads/, aria2.log, generated secret — back this up
      - ./downloads:/downloads  # downloaded files
    environment:
      - TZ=UTC
      - MAX_CONCURRENT_DOWNLOADS=3
    restart: unless-stopped
    healthcheck:
      test: ["CMD", "ariawebui", "healthcheck"]
      interval: 30s
      timeout: 5s
      retries: 3
      start_period: 10s
```

### Volumes & ports

| Path / Port | Purpose |
|-------------|---------|
| `/config` | `app.db` (+ `-wal`/`-shm`), `uploads/<job_id>.{torrent,metalink}`, `.rpc-secret`, optional `aria2.conf`, `aria2.log`. |
| `/downloads` | All downloaded files. aria2's `dir` is always under here. |
| `8080/tcp` | Only published port — the web UI + API. |
| `6800/tcp` | aria2 RPC, **bound to 127.0.0.1 inside the container only**, never published. |

**Bind-mount gotcha:** container runs as uid 1000 (`app`). On Linux hosts with bind mounts, document `chown -R 1000:1000 ./config ./downloads` (or use named volumes). Don't silently run as root.

**BitTorrent note:** DHT/peer-to-peer works outbound without extra ports; inbound peer connections improve if the compose file publishes a BT port range. Leave it commented/optional.

**Healthcheck subcommand:** `ariawebui healthcheck` does one `GET http://127.0.0.1:$APP_PORT/api/health` with a 3 s timeout (using the same reqwest client) and exits 0/non-zero.

---

## 11. Security

- Only port 8080 exposed; RPC secret is auto-generated and never leaves the container.
- There is no authentication or login gate: all `/api/*` routes are open. Run it only on a trusted network or behind your own authenticating reverse proxy.
- State-changing requests require `Content-Type: application/json` or multipart (blocks trivial cross-site form CSRF).
- Anyone who can reach the UI can make the container fetch arbitrary URLs and write files under `/downloads` — inherent to a downloader; keep it off the public internet.
- Path safety: `dir` and `out` validated; file deletion only touches paths resolved inside `/downloads`. Never accept arbitrary aria2 RPC option bags from the client.
- Uploaded torrents are parsed only by aria2; enforce size limits and store under generated filenames.
- Don't echo the RPC secret or full aria2 options in logs or API responses.
- Bind the web server to `0.0.0.0:8080` inside the container (required for Docker port publishing) and ensure aria2 stays on `127.0.0.1`.

---

## 12. Testing strategy

- **Unit (`cargo test`, no aria2):** state machine transitions, scheduler due/repeat/timezone math (incl. DST transitions in a zone like `Europe/Berlin`) using `#[tokio::test(start_paused = true)]` + `tokio::time::advance`, queue ordering, dir validation, settings mapping, SSE event serialization.
- **API tests:** router with a fake `Aria2Api` impl + temp SQLite file, driven with `tower::ServiceExt::oneshot` (no network).
- **Integration (`tests/aria2_it.rs`, real `aria2c`):** skip cleanly when `aria2c` is not on PATH (install it in CI). Fixture spawns aria2c on a random localhost port with a temp `dir` + `--rpc-secret`; a tiny local HTTP server (axum/hyper bound to an ephemeral port, or plain `TcpListener`) serves a generated test file. Assert: add URI → file lands on disk; pause/resume/cancel; error job records `errorCode`; `followedBy` handling if a small `.torrent` fixture is feasible (serve a second aria2 seeding it, or defer torrent-complete to manual testing).
- **Restart test (highest value):** script or `#[ignore]`-free test that starts the app against a temp `/config`, creates queued + scheduled + downloading jobs, kills the process, restarts, and asserts reconciliation (§7): scheduled job still fires, partial HTTP download resumes, completed job not duplicated.
- **CI:** `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test` (with `aria2` installed), `npm ci && npm run build`, `docker build`, and a size gate: fail if `docker image inspect --format '{{.Size}}'` exceeds 60 MB.
- **Frontend:** type-check (`tsc --noEmit`) + build in CI; Playwright only if time allows.

---

## 13. Build order (milestones)

1. **M0 — Skeleton & container boot.** Repo layout, Cargo project with `serve`/`healthcheck` CLI, Dockerfile, compose. Lifespan spawns/supervises aria2c, `GET /api/health` reports aria2 version. `docker compose up --build` works; check image size and idle RSS early.
2. **M1 — Jobs core.** DB + migrations, RPC client + gateway, create/list/patch/delete, adaptive poller, pause/resume/cancel/retry for URI/magnet/torrent/metalink. Verify with curl and check files land in `/downloads`.
3. **M2 — App queue.** Dispatcher task, position ordering, `/api/queue/order`, global queue pause, concurrency limit. Integration test with `maxConcurrent=1`.
4. **M3 — Scheduler.** `scheduled_at` + `timezone`, `daily`/`weekly` repeat via `chrono-tz`, start-now, edit schedule, missed-run rules, restart test.
5. **M4 — Frontend.** Add box, Active/Queue/Scheduled/History/Settings tabs, SSE live updates, responsive basics.
6. **M5 — Hardening & docs.** Restart reconciliation tests, auth, settings re-apply on boot, non-root volumes, user-facing README section (quick start, env vars, volume perms, BT ports), error surfacing polish, CI with size gate, verify resource budget in §5.

Each milestone should leave the container runnable.

### Definition of done (acceptance checklist)

- [x] `docker compose up --build` → UI at `http://localhost:8080`; port 6800 not reachable from host.
- [x] Add an HTTP URL, a magnet, and a `.torrent` upload → all show live progress; files appear in `/downloads`; torrent name shown, not just hash.
- [x] With `maxConcurrent=1`, adding 3 jobs runs them one at a time in queue order; reordering queued jobs changes run order; pausing the running job lets the next one start.
- [x] Schedule a job 1 minute ahead → starts within ~1 s of the target; restarting the container before it's due still runs it.
- [x] A scheduled time that passed while the container was down → job starts after boot (one-off); repeating jobs fire at most once then continue at the same local wall-clock time.
- [x] Restarting mid-download resumes the partial HTTP download (no restart from zero) and does not duplicate or lose jobs.
- [x] Failed job shows aria2 `errorCode`/`errorMessage` in History; Retry succeeds; Cancel removes from aria2 and frees the slot.
- [x] Settings changes apply without restart and survive a restart.
- [x] **Resource budget verified:** image ≤ 60 MB on disk, idle container RSS ≤ 45 MB, idle CPU ~0.0 %, no `python`/`node` in the final image, `ariawebui healthcheck` passes.
- [x] No unhandled exceptions in logs after the full test pass; container healthy per Docker healthcheck.

---

## 14. References

- aria2 manual (RPC interface, options, exit/error codes): https://aria2.github.io/manual/en/html/aria2c.html — RPC section: `#rpc-interface`
- aria2 source & releases (latest 1.37.0): https://github.com/aria2/aria2
- axum: https://docs.rs/axum — tokio: https://tokio.rs — tower-http (`ServeDir`, `CompressionLayer`): https://docs.rs/tower-http
- rusqlite (enable `bundled`): https://docs.rs/rusqlite — reqwest (disable default TLS features): https://docs.rs/reqwest
- chrono / chrono-tz (repeat-rule timezone math): https://docs.rs/chrono-tz
- cargo-chef (Docker dependency caching): https://github.com/LukeMathWalker/cargo-chef
- AriaNg (frontend-only aria2 web UI; reference for RPC feature coverage and UI ideas, no backend/queue/scheduler): https://github.com/mayswind/AriaNg
