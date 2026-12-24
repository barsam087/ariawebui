use crate::aria2::gateway::Aria2Api;
use crate::config::Config;
use crate::db;
use crate::errors::AppError;
use crate::events::Event;
use crate::models::{EffectiveLimits, Job, LiveProgress, Overview, Queue, Status};
use crate::services::jobs::now_epoch;
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::{Notify, broadcast};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub struct AuthState {
    pub password: Option<String>,
    pub tokens: Mutex<HashSet<[u8; 32]>>,
}

pub struct AppState {
    pub db: Mutex<Connection>,
    pub aria2: Arc<dyn Aria2Api>,
    pub events: broadcast::Sender<Event>,
    pub dispatch_notify: Notify,
    pub schedule_notify: Notify,
    pub poll_notify: Notify,
    pub bandwidth_notify: Notify,
    pub live: Mutex<HashMap<String, LiveProgress>>,
    pub shutting_down: AtomicBool,
    pub shutdown: CancellationToken,
    pub aria2_restart: Notify,
    pub auth: AuthState,
    pub config: Config,
    pub dispatch_lock: tokio::sync::Mutex<()>,
    pub last_overview: Mutex<Option<Overview>>,
    pub last_queues: Mutex<Option<Vec<Queue>>>,
    pub last_limits: Mutex<Option<EffectiveLimits>>,
    pub aria2_connected: AtomicBool,
}

impl AppState {
    pub fn new(db: Connection, aria2: Arc<dyn Aria2Api>, config: Config) -> Arc<Self> {
        let (events, _) = broadcast::channel(64);
        let password = config.app_password.clone();
        Arc::new(Self {
            db: Mutex::new(db),
            aria2,
            events,
            dispatch_notify: Notify::new(),
            schedule_notify: Notify::new(),
            poll_notify: Notify::new(),
            bandwidth_notify: Notify::new(),
            live: Mutex::new(HashMap::new()),
            shutting_down: AtomicBool::new(false),
            shutdown: CancellationToken::new(),
            aria2_restart: Notify::new(),
            auth: AuthState {
                password,
                tokens: Mutex::new(HashSet::new()),
            },
            config,
            dispatch_lock: tokio::sync::Mutex::new(()),
            last_overview: Mutex::new(None),
            last_queues: Mutex::new(None),
            last_limits: Mutex::new(None),
            aria2_connected: AtomicBool::new(false),
        })
    }

    pub fn emit(&self, event: Event) {
        let _ = self.events.send(event);
    }

    pub fn notify_dispatch(&self) {
        self.dispatch_notify.notify_one();
    }

    pub fn notify_poll(&self) {
        self.poll_notify.notify_one();
    }

    pub fn notify_schedule(&self) {
        self.schedule_notify.notify_one();
    }

    pub fn notify_bandwidth(&self) {
        self.bandwidth_notify.notify_one();
    }

    pub fn request_aria2_restart(&self) {
        self.aria2_restart.notify_one();
    }

    pub fn set_aria2_connected(&self, connected: bool) {
        let prev = self.aria2_connected.swap(connected, Ordering::SeqCst);
        if prev != connected {
            self.emit_overview();
        }
    }

    /// Merge live progress into a job clone for API/SSE output.
    pub fn with_live(&self, mut job: Job) -> Job {
        job.download_speed = None;
        job.upload_speed = None;
        job.connections = None;
        job.seeder_live = None;
        if job.status == Status::Downloading
            && let Some(gid) = job.aria2_gid.as_deref()
            && let Ok(live) = self.live.lock()
            && let Some(l) = live.get(gid)
        {
            job.download_speed = Some(l.download_speed);
            job.upload_speed = Some(l.upload_speed);
            job.connections = Some(l.connections);
            job.seeder_live = Some(l.seeder);
        }
        job
    }

    pub fn emit_job(&self, job: &Job) {
        self.emit(Event::Jobs {
            jobs: vec![self.with_live(job.clone())],
            removed: vec![],
        });
    }

    pub fn emit_jobs(&self, jobs: &[Job]) {
        if jobs.is_empty() {
            return;
        }
        self.emit(Event::Jobs {
            jobs: jobs.iter().map(|j| self.with_live(j.clone())).collect(),
            removed: vec![],
        });
    }

    pub fn emit_removed(&self, id: &str) {
        self.emit(Event::Jobs {
            jobs: vec![],
            removed: vec![id.to_string()],
        });
    }

    pub fn overview(&self) -> Result<Overview, AppError> {
        let now = now_epoch();
        let (overview_speed_jobs, effective) = {
            let db = crate::errors::lock_db(&self.db)?;
            let settings = db::get_settings(&db)?;
            let rules = db::list_speed_rules(&db)?;
            let effective = crate::services::bandwidth::effective_limits(now, &rules, &settings);

            let active = db::count_by_status(&db, Status::Downloading)?;
            let queued = db::count_by_status(&db, Status::Queued)?;
            let scheduled = db::count_by_status(&db, Status::Scheduled)?;
            let completed = db::count_by_status(&db, Status::Completed)?;
            let failed = db::count_by_status(&db, Status::Failed)?;
            let canceled = db::count_by_status(&db, Status::Canceled)?;
            let jobs = db::list_jobs(&db, Some("downloading"))?;
            (
                (
                    active,
                    queued + scheduled,
                    completed + failed + canceled,
                    settings.queue_paused,
                    jobs,
                ),
                effective,
            )
        };
        let (active, waiting, stopped, queue_paused, jobs) = overview_speed_jobs;
        let mut download_speed = 0u64;
        let mut upload_speed = 0u64;
        if let Ok(live) = self.live.lock() {
            for j in &jobs {
                if let Some(gid) = j.aria2_gid.as_deref()
                    && let Some(l) = live.get(gid)
                {
                    download_speed += l.download_speed;
                    upload_speed += l.upload_speed;
                }
            }
        }
        Ok(Overview {
            download_speed,
            upload_speed,
            active,
            waiting,
            stopped,
            queue_paused,
            aria2_connected: self.aria2_connected.load(Ordering::SeqCst),
            effective_download_limit: effective.download_limit,
            effective_upload_limit: effective.upload_limit,
            effective_stop_downloads: effective.stop_downloads,
        })
    }

    pub fn emit_overview(&self) {
        if let Ok(overview) = self.overview() {
            let changed = match self.last_overview.lock() {
                Ok(mut last) => {
                    if last.as_ref() == Some(&overview) {
                        false
                    } else {
                        *last = Some(overview.clone());
                        true
                    }
                }
                Err(_) => true,
            };
            if changed {
                self.emit(Event::Stats { overview });
            }
        }
        self.emit_queues();
    }

    /// Emit the full queue list only when its computed representation changed.
    pub fn emit_queues(&self) {
        let Ok(queues) = crate::services::queues::list_queues(self) else {
            return;
        };
        let changed = match self.last_queues.lock() {
            Ok(mut last) => {
                if last.as_deref() == Some(queues.as_slice()) {
                    false
                } else {
                    *last = Some(queues.clone());
                    true
                }
            }
            Err(_) => true,
        };
        if changed {
            self.emit(Event::Queues { queues });
        }
    }
}
