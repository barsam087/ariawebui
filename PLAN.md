# AriaWebUI â€” Implementation Plan (for the build agent)

> **Read [README.md](README.md) first.** That file is the specification: requirements, stack, resource budgets, aria2 quirks, data model, state machine, API surface, security. This file is the **execution order**: frozen contracts, phases, task checklists, verification gates, and traps.
>
> **How to use this:** work top to bottom. Each phase ends with a **gate** â€” do not start the next phase until the gate passes. Tick the checkboxes as you complete them, and make one commit per gate (`git commit -m "phase N: ..."`). If reality contradicts the README, the README wins â€” note the deviation in the commit message and (if structural) update the README in the same commit.

---

## 0. Ground rules

- **Target directory:** `D:\ariawebui` (Windows dev host; all production builds happen in Linux Docker). Use Docker for integration verification. `aria2c` is optional on the host â€” integration tests must skip cleanly when it isn't on `PATH`.
- **Budgets are gates, not aspirations** (README Â§5): final image â‰¤ 60 MB on disk, idle container RSS â‰¤ 45 MB total, idle CPU ~0.0 %. Check from Phase 1 onward: `docker image inspect --format '{{.Size}}' ariawebui:local` and `docker stats --no-stream ariawebui`.
- **No `unwrap()` / `expect()` / panics on request paths.** Only allowed in tests and at startup for fatal config errors. All handler errors go through `AppError` (`thiserror`) â†’ `IntoResponse` â†’ JSON `{ "error": { "code": "<machine_code>", "message": "<human text>" } }` with the right HTTP status.
- **Never log secrets** (RPC secret, password, session tokens, full aria2 options dumps).
- **Locking rule:** lock â†’ copy data â†’ drop guard â†’ `.await` RPC â†’ lock â†’ write. Never hold `Mutex<Connection>` or the live-progress map across an `.await` on aria2 RPC. Use `std::sync::Mutex` for DB/live maps (short critical sections, never across awaits).
- **Time:** UTC epoch seconds (`i64`) everywhere in DB and API. Only the frontend converts to/from local time.
- **Naming:** DB columns/keys `snake_case`; all API JSON `camelCase`.
- **Dependencies:** before adding a crate, check it doesn't pull TLS/openssl/`regex`/heavy proc-macros; prefer the list in README Â§2. `cargo tree` and binary size are part of the review.
- **Every gate runs:** `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` (backend dir), `npm run build` + `npx tsc --noEmit` (frontend dir, from Phase 5), and the phase's own verification.
- **Non-goals are out of scope** (README Â§1): no multi-user, no remote aria2, no RSS, no WebSocket notifications.
- **Don't run two servers against the same SQLite file** in tests/dev unless the test is specifically the restart test.

---

## 1. Frozen contracts (write these first â€” Phases 2â€“5 depend on them)

### 1.1 Job JSON (REST + SSE)

```jsonc
{
  "id": "uuid-v4",
  "kind": "uri",                  // "uri" | "magnet" | "torrent" | "metalink"
  "uris": ["https://..."],        // source parsed; for magnet: [ "magnet:?xt=..." ]; for uploads: [] or null
  "name": "ubuntu.iso",           // display name; null until known
  "dir": "",                      // subdirectory under /downloads; "" = root
  "options": {},                  // per-job aria2 options (whitelisted subset)
  "status": "downloading",        // scheduled | queued | downloading | paused | completed | failed | canceled
  "position": 7,
  "scheduledAt": 1766300000,      // null unless status == "scheduled"
  "repeat": null,                 // null | "daily" | "weekly"
  "timezone": "Europe/Berlin",    // IANA; default "UTC"
  "totalLength": 123456,
  "completedLength": 45678,
  "errorCode": null,
  "errorMessage": null,
  "createdAt": 1766290000,
  "startedAt": 1766290010,
  "finishedAt": null,
  // live fields â€” present (non-null) only while status == "downloading"; never stored in DB:
  "downloadSpeed": 1048576,
  "uploadSpeed": 0,
  "connections": 8,
  "seeder": false
}
```

`GET /api/jobs` and the SSE `snapshot` include live fields for `downloading` jobs (read from the in-memory `live` map). SSE `jobs` deltas include a job whenever **either** a DB field changed **or** its live speed/connection numbers changed (that means every active job is in each 1 s tick).

### 1.2 SSE stream â€” `GET /api/events`

```
event: snapshot          data: { "jobs": [Job...], "overview": Overview }
event: jobs              data: { "jobs": [Job...], "removed": ["<id>", ...] }   // changed jobs + deleted ids
event: stats             data: { "overview": Overview }                          // only when overview changed
event: resync            data: {}                                               // sent on broadcast lag; client refetches snapshot
```

- `Overview` = `{ "downloadSpeed": u64, "uploadSpeed": u64, "active": u32, "waiting": u32, "stopped": u32, "queuePaused": bool, "aria2Connected": bool }`.
- First frame is always `snapshot`. Keepalive comment (`:\n\n`) every 15 s. Broadcast channel capacity 64. On `Lagged`, send `resync` and continue.

### 1.3 Endpoints and request bodies

Reference README Â§8.2. Exact bodies:

| Call | Body / query |
|------|--------------|
| `POST /api/jobs` (JSON) | `{ "kind": "uri"\|"magnet", "uris": ["..."], "dir"?: "", "options"?: {}, "scheduledAt"?: i64, "repeat"?: "daily"\|"weekly", "timezone"?: "Europe/Berlin" }` â€” `uris` is mirrors for `uri`, exactly one magnet for `magnet`. Array of mirrors = ONE job. Batch add = N calls. |
| `POST /api/jobs` (multipart) | parts: `kind` = `torrent`\|`metalink`, `file`, optional `dir`, `options` (JSON string), `scheduledAt`, `repeat`, `timezone`. Body limit 12 MB. |
| `PATCH /api/jobs/{id}` | any subset of `scheduledAt`, `repeat`, `timezone`, `dir`, `options`. Only while `scheduled` or `queued` â†’ else 409 `invalid_state`. Setting `scheduledAt` to a past time on a `scheduled` job makes it `queued` immediately (`scheduledAt` cleared). `repeat` requires `scheduledAt` to be (or remain) set. |
| `POST /api/jobs/{id}/pause\|resume\|cancel\|retry\|start-now` | empty body. Invalid for current status â†’ 409 `invalid_state`; unknown id â†’ 404 `not_found`. |
| `DELETE /api/jobs/{id}?deleteFiles=false` | `deleteFiles=true` deletes files only if every resolved path is inside `/downloads` and no other job's files overlap (if unsure, skip deletion and report `filesDeleted: []`). |
| `PUT /api/queue/order` | `{ "ids": ["..."] }` must be a permutation of **all** currently `queued` job ids â†’ else 400 `bad_request`. Rewrites positions in order. |
| `POST /api/queue/pause` / `resume` | empty body â†’ sets `settings.queuePaused`. |
| `GET /api/settings` / `PUT /api/settings` | `{ "maxConcurrent": 3, "maxOverallDownloadLimit": 0, "maxOverallUploadLimit": 0, "seedTime": 0, "queuePaused": false }` â€” PUT accepts a partial object. |
| `GET /api/overview` | `Overview` (same shape as SSE `stats`). |
| `GET /api/health` | `200 {"ok":true,"aria2":{"connected":true,"version":"1.37.0"}}` or `503 {"ok":false,"aria2":{"connected":false,"version":null}}`. **No auth.** |
| `POST /api/auth/login` | `{ "password": "..." }` â†’ 204 + `Set-Cookie`; 401 on mismatch. `POST /api/auth/logout` â†’ 204 + clear cookie. |
| `GET /api/events` | SSE (auth-gated when `APP_PASSWORD` set). |

Creation with `scheduledAt` in the past or omitted â†’ `queued` (README Â§7). `options` is a whitelist: `out`, `maxDownloadLimit`, `split`, `maxConnectionPerServer`, `header`, `referer`, `userAgent`, `seedTime`, `selectFile` â€” camelCase in API, converted to aria2's kebab-case keys on the wire. Unknown key â†’ 400.

### 1.4 State machine as code

Implement **one** pure function + table-driven tests (unit-tested in Phase 2, extended in Phase 3):

```rust
pub enum Action { Schedule, Due, Dispatch, Pause, Resume, SlotFree, Complete, Fail, Cancel, Retry, StartNow }

/// Returns the next status if `action` is legal from `from`, else Err(AppError::invalid_state).
pub fn next_status(from: Status, action: Action) -> Result<Status, AppError>;
```

Allowed transitions = README Â§7 table, plus these two edge rules:

- `pause` is also legal from `queued` **iff** the job holds an `aria2_gid` (it is paused inside aria2, waiting for a slot) â†’ stays `paused`.
- `cancel` / `delete` on a `queued` job **with** an `aria2_gid` must `forceRemove(gid)` + `removeDownloadResult(gid)` in aria2 (ignore "GID not found" errors) before clearing `aria2_gid`.

### 1.5 `Aria2Api` trait (the only way services talk to aria2)

```rust
#[async_trait::async_trait]
pub trait Aria2Api: Send + Sync {
    async fn version(&self) -> Result<String, RpcError>;
    async fn add_uri(&self, uris: &[String], opts: &Map<String, Value>) -> Result<String, RpcError>;
    async fn add_torrent(&self, torrent_b64: &str, opts: &Map<String, Value>) -> Result<String, RpcError>;
    async fn add_metalink(&self, metalink_b64: &str, opts: &Map<String, Value>) -> Result<String, RpcError>;
    async fn tell_active(&self, keys: &[&str]) -> Result<Vec<DlStatus>, RpcError>;
    async fn tell_waiting(&self, offset: u32, num: u32, keys: &[&str]) -> Result<Vec<DlStatus>, RpcError>;
    async fn tell_stopped(&self, offset: u32, num: u32, keys: &[&str]) -> Result<Vec<DlStatus>, RpcError>;
    async fn tell_status(&self, gid: &str, keys: &[&str]) -> Result<DlStatus, RpcError>;
    async fn pause(&self, gid: &str, force: bool) -> Result<(), RpcError>;   // force=true â†’ aria2.forcePause
    async fn unpause(&self, gid: &str) -> Result<(), RpcError>;
    async fn remove(&self, gid: &str, force: bool) -> Result<(), RpcError>;  // force=true â†’ aria2.forceRemove
    async fn remove_result(&self, gid: &str) -> Result<(), RpcError>;
    async fn get_global_option(&self) -> Result<Map<String, Value>, RpcError>;
    async fn change_global_option(&self, opts: &Map<String, Value>) -> Result<(), RpcError>;
    async fn shutdown(&self) -> Result<(), RpcError>;
}
```

`DlStatus` is a `serde` struct with `#[serde(rename_all = "camelCase")]` covering the status keys in README Â§6.2 (`Option` for everything that can be absent). Tests use a `FakeAria2` implementing this trait (`Mutex<FakeState>` + optional scripted errors).

### 1.6 `AppState`

```rust
pub struct AppState {
    pub db: Mutex<Connection>,                       // rusqlite, WAL; never held across await
    pub aria2: Arc<dyn Aria2Api>,
    pub events: broadcast::Sender<Event>,            // capacity 64
    pub dispatch_notify: Notify,                     // wake dispatcher
    pub schedule_notify: Notify,                     // wake scheduler
    pub poll_notify: Notify,                         // wake poller (job submitted / maybe-active)
    pub live: Mutex<HashMap<String, LiveProgress>>,  // keyed by gid; speeds/connections for downloading jobs
    pub shutting_down: AtomicBool,
    pub shutdown: CancellationToken,
    pub auth: AuthState,                             // password hash/plain from env, Mutex<HashSet<[u8;32]>> tokens
    pub config: Config,
}
```

Every mutating service function has the same epilogue: persist â†’ `emit(Event)` â†’ `notify_one()` on the relevant handle(s). Keep that in helper methods (`notify_dispatch()`, `notify_schedule()`, `notify_poll()`).

### 1.7 DB schema

Exactly README Â§7 (migration v1 in `db.rs`, `PRAGMA user_version` = 1). `db::migrate(&conn)` is idempotent and covered by a test opening an in-memory DB.

---

## 2. Phases

### Phase 0 â€” Scaffold

**Goal:** empty-but-bootable repo; container builds and serves `/api/health` (503, aria2 not connected yet).

- [x] `git init`; write `.gitignore` (`target/`, `node_modules/`, `dist/`, `config/`, `downloads/`, `*.db*`) and `.dockerignore` (same plus `.git/`, `README.md`, `PLAN.md`).
- [x] `backend/`: `cargo init --name ariawebui`, edition 2024. Dependencies (indicative versions â€” take current stable, keep features minimal):
  `axum` (`http1`, `json`, `multipart`, `query`, `tokio`), `tokio` (`rt-multi-thread`, `macros`, `net`, `time`, `sync`, `process`, `signal`, `io-util`, `fs`), `tokio-util`, `serde`/`serde_json`, `reqwest` (`default-features = false`, `json`), `rusqlite` (`bundled`), `chrono` (`clock`, `std`), `chrono-tz`, `tower-http` (`fs`, `compression-gzip`, `trace`), `tracing`, `tracing-subscriber` (`env-filter`), `anyhow`, `thiserror`, `async-trait`, `uuid` (`v4`), `subtle`, `rand`, `base64`. Dev: `tempfile`, `tower` (`util`, for `oneshot`).
- [x] `main.rs`: parse `std::env::args().nth(1)` â†’ `serve` (default) | `healthcheck` | anything else â†’ usage + exit 2. `tracing_subscriber` init with `EnvFilter::try_from_default_env().unwrap_or("info,...")`.
- [x] `config.rs`: `Config::from_env()` â†’ `app_port` (8080), `config_dir` (`/config`), `download_dir` (`/downloads`), `static_dir` (`/app/static`), `max_concurrent` (`MAX_CONCURRENT_DOWNLOADS`, default 3), `app_password` (`APP_PASSWORD`, optional), `rpc_secret` (`ARIA2_RPC_SECRET`, optional), `cookie_secure` (`APP_COOKIE_SECURE`), `poll_interval_ms` (1000). Unit-test defaults and overrides.
- [x] Minimal axum router: `GET /api/health` â†’ 503 `{ok:false, aria2:{connected:false, version:null}}`; SPA static serving from `static_dir` (tolerate missing dir in dev).
- [x] `frontend/`: Vite + React + TS scaffold (`npm create vite@latest frontend -- --template react-ts`), Tailwind v4 via `@tailwindcss/vite`, placeholder `App.tsx`, `vite.config.ts` proxy `/api` â†’ `http://127.0.0.1:8000`. No router, no state library, no UI kit.
- [x] `Dockerfile` (3 stages exactly as README Â§10) and `docker-compose.yml` (README Â§10). Run `cargo generate-lockfile` and commit `backend/Cargo.lock` before the first Docker build.
- [x] `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo test` pass.

**Gate 0:** `docker compose up --build -d` succeeds; `curl -i localhost:8080/api/health` â†’ 503 expected shape; `docker compose exec ariawebui ariawebui healthcheck; echo $?` â†’ non-zero; image builds from a clean context.

---

### Phase 1 â€” aria2 lifecycle + RPC + health

**Goal:** the container runs `aria2c` as a supervised child; health reports the real version; RPC is loopback-only with a generated secret.

- [x] `aria2/process.rs`:
  - `build_args(config, secret, app_pid) -> Vec<String>` â€” pure, unit-tested; exact flags from README Â§6.1 (`--enable-rpc=true --rpc-listen-all=false --rpc-listen-port=6800 --rpc-secret=â€¦ --dir=/downloads --continue=true --disk-cache=4M --max-concurrent-downloads=64 --max-download-result=200 --file-allocation=none --auto-file-renaming=true --allow-overwrite=false --bt-save-metadata=true --summary-interval=0 --console-log-level=warn --log-level=warn --log=/config/aria2.log --stop-with-process=<pid> --daemon=false`, plus `--conf-path=/config/aria2.conf` only if that file exists).
  - Secret bootstrap: env â†’ else read `/config/.rpc-secret` â†’ else generate 32 random hex chars, write with mode 0600 (`OpenOptionsExt::mode`). Create `/config/uploads`.
  - `spawn()` returns child; `wait_ready(aria2, 15s)` polls `version()` with backoff (100 ms â†’ 500 ms). On timeout: log stderr/log tail and exit(1) so Docker restarts the container.
  - Supervisor task: `child.wait()` â†’ if not shutting down: log exit status, publish `aria2Connected=false` state, respawn with backoff 1 s â†’ 30 s cap; after each successful start call `reconcile` (Phase 6 hook â€” for now just a stub `reconcile_on_boot()`).
  - `stop()`: call `aria2.shutdown` (ignore errors), wait â‰¤ 5 s via `tokio::time::timeout(child.wait())`, else `child.kill().await`.
- [x] `aria2/rpc.rs`: `RpcClient { http: reqwest::Client, url, secret, next_id: AtomicU64 }`; `call<T: DeserializeOwned>(method, mut params: Vec<Value>) -> Result<T, RpcError>` prepends `Value::String("token:<secret>")` when secret non-empty; JSON-RPC error â†’ `RpcError::Aria2 { code, message }`; transport error â†’ `RpcError::Transport`. Timeouts: connect 1 s, total 5 s. Test the token-prefix and error-mapping logic against a tiny local mock server (axum bound to `127.0.0.1:0`).
- [x] `aria2/gateway.rs`: real `Aria2Api` impl; `RpcError::is_gid_not_found()` helper (aria2 message contains `"is not found"`).
- [x] `lifespan` in `main.rs`: spawn aria2c â†’ wait ready â†’ (stub reconcile) â†’ spawn supervisor â†’ serve. On `SIGTERM`/`SIGINT` (and `axum::serve::with_graceful_shutdown`): set `shutting_down`, cancel `shutdown`, stop aria2, exit 0.
- [x] `/api/health` calls `version()` live (cheap, localhost) and returns 200/503. `healthcheck` subcommand: HTTP GET to `http://127.0.0.1:<APP_PORT>/api/health` with 3 s timeout, exit 0 iff status 200.

**Tests:** `build_args` (secret present, loopback bind, stop-with-process = pid, dir, disk-cache); RPC client unit tests; integration test (skips if no `aria2c` on PATH): spawn real aria2c on a random port + temp dir + secret, assert `version()` starts with `"1."`.

**Manual verification:**
```bash
docker compose up --build -d
curl -s localhost:8080/api/health
docker compose exec ariawebui netstat -ltn          # 6800 on 127.0.0.1, 8080 on 0.0.0.0
docker compose exec ariawebui sh -c 'kill $(pgrep aria2c); sleep 2; ariawebui healthcheck'   # supervisor respawns â†’ 0
docker compose stop                                  # clean exit, no orphaned aria2c in `docker compose exec` after restart
```

**Gate 1:** health returns the aria2 version; RPC not reachable from the host; killing `aria2c` inside the container self-heals within a few seconds (visible in logs + healthcheck); `docker compose stop` exits 0 cleanly. Record first image size + idle RSS.

---

### Phase 2 â€” Jobs core (add / list / live progress / pause-resume-cancel / history)

**Goal:** all four download kinds can be created via API, progress streams over SSE, files land in `/downloads`, failures are recorded.

- [x] `db.rs`: migration v1 (README Â§7 schema), `PRAGMA` set on open, row â†” `Job` mapping, helpers: `insert_job`, `get_job`, `list_jobs(filter)`, `update_job`, `delete_job`, `get_settings`/`put_settings` (seed defaults on migration: `maxConcurrent` = config default, others 0/false), `next_position_append()`, `next_position_prepend()`, `next_scheduled_at()`, `due_scheduled(now)`.
- [x] `services/jobs.rs`:
  - `create(NewJob)` â€” validate kind/uris (uri: at least one, each `http://`, `https://`, `ftp://`, `sftp://`; magnet: exactly one starting `magnet:?`), `dir` (no absolute, no `..`, no `\`, no NUL), options whitelist â†’ aria2 keys, `repeat` âˆˆ {daily, weekly}, `timezone` valid IANA via `chrono_tz::Tz` (default `"UTC"`), `scheduledAt` with `repeat` requires `scheduledAt`. Status: `scheduled` if `scheduledAt > now` else `queued`. Position: append. For `torrent`/`metalink`: write upload bytes to `/config/uploads/<id>.<ext>`, store `source_file`. Emit event + notify dispatch/poll/schedule.
  - `patch(id, Patch)` â€” per Â§1.3.
  - `pause/resume/cancel/retry/start_now/delete(id, delete_files)` â€” per Â§1.4 + README Â§7. `cancel`: `forceRemove` + `removeResult` (ignore not-found), `finished_at = now`, clear nothing else (keep gid for history? **no** â€” set `aria2_gid = NULL` after successful removal so history rows never match live aria2). `retry`: requires `failed`/`canceled` â†’ `queued`, clear gid/error/started/finished/lengths, append position. `start-now`: `scheduled|queued` â†’ clear schedule, prepend position, `queued`.
  - `resume(id)`: `paused` + gid: if `!queuePaused && active_count() < maxConcurrent` â†’ `unpause(gid)` â†’ `downloading`, else â†’ `queued` (keep gid).
  - `delete`: remove aria2 result if gid (ignore not-found); delete row; emit removal; optional file deletion per Â§1.3.
- [x] `api/jobs.rs`: JSON + multipart create (axum `Multipart`, `DefaultBodyLimit::max(12 * 1024 * 1024)`), base64 helper for uploads, all action routes, delete, list with `?status=active|history|scheduled|queued|downloading|paused|completed|failed|canceled` (default: all).
- [x] `services/poller.rs`:
  - Loop: if `needs_poll()` (any job `downloading`, or any `queued`/`scheduled`? no â€” only `downloading`) â†’ poll now; else wait on `poll_notify` (also select on `shutdown`).
  - `needs_poll = count(status='downloading') > 0`.
  - `poll_once`: `tell_active(KEYS)` (KEYS = the status keys list). Build `HashMap<gid, DlStatus>`. For each `downloading` job:
    - If its gid is an active entry with `followedBy = Some(g2)` â†’ this is a metadata/torrent wrapper: if g2 is also active/known, update the job's `aria2_gid = g2` (DB write, event) and use the g2 entry; if g2 not yet present, leave the job alone this tick (still downloading).
    - If its gid is in active: read progress (`totalLength`, `completedLength`, `downloadSpeed`, `uploadSpeed`, `connections`, `seeder`); derive `name` from `bittorrent.info.name` or `files[0].path` (basename) when currently null; write DB only if any DB field changed (`total_length`, `completed_length`, `name`, `seeder`, `aria2_status`); always update the `live` map; emit event if DB changed **or** live values changed.
    - If its gid is not in active: `tell_status(gid, KEYS)` â†’ map: `active`/`waiting` â†’ keep `downloading` (+ progress); `paused` â†’ `paused`; `complete` â†’ `completed`, `completed_length = total_length`(or actual), `finished_at = now`, name try; `error` â†’ `failed` with `errorCode`/`errorMessage`, `finished_at = now`; `removed` â†’ `canceled`, `finished_at = now`. On `RpcError` (GID gone entirely): mark `failed` with message `"download disappeared from aria2"` + `finished_at`.
  - After the pass: if any job left `downloading` (completed/failed/canceled/paused-transition) â†’ `dispatch_notify.notify_one()`; drop `live` entries for gids no longer downloading; emit `stats` if overview changed; notify `poll_notify` if jobs remain downloading.
  - All RPC awaits happen **outside** the DB lock (lock â†’ load gids â†’ unlock â†’ RPC â†’ lock â†’ apply).
- [x] `events.rs` + `api/events.rs`: `Event` enum (`Snapshot`, `Jobs{changed, removed}`, `Stats`, `Resync`); SSE handler: acquire auth check (stub allowed until Phase 6), subscribe to broadcast first, load snapshot, send `snapshot`, then stream mapped events with `axum::response::Sse` + `KeepAlive::new().interval(15s)`; on `RecvError::Lagged` send `resync`.
- [x] Overview computation helper: active/waiting/stopped counts from DB, summed speeds from `live`, `queuePaused`, `aria2Connected` (AtomicBool updated by supervisor/health).

**Tests:**
- `next_status` table (all legal + illegal pairs).
- Validation (uris, dir traversal, options whitelist, repeat/timezone).
- API tests with `FakeAria2` + temp DB: create each kind, list, pause/resume/cancel/retry, error JSON shapes.
- Integration (`tests/aria2_it.rs`, real aria2c): local test HTTP server â†’ add URI â†’ poll DB via a helper until `completed` â†’ file exists in temp downloads dir; 404 URL â†’ `failed` with `errorCode == 3`; pause an artificially slow download? (optional; otherwise rely on `FakeAria2` for action paths).

**Manual verification:** run the app locally or in Docker; start a throwaway file server (`docker run --rm -p 9000:8000 -v "$PWD/serve:/srv:ro" python:alpine python -m http.server -d /srv`), then:
```bash
curl -s -X POST localhost:8080/api/jobs -H 'content-type: application/json' \
  -d '{"kind":"uri","uris":["http://host.docker.internal:9000/test.bin"]}'   # or the compose host-gateway IP on Linux
curl -N localhost:8080/api/events        # watch snapshot/jobs/stats frames
```

**Gate 2:** add URI / magnet / `.torrent` / `.metalink` via curl; files arrive in `/downloads`; `curl -N /api/events` shows progress then `completed`; pause/resume/cancel/retry behave per state machine; idle after completion â†’ polls stop (no RPC in logs at debug level).

---

### Phase 3 â€” Queue (dispatcher, ordering, global pause)

**Goal:** the app-owned queue respects `maxConcurrent`, ordering, and the global pause toggle.

- [x] `services/dispatcher.rs`: loop = `select! { _ = dispatch_notify.notified() => {}, _ = shutdown.cancelled() => break }` then `dispatch_loop()`:
  ```
  loop {
    snapshot: queuePaused, maxConcurrent, active_count, next queued job (status='queued' ORDER BY position, id LIMIT 1)
    if queuePaused || next.is_none() || active_count >= maxConcurrent { break }
    if let Some(gid) = next.aria2_gid {           // was paused in aria2, pending slot
        aria2.unpause(gid)                         // on error â†’ clear gid, status=failed
        set status='downloading', started_at=now
    } else {
        build options: { dir: download_dir.join(job.dir), ...whitelisted job options as aria2 keys }
        gid = match kind { uri â†’ add_uri(uris, opts), magnet â†’ add_uri(uris, opts), torrent â†’ add_torrent(b64(source_file), opts), metalink â†’ add_metalink(b64(source_file), opts) }
        on RPC error â†’ status='failed', error_message=err, finished_at=now (continue loop, do not wedge the queue)
        set aria2_gid=gid, status='downloading', started_at=now, aria2_status='active'
    }
    emit job event; notify_poll();
  }
  ```
  `active_count` = `COUNT(status='downloading') + COUNT(status='queued' AND aria2_gid IS NOT NULL)`. `paused` excluded. Do RPC awaits outside the DB lock: read candidate under lock, mark it tentatively? **Simplest safe approach:** a dedicated `dispatch_lock: tokio::sync::Mutex<()>` held for the whole `dispatch_loop()` (single dispatcher instance, so no double submit); DB mutex only held for short reads/writes. Add `dispatch_lock: tokio::sync::Mutex<()>` to `AppState`.
- [x] `api/queue.rs`: `PUT /api/queue/order` (validate permutation of queued ids â†’ transaction rewriting positions 0..n), `POST /api/queue/pause|resume` (update setting, emit stats, notify dispatch on resume).
- [x] Make sure every path that can free a slot or add work calls `dispatch_notify.notify_one()`: create, start-now, retry, resume, cancel, delete, pause, poller completion/error, queue resume, settings change (`maxConcurrent` increase, `queuePaused` false).
- [x] Apply settings: `apply_settings_to_aria2(state)` â†’ `changeGlobalOption({ "max-overall-download-limit": â€¦, "max-overall-upload-limit": â€¦, "seed-time": â€¦, "max-concurrent-downloads": 64 })`; call after PUT /api/settings and in boot (Phase 6). `maxConcurrent` and `queuePaused` only affect the dispatcher.

**Tests:** `FakeAria2` dispatcher tests: maxConcurrent=1 with 3 queued jobs â†’ 1 `add_uri`, on `complete` event simulation next one; reorder changes which gid is submitted next; paused job frees slot; resume with no slot â†’ `queued` with gid, dispatch later calls `unpause`; cancel of `queued`-with-gid calls `forceRemove` + `removeResult`; add failure marks job failed and moves on. Integration: real aria2, maxConcurrent=1, 3 files from local server â€” assert never more than one `downloading` at a time in DB.

**Gate 3:** with `maxConcurrent=1`, three added jobs run strictly one-by-one in queue order (verify via SSE timeline); `PUT /api/queue/order` changes the order of pending jobs; queue pause stops new starts but lets the current download finish; pausing the running job lets the next queued one start; resuming with a full queue leaves the job `queued` until a slot frees.

---

### Phase 4 â€” Scheduler (start-at, repeat, timezone, missed runs)

**Goal:** scheduled jobs fire within ~1 s of due time, persist across restart, repeats are DST-correct.

- [x] `services/scheduler.rs`:
  - Pure `next_occurrence(rule: Repeat, tz: Tz, scheduled_at: i64) -> i64` â€” take the job's local wall-clock time (`scheduled_at` in `tz`), advance by 1 day / 7 days in local calendar, resolve to the earliest valid UTC instant (handle spring-forward gaps by shifting forward to the first valid instant; for fall-back ambiguity pick the earlier instant). Unit tests for `Europe/Berlin` (Mar/Oct transitions), a southern-hemisphere zone, and `UTC`.
  - Loop:
    ```
    loop {
      next = SELECT MIN(scheduled_at) FROM jobs WHERE status='scheduled'   // None â†’ wait on notify/shutdown only
      select! {
        _ = sleep_until(next) (if Some) => fire_due(),
        _ = schedule_notify.notified() => continue,
        _ = shutdown.cancelled() => break,
      }
    }
    ```
  - `fire_due()`: lock DB, `BEGIN IMMEDIATE`; select due rows (`status='scheduled' AND scheduled_at <= now`) ordered by `scheduled_at, id`; for each:
    - one-off: `status='queued', scheduled_at=NULL`, position = global max + 1.
    - repeating: insert a child copy (`id = new uuid`, same kind/source/source_file/name/dir/options/timezone, `status='queued'`, `scheduled_at=NULL`, `repeat_rule=NULL`, `aria2_gid=NULL`, `position` = global max + 1) **and** advance the original's `scheduled_at = next_occurrence(...)`, looping the advance while the result is `<= now` (long downtime â†’ still only one fire, next slot in the future). Commit.
    - emit events; notify dispatch for each queued child/row; notify poll.
    - `create` with `repeat` copies the template; the template row itself stays `scheduled` forever and never runs.
  - Because `fire_due` runs on boot too (sleep_until(past) returns immediately), **missed-while-offline rules fall out of the same code** â€” verify with tests: one-off 2 h overdue â†’ queued once; daily job 3 days overdue â†’ exactly one queued child, original advanced to next future occurrence.
- [x] API wiring: `create`/`patch`/`start-now`/`delete`/`cancel` on scheduled jobs call `schedule_notify.notify_one()`; `patch` to past `scheduledAt` â†’ `queued` immediately (+ notify dispatch); changing `repeat` on a scheduled job to `None` keeps it scheduled as one-off; setting `repeat` requires `scheduledAt` present.

**Tests:** `next_occurrence` unit tests (DST, weekly, month boundary, leap day optional); `fire_due` with an in-memory DB + fixed `now`; paused-time tokio test proving the loop wakes at the right instant; API tests for create/patch validation; integration/restart behavior in Phase 6.

**Gate 4:** schedule a job ~20 s ahead (`scheduledAt=$(($(date +%s)+20))`) â†’ SSE shows `scheduled` then `downloading` within ~1 s of the timestamp; a `daily` job test via a scheduledAt a few seconds ahead fires once and shows next day's `scheduledAt`; patching the time re-arms the scheduler without restart.

---

### Phase 5 â€” Frontend

**Goal:** every user workflow is doable from the browser with live updates and zero polling.

- [x] `src/types.ts` mirroring Â§1.1/Â§1.2/Â§1.3 exactly; `src/api.ts` typed fetch helpers (`apiFetch` throws `ApiError{code,message,status}`; handles 401 â†’ global "logged out" state).
- [x] `src/store.ts` (context + `useReducer`): `{ jobs: Record<id, Job>, overview, auth: "unknown"|"ok"|"needsLogin", connected }`. Actions: `snapshot`, `applyDelta`, `overview`, `resync`. `useEventSource` hook: opens `EventSource('/api/events')` once authenticated; on `snapshot` â†’ replace state; `jobs` â†’ upsert changed + delete removed; `stats` â†’ overview; `resync` or `onerror`â†’refetch snapshot when the browser reconnects (`onopen` after an error). On 401 (`onerror` + probe `/api/overview` 401) â†’ login screen.
- [x] Components (Tailwind, clean single theme, responsive width, no UI kit):
  - `Header` â€” global down/up speed, active count, queue-pause toggle (when paused show an obvious "Queue paused" banner + Resume), settings gear/tab, logout.
  - `AddDownloadForm` â€” toggle between "Links" (textarea, one URL/magnet per line â†’ one `POST /api/jobs` per line, kind auto-detected by `magnet:?` prefix, report per-line failures) and "Torrent / Metalink file" (file input/drop, kind from extension); advanced section: target folder (`dir`), speed limit (`maxDownloadLimit`), "Start at" checkbox â†’ `datetime-local` + repeat select (None/Daily/Weekly) + uses detected `Intl.DateTimeFormat().resolvedOptions().timeZone`.
  - `JobRow` (`React.memo`) â€” name (fallback: first URI host/path or "Fetching metadataâ€¦"), status badge, progress bar (indeterminate when `totalLength == 0`), done/total, speed, ETA, connections, contextual buttons: downloading â†’ Pause/Cancel; paused â†’ Resume/Cancel; queued â†’ Start now/Cancel/â†‘â†“; scheduled â†’ countdown ("in 2 h"), Edit schedule dialog (PATCH), Start now, Cancel; failed â†’ error message + Retry/Delete; completed/canceled â†’ Delete (with optional "delete files" checkbox in a small confirm).
  - Tabs: `Active`, `Queue` (queued + scheduled sections), `History`, `Settings`. Keep tab counts in badges.
  - `SettingsTab` â€” form for the 4 numeric settings + explanation; save â†’ PUT, toast on success/error.
  - `LoginScreen` â€” password input â†’ POST login â†’ reconnect SSE.
  - `Toasts` â€” tiny local queue for API errors.
- [x] `src/format.ts`: `formatBytes`, `formatSpeed`, `formatEta`, `formatDuration`, `toLocalString(epoch)`, `countdown(epoch)` (1 s ticker only while a scheduled job is visible), `epochToLocalInputValue(epoch)` / `localInputValueToEpoch(str)` for the datetime-local field (must round-trip the browser's local zone correctly).
- [x] Live rows: since active jobs update every second, make sure only `Active` rows re-render (memo comparison on the fields shown). No global timers besides countdown in scheduled tab.
- [x] `index.html` title/favicon (inline SVG is fine; no icon dependency).

**Tests:** `npm run build` and `npx tsc --noEmit` clean; optional Vitest for `format.ts` and the reducer. If Playwright is cheap to add, cover login + add URL + tabs; otherwise a manual walkthrough.

**Gate 5:** in a browser against `docker compose up --build`: add URL(s), add magnet, upload `.torrent`; Active tab updates every second; pause/resume/cancel; reorder queue; schedule a job a minute ahead, edit its time; history shows failure text and retry works; settings save applies immediately; hard-refresh keeps state (no flash of wrong data beyond the snapshot fetch); no console errors; JS bundle total (raw) under ~600 KB.

---

### Phase 6 â€” Restart reconciliation, auth, packaging, CI, docs

**Goal:** crash/restart safety and production hardening; every DoD item from README Â§13 passes.

- [x] `services/reconcile.rs` â€” pure function `plan_reconcile(jobs, active, waiting, stopped) -> Vec<JobUpdate>` (unit-testable) + `reconcile_on_boot(state)`:
  - Fetch `tell_active`, `tell_waiting(0, 1000)` (paginate while full page), `tell_stopped(0, 200)` (via gateway; errors â†’ log + continue boot anyway, the dispatcher would otherwise leave jobs stuck? if aria2 is up this succeeds).
  - Build gid sets; resolve `followedBy` chains (within the snapshot, at most 2 hops).
  - For each job with status in (`downloading`, `paused`) or (`queued` with gid):
    - gid (after followedBy) in active/waiting â†’ sync status (`active`â†’`downloading`, `waiting`â†’`downloading` with aria2_status waiting, `paused`â†’`paused`), progress, name, seeder.
    - in stopped â†’ `complete`â†’`completed` (+finished_at), `error`â†’`failed` (+error fields), `removed`â†’`canceled`; clear gid.
    - not found â†’ `status='queued'`, `aria2_gid=NULL`, clear error; if it came from `paused` keep as `queued` (it will be re-submitted from scratch; partial data resumes via aria2 control files).
  - Jobs `downloading` whose gid was a metadata gid that's gone but whose `followedBy` target exists â†’ handled by chain resolution.
  - Emit events, then `apply_settings_to_aria2`, then notify dispatch/poll/schedule.
  - Call this after aria2 is ready at boot **and** after a supervisor respawn.
- [x] Confirm shutdown path: `docker compose stop` â†’ SIGTERM â†’ `tini` â†’ app â†’ `aria2.shutdown` â†’ exit 0 within ~5 s; no `app.db-wal` corruption on next boot (WAL handles it).
- [x] Auth (`api/auth.rs`): middleware layer applied to everything except `/api/health`, `/api/auth/login` (and static assets needed for the login screen). Constant-time password compare (`subtle`). Session tokens: 32 random bytes â†’ hex, stored in `AuthState.tokens: Mutex<HashSet<[u8;32]>>`, cookie `ariawebui_session=<hex>; HttpOnly; SameSite=Lax; Path=/` (+ `; Secure` when `APP_COOKIE_SECURE=1`); parse the `Cookie` header manually. Login sleeps ~250 ms on failure. Logout removes token + clears cookie. When `APP_PASSWORD` is unset: middleware is a no-op and startup logs a `warn!`.
- [x] CSRF hardening: reject state-changing requests (POST/PATCH/PUT/DELETE) whose `Content-Type` is neither `application/json` nor `multipart/form-data` (login included).
- [x] `USAGE.md` (user-facing): quick start (`docker compose up -d`), env vars table, volume permissions (`chown -R 1000:1000 ./config ./downloads`), optional BT ports, backups (`config/`), security warning. Link it from the top of `README.md`. Update README **Status** line to "implemented â€” see PLAN.md / USAGE.md".
- [x] CI workflow `.github/workflows/ci.yml` (if a GitHub remote exists; still commit the file): backend job (`ubuntu-latest`, `apt-get install -y aria2`, fmt, clippy, test), frontend job (`npm ci`, `tsc --noEmit`, `npm run build`), docker job (`docker build`, fail if image size > 60 MB via `docker image inspect`).

**Tests:** `plan_reconcile` unit matrix (active, waiting, paused, stopped-complete, stopped-error, missing, followedBy, stale gid on queued); `tests/restart_it.rs` using `env!("CARGO_BIN_EXE_ariawebui")`: start `serve` with a temp config dir + random port + local test HTTP server, create (a) three queued jobs with `maxConcurrent=1`, (b) a scheduled job due in 5 s, (c) a job paused mid-download (or downloading a slow/large generated file), then `child.kill()` + wait, restart, and assert: the scheduled job fires once soon after boot, downloads continue/resume, exactly one job downloads at a time, no duplicate jobs, completed jobs stay completed. Skip cleanly if `aria2c` is missing.

**Gate 6:** restart test green; `APP_PASSWORD` flow verified via curl (`401` without cookie on `/api/jobs` and `/api/events`, login sets cookie, logout invalidates); settings re-applied after restart; CI green.

---

### Phase 7 â€” Final acceptance & handoff

- [ ] Fresh clone simulation: `docker compose down -v`, remove local `config/` + `downloads/`, `docker compose up --build -d`; walk the **entire** README Â§13 checklist, ticking each box.
- [ ] Measure and record in the final report: image size (`docker image inspect --format '{{.Size}}'`), idle RSS + idle CPU after 60 s idle with 0 jobs and with 1 completed job (`docker stats --no-stream`), active-download RSS/CPU, binary size, frontend bundle size. All must be within README Â§5 budgets; if not, optimize before declaring done.
- [ ] Confirm final image contents: `docker run --rm --entrypoint sh ariawebui:local -c 'ls /usr/bin /bin' | ...` â€” no python/node/curl; `aria2c --version` present; non-root user (`id` â†’ uid 1000); `tini` PID 1.
- [ ] Ensure `cargo test` passes with and without `aria2c` on PATH (integration tests skip cleanly), and `README.md`, `PLAN.md`, `USAGE.md` are consistent with the shipped behavior.
- [ ] Final message: what was built, how to run it, measured numbers vs budgets, known limitations (seeding + concurrency note, in-memory login sessions reset on restart, torrent-complete integration test coverage, etc.).

---

## 3. Trap list (check before every commit)

1. **Lock across await** â€” the #1 source of deadlocks and 1 s stalls. Search for `.lock()` and check the next 10 lines.
2. **Queued jobs holding a paused GID** â€” cancel/delete must `forceRemove` + `removeResult` that GID, else aria2 keeps a zombie paused download.
3. **`followedBy`** â€” magnet/`.torrent` metadata entries are not jobs; swap the tracked GID to the followed one and never create history for the metadata GID.
4. **`forcePause` / `forceRemove`** â€” plain `pause`/`remove` can hang for seconds on BitTorrent.
5. **Poller stop condition** â€” poll only while `downloading` jobs exist; make sure submitting a job always calls `poll_notify` so the poller wakes when it was parked.
6. **Events on every transition** â€” any DB write to a job must emit a `jobs` delta (or `removed`); otherwise the UI drifts until refresh.
7. **`position`** â€” global `max+1` append / `min-1` prepend; `PUT /api/queue/order` rewrites 0..n in one transaction.
8. **Timezones** â€” never use `Local` on the server; browser sends IANA name; use `chrono_tz` only for repeat math.
9. **Mutex poisoning** â€” map a poisoned lock to a 500 `internal` error, never `.unwrap()`.
10. **Docker build** â€” `Cargo.lock` committed; stub-build cleanup in the builder stage; `musl-dev gcc` only in builder; `ca-certificates` in runtime (aria2 HTTPS); `tini` as entrypoint; `USER app` (uid 1000).
11. **Tests that hit the network** â€” only localhost ephemeral ports; random ports everywhere (`127.0.0.1:0`).
12. **Secrets in logs** â€” trace/debug logs must not print aria2 params (they contain the token) or the password.

---

## 4. Suggested commit sequence

1. `phase 0: scaffold backend, frontend, docker packaging`
2. `phase 1: aria2 child process supervision, JSON-RPC client, health`
3. `phase 2: job model, CRUD/actions API, adaptive poller, SSE events`
4. `phase 3: queue dispatcher, ordering, global pause`
5. `phase 4: event-driven scheduler with repeat and timezone rules`
6. `phase 5: frontend (add form, live tabs, history, settings, login)`
7. `phase 6: restart reconciliation, auth, usage docs, CI`
8. `phase 7: final verification and budget measurements`
