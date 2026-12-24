use crate::models::{
    Job, Kind, Queue, QueueSchedule, QueueStats, Repeat, Settings, SpeedRule, Status,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

pub const SCHEMA_VERSION: i64 = 5;

fn db_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

const V1_SQL: &str = "
BEGIN;
CREATE TABLE IF NOT EXISTS jobs (
  id               TEXT PRIMARY KEY,
  kind             TEXT NOT NULL,
  source           TEXT,
  source_file      TEXT,
  name             TEXT,
  dir              TEXT NOT NULL DEFAULT '',
  options          TEXT NOT NULL DEFAULT '{}',
  status           TEXT NOT NULL,
  position         INTEGER NOT NULL,
  scheduled_at     INTEGER,
  repeat_rule      TEXT,
  timezone         TEXT NOT NULL DEFAULT 'UTC',
  aria2_gid        TEXT,
  aria2_status     TEXT,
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
CREATE INDEX IF NOT EXISTS jobs_status_pos ON jobs(status, position);
CREATE INDEX IF NOT EXISTS jobs_gid ON jobs(aria2_gid);
CREATE TABLE IF NOT EXISTS settings (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
);
PRAGMA user_version = 1;
COMMIT;
";

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA synchronous=NORMAL;
         PRAGMA busy_timeout=2000;
         PRAGMA cache_size=-2000;
         PRAGMA mmap_size=0;
         PRAGMA foreign_keys=ON;",
    )?;
    let mut version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version >= SCHEMA_VERSION {
        return Ok(());
    }
    if version < 1 {
        conn.execute_batch(V1_SQL)?;
        version = 1;
    }
    if version < 2 {
        let now = db_now();
        let v2 = format!(
            "BEGIN;
             CREATE TABLE IF NOT EXISTS queues (
               id TEXT PRIMARY KEY,
               name TEXT NOT NULL,
               position INTEGER NOT NULL,
               paused INTEGER NOT NULL DEFAULT 0,
               max_concurrent INTEGER,
               schedule_start INTEGER,
               schedule_end INTEGER,
               schedule_days TEXT NOT NULL DEFAULT '',
               timezone TEXT NOT NULL DEFAULT 'UTC',
               created_at INTEGER NOT NULL,
               updated_at INTEGER NOT NULL
             );
             CREATE UNIQUE INDEX IF NOT EXISTS idx_queues_name ON queues(name COLLATE NOCASE);
             CREATE TABLE IF NOT EXISTS speed_rules (
               id TEXT PRIMARY KEY,
               name TEXT NOT NULL,
               position INTEGER NOT NULL,
               enabled INTEGER NOT NULL DEFAULT 1,
               start_minute INTEGER NOT NULL,
               end_minute INTEGER NOT NULL,
               days TEXT NOT NULL DEFAULT '',
               timezone TEXT NOT NULL DEFAULT 'UTC',
               download_limit INTEGER NOT NULL DEFAULT 0,
               upload_limit INTEGER NOT NULL DEFAULT 0,
               created_at INTEGER NOT NULL,
               updated_at INTEGER NOT NULL
             );
             ALTER TABLE jobs ADD COLUMN queue_id TEXT NOT NULL DEFAULT 'default';
             CREATE INDEX IF NOT EXISTS idx_jobs_queue ON jobs(queue_id, status, position);
             INSERT OR IGNORE INTO queues
               (id, name, position, paused, max_concurrent, schedule_start, schedule_end, schedule_days, timezone, created_at, updated_at)
               VALUES ('default', 'Default', 0, 1, NULL, NULL, NULL, '', 'UTC', {now}, {now});
             PRAGMA user_version = 2;
             COMMIT;"
        );
        conn.execute_batch(&v2)?;
        version = 2;
    }
    if version < 3 {
        // v3: per-job manual start override and queues stopped by default.
        let v3 = "BEGIN;
                  ALTER TABLE jobs ADD COLUMN manual_start INTEGER NOT NULL DEFAULT 0;
                  UPDATE queues SET paused = 1;
                  PRAGMA user_version = 3;
                  COMMIT;";
        conn.execute_batch(v3)?;
        version = 3;
    }
    if version < 4 {
        // v4: bandwidth rules that stop downloads, plus tracking rule-paused jobs.
        let v4 = "BEGIN;
                  ALTER TABLE jobs ADD COLUMN paused_by_rule INTEGER NOT NULL DEFAULT 0;
                  ALTER TABLE speed_rules ADD COLUMN stop_downloads INTEGER NOT NULL DEFAULT 0;
                  PRAGMA user_version = 4;
                  COMMIT;";
        conn.execute_batch(v4)?;
        version = 4;
    }
    if version < 5 {
        // v5: per-job automatic retry counter (failed / stalled downloads).
        let v5 = "BEGIN;
                  ALTER TABLE jobs ADD COLUMN retry_count INTEGER NOT NULL DEFAULT 0;
                  PRAGMA user_version = 5;
                  COMMIT;";
        conn.execute_batch(v5)?;
    }
    Ok(())
}

pub fn seed_settings(conn: &Connection, max_concurrent: u32) -> rusqlite::Result<()> {
    let defaults = Settings {
        max_concurrent,
        max_overall_download_limit: 0,
        max_overall_upload_limit: 0,
        seed_time: 0,
        queue_paused: false,
        split: 5,
        max_connection_per_server: 5,
        max_retries: 3,
    };
    let pairs = [
        ("maxConcurrent", json!(defaults.max_concurrent)),
        (
            "maxOverallDownloadLimit",
            json!(defaults.max_overall_download_limit),
        ),
        (
            "maxOverallUploadLimit",
            json!(defaults.max_overall_upload_limit),
        ),
        ("seedTime", json!(defaults.seed_time)),
        ("queuePaused", json!(defaults.queue_paused)),
        ("split", json!(defaults.split)),
        (
            "maxConnectionPerServer",
            json!(defaults.max_connection_per_server),
        ),
        ("maxRetries", json!(defaults.max_retries)),
    ];
    for (k, v) in pairs {
        conn.execute(
            "INSERT OR IGNORE INTO settings (key, value) VALUES (?1, ?2)",
            params![k, v.to_string()],
        )?;
    }
    Ok(())
}

const JOB_COLS: &str = "id, kind, source, source_file, name, dir, options, status, position, \
    scheduled_at, repeat_rule, timezone, aria2_gid, aria2_status, seeder, total_length, \
    completed_length, error_code, error_message, created_at, started_at, finished_at, updated_at, queue_id, manual_start, paused_by_rule, retry_count";

fn row_to_job(row: &rusqlite::Row<'_>) -> rusqlite::Result<Job> {
    let id: String = row.get(0)?;
    let kind_s: String = row.get(1)?;
    let source: Option<String> = row.get(2)?;
    let source_file: Option<String> = row.get(3)?;
    let name: Option<String> = row.get(4)?;
    let dir: String = row.get(5)?;
    let options_s: String = row.get(6)?;
    let status_s: String = row.get(7)?;
    let position: i64 = row.get(8)?;
    let scheduled_at: Option<i64> = row.get(9)?;
    let repeat_s: Option<String> = row.get(10)?;
    let timezone: String = row.get(11)?;
    let aria2_gid: Option<String> = row.get(12)?;
    let aria2_status: Option<String> = row.get(13)?;
    let seeder: i64 = row.get(14)?;
    let total_length: i64 = row.get(15)?;
    let completed_length: i64 = row.get(16)?;
    let error_code: Option<i64> = row.get(17)?;
    let error_message: Option<String> = row.get(18)?;
    let created_at: i64 = row.get(19)?;
    let started_at: Option<i64> = row.get(20)?;
    let finished_at: Option<i64> = row.get(21)?;
    let updated_at: i64 = row.get(22)?;
    let queue_id: String = row.get(23)?;
    let manual_start: i64 = row.get(24)?;
    let paused_by_rule: i64 = row.get(25)?;
    let retry_count: i64 = row.get(26)?;

    let uris: Option<Vec<String>> = source.and_then(|s| serde_json::from_str(&s).ok());
    let options: Map<String, Value> = serde_json::from_str(&options_s).unwrap_or_default();
    Ok(Job {
        id,
        kind: Kind::parse(&kind_s).unwrap_or(Kind::Uri),
        uris,
        name,
        dir,
        queue_id,
        options,
        status: Status::parse(&status_s).unwrap_or(Status::Queued),
        position,
        scheduled_at,
        repeat: repeat_s.as_deref().and_then(Repeat::parse),
        timezone,
        total_length: total_length.max(0) as u64,
        completed_length: completed_length.max(0) as u64,
        error_code,
        error_message,
        created_at,
        started_at,
        finished_at,
        source_file,
        aria2_gid,
        aria2_status,
        seeder: seeder != 0,
        manual_start: manual_start != 0,
        paused_by_rule: paused_by_rule != 0,
        retry_count: retry_count.max(0) as u32,
        updated_at,
        download_speed: None,
        upload_speed: None,
        connections: None,
        seeder_live: None,
    })
}

pub fn insert_job(conn: &Connection, job: &Job) -> rusqlite::Result<()> {
    let source = job
        .uris
        .as_ref()
        .map(|u| serde_json::to_string(u).unwrap_or_else(|_| "[]".into()));
    conn.execute(
        "INSERT INTO jobs (id, kind, source, source_file, name, dir, options, status, position, \
         scheduled_at, repeat_rule, timezone, aria2_gid, aria2_status, seeder, total_length, \
         completed_length, error_code, error_message, created_at, started_at, finished_at, updated_at, queue_id, manual_start, paused_by_rule, retry_count) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27)",
        params![
            job.id,
            job.kind.as_str(),
            source,
            job.source_file,
            job.name,
            job.dir,
            Value::Object(job.options.clone()).to_string(),
            job.status.as_str(),
            job.position,
            job.scheduled_at,
            job.repeat.map(|r| r.as_str()),
            job.timezone,
            job.aria2_gid,
            job.aria2_status,
            job.seeder as i64,
            job.total_length as i64,
            job.completed_length as i64,
            job.error_code,
            job.error_message,
            job.created_at,
            job.started_at,
            job.finished_at,
            job.updated_at,
            job.queue_id,
            job.manual_start as i64,
            job.paused_by_rule as i64,
            job.retry_count as i64,
        ],
    )?;
    Ok(())
}

pub fn update_job(conn: &Connection, job: &Job) -> rusqlite::Result<()> {
    let source = job
        .uris
        .as_ref()
        .map(|u| serde_json::to_string(u).unwrap_or_else(|_| "[]".into()));
    conn.execute(
        "UPDATE jobs SET kind=?2, source=?3, source_file=?4, name=?5, dir=?6, options=?7, \
         status=?8, position=?9, scheduled_at=?10, repeat_rule=?11, timezone=?12, aria2_gid=?13, \
         aria2_status=?14, seeder=?15, total_length=?16, completed_length=?17, error_code=?18, \
         error_message=?19, created_at=?20, started_at=?21, finished_at=?22, updated_at=?23, \
         queue_id=?24, manual_start=?25, paused_by_rule=?26, retry_count=?27 WHERE id=?1",
        params![
            job.id,
            job.kind.as_str(),
            source,
            job.source_file,
            job.name,
            job.dir,
            Value::Object(job.options.clone()).to_string(),
            job.status.as_str(),
            job.position,
            job.scheduled_at,
            job.repeat.map(|r| r.as_str()),
            job.timezone,
            job.aria2_gid,
            job.aria2_status,
            job.seeder as i64,
            job.total_length as i64,
            job.completed_length as i64,
            job.error_code,
            job.error_message,
            job.created_at,
            job.started_at,
            job.finished_at,
            job.updated_at,
            job.queue_id,
            job.manual_start as i64,
            job.paused_by_rule as i64,
            job.retry_count as i64,
        ],
    )?;
    Ok(())
}

pub fn get_job(conn: &Connection, id: &str) -> rusqlite::Result<Option<Job>> {
    let sql = format!("SELECT {JOB_COLS} FROM jobs WHERE id = ?1");
    conn.query_row(&sql, params![id], row_to_job).optional()
}

pub fn get_job_by_gid(conn: &Connection, gid: &str) -> rusqlite::Result<Option<Job>> {
    let sql = format!("SELECT {JOB_COLS} FROM jobs WHERE aria2_gid = ?1 LIMIT 1");
    conn.query_row(&sql, params![gid], row_to_job).optional()
}

pub fn list_jobs(conn: &Connection, status: Option<&str>) -> rusqlite::Result<Vec<Job>> {
    list_jobs_filtered(conn, status, None)
}

pub fn list_jobs_filtered(
    conn: &Connection,
    status: Option<&str>,
    queue_id: Option<&str>,
) -> rusqlite::Result<Vec<Job>> {
    let mut clauses: Vec<String> = Vec::new();
    let mut values: Vec<String> = Vec::new();
    let mut order = " ORDER BY position ASC, created_at ASC";
    match status {
        None | Some("") | Some("all") => {}
        Some("active") => {
            clauses.push("status IN ('scheduled','queued','downloading','paused')".to_string())
        }
        Some("history") => {
            clauses.push("status IN ('completed','failed','canceled')".to_string());
            order = " ORDER BY COALESCE(finished_at, updated_at) DESC";
        }
        Some(s) => {
            if Status::parse(s).is_none() {
                return Ok(Vec::new());
            }
            clauses.push("status = ?".to_string());
            values.push(s.to_string());
        }
    }
    if let Some(q) = queue_id {
        clauses.push("queue_id = ?".to_string());
        values.push(q.to_string());
    }
    let select = format!("SELECT {JOB_COLS} FROM jobs");
    let sql = if clauses.is_empty() {
        format!("{select}{order}")
    } else {
        format!("{select} WHERE {}{order}", clauses.join(" AND "))
    };
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(values.iter()), row_to_job)?;
    rows.collect()
}

pub fn delete_job(conn: &Connection, id: &str) -> rusqlite::Result<bool> {
    Ok(conn.execute("DELETE FROM jobs WHERE id = ?1", params![id])? > 0)
}

pub fn next_position_append(conn: &Connection, queue_id: &str) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(position), 0) + 1 FROM jobs WHERE queue_id = ?1",
        params![queue_id],
        |r| r.get(0),
    )
}

pub fn next_position_prepend(conn: &Connection, queue_id: &str) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(MIN(position), 0) - 1 FROM jobs WHERE queue_id = ?1",
        params![queue_id],
        |r| r.get(0),
    )
}

pub fn next_scheduled_at(conn: &Connection) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT MIN(scheduled_at) FROM jobs WHERE status = 'scheduled'",
        [],
        |r| r.get(0),
    )
}

pub fn due_scheduled(conn: &Connection, now: i64) -> rusqlite::Result<Vec<Job>> {
    let sql = format!(
        "SELECT {JOB_COLS} FROM jobs WHERE status = 'scheduled' AND scheduled_at IS NOT NULL \
         AND scheduled_at <= ?1 ORDER BY scheduled_at ASC, id ASC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![now], row_to_job)?;
    rows.collect()
}

pub fn count_by_status(conn: &Connection, status: Status) -> rusqlite::Result<u32> {
    conn.query_row(
        "SELECT COUNT(*) FROM jobs WHERE status = ?1",
        params![status.as_str()],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n as u32)
}

pub fn active_count(conn: &Connection) -> rusqlite::Result<u32> {
    conn.query_row(
        "SELECT COUNT(*) FROM jobs WHERE status = 'downloading' OR (status = 'queued' AND aria2_gid IS NOT NULL)",
        [],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n as u32)
}

pub fn active_in_queue(conn: &Connection, queue_id: &str) -> rusqlite::Result<u32> {
    conn.query_row(
        "SELECT COUNT(*) FROM jobs WHERE queue_id = ?1 AND \
         (status = 'downloading' OR (status = 'queued' AND aria2_gid IS NOT NULL))",
        params![queue_id],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n as u32)
}

pub fn count_queued_in_queue(conn: &Connection, queue_id: &str) -> rusqlite::Result<u32> {
    conn.query_row(
        "SELECT COUNT(*) FROM jobs WHERE queue_id = ?1 AND status = 'queued'",
        params![queue_id],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n as u32)
}

pub fn next_queued_in_queue(conn: &Connection, queue_id: &str) -> rusqlite::Result<Option<Job>> {
    let sql = format!(
        "SELECT {JOB_COLS} FROM jobs WHERE status = 'queued' AND queue_id = ?1 \
         ORDER BY position ASC, created_at ASC LIMIT 1"
    );
    conn.query_row(&sql, params![queue_id], row_to_job)
        .optional()
}

/// Next queued job in a queue that was explicitly started by the user, so it
/// may run even while the queue is paused or outside its schedule window.
pub fn next_queued_manual_in_queue(
    conn: &Connection,
    queue_id: &str,
) -> rusqlite::Result<Option<Job>> {
    let sql = format!(
        "SELECT {JOB_COLS} FROM jobs WHERE status = 'queued' AND manual_start = 1 AND queue_id = ?1 \
         ORDER BY position ASC, created_at ASC LIMIT 1"
    );
    conn.query_row(&sql, params![queue_id], row_to_job)
        .optional()
}

pub fn list_jobs_paused_by_rule(conn: &Connection) -> rusqlite::Result<Vec<Job>> {
    let sql = format!("SELECT {JOB_COLS} FROM jobs WHERE paused_by_rule = 1");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], row_to_job)?;
    rows.collect()
}

pub fn next_queued(conn: &Connection) -> rusqlite::Result<Option<Job>> {
    let sql = format!(
        "SELECT {JOB_COLS} FROM jobs WHERE status = 'queued' ORDER BY position ASC, created_at ASC LIMIT 1"
    );
    conn.query_row(&sql, [], row_to_job).optional()
}

pub fn get_settings(conn: &Connection) -> rusqlite::Result<Settings> {
    let mut s = Settings {
        max_concurrent: 3,
        split: 5,
        max_connection_per_server: 5,
        max_retries: 3,
        ..Default::default()
    };
    let mut stmt = conn.prepare("SELECT key, value FROM settings")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    for row in rows {
        let (k, v) = row?;
        let val: Value = serde_json::from_str(&v).unwrap_or(Value::Null);
        match k.as_str() {
            "maxConcurrent" => {
                if let Some(n) = val.as_u64() {
                    s.max_concurrent = n as u32;
                }
            }
            "maxOverallDownloadLimit" => {
                if let Some(n) = val.as_u64() {
                    s.max_overall_download_limit = n;
                }
            }
            "maxOverallUploadLimit" => {
                if let Some(n) = val.as_u64() {
                    s.max_overall_upload_limit = n;
                }
            }
            "seedTime" => {
                if let Some(n) = val.as_u64() {
                    s.seed_time = n;
                }
            }
            "queuePaused" => {
                if let Some(b) = val.as_bool() {
                    s.queue_paused = b;
                }
            }
            "split" => {
                if let Some(n) = val.as_u64() {
                    s.split = n as u32;
                }
            }
            "maxConnectionPerServer" => {
                if let Some(n) = val.as_u64() {
                    s.max_connection_per_server = n as u32;
                }
            }
            "maxRetries" => {
                if let Some(n) = val.as_u64() {
                    s.max_retries = n as u32;
                }
            }
            _ => {}
        }
    }
    Ok(s)
}

pub fn put_settings(conn: &Connection, s: &Settings) -> rusqlite::Result<()> {
    let pairs = [
        ("maxConcurrent", json!(s.max_concurrent)),
        (
            "maxOverallDownloadLimit",
            json!(s.max_overall_download_limit),
        ),
        ("maxOverallUploadLimit", json!(s.max_overall_upload_limit)),
        ("seedTime", json!(s.seed_time)),
        ("queuePaused", json!(s.queue_paused)),
        ("split", json!(s.split)),
        ("maxConnectionPerServer", json!(s.max_connection_per_server)),
        ("maxRetries", json!(s.max_retries)),
    ];
    for (k, v) in pairs {
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![k, v.to_string()],
        )?;
    }
    Ok(())
}

// ---------- queues ----------

pub fn parse_days_csv(s: &str) -> Vec<u8> {
    s.split(',')
        .filter_map(|p| p.trim().parse::<u8>().ok())
        .filter(|d| *d <= 6)
        .collect()
}

pub fn days_to_csv(days: &[u8]) -> String {
    days.iter()
        .map(|d| d.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

const QUEUE_COLS: &str = "id, name, position, paused, max_concurrent, schedule_start, \
    schedule_end, schedule_days, timezone, created_at, updated_at";

fn row_to_queue(row: &rusqlite::Row<'_>) -> rusqlite::Result<Queue> {
    let id: String = row.get(0)?;
    let name: String = row.get(1)?;
    let position: i64 = row.get(2)?;
    let paused: i64 = row.get(3)?;
    let max_concurrent: Option<i64> = row.get(4)?;
    let start: Option<i64> = row.get(5)?;
    let end: Option<i64> = row.get(6)?;
    let days_s: String = row.get(7)?;
    let timezone: String = row.get(8)?;
    let created_at: i64 = row.get(9)?;
    let updated_at: i64 = row.get(10)?;
    let schedule = match (start, end) {
        (Some(s), Some(e)) if s >= 0 && e >= 0 => Some(QueueSchedule {
            start_minute: s as u32,
            end_minute: e as u32,
            days: parse_days_csv(&days_s),
            timezone,
        }),
        _ => None,
    };
    Ok(Queue {
        id,
        name,
        position,
        paused: paused != 0,
        max_concurrent: max_concurrent.map(|v| v.max(0) as u32),
        schedule,
        stats: QueueStats::default(),
        open_now: false,
        next_change_at: None,
        created_at,
        updated_at,
    })
}

pub fn list_queues(conn: &Connection) -> rusqlite::Result<Vec<Queue>> {
    let sql = format!("SELECT {QUEUE_COLS} FROM queues ORDER BY position ASC, id ASC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], row_to_queue)?;
    rows.collect()
}

pub fn get_queue(conn: &Connection, id: &str) -> rusqlite::Result<Option<Queue>> {
    let sql = format!("SELECT {QUEUE_COLS} FROM queues WHERE id = ?1");
    conn.query_row(&sql, params![id], row_to_queue).optional()
}

pub fn queue_name_exists(
    conn: &Connection,
    name: &str,
    exclude_id: Option<&str>,
) -> rusqlite::Result<bool> {
    let n: i64 = match exclude_id {
        Some(id) => conn.query_row(
            "SELECT COUNT(*) FROM queues WHERE name = ?1 COLLATE NOCASE AND id != ?2",
            params![name, id],
            |r| r.get(0),
        )?,
        None => conn.query_row(
            "SELECT COUNT(*) FROM queues WHERE name = ?1 COLLATE NOCASE",
            params![name],
            |r| r.get(0),
        )?,
    };
    Ok(n > 0)
}

pub fn next_queue_position(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(position), -1) + 1 FROM queues",
        [],
        |r| r.get(0),
    )
}

fn queue_schedule_fields(q: &Queue) -> (Option<i64>, Option<i64>, String, String) {
    match &q.schedule {
        Some(s) => (
            Some(s.start_minute as i64),
            Some(s.end_minute as i64),
            days_to_csv(&s.days),
            s.timezone.clone(),
        ),
        None => (None, None, String::new(), "UTC".to_string()),
    }
}

pub fn insert_queue(conn: &Connection, q: &Queue) -> rusqlite::Result<()> {
    let (start, end, days, tz) = queue_schedule_fields(q);
    conn.execute(
        "INSERT INTO queues (id, name, position, paused, max_concurrent, schedule_start, \
         schedule_end, schedule_days, timezone, created_at, updated_at) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
        params![
            q.id,
            q.name,
            q.position,
            q.paused as i64,
            q.max_concurrent.map(|v| v as i64),
            start,
            end,
            days,
            tz,
            q.created_at,
            q.updated_at,
        ],
    )?;
    Ok(())
}

pub fn update_queue(conn: &Connection, q: &Queue) -> rusqlite::Result<()> {
    let (start, end, days, tz) = queue_schedule_fields(q);
    conn.execute(
        "UPDATE queues SET name=?2, position=?3, paused=?4, max_concurrent=?5, \
         schedule_start=?6, schedule_end=?7, schedule_days=?8, timezone=?9, \
         created_at=?10, updated_at=?11 WHERE id=?1",
        params![
            q.id,
            q.name,
            q.position,
            q.paused as i64,
            q.max_concurrent.map(|v| v as i64),
            start,
            end,
            days,
            tz,
            q.created_at,
            q.updated_at,
        ],
    )?;
    Ok(())
}

pub fn delete_queue(conn: &Connection, id: &str) -> rusqlite::Result<bool> {
    Ok(conn.execute("DELETE FROM queues WHERE id = ?1", params![id])? > 0)
}

pub fn count_jobs_in_queue(conn: &Connection, queue_id: &str) -> rusqlite::Result<u32> {
    conn.query_row(
        "SELECT COUNT(*) FROM jobs WHERE queue_id = ?1",
        params![queue_id],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n as u32)
}

/// Clear the one-shot manual-start override for every job in a queue.
pub fn clear_manual_start_in_queue(
    conn: &Connection,
    queue_id: &str,
    now: i64,
) -> rusqlite::Result<usize> {
    conn.execute(
        "UPDATE jobs SET manual_start = 0, updated_at = ?2
         WHERE queue_id = ?1 AND manual_start != 0",
        params![queue_id, now],
    )
}

pub fn queue_stats_for(conn: &Connection, queue_id: &str) -> rusqlite::Result<QueueStats> {
    conn.query_row(
        "SELECT
           COALESCE(SUM(CASE WHEN status = 'downloading' THEN 1 ELSE 0 END), 0),
           COALESCE(SUM(CASE WHEN status IN ('queued','scheduled') THEN 1 ELSE 0 END), 0),
           COALESCE(SUM(CASE WHEN status IN ('completed','failed','canceled') THEN 1 ELSE 0 END), 0)
         FROM jobs WHERE queue_id = ?1",
        params![queue_id],
        |r| {
            Ok(QueueStats {
                active: r.get::<_, i64>(0)? as u32,
                waiting: r.get::<_, i64>(1)? as u32,
                stopped: r.get::<_, i64>(2)? as u32,
            })
        },
    )
}

pub fn all_queue_stats(conn: &Connection) -> rusqlite::Result<HashMap<String, QueueStats>> {
    let mut stmt = conn.prepare(
        "SELECT queue_id,
           SUM(CASE WHEN status = 'downloading' THEN 1 ELSE 0 END),
           SUM(CASE WHEN status IN ('queued','scheduled') THEN 1 ELSE 0 END),
           SUM(CASE WHEN status IN ('completed','failed','canceled') THEN 1 ELSE 0 END)
         FROM jobs GROUP BY queue_id",
    )?;
    let rows = stmt.query_map([], |r| {
        let id: String = r.get(0)?;
        let stats = QueueStats {
            active: r.get::<_, i64>(1).unwrap_or(0).max(0) as u32,
            waiting: r.get::<_, i64>(2).unwrap_or(0).max(0) as u32,
            stopped: r.get::<_, i64>(3).unwrap_or(0).max(0) as u32,
        };
        Ok((id, stats))
    })?;
    let mut out = HashMap::new();
    for row in rows {
        let (id, stats) = row?;
        out.insert(id, stats);
    }
    Ok(out)
}

/// Move every job (any status) from `from` to `to`, appending positions in the target queue.
pub fn move_jobs(conn: &Connection, from: &str, to: &str, now: i64) -> rusqlite::Result<Vec<Job>> {
    let sql = format!(
        "SELECT {JOB_COLS} FROM jobs WHERE queue_id = ?1 \
         ORDER BY position ASC, created_at ASC, id ASC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let jobs: Vec<Job> = stmt
        .query_map(params![from], row_to_job)?
        .collect::<Result<_, _>>()?;
    drop(stmt);
    let next_pos: i64 = conn.query_row(
        "SELECT COALESCE(MAX(position), 0) + 1 FROM jobs WHERE queue_id = ?1",
        params![to],
        |r| r.get(0),
    )?;
    let mut moved = Vec::with_capacity(jobs.len());
    for (step, mut j) in jobs.into_iter().enumerate() {
        j.queue_id = to.to_string();
        j.position = next_pos + step as i64;
        j.updated_at = now;
        update_job(conn, &j)?;
        moved.push(j);
    }
    Ok(moved)
}

pub fn reorder_queue_jobs(
    conn: &Connection,
    queue_id: &str,
    ids: &[String],
    now: i64,
) -> rusqlite::Result<Vec<Job>> {
    let mut changed = Vec::with_capacity(ids.len());
    for (idx, id) in ids.iter().enumerate() {
        if let Some(mut j) = get_job(conn, id)?
            && j.queue_id == queue_id
        {
            j.position = idx as i64;
            j.updated_at = now;
            update_job(conn, &j)?;
            changed.push(j);
        }
    }
    Ok(changed)
}

pub fn reorder_queues(conn: &Connection, ids: &[String], now: i64) -> rusqlite::Result<()> {
    for (idx, id) in ids.iter().enumerate() {
        if let Some(mut q) = get_queue(conn, id)? {
            q.position = idx as i64;
            q.updated_at = now;
            update_queue(conn, &q)?;
        }
    }
    Ok(())
}

// ---------- speed rules ----------

const SPEED_RULE_COLS: &str = "id, name, position, enabled, start_minute, end_minute, days, \
    timezone, download_limit, upload_limit, stop_downloads, created_at, updated_at";

fn row_to_speed_rule(row: &rusqlite::Row<'_>) -> rusqlite::Result<SpeedRule> {
    let days_s: String = row.get(6)?;
    Ok(SpeedRule {
        id: row.get(0)?,
        name: row.get(1)?,
        position: row.get(2)?,
        enabled: row.get::<_, i64>(3)? != 0,
        start_minute: row.get::<_, i64>(4)?.max(0) as u32,
        end_minute: row.get::<_, i64>(5)?.max(0) as u32,
        days: parse_days_csv(&days_s),
        timezone: row.get(7)?,
        download_limit: row.get::<_, i64>(8)?.max(0) as u64,
        upload_limit: row.get::<_, i64>(9)?.max(0) as u64,
        stop_downloads: row.get::<_, i64>(10)? != 0,
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
    })
}

pub fn list_speed_rules(conn: &Connection) -> rusqlite::Result<Vec<SpeedRule>> {
    let sql = format!("SELECT {SPEED_RULE_COLS} FROM speed_rules ORDER BY position ASC, id ASC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], row_to_speed_rule)?;
    rows.collect()
}

pub fn get_speed_rule(conn: &Connection, id: &str) -> rusqlite::Result<Option<SpeedRule>> {
    let sql = format!("SELECT {SPEED_RULE_COLS} FROM speed_rules WHERE id = ?1");
    conn.query_row(&sql, params![id], row_to_speed_rule)
        .optional()
}

pub fn speed_rule_name_exists(
    conn: &Connection,
    name: &str,
    exclude_id: Option<&str>,
) -> rusqlite::Result<bool> {
    let n: i64 = match exclude_id {
        Some(id) => conn.query_row(
            "SELECT COUNT(*) FROM speed_rules WHERE name = ?1 COLLATE NOCASE AND id != ?2",
            params![name, id],
            |r| r.get(0),
        )?,
        None => conn.query_row(
            "SELECT COUNT(*) FROM speed_rules WHERE name = ?1 COLLATE NOCASE",
            params![name],
            |r| r.get(0),
        )?,
    };
    Ok(n > 0)
}

pub fn next_speed_rule_position(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(position), -1) + 1 FROM speed_rules",
        [],
        |r| r.get(0),
    )
}

pub fn insert_speed_rule(conn: &Connection, r: &SpeedRule) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO speed_rules (id, name, position, enabled, start_minute, end_minute, days, \
         timezone, download_limit, upload_limit, stop_downloads, created_at, updated_at) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
        params![
            r.id,
            r.name,
            r.position,
            r.enabled as i64,
            r.start_minute as i64,
            r.end_minute as i64,
            days_to_csv(&r.days),
            r.timezone,
            r.download_limit as i64,
            r.upload_limit as i64,
            r.stop_downloads as i64,
            r.created_at,
            r.updated_at,
        ],
    )?;
    Ok(())
}

pub fn update_speed_rule(conn: &Connection, r: &SpeedRule) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE speed_rules SET name=?2, position=?3, enabled=?4, start_minute=?5, \
         end_minute=?6, days=?7, timezone=?8, download_limit=?9, upload_limit=?10, \
         stop_downloads=?11, created_at=?12, updated_at=?13 WHERE id=?1",
        params![
            r.id,
            r.name,
            r.position,
            r.enabled as i64,
            r.start_minute as i64,
            r.end_minute as i64,
            days_to_csv(&r.days),
            r.timezone,
            r.download_limit as i64,
            r.upload_limit as i64,
            r.stop_downloads as i64,
            r.created_at,
            r.updated_at,
        ],
    )?;
    Ok(())
}

pub fn delete_speed_rule(conn: &Connection, id: &str) -> rusqlite::Result<bool> {
    Ok(conn.execute("DELETE FROM speed_rules WHERE id = ?1", params![id])? > 0)
}

pub fn reorder_speed_rules(conn: &Connection, ids: &[String], now: i64) -> rusqlite::Result<()> {
    for (idx, id) in ids.iter().enumerate() {
        if let Some(mut r) = get_speed_rule(conn, id)? {
            r.position = idx as i64;
            r.updated_at = now;
            update_speed_rule(conn, &r)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        migrate(&conn).unwrap();
        seed_settings(&conn, 3).unwrap();
        conn
    }

    #[test]
    fn migrate_is_idempotent() {
        let conn = mem();
        migrate(&conn).unwrap();
        let v: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, 5);
        let s = get_settings(&conn).unwrap();
        assert_eq!(s.max_concurrent, 3);
        assert_eq!(s.max_retries, 3);
        assert_eq!(s.max_overall_download_limit, 0);
        assert!(!s.queue_paused);
        let queues = list_queues(&conn).unwrap();
        assert_eq!(queues.len(), 1);
        assert_eq!(queues[0].id, "default");
        assert_eq!(queues[0].name, "Default");
        assert!(queues[0].paused, "queues must start stopped by default");
    }

    #[test]
    fn migrate_v2_to_v3_pauses_queues_and_adds_manual_start() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(V1_SQL).unwrap();
        conn.execute(
            "INSERT INTO jobs (id, kind, source, status, position, created_at, updated_at) \
             VALUES ('old2','uri','[\"http://x\"]','queued',1,1,1)",
            [],
        )
        .unwrap();
        conn.execute_batch(
            "BEGIN;
             CREATE TABLE queues (
               id TEXT PRIMARY KEY, name TEXT NOT NULL, position INTEGER NOT NULL,
               paused INTEGER NOT NULL DEFAULT 0, max_concurrent INTEGER,
               schedule_start INTEGER, schedule_end INTEGER,
               schedule_days TEXT NOT NULL DEFAULT '', timezone TEXT NOT NULL DEFAULT 'UTC',
               created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
             );
             CREATE TABLE speed_rules (
               id TEXT PRIMARY KEY, name TEXT NOT NULL, position INTEGER NOT NULL,
               enabled INTEGER NOT NULL DEFAULT 1, start_minute INTEGER NOT NULL,
               end_minute INTEGER NOT NULL, days TEXT NOT NULL DEFAULT '',
               timezone TEXT NOT NULL DEFAULT 'UTC',
               download_limit INTEGER NOT NULL DEFAULT 0,
               upload_limit INTEGER NOT NULL DEFAULT 0,
               created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
             );
             ALTER TABLE jobs ADD COLUMN queue_id TEXT NOT NULL DEFAULT 'default';
             INSERT INTO queues (id,name,position,paused,created_at,updated_at)
               VALUES ('default','Default',0,0,1,1),('night','Night',1,0,1,1);
             INSERT INTO speed_rules
               (id,name,position,enabled,start_minute,end_minute,days,timezone,download_limit,upload_limit,created_at,updated_at)
               VALUES ('r-old','Old',0,1,0,1440,'','UTC',1000,0,1,1);
             PRAGMA user_version = 2;
             COMMIT;",
        )
        .unwrap();
        migrate(&conn).unwrap();
        migrate(&conn).unwrap();
        let v: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, 5);
        let queues = list_queues(&conn).unwrap();
        assert!(queues.iter().all(|q| q.paused));
        let job = get_job(&conn, "old2").unwrap().unwrap();
        assert!(!job.manual_start);
        assert!(!job.paused_by_rule);
        assert_eq!(job.retry_count, 0);
        let rule = get_speed_rule(&conn, "r-old").unwrap().unwrap();
        assert_eq!(rule.download_limit, 1000);
        assert!(!rule.stop_downloads);
    }

    #[test]
    fn migrate_v3_to_v4_adds_stop_downloads_and_paused_by_rule() {
        let conn = Connection::open_in_memory().unwrap();
        migrate(&conn).unwrap();
        // Build a v3-shaped schema by removing the v4-only columns.
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE jobs DROP COLUMN paused_by_rule;
             ALTER TABLE speed_rules DROP COLUMN stop_downloads;
             ALTER TABLE jobs DROP COLUMN retry_count;
             PRAGMA user_version = 3;
             COMMIT;",
        )
        .unwrap();
        migrate(&conn).unwrap();
        let v: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, 5);
        assert!(list_speed_rules(&conn).unwrap().is_empty());
    }

    #[test]
    fn migrate_v1_to_v2_backfills_default_queue() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(V1_SQL).unwrap();
        conn.execute(
            "INSERT INTO jobs (id, kind, source, status, position, created_at, updated_at) \
             VALUES ('old1','uri','[\"http://x\"]','queued',5,1,1)",
            [],
        )
        .unwrap();
        let v: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, 1);
        migrate(&conn).unwrap();
        migrate(&conn).unwrap();
        let v: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, 5);
        let q = get_queue(&conn, "default").unwrap().unwrap();
        assert_eq!(q.name, "Default");
        assert!(q.paused);
        assert_eq!(count_jobs_in_queue(&conn, "default").unwrap(), 1);
        let job = get_job(&conn, "old1").unwrap().unwrap();
        assert_eq!(job.queue_id, "default");
        assert_eq!(job.position, 5);
        assert!(!job.manual_start);
        assert!(!job.paused_by_rule);
        // speed_rules table exists
        assert!(list_speed_rules(&conn).unwrap().is_empty());
    }

    #[test]
    fn migrate_v1_file_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(V1_SQL).unwrap();
            conn.execute(
                "INSERT INTO jobs (id, kind, source, status, position, created_at, updated_at) \
                 VALUES ('filejob','uri','[\"http://y\"]','completed',2,10,10)",
                [],
            )
            .unwrap();
        }
        let conn = Connection::open(&path).unwrap();
        migrate(&conn).unwrap();
        // Simulate a second boot against the same file.
        drop(conn);
        let conn = Connection::open(&path).unwrap();
        migrate(&conn).unwrap();
        let v: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, 5);
        let job = get_job(&conn, "filejob").unwrap().unwrap();
        assert_eq!(job.queue_id, "default");
        assert_eq!(job.position, 2);
        let queues = list_queues(&conn).unwrap();
        assert_eq!(queues.len(), 1);
        assert_eq!(queues[0].id, "default");
        assert!(queues[0].paused);
    }

    #[test]
    fn settings_round_trip() {
        let conn = mem();
        let s = Settings {
            max_concurrent: 7,
            max_overall_download_limit: 1234,
            max_overall_upload_limit: 99,
            seed_time: 10,
            queue_paused: true,
            split: 4,
            max_connection_per_server: 8,
            max_retries: 4,
        };
        put_settings(&conn, &s).unwrap();
        let back = get_settings(&conn).unwrap();
        assert_eq!(back.max_concurrent, 7);
        assert_eq!(back.max_overall_download_limit, 1234);
        assert_eq!(back.max_overall_upload_limit, 99);
        assert_eq!(back.seed_time, 10);
        assert!(back.queue_paused);
        assert_eq!(back.split, 4);
        assert_eq!(back.max_connection_per_server, 8);
        assert_eq!(back.max_retries, 4);
    }

    #[test]
    fn migrate_v4_to_v5_adds_retry_count() {
        let conn = Connection::open_in_memory().unwrap();
        migrate(&conn).unwrap();
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE jobs DROP COLUMN retry_count;
             PRAGMA user_version = 4;
             COMMIT;",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO jobs (id, kind, source, status, position, created_at, updated_at) \
             VALUES ('old4','uri','[\"http://x\"]','failed',1,1,1)",
            [],
        )
        .unwrap();
        migrate(&conn).unwrap();
        migrate(&conn).unwrap();
        let v: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, 5);
        let job = get_job(&conn, "old4").unwrap().unwrap();
        assert_eq!(job.retry_count, 0);
    }

    #[test]
    fn job_crud_and_status_filters() {
        let conn = mem();
        let mut j = Job::new_defaults("j1".into(), Kind::Uri, 10);
        j.uris = Some(vec!["https://example.com/a".into()]);
        j.position = next_position_append(&conn, "default").unwrap();
        insert_job(&conn, &j).unwrap();
        assert_eq!(j.position, 1);

        let mut j2 = j.clone();
        j2.id = "j2".into();
        j2.status = Status::Completed;
        j2.position = next_position_append(&conn, "default").unwrap();
        insert_job(&conn, &j2).unwrap();
        assert_eq!(j2.position, 2);

        assert_eq!(list_jobs(&conn, Some("active")).unwrap().len(), 1);
        assert_eq!(list_jobs(&conn, Some("history")).unwrap().len(), 1);
        assert_eq!(list_jobs(&conn, None).unwrap().len(), 2);
        assert_eq!(
            list_jobs_filtered(&conn, None, Some("default"))
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            list_jobs_filtered(&conn, None, Some("other"))
                .unwrap()
                .len(),
            0
        );

        let mut upd = get_job(&conn, "j1").unwrap().unwrap();
        upd.status = Status::Downloading;
        upd.aria2_gid = Some("abc".into());
        current_update(&conn, &upd);
        assert_eq!(get_job_by_gid(&conn, "abc").unwrap().unwrap().id, "j1");
        assert_eq!(active_count(&conn).unwrap(), 1);
        assert_eq!(active_in_queue(&conn, "default").unwrap(), 1);

        assert!(delete_job(&conn, "j1").unwrap());
        assert!(get_job(&conn, "j1").unwrap().is_none());
    }

    fn current_update(conn: &Connection, j: &Job) {
        update_job(conn, j).unwrap();
    }

    #[test]
    fn due_scheduled_orders_by_time() {
        let conn = mem();
        for (id, ts) in [("b", 200), ("a", 100), ("c", 300)] {
            let mut j = Job::new_defaults(id.into(), Kind::Uri, 1);
            j.status = Status::Scheduled;
            j.scheduled_at = Some(ts);
            j.position = next_position_append(&conn, "default").unwrap();
            insert_job(&conn, &j).unwrap();
        }
        assert_eq!(next_scheduled_at(&conn).unwrap(), Some(100));
        let due = due_scheduled(&conn, 250).unwrap();
        let ids: Vec<String> = due.into_iter().map(|j| j.id).collect();
        assert_eq!(ids, vec!["a", "b"]);
    }

    #[test]
    fn queue_and_rule_crud() {
        let conn = mem();
        let now = db_now();
        let mut q = Queue {
            id: "q2".into(),
            name: "Night".into(),
            position: next_queue_position(&conn).unwrap(),
            paused: false,
            max_concurrent: Some(2),
            schedule: Some(QueueSchedule {
                start_minute: 120,
                end_minute: 360,
                days: vec![1, 2, 3, 4, 5],
                timezone: "Europe/Berlin".into(),
            }),
            stats: QueueStats::default(),
            open_now: false,
            next_change_at: None,
            created_at: now,
            updated_at: now,
        };
        insert_queue(&conn, &q).unwrap();
        let back = get_queue(&conn, "q2").unwrap().unwrap();
        assert_eq!(back.schedule, q.schedule);
        assert_eq!(back.max_concurrent, Some(2));
        assert!(queue_name_exists(&conn, "night", None).unwrap());
        assert!(!queue_name_exists(&conn, "night", Some("q2")).unwrap());
        q.name = "Night 2".into();
        update_queue(&conn, &q).unwrap();
        assert_eq!(get_queue(&conn, "q2").unwrap().unwrap().name, "Night 2");

        let mut rule = SpeedRule {
            id: "r1".into(),
            name: "Work".into(),
            position: next_speed_rule_position(&conn).unwrap(),
            enabled: true,
            start_minute: 540,
            end_minute: 1020,
            days: vec![1, 2, 3, 4, 5],
            timezone: "UTC".into(),
            download_limit: 1024,
            upload_limit: 0,
            stop_downloads: false,
            created_at: now,
            updated_at: now,
        };
        insert_speed_rule(&conn, &rule).unwrap();
        assert_eq!(get_speed_rule(&conn, "r1").unwrap().unwrap(), rule);
        let mut stop = rule.clone();
        stop.stop_downloads = true;
        update_speed_rule(&conn, &stop).unwrap();
        assert!(get_speed_rule(&conn, "r1").unwrap().unwrap().stop_downloads);
        rule.enabled = false;
        update_speed_rule(&conn, &rule).unwrap();
        assert!(!get_speed_rule(&conn, "r1").unwrap().unwrap().enabled);
        assert!(delete_speed_rule(&conn, "r1").unwrap());
        assert!(delete_queue(&conn, "q2").unwrap());
    }
}
