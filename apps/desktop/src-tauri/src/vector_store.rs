//! The meaning-search index: one vector per captured event, and the
//! "questions" (HyPE entry points, summaries, a person's blurb, a note)
//! that point back at a source by kind and id.
//!
//! **Encrypted on the device, like the database.** It lives in
//! `vectors.db` beside `jellysync.db` in the account's folder
//! (`app_paths::vectors_file`), a SQLCipher database opened with the same
//! Keychain key. The public claim is "Memory is encrypted on your device"
//! (owner, 2026-12-03: "build up to the claim, do not soften it").
//!
//! Until 2026-12-03 this was a LanceDB folder, `vectors.lance`, which has
//! no encryption of its own: the raw vectors and every question's text
//! sat on disk in the clear. Vectors are not safe to leave readable
//! either: Morris et al., "Text Embeddings Reveal (Almost) As Much As
//! Text" (EMNLP 2023), recover 92% of 32-token inputs exactly from an
//! embedding. `open()` moves an old folder's rows in, checks them, and
//! then overwrites and deletes the folder (`migrate_legacy`).
//!
//! **Search is exact, as LanceDB's flat search was.** Decrypting every
//! vector for every query would cost a full read of the file each time,
//! so memory holds an 8-bit copy of each vector (a quarter of the size)
//! and scans that. Each 8-bit score comes with a proven error bound, so
//! the scan keeps every row that could be in the true top k; those few
//! are read back at full precision from the encrypted file and ranked
//! exactly. The result is the same ranking the full-precision scan gives,
//! not an approximation of it.

use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

/// The index file's name inside an account's folder.
pub(crate) const FILE_NAME: &str = "vectors.db";
/// The LanceDB folder this replaced, moved in once by `migrate_legacy`.
pub(crate) const LEGACY_DIR: &str = "vectors.lance";
const LEGACY_EVENTS: &str = "events";
const LEGACY_QUESTIONS: &str = "hype_questions";

/// Meta keys. `legacy_import` is "verified" once the old folder's rows are
/// all here and checked; only then is the folder removed.
const META_DIMENSION: &str = "dimension";
const META_LEGACY: &str = "legacy_import";
const META_LEGACY_READ_FAILURES: &str = "legacy_read_failures";
/// An old folder that cannot be read on this many launches is unreadable
/// for good: it is removed rather than left on disk in the clear forever.
/// Events are then embedded again from the database (lib.rs).
const LEGACY_READ_GIVE_UP: i64 = 3;

/// How far an 8-bit score can be from the exact one, per unit of
/// `|query|_1 * scale / (|query| * |row|)`: half a quantization step from
/// rounding, plus room for f32 summation error (1,536 terms in 8 lanes
/// stay well under 1%; 5% is kept).
const BOUND: f32 = 0.5 * 1.05;

pub struct VectorStore {
    conn: Arc<Mutex<Connection>>,
    events: Arc<RwLock<Codes>>,
    questions: Arc<RwLock<Questions>>,
    dimension: usize,
    /// An old LanceDB folder's rows have not all come in yet. Meanwhile
    /// every delete is also written down (`import_skip`), so the move,
    /// running beside the app, never brings back what was forgotten.
    legacy_pending: Arc<AtomicBool>,
    /// The app wrote while the old rows were coming in.
    wrote_meanwhile: Arc<AtomicBool>,
}

/// What `open_in` found when it moved an old LanceDB folder in.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Moved {
    pub events: usize,
    pub questions: usize,
}

// ---- 8-bit copies in memory ---------------------------------------------------------------

struct Quantized {
    scale: f32,
    norm: f32,
    code: Vec<i8>,
}

/// Symmetric 8-bit codes: each component is `scale * code`, off by at most
/// half a step (`scale / 2`).
fn quantize(v: &[f32]) -> Quantized {
    let max = v.iter().fold(0f32, |m, x| m.max(x.abs()));
    let norm = v.iter().map(|x| (*x as f64) * (*x as f64)).sum::<f64>().sqrt() as f32;
    if max == 0.0 || !max.is_finite() {
        return Quantized { scale: 0.0, norm, code: vec![0; v.len()] };
    }
    let scale = max / 127.0;
    let code = v.iter().map(|x| (x / scale).round().clamp(-127.0, 127.0) as i8).collect();
    Quantized { scale, norm, code }
}

fn dot_code(q: &[f32], c: &[i8]) -> f32 {
    let mut acc = [0f32; 8];
    let (qa, qr) = q.split_at(q.len() / 8 * 8);
    let (ca, cr) = c.split_at(qa.len());
    for (qc, cc) in qa.chunks_exact(8).zip(ca.chunks_exact(8)) {
        for l in 0..8 {
            acc[l] += qc[l] * cc[l] as f32;
        }
    }
    let mut sum: f32 = acc.iter().sum();
    for (x, y) in qr.iter().zip(cr) {
        sum += x * *y as f32;
    }
    sum
}

/// Cosine distance, `1 - cos`, the metric the LanceDB index used
/// (`DistanceType::Cosine`). In f64, so ties are real ties.
fn cosine_distance(q: &[f32], v: &[f32]) -> f32 {
    let (mut dot, mut qq, mut vv) = (0f64, 0f64, 0f64);
    for (a, b) in q.iter().zip(v) {
        let (a, b) = (*a as f64, *b as f64);
        dot += a * b;
        qq += a * a;
        vv += b * b;
    }
    if qq == 0.0 || vv == 0.0 {
        return 1.0;
    }
    (1.0 - dot / (qq.sqrt() * vv.sqrt())) as f32
}

fn vector_bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn vector_from(bytes: &[u8]) -> Vec<f32> {
    bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect()
}

fn code_bytes(c: &[i8]) -> Vec<u8> {
    c.iter().map(|x| *x as u8).collect()
}

/// Flat arrays of 8-bit codes, keyed by the row's id.
#[derive(Default)]
struct Codes {
    dim: usize,
    keys: Vec<i64>,
    /// Which kind a question row is (`Questions::kinds`); 0 for events.
    tags: Vec<u16>,
    scales: Vec<f32>,
    norms: Vec<f32>,
    codes: Vec<i8>,
    at: HashMap<i64, usize>,
}

impl Codes {
    fn new(dim: usize) -> Self {
        Codes { dim, ..Default::default() }
    }

    fn len(&self) -> usize {
        self.keys.len()
    }

    fn put(&mut self, key: i64, tag: u16, q: &Quantized) {
        let d = self.dim;
        if let Some(&i) = self.at.get(&key) {
            self.tags[i] = tag;
            self.scales[i] = q.scale;
            self.norms[i] = q.norm;
            self.codes[i * d..(i + 1) * d].copy_from_slice(&q.code);
            return;
        }
        self.at.insert(key, self.keys.len());
        self.keys.push(key);
        self.tags.push(tag);
        self.scales.push(q.scale);
        self.norms.push(q.norm);
        self.codes.extend_from_slice(&q.code);
    }

    fn remove(&mut self, key: i64) {
        let Some(i) = self.at.remove(&key) else { return };
        let last = self.keys.len() - 1;
        let d = self.dim;
        if i != last {
            let moved = self.keys[last];
            self.keys.swap(i, last);
            self.tags.swap(i, last);
            self.scales.swap(i, last);
            self.norms.swap(i, last);
            let (head, tail) = self.codes.split_at_mut(last * d);
            head[i * d..(i + 1) * d].copy_from_slice(&tail[..d]);
            self.at.insert(moved, i);
        }
        self.keys.pop();
        self.tags.pop();
        self.scales.pop();
        self.norms.pop();
        self.codes.truncate(last * d);
    }

    /// (lowest, highest) possible exact distance per row in `range`.
    fn bounds(&self, q: &[f32], qnorm: f32, ql1: f32, allowed: Option<&[u16]>, range: std::ops::Range<usize>) -> Vec<(f32, f32, usize)> {
        let d = self.dim;
        let mut out = Vec::with_capacity(range.len());
        for i in range {
            if allowed.is_some_and(|a| !a.contains(&self.tags[i])) {
                continue;
            }
            let denom = qnorm * self.norms[i];
            if denom == 0.0 {
                out.push((1.0, 1.0, i));
                continue;
            }
            let approx = 1.0 - self.scales[i] * dot_code(q, &self.codes[i * d..(i + 1) * d]) / denom;
            let err = ql1 * self.scales[i] * BOUND / denom + 1e-6;
            out.push((approx - err, approx + err, i));
        }
        out
    }

    /// Every key whose exact distance could be among the `k` smallest:
    /// at least `k` rows are certainly within the k-th smallest upper
    /// bound, so a row whose lower bound is past it cannot make the cut.
    fn candidates(&self, q: &[f32], k: usize, allowed: Option<&[u16]>) -> Vec<i64> {
        if k == 0 || q.len() != self.dim || self.keys.is_empty() {
            return Vec::new();
        }
        let qnorm = q.iter().map(|x| (*x as f64) * (*x as f64)).sum::<f64>().sqrt() as f32;
        let ql1: f32 = q.iter().map(|x| x.abs()).sum();
        let n = self.keys.len();
        // Large indexes are scanned on a few threads: a quarter of the
        // cores at most, the rest of the app keeps going.
        let threads = std::thread::available_parallelism().map(|p| p.get()).unwrap_or(1).min(4);
        let rows = if n * self.dim > 8_000_000 && threads > 1 {
            let per = n.div_ceil(threads);
            std::thread::scope(|s| {
                let parts: Vec<_> = (0..threads)
                    .map(|t| {
                        let range = (t * per).min(n)..((t + 1) * per).min(n);
                        s.spawn(move || self.bounds(q, qnorm, ql1, allowed, range))
                    })
                    .collect();
                parts.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect::<Vec<_>>()
            })
        } else {
            self.bounds(q, qnorm, ql1, allowed, 0..n)
        };
        if rows.len() <= k {
            return rows.iter().map(|r| self.keys[r.2]).collect();
        }
        let mut highs: Vec<f32> = rows.iter().map(|r| r.1).collect();
        let (_, kth, _) = highs.select_nth_unstable_by(k - 1, |a, b| a.total_cmp(b));
        let cut = *kth;
        rows.iter().filter(|r| r.0 <= cut).map(|r| self.keys[r.2]).collect()
    }
}

/// Question rows, with their kinds numbered for the scan.
struct Questions {
    codes: Codes,
    kinds: Vec<String>,
}

impl Questions {
    fn new(dim: usize) -> Self {
        Questions { codes: Codes::new(dim), kinds: Vec::new() }
    }

    fn tag(&mut self, kind: &str) -> u16 {
        match self.kinds.iter().position(|k| k == kind) {
            Some(i) => i as u16,
            None => {
                self.kinds.push(kind.to_string());
                (self.kinds.len() - 1) as u16
            }
        }
    }

    fn tags_of(&self, kinds: &[&str]) -> Vec<u16> {
        kinds.iter().filter_map(|k| self.kinds.iter().position(|x| x == k)).map(|i| i as u16).collect()
    }
}

// ---- the encrypted file ---------------------------------------------------------------------

fn hex(key: &[u8]) -> String {
    key.iter().map(|b| format!("{b:02x}")).collect()
}

/// Opens the file with the key, the way `Storage::open` opens the
/// database: this process alone holds it, and the key is proved by
/// reading the first page before anything else.
fn open_conn(path: &Path, key: &[u8]) -> rusqlite::Result<Connection> {
    #[cfg(not(windows))]
    let conn = Connection::open_with_flags_and_vfs(path, OpenFlags::default(), "unix-excl")?;
    #[cfg(windows)]
    let conn = Connection::open_with_flags(path, OpenFlags::default())?;
    conn.pragma_update(None, "key", format!("x'{}'", hex(key)))?;
    #[cfg(windows)]
    conn.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0))?;
    // Set before the first table exists; a no-op afterwards.
    conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA temp_store = MEMORY;
         PRAGMA mmap_size = 0;
         CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
         CREATE TABLE IF NOT EXISTS event_vectors (
             id INTEGER PRIMARY KEY,
             legacy INTEGER NOT NULL DEFAULT 0,
             scale REAL NOT NULL,
             norm REAL NOT NULL,
             code BLOB NOT NULL,
             vector BLOB NOT NULL
         );
         CREATE TABLE IF NOT EXISTS question_vectors (
             id INTEGER PRIMARY KEY,
             kind TEXT NOT NULL,
             ref_id TEXT NOT NULL,
             legacy_rowid INTEGER UNIQUE,
             scale REAL NOT NULL,
             norm REAL NOT NULL,
             code BLOB NOT NULL,
             vector BLOB NOT NULL,
             question TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS question_vectors_ref ON question_vectors(kind, ref_id);
         CREATE TABLE IF NOT EXISTS import_skip (what TEXT PRIMARY KEY);",
    )?;
    Ok(conn)
}

fn get_meta(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0)).optional().ok().flatten()
}

fn set_meta(conn: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    conn.execute("INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value", params![key, value])
        .map(|_| ())
}

fn load(conn: &Connection, dim: usize) -> rusqlite::Result<(Codes, Questions)> {
    let mut events = Codes::new(dim);
    let mut st = conn.prepare("SELECT id, scale, norm, code FROM event_vectors")?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        let code: Vec<u8> = r.get(3)?;
        if code.len() == dim {
            let q = Quantized { scale: r.get(1)?, norm: r.get(2)?, code: code.into_iter().map(|b| b as i8).collect() };
            events.put(r.get(0)?, 0, &q);
        }
    }
    let mut questions = Questions::new(dim);
    let mut st = conn.prepare("SELECT id, kind, scale, norm, code FROM question_vectors")?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        let code: Vec<u8> = r.get(4)?;
        if code.len() == dim {
            let kind: String = r.get(1)?;
            let tag = questions.tag(&kind);
            let q = Quantized { scale: r.get(2)?, norm: r.get(3)?, code: code.into_iter().map(|b| b as i8).collect() };
            questions.codes.put(r.get(0)?, tag, &q);
        }
    }
    Ok((events, questions))
}

/// Overwrites every file with zeros, flushes the disk once, then deletes
/// the folder. On APFS and SSDs an overwrite is not a guarantee the old
/// blocks are gone (copy-on-write, wear levelling); it is what an app can
/// do, and FileVault or BitLocker covers the rest.
///
/// One flush for the whole folder, not one per file: flushing each of a
/// big index's files took 22 hours on a 12 GB, 420,000-file staging index
/// (2026-12-05), with the disk busy the whole time.
fn remove_securely(dir: &Path) -> std::io::Result<()> {
    use std::io::Write;
    fn files(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for e in entries.flatten() {
            let p = e.path();
            match e.file_type() {
                Ok(t) if t.is_dir() => files(&p, out),
                Ok(t) if t.is_file() => out.push(p),
                _ => {}
            }
        }
    }
    let mut all = Vec::new();
    files(dir, &mut all);
    let zeros = vec![0u8; 1 << 20];
    for path in &all {
        let len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        if let Ok(mut f) = std::fs::OpenOptions::new().write(true).open(path) {
            let mut left = len;
            while left > 0 {
                let n = left.min(zeros.len() as u64) as usize;
                if f.write_all(&zeros[..n]).is_err() {
                    break;
                }
                left -= n as u64;
            }
        }
    }
    // The zeros reach the disk before the files go, so a delete does not
    // drop them unwritten. Windows has no whole-disk flush an app can call;
    // there the zeros are written on the system's own schedule.
    #[cfg(unix)]
    unsafe {
        libc::sync();
    }
    for path in &all {
        let _ = std::fs::remove_file(path);
    }
    std::fs::remove_dir_all(dir).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
}

impl VectorStore {
    /// Opens this account's index at the one width the app embeds at.
    ///
    /// Deliberately takes no dimension. It used to, and callers disagreed:
    /// `lib.rs` passed the on-device encoder's 512 while the job worker
    /// wrote 1536, so every launch rebuilt -- and emptied -- the index the
    /// worker had just paid to fill.
    pub async fn open() -> Self {
        let key = crate::keychain::get_or_create_db_key();
        Self::open_in(&crate::app_paths::db_dir(), crate::openai::EMBED_DIMENSION, &key).await
    }

    /// Tests and evals: a folder of their own, under a fixed key.
    #[cfg(test)]
    pub(crate) async fn open_at(dir: &str, dimension: usize) -> Self {
        Self::open_in(Path::new(dir), dimension, &TEST_KEY).await
    }

    /// The index in `dir`, encrypted with `key` (the database's key), with
    /// any old LanceDB folder there moved in first.
    pub(crate) async fn open_in(dir: &Path, dimension: usize, key: &[u8]) -> Self {
        let _ = std::fs::create_dir_all(dir);
        let path = dir.join(FILE_NAME);
        let store = match Self::open_file(&path, dimension, key) {
            Ok(s) => s,
            // The database opened with this same key a moment ago, so a
            // file this key does not open is damaged. Kept (it is
            // ciphertext), never opened again; events are embedded afresh
            // (lib.rs). Any other failure (another copy of the app holds
            // it) stops here, as the database's own open does.
            Err(e) if e.sqlite_error_code() != Some(rusqlite::ErrorCode::NotADatabase) => {
                panic!("failed to open the vector index: {e}")
            }
            Err(e) => {
                let aside = dir.join(format!("vectors.unreadable-{}.db", crate::jobs::now_ms()));
                println!("[vector_store] {} could not be opened ({e}); moved aside to {}", path.display(), aside.display());
                let _ = std::fs::rename(&path, &aside);
                for ext in ["-wal", "-shm"] {
                    let _ = std::fs::remove_file(dir.join(format!("{FILE_NAME}{ext}")));
                }
                Self::open_file(&path, dimension, key).expect("failed to create the vector index")
            }
        };
        let legacy = dir.join(LEGACY_DIR);
        if legacy.exists() {
            let state = get_meta(&store.db(), META_LEGACY);
            store.legacy_pending.store(!matches!(state.as_deref(), Some("verified" | "unreadable")), Ordering::SeqCst);
            if cfg!(test) {
                store.migrate_legacy(&legacy).await;
            } else {
                // Beside the app, never in front of it: 50,000 rows take
                // about 4 seconds, and startup must not wait on them.
                let bg = store.share();
                let started = std::thread::Builder::new().name("vector-import".into()).spawn(move || {
                    crate::rt::block_on(bg.migrate_legacy(&legacy));
                });
                if let Err(e) = started {
                    println!("[vector_store] the old index is moved in at the next launch: {e}");
                }
            }
        }
        store
    }

    /// The same index, for the background move.
    fn share(&self) -> Self {
        VectorStore {
            conn: self.conn.clone(),
            events: self.events.clone(),
            questions: self.questions.clone(),
            dimension: self.dimension,
            legacy_pending: self.legacy_pending.clone(),
            wrote_meanwhile: self.wrote_meanwhile.clone(),
        }
    }

    /// True while an old index's rows are still coming in: an index that
    /// looks empty now is not one to re-embed from scratch (lib.rs).
    pub fn importing(&self) -> bool {
        self.legacy_pending.load(Ordering::SeqCst)
    }

    /// While old rows are still coming in, a delete is written down too,
    /// in the same transaction, so the move skips what it names.
    fn note_write(&self, tx: &rusqlite::Transaction<'_>, deleted: &[String]) -> rusqlite::Result<()> {
        if !self.legacy_pending.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.wrote_meanwhile.store(true, Ordering::SeqCst);
        let mut st = tx.prepare_cached("INSERT OR IGNORE INTO import_skip (what) VALUES (?1)")?;
        for what in deleted {
            st.execute([what])?;
        }
        Ok(())
    }

    /// Opens (or creates) one index file. Fails on a wrong key.
    pub(crate) fn open_file(path: &Path, dimension: usize, key: &[u8]) -> rusqlite::Result<Self> {
        let conn = open_conn(path, key)?;
        // An index built for another model is not usable: vectors from
        // another encoder can't be compared with these even at one width.
        // Both kinds, not just events (2026-09-14: the questions were left
        // at the old width and every write to them was rejected).
        match get_meta(&conn, META_DIMENSION).and_then(|d| d.parse::<usize>().ok()) {
            Some(d) if d == dimension => {}
            found => {
                if found.is_some() {
                    println!("[vector_store] the index is {found:?}-wide but the model is {dimension}-wide -- rebuilding");
                }
                conn.execute_batch("DELETE FROM event_vectors; DELETE FROM question_vectors;")?;
                set_meta(&conn, META_DIMENSION, &dimension.to_string())?;
            }
        }
        let (events, questions) = load(&conn, dimension)?;
        Ok(VectorStore {
            conn: Arc::new(Mutex::new(conn)),
            events: Arc::new(RwLock::new(events)),
            questions: Arc::new(RwLock::new(questions)),
            dimension,
            legacy_pending: Arc::new(AtomicBool::new(false)),
            wrote_meanwhile: Arc::new(AtomicBool::new(false)),
        })
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn reload(&self, conn: &Connection) {
        if let Ok((events, questions)) = load(conn, self.dimension) {
            *self.events.write().unwrap_or_else(|e| e.into_inner()) = events;
            *self.questions.write().unwrap_or_else(|e| e.into_inner()) = questions;
        }
    }

    fn check_width<'a>(&self, vectors: impl Iterator<Item = &'a Vec<f32>>, what: &str) -> Result<(), String> {
        for v in vectors {
            if v.len() != self.dimension {
                return Err(format!("{what} vector is {} wide but the index is {}", v.len(), self.dimension));
            }
        }
        Ok(())
    }

    /// Drops every entry of one kind ("gcal", "gdoc") -- for removing what
    /// a disconnected Google app put in memory.
    pub async fn delete_questions_of_kind(&self, kind: &str) {
        let mut conn = self.db();
        let write = |conn: &mut Connection| -> rusqlite::Result<Vec<i64>> {
            let tx = conn.transaction()?;
            self.note_write(&tx, &[format!("k:{kind}")])?;
            let ids = tx.prepare("DELETE FROM question_vectors WHERE kind = ?1 RETURNING id")?.query_map([kind], |r| r.get(0))?.collect::<rusqlite::Result<Vec<i64>>>()?;
            tx.commit()?;
            Ok(ids)
        };
        let gone = match write(&mut conn) {
            Ok(ids) => ids,
            Err(e) => return eprintln!("[vector_store] delete_questions_of_kind failed: {e}"),
        };
        let mut q = self.questions.write().unwrap_or_else(|e| e.into_inner());
        for id in gone {
            q.codes.remove(id);
        }
    }

    /// Replaces every question for one source -- regeneration is
    /// delete-then-add, so a conversation whose meaning drifted never
    /// keeps stale entry points. One transaction: never half replaced.
    ///
    /// Returns an error rather than logging one: a swallowed write error
    /// here leaves the caller reporting "N questions indexed" over nothing.
    pub async fn replace_questions(&self, kind: &str, ref_id: &str, rows: &[(String, Vec<f32>)]) -> Result<(), String> {
        self.check_width(rows.iter().map(|(_, v)| v), "question")?;
        let quantized: Vec<Quantized> = rows.iter().map(|(_, v)| quantize(v)).collect();
        let mut conn = self.db();
        let write = |conn: &mut Connection| -> rusqlite::Result<(Vec<i64>, Vec<i64>)> {
            let tx = conn.transaction()?;
            self.note_write(&tx, &[format!("q:{kind}\u{1f}{ref_id}")])?;
            let gone: Vec<i64> = {
                let mut st = tx.prepare("DELETE FROM question_vectors WHERE kind = ?1 AND ref_id = ?2 RETURNING id")?;
                let ids = st.query_map(params![kind, ref_id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
                ids
            };
            let mut added = Vec::with_capacity(rows.len());
            {
                let mut st = tx.prepare(
                    "INSERT INTO question_vectors (kind, ref_id, scale, norm, code, vector, question) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )?;
                for ((text, v), q) in rows.iter().zip(&quantized) {
                    st.execute(params![kind, ref_id, q.scale, q.norm, code_bytes(&q.code), vector_bytes(v), text])?;
                    added.push(tx.last_insert_rowid());
                }
            }
            tx.commit()?;
            Ok((gone, added))
        };
        let (gone, added) = write(&mut conn).map_err(|e| format!("replace_questions failed for {} row(s): {e}", rows.len()))?;
        let mut q = self.questions.write().unwrap_or_else(|e| e.into_inner());
        for id in gone {
            q.codes.remove(id);
        }
        if !added.is_empty() {
            let tag = q.tag(kind);
            for (id, qz) in added.into_iter().zip(&quantized) {
                q.codes.put(id, tag, qz);
            }
        }
        Ok(())
    }

    /// Nearest question entry points for a query vector: (kind, ref_id,
    /// distance), ascending by distance.
    pub async fn search_questions(&self, query_vector: &[f32], k: usize) -> Vec<(String, String, f32)> {
        self.search_questions_of(query_vector, &[], k).await
    }

    /// The same, restricted to some kinds. One index holds prose (a
    /// summary, a person's blurb) and questions (HyPE), which sit at
    /// different distances from a query; asking for them separately, each
    /// with its own k, is how a person never crowds a conversation out of
    /// one shared top-8 or the other way round. An empty `kinds` is all.
    pub async fn search_questions_of(&self, query_vector: &[f32], kinds: &[&str], k: usize) -> Vec<(String, String, f32)> {
        let candidates = {
            let q = self.questions.read().unwrap_or_else(|e| e.into_inner());
            if kinds.is_empty() {
                q.codes.candidates(query_vector, k, None)
            } else {
                let tags = q.tags_of(kinds);
                if tags.is_empty() {
                    return Vec::new();
                }
                q.codes.candidates(query_vector, k, Some(&tags))
            }
        };
        if candidates.is_empty() {
            return Vec::new();
        }
        let conn = self.db();
        let Ok(mut st) = conn.prepare_cached("SELECT kind, ref_id, vector FROM question_vectors WHERE id = ?1") else {
            return Vec::new();
        };
        let mut out: Vec<(String, String, f32, i64)> = Vec::with_capacity(candidates.len());
        for id in candidates {
            if let Ok(Some((kind, ref_id, bytes))) =
                st.query_row([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Vec<u8>>(2)?))).optional()
            {
                out.push((kind, ref_id, cosine_distance(query_vector, &vector_from(&bytes)), id));
            }
        }
        out.sort_by(|a, b| a.2.total_cmp(&b.2).then(a.3.cmp(&b.3)));
        out.truncate(k);
        out.into_iter().map(|(k, r, d, _)| (k, r, d)).collect()
    }

    /// Appends brand-new rows (tests; the app writes with `upsert_many`).
    #[cfg(test)]
    pub async fn add_new(&self, rows: &[(i64, Vec<f32>)]) {
        if let Err(e) = self.upsert_many(rows).await {
            eprintln!("[vector_store] add_new failed for {} row(s): {e}", rows.len());
        }
    }

    /// Housekeeping, on the job worker's schedule: folds the write-ahead
    /// log back into the file and hands space from deleted rows back to
    /// the disk. (Under LanceDB this compacted data files and pruned old
    /// versions; SQLite needs neither.)
    pub async fn optimize(&self) {
        let conn = self.db();
        if let Err(e) = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA incremental_vacuum;") {
            eprintln!("[vector_store] optimize failed: {e}");
        }
    }

    /// LanceDB wrote a data file per append and needed compacting once
    /// there were many (jobs.rs checks this at startup). One SQLite file
    /// never does, so this is always 0.
    pub fn fragment_count(&self) -> usize {
        0
    }

    /// Rows currently in the events index. Read at startup: an empty
    /// index beside a database that believes it is indexed is re-seeded.
    pub async fn row_count(&self) -> usize {
        self.events.read().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Writes vectors by SQLite `events.id`, replacing any the id already
    /// has (re-embedding must never leave an event matching twice). One
    /// transaction per call. Returns an error rather than logging one.
    ///
    /// This used to `eprintln!` and return `()`. On 2026-09-14 that let a
    /// seed run mark 2,546 events as embedded while every write was being
    /// rejected -- the events were flagged done, nothing was stored, and
    /// the run reported success. A write that fails must be visible to the
    /// caller that decides whether the work is finished.
    pub async fn upsert_many(&self, rows: &[(i64, Vec<f32>)]) -> Result<(), String> {
        if rows.is_empty() {
            return Ok(());
        }
        self.check_width(rows.iter().map(|(_, v)| v), "event")?;
        let quantized: Vec<Quantized> = rows.iter().map(|(_, v)| quantize(v)).collect();
        let mut conn = self.db();
        let write = |conn: &mut Connection| -> rusqlite::Result<()> {
            let tx = conn.transaction()?;
            {
                let mut st = tx.prepare(
                    "INSERT OR REPLACE INTO event_vectors (id, legacy, scale, norm, code, vector) VALUES (?1, 0, ?2, ?3, ?4, ?5)",
                )?;
                self.note_write(&tx, &[])?;
                for ((id, v), q) in rows.iter().zip(&quantized) {
                    st.execute(params![id, q.scale, q.norm, code_bytes(&q.code), vector_bytes(v)])?;
                }
            }
            tx.commit()
        };
        write(&mut conn).map_err(|e| format!("upsert_many failed for {} row(s): {e}", rows.len()))?;
        let mut idx = self.events.write().unwrap_or_else(|e| e.into_inner());
        for ((id, _), q) in rows.iter().zip(&quantized) {
            idx.put(*id, 0, q);
        }
        Ok(())
    }

    #[cfg(test)]
    pub async fn upsert(&self, id: i64, vector: &[f32]) {
        self.upsert_many(&[(id, vector.to_vec())]).await.expect("failed to upsert vector");
    }

    /// Nearest events by cosine distance: `(events.id, distance)`, closest
    /// first. Joined back to real event rows by the caller
    /// (`storage::Storage`); this index never returns content itself.
    pub async fn search(&self, query_vector: &[f32], k: usize) -> Vec<(i64, f32)> {
        let candidates = self.events.read().unwrap_or_else(|e| e.into_inner()).candidates(query_vector, k, None);
        if candidates.is_empty() {
            return Vec::new();
        }
        let conn = self.db();
        let Ok(mut st) = conn.prepare_cached("SELECT vector FROM event_vectors WHERE id = ?1") else {
            return Vec::new();
        };
        let mut out: Vec<(i64, f32)> = Vec::with_capacity(candidates.len());
        for id in candidates {
            if let Ok(Some(bytes)) = st.query_row([id], |r| r.get::<_, Vec<u8>>(0)).optional() {
                out.push((id, cosine_distance(query_vector, &vector_from(&bytes))));
            }
        }
        out.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
        out.truncate(k);
        out
    }

    /// Deletes rows by SQLite `events.id` -- this index's half of
    /// `Storage::purge_events_older_than` and of forgetting. Best-effort:
    /// a row left behind points at an id `Storage::get_events_by_ids`
    /// already drops, so a failure here doesn't stop the purge.
    pub async fn delete_ids(&self, ids: &[i64]) {
        if ids.is_empty() {
            return;
        }
        let mut conn = self.db();
        let write = |conn: &mut Connection| -> rusqlite::Result<()> {
            let tx = conn.transaction()?;
            self.note_write(&tx, &ids.iter().map(|id| format!("e:{id}")).collect::<Vec<_>>())?;
            {
                let mut st = tx.prepare("DELETE FROM event_vectors WHERE id = ?1")?;
                for id in ids {
                    st.execute([id])?;
                }
            }
            tx.commit()
        };
        if let Err(e) = write(&mut conn) {
            return eprintln!("[vector_store] delete_ids failed: {e}");
        }
        let mut idx = self.events.write().unwrap_or_else(|e| e.into_inner());
        for id in ids {
            idx.remove(*id);
        }
    }
}

// ---- moving an old LanceDB folder in --------------------------------------------------------

#[derive(Debug)]
enum LegacyError {
    /// The old folder could not be read.
    Read(String),
    /// This file could not be written; the old folder is still whole.
    Write(String),
    /// What was written did not read back the same.
    Check(String),
}

impl std::fmt::Display for LegacyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LegacyError::Read(e) => write!(f, "could not read it: {e}"),
            LegacyError::Write(e) => write!(f, "could not write here: {e}"),
            LegacyError::Check(e) => write!(f, "a check failed: {e}"),
        }
    }
}

impl From<rusqlite::Error> for LegacyError {
    fn from(e: rusqlite::Error) -> Self {
        LegacyError::Write(e.to_string())
    }
}

fn read_err(e: impl std::fmt::Display) -> LegacyError {
    LegacyError::Read(e.to_string())
}

/// One LanceDB batch as plain rows: (_rowid, id or kind/ref/question, vector).
struct LegacyRow {
    rowid: u64,
    id: i64,
    kind: String,
    ref_id: String,
    question: String,
    vector: Vec<f32>,
}

fn legacy_rows(batch: &lancedb::arrow::arrow_array::RecordBatch, dim: usize) -> Result<Vec<LegacyRow>, LegacyError> {
    use lancedb::arrow::arrow_array::{Array, FixedSizeListArray, Float32Array, Int64Array, StringArray, UInt64Array};
    let vectors = batch
        .column_by_name("vector")
        .and_then(|c| c.as_any().downcast_ref::<FixedSizeListArray>())
        .ok_or_else(|| read_err("no vector column"))?;
    let values = vectors.values().as_any().downcast_ref::<Float32Array>().ok_or_else(|| read_err("vectors are not f32"))?;
    if vectors.value_length() as usize != dim {
        return Err(read_err("vector width changed while reading"));
    }
    let rowids = batch.column_by_name("_rowid").and_then(|c| c.as_any().downcast_ref::<UInt64Array>());
    let ids = batch.column_by_name("id").and_then(|c| c.as_any().downcast_ref::<Int64Array>());
    let s = |name: &str| batch.column_by_name(name).and_then(|c| c.as_any().downcast_ref::<StringArray>().cloned());
    let (kinds, refs, questions) = (s("kind"), s("ref_id"), s("question"));
    let mut out = Vec::with_capacity(batch.num_rows());
    for i in 0..batch.num_rows() {
        if vectors.is_null(i) {
            continue;
        }
        let start = vectors.value_offset(i) as usize;
        out.push(LegacyRow {
            rowid: rowids.map(|r| r.value(i)).unwrap_or(0),
            id: ids.map(|r| r.value(i)).unwrap_or(0),
            kind: kinds.as_ref().map(|r| r.value(i).to_string()).unwrap_or_default(),
            ref_id: refs.as_ref().map(|r| r.value(i).to_string()).unwrap_or_default(),
            question: questions.as_ref().map(|r| r.value(i).to_string()).unwrap_or_default(),
            vector: values.values()[start..start + dim].to_vec(),
        });
    }
    Ok(out)
}

/// The width of a LanceDB table's vectors.
async fn legacy_width(t: &lancedb::Table) -> Option<usize> {
    t.schema().await.ok().and_then(|s| {
        s.field_with_name("vector").ok().and_then(|f| match f.data_type() {
            lancedb::arrow::arrow_schema::DataType::FixedSizeList(_, n) => Some(*n as usize),
            _ => None,
        })
    })
}

/// Two rankings agree when each place holds the same distance, and the
/// same id unless that distance is a tie.
fn same_ranking(old: &[(String, f32)], new: &[(String, f32)]) -> bool {
    if old.len() != new.len() {
        return false;
    }
    let tie = |list: &[(String, f32)], i: usize| {
        (i > 0 && (list[i].1 - list[i - 1].1).abs() <= 1e-5) || (i + 1 < list.len() && (list[i].1 - list[i + 1].1).abs() <= 1e-5)
    };
    old.iter().zip(new).enumerate().all(|(i, (a, b))| (a.1 - b.1).abs() <= 1e-5 && (a.0 == b.0 || tie(old, i)))
}

async fn legacy_nearest(t: &lancedb::Table, v: &[f32], k: usize, key: &[&str]) -> Result<Vec<(String, f32)>, LegacyError> {
    use futures::TryStreamExt;
    use lancedb::arrow::arrow_array::{Float32Array, Int64Array, RecordBatch, StringArray};
    use lancedb::query::{ExecutableQuery, QueryBase};
    let q = t.query().limit(k).nearest_to(v).map_err(read_err)?.distance_type(lancedb::DistanceType::Cosine);
    let batches: Vec<RecordBatch> = q.execute().await.map_err(read_err)?.try_collect().await.map_err(read_err)?;
    let mut out = Vec::new();
    for b in batches {
        let d = b.column_by_name("_distance").and_then(|c| c.as_any().downcast_ref::<Float32Array>()).ok_or_else(|| read_err("no distance"))?;
        for i in 0..b.num_rows() {
            let name = key
                .iter()
                .map(|col| {
                    let c = b.column_by_name(col);
                    c.and_then(|c| c.as_any().downcast_ref::<Int64Array>().map(|a| a.value(i).to_string()))
                        .or_else(|| c.and_then(|c| c.as_any().downcast_ref::<StringArray>().map(|a| a.value(i).to_string())))
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>()
                .join("/");
            out.push((name, d.value(i)));
        }
    }
    Ok(out)
}

impl VectorStore {
    /// Moves an old LanceDB folder's rows in, checks them, then removes
    /// the folder. Runs beside the app (`open_in`), so search fills in over
    /// a few seconds, once. Safe to stop at any point:
    ///
    /// - Rows are copied in batches marked as imported, so a launch cut
    ///   short carries on where it was (the copy is idempotent: an event's
    ///   id and a question's LanceDB row id are each written once).
    /// - Every batch is read back and compared before the next.
    /// - Only when every row is here, and searches over both indexes give
    ///   the same ranking, is the import marked "verified" -- and only then
    ///   is the old folder overwritten and deleted (in the background; a
    ///   quit midway just finishes at the next launch).
    /// - A failed attempt takes its imported rows out again and leaves the
    ///   old folder whole for the next launch.
    /// - What the app writes meanwhile wins: a newer vector is never
    ///   overwritten, and anything deleted meanwhile (written down in
    ///   `import_skip`, kept across a quit) is never brought back.
    async fn migrate_legacy(&self, legacy: &Path) -> Option<Moved> {
        let state = get_meta(&self.db(), META_LEGACY);
        let mut moved = None;
        if state.as_deref() != Some("verified") {
            let started = std::time::Instant::now();
            match self.import_legacy(legacy).await {
                Ok(m) => {
                    println!(
                        "[vector_store] moved {} event vector(s) and {} question(s) into the encrypted index in {:?}",
                        m.events,
                        m.questions,
                        started.elapsed()
                    );
                    moved = Some(m);
                }
                Err(e) => {
                    let conn = self.db();
                    let _ = conn.execute_batch("DELETE FROM event_vectors WHERE legacy = 1; DELETE FROM question_vectors WHERE legacy_rowid IS NOT NULL;");
                    self.reload(&conn);
                    let give_up = match &e {
                        LegacyError::Read(_) => {
                            let n = get_meta(&conn, META_LEGACY_READ_FAILURES).and_then(|n| n.parse::<i64>().ok()).unwrap_or(0) + 1;
                            let _ = set_meta(&conn, META_LEGACY_READ_FAILURES, &n.to_string());
                            n >= LEGACY_READ_GIVE_UP
                        }
                        // Our own write or check failed: the old folder is
                        // fine and is tried again, never removed for it.
                        LegacyError::Write(_) | LegacyError::Check(_) => false,
                    };
                    if !give_up {
                        println!("[vector_store] the old index was not moved this launch ({e}); it stays until it is");
                        return None;
                    }
                    println!("[vector_store] the old index could not be read on {LEGACY_READ_GIVE_UP} launches ({e}); removing it");
                    let _ = set_meta(&conn, META_LEGACY, "unreadable");
                }
            }
        }
        {
            let conn = self.db();
            let _ = conn.execute("DELETE FROM import_skip", []);
            self.legacy_pending.store(false, Ordering::SeqCst);
        }
        match remove_securely(legacy) {
            Ok(()) => println!("[vector_store] the old unencrypted index was overwritten and removed"),
            Err(e) => println!("[vector_store] the old index could not all be removed yet ({e}); tried again at the next launch"),
        }
        moved
    }

    async fn import_legacy(&self, legacy: &Path) -> Result<Moved, LegacyError> {
        use futures::TryStreamExt;
        use lancedb::query::{ExecutableQuery, QueryBase};
        let uri = legacy.to_str().ok_or_else(|| read_err("path is not UTF-8"))?;
        let db = lancedb::connect(uri).execute().await.map_err(read_err)?;
        let names = db.table_names().execute().await.map_err(read_err)?;
        let dim = self.dimension;
        let mut moved = Moved::default();
        let mut probes: Vec<(bool, Vec<f32>)> = Vec::new();
        let mut checks: Vec<(lancedb::Table, bool)> = Vec::new();

        for (name, is_events) in [(LEGACY_EVENTS, true), (LEGACY_QUESTIONS, false)] {
            if !names.iter().any(|n| n == name) {
                continue;
            }
            let table = db.open_table(name).execute().await.map_err(read_err)?;
            // A table at another width was already unusable (and would
            // have been dropped by the old code): nothing in it to keep.
            if legacy_width(&table).await != Some(dim) {
                continue;
            }
            let expected = table.count_rows(None).await.map_err(read_err)?;
            let mut stream = table.query().with_row_id().execute().await.map_err(read_err)?;
            let mut seen = 0usize;
            let mut ids: HashSet<i64> = HashSet::new();
            let mut duplicates = false;
            let mut superseded = 0usize;
            while let Some(batch) = stream.try_next().await.map_err(read_err)? {
                let rows = legacy_rows(&batch, dim)?;
                seen += rows.len();
                if probes.iter().filter(|p| p.0 == is_events).count() < 3 {
                    for r in rows.iter().step_by((rows.len() / 3).max(1)).take(3) {
                        probes.push((is_events, r.vector.clone()));
                    }
                }
                if is_events {
                    for r in &rows {
                        duplicates |= !ids.insert(r.id);
                    }
                    superseded += self.import_events(&rows)?;
                } else {
                    superseded += self.import_questions(&rows)?;
                }
            }
            if seen != expected {
                return Err(read_err(format!("{name}: read {seen} of {expected} row(s)")));
            }
            if is_events {
                moved.events = ids.len();
            } else {
                moved.questions = seen;
            }
            // Old builds appended an event twice now and then, and rows the
            // app wrote since a failed move are newer than the old folder's:
            // either way the two indexes rightly differ, so only tables
            // without them are compared by search (every row was still
            // read back above).
            if !duplicates && superseded == 0 {
                checks.push((table, is_events));
            }
        }

        // Every row is here: the same searches over both must agree --
        // unless the app wrote meanwhile, when they rightly differ (every
        // row was still read back as it was written).
        self.reload(&self.db());
        if self.wrote_meanwhile.load(Ordering::SeqCst) {
            checks.clear();
        }
        for (table, is_events) in &checks {
            for (_, v) in probes.iter().filter(|p| p.0 == *is_events) {
                let (old, new): (Vec<(String, f32)>, Vec<(String, f32)>) = if *is_events {
                    (legacy_nearest(table, v, 10, &["id"]).await?, self.search(v, 10).await.into_iter().map(|(id, d)| (id.to_string(), d)).collect())
                } else {
                    (
                        legacy_nearest(table, v, 10, &["kind", "ref_id"]).await?,
                        self.search_questions(v, 10).await.into_iter().map(|(k, r, d)| (format!("{k}/{r}"), d)).collect(),
                    )
                };
                // A write landing mid-check is the app's, not a fault.
                if !same_ranking(&old, &new) && !self.wrote_meanwhile.load(Ordering::SeqCst) {
                    return Err(LegacyError::Check(format!("search differs: {old:?} vs {new:?}")));
                }
            }
        }
        let conn = self.db();
        set_meta(&conn, META_LEGACY, "verified")?;
        Ok(moved)
    }

    /// One batch of old event vectors, never over one the app wrote since.
    /// Gives how many the app's newer rows kept out.
    fn import_events(&self, rows: &[LegacyRow]) -> Result<usize, LegacyError> {
        let mut superseded = 0;
        let mut conn = self.db();
        let tx = conn.transaction()?;
        {
            let mut put = tx.prepare(
                "INSERT INTO event_vectors (id, legacy, scale, norm, code, vector) VALUES (?1, 1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(id) DO UPDATE SET scale = excluded.scale, norm = excluded.norm, code = excluded.code, vector = excluded.vector
                 WHERE event_vectors.legacy = 1",
            )?;
            let mut back = tx.prepare("SELECT legacy, vector FROM event_vectors WHERE id = ?1")?;
            let mut skip = tx.prepare("SELECT EXISTS(SELECT 1 FROM import_skip WHERE what = ?1)")?;
            for r in rows {
                // Forgotten while the move ran: stays forgotten.
                if skip.query_row([format!("e:{}", r.id)], |x| x.get::<_, bool>(0))? {
                    superseded += 1;
                    continue;
                }
                let q = quantize(&r.vector);
                let bytes = vector_bytes(&r.vector);
                put.execute(params![r.id, q.scale, q.norm, code_bytes(&q.code), bytes])?;
                let (legacy, stored): (i64, Vec<u8>) = back.query_row([r.id], |x| Ok((x.get(0)?, x.get(1)?)))?;
                if legacy == 0 {
                    superseded += 1;
                } else if stored != bytes {
                    return Err(LegacyError::Check(format!("event {} did not read back the same", r.id)));
                }
            }
        }
        tx.commit()?;
        Ok(superseded)
    }

    /// One batch of old questions, each once by its LanceDB row id; a
    /// source the app has written questions for since keeps those.
    fn import_questions(&self, rows: &[LegacyRow]) -> Result<usize, LegacyError> {
        let mut superseded = 0;
        let mut conn = self.db();
        let tx = conn.transaction()?;
        {
            let mut newer = tx.prepare("SELECT EXISTS(SELECT 1 FROM question_vectors WHERE kind = ?1 AND ref_id = ?2 AND legacy_rowid IS NULL)")?;
            let mut put = tx.prepare(
                "INSERT OR IGNORE INTO question_vectors (kind, ref_id, legacy_rowid, scale, norm, code, vector, question)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            let mut back = tx.prepare("SELECT vector, question FROM question_vectors WHERE legacy_rowid = ?1")?;
            let mut skip = tx.prepare("SELECT EXISTS(SELECT 1 FROM import_skip WHERE what IN (?1, ?2))")?;
            for r in rows {
                let gone = skip.query_row(params![format!("k:{}", r.kind), format!("q:{}\u{1f}{}", r.kind, r.ref_id)], |x| x.get::<_, bool>(0))?;
                if gone || newer.query_row(params![r.kind, r.ref_id], |x| x.get::<_, bool>(0))? {
                    superseded += 1;
                    continue;
                }
                let q = quantize(&r.vector);
                let bytes = vector_bytes(&r.vector);
                let rowid = r.rowid as i64;
                put.execute(params![r.kind, r.ref_id, rowid, q.scale, q.norm, code_bytes(&q.code), bytes, r.question])?;
                let (stored, text): (Vec<u8>, String) = back.query_row([rowid], |x| Ok((x.get(0)?, x.get(1)?)))?;
                if stored != bytes || text != r.question {
                    return Err(LegacyError::Check(format!("question row {rowid} did not read back the same")));
                }
            }
        }
        tx.commit()?;
        Ok(superseded)
    }
}

/// The key `open_at` uses: tests and evals only, never a real account.
#[cfg(test)]
pub(crate) const TEST_KEY: [u8; 32] = [0x5a; 32];

/// Writes an index the way builds before 2026-12-03 did (LanceDB, in the
/// clear), for the migration tests and the measurements.
#[cfg(test)]
pub(crate) mod legacy_fixture {
    use lancedb::arrow::arrow_array::types::Float32Type;
    use lancedb::arrow::arrow_array::{FixedSizeListArray, Int64Array, RecordBatch, StringArray};
    use lancedb::arrow::arrow_schema::{DataType, Field, Schema};
    use std::sync::Arc;

    fn vector_field(dim: usize) -> Field {
        Field::new("vector", DataType::FixedSizeList(Arc::new(Field::new("item", DataType::Float32, true)), dim as i32), false)
    }

    fn vectors(rows: impl Iterator<Item = Vec<f32>>, dim: usize) -> FixedSizeListArray {
        FixedSizeListArray::from_iter_primitive::<Float32Type, _, _>(rows.map(|v| Some(v.into_iter().map(Some).collect::<Vec<_>>())), dim as i32)
    }

    pub struct Legacy {
        pub events: lancedb::Table,
        pub questions: lancedb::Table,
    }

    pub async fn open(dir: &std::path::Path, dim: usize) -> Legacy {
        let db = lancedb::connect(dir.to_str().unwrap()).execute().await.unwrap();
        let names = db.table_names().execute().await.unwrap();
        let ev = Arc::new(Schema::new(vec![Field::new("id", DataType::Int64, false), vector_field(dim)]));
        let qs = Arc::new(Schema::new(vec![
            Field::new("kind", DataType::Utf8, false),
            Field::new("ref_id", DataType::Utf8, false),
            Field::new("question", DataType::Utf8, false),
            vector_field(dim),
        ]));
        let events = if names.iter().any(|n| n == super::LEGACY_EVENTS) {
            db.open_table(super::LEGACY_EVENTS).execute().await.unwrap()
        } else {
            db.create_empty_table(super::LEGACY_EVENTS, ev).execute().await.unwrap()
        };
        let questions = if names.iter().any(|n| n == super::LEGACY_QUESTIONS) {
            db.open_table(super::LEGACY_QUESTIONS).execute().await.unwrap()
        } else {
            db.create_empty_table(super::LEGACY_QUESTIONS, qs).execute().await.unwrap()
        };
        Legacy { events, questions }
    }

    impl Legacy {
        pub async fn add_events(&self, rows: &[(i64, Vec<f32>)], dim: usize) {
            let schema = self.events.schema().await.unwrap();
            let batch = RecordBatch::try_new(
                schema,
                vec![Arc::new(Int64Array::from(rows.iter().map(|r| r.0).collect::<Vec<_>>())), Arc::new(vectors(rows.iter().map(|r| r.1.clone()), dim))],
            )
            .unwrap();
            self.events.add(batch).execute().await.unwrap();
        }

        pub async fn add_questions(&self, rows: &[(&str, &str, &str, Vec<f32>)], dim: usize) {
            let schema = self.questions.schema().await.unwrap();
            let batch = RecordBatch::try_new(
                schema,
                vec![
                    Arc::new(StringArray::from(rows.iter().map(|r| r.0).collect::<Vec<_>>())),
                    Arc::new(StringArray::from(rows.iter().map(|r| r.1).collect::<Vec<_>>())),
                    Arc::new(StringArray::from(rows.iter().map(|r| r.2).collect::<Vec<_>>())),
                    Arc::new(vectors(rows.iter().map(|r| r.3.clone()), dim)),
                ],
            )
            .unwrap();
            self.questions.add(batch).execute().await.unwrap();
        }

        /// LanceDB's own flat cosine search, as the old `search` ran it.
        pub async fn search(&self, v: &[f32], k: usize) -> Vec<(i64, f32)> {
            super::legacy_nearest(&self.events, v, k, &["id"]).await.unwrap().into_iter().map(|(id, d)| (id.parse().unwrap(), d)).collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::legacy_fixture;
    use super::*;
    use crate::embeddings;

    fn scratch(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("sj-vectors-{name}-{}", uuid::Uuid::new_v4()))
    }

    /// Unit vectors grouped around topics, the shape real embeddings
    /// have (most of the space empty, neighbours close together), from a
    /// fixed seed so every run is the same.
    fn fixture(n: usize, dim: usize, seed: u64) -> Vec<Vec<f32>> {
        use rand::{Rng, SeedableRng};
        let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
        let gauss = |rng: &mut rand::rngs::StdRng| {
            let (u1, u2): (f64, f64) = (rng.gen_range(1e-12..1.0), rng.gen());
            ((-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()) as f32
        };
        let topics: Vec<Vec<f32>> = (0..(n / 25).max(4)).map(|_| (0..dim).map(|_| gauss(&mut rng)).collect()).collect();
        (0..n)
            .map(|i| {
                let t = &topics[(i * 7919) % topics.len()];
                let spread = 0.6 + (i % 5) as f32 * 0.15;
                let v: Vec<f32> = t.iter().map(|x| x + spread * gauss(&mut rng)).collect();
                let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
                v.into_iter().map(|x| x / n).collect()
            })
            .collect()
    }

    fn contains(hay: &[u8], needle: &[u8]) -> bool {
        hay.windows(needle.len()).any(|w| w == needle)
    }

    /// Every byte of every file under `dir`.
    fn all_bytes(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if let Ok(b) = std::fs::read(&p) {
                    out.push((p, b));
                }
            }
        }
        out
    }

    fn dir_size(dir: &Path) -> u64 {
        all_bytes(dir).iter().map(|(_, b)| b.len() as u64).sum()
    }

    // Real integration test: real NLContextualEmbedding vectors (not
    // synthetic ones), proving open -> write -> search returns the
    // semantically closest row, not just that it type-checks.
    #[tokio::test]
    async fn add_new_batches_rows_and_search_still_ranks_them() {
        let dir = scratch("batch");
        let store = VectorStore::open_at(dir.to_str().unwrap(), embeddings::dimension()).await;
        let rows = vec![
            (10, embeddings::embed("the cat sat on the warm windowsill")),
            (11, embeddings::embed("quarterly revenue projections for the eastern region")),
            (12, embeddings::embed("it rained heavily across the coast all afternoon")),
        ];
        store.add_new(&rows).await;
        assert_eq!(store.row_count().await, 3, "one batched write stores every row");
        let results = store.search(&embeddings::embed("a kitten resting on a sunny window ledge"), 3).await;
        assert_eq!(results[0].0, 10);
        store.optimize().await;
        assert_eq!(store.row_count().await, 3);
        drop(store);
        // And after a restart, from the file.
        let store = VectorStore::open_at(dir.to_str().unwrap(), embeddings::dimension()).await;
        assert_eq!(store.row_count().await, 3);
        assert_eq!(store.search(&embeddings::embed("a kitten on a window ledge"), 1).await[0].0, 10);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One index holds prose and questions of several kinds; a search
    /// restricted to a kind never returns another, however close.
    #[tokio::test]
    async fn question_search_can_be_restricted_to_a_kind() {
        let dir = scratch("kinds");
        let store = VectorStore::open_at(dir.to_str().unwrap(), embeddings::dimension()).await;
        let cat = embeddings::embed("the cat sat on the warm windowsill");
        store.replace_questions("person", "p1", &[("the cat sat on the warm windowsill".into(), cat.clone())]).await.unwrap();
        store.replace_questions("conv", "c1", &[("the cat sat on the warm windowsill".into(), cat.clone())]).await.unwrap();
        store
            .replace_questions("summary", "s1", &[("quarterly revenue projections".into(), embeddings::embed("quarterly revenue projections"))])
            .await
            .unwrap();

        let all = store.search_questions(&cat, 5).await;
        assert_eq!(all.len(), 3);
        let people = store.search_questions_of(&cat, &["person"], 5).await;
        assert_eq!(people.len(), 1);
        assert_eq!((people[0].0.as_str(), people[0].1.as_str()), ("person", "p1"));
        let two = store.search_questions_of(&cat, &["person", "conv"], 5).await;
        assert_eq!(two.len(), 2);
        assert!(two.iter().all(|(k, _, _)| k != "summary"));
        assert!(store.search_questions_of(&cat, &["nothing-of-this-kind"], 5).await.is_empty());
        // Replacing is delete-then-add; an empty replace forgets them.
        store.replace_questions("person", "p1", &[]).await.unwrap();
        assert!(store.search_questions_of(&cat, &["person"], 5).await.is_empty());
        store.delete_questions_of_kind("conv").await;
        assert_eq!(store.search_questions(&cat, 5).await.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn search_returns_the_semantically_closest_row() {
        let dir = scratch("closest");
        let store = VectorStore::open_at(dir.to_str().unwrap(), embeddings::dimension()).await;
        store.upsert(1, &embeddings::embed("the cat sat on the warm windowsill")).await;
        store.upsert(2, &embeddings::embed("quarterly revenue projections for the eastern region")).await;
        store.upsert(3, &embeddings::embed("it rained heavily across the coast all afternoon")).await;
        let results = store.search(&embeddings::embed("a kitten resting on a sunny window ledge"), 3).await;
        assert_eq!(results.len(), 3, "expected all 3 rows back for k=3");
        assert_eq!(results[0].0, 1, "the cat/kitten row is closest, got {results:?}");
        // Deleted rows are gone from search, the rest stay.
        store.delete_ids(&[1]).await;
        let results = store.search(&embeddings::embed("a kitten resting on a sunny window ledge"), 3).await;
        assert_eq!(results.iter().map(|r| r.0).collect::<Vec<_>>().len(), 2);
        assert!(results.iter().all(|r| r.0 != 1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The claim itself: after indexing, nothing in the account's folder
    /// is readable -- not a question's words, not a vector's bytes, not
    /// even the SQLite header -- while the app has it open and after.
    #[tokio::test]
    async fn nothing_readable_is_left_on_disk() {
        let dir = scratch("disk");
        let dim = 64;
        let store = VectorStore::open_at(dir.to_str().unwrap(), dim).await;
        let snippet = "Sindhu's flight lands at 7:40 on Thursday, terminal 2";
        let vectors = fixture(500, dim, 7);
        let rows: Vec<(i64, Vec<f32>)> = vectors.iter().cloned().enumerate().map(|(i, v)| (i as i64, v)).collect();
        store.upsert_many(&rows).await.unwrap();
        store.replace_questions("note", "n1", &[(snippet.to_string(), vectors[3].clone())]).await.unwrap();
        let needles: Vec<Vec<u8>> = vec![
            snippet.as_bytes().to_vec(),
            b"terminal 2".to_vec(),
            b"SQLite format 3".to_vec(),
            vector_bytes(&vectors[3][..4]),
            vector_bytes(&vectors[499][..4]),
        ];
        for when in ["while open", "after closing"] {
            for (path, bytes) in all_bytes(&dir) {
                for n in &needles {
                    assert!(!contains(&bytes, n), "{when}: {} holds readable bytes {:?}", path.display(), String::from_utf8_lossy(n));
                }
            }
            if when == "while open" {
                store.optimize().await;
            }
        }
        drop(store);
        for (path, bytes) in all_bytes(&dir) {
            for n in &needles {
                assert!(!contains(&bytes, n), "after closing: {} holds readable bytes", path.display());
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Someone with the file but not the key gets nothing: not the rows,
    /// not the table names.
    #[tokio::test]
    async fn a_wrong_key_cannot_read_the_index() {
        let dir = scratch("key");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        let dim = 32;
        let store = VectorStore::open_file(&path, dim, &[1u8; 32]).unwrap();
        store.upsert_many(&[(1, fixture(1, dim, 1)[0].clone())]).await.unwrap();
        drop(store);
        assert!(VectorStore::open_file(&path, dim, &[2u8; 32]).is_err(), "another key must not open it");
        // A plain SQLite reader can't either.
        let plain = Connection::open(&path).unwrap();
        assert!(plain.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0)).is_err());
        drop(plain);
        // The right key still does, with the row intact.
        let store = VectorStore::open_file(&path, dim, &[1u8; 32]).unwrap();
        assert_eq!(store.row_count().await, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file that won't open with the account's key is put aside (it is
    /// ciphertext either way) and a new index starts, rather than the app
    /// failing to start.
    #[tokio::test]
    async fn an_index_the_key_cannot_open_is_put_aside() {
        let dir = scratch("aside");
        std::fs::create_dir_all(&dir).unwrap();
        let store = VectorStore::open_file(&dir.join(FILE_NAME), 16, &[9u8; 32]).unwrap();
        store.upsert_many(&[(1, fixture(1, 16, 1)[0].clone())]).await.unwrap();
        drop(store);
        let store = VectorStore::open_in(&dir, 16, &TEST_KEY).await;
        assert_eq!(store.row_count().await, 0);
        assert!(std::fs::read_dir(&dir).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with("vectors.unreadable-")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The 8-bit scan plus exact re-ranking gives LanceDB's ranking, place
    /// for place, over thousands of rows and many queries, for every k the
    /// app asks for.
    #[tokio::test]
    async fn search_ranks_exactly_as_the_old_index_did() {
        let dim = 256;
        let data = fixture(3_000, dim, 42);
        let queries = fixture(40, dim, 4242);
        let dir = scratch("rank");
        let old = legacy_fixture::open(&dir.join("old.lance"), dim).await;
        let rows: Vec<(i64, Vec<f32>)> = data.iter().cloned().enumerate().map(|(i, v)| (i as i64 + 1, v)).collect();
        for chunk in rows.chunks(1_000) {
            old.add_events(chunk, dim).await;
        }
        let new = VectorStore::open_at(dir.join("new").to_str().unwrap(), dim).await;
        new.upsert_many(&rows).await.unwrap();
        for k in [1, 5, 8, 50, 100] {
            for q in &queries {
                let a: Vec<(String, f32)> = old.search(q, k).await.into_iter().map(|(i, d)| (i.to_string(), d)).collect();
                let b: Vec<(String, f32)> = new.search(q, k).await.into_iter().map(|(i, d)| (i.to_string(), d)).collect();
                assert!(same_ranking(&a, &b), "k={k}: {a:?}\n vs {b:?}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    async fn old_index(dir: &Path, dim: usize, events: &[(i64, Vec<f32>)], questions: &[(&str, &str, &str, Vec<f32>)]) {
        let old = legacy_fixture::open(&dir.join(LEGACY_DIR), dim).await;
        for chunk in events.chunks(200) {
            old.add_events(chunk, dim).await;
        }
        if !questions.is_empty() {
            old.add_questions(questions, dim).await;
        }
    }

    /// An account folder from before this change: its LanceDB folder's
    /// rows all come across, rank as they did, and the folder -- with the
    /// words that were in it -- is gone.
    #[tokio::test]
    async fn an_old_unencrypted_index_is_moved_in_and_removed() {
        let dir = scratch("migrate");
        let dim = 64;
        let data = fixture(1_200, dim, 11);
        let events: Vec<(i64, Vec<f32>)> = data.iter().cloned().enumerate().map(|(i, v)| (i as i64 + 100, v)).collect();
        let snippet = "the deck for Rohit is due on Friday";
        let questions = vec![("conv", "c1", snippet, data[5].clone()), ("person", "p1", "who is Rohit", data[6].clone()), ("note", "n1", "pick up the keys", data[7].clone())];
        old_index(&dir, dim, &events, &questions).await;
        let before = legacy_fixture::open(&dir.join(LEGACY_DIR), dim).await;
        let probe = fixture(5, dim, 99);
        let mut ranked_before = Vec::new();
        for q in &probe {
            ranked_before.push(before.search(q, 20).await);
        }
        drop(before);
        let old_size = dir_size(&dir.join(LEGACY_DIR));

        let store = VectorStore::open_in(&dir, dim, &TEST_KEY).await;
        assert!(!dir.join(LEGACY_DIR).exists(), "the old folder is removed");
        assert_eq!(store.row_count().await, 1_200);
        for (q, was) in probe.iter().zip(&ranked_before) {
            let now = store.search(q, 20).await;
            let a: Vec<(String, f32)> = was.iter().map(|(i, d)| (i.to_string(), *d)).collect();
            let b: Vec<(String, f32)> = now.iter().map(|(i, d)| (i.to_string(), *d)).collect();
            assert!(same_ranking(&a, &b), "{a:?} vs {b:?}");
        }
        let hits = store.search_questions_of(&data[5], &["conv"], 1).await;
        assert_eq!(hits[0].1, "c1");
        assert_eq!(store.search_questions(&data[6], 3).await.len(), 3);
        assert_eq!(get_meta(&store.db(), META_LEGACY).as_deref(), Some("verified"));
        drop(store);
        for (path, bytes) in all_bytes(&dir) {
            assert!(!contains(&bytes, snippet.as_bytes()), "{} still holds the old words", path.display());
        }
        // A second launch finds nothing to move and keeps every row.
        let store = VectorStore::open_in(&dir, dim, &TEST_KEY).await;
        assert_eq!(store.row_count().await, 1_200);
        println!("old folder {old_size} bytes, new file {} bytes", dir_size(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The app quits while rows are being moved: the next launch carries
    /// on, ends with every row exactly once, and removes the old folder.
    /// Also quit after "verified" but before the folder was gone.
    #[tokio::test]
    async fn a_move_cut_short_finishes_at_the_next_launch() {
        let dir = scratch("crash");
        let dim = 48;
        let data = fixture(900, dim, 5);
        let events: Vec<(i64, Vec<f32>)> = data.iter().cloned().enumerate().map(|(i, v)| (i as i64 + 1, v)).collect();
        let questions = vec![("conv", "c1", "first question", data[1].clone()), ("conv", "c1", "second question", data[2].clone())];
        old_index(&dir, dim, &events, &questions).await;

        // As if the first launch died after one batch: some rows are in,
        // marked imported, and nothing is verified.
        {
            let store = VectorStore::open_file(&dir.join(FILE_NAME), dim, &TEST_KEY).unwrap();
            let rows: Vec<LegacyRow> = events[..300]
                .iter()
                .map(|(id, v)| LegacyRow { rowid: 0, id: *id, kind: String::new(), ref_id: String::new(), question: String::new(), vector: v.clone() })
                .collect();
            store.import_events(&rows).unwrap();
            assert_eq!(get_meta(&store.db(), META_LEGACY), None);
        }
        assert!(dir.join(LEGACY_DIR).exists());
        let store = VectorStore::open_in(&dir, dim, &TEST_KEY).await;
        assert_eq!(store.row_count().await, 900, "every row once, none twice");
        assert_eq!(store.search_questions_of(&data[1], &["conv"], 5).await.len(), 2);
        assert!(!dir.join(LEGACY_DIR).exists());
        drop(store);

        // Verified, then quit before the folder was removed: it is removed
        // at the next launch and nothing is imported twice.
        old_index(&dir, dim, &events[..10], &[]).await;
        let store = VectorStore::open_in(&dir, dim, &TEST_KEY).await;
        assert!(!dir.join(LEGACY_DIR).exists());
        assert_eq!(store.row_count().await, 900);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A failed move takes back what it imported and leaves the old
    /// folder whole; a folder that never reads is removed after three
    /// launches, not left in the clear for good.
    #[tokio::test]
    async fn an_old_index_that_cannot_be_read_is_kept_then_given_up() {
        let dir = scratch("unreadable");
        let dim = 16;
        // A table whose files are damaged: the schema reads, the data does not.
        let events: Vec<(i64, Vec<f32>)> = fixture(50, dim, 3).into_iter().enumerate().map(|(i, v)| (i as i64, v)).collect();
        old_index(&dir, dim, &events, &[]).await;
        let data_dir = dir.join(LEGACY_DIR).join("events.lance").join("data");
        for e in std::fs::read_dir(&data_dir).unwrap().flatten() {
            std::fs::write(e.path(), b"damaged").unwrap();
        }
        for launch in 1..=LEGACY_READ_GIVE_UP {
            let store = VectorStore::open_in(&dir, dim, &TEST_KEY).await;
            assert_eq!(store.row_count().await, 0, "nothing half-imported stays");
            if launch < LEGACY_READ_GIVE_UP {
                assert!(dir.join(LEGACY_DIR).exists(), "kept on launch {launch}");
            }
        }
        assert!(!dir.join(LEGACY_DIR).exists(), "removed after {LEGACY_READ_GIVE_UP} launches");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What the app forgets while the move runs beside it stays forgotten,
    /// even when the app quits before the move is done.
    #[tokio::test]
    async fn what_is_forgotten_during_the_move_is_not_brought_back() {
        let dir = scratch("forgotten");
        let dim = 16;
        let data = fixture(30, dim, 21);
        let events: Vec<(i64, Vec<f32>)> = data.iter().cloned().enumerate().map(|(i, v)| (i as i64, v)).collect();
        let questions = vec![
            ("conv", "c1", "about the launch", data[1].clone()),
            ("conv", "c2", "about the venue", data[2].clone()),
            ("gcal", "g1", "standup", data[3].clone()),
        ];
        old_index(&dir, dim, &events, &questions).await;
        {
            // The app running while the move is under way, then quitting.
            let store = VectorStore::open_file(&dir.join(FILE_NAME), dim, &TEST_KEY).unwrap();
            store.legacy_pending.store(true, Ordering::SeqCst);
            store.delete_ids(&[5]).await;
            store.replace_questions("conv", "c1", &[]).await.unwrap();
            store.delete_questions_of_kind("gcal").await;
        }
        let store = VectorStore::open_in(&dir, dim, &TEST_KEY).await;
        assert!(!store.importing());
        assert_eq!(store.row_count().await, 29);
        assert!(store.search(&data[5], 30).await.iter().all(|(id, _)| *id != 5), "event 5 stays forgotten");
        let qs = store.search_questions(&data[1], 10).await;
        assert_eq!(qs.iter().map(|(k, r, _)| format!("{k}/{r}")).collect::<Vec<_>>(), vec!["conv/c2"]);
        let skips: i64 = store.db().query_row("SELECT count(*) FROM import_skip", [], |r| r.get(0)).unwrap();
        assert_eq!(skips, 0, "the list is cleared once the move is done");
        assert!(!dir.join(LEGACY_DIR).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Writes made after a failed move are newer and win over the old
    /// folder's: an event re-embedded since, a question set rewritten.
    #[tokio::test]
    async fn the_apps_newer_rows_win_over_old_ones() {
        let dir = scratch("newer");
        let dim = 16;
        let data = fixture(20, dim, 8);
        let events: Vec<(i64, Vec<f32>)> = data.iter().cloned().enumerate().map(|(i, v)| (i as i64, v)).collect();
        old_index(&dir, dim, &events, &[("conv", "c1", "old question", data[0].clone())]).await;
        {
            let store = VectorStore::open_file(&dir.join(FILE_NAME), dim, &TEST_KEY).unwrap();
            store.upsert_many(&[(3, data[19].clone())]).await.unwrap();
            store.replace_questions("conv", "c1", &[("new question".into(), data[1].clone())]).await.unwrap();
        }
        let store = VectorStore::open_in(&dir, dim, &TEST_KEY).await;
        // Event 3 keeps the newer vector (event 19's), not its old one.
        let mut nearest: Vec<i64> = store.search(&data[19], 2).await.into_iter().filter(|(_, d)| d.abs() < 1e-5).map(|(id, _)| id).collect();
        nearest.sort();
        assert_eq!(nearest, vec![3, 19]);
        assert_eq!(store.row_count().await, 20);
        let qs = store.search_questions_of(&data[1], &["conv"], 5).await;
        assert_eq!(qs.len(), 1, "c1's newer questions replace the old ones, not join them");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Index size on disk and search latency, old LanceDB against this,
    /// on 50,000 rows at the app's width (1,536). Writes ~600 MB.
    /// `cargo test --lib measure_old_and_new_index -- --ignored --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore]
    async fn measure_old_and_new_index() {
        let dim = crate::openai::EMBED_DIMENSION;
        let n: usize = std::env::var("JELLY_VECTOR_N").ok().and_then(|s| s.parse().ok()).unwrap_or(50_000);
        let data = fixture(n, dim, 2026);
        let queries = fixture(30, dim, 1203);
        let rows: Vec<(i64, Vec<f32>)> = data.into_iter().enumerate().map(|(i, v)| (i as i64 + 1, v)).collect();
        let dir = scratch("measure");
        let old = legacy_fixture::open(&dir.join(LEGACY_DIR), dim).await;
        for chunk in rows.chunks(5_000) {
            old.add_events(chunk, dim).await;
        }
        old.events.optimize(lancedb::table::OptimizeAction::All).await.unwrap();
        let old_size = dir_size(&dir.join(LEGACY_DIR));
        let time = |label: &str, f: &mut dyn FnMut()| {
            f();
            let t = std::time::Instant::now();
            for _ in 0..3 {
                f();
            }
            println!("  {label}: {:.1} ms per query", t.elapsed().as_secs_f64() * 1000.0 / (3.0 * queries.len() as f64));
        };
        let new_dir = dir.join("fresh");
        let t = std::time::Instant::now();
        let new = VectorStore::open_in(&new_dir, dim, &TEST_KEY).await;
        for chunk in rows.chunks(32) {
            new.upsert_many(chunk).await.unwrap();
        }
        println!("  {n} rows written in batches of 32 in {:?}", t.elapsed());
        new.optimize().await;
        drop(new);
        let new_size = dir_size(&new_dir);
        let t = std::time::Instant::now();
        let new = VectorStore::open_in(&new_dir, dim, &TEST_KEY).await;
        println!("  open (loads the 8-bit copy) {:?}; in memory {:.1} MB", t.elapsed(), (n * (dim + 16)) as f64 / 1e6);
        println!("  on disk: LanceDB {:.1} MB, encrypted {:.1} MB", old_size as f64 / 1e6, new_size as f64 / 1e6);
        for k in [8, 100] {
            let mut cands = 0usize;
            let mut same = true;
            for q in &queries {
                let a: Vec<(String, f32)> = old.search(q, k).await.into_iter().map(|(i, d)| (i.to_string(), d)).collect();
                let b: Vec<(String, f32)> = new.search(q, k).await.into_iter().map(|(i, d)| (i.to_string(), d)).collect();
                same &= same_ranking(&a, &b);
                cands += new.events.read().unwrap().candidates(q, k, None).len();
            }
            println!("  k={k}: same ranking {same}, {:.0} rows re-read per query", cands as f64 / queries.len() as f64);
            time(&format!("LanceDB k={k}"), &mut || {
                for q in &queries {
                    crate::rt::block_on(old.search(q, k));
                }
            });
            time(&format!("encrypted k={k}"), &mut || {
                for q in &queries {
                    crate::rt::block_on(new.search(q, k));
                }
            });
            assert!(same);
        }
        drop(new);
        drop(old);
        let mig = scratch("measure-migrate");
        std::fs::create_dir_all(&mig).unwrap();
        std::process::Command::new("cp").arg("-R").arg(dir.join(LEGACY_DIR)).arg(&mig).status().unwrap();
        let t = std::time::Instant::now();
        let moved = VectorStore::open_in(&mig, dim, &TEST_KEY).await;
        println!("  moving {n} rows in from LanceDB took {:?}", t.elapsed());
        assert_eq!(moved.row_count().await, n);
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&mig);
    }

    #[test]
    fn an_old_index_of_many_files_is_removed_whole_and_quickly() {
        // Shaped like a big LanceDB folder: thousands of small files in
        // nested folders. Flushing each one took hours on a real index.
        let dir = std::env::temp_dir().join(format!("sj-remove-{}", uuid::Uuid::new_v4()));
        for d in 0..20 {
            let sub = dir.join("hype_questions.lance").join("_versions").join(format!("d{d}"));
            std::fs::create_dir_all(&sub).unwrap();
            for f in 0..250 {
                std::fs::write(sub.join(format!("{f}.manifest")), vec![7u8; 512]).unwrap();
            }
        }
        let started = std::time::Instant::now();
        remove_securely(&dir).unwrap();
        assert!(!dir.exists(), "every file and folder is gone");
        assert!(started.elapsed() < std::time::Duration::from_secs(20), "5,000 files took {:?}", started.elapsed());
        // A folder already gone is not an error.
        remove_securely(&dir).unwrap();
    }
}
