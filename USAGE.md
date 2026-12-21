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

Open **http://localhost:8080** (change `APP_PASSWORD` in `docker-compose.yml`
before exposing it to anything but your own machine — see [Security](#8-security)).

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
| `APP_PASSWORD` | *(unset)* | Enables the single-user login gate. Unset = every API/SSE call is allowed (the app logs a startup warning). |
| `APP_COOKIE_SECURE` | *(unset)* | Set to `1` (or `true`) to add the `Secure` attribute to the session cookie. Use when the UI is served over HTTPS (e.g. behind a reverse proxy). |
| `MAX_CONCURRENT_DOWNLOADS` | `3` | Initial concurrency limit (1–64) used only when the database is first created. Afterwards edit **Settings → Max concurrent downloads**. |
| `CONFIG_DIR` | `/config` | State directory: `app.db`, `uploads/`, `.rpc-secret`, optional `aria2.conf`, `aria2.log`. |
| `DOWNLOAD_DIR` | `/downloads` | Root directory for all downloaded files. Job subdirectories are created under it. |
| `STATIC_DIR` | `/app/static` | Built frontend served by the app (baked into the image). |
| `ARIA2_RPC_PORT` | `6800` | Loopback RPC port used between the app and its `aria2c` child. Never publish it. |
| `ARIA2_RPC_SECRET` | auto-generated | If unset, 32 random hex chars are generated on first boot and stored in `/config/.rpc-secret` (mode 0600). Normally leave unset. |
| `TZ` | `UTC` | Container timezone for logs. Scheduling itself is timezone-safe: the browser sends the job's IANA timezone with every schedule, so DST and travel are handled without changing this. |
| `RUST_LOG` | `info` | Log filter for the app (`tracing`). Use `RUST_LOG=debug` only for troubleshooting; secrets and passwords are never logged. |

Runtime settings (**Settings** tab, or `GET/PUT /api/settings`):

| Setting | Default | Notes |
|---------|---------|-------|
| Max concurrent downloads | `3` | 1–64. The app enforces this by only feeding up to N jobs to aria2; aria2's own limit is fixed at 64. |
| Max overall download limit | `0` | Bytes/sec, `0` = unlimited. Applied live as aria2 `max-overall-download-limit`. |
| Max overall upload limit | `0` | Bytes/sec, `0` = unlimited. |
| Seed time | `0` | Minutes. `0` means stop seeding once a torrent finishes. |
| Queue paused | `false` | Global pause; running downloads finish, nothing new starts. Also toggleable from the header. |

Settings are stored in SQLite, survive restarts, and are pushed to aria2 on boot
and after every aria2 respawn.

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

- **Add download** (top box): paste one or more HTTP/HTTPS/FTP URLs or a
  `magnet:` link per line, or upload a `.torrent` / `.metalink` file. Optional:
  subdirectory under `/downloads`, per-job speed limit (KB/s), option JSON,
  schedule time, and repeat rule. The chosen subdirectory is validated and always
  stays inside `/downloads`.
- **Active tab**: downloading and paused jobs with live progress, speed, ETA,
  connections, and Pause / Resume / Cancel / Retry actions.
- **Queue tab**: waiting jobs (reorder with ↑/↓) and scheduled jobs (countdown
  and inline "edit time"). Reordering is persisted immediately.
- **History tab**: completed, failed, and canceled jobs. Failures show aria2's
  `errorCode` / `errorMessage`; Retry re-submits from the saved source.
- **Settings tab**: concurrency, global speed limits, seeding time, queue pause.
- **Header**: live speeds, active/waiting/stopped counts, queue pause toggle,
  connection indicator, sign out when a password is set.
- **Live updates**: one Server-Sent Events stream (`/api/events`). If it drops,
  the app reconnects and re-syncs automatically; there is no polling timer in the
  browser.

### Scheduling and repeats

- A future `scheduledAt` puts the job in **Scheduled**; at that instant it moves
  to the queue (respecting concurrency and queue pause).
- A scheduled time that passed while the container was down fires once on boot.
- **Repeat** (daily/weekly) requires a future scheduled time and a valid IANA
  timezone (the browser sends its own). Repeats fire at the same local wall-clock
  time, including across DST changes, at most once per missed slot.
- Editing a scheduled job keeps it editable via the Queue tab; **Start now**
  bypasses the schedule.
- Job `dir` values are subdirectories under `/downloads` (absolute paths,
  `..`, and drive/UNC prefixes are rejected). `options.out` must be a plain file
  name.

---

## 6. Container internals (what to expect)

- PID 1 is `tini`, which forwards signals and reaps zombies; the app is a child.
- `ariawebui serve` starts, opens/migrates SQLite, ensures the RPC secret, spawns
  `aria2c` with fixed safe flags (RPC on loopback, `--continue=true`,
  `--auto-save-interval=1`, `--file-allocation=none`, etc.), waits for RPC,
  reconciles state, then serves HTTP.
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
| `GET /api/health` | Public health: `{ok, aria2:{connected, version}}` (`200`, or `503` with `ok:false` when aria2 is unreachable); always reachable without login. |
| `POST /api/auth/login` | `{"password":"..."}` → sets `ariawebui_session` cookie; `401` on failure (250 ms delay). |
| `POST /api/auth/logout` | Clears the caller's session cookie and invalidates that token. |
| `GET /api/overview` | Speeds, active/waiting/stopped counts, `queuePaused`, `aria2Connected`. |
| `GET /api/jobs[?status=...]` | List jobs (live fields included while downloading). |
| `POST /api/jobs` | Create URI/magnet job (`application/json`) or `.torrent`/`.metalink` upload (`multipart/form-data`). |
| `PATCH /api/jobs/{id}` | Edit queued/scheduled job: `dir`, `options`, `scheduledAt`, `repeat`, `timezone` (explicit `null` clears). |
| `DELETE /api/jobs/{id}[?deleteFiles=true]` | Remove a job; optionally delete its files under `/downloads`. |
| `POST /api/jobs/{id}/pause\|resume\|cancel\|retry\|start-now` | Job actions (body `{}`). |
| `PUT /api/queue/order` | `{"ids":[...]}` — permutation of all currently queued job ids. |
| `POST /api/queue/pause\|resume` | Global queue pause toggle. |
| `GET /api/settings`, `PUT /api/settings` | Read / partially update runtime settings. |
| `GET /api/events` | SSE stream: `snapshot`, `jobs`, `stats`, `resync` events. |

When `APP_PASSWORD` is set, every `/api/*` route except `/api/health` and
`/api/auth/login` requires a valid session cookie (including `/api/events`).
State-changing requests (`POST`/`PUT`/`PATCH`/`DELETE`) must send
`Content-Type: application/json` or `multipart/form-data`, otherwise they are
rejected with `400` — a basic CSRF guard on top of `SameSite=Lax`.

Example with auth enabled:

```bash
curl -i -c cookies.txt -H 'Content-Type: application/json' \
  -d '{"password":"change-me"}' http://localhost:8080/api/auth/login
curl -b cookies.txt http://localhost:8080/api/jobs
curl -i -b cookies.txt -X POST -H 'Content-Type: application/json' \
  -d '{}' http://localhost:8080/api/auth/logout
```

---

## 8. Security

- **Set `APP_PASSWORD`** before exposing the UI beyond your own machine, and put
  it behind an HTTPS reverse proxy with `APP_COOKIE_SECURE=1` if it leaves your
  LAN. The password is compared in constant time; sessions are random 32-byte
  tokens held in memory only — restarting the container logs everyone out.
- Anyone who can use the UI can make the container fetch arbitrary URLs and write
  files under `/downloads`. That is inherent to a downloader; treat access as
  shell-adjacent.
- Only port `8080` is published. aria2 RPC is bound to `127.0.0.1` inside the
  container with a generated secret kept in `/config/.rpc-secret`; neither the
  secret nor the password is ever logged or returned by the API.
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
| 401 on every request after restart | With `APP_PASSWORD` set, sessions are in-memory: simply log in again. |
| A scheduled job did not start at the exact second | It becomes `queued` on time, but downloads start only when a concurrency slot is free and the queue is not paused. |
| Torrent shows no peers | Outbound peer traffic works without extra config; uncomment the BT port lines in `docker-compose.yml` for inbound peers and set `listen-port`/`dht-listen-port` in `/config/aria2.conf`. |
| Failed download | History shows aria2's `errorCode` and `errorMessage`; fix the source (e.g. 404/dead URL) and press **Retry**. |
| Forgot password | Edit `APP_PASSWORD` in `docker-compose.yml` (or unset it) and `docker compose up -d`. |
| Need to start over | `docker compose down`, delete `./config` (and optionally `./downloads`), `docker compose up -d`. |

---

## 10. Notes & limitations

- **Seeding**: by default `seedTime=0`, so torrents stop once complete and leave
  the queue. Increase **Seed time** in Settings if you want to seed for a while;
  seeding torrents continue to occupy the slot they were started in.
- **Concurrency**: the app enforces `maxConcurrent` by only starting that many
  jobs in aria2; aria2's own `max-concurrent-downloads` is fixed at 64 so its
  queue never throttles the app's dispatcher. Queue order and slots are owned by
  the app, not aria2.
- **Single user, single replica**: sessions and the login rate-limit-free simple
  gate are designed for one person on a trusted network; there is no multi-user
  isolation or horizontal scaling.
- **Restart behavior**: a job that was `paused` when the container stopped comes
  back as `queued` and resumes from partial data on disk. Jobs that were
  `downloading` keep partial files via aria2's `*.aria2` control files
  (auto-saved every second), so a hard kill loses at most about a second of
  transfer. Completed/failed/canceled history, queued jobs, and scheduled jobs
  survive exactly.
- **Torrent/magnet completion**: torrent and magnet jobs are handled through the
  same job model; metadata GIDs are followed to the real download GID. Automated
  tests exercise real aria2 for HTTP downloads; full swarm downloads depend on
  tracker/peer availability and are best verified manually.
- **Uploads** (`.torrent`/`.metalink`) are limited to 10 MB each and stored under
  generated names in `/config/uploads`. A metalink that lists more than one file
  is treated as its first file only (one job = one aria2 download); any extra
  aria2 downloads created from the same metalink are removed immediately and a
  warning is logged.
