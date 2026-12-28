//! Job-local elapsed times. Worker durations overlap each other and the owner's batch clock.
use std::{
    cell::RefCell,
    collections::BTreeMap,
    fs::OpenOptions,
    io::Write,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Default, Clone)]
pub(crate) struct Report(Arc<Mutex<Metrics>>);
#[derive(Default)]
struct Metrics {
    times: BTreeMap<&'static str, (Duration, u64)>,
    worker_limit: usize,
    max_batch_games: usize,
}

pub(crate) fn record_batch(limit: usize, games: usize) {
    if let Some(report) = current() {
        let mut metrics = report.0.lock().unwrap();
        metrics.worker_limit = metrics.worker_limit.max(limit);
        metrics.max_batch_games = metrics.max_batch_games.max(games);
    }
}
thread_local! { static ACTIVE: RefCell<Option<Report>> = const { RefCell::new(None) }; }

pub(crate) fn current() -> Option<Report> {
    ACTIVE.with_borrow(Clone::clone)
}
pub(crate) fn with<T>(report: Option<Report>, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<Report>);
    impl Drop for Restore {
        fn drop(&mut self) {
            ACTIVE.set(self.0.take());
        }
    }
    let _restore = Restore(ACTIVE.replace(report));
    f()
}

pub(crate) struct Timer(&'static str, Instant, Report);
impl Drop for Timer {
    fn drop(&mut self) {
        let elapsed = self.1.elapsed();
        let mut data = self.2.0.lock().unwrap();
        let (duration, count) = data.times.entry(self.0).or_default();
        *duration += elapsed;
        *count += 1;
    }
}
pub(crate) fn start(key: &'static str) -> Option<Timer> {
    current().map(|report| Timer(key, Instant::now(), report))
}

pub(crate) fn measure<T>(key: &'static str, f: impl FnOnce() -> T) -> T {
    let _timer = start(key);
    f()
}

impl Report {
    fn summary(&self, season: Option<u16>, elapsed: Duration, ok: bool) -> serde_json::Value {
        let metrics = self.0.lock().unwrap();
        let data = &metrics.times;
        let mut wall = serde_json::Map::new();
        let mut workers = serde_json::Map::new();
        let mut history = serde_json::Map::new();
        let mut stats = serde_json::Map::new();
        let mut workload = serde_json::Map::new();
        let mut workload_calls = serde_json::Map::new();
        let mut other = elapsed;
        for (&name, &(time, calls)) in data.iter() {
            let ms = serde_json::json!(time.as_secs_f64() * 1000.);
            // Nested timers are already included in their parent totals.
            if let Some(key) = name.strip_prefix("workload.") {
                workload.insert(key.into(), ms);
                workload_calls.insert(key.into(), calls.into());
            } else if let Some(key) = name.strip_prefix("history.") {
                history.insert(key.into(), ms);
            } else if let Some(key) = name.strip_prefix("stats.") {
                stats.insert(key.into(), ms);
            } else if let Some(key) = name.strip_prefix("worker_") {
                workers.insert(key.into(), ms);
            } else {
                wall.insert(name.into(), ms);
                other = other.saturating_sub(time);
            }
        }
        wall.insert(
            "other".into(),
            serde_json::json!(other.as_secs_f64() * 1000.),
        );
        let count = |key: &str| data.get(key).map_or(0, |x| x.1);
        serde_json::json!({"season":season,"ok":ok,"rounds":count("round_load"),"games":count("worker_simulation"),
            "worker_limit":metrics.worker_limit,"max_batch_games":metrics.max_batch_games,
            "batches":count("play"),"elapsed_ms":elapsed.as_secs_f64()*1000.,"wall_ms":wall,"worker_ms":workers,
            "history_ms":history,"stats_ms":stats,
            "workload_ms":workload,"workload_calls":workload_calls})
    }
}

pub(crate) fn job<T>(
    season: Option<u16>,
    f: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    if current().is_some() || std::env::var("SABERBB_PERF").as_deref() == Ok("0") {
        return f();
    }
    let report = Report::default();
    let now = Instant::now();
    let result = with(Some(report.clone()), f);
    let line = report.summary(season, now.elapsed(), result.is_ok());
    let path = "saberbb_perf.jsonl";
    if let Err(e) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .and_then(|mut file| file.write_all(format!("{line}\n").as_bytes()))
    {
        eprintln!("Cannot append {path} ({e}): {line}");
    }
    result
}

#[test]
fn worker_clocks_are_separate_and_scoped() {
    let r = Report::default();
    with(Some(r.clone()), || {
        let _batch = start("play");
        record_batch(9, 3);
        record_batch(9, 2);
        std::thread::scope(|scope| {
            for _ in 0..3 {
                let report = current();
                scope.spawn(move || {
                    with(report, || {
                        let _game = start("worker_simulation");
                    })
                });
            }
        });
    });
    assert!(current().is_none());
    let v = r.summary(Some(2030), Duration::from_secs(5), true);
    assert_eq!(v["games"], 3);
    assert_eq!(v["worker_limit"], 9);
    assert_eq!(v["max_batch_games"], 3);
    assert_eq!(v["batches"], 1);
    assert!(v["worker_ms"]["simulation"].is_number());
    assert!(
        (v["wall_ms"]["other"].as_f64().unwrap() + v["wall_ms"]["play"].as_f64().unwrap() - 5000.)
            .abs()
            < 0.0001
    );
}

#[test]
fn nested_times_do_not_reduce_other_or_duplicate_parent_totals() {
    let r = Report::default();
    for (key, ms) in [
        ("worker_history", 90),
        ("history.bullpen", 80),
        ("workload.initial", 5),
        ("stats", 50),
        ("stats.injuries", 40),
    ] {
        r.0.lock()
            .unwrap()
            .times
            .insert(key, (Duration::from_millis(ms), 1));
    }
    let v = r.summary(None, Duration::from_millis(100), true);
    assert_eq!(v["workload_ms"]["initial"], 5.);
    assert_eq!(v["workload_calls"]["initial"], 1);
    assert_eq!(v["history_ms"]["bullpen"], 80.);
    assert_eq!(v["stats_ms"]["injuries"], 40.);
    assert_eq!(v["wall_ms"]["other"], 50.);
    assert_eq!(v["wall_ms"]["stats"], 50.);
    assert_eq!(v["worker_ms"]["history"], 90.);
    assert_eq!(v["wall_ms"].as_object().unwrap().len(), 2);
    assert_eq!(v["worker_ms"].as_object().unwrap().len(), 1);
}
