# AGENTS.md

AriaWebUI is a single-user, self-hosted aria2 web UI. Rust/axum backend (`backend/`, edition 2024), React 19 + TypeScript + Vite + Tailwind v4 frontend (`frontend/`), shipped as one Alpine image where `ariawebui` spawns and supervises `aria2c` under `tini`. SQLite is the source of truth (`/config/app.db`); aria2 is an execution engine reconciled on boot. `README.md` is the spec, `PLAN.md` the phase/verification record, `USAGE.md` the user guide.

## Commands

Backend (run from `backend/`):
- Gates: `cargo fmt --check`, `cargo clippy --all-targets --locked -- -D warnings`, `cargo test --locked`
- Focused: `cargo test --locked --lib`, `--test api_it`, `--test aria2_it`, `--test restart_it` (append a test-name filter).
- `tests/aria2_it.rs` and `tests/restart_it.rs` need `aria2c` on `PATH`. Each test guards with `common::aria2c_available()` and returns early, so the suite reports `ok` even when everything was skipped — check the pass count/time or run with `aria2c` installed. Never use `#[ignore]`. CI hides `aria2c` and reruns those targets to verify clean skipping.
- `restart_it` spawns the real binary via `CARGO_BIN_EXE_ariawebui` (which spawns real `aria2c`) and kills the process tree (`taskkill` on Windows).
- `api_it` drives the real axum router with the public fake gateway `ariawebui::testing::FakeAria2` and a temp SQLite DB. Unit tests cover state machine, DST/repeat math, validation, and event serialization.

Frontend (run from `frontend/`):
- `npm ci`; `npx tsc --noEmit`; `npm run build` (runs `tsc --noEmit && vite build`). No lint or test runner is configured.
- On Windows PowerShell, invoke npm through `cmd /c "npx tsc --noEmit && npm run build"`.
- `npm run dev` proxies `/api` to `http://127.0.0.1:8000` (`vite.config.ts`), while the backend defaults to `APP_PORT=8080`. For local dev run the backend with `APP_PORT=8000` plus local `CONFIG_DIR`/`DOWNLOAD_DIR` paths; it also needs `aria2c` on `PATH` to boot.

Docker (repo root):
- `docker compose up --build -d` -> http://localhost:8080. Compose uses image `ariawebui:local`, container `ariawebui`, bind mounts `./config:/config` and `./downloads:/downloads`, and `APP_PASSWORD=change-me`; the healthcheck lives in `docker-compose.yml` (`ariawebui healthcheck`, no auth) rather than the Dockerfile.
- Health: `docker compose exec ariawebui ariawebui healthcheck`.
- Gates: image size `docker image inspect --format '{{.Size}}' ariawebui:local` <= 60,000,000 bytes; built raw JS `cat frontend/dist/assets/*.js | wc -c` <= 600,000 bytes.
- `.github/workflows/ci.yml` mirrors the backend, frontend, and Docker gates, including a container health/auth smoke test.

## Hard constraints (gates, not aspirations)

- Runtime image contains only Alpine + `aria2` + `tini` + the binary + static assets. No Python/Node/npm/curl. Don't add TLS or heavy crates (`reqwest` is `default-features = false, features = ["json"]`); release profile is size-optimized (`opt-level = "z"`, LTO, `panic = "abort"`, strip).
- Idle budget: idle RSS <= 45 MB total, idle CPU ~0%. Poller runs a 1 s `tellActive` loop only while a job is downloading or awaiting its first GID; scheduler and dispatcher sleep on `Notify`; no periodic work at idle. The frontend has no polling timers either — one `EventSource('/api/events')` in `store.tsx`; don't add `setInterval` polling.
- No `unwrap()`/`expect()`/panics on request paths. Return `AppError` (`errors.rs`), which renders `{ "error": { "code", "message" } }` with 400 `bad_request`, 401 `unauthorized`, 404 `not_found`, 409 `invalid_state`, 500 `internal`.
- Never log the RPC secret, password, session tokens, or full aria2 option dumps.
- Locking: `state.db` is `std::sync::Mutex<Connection>`. Pattern: lock -> copy -> drop guard -> `.await` RPC -> relock -> write. Never hold the DB mutex or `state.live` across `.await`; use `errors::lock_db` instead of unwrapping. `state.dispatch_lock` is the `tokio::sync::Mutex` that serializes dispatch.
- Naming/time: DB columns are `snake_case`; all API JSON is `camelCase` (`#[serde(rename_all = "camelCase")]`, mirrored in `frontend/src/types.ts`); all timestamps are UTC epoch seconds (`i64`).
- Per-job `options` are a camelCase whitelist (`ALLOWED_OPTION_KEYS`, `option_to_aria2` in `models.rs`; validation in `services/jobs.rs`), mapped to aria2 kebab-case keys. Unknown keys -> 400; never pass arbitrary client option bags to aria2.
- Settings persist as JSON rows in SQLite (`db::get_settings`/`put_settings`). `changeGlobalOption` does not survive aria2 restarts, so settings must be re-applied on boot and after every respawn (`reconcile_on_boot` calls `apply_settings_to_aria2`). `MAX_CONCURRENT_DOWNLOADS` only seeds `maxConcurrent` on first DB creation (`INSERT OR IGNORE`). Schema version is `PRAGMA user_version` = 1 in `db.rs::migrate`.
- `aria2.addMetalink` returns an array of GIDs. `RealAria2::add_metalink` tracks the first, force-removes extras, and logs a warning; keep that handling (multi-file metalink tracks only the first file, documented in `USAGE.md`).

## Non-obvious behavior to preserve

- CSRF guard in `api/auth.rs` (layered on `/api`): every POST/PUT/PATCH/DELETE must send `Content-Type: application/json` or `multipart/form-data`, otherwise 400 before auth runs. This includes login, logout, and body-less actions (`POST /api/jobs/{id}/cancel`, `DELETE /api/jobs/{id}`, `POST /api/queue/pause`). Send `{}` with JSON content type; the frontend `apiFetch` wrapper already adds the header/body. Multipart uploads are `kind=torrent|metalink` + `file`.
- Auth only exists when `APP_PASSWORD` is non-empty (unset = open API with a startup warning). Password compare is constant-time with a 250 ms delay on mismatch. Login sets `ariawebui_session` (32 random bytes hex; `HttpOnly; SameSite=Lax; Path=/`; `Secure` when `APP_COOKIE_SECURE` is `1` or `true`). Tokens live in memory on `AppState`, so all sessions die on restart; logout removes only the caller's token. Exempt from auth: `/api/health` and `/api/auth/login`; `/api/overview`, `/api/jobs`, `/api/events`, etc. all require the cookie when a password is set.
- Job state machine: `services/jobs.rs::next_status` is the single transition table (unit-tested); route all status changes through it. Active slots are occupied by `downloading` jobs plus `queued` jobs that still hold a paused GID. Pausing frees a slot; resuming with no free slot keeps the GID and sets `queued`, and the dispatcher unpauses it later. Cancel/delete of a `queued` job with a GID force-removes it and its download result. Completed clears `aria2_gid` and sets `finished_at`; retry clears GID/error and resubmits from the persisted `source`/`source_file` (never reuse a failed GID). Uploads are persisted under `/config/uploads/<job_id>.{torrent,metalink}` so crash recovery can resubmit them.
- Every mutating service must persist, emit the SSE event, and notify the right handle (`notify_dispatch`, `notify_schedule`, `notify_poll` via `AppState` helpers). SSE: first frame is `snapshot`, then `jobs`, `stats`, `resync`; broadcast capacity is 64, `Lagged` -> `resync`; overview `stats` is emitted only when changed (`AppState::emit_overview` compares `last_overview`).
- Scheduler (`services/scheduler.rs`): `sleep_until(next due)` woken by `Notify`; repeats fire at the same local wall-clock time in the job's IANA timezone (`chrono-tz`), creating one occurrence job and advancing the template row. Missed one-off jobs become `queued` on boot; a missed repeating job fires once then advances to the next future occurrence.
- aria2 lifecycle (`aria2/process.rs`): app-controlled flags are passed on the CLI so they override a user `/config/aria2.conf` (which is only added via `--conf-path` when the file exists). Keep `--auto-save-interval=1`: it lets partial `.aria2` control files survive hard kills so restart tests can verify Range resume. RPC secret comes from `ARIA2_RPC_SECRET` or is generated into `/config/.rpc-secret` (0600) and is never logged. Supervision respawns aria2c with backoff 1 s -> 30 s and runs reconcile after each successful start. Don't use aria2 `--save-session`/`--input-file`; the DB is the only source of truth.
- Magnet/metadata downloads use `followedBy`: the job's GID must be replaced by the followed GID when it appears; never create jobs for `followedBy`/`belongsTo` entries. Use `forcePause`/`forceRemove` (`force: true`) for UI actions. aria2's own `--max-concurrent-downloads=64`; real concurrency is enforced by the app dispatcher from `settings.maxConcurrent`. With `seedTime > 0`, seeding torrents occupy a concurrency slot; default `0` stops immediately on completion.
- Boot order (`main.rs`): config -> create dirs -> open DB/migrate/seed -> RPC secret -> spawn aria2c -> wait ready -> `reconcile_on_boot` -> spawn supervisor/scheduler/dispatcher/poller -> axum server. Graceful shutdown cancels the token, calls aria2 `shutdown`, and waits boundedly.

## Where things live

- `backend/src/api/`: `mod.rs` router + cache headers; `auth.rs` middleware/login; `jobs.rs`, `queue.rs`, `settings.rs`, `system.rs` (`/health`, `/overview`), `events.rs` (SSE).
- `backend/src/services/`: `jobs.rs` (creation, validation, state machine, settings apply), `scheduler.rs`, `dispatcher.rs`, `poller.rs`, `reconcile.rs`.
- `backend/src/aria2/`: `process.rs`, `rpc.rs`, `gateway.rs` (`Aria2Api` trait, `RealAria2`, `DlStatus`).
- `backend/src/`: `models.rs`, `state.rs`, `db.rs`, `events.rs`, `errors.rs`, `config.rs`, `testing.rs` (`FakeAria2`).
- `backend/tests/`: `api_it.rs`, `aria2_it.rs`, `restart_it.rs`, `common/mod.rs` (loopback HTTP file server with Range tracking, `aria2c_available`, `free_port`).
- `frontend/src/`: `api.ts` (fetch wrapper adding JSON content type and `{}` bodies), `store.tsx` (reducer + SSE lifecycle), `types.ts` (mirrors API camelCase JSON), `format.ts`, `actions.ts`, `App.tsx`, `components/` (tabs, forms, memoized `JobRow`).

## Changing things safely

- API/schema changes: update backend serde models, `frontend/src/types.ts`, and the docs (`README.md` §8.2 / `PLAN.md` §1 and `USAGE.md` where user-facing). Keep DB -> API mapping explicit.
- New per-download option: add the camelCase key to `ALLOWED_OPTION_KEYS` and `option_to_aria2`, add validation in `services/jobs.rs::validate_options`, and update the UI/docs.
- Before finishing: run backend fmt/clippy/test; run frontend typecheck/build if frontend changed; if Dockerfile, dependencies, aria2 args, or runtime behavior changed, rebuild the image, check size, boot via compose, verify health/logs, and re-check idle RSS/CPU when lifecycle/polling behavior changed.
