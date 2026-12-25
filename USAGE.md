# AriaWebUI — User Guide

AriaWebUI is a small self-hosted download manager: a web UI, a persistent queue, a
scheduler, and an `aria2c` engine all inside **one Docker container**. SQLite in
`/config` is the source of truth; `aria2c` is supervised by the app and only talks
to it over loopback.

- Web UI + API: `http://localhost:8080`
- Data: `./config` (state, must be backed up) and `./downloads` (your files)
- Only port `8080` is published; aria2's RPC port `6800` stays on `127.0.0.1` inside the container.

---

## 1. Quick start

Requirements: Docker with Compose v2, about 45 MB of image disk space, and a
little RAM (idle container is well under the 45 MB budget).

```bash
mkdir -p config downloads
# The container runs as uid/gid 1000. On Linux bind mounts you usually need:
sudo chown -R 1000:1000 config downloads

docker compose up -d --build
docker compose ps           # wait for "healthy"
```

Open **http://localhost:8080** (see [Security](#8-security) before exposing it
to anything but your own machine).

Check health from the host:

```bash
docker compose exec ariawebui ariawebui healthcheck   # exits 0 when healthy
docker compose logs -f ariawebui
```

Stop / update:

```bash
docker compose down                 # graceful: app stops aria2, saves state
docker compose up -d --build        # rebuild and recreate after git pull
```

A graceful `docker compose stop` lets `aria2c` flush its `*.aria2` control files
and the app exit cleanly. After a crash (or `docker kill`), the next start
reconciles jobs against aria2: partial HTTP downloads resume from the on-disk
offset (control files are auto-saved every second), queued/scheduled jobs keep
their order and schedule, and completed/failed history is untouched.

---

## 2. Configuration (environment variables)

All settings are optional; defaults are in the `Dockerfile` / `Dockerfile`-backed
compose service.

| Variable | Default | Meaning |
|----------|---------|---------|
| `APP_PORT` | `8080` | Port the web UI/API listens on **inside** the container. Change the compose port mapping if you want a different host port. |
| `MAX_CONCURRENT_DOWNLOADS` | `3` | Initial concurrency limit (1–64) used only when the database is first created. Afterwards edit **Settings → Max concurrent downloads**. |
| `CONFIG_DIR` | `/config` | State directory: `app.db`, `uploads/`, `.rpc-secret`, optional `aria2.conf`, `aria2.log`. |
| `DOWNLOAD_DIR` | `/downloads` | Root directory for all downloaded files. Job subdirectories are created under it. |
| `STATIC_DIR` | `/app/static` | Built frontend served by the app (baked into the image). |
| `ARIA2_RPC_PORT` | `6800` | Loopback RPC port used between the app and its `aria2c` child. Never publish it. |
| `ARIA2_RPC_SECRET` | auto-generated | If unset, 32 random hex chars are generated on first boot and stored in `/config/.rpc-secret` (mode 0600). Normally leave unset. |
| `TZ` | `UTC` | Container timezone for logs. Scheduling itself is timezone-safe: the browser sends the job's IANA timezone with every schedule, so DST and travel are handled without changing this. |
| `RUST_LOG` | `info` | Log filter for the app (`tracing`). Use `RUST_LOG=debug` only for troubleshooting; secrets and passwords are never logged. |

Runtime settings (**Settings** dialog in the sidebar, or `GET/PUT /api/settings`):

| Setting | Default | Notes |
|---------|---------|-------|
| Max concurrent downloads | `3` | 1–64. The app enforces this by only feeding up to N jobs to aria2; aria2's own limit is fixed at 64. |
| Max overall download limit | `0` | Bytes/sec, `0` = unlimited. Applied live as aria2 `max-overall-download-limit`. |
| Max overall upload limit | `0` | Bytes/sec, `0` = unlimited. |
| Seed time | `0` | Minutes. `0` means stop seeding once a torrent finishes. |
| Connections per download | `5` | 1–16. aria2 `split`: how many connections one file may use. Set both this and max connections per server above 1 for multi-connection downloads. |
| Max connections per server | `5` | 1-16. aria2 `max-connection-per-server`: how many connections may be opened to one server. `1` forces one connection per server; queued jobs pick up changes when they start. |
| Max retries | `3` | 0-100; `0` disables automatic retries. Failed downloads (aria2 errors, missing GIDs, failed submissions) are re-queued at the end of their queue up to this many times. An active download with zero speed for 60 seconds is treated as stalled, removed from aria2, and retried the same way. Manual **Retry** resets the job's retry counter. |
| Queue paused | `false` | Global pause; running downloads finish, nothing new starts. Also toggleable from Settings; resume from the main banner. |

Settings are stored in SQLite, survive restarts, and are pushed to aria2 on boot
and after every aria2 respawn.

**Restart aria2** in the Settings dialog (or `POST /api/aria2/restart`) gracefully
stops and respawns the `aria2c` child without restarting the app/container.
Running downloads pause briefly and resume from their control files, jobs are
reconciled, and saved settings/speed rules are re-applied.

---

## 3. Volumes & permissions

| Host path | Container path | Contents |
|-----------|----------------|----------|
| `./config` | `/config` | `app.db` (+ `-wal`/`-shm`), `uploads/<job-id>.{torrent,metalink}`, `.rpc-secret`, optional `aria2.conf`, `aria2.log`. **Back this up.** |
| `./downloads` | `/downloads` | All completed and partial downloaded files. Safe to back up separately; large. |

The container runs as the non-root user `app` (uid/gid **1000**). With bind
mounts, make the host directories writable by uid 1000:

```bash
sudo chown -R 1000:1000 ./config ./downloads
```

If you cannot use uid 1000 on the host, use named volumes instead (Docker
initializes ownership from the image):

```yaml
volumes:
  aria-config:
  aria-downloads:
services:
  ariawebui:
    volumes:
      - aria-config:/config
      - aria-downloads:/downloads
```

**Backup:** stop the container (or at least don't write during the copy) and
archive `config/` — it holds the database, uploaded torrent/metalink files, and
the generated RPC secret. Settings and job history are restored with it.
`downloads/` is just your data.

---

## 4. Ports & BitTorrent

| Port | Exposure | Purpose |
|------|----------|---------|
| `8080/tcp` | Published (`8080:8080`) | Web UI, REST API, SSE stream |
| `6800/tcp` | Loopback only | aria2 JSON-RPC between app and its child; not reachable from the host or LAN |
| `6881–6889` tcp/udp | Optional, commented out in `docker-compose.yml` | Inbound BitTorrent peer traffic for better swarm connectivity |

Outbound BitTorrent (trackers, DHT, peer connections, magnets) works without
publishing any extra ports. Uncomment the BT port lines in `docker-compose.yml`
only if you want inbound peers; aria2 listens on those ports inside the container
as configured through `/config/aria2.conf` (aria2 reads it at boot if present —
the app's own flags for RPC binding, port, secret, dir, and supervision always
take precedence).

Optional `/config/aria2.conf` extras such as BT listen ports:

```conf
listen-port=6881-6889
dht-listen-port=6881-6889
enable-dht=true
```

---

## 5. Using the UI

- **Sidebar**: the AriaWebUI logo, live download/upload speeds and connection
  state, the queue list in dispatch order with per-queue activity counts, a `+`
  button to open the queue manager, and **Settings** / **Logout** at the bottom.
  Clicking a queue makes it the *active queue*; the table shows only that
  queue's downloads and the add form pre-selects it. Drag a queue row or use
  its ↑/↓ buttons to change dispatch order. A running queue (`not paused` and
  inside its window) shows a spinner, a stopped queue a stop glyph, and a queue
  outside its window a clock. On narrow screens the sidebar opens from the menu
  button.
- **Top bar**: active queue name and status, **Clear completed** (asks for
  confirmation and can also remove files from disk) to remove completed
  downloads from the active queue, **Start queue / Stop queue** to start or
  stop the active queue, **Stop all** to stop the queue and immediately pause
  every actively downloading job in it (clearing per-job manual starts), and
  **Add download**. A banner offers
  **Resume all** when the global queue pause is on, explains that individual
  downloads can still be started while the active queue is stopped, and warns
  when live updates disconnect. On phones the top bar collapses to compact
  Start/Stop, Add and overflow (⋮: Clear completed, Stop all) buttons, and the
  downloads table switches to stacked cards with progress, speeds and the same
  row actions.
- **Downloads table**: columns Type, Filename, Progress, Source, Download
  speed, Upload speed and Actions. Type distinguishes Magnet, Direct,
  Torrent and Metalink. **Start** resumes paused jobs, starts queued/scheduled
  jobs now (even when their queue is stopped or outside its window), and
  retries failed/canceled jobs; **Stop** pauses downloading jobs and cancels
  queued/scheduled ones; queued jobs also have visible ↑/↓ reorder buttons in
  the Actions column; **Delete** asks for confirmation and can also remove
  files from disk. The chevron expands a details row with full source links,
  folder, done/total, ETA, connections, error text, schedule countdown + inline
  edit, queued reorder ↑/↓ inside the queue, and move to another queue.
- **Selecting several downloads**: tick the checkbox at the left of each row, or
  Shift-click a row checkbox to select the whole range from the last one you
  clicked. The header checkbox selects all downloads in the active queue (a dash
  means only some are selected). A small floating island appears at the bottom
  right with the selected count and **Start** (resume paused, start
  queued/scheduled now, retry failed/canceled), **Stop** (pause downloading,
  cancel queued/scheduled), **Delete** (asks for confirmation, with an option to
  also delete files from disk), and **×** to clear the selection. Buttons are
  disabled when none of the selected downloads can use them; a mixed selection
  applies the action only to the jobs that support it. The selection stays
  after Start/Stop, drops deleted jobs, and clears when you switch queues.
- **Reordering columns**: drag a column header onto another header, or open
  **Columns** and use the left/right buttons (touch/keyboard friendly). Use
  **Reset** to restore the default order. The order is saved in the
  `awui_columns` cookie for that browser.
- **Sorting the queue**: when the active queue has at least two queued jobs,
  open **Sort queue** and choose Name (A–Z / Z–A), Oldest/Newest added first,
  Smallest/Largest first, or Least/Most progress first. Sorting rewrites the
  queue's persisted dispatch order; ties keep their existing relative order.
  The per-job up/down buttons remain available for fine-tuning.
- **Add download**: paste one or more HTTP/HTTPS/FTP URLs or a `magnet:` link
  per line, or upload a `.torrent` / `.metalink` file. Optional: queue,
  subdirectory under `/downloads`, per-job speed limit (KB/s), option JSON,
  schedule time, and repeat rule. The chosen subdirectory is validated and
  always stays inside `/downloads`.
- **Settings** (sidebar): **General** covers concurrency, fallback overall
  speed limits, seeding time, and global queue pause; **Bandwidth rules** is the
  ordered list of time-of-day speed rules (create, edit, enable/disable,
  reorder, delete) with the active rule and current effective download/upload
  limits, plus a hint that Settings limits are the fallback when no rule
  matches. Overall speed limits are labelled as the fallback for bandwidth
  rules; pausing one queue from the sidebar is separate from the global queue
  pause.
- **Failures** show aria2's `errorCode` / `errorMessage` in the expanded
  details row; Retry re-submits from the saved source.
- **Live updates**: one Server-Sent Events stream (`/api/events`). If it drops,
  the app reconnects and re-syncs automatically; there is no polling timer in the
  browser. The only timers are the visible scheduled-job countdown and one
  `setTimeout` per queue to refresh at its next window boundary.

### Queues and queue windows

- Every job belongs to a queue; the built-in **Default** queue (id `default`)
  always exists, can be renamed, and cannot be deleted. Create additional queues
  with the `+` button in the sidebar (or **Manage queues**). **Queues start
  stopped**, including new queues and the Default queue on a fresh database:
  nothing starts automatically until you press **Start queue**.
- Queues are dispatched top to bottom in the order shown in the sidebar and
  queue dialog. Drag sidebar rows or use the ↑/↓ buttons (or the dialog's
  arrows) to reorder. Each queue can set a **concurrent limit**; **Use global**
  inherits the Settings `maxConcurrent`. The lower per-queue cap applies, and
  the global cap always wins across all queues.
- **Start/Stop** on a queue (or the **Start queue / Stop queue** button in the
  top bar) controls automatic starts in that queue only; downloads already
  running continue. A stopped queue's queued jobs stay put, but any individual
  job can still be run with its own **Start** (play) button — it may run even
  while the queue is stopped or outside its window, subject to the queue cap,
  global concurrency limit, and global queue pause. The global queue pause
  halts every start (including individual starts); use **Resume all** on the
  banner to clear it.
- A queue can have a recurring **open window**: start/end times (exclusive end;
  the range may cross midnight, e.g. `22:00`–`02:00`), day checkboxes, and an
  IANA timezone. Day lists apply to the start day for windows that cross
  midnight. DST gaps move forward, and ambiguous times use the earlier instant.
  Outside its window the queue is **closed**: no new starts, but running
  downloads are never paused and finish normally. Queued jobs start at the next
  boundary without a restart.
- Deleting a non-empty queue requires choosing a **Move jobs to** target; all of
  its jobs (any status) move to the end of that queue first. The Default queue
  cannot be deleted.
- `start-at` scheduling is independent of queue windows: a due scheduled job
  becomes `queued` in its queue, and the queue's pause/window/cap then decide
  when it actually downloads.

### Bandwidth rules

- Rules override the global download/upload limits from **Settings** while
  their weekly window is active. They are evaluated top to bottom; the **first
  enabled matching rule wins**. Disable a rule or reorder it to change priority.
- Each rule has a name, time window (start/end, may cross midnight), day
  checkboxes, an IANA timezone, and download/upload limits entered in KB/s
  (`0` = unlimited). Example: `Work hours` — Mon–Fri `09:00`–`17:00`,
  `Europe/Berlin`, download `1024` KB/s, upload `128` KB/s. Another example:
  `Night` — every day `22:00`–`06:00`, download `0`, upload `0` for unlimited.
- **Stop downloads completely**: tick **Stop all downloads completely during
  this window** (`stopDownloads`) to pause all running downloads and block new
  starts for the entire window. Example: `Sleep` — every day `23:00`–`07:00`,
  `Europe/Berlin`, stop downloads enabled. Running downloads are force-paused
  and automatically resume when the window ends (subject to queues and
  concurrency caps); jobs you paused or canceled yourself stay that way. While
  a stop window is active it cannot be overridden by Start now/Resume, and the
  rule's speed limits are not applied (they only matter when the stop option is
  off). The effective-limits banner shows **downloads stopped**.
- When no enabled rule matches, the fallback limits from **Settings**
  (`maxOverallDownloadLimit` / `maxOverallUploadLimit`) apply. Editing the
  fallback takes effect immediately when no rule matches and is used whenever a
  rule window is inactive.
- Limits are applied as aria2 **global** options, so per-job `maxDownloadLimit`
  still applies on top (aria2 uses the lower of the two). Changes apply
  immediately, and active rules survive aria2 respawns and container restarts
  because they are re-evaluated from SQLite on boot.

### Scheduling and repeats

- A future `scheduledAt` puts the job in **Scheduled**; at that instant it moves
  to the queue (respecting concurrency and queue pause).
- A scheduled time that passed while the container was down fires once on boot.
- **Repeat** (daily/weekly) requires a future scheduled time and a valid IANA
  timezone (the browser sends its own). Repeats fire at the same local wall-clock
  time, including across DST changes, at most once per missed slot.
- Editing a scheduled job keeps it editable via the details row (chevron in the
  Filename cell); **Start now** (the Start action) bypasses the schedule.
- Job `dir` values are subdirectories under `/downloads` (absolute paths,
  `..`, and drive/UNC prefixes are rejected). `options.out` must be a plain file
  name.

---

## 6. Container internals (what to expect)

- **Upgrading from schema v1/v2/v3:** on first boot the app automatically
  migrates `/config/app.db` to schema v5 (v2 adds `queues` + `speed_rules`,
  seeds the Default queue, moves every existing job into it; v3 adds internal
  `jobs.manual_start` and pauses all existing queues so nothing starts
  unexpectedly; v4 adds `speed_rules.stop_downloads` and internal
  `jobs.paused_by_rule`; v5 adds internal `jobs.retry_count` and seeds the
  `maxRetries` setting to `3`). The migration is idempotent and safe to restart
  after. Back up `./config` before upgrading — downgrading to an older image is
  not supported once migrated.
- PID 1 is `tini`, which forwards signals and reaps zombies; the app is a child.
- `ariawebui serve` starts, opens/migrates SQLite, ensures the RPC secret, spawns
  `aria2c` with fixed safe flags (RPC on loopback, `--continue=true`,
  `--auto-save-interval=1`, `--file-allocation=none`, etc.), waits for RPC,
  reconciles state, applies effective settings and active speed limits, then
  serves HTTP.
- If `aria2c` dies, a supervisor restarts it with backoff (1 s doubling to 30 s)
  and reconciles again after each restart. The UI shows "aria2 offline" until it
  is back.
- On `SIGTERM`/`SIGINT` (e.g. `docker compose stop`), the app stops accepting
  requests, calls `aria2.shutdown` (graceful, saves control files), waits up to
  5 s, and exits 0.
- `ariawebui healthcheck` performs one HTTP GET to `/api/health` and exits 0/1;
  it needs no `curl`/`wget`/`python`/`node`, which are absent from the runtime
  image.
- Files: SQLite DB `app.db`, aria2 log `/config/aria2.log`, app logs on stdout
  (`docker compose logs -f ariawebui`).

---

## 7. API quick reference

All responses are JSON unless noted. Errors use
`{"error":{"code":"...","message":"..."}}`. Times are UTC epoch **seconds**.

| Method & path | Purpose |
|---------------|---------|
| `GET /api/health` | Health: `{ok, aria2:{connected, version}}` (`200`, or `503` with `ok:false` when aria2 is unreachable). |
| `GET /api/overview` | Speeds, active/waiting/stopped counts, `queuePaused`, `aria2Connected`, `effectiveDownloadLimit`, `effectiveUploadLimit`, `effectiveStopDownloads`. |
| `GET /api/jobs[?status=...&queueId=...]` | List jobs (live fields included while downloading); optional queue filter. |
| `POST /api/jobs` | Create URI/magnet job (`application/json`) or `.torrent`/`.metalink` upload (`multipart/form-data`). Accepts optional `queueId` (default `default`; unknown → 400). |
| `PATCH /api/jobs/{id}` | Edit queued/scheduled job: `dir`, `options`, `scheduledAt`, `repeat`, `timezone`, `queueId` (queue changes only while scheduled/queued); explicit `null` clears where allowed. |
| `DELETE /api/jobs/{id}[?deleteFiles=true]` | Remove a job; optionally delete its files under `/downloads`. |
| `POST /api/jobs/clear-completed` | Body `{queueId?, deleteFiles?}`: remove completed jobs (optionally from one queue); returns `{ok, removed, filesDeleted}`. |
| `POST /api/jobs/{id}/pause\|resume\|cancel\|retry\|start-now` | Job actions (body `{}`). `start-now`/`resume` run that one job even while its queue is stopped/closed, subject to caps and the global pause. |
| `GET/POST /api/queues` | List queues ordered by `position, id` / create `{name, maxConcurrent?, schedule?}` (`201`; duplicate name → `409`); new queues are created stopped (`paused: true`). |
| `PATCH/DELETE /api/queues/{id}` | Patch `name` / `maxConcurrent` (`null` = inherit global) / `schedule` (`null` clears). Delete requires `?moveTo=<queueId>` while non-empty; Default queue → `409`. |
| `POST /api/queues/{id}/pause\|resume` | Per-queue pause flag (body `{}`); running downloads keep going. |
| `POST /api/queues/{id}/stop-all` | Stop the queue, clear its manual-start flags, and immediately pause every actively downloading job in it; returns `{ok, stopped}`. |
| `PUT /api/queues/order` | `{"ids":[...]}` — permutation of all queue ids, rewrites dispatch order. |
| `PUT /api/queues/{id}/order` | `{"ids":[...]}` — permutation of that queue's queued job ids. |
| `PUT /api/queue/order` | Alias for `PUT /api/queues/default/order`. |
| `POST /api/queue/pause\|resume` | Global queue pause toggle. |
| `GET/POST /api/speed-rules` | List rules / create `{name, enabled?, startMinute, endMinute, days, timezone, downloadLimit?, uploadLimit?, stopDownloads?}` (`201`; duplicate name → `409`). |
| `PATCH/DELETE /api/speed-rules/{id}` | Partial update / delete a bandwidth rule. |
| `PUT /api/speed-rules/order` | `{"ids":[...]}` — permutation of all rule ids, sets evaluation order. |
| `GET /api/speed-rules/active` | Current `{downloadLimit, uploadLimit, ruleId, stopDownloads}`. |
| `GET /api/settings`, `PUT /api/settings` | Read / partially update runtime settings; overall limits are the fallback for bandwidth rules. |
| `POST /api/aria2/restart` | Gracefully stop and respawn the supervised `aria2c` process; returns `{"ok":true}` immediately and reconciles jobs/settings asynchronously. |
| `GET /api/events` | SSE stream: `snapshot` (`{jobs, overview, queues}`), `jobs`, `stats`, `queues`, `resync` events. |

All API and SSE routes are open; there is no login gate. State-changing
requests (`POST`/`PUT`/`PATCH`/`DELETE`) must send `Content-Type:
application/json` or `multipart/form-data`, otherwise they are rejected with
`400` — a basic CSRF guard.

Example:

```bash
curl http://localhost:8080/api/jobs
curl -H 'Content-Type: application/json' -d '{}' \
  -X POST http://localhost:8080/api/queue/pause
```

---

## 8. Security

- **No login gate**: anyone who can reach the container can use the UI and API.
  Keep it on your local machine or trusted LAN, or put it behind your own
  authenticating reverse proxy (with HTTPS) if it leaves your LAN.
- Anyone who can use the UI can make the container fetch arbitrary URLs and write
  files under `/downloads`. That is inherent to a downloader; treat access as
  shell-adjacent.
- Only port `8080` is published. aria2 RPC is bound to `127.0.0.1` inside the
  container with a generated secret kept in `/config/.rpc-secret`; the secret is
  never logged or returned by the API.
- The API never accepts raw aria2 option bags: only a whitelist of per-job options
  and global settings is allowed. Paths (`dir`, `out`, delete targets) are
  validated to stay inside `/downloads`.
- The container runs as non-root uid 1000 with a minimal Alpine runtime (no
  Python, no Node, no package manager tooling beyond BusyBox).
- Schedule times/timezones are resolved server-side with `chrono-tz` using the
  IANA name sent by the browser; the server never relies on its own local
  timezone.

---

## 9. Troubleshooting

| Symptom | Fix |
|---------|-----|
| Container is `unhealthy` | Check `docker compose logs ariawebui`; ensure `APP_PORT` matches the published port and the port is not in use. `ariawebui healthcheck` probes `127.0.0.1:$APP_PORT/api/health`. |
| `permission denied` creating `app.db` or downloads | Bind mounts must be writable by uid 1000: `sudo chown -R 1000:1000 ./config ./downloads`, or use named volumes. |
| UI loads but "aria2 offline" | Another process on the host/network namespace is using `ARIA2_RPC_PORT` (default 6800) inside the container (rare); check logs for `aria2c exited unexpectedly`. The supervisor retries with backoff. |
| A scheduled job did not start at the exact second | It becomes `queued` on time, but automatic starts require an open queue (started and inside any schedule window), free queue/global slots, and the global queue not paused. New queues start stopped: press **Start queue**, or press **Start** on that individual job to run it anyway. |
| Torrent shows no peers | Outbound peer traffic works without extra config; uncomment the BT port lines in `docker-compose.yml` for inbound peers and set `listen-port`/`dht-listen-port` in `/config/aria2.conf`. |
| Failed or stalled download | Automatic retries re-queue it up to **Settings -> Max retries** times (default 3). If it still fails, expand the row for aria2's `errorCode` and `errorMessage`; fix the source (e.g. 404/dead URL) and press **Start** (Retry), which resets the retry counter. Set Max retries to `0` to disable automatic retries. |
| Download fails with "file already exists" / creates `name.1.bin` | Re-adding a job whose target file is already in the download folder resumes or overwrites that file in place. A file that is already complete is marked **Completed** (even on a duplicate download); a partial file resumes automatically instead of failing or creating a renamed `.1` copy. No manual cleanup is needed unless you want a fresh download, in which case delete the job with "also delete files" first. |
| Need to start over | `docker compose down`, delete `./config` (and optionally `./downloads`), `docker compose up -d`. |

---

## 10. Notes & limitations

- **Seeding**: by default `seedTime=0`, so torrents stop once complete and leave
  the queue. Increase **Seed time** in Settings if you want to seed for a while;
  seeding torrents continue to occupy the slot they were started in.
- **Concurrency**: the app enforces global `maxConcurrent` and each queue's
  optional cap by only starting that many jobs in aria2; aria2's own
  `max-concurrent-downloads` is fixed at 64 so its queue never throttles the
  app's dispatcher. Queue order, per-queue order, and slots are owned by the
  app, not aria2. The global cap always wins over per-queue caps.
- **Queue windows don't pause running downloads**: closing a queue's window
  stops automatic new starts in that queue only; downloads already running
  continue to completion. Stopping a queue behaves the same way. Individual
  jobs can still be started with their own play button (unless the global queue
  pause is on), and the per-job Pause action stops one running download.
- **Existing files and duplicate downloads**: every submission passes per-download `continue=true`, `allow-overwrite=true`, and `auto-file-renaming=false`, so an existing target file is resumed or overwritten in place rather than failing with aria2 `errorCode` 13 or creating `.1` renamed copies. When aria2 still reports `errorCode` 13, the poller/boot reconcile checks the target file(s) under the download directory: a complete file (size matches aria2's reported length) marks the job **Completed**; a partial file is re-queued for an in-place resume (one bounded special attempt is allowed even with **Max retries** = `0`). A re-queued job with a known persisted `totalLength` is also completed directly by the dispatcher if the file on disk already has that size.
- **Failed and stalled downloads**: when a download fails (aria2 error, GID
  disappears, submission fails, or reconcile reports an error) and the job has
  used fewer than **Max retries** (Settings, default 3, `0` disables), it is
  automatically re-queued at the end of its queue with a fresh submission; the
  dispatcher starts it under normal queue/window/cap rules. An active
  non-seeding download whose speed stays `0` for 60 seconds is force-removed
  from aria2 (including its download result) and handled by the same retry
  policy with message `download stalled`. Once the retry budget is exhausted
  the job stays `failed` with the last error. Manual **Retry** resets the
  counter and requeues immediately.
- **Bandwidth rules are aria2 global limits, except stop windows**: speed-limit
  rules apply to the aria2 process as a whole (like Settings limits), not per
  queue. Per-job `maxDownloadLimit` still applies on top and aria2 uses the
  lower value. Rules never modify per-job options, and changing limits does not
  restart running downloads. A rule with **stop downloads** enabled is enforced
  by the app itself: running downloads are force-paused (slots freed) and new
  starts are blocked until the window ends, at which point the app
  automatically re-queues and resumes only the downloads it paused. Queues and
  concurrency caps still apply on resume. If the container restarts during a
  stop window, rule-paused jobs reconcile back to `queued` and remain held
  until the window ends.
- **Windows are evaluated in their own timezone**: queue windows and bandwidth
  rules store an IANA timezone and resolve times server-side with `chrono-tz`;
  DST gaps shift forward and ambiguous times pick the earlier instant. For
  windows crossing midnight, the day list refers to the start day.
- **Single user, single replica**: designed for one person on a trusted network;
  there is no multi-user isolation, authentication, or horizontal scaling.
- **Restart behavior**: a job that was `paused` when the container stopped comes
  back as `queued` and resumes from partial data on disk. Jobs that were
  `downloading` keep partial files via aria2's `*.aria2` control files
  (auto-saved every second), so a hard kill loses at most about a second of
  transfer. Completed/failed/canceled history, queued jobs, and scheduled jobs
  survive exactly.
- **Torrent/magnet completion**: torrent and magnet jobs are handled through the
  same job model; the metadata GID stays tracked until aria2 exposes the real
  `followedBy` download GID (active, waiting, or stopped), then the job follows
  it to completion. Magnet links are matched case-insensitively. Automated tests
  exercise real aria2 for HTTP downloads; full swarm downloads depend on
  tracker/peer availability and are best verified manually.
- **Uploads** (`.torrent`/`.metalink`) are limited to 10 MB each and stored under
  generated names in `/config/uploads`. A metalink that lists more than one file
  is treated as its first file only (one job = one aria2 download); any extra
  aria2 downloads created from the same metalink are removed immediately and a
  warning is logged.
