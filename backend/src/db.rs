use crate::models::{Job, Kind, Repeat, Settings, Status};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};

pub const SCHEMA_VERSION: i64 = 1;

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA synchronous=NORMAL;
         PRAGMA busy_timeout=2000;
         PRAGMA cache_size=-2000;
         PRAGMA mmap_size=0;
         PRAGMA foreign_keys=ON;",
    )?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version >= SCHEMA_VERSION {
        return Ok(());
    }
    conn.execute_batch(
        "BEGIN;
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
         COMMIT;",
    )?;
    Ok(())
}

pub fn seed_settings(conn: &Connection, max_concurrent: u32) -> rusqlite::Result<()> {
    let defaults = Settings {
        max_concurrent,
        max_overall_download_limit: 0,
        max_overall_upload_limit: 0,
        seed_time: 0,
        queue_paused: false,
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
    completed_length, error_code, error_message, created_at, started_at, finished_at, updated_at";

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

    let uris: Option<Vec<String>> = source.and_then(|s| serde_json::from_str(&s).ok());
    let options: Map<String, Value> = serde_json::from_str(&options_s).unwrap_or_default();
    Ok(Job {
        id,
        kind: Kind::parse(&kind_s).unwrap_or(Kind::Uri),
        uris,
        name,
        dir,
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
         completed_length, error_code, error_message, created_at, started_at, finished_at, updated_at) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23)",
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
         error_message=?19, created_at=?20, started_at=?21, finished_at=?22, updated_at=?23 \
         WHERE id=?1",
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
    let sql = format!("SELECT {JOB_COLS} FROM jobs");
    match status {
        None | Some("") | Some("all") => {
            let mut stmt = conn.prepare(&format!("{sql} ORDER BY position ASC, created_at ASC"))?;
            let rows = stmt.query_map([], row_to_job)?;
            rows.collect()
        }
        Some("active") => {
            let mut stmt = conn.prepare(&format!(
                "{sql} WHERE status IN ('scheduled','queued','downloading','paused') ORDER BY position ASC, created_at ASC"
            ))?;
            let rows = stmt.query_map([], row_to_job)?;
            rows.collect()
        }
        Some("history") => {
            let mut stmt = conn.prepare(&format!(
                "{sql} WHERE status IN ('completed','failed','canceled') ORDER BY COALESCE(finished_at, updated_at) DESC"
            ))?;
            let rows = stmt.query_map([], row_to_job)?;
            rows.collect()
        }
        Some(s) => {
            let valid = Status::parse(s).is_some();
            if !valid {
                return Ok(Vec::new());
            }
            let mut stmt = conn.prepare(&format!(
                "{sql} WHERE status = ?1 ORDER BY position ASC, created_at ASC"
            ))?;
            let rows = stmt.query_map(params![s], row_to_job)?;
            rows.collect()
        }
    }
}

pub fn delete_job(conn: &Connection, id: &str) -> rusqlite::Result<bool> {
    Ok(conn.execute("DELETE FROM jobs WHERE id = ?1", params![id])? > 0)
}

pub fn next_position_append(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("SELECT COALESCE(MAX(position), 0) + 1 FROM jobs", [], |r| {
        r.get(0)
    })
}

pub fn next_position_prepend(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("SELECT COALESCE(MIN(position), 0) - 1 FROM jobs", [], |r| {
        r.get(0)
    })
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

pub fn next_queued(conn: &Connection) -> rusqlite::Result<Option<Job>> {
    let sql = format!(
        "SELECT {JOB_COLS} FROM jobs WHERE status = 'queued' ORDER BY position ASC, created_at ASC LIMIT 1"
    );
    conn.query_row(&sql, [], row_to_job).optional()
}

pub fn get_settings(conn: &Connection) -> rusqlite::Result<Settings> {
    let mut s = Settings {
        max_concurrent: 3,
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
    ];
    for (k, v) in pairs {
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![k, v.to_string()],
        )?;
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
        assert_eq!(v, 1);
        let s = get_settings(&conn).unwrap();
        assert_eq!(s.max_concurrent, 3);
        assert_eq!(s.max_overall_download_limit, 0);
        assert!(!s.queue_paused);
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
        };
        put_settings(&conn, &s).unwrap();
        let back = get_settings(&conn).unwrap();
        assert_eq!(back.max_concurrent, 7);
        assert_eq!(back.max_overall_download_limit, 1234);
        assert_eq!(back.max_overall_upload_limit, 99);
        assert_eq!(back.seed_time, 10);
        assert!(back.queue_paused);
    }

    #[test]
    fn job_crud_and_status_filters() {
        let conn = mem();
        let mut j = Job::new_defaults("j1".into(), Kind::Uri, 10);
        j.uris = Some(vec!["https://example.com/a".into()]);
        j.position = next_position_append(&conn).unwrap();
        insert_job(&conn, &j).unwrap();
        assert_eq!(j.position, 1);

        let mut j2 = j.clone();
        j2.id = "j2".into();
        j2.status = Status::Completed;
        j2.position = next_position_append(&conn).unwrap();
        insert_job(&conn, &j2).unwrap();
        assert_eq!(j2.position, 2);

        assert_eq!(list_jobs(&conn, Some("active")).unwrap().len(), 1);
        assert_eq!(list_jobs(&conn, Some("history")).unwrap().len(), 1);
        assert_eq!(list_jobs(&conn, None).unwrap().len(), 2);

        let mut upd = get_job(&conn, "j1").unwrap().unwrap();
        upd.status = Status::Downloading;
        upd.aria2_gid = Some("abc".into());
        current_update(&conn, &upd);
        assert_eq!(get_job_by_gid(&conn, "abc").unwrap().unwrap().id, "j1");
        assert_eq!(active_count(&conn).unwrap(), 1);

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
            j.position = next_position_append(&conn).unwrap();
            insert_job(&conn, &j).unwrap();
        }
        assert_eq!(next_scheduled_at(&conn).unwrap(), Some(100));
        let due = due_scheduled(&conn, 250).unwrap();
        let ids: Vec<String> = due.into_iter().map(|j| j.id).collect();
        assert_eq!(ids, vec!["a", "b"]);
    }
}
