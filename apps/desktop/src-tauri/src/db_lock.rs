//! The database lock, timed.
//!
//! Typing, clicks, switching and opening lagged in the app
//! (2026-10-20). Most of the app's commands run on the main thread and
//! take this lock; anything holding it (a memory job, a capture write)
//! makes a click wait, and the window freezes for that long. This keeps
//! the same `.lock().unwrap()` surface as `std::sync::Mutex` and writes
//! to `perf.log` every wait and every hold long enough to feel, with the
//! line that waited, the line that held, and whether the main thread was
//! the one kept waiting. Measured, not guessed: the fix goes where the
//! log points.

use std::ops::{Deref, DerefMut};
use std::panic::Location;
use std::sync::{LockResult, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// A wait the main thread notices: a frame is 16 ms, a click feels slow
/// past ~100 ms.
const SLOW_WAIT: Duration = Duration::from_millis(60);
/// A hold long enough to stall whoever comes next.
const SLOW_HOLD: Duration = Duration::from_millis(120);

pub struct TimedMutex<T> {
    inner: Mutex<T>,
    /// Who holds it now: where they took it.
    holder: Mutex<Option<&'static Location<'static>>>,
}

pub struct TimedGuard<'a, T> {
    guard: MutexGuard<'a, T>,
    owner: &'a TimedMutex<T>,
    at: &'static Location<'static>,
    since: Instant,
}

#[cfg(target_os = "macos")]
fn on_main_thread() -> bool {
    // SAFETY: a plain query of the calling thread, no arguments.
    unsafe { libc::pthread_main_np() != 0 }
}

/// Windows has no call that names the main thread, so the app says which
/// one it is as it starts (`lib.rs`, before any window exists).
#[cfg(not(target_os = "macos"))]
static MAIN_THREAD: std::sync::OnceLock<std::thread::ThreadId> = std::sync::OnceLock::new();

#[cfg(not(target_os = "macos"))]
pub fn mark_main_thread() {
    let _ = MAIN_THREAD.set(std::thread::current().id());
}

#[cfg(not(target_os = "macos"))]
fn on_main_thread() -> bool {
    MAIN_THREAD.get() == Some(&std::thread::current().id())
}

fn note(line: &str) {
    use std::io::Write;
    // The test suite's databases are not the reader's: their timings
    // would only bury the real ones. A timed run (ask_decide_eval.rs)
    // reads them in its own output instead.
    if cfg!(test) {
        if std::env::var("JELLY_DECIDE_EVAL").as_deref() == Ok("1") {
            println!("{line}");
        }
        return;
    }
    let dir = crate::app_paths::logs_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("perf.log")) {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(f, "{secs} {line}");
    }
}

fn place(l: &Location<'_>) -> String {
    #[cfg(not(windows))]
    let file = l.file().rsplit('/').next().unwrap_or(l.file());
    // A Windows build names its files with backslashes.
    #[cfg(windows)]
    let file = l.file().rsplit(['/', '\\']).next().unwrap_or(l.file());
    format!("{file}:{}", l.line())
}

impl<T> TimedMutex<T> {
    pub fn new(value: T) -> Self {
        TimedMutex { inner: Mutex::new(value), holder: Mutex::new(None) }
    }

    #[track_caller]
    pub fn lock(&self) -> LockResult<TimedGuard<'_, T>> {
        let at = Location::caller();
        let asked = Instant::now();
        let (guard, poisoned) = match self.inner.try_lock() {
            Ok(g) => (g, false),
            Err(std::sync::TryLockError::WouldBlock) => {
                let held_by = *self.holder.lock().unwrap_or_else(PoisonError::into_inner);
                let (g, p) = match self.inner.lock() {
                    Ok(g) => (g, false),
                    Err(e) => (e.into_inner(), true),
                };
                let waited = asked.elapsed();
                if waited >= SLOW_WAIT {
                    note(&format!(
                        "[db] {} waited {} ms at {} for the lock held by {}",
                        if on_main_thread() { "MAIN THREAD" } else { "background" },
                        waited.as_millis(),
                        place(at),
                        held_by.map(place).unwrap_or_else(|| "?".into()),
                    ));
                }
                (g, p)
            }
            Err(std::sync::TryLockError::Poisoned(e)) => (e.into_inner(), true),
        };
        *self.holder.lock().unwrap_or_else(PoisonError::into_inner) = Some(at);
        let timed = TimedGuard { guard, owner: self, at, since: Instant::now() };
        // A thread that panicked while holding the database poisoned it, and
        // every later `lock().unwrap()` in the app panicked in turn: the
        // job worker, dictation, Talk, all at once (live 2026-10-30, one
        // failed insert). SQLite rolls back the statement that was running,
        // so the connection is sound; the lock is taken as healthy again.
        if poisoned {
            self.inner.clear_poison();
            note(&format!("[db] recovered the database lock after a panic elsewhere; taken at {}", place(at)));
        }
        Ok(timed)
    }
}

impl<T> Drop for TimedGuard<'_, T> {
    fn drop(&mut self) {
        let held = self.since.elapsed();
        *self.owner.holder.lock().unwrap_or_else(PoisonError::into_inner) = None;
        if held >= SLOW_HOLD {
            note(&format!(
                "[db] {} held the lock {} ms at {}",
                if on_main_thread() { "MAIN THREAD" } else { "background" },
                held.as_millis(),
                place(self.at),
            ));
        }
    }
}

impl<T> Deref for TimedGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.guard
    }
}

impl<T> DerefMut for TimedGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.guard
    }
}

/// Reading another app's screen keeps that app busy answering, so a slow
/// or frequent read is felt as lag in THAT app (Mail took 3.6-9.4 s per
/// read, live 2026-10-20). Each read over `SLOW_READ` is logged, and once
/// a minute how many reads there were and how long they took in all.
const SLOW_READ: Duration = Duration::from_millis(150);

pub fn note_read(app: &str, nodes: usize, took: Duration) {
    struct Minute {
        since: Instant,
        by_app: Vec<(String, u32, u128)>,
    }
    static MINUTE: Mutex<Option<Minute>> = Mutex::new(None);
    if took >= SLOW_READ {
        note(&format!("[read] {app}: {nodes} nodes in {} ms", took.as_millis()));
    }
    let mut m = MINUTE.lock().unwrap_or_else(PoisonError::into_inner);
    let minute = m.get_or_insert_with(|| Minute { since: Instant::now(), by_app: Vec::new() });
    match minute.by_app.iter_mut().find(|(a, _, _)| a == app) {
        Some(row) => {
            row.1 += 1;
            row.2 += took.as_millis();
        }
        None => minute.by_app.push((app.to_string(), 1, took.as_millis())),
    }
    if minute.since.elapsed() >= Duration::from_secs(60) {
        let reads: u32 = minute.by_app.iter().map(|r| r.1).sum();
        let total: u128 = minute.by_app.iter().map(|r| r.2).sum();
        minute.by_app.sort_by(|a, b| b.2.cmp(&a.2));
        let top: Vec<String> = minute.by_app.iter().take(4).map(|(a, n, ms)| format!("{a} {n}x/{ms}ms")).collect();
        note(&format!("[read] last minute: {reads} reads, {total} ms inside other apps ({})", top.join(", ")));
        *m = None;
    }
}

/// A read stopped at its time limit: the app was too slow to answer, and
/// the end of the window (a chat's newest messages) may be missing.
pub fn note_cut(app: &str, nodes: usize, took: Duration) {
    note(&format!("[read] CUT SHORT {app}: stopped after {nodes} nodes, {} ms", took.as_millis()));
}

/// A timing line for perf.log from anywhere: Ask Jelly's steps, searches.
pub fn note_timing(line: &str) {
    note(line);
}


#[cfg(test)]
mod tests {
    #[test]
    fn a_panic_while_holding_the_lock_does_not_break_it_for_everyone_else() {
        let m = std::sync::Arc::new(super::TimedMutex::new(5));
        let m2 = m.clone();
        let _ = std::thread::spawn(move || {
            let _g = m2.lock().unwrap();
            panic!("a failed insert");
        })
        .join();
        assert_eq!(*m.lock().unwrap(), 5, "the next caller gets the lock, not a PoisonError");
    }
}
