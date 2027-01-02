//! Local media library: tracks saved as tagged audio files under
//! `~/Library/yamusiq/<Artist>/<Artist> — <Title>.<ext>` (deliberately out
//! of `~/Music`), with an index (`library.json`) next to them. Saving remuxes the stream with FFmpeg
//! (`-c copy`): no re-encoding, so a FLAC stream stays bit-exact.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::thread;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::model::{Stream, Track};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Saved {
    pub track: Track,
    /// File path relative to the library root.
    pub file: String,
    /// Quality label at save time, e.g. "FLAC · lossless".
    pub quality: String,
    pub codec: String,
    pub bitrate_kbps: u32,
}

/// Progress reader state: still running, ended without ffmpeg's final
/// `progress=end`, or ended cleanly.
const RUNNING: u8 = 0;
const ENDED_BAD: u8 = 1;
const ENDED_OK: u8 = 2;

struct Job {
    proc: crate::detach::Proc,
    /// One of RUNNING / ENDED_BAD / ENDED_OK, set by the progress reader.
    state: Arc<AtomicU8>,
    track: Track,
    stream: Stream,
    part: PathBuf,
    target: PathBuf,
    reservation: PathBuf,
    /// Microseconds of audio written so far (from `ffmpeg -progress`).
    done_us: Arc<AtomicU64>,
}

/// Outcome of a finished download, reported once by [`Library::poll`].
#[derive(Debug, PartialEq, Eq)]
pub enum Finished {
    Saved { id: String, title: String },
    Failed { id: String, title: String },
}

impl Finished {
    pub fn id(&self) -> &str {
        match self {
            Self::Saved { id, .. } | Self::Failed { id, .. } => id,
        }
    }
}

/// Where the on-disk cache lives and how large it may grow. Audio and covers
/// share one budget, so the whole directory stays within `--cache-size`.
#[derive(Clone, Debug)]
pub struct CacheDir {
    pub root: PathBuf,
    pub capacity: u64,
}

pub struct Library {
    root: Option<PathBuf>,
    index: HashMap<String, Saved>,
    jobs: HashMap<String, Job>,
    /// Run ffmpeg without a controlling terminal. Set in the TUI (keeps the
    /// terminal title on yamusiq; the app kills downloads itself). Left off
    /// for command-line runs so Ctrl-C reaches ffmpeg too.
    detached: bool,
    /// Total bytes to keep; `None` means unbounded (the saved library).
    capacity: Option<u64>,
    /// A track that must never be evicted (the one playing), if any.
    pinned: Option<String>,
    last_reconcile: std::time::Instant,
    // Held for the full instance lifetime, including startup cleanup.
    _lock: Option<File>,
}

impl Library {
    /// A library that saves nothing (tests, or no home directory).
    pub fn disabled() -> Self {
        Self {
            root: None,
            index: HashMap::new(),
            jobs: HashMap::new(),
            detached: false,
            capacity: None,
            pinned: None,
            last_reconcile: std::time::Instant::now(),
            _lock: None,
        }
    }

    pub fn default_root() -> Option<PathBuf> {
        std::env::var_os("YAMUSIQ_LIBRARY")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/yamusiq")))
    }

    /// Platform cache directory: `~/Library/Caches/yamusiq` on macOS,
    /// `$XDG_CACHE_HOME/yamusiq` (or `~/.cache/yamusiq`) elsewhere.
    /// `YAMUSIQ_CACHE` overrides it.
    pub fn cache_root() -> Option<PathBuf> {
        if let Some(dir) = std::env::var_os("YAMUSIQ_CACHE") {
            return Some(PathBuf::from(dir));
        }
        #[cfg(target_os = "macos")]
        {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Caches/yamusiq"))
        }
        #[cfg(not(target_os = "macos"))]
        {
            let base = std::env::var_os("XDG_CACHE_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))?;
            Some(base.join("yamusiq"))
        }
    }

    /// Moves a library saved by earlier versions in `~/Music/yamusiq` to the
    /// current location, once. Returns the old path if something was moved.
    pub fn migrate_legacy(root: &Path) -> Option<PathBuf> {
        let old = PathBuf::from(std::env::var_os("HOME")?).join("Music/yamusiq");
        if old == root || !old.join("library.json").is_file() || root.exists() {
            return None;
        }
        std::fs::create_dir_all(root.parent()?).ok()?;
        std::fs::rename(&old, root).ok()?;
        Some(old)
    }

    /// Opens (or lazily creates) the library while exclusively owning its root.
    /// An invalid or unreadable index is preserved and surfaced to the caller.
    pub fn try_open(root: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&root).with_context(|| format!("создание {}", root.display()))?;
        let lock = lock_root(&root)?;
        let index_path = root.join("library.json");
        let index: HashMap<String, Saved> = match std::fs::read_to_string(&index_path) {
            Ok(s) => serde_json::from_str(&s)
                .with_context(|| format!("повреждён индекс {}", index_path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
            Err(e) => return Err(e).with_context(|| format!("чтение {}", index_path.display())),
        };
        // Ignore missing entries as before, but never follow symlink directories.
        let index = index
            .into_iter()
            .filter(|(_, s)| safe_relative(&s.file).is_ok_and(|p| regular_file_beneath(&root, &p)))
            .collect();
        for stray in walk(&root)
            .into_iter()
            .filter(|p| p.extension().is_some_and(|x| x == "part" || x == "reserve"))
        {
            std::fs::remove_file(&stray)
                .with_context(|| format!("удаление брошенного файла {}", stray.display()))?;
        }
        Ok(Self {
            root: Some(root),
            index,
            jobs: HashMap::new(),
            detached: false,
            capacity: None,
            pinned: None,
            last_reconcile: std::time::Instant::now(),
            _lock: Some(lock),
        })
    }

    /// Compatibility helper for tests; production callers should use `try_open`.
    #[cfg(test)]
    pub fn open(root: PathBuf) -> Self {
        Self::try_open(root).expect("open test library")
    }

    pub fn try_open_cache(root: PathBuf, capacity: u64) -> Result<Self> {
        let mut cache = Self::try_open(root)?;
        cache.capacity = Some(capacity);
        cache.enforce_capacity();
        Ok(cache)
    }

    #[cfg(test)]
    pub fn open_cache(root: PathBuf, capacity: u64) -> Self {
        Self::try_open_cache(root, capacity).expect("open test cache")
    }

    /// The byte budget, or `None` for the unbounded saved library.
    pub fn capacity(&self) -> Option<u64> {
        self.capacity
    }

    /// Marks `id` as the playing track, which eviction must never drop.
    pub fn set_pinned(&mut self, id: Option<&str>) {
        self.pinned = id.map(str::to_string);
        let Some(root) = &self.root else { return };
        let path = self
            .pinned
            .as_deref()
            .and_then(|id| self.index.get(id))
            .map(|saved| root.join(&saved.file));
        let mut registry = pinned_registry().lock().unwrap();
        if let Some(path) = path {
            registry.insert(root.clone(), path);
        } else {
            registry.remove(root);
        }
    }

    /// Marks a cached track as recently used so eviction drops older files.
    pub fn touch(&self, id: &str) {
        if self.capacity.is_none() {
            return;
        }
        let Some(root) = &self.root else { return };
        let Some(saved) = self.index.get(id) else {
            return;
        };
        if let Ok(file) = std::fs::OpenOptions::new()
            .write(true)
            .open(root.join(&saved.file))
        {
            let _ = file.set_modified(std::time::SystemTime::now());
        }
    }

    pub fn set_detached(&mut self, detached: bool) {
        self.detached = detached;
    }

    pub fn enabled(&self) -> bool {
        self.root.is_some()
    }

    pub fn is_saved(&self, id: &str) -> bool {
        self.index.contains_key(id)
    }

    pub fn saved(&self, id: &str) -> Option<&Saved> {
        self.index.get(id)
    }

    /// Download progress 0..=1 while a save is running.
    pub fn progress(&self, id: &str) -> Option<f64> {
        let job = self.jobs.get(id)?;
        let total = f64::from(job.track.duration_secs.max(1)) * 1e6;
        Some((job.done_us.load(Ordering::Relaxed) as f64 / total).clamp(0.0, 0.99))
    }

    pub fn is_downloading(&self, id: &str) -> bool {
        self.jobs.contains_key(id)
    }

    /// Downloads currently running.
    pub fn active(&self) -> usize {
        self.jobs.len()
    }

    /// Identifiers of tracks with an active download.
    pub fn active_ids(&self) -> impl Iterator<Item = &str> {
        self.jobs.keys().map(String::as_str)
    }

    /// Saved tracks and their total size on disk.
    pub fn stats(&self) -> (usize, u64) {
        let Some(root) = &self.root else {
            return (0, 0);
        };
        let bytes = self
            .index
            .values()
            .filter_map(|s| root.join(&s.file).metadata().ok())
            .map(|m| m.len())
            .sum();
        (self.index.len(), bytes)
    }

    /// Total bytes under the cache root, audio and covers alike (0 when disabled).
    pub fn total_bytes(&self) -> u64 {
        let Some(root) = &self.root else { return 0 };
        walk(root)
            .into_iter()
            .filter(|p| is_cache_payload(p))
            .filter_map(|p| p.metadata().ok())
            .map(|m| m.len())
            .sum()
    }

    /// Reconciles audio entries evicted by artwork-triggered shared-cache sweeps.
    /// Throttled so a cache with many tracks is not rescanned on every UI tick.
    pub fn reconcile_missing(&mut self) -> Result<()> {
        if self.capacity.is_none()
            || self.last_reconcile.elapsed() < std::time::Duration::from_secs(1)
        {
            return Ok(());
        }
        self.last_reconcile = std::time::Instant::now();
        let Some(root) = &self.root else {
            return Ok(());
        };
        let mut next = self.index.clone();
        next.retain(|_, saved| {
            safe_relative(&saved.file).is_ok_and(|rel| regular_file_beneath(root, &rel))
        });
        if next.len() != self.index.len() {
            self.save_index_data(&next)?;
            self.index = next;
        }
        Ok(())
    }

    /// Builds a browsable copy of the library under `dest` (same
    /// `<Artist>/<Artist> — <Title>.<ext>` layout). Uses hard links when
    /// possible (no extra space), copies otherwise; files already there with
    /// the same contents are skipped. Returns (added, skipped).
    pub fn export_to(&self, dest: &Path) -> Result<(usize, usize)> {
        let Some(root) = &self.root else {
            bail!("медиатека недоступна")
        };
        let (mut added, mut skipped) = (0, 0);
        for saved in self.index.values() {
            let rel = safe_relative(&saved.file)?;
            let src = root.join(&rel);
            if !regular_file_beneath(root, &rel) {
                continue;
            }
            let dst = dest.join(&rel);
            if dst.exists() {
                if same_contents(&src, &dst)? {
                    skipped += 1;
                    continue;
                }
                bail!(
                    "файл назначения уже существует и отличается: {}",
                    dst.display()
                );
            }
            let Some(dir) = dst.parent() else { continue };
            std::fs::create_dir_all(dir).with_context(|| format!("создание {}", dir.display()))?;
            match std::fs::hard_link(&src, &dst) {
                Ok(()) => {}
                Err(_) => copy_new(&src, &dst)
                    .with_context(|| format!("копирование в {}", dst.display()))?,
            }
            added += 1;
        }
        Ok((added, skipped))
    }

    /// Deletes every saved file (and running downloads). Returns what was
    /// removed: number of tracks and bytes.
    pub fn remove_all(&mut self) -> Result<(usize, u64)> {
        for job in self.jobs.values_mut() {
            job.proc.kill();
            let _ = std::fs::remove_file(&job.part);
            let _ = std::fs::remove_file(&job.reservation);
        }
        self.jobs.clear();
        let stats = self.stats();
        let ids: Vec<String> = self.index.keys().cloned().collect();
        for id in ids {
            self.remove(&id)?;
        }
        Ok(stats)
    }

    /// Saved tracks, newest first, marked `cached`.
    pub fn tracks(&self) -> Vec<Track> {
        let mut items: Vec<&Saved> = self.index.values().collect();
        items.sort_by(|a, b| {
            (&a.track.artist, &a.track.title).cmp(&(&b.track.artist, &b.track.title))
        });
        items
            .into_iter()
            .map(|s| Track {
                cached: true,
                ..s.track.clone()
            })
            .collect()
    }

    /// Local file to play instead of streaming, if the track is saved.
    pub fn local_stream(&self, id: &str) -> Option<Stream> {
        let saved = self.index.get(id)?;
        let path = self.root.as_ref()?.join(&saved.file);
        path.is_file().then(|| Stream {
            url: path.to_string_lossy().into_owned(),
            codec: saved.codec.clone(),
            bitrate_kbps: saved.bitrate_kbps,
        })
    }

    /// Starts saving `track` from `stream` in the background.
    pub fn start(&mut self, track: &Track, stream: &Stream) -> Result<()> {
        let Some(root) = self.root.clone() else {
            bail!("медиатека недоступна")
        };
        if self.jobs.contains_key(&track.id) {
            return Ok(());
        }
        let ext = extension(&stream.codec);
        let artist = sanitize(track.artist.split(", ").next().unwrap_or(&track.artist));
        let dir = root.join(&artist);
        std::fs::create_dir_all(&dir).with_context(|| format!("создание {}", dir.display()))?;
        let (target, reservation, part) = reserve_download_paths(
            &dir.join(format!("{artist} — {}.{ext}", sanitize(&track.title))),
        )?;

        let mut cmd = Command::new("ffmpeg");
        cmd.args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-progress",
            "pipe:1",
            "-nostats",
        ]);
        if stream.url.starts_with("http") {
            cmd.args([
                "-reconnect",
                "1",
                "-reconnect_streamed",
                "1",
                "-reconnect_delay_max",
                "4",
            ]);
        }
        cmd.args(["-i", &stream.url, "-map", "0:a:0", "-c", "copy"])
            .args(["-metadata", &format!("title={}", track.title)])
            .args(["-metadata", &format!("artist={}", track.artist)])
            .args(["-metadata", &format!("album={}", track.album)])
            .args(["-f", muxer(&stream.codec)])
            .arg(&part);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let (proc, out) = match crate::detach::Proc::spawn(&mut cmd, self.detached) {
            Ok(pair) => pair,
            Err(e) => {
                let _ = std::fs::remove_file(&reservation);
                let _ = std::fs::remove_file(&part);
                return Err(e).context("запуск ffmpeg");
            }
        };

        // Completion is read from the progress stream; the owned child is
        // reaped by poll after the reader reports EOF.
        let done_us = Arc::new(AtomicU64::new(0));
        let state = Arc::new(AtomicU8::new(RUNNING));
        let (done, st) = (Arc::clone(&done_us), Arc::clone(&state));
        thread::spawn(move || {
            let mut clean = false;
            if let Some(out) = out {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    if let Some(v) = line
                        .strip_prefix("out_time_us=")
                        .and_then(|v| v.trim().parse::<u64>().ok())
                    {
                        done.store(v, Ordering::Relaxed);
                    }
                    if line.trim() == "progress=end" {
                        clean = true;
                    }
                }
            }
            st.store(if clean { ENDED_OK } else { ENDED_BAD }, Ordering::SeqCst);
        });
        self.jobs.insert(
            track.id.clone(),
            Job {
                proc,
                state,
                track: track.clone(),
                stream: stream.clone(),
                part,
                target,
                reservation,
                done_us,
            },
        );
        Ok(())
    }

    /// Collects finished downloads; call regularly from the UI loop.
    pub fn poll(&mut self) -> Vec<Finished> {
        let done: Vec<String> = self
            .jobs
            .iter_mut()
            .filter_map(|(id, job)| {
                (job.state.load(Ordering::SeqCst) != RUNNING).then(|| id.clone())
            })
            .collect();
        let mut out = Vec::new();
        for id in done {
            let Some(mut job) = self.jobs.remove(&id) else {
                continue;
            };
            job.proc.reap();
            // A clean end that covered (nearly) the whole track, and a file.
            let wanted_us = u64::from(job.track.duration_secs) * 1_000_000 * 9 / 10;
            let ok = job.state.load(Ordering::SeqCst) == ENDED_OK
                && job.done_us.load(Ordering::Relaxed) >= wanted_us
                && job.part.metadata().is_ok_and(|m| m.len() > 0);
            let published = ok && std::fs::hard_link(&job.part, &job.target).is_ok();
            let indexed = if published {
                if let Some(root) = &self.root {
                    let file = job
                        .target
                        .strip_prefix(root)
                        .unwrap_or(&job.target)
                        .to_string_lossy()
                        .into_owned();
                    let mut track = job.track.clone();
                    track.cached = true;
                    let mut next = self.index.clone();
                    next.insert(
                        id.clone(),
                        Saved {
                            track,
                            file,
                            quality: job.stream.label(),
                            codec: job.stream.codec.clone(),
                            bitrate_kbps: job.stream.bitrate_kbps,
                        },
                    );
                    if self.save_index_data(&next).is_ok() {
                        self.index = next;
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            };
            let _ = std::fs::remove_file(&job.part);
            let _ = std::fs::remove_file(&job.reservation);
            if indexed {
                self.enforce_capacity();
                out.push(Finished::Saved {
                    id: job.track.id.clone(),
                    title: job.track.title.clone(),
                });
            } else {
                if published {
                    let _ = std::fs::remove_file(&job.target);
                }
                out.push(Finished::Failed {
                    id: job.track.id.clone(),
                    title: job.track.title.clone(),
                });
            }
        }
        out
    }

    /// Deletes the saved file and forgets the track.
    pub fn remove(&mut self, id: &str) -> Result<()> {
        let Some(saved) = self.index.get(id).cloned() else {
            return Ok(());
        };
        if let Some(root) = &self.root {
            let rel = safe_relative(&saved.file)?;
            let path = root.join(rel);
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e).with_context(|| format!("удаление {}", path.display())),
            }
            let mut next = self.index.clone();
            next.remove(id);
            self.save_index_data(&next)?;
            self.index = next;
            if let Some(dir) = path.parent().filter(|d| *d != root.as_path()) {
                let _ = std::fs::remove_dir(dir);
            }
        }
        Ok(())
    }

    /// Drops least-recently-used files until the cache directory fits the byte
    /// budget. Covers share this budget, and the playing track is never evicted.
    fn enforce_capacity(&mut self) {
        let Some(capacity) = self.capacity else {
            return;
        };
        let Some(root) = self.root.clone() else {
            return;
        };
        if enforce_shared_cache_capacity(&root, capacity) {
            let before = self.index.len();
            self.index
                .retain(|_, saved| root.join(&saved.file).is_file());
            if self.index.len() != before {
                let _ = self.save_index();
            }
        }
    }

    fn save_index(&self) -> Result<()> {
        self.save_index_data(&self.index)
    }

    fn save_index_data(&self, index: &HashMap<String, Saved>) -> Result<()> {
        let Some(root) = &self.root else {
            return Ok(());
        };
        std::fs::create_dir_all(root)?;
        use std::io::Write;
        static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
        let data = serde_json::to_vec_pretty(index)?;
        let (tmp, mut file) = loop {
            let sequence = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let tmp = root.join(format!("library.{}.{}.tmp", std::process::id(), sequence));
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)
            {
                Ok(file) => break (tmp, file),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => {
                    return Err(error).with_context(|| format!("создание {}", tmp.display()));
                }
            }
        };
        let result = (|| {
            file.write_all(&data)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&tmp, root.join("library.json"))?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        result
    }
}

impl Drop for Library {
    /// Unfinished downloads are abandoned, not left half-written.
    fn drop(&mut self) {
        for job in self.jobs.values_mut() {
            job.proc.kill();
            let _ = std::fs::remove_file(&job.part);
            let _ = std::fs::remove_file(&job.reservation);
        }
        if let Some(root) = &self.root {
            pinned_registry().lock().unwrap().remove(root);
        }
        if let Some(lock) = &self._lock {
            // A concurrent fork can briefly inherit this open file description
            // before CLOEXEC closes it. Explicitly unlock after cleanup so that
            // inherited descriptors cannot keep the library locked after drop.
            let _ = unsafe { libc::flock(std::os::fd::AsRawFd::as_raw_fd(lock), libc::LOCK_UN) };
        }
    }
}

/// Human-readable size for the cache caption, e.g. `1.5 GB` or `512 MB`.
pub fn human_size(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.0} MB", b / 1e6)
    } else if b >= 1e3 {
        format!("{:.0} KB", b / 1e3)
    } else {
        format!("{bytes} B")
    }
}

// Pin changes and all cache sweeps share this mutex. Keep it held through
// deletion, not just while taking a snapshot, so pins cannot race with eviction
// and concurrent sweeps cannot independently subtract the same files.
static PINNED: std::sync::OnceLock<std::sync::Mutex<HashMap<PathBuf, PathBuf>>> =
    std::sync::OnceLock::new();
fn pinned_registry() -> &'static std::sync::Mutex<HashMap<PathBuf, PathBuf>> {
    PINNED.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

/// Applies the shared cache budget and preserves the playing audio path.
pub fn enforce_shared_cache_capacity(root: &Path, capacity: u64) -> bool {
    enforce_dir_capacity(root, capacity, &[])
}

fn is_cache_payload(path: &Path) -> bool {
    !path
        .extension()
        .is_some_and(|ext| ext == "part" || ext == "reserve")
        && !path.file_name().is_some_and(|name| {
            name == "library.json"
                || name == ".yamusiq.lock"
                || name
                    .to_str()
                    .is_some_and(|name| name.starts_with("library.") && name.ends_with(".tmp"))
        })
}

/// Trims regular payload files (audio and covers alike), oldest first. Explicit
/// `keep` paths and the registered playing path are never deleted. Index files,
/// temporary indexes, locks and partial/reserved downloads are neither counted
/// nor removed. Returns whether anything was deleted.
pub fn enforce_dir_capacity(root: &Path, capacity: u64, keep: &[PathBuf]) -> bool {
    let registry = pinned_registry().lock().unwrap();
    let pinned = registry.get(root);
    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = walk(root)
        .into_iter()
        .filter(|p| is_cache_payload(p))
        .filter_map(|p| {
            let meta = p.metadata().ok()?;
            let used = meta.modified().ok()?;
            Some((used, meta.len(), p))
        })
        .collect();
    let mut total: u64 = files.iter().map(|(_, len, _)| *len).sum();
    if total <= capacity {
        return false;
    }
    files.sort();
    let mut removed = false;
    for (_, len, path) in files {
        if total <= capacity {
            break;
        }
        if keep.contains(&path) || pinned == Some(&path) || std::fs::remove_file(&path).is_err() {
            continue;
        }
        total = total.saturating_sub(len);
        removed = true;
        if let Some(dir) = path.parent().filter(|d| *d != root) {
            let _ = std::fs::remove_dir(dir);
        }
    }
    removed
}

fn extension(codec: &str) -> &'static str {
    let c = codec.to_lowercase();
    if c.starts_with("flac") {
        "flac"
    } else if c.starts_with("mp3") {
        "mp3"
    } else {
        "m4a"
    }
}

fn muxer(codec: &str) -> &'static str {
    match extension(codec) {
        "flac" => "flac",
        "mp3" => "mp3",
        _ => "ipod", // .m4a
    }
}

/// File-name-safe text: no path separators or characters Finder dislikes.
fn sanitize(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim().trim_start_matches('.').trim();
    if trimmed.is_empty() {
        "—".into()
    } else {
        trimmed.chars().take(120).collect()
    }
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            // lstat only: symlinks (including directory symlinks) are never traversed.
            match e.file_type() {
                Ok(t) if t.is_dir() => out.extend(walk(&p)),
                Ok(t) if t.is_file() => out.push(p),
                _ => {}
            }
        }
    }
    out
}

fn safe_relative(file: &str) -> Result<PathBuf> {
    let path = Path::new(file);
    if path.as_os_str().is_empty()
        || path.is_absolute()
        || path
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        bail!("недопустимый относительный путь в индексе");
    }
    Ok(path.to_path_buf())
}

fn regular_file_beneath(root: &Path, rel: &Path) -> bool {
    let mut at = root.to_path_buf();
    let components: Vec<_> = rel.components().collect();
    for (i, c) in components.iter().enumerate() {
        at.push(c.as_os_str());
        let Ok(meta) = std::fs::symlink_metadata(&at) else {
            return false;
        };
        if meta.file_type().is_symlink() {
            return false;
        }
        if i + 1 == components.len() {
            return meta.is_file();
        }
        if !meta.is_dir() {
            return false;
        }
    }
    false
}

fn same_contents(a: &Path, b: &Path) -> Result<bool> {
    let (mut a, mut b) = (std::fs::File::open(a)?, std::fs::File::open(b)?);
    let (ma, mb) = (a.metadata()?, b.metadata()?);
    if ma.len() != mb.len() {
        return Ok(false);
    }
    let mut ba = [0u8; 16 * 1024];
    let mut bb = [0u8; 16 * 1024];
    loop {
        use std::io::Read;
        let (na, nb) = (a.read(&mut ba)?, b.read(&mut bb)?);
        if na != nb || ba[..na] != bb[..nb] {
            return Ok(false);
        }
        if na == 0 {
            return Ok(true);
        }
    }
}

fn copy_new(src: &Path, dst: &Path) -> Result<()> {
    let mut input = File::open(src)?;
    let mut output = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dst)?;
    std::io::copy(&mut input, &mut output)?;
    output.sync_all()?;
    Ok(())
}

fn lock_root(root: &Path) -> Result<File> {
    let path = root.join(".yamusiq.lock");
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)?;
    // flock is released by the kernel when this File closes or process exits.
    if unsafe {
        libc::flock(
            std::os::fd::AsRawFd::as_raw_fd(&file),
            libc::LOCK_EX | libc::LOCK_NB,
        )
    } != 0
    {
        bail!(
            "медиатека уже открыта другим экземпляром: {}",
            root.display()
        );
    }
    Ok(file)
}

fn reserve_download_paths(base: &Path) -> Result<(PathBuf, PathBuf, PathBuf)> {
    let stem = base.file_stem().unwrap_or_default().to_string_lossy();
    let ext = base.extension().unwrap_or_default().to_string_lossy();
    for n in 1u64.. {
        let target = if n == 1 {
            base.to_path_buf()
        } else {
            base.with_file_name(format!("{stem} ({n}).{ext}"))
        };
        // Existing files (including dangling symlinks) are never candidates;
        // the final hard-link publish is still the atomic no-clobber backstop.
        match std::fs::symlink_metadata(&target) {
            Ok(_) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(error).with_context(|| format!("проверка {}", target.display()));
            }
        }
        let reservation = target.with_extension(format!("{ext}.reserve"));
        let part = target.with_extension(format!("{ext}.{}.part", std::process::id()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&reservation)
        {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("резервирование {}", reservation.display()));
            }
        }
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)
        {
            Ok(_) => return Ok((target, reservation, part)),
            Err(error) => {
                let _ = std::fs::remove_file(&reservation);
                if error.kind() == std::io::ErrorKind::AlreadyExists {
                    continue;
                }
                return Err(error).with_context(|| format!("создание {}", part.display()));
            }
        }
    }
    bail!("не удалось зарезервировать путь загрузки")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn track(id: &str, title: &str) -> Track {
        Track {
            id: id.into(),
            title: title.into(),
            artist: "Тест: Артист".into(),
            album: "Альбом".into(),
            duration_secs: 1,
            liked: false,
            cached: false,
            album_id: None,
            artist_id: None,
            cover_uri: None,
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("yamusiq-lib-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn names_and_extensions_are_safe() {
        assert_eq!(sanitize("AC/DC: Live?"), "AC_DC_ Live_");
        assert_eq!(sanitize("  .hidden "), "hidden");
        assert_eq!(sanitize(""), "—");
        assert_eq!(extension("flac-mp4"), "flac");
        assert_eq!(extension("aac-mp4"), "m4a");
        assert_eq!(extension("mp3"), "mp3");
    }

    #[test]
    fn saves_a_flac_bit_exact_indexes_and_removes_it() {
        if Command::new("ffmpeg")
            .arg("-version")
            .stdout(Stdio::null())
            .status()
            .is_err()
        {
            return; // ffmpeg missing: nothing to test
        }
        let dir = temp_dir("save");
        let src = dir.join("source.flac");
        assert!(
            Command::new("ffmpeg")
                .args([
                    "-nostdin",
                    "-loglevel",
                    "error",
                    "-y",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:duration=1"
                ])
                .arg(&src)
                .status()
                .unwrap()
                .success()
        );

        let root = dir.join("lib");
        let mut lib = Library::open(root.clone());
        let t = track("42", "Песня / тест");
        let stream = Stream {
            url: src.to_string_lossy().into_owned(),
            codec: "flac-mp4".into(),
            bitrate_kbps: 0,
        };
        lib.start(&t, &stream).unwrap();
        assert!(lib.is_downloading("42"));
        let mut finished = Vec::new();
        for _ in 0..300 {
            finished.extend(lib.poll());
            if !finished.is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            finished,
            [Finished::Saved {
                id: "42".into(),
                title: "Песня / тест".into()
            }]
        );
        assert!(lib.is_saved("42") && !lib.is_downloading("42"));
        let saved = lib.saved("42").unwrap();
        assert_eq!(saved.file, "Тест_ Артист/Тест_ Артист — Песня _ тест.flac");
        assert_eq!(saved.quality, "FLAC · lossless");
        assert!(lib.local_stream("42").unwrap().url.ends_with(".flac"));
        assert!(lib.tracks()[0].cached);

        // Survives a restart via the index.
        drop(lib);
        let lib = Library::open(root.clone());
        assert!(lib.is_saved("42"));

        // The copy is bit-exact audio (FLAC → FLAC without re-encoding).
        let md5 = |p: &Path| {
            let out = Command::new("ffmpeg")
                .args(["-nostdin", "-loglevel", "error", "-i"])
                .arg(p)
                .args(["-f", "md5", "-"])
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        assert_eq!(md5(&src), md5(&root.join(&lib.saved("42").unwrap().file)));

        assert_eq!(lib.stats().0, 1);
        assert!(lib.stats().1 > 0);
        drop(lib);
        // A stray partial file is cleaned up on open.
        std::fs::write(root.join("Тест_ Артист/junk.flac.part"), b"x").unwrap();
        let mut lib = Library::open(root.clone());
        assert!(!root.join("Тест_ Артист/junk.flac.part").exists());
        // Export builds the same layout elsewhere and is idempotent.
        let music = dir.join("music");
        assert_eq!(lib.export_to(&music).unwrap(), (1, 0));
        assert!(
            music
                .join("Тест_ Артист/Тест_ Артист — Песня _ тест.flac")
                .is_file()
        );
        assert_eq!(lib.export_to(&music).unwrap(), (0, 1));
        let (n, bytes) = lib.remove_all().unwrap();
        assert!(
            music
                .join("Тест_ Артист/Тест_ Артист — Песня _ тест.flac")
                .is_file(),
            "exported copy is independent"
        );
        assert!(n == 1 && bytes > 0);
        assert!(!lib.is_saved("42"));
        assert!(
            !root.join("Тест_ Артист").exists(),
            "empty artist folder tidied"
        );
        drop(lib);
        assert!(Library::open(root).tracks().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_download_leaves_nothing_behind() {
        let dir = temp_dir("fail");
        let mut lib = Library::open(dir.join("lib"));
        let stream = Stream {
            url: dir.join("missing.flac").to_string_lossy().into_owned(),
            codec: "flac".into(),
            bitrate_kbps: 0,
        };
        if lib.start(&track("1", "x"), &stream).is_err() {
            return; // ffmpeg missing
        }
        let mut finished = Vec::new();
        for _ in 0..300 {
            finished.extend(lib.poll());
            if !finished.is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            finished,
            [Finished::Failed {
                id: "1".into(),
                title: "x".into()
            }]
        );
        assert!(!lib.is_saved("1"));
        let leftovers: Vec<_> = super::walk(&dir.join("lib"));
        assert!(
            leftovers
                .iter()
                .all(|p| !p.to_string_lossy().ends_with(".part")),
            "{leftovers:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A cache dir holding three 400-byte files, oldest first, with its index.
    fn cache_with_three(dir: &Path) -> PathBuf {
        let root = dir.join("cache");
        std::fs::create_dir_all(&root).unwrap();
        let mut index = HashMap::new();
        for (id, file) in [("a", "A/a.flac"), ("b", "B/b.flac"), ("c", "C/c.flac")] {
            let path = root.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, vec![0u8; 400]).unwrap();
            index.insert(
                id.to_string(),
                Saved {
                    track: track(id, id),
                    file: file.into(),
                    quality: "q".into(),
                    codec: "flac".into(),
                    bitrate_kbps: 0,
                },
            );
        }
        std::fs::write(
            root.join("library.json"),
            serde_json::to_string(&index).unwrap(),
        )
        .unwrap();
        root
    }

    #[test]
    fn cache_evicts_the_least_recently_used_files() {
        let dir = temp_dir("cache-evict");
        let root = cache_with_three(&dir);
        // Room for two of the three files: the oldest is dropped.
        let cache = Library::open_cache(root.clone(), 900);
        assert_eq!(cache.stats().0, 2);
        assert!(
            !root.join("A/a.flac").exists(),
            "the oldest file is evicted first"
        );
        assert!(root.join("B/b.flac").exists() && root.join("C/c.flac").exists());
        assert_eq!(cache.total_bytes(), 800);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_reconciles_audio_evicted_by_an_artwork_sweep() {
        let dir = temp_dir("cache-reconcile");
        let root = cache_with_three(&dir);
        let mut cache = Library::open_cache(root.clone(), u64::MAX);
        std::fs::remove_file(root.join("A/a.flac")).unwrap();
        cache.last_reconcile = std::time::Instant::now() - std::time::Duration::from_secs(2);
        cache.reconcile_missing().unwrap();
        assert!(!cache.is_saved("a"));
        let persisted: HashMap<String, Saved> =
            serde_json::from_slice(&std::fs::read(root.join("library.json")).unwrap()).unwrap();
        assert!(!persisted.contains_key("a"));
        drop(cache);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_never_evicts_the_playing_track() {
        let dir = temp_dir("cache-pin");
        let root = cache_with_three(&dir);
        let mut cache = Library::open(root.clone());
        cache.set_pinned(Some("a"));
        cache.capacity = Some(900);
        cache.enforce_capacity();
        assert!(root.join("A/a.flac").exists(), "the pinned track stays");
        assert!(
            !root.join("B/b.flac").exists(),
            "the next-oldest goes instead"
        );
        assert!(root.join("C/c.flac").exists());
        cache.set_pinned(Some("not-saved"));
        assert!(!pinned_registry().lock().unwrap().contains_key(&root));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shared_sweeps_serialize_with_pin_updates_and_each_other() {
        let dir = temp_dir("cache-concurrent-sweeps");
        let root = cache_with_three(&dir);
        let mut cache = Library::open_cache(root.clone(), u64::MAX);
        cache.set_pinned(Some("a"));
        let barrier = Arc::new(std::sync::Barrier::new(3));
        let mut sweeps = Vec::new();
        // A held pin-update lock prevents either sweep from scanning a stale
        // snapshot. Both sweep attempts are released together below.
        let registry = pinned_registry().lock().unwrap();
        for _ in 0..2 {
            let root = root.clone();
            let barrier = Arc::clone(&barrier);
            sweeps.push(thread::spawn(move || {
                barrier.wait();
                enforce_shared_cache_capacity(&root, 800)
            }));
        }
        barrier.wait();
        drop(registry);
        let removed: usize = sweeps
            .into_iter()
            .map(|sweep| usize::from(sweep.join().unwrap()))
            .sum();
        assert_eq!(
            removed, 1,
            "the second sweep observes the first sweep's work"
        );
        assert!(root.join("A/a.flac").is_file(), "the playing track stays");
        assert_eq!(cache.total_bytes(), 800);
        drop(cache);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn touching_a_file_makes_it_the_most_recent() {
        let dir = temp_dir("cache-touch");
        let root = cache_with_three(&dir);
        // Give the files distinct ages, then touch "a" so it becomes newest.
        let stamp = |file: &str, secs: u64| {
            let f = std::fs::OpenOptions::new()
                .write(true)
                .open(root.join(file))
                .unwrap();
            f.set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
                .unwrap();
        };
        stamp("A/a.flac", 1_000);
        stamp("B/b.flac", 2_000);
        stamp("C/c.flac", 3_000);
        let mut cache = Library::open(root.clone());
        cache.capacity = Some(900);
        cache.touch("a");
        cache.enforce_capacity();
        assert!(root.join("A/a.flac").exists(), "the touched file is kept");
        assert!(
            !root.join("B/b.flac").exists(),
            "the oldest (untouched) file goes"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sizes_are_human_readable() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(999), "999 B");
        assert_eq!(human_size(1_600), "2 KB");
        assert_eq!(human_size(2_600_000), "3 MB");
        assert_eq!(human_size(1_500_000_000), "1.5 GB");
    }

    #[test]
    fn one_budget_trims_audio_and_covers_together() {
        let dir = temp_dir("cache-shared");
        let root = dir.join("cache");
        std::fs::create_dir_all(root.join("Artist")).unwrap();
        std::fs::create_dir_all(root.join("covers")).unwrap();
        std::fs::write(root.join("Artist/a.flac"), vec![0u8; 600]).unwrap();
        std::thread::sleep(Duration::from_millis(10));
        std::fs::write(root.join("covers/x.img"), vec![0u8; 500]).unwrap();
        assert!(enforce_dir_capacity(&root, 800, &[]));
        assert!(
            !root.join("Artist/a.flac").exists(),
            "the older file is trimmed"
        );
        assert!(root.join("covers/x.img").exists(), "the newer cover stays");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn enforce_dir_capacity_keeps_pinned_files_and_bookkeeping() {
        let dir = temp_dir("cache-keep");
        let root = dir.join("cache");
        let cache = Library::open_cache(root.clone(), u64::MAX);
        std::fs::create_dir_all(root.join("Artist")).unwrap();
        std::fs::write(root.join("Artist/old.flac"), vec![0u8; 700]).unwrap();
        std::thread::sleep(Duration::from_millis(10));
        std::fs::write(root.join("Artist/new.flac"), vec![0u8; 700]).unwrap();
        let bookkeeping = [
            "library.json",
            "library.tmp",
            "library.123.456.tmp",
            ".yamusiq.lock",
            "Artist/junk.flac.part",
            "Artist/junk.flac.reserve",
        ];
        for file in bookkeeping {
            std::fs::write(root.join(file), vec![0u8; 900]).unwrap();
        }
        assert_eq!(cache.total_bytes(), 1400, "only payload bytes are counted");
        let keep = vec![root.join("Artist/old.flac")];
        assert!(enforce_dir_capacity(&root, 700, &keep));
        assert!(
            root.join("Artist/old.flac").exists(),
            "the kept file survives"
        );
        assert!(
            !root.join("Artist/new.flac").exists(),
            "the other file is trimmed"
        );
        for file in bookkeeping {
            assert_eq!(
                std::fs::read(root.join(file)).unwrap(),
                vec![0u8; 900],
                "bookkeeping {file} is neither counted nor removed"
            );
        }
        assert_eq!(cache.total_bytes(), 700);
        assert!(
            !enforce_shared_cache_capacity(&root, 700),
            "bookkeeping cannot trigger further payload eviction"
        );
        drop(cache);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn open_rejects_corrupt_index_and_preserves_it() {
        let dir = temp_dir("corrupt-index");
        let root = dir.join("cache");
        std::fs::create_dir_all(&root).unwrap();
        let index = root.join("library.json");
        std::fs::write(&index, b"{not json").unwrap();
        assert!(Library::try_open(root).is_err());
        assert_eq!(std::fs::read(index).unwrap(), b"{not json");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn index_save_skips_stale_temp_files_after_pid_reuse() {
        let dir = temp_dir("stale-index-temp");
        let root = dir.join("library");
        let lib = Library::try_open(root.clone()).unwrap();
        let stale = root.join(format!("library.{}.0.tmp", std::process::id()));
        std::fs::write(&stale, b"stale partial index").unwrap();
        lib.save_index_data(&HashMap::new()).unwrap();
        assert_eq!(std::fs::read(&stale).unwrap(), b"stale partial index");
        assert_eq!(std::fs::read(root.join("library.json")).unwrap(), b"{}");
        drop(lib);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn index_rename_failure_cleans_temp_and_save_retry_succeeds() {
        let dir = temp_dir("index-rename-failure");
        let lib = Library::open(dir.clone());
        let destination = dir.join("library.json");
        std::fs::create_dir(&destination).unwrap();
        let marker = destination.join("preserve");
        std::fs::write(&marker, b"untouched").unwrap();
        let mut before = walk(&dir);
        before.sort();
        assert!(lib.save_index_data(&lib.index).is_err());
        let mut after = walk(&dir);
        after.sort();
        assert_eq!(after, before, "the failed rename leaves no temporary index");
        assert_eq!(std::fs::read(&marker).unwrap(), b"untouched");
        std::fs::remove_file(marker).unwrap();
        std::fs::remove_dir(destination).unwrap();
        lib.save_index_data(&lib.index).unwrap();
        assert_eq!(std::fs::read(dir.join("library.json")).unwrap(), b"{}");
        drop(lib);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn completed_download_reports_index_failure_and_preserves_existing_entries() {
        let dir = temp_dir("download-index-failure");
        let root = cache_with_three(&dir);
        let mut lib = Library::open(root.clone());
        let original = std::fs::read(root.join("library.json")).unwrap();
        let backup = dir.join("original-index.json");
        std::fs::rename(root.join("library.json"), &backup).unwrap();
        std::fs::create_dir(root.join("library.json")).unwrap();
        let (target, reservation, part) = reserve_download_paths(&root.join("new.flac")).unwrap();
        std::fs::write(&part, b"completed audio payload").unwrap();
        // Only poll's publication/index transaction is under test; no FFmpeg
        // or generated audio is needed to represent a completed download.
        let (proc, _) = crate::detach::Proc::spawn(&mut Command::new("true"), false).unwrap();
        lib.jobs.insert(
            "new".into(),
            Job {
                proc,
                state: Arc::new(AtomicU8::new(ENDED_OK)),
                track: track("new", "new"),
                stream: Stream {
                    url: String::new(),
                    codec: "flac".into(),
                    bitrate_kbps: 0,
                },
                part: part.clone(),
                target: target.clone(),
                reservation: reservation.clone(),
                done_us: Arc::new(AtomicU64::new(1_000_000)),
            },
        );
        assert_eq!(
            lib.poll(),
            [Finished::Failed {
                id: "new".into(),
                title: "new".into(),
            }]
        );
        assert!(!lib.is_saved("new"));
        assert_eq!(lib.index.len(), 3);
        for id in ["a", "b", "c"] {
            assert!(lib.local_stream(id).is_some());
        }
        for path in [target, reservation, part] {
            assert!(!path.exists(), "failed publication is cleaned up");
        }
        assert!(
            walk(&root)
                .iter()
                .all(|path| path.extension().is_none_or(|ext| ext != "tmp"))
        );
        assert_eq!(std::fs::read(&backup).unwrap(), original);
        std::fs::remove_dir(root.join("library.json")).unwrap();
        std::fs::rename(backup, root.join("library.json")).unwrap();
        drop(lib);
        assert_eq!(Library::open(root).index.len(), 3);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn remove_error_preserves_memory_and_persisted_index() {
        let dir = temp_dir("remove-error");
        let root = cache_with_three(&dir);
        let mut lib = Library::open(root.clone());
        let original = std::fs::read(root.join("library.json")).unwrap();
        let path = root.join("A/a.flac");
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(
            lib.remove("a").is_err(),
            "a directory cannot be removed as a file"
        );
        assert!(path.is_dir());
        assert!(lib.is_saved("a"));
        assert_eq!(lib.index.len(), 3);
        assert_eq!(std::fs::read(root.join("library.json")).unwrap(), original);
        // Restoring the file makes the same operation safely retryable.
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, vec![0u8; 400]).unwrap();
        lib.remove("a").unwrap();
        assert!(!lib.is_saved("a"));
        drop(lib);
        assert!(!Library::open(root).is_saved("a"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn path_reservation_propagates_non_collision_filesystem_errors() {
        let dir = temp_dir("reserve-error");
        let blocker = dir.join("not-a-directory");
        std::fs::write(&blocker, b"x").unwrap();
        let error = reserve_download_paths(&blocker.join("song.flac")).unwrap_err();
        assert_eq!(
            error
                .root_cause()
                .downcast_ref::<std::io::Error>()
                .unwrap()
                .kind(),
            std::io::ErrorKind::NotADirectory
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn root_lock_excludes_second_instance_until_drop() {
        let dir = temp_dir("lock");
        let root = dir.join("library");
        let first = Library::try_open(root.clone()).unwrap();
        // Like a fork-inherited descriptor, try_clone shares the lock's open
        // file description. It must not extend ownership past Library::drop.
        let inherited = first._lock.as_ref().unwrap().try_clone().unwrap();
        assert!(Library::try_open(root.clone()).is_err());
        drop(first);
        let reopened = Library::try_open(root.clone())
            .unwrap_or_else(|error| panic!("reopening after drop failed: {error:#}"));
        assert!(Library::try_open(root).is_err());
        drop(reopened);
        drop(inherited);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn path_reservations_are_unique_and_publish_never_clobbers() {
        let dir = temp_dir("reserve");
        let base = dir.join("same.flac");
        let (a, ar, ap) = reserve_download_paths(&base).unwrap();
        let (b, br, bp) = reserve_download_paths(&base).unwrap();
        assert_ne!(a, b);
        assert_ne!(ap, bp);
        std::fs::write(&ap, b"first").unwrap();
        std::fs::write(&a, b"user file").unwrap();
        assert!(std::fs::hard_link(&ap, &a).is_err());
        assert_eq!(std::fs::read(&a).unwrap(), b"user file");
        let (c, cr, cp) = reserve_download_paths(&base).unwrap();
        assert_ne!(c, a, "existing target is skipped");
        assert_ne!(c, b, "active reservation is skipped");
        for path in [ar, ap, br, bp, cr, cp] {
            let _ = std::fs::remove_file(path);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn walk_does_not_follow_symlink_directories() {
        use std::os::unix::fs::symlink;
        let dir = temp_dir("symlink-walk");
        let root = dir.join("root");
        let outside = dir.join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let victim = outside.join("victim");
        std::fs::write(&victim, vec![1u8; 10]).unwrap();
        symlink(&outside, root.join("linked")).unwrap();
        assert!(walk(&root).is_empty());
        assert!(!enforce_dir_capacity(&root, 0, &[]));
        assert!(victim.exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn export_never_overwrites_different_same_size_data() {
        let dir = temp_dir("export-conflict");
        let root = dir.join("library");
        std::fs::create_dir_all(root.join("Artist")).unwrap();
        std::fs::write(root.join("Artist/song.flac"), b"source!!").unwrap();
        let mut index: HashMap<String, Saved> = HashMap::new();
        index.insert(
            "id".into(),
            Saved {
                track: track("id", "song"),
                file: "Artist/song.flac".into(),
                quality: "q".into(),
                codec: "flac".into(),
                bitrate_kbps: 0,
            },
        );
        std::fs::write(
            root.join("library.json"),
            serde_json::to_vec(&index).unwrap(),
        )
        .unwrap();
        let lib = Library::try_open(root.clone()).unwrap();
        let dest = dir.join("dest");
        std::fs::create_dir_all(dest.join("Artist")).unwrap();
        let target = dest.join("Artist/song.flac");
        std::fs::write(&target, b"different").unwrap();
        assert!(lib.export_to(&dest).is_err());
        assert_eq!(std::fs::read(target).unwrap(), b"different");
        drop(lib);
        let _ = std::fs::remove_dir_all(dir);
    }
}
