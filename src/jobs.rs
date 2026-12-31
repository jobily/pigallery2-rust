//! Scheduled jobs, job progress and notifications (PiGallery 2 compatible).
//!
//! Mirrors the official backend:
//! - Schedules live in config under `Jobs.scheduled` (`{name, jobName, config,
//!   allowParallelRun, trigger}`), triggers: never(1) / scheduled(2, absolute
//!   time) / periodic(3, weekday+atTime) / after(4, afterScheduleName).
//! - Progress is keyed by `hashName(jobName, config)` and served from
//!   `GET admin/jobs/scheduled/progress` as `{hash: JobProgressDTO}`.
//! - Notifications are in-memory NotificationDTO entries served by
//!   `GET /notifications` (admins get everything, others a generic notice).

use crate::config::Config;
use crate::json::Value;
use std::collections::BTreeMap;
use std::path::Path;

pub const TRIGGER_NEVER: i64 = 1;
pub const TRIGGER_SCHEDULED: i64 = 2;
pub const TRIGGER_PERIODIC: i64 = 3;
pub const TRIGGER_AFTER: i64 = 4;

pub const STATE_RUNNING: i64 = 1;
pub const STATE_CANCELLING: i64 = 2;
pub const STATE_INTERRUPTED: i64 = 3;
pub const STATE_CANCELED: i64 = 4;
pub const STATE_FINISHED: i64 = 5;
pub const STATE_FAILED: i64 = 6;

pub const NOTIFY_ERROR: i64 = 1;
pub const NOTIFY_WARNING: i64 = 2;
pub const NOTIFY_INFO: i64 = 3;

/// Jobs we know how to execute. Everything in the official
/// `DefaultsJobs` list is registered; ones without a Rust equivalent
/// complete immediately as a no-op so `after` chains still progress.
pub const KNOWN_JOBS: &[&str] = &[
    "Indexing",
    "Gallery Reset",
    "Video Converting",
    "Photo Converting",
    "Temp Folder Cleaning",
    "Album Cover Filling",
    "Album Cover Reset",
    "GPX Compression",
    "Album Reset",
    "Delete Compressed GPX",
    "Top Pick Sending",
];

#[derive(Clone, Debug)]
pub struct ScheduleDef {
    pub name: String,
    pub job_name: String,
    pub config: Value,
    pub allow_parallel_run: bool,
    pub trigger_type: i64,
    pub trigger_time: i64,
    pub periodicity: i64,
    pub at_time: i64,
    pub after_schedule_name: String,
}

impl ScheduleDef {
    pub fn from_json(v: &Value) -> Option<Self> {
        let name = v.get("name").and_then(|x| x.as_str()).map(|s| s.to_string())?;
        let job_name = v.get("jobName").and_then(|x| x.as_str()).map(|s| s.to_string())
            .or_else(|| v.get("name").and_then(|x| x.as_str()).map(|s| s.to_string()))?;
        let trigger = v.get("trigger").cloned().unwrap_or_else(|| {
            let mut t = Value::obj();
            t.set("type", Value::from(TRIGGER_NEVER));
            t
        });
        let trigger_type = trigger.get("type").and_then(|x| x.as_i64()).unwrap_or(TRIGGER_NEVER);
        let mut def = ScheduleDef {
            name,
            job_name,
            config: v.get("config").cloned().unwrap_or_else(|| Value::obj()),
            allow_parallel_run: v.get("allowParallelRun").and_then(|x| x.as_bool()).unwrap_or(false),
            trigger_type,
            trigger_time: trigger.get("time").and_then(|x| x.as_i64()).unwrap_or(0),
            periodicity: trigger.get("periodicity").and_then(|x| x.as_i64()).unwrap_or(7),
            at_time: trigger.get("atTime").and_then(|x| x.as_i64()).unwrap_or(0),
            after_schedule_name: trigger.get("afterScheduleName").and_then(|x| x.as_str())
                .unwrap_or("").to_string(),
        };
        Some(def)
    }

    pub fn to_dto(&self) -> Value {
        let mut o = Value::obj();
        o.set("name", Value::Str(self.name.clone()));
        o.set("jobName", Value::Str(self.job_name.clone()));
        o.set("config", self.config.clone());
        o.set("allowParallelRun", Value::Bool(self.allow_parallel_run));
        let mut t = Value::obj();
        t.set("type", Value::from(self.trigger_type));
        if self.trigger_type == TRIGGER_SCHEDULED {
            t.set("time", Value::from(self.trigger_time));
        }
        if self.trigger_type == TRIGGER_PERIODIC {
            t.set("periodicity", Value::from(self.periodicity));
            t.set("atTime", Value::from(self.at_time));
        }
        if self.trigger_type == TRIGGER_AFTER {
            t.set("afterScheduleName", Value::Str(self.after_schedule_name.clone()));
        }
        o.set("trigger", t);
        o
    }

    /// Next epoch-ms instant at/after which this schedule is due.
    /// `None` for never/after triggers.
    pub fn next_running_date(&self, now_ms: i64) -> Option<i64> {
        match self.trigger_type {
            TRIGGER_SCHEDULED => {
                if self.trigger_time > 0 { Some(self.trigger_time) } else { None }
            }
            TRIGGER_PERIODIC => {
                let at = self.at_time.clamp(0, 23 * 60 + 59);
                let (hour, minute) = (at / 60, at % 60);
                let day_ms = 24 * 60 * 60 * 1000;
                // Local midnight of today.
                let tz_offset = local_utc_offset_ms();
                let today_midnight = (now_ms + tz_offset) / day_ms * day_ms - tz_offset;
                let slot = today_midnight + (hour * 60 + minute) * 60 * 1000;
                if self.periodicity == 7 {
                    // every day
                    Some(if now_ms < slot { slot } else { slot + day_ms })
                } else if (0..7).contains(&self.periodicity) {
                    // 0 = Sunday ... 6 = Saturday (JS getDay convention)
                    let target_dow = self.periodicity;
                    let now_dow = ((today_midnight + tz_offset) / day_ms + 4) % 7; // epoch day 0 = Thursday(4)
                    let mut diff = (target_dow - now_dow).rem_euclid(7);
                    if now_ms >= slot {
                        diff += 7;
                    }
                    Some(slot + diff * day_ms)
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}

fn local_utc_offset_ms() -> i64 {
    // Derive local timezone offset from the system via libc-free trick:
    // compare UTC timestamp with local time computed by std (no external crates).
    // std has no timezone API; use TZ difference probed once via `date`-free approach:
    // fall back to 0 (UTC) when unknown. On Linux we read /etc/localtime offset by
    // checking the file is a TZif and parsing the first transition is overkill;
    // instead use the environment variable TZ offset form when present (e.g. UTC+8),
    // otherwise parse /etc/timezone-independent current offset from the filesystem
    // timestamps is unreliable — default to 0 and treat periodic slots as local-day
    // aligned in server time (containers usually set TZ anyway).
    match std::env::var("TZ") {
        Ok(tz) => {
            // Support "UTC+8" / "UTC-5:30" style values.
            let s = tz.trim();
            if let Some(rest) = s.strip_prefix("UTC") {
                let (sign, rest) = if let Some(r) = rest.strip_prefix('+') { (1, r) }
                    else if let Some(r) = rest.strip_prefix('-') { (-1, r) } else { (0, "") };
                let mut it = rest.split(':');
                let h: i64 = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
                let m: i64 = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
                return sign * (h * 60 + m) * 60 * 1000;
            }
            0
        }
        Err(_) => 0,
    }
}

pub fn hash_name(job_name: &str, config: &Value) -> String {
    // Official: jobName + "-" + JSON(sorted "key":JSON(value) pairs).
    let mut pairs: Vec<(&String, &Value)> = match config {
        Value::Obj(m) => m.iter().map(|(k, v)| (k, v)).collect(),
        _ => Vec::new(),
    };
    pairs.sort_by(|a, b| a.0.cmp(b.0));
    let sorted = pairs.iter()
        .map(|(k, v)| format!("{}:{}", k, crate::json::stringify(v)))
        .collect::<Vec<_>>()
        .join(",");
    format!("{}-{}", job_name, crate::json::stringify(&Value::Str(sorted)))
}

pub struct JobState {
    pub schedules: Vec<ScheduleDef>,
    /// hashName -> JobProgressDTO (latest run of that job/config pair).
    pub progress: BTreeMap<String, Value>,
    pub notifications: Vec<Value>,
    /// hashName of the currently running job (if any).
    pub running: Option<String>,
    /// Set to request cancellation of the running job.
    pub cancel_requested: bool,
    /// schedule name -> next due epoch ms (periodic/scheduled triggers).
    pub next_run: BTreeMap<String, i64>,
    /// schedule names already triggered from a `scheduled` (absolute-time) trigger.
    pub fired_once: std::collections::BTreeSet<String>,
}

impl JobState {
    /// Load schedules from config, falling back to the official defaults.
    pub fn new(cfg: &Config) -> Self {
        let mut schedules: Vec<ScheduleDef> = Vec::new();
        if let Some(arr) = cfg.get("Jobs.scheduled").and_then(|v| v.as_arr()) {
            for item in arr {
                if let Some(def) = ScheduleDef::from_json(item) {
                    schedules.push(def);
                }
            }
        }
        if schedules.is_empty() {
            schedules = default_schedules();
        }
        let mut next_run = BTreeMap::new();
        let now = crate::db::now_ms();
        for s in &schedules {
            if let Some(next) = s.next_running_date(now) {
                next_run.insert(s.name.clone(), next);
            }
        }
        JobState {
            schedules,
            progress: BTreeMap::new(),
            notifications: Vec::new(),
            running: None,
            cancel_requested: false,
            next_run,
            fired_once: std::collections::BTreeSet::new(),
        }
    }

    pub fn notify(&mut self, ntype: i64, message: &str, details: Value) {
        let mut o = Value::obj();
        o.set("type", Value::from(ntype));
        o.set("message", Value::Str(message.to_string()));
        if !matches!(details, Value::Null) {
            o.set("details", details);
        }
        println!("[notify] {} {}", notify_type_name(ntype), message);
        self.notifications.push(o);
        if self.notifications.len() > 100 {
            let overflow = self.notifications.len() - 100;
            self.notifications.drain(0..overflow);
        }
    }

    fn set_progress(&mut self, hash: &str, dto: Value) {
        self.progress.insert(hash.to_string(), dto);
    }

    fn progress_dto(&self, job_name: &str, hash: &str, all: u64, processed: u64,
                    skipped: u64, state: i64, start: i64, end: i64, comment: &str) -> Value {
        let mut o = Value::obj();
        o.set("jobName", Value::Str(job_name.to_string()));
        o.set("HashName", Value::Str(hash.to_string()));
        let mut steps = Value::obj();
        steps.set("all", Value::from(all as i64));
        steps.set("processed", Value::from(processed as i64));
        steps.set("skipped", Value::from(skipped as i64));
        o.set("steps", steps);
        o.set("state", Value::from(state));
        let mut logs = Vec::new();
        if !comment.is_empty() {
            let mut l = Value::obj();
            l.set("id", Value::from(1i64));
            l.set("timestamp", Value::Str(format!("{}", crate::db::now_ms())));
            l.set("comment", Value::Str(comment.to_string()));
            logs.push(l);
        }
        o.set("logs", Value::Arr(logs));
        let mut time = Value::obj();
        time.set("start", Value::from(start));
        time.set("end", if end > 0 { Value::from(end) } else { Value::Null });
        o.set("time", time);
        o
    }
}

fn notify_type_name(t: i64) -> &'static str {
    match t { NOTIFY_ERROR => "error", NOTIFY_WARNING => "warning", _ => "info" }
}

/// Official default schedule chain (PrivateConfig.ts): Indexing is manual
/// (never trigger); the rest run after the previous job finishes.
fn default_schedules() -> Vec<ScheduleDef> {
    fn def(name: &str, trigger: Value, config: Value) -> ScheduleDef {
        let mut v = Value::obj();
        v.set("name", Value::Str(name.to_string()));
        v.set("jobName", Value::Str(name.to_string()));
        v.set("config", config);
        v.set("allowParallelRun", Value::Bool(false));
        v.set("trigger", trigger);
        ScheduleDef::from_json(&v).unwrap()
    }
    fn trigger_obj(t: i64, after: &str) -> Value {
        let mut tr = Value::obj();
        tr.set("type", Value::from(t));
        if t == TRIGGER_AFTER { tr.set("afterScheduleName", Value::Str(after.to_string())); }
        tr
    }
    let mut idx_cfg = Value::obj();
    idx_cfg.set("indexChangesOnly", Value::Bool(true));
    idx_cfg.set("folder", Value::Str(String::new()));
    vec![
        def("Indexing", trigger_obj(TRIGGER_NEVER, ""), idx_cfg),
        def("Album Cover Filling", trigger_obj(TRIGGER_AFTER, "Indexing"), Value::obj()),
        def("Photo Converting", trigger_obj(TRIGGER_AFTER, "Album Cover Filling"), Value::obj()),
        def("Video Converting", trigger_obj(TRIGGER_AFTER, "Photo Converting"), Value::obj()),
        def("GPX Compression", trigger_obj(TRIGGER_AFTER, "Video Converting"), Value::obj()),
        def("Temp Folder Cleaning", trigger_obj(TRIGGER_AFTER, "GPX Compression"), Value::obj()),
    ]
}

/// Run one job synchronously. Caller must hold the DB lock.
/// Returns the final JobProgressStates value.
pub fn run_job(
    cfg: &Config,
    db: &mut crate::db::Database,
    jobs: &mut JobState,
    job_name: &str,
    config: &Value,
    solo_run: bool,
    allow_parallel: bool,
) -> i64 {
    if jobs.running.is_some() && !allow_parallel {
        return STATE_INTERRUPTED;
    }
    let hash = hash_name(job_name, config);
    let start = crate::db::now_ms();
    jobs.cancel_requested = false;
    jobs.running = Some(hash.clone());
    jobs.set_progress(&hash, {
        let s = jobs.progress_dto(job_name, &hash, 0, 0, 0, STATE_RUNNING, start, 0, "");
        s
    });

    let result = execute_job(cfg, db, jobs, job_name, &hash, start);

    let (state, comment) = match &result {
        Ok((all, processed, skipped, note)) => {
            (STATE_FINISHED, format!("{}: {} processed, {} skipped{}", job_name, processed, skipped,
                note.as_deref().map(|n| format!(", {}", n)).unwrap_or_default()))
        }
        Err(e) if e == "cancelled" => (STATE_CANCELED, format!("{}: cancelled", job_name)),
        Err(e) => (STATE_FAILED, format!("{}: {}", job_name, e)),
    };
    let end = crate::db::now_ms();
    let (all, processed, skipped) = result.as_ref()
        .map(|(a, p, s, _)| (*a, *p, *s))
        .unwrap_or((0, 0, 0));
    let dto = jobs.progress_dto(job_name, &hash, all, processed, skipped, state, start, end, &comment);
    jobs.set_progress(&hash, dto);
    jobs.running = None;
    jobs.cancel_requested = false;

    match state {
        STATE_FINISHED => println!("[jobs] {} finished", job_name),
        STATE_CANCELED => println!("[jobs] {} canceled", job_name),
        _ => {
            println!("[jobs] {} failed", job_name);
            let detail = match &result { Err(e) => Value::Str(e.clone()), _ => Value::Null };
            jobs.notify(NOTIFY_WARNING, &format!("Job running error: {}", job_name), detail);
        }
    }

    // `after` chain: run jobs scheduled after this schedule's *name*.
    if state == STATE_FINISHED && !solo_run {
        let children: Vec<ScheduleDef> = jobs.schedules.iter()
            .filter(|s| s.trigger_type == TRIGGER_AFTER && s.after_schedule_name == job_name)
            .cloned()
            .collect();
        for child in children {
            let st = run_job(cfg, db, jobs, &child.job_name, &child.config, solo_run, child.allow_parallel_run);
            if st != STATE_FINISHED {
                break;
            }
        }
    }
    state
}

fn execute_job(
    cfg: &Config,
    db: &mut crate::db::Database,
    jobs: &mut JobState,
    job_name: &str,
    hash: &str,
    start: i64,
) -> Result<(u64, u64, u64, Option<String>), String> {
    match job_name {
        "Indexing" | "Gallery Reset" | "Album Reset" => {
            if job_name == "Gallery Reset" {
                // Reset: drop the indexed content, the reindex rebuilds it.
                db.media.clear();
                db.dirs.clear();
                db.metafiles.clear();
            }
            let cancelled = std::cell::Cell::new(false);
            let mut progress = |seen: u64, done: u64, step: &str| -> bool {
                if jobs.cancel_requested {
                    cancelled.set(true);
                    return false;
                }
                let dto = jobs.progress_dto(job_name, hash, seen, done, 0, STATE_RUNNING, start, 0, step);
                jobs.set_progress(hash, dto);
                true
            };
            let n = crate::indexer::index_progress(cfg, db, &mut progress)?;
            if cancelled.get() {
                return Err("cancelled".to_string());
            }
            Ok((n as u64, n as u64, 0, None))
        }
        "Temp Folder Cleaning" => {
            let tmp = temp_folder(cfg);
            let mut removed = 0u64;
            if tmp.is_dir() {
                for entry in std::fs::read_dir(&tmp).map_err(|e| e.to_string())?.flatten() {
                    let p = entry.path();
                    if p.is_dir() {
                        if std::fs::remove_dir_all(&p).is_ok() { removed += 1; }
                    } else if std::fs::remove_file(&p).is_ok() {
                        removed += 1;
                    }
                }
            }
            Ok((removed, removed, 0, Some(format!("cleaned {} items", removed))))
        }
        _ => {
            // No Rust equivalent yet: complete as an instant no-op so
            // schedules and after-chains behave like the official app.
            Ok((1, 1, 0, Some("no-op in the Rust rewrite".to_string())))
        }
    }
}

pub fn temp_folder(cfg: &Config) -> std::path::PathBuf {
    let p = cfg.str("Media.tempFolder", "demo/tmp");
    if Path::new(&p).is_absolute() {
        std::path::PathBuf::from(p)
    } else {
        cfg.path.parent().map(|d| d.join(&p)).unwrap_or_else(|| std::path::PathBuf::from(p))
    }
}

/// One scheduler tick: run any due periodic/scheduled jobs.
/// Caller must hold the DB lock.
pub fn scheduler_tick(cfg: &Config, db: &mut crate::db::Database, jobs: &mut JobState) {
    if jobs.running.is_some() {
        return;
    }
    let now = crate::db::now_ms();
    // Recompute next_run for periodic triggers as time passes.
    let mut due: Option<ScheduleDef> = None;
    let mut due_at: i64 = i64::MAX;
    for s in &jobs.schedules {
        match s.trigger_type {
            TRIGGER_PERIODIC => {
                let next = s.next_running_date(now);
                if let Some(next) = next {
                    jobs.next_run.insert(s.name.clone(), next);
                    if now >= next && next < due_at {
                        due_at = next;
                        due = Some(s.clone());
                    }
                }
            }
            TRIGGER_SCHEDULED => {
                if s.trigger_time > 0 && now >= s.trigger_time
                    && !jobs.fired_once.contains(&s.name)
                {
                    jobs.fired_once.insert(s.name.clone());
                    due_at = s.trigger_time;
                    due = Some(s.clone());
                }
            }
            _ => {}
        }
    }
    if let Some(s) = due {
        println!("[jobs] schedule '{}' ({}): firing", s.name, s.job_name);
        run_job(cfg, db, jobs, &s.job_name, &s.config, false, s.allow_parallel_run);
        // Re-arm: push next_run past the fired slot so we don't re-fire on
        // subsequent ticks of the same window.
        if let Some(next) = s.next_running_date(now) {
            jobs.next_run.insert(s.name.clone(), next);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_name_is_stable_and_sorted() {
        let mut c = Value::obj();
        c.set("b", Value::from(1i64));
        c.set("a", Value::Str("x".into()));
        let h1 = hash_name("Indexing", &c);
        let mut c2 = Value::obj();
        c2.set("a", Value::Str("x".into()));
        c2.set("b", Value::from(1i64));
        let h2 = hash_name("Indexing", &c2);
        assert_eq!(h1, h2);
        assert!(h1.starts_with("Indexing-"));
    }

    #[test]
    fn periodic_next_date_every_day() {
        let mut v = Value::obj();
        v.set("name", Value::Str("t".into()));
        v.set("jobName", Value::Str("Indexing".into()));
        let mut tr = Value::obj();
        tr.set("type", Value::from(TRIGGER_PERIODIC));
        tr.set("periodicity", Value::from(7i64));
        tr.set("atTime", Value::from(12i64 * 60)); // 12:00
        v.set("trigger", tr);
        let s = ScheduleDef::from_json(&v).unwrap();
        let now = 1_700_000_000_000i64; // arbitrary epoch
        let next = s.next_running_date(now).unwrap();
        assert!(next > now);
        // exactly one day apart slots
        let next2 = s.next_running_date(next + 1).unwrap();
        assert_eq!(next2 - next, 24 * 60 * 60 * 1000);
    }

    #[test]
    fn weekly_periodic_pick_next_weekday() {
        let mut v = Value::obj();
        v.set("name", Value::Str("t".into()));
        v.set("jobName", Value::Str("Indexing".into()));
        let mut tr = Value::obj();
        tr.set("type", Value::from(TRIGGER_PERIODIC));
        tr.set("periodicity", Value::from(1i64)); // Monday
        tr.set("atTime", Value::from(0i64));
        v.set("trigger", tr);
        let s = ScheduleDef::from_json(&v).unwrap();
        let next = s.next_running_date(1_700_000_000_000i64).unwrap();
        assert!(next > 1_700_000_000_000i64);
    }

    #[test]
    fn default_schedules_chain() {
        let sch = default_schedules();
        assert_eq!(sch[0].name, "Indexing");
        assert_eq!(sch[0].trigger_type, TRIGGER_NEVER);
        assert_eq!(sch[1].after_schedule_name, "Indexing");
        assert_eq!(sch[5].after_schedule_name, "GPX Compression");
    }
}
