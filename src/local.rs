//! The local music folder: `~/Music` (or `~/Музыка`), browsed and played
//! straight from disk without an account. Metadata comes from the file and
//! folder names; durations are probed with `ffprobe` (missing: they stay 0).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;

use crate::model::Track;

/// Audio extensions the local library recognises.
const AUDIO: [&str; 8] = ["flac", "mp3", "m4a", "mp4", "aac", "ogg", "opus", "wav"];

/// The folder to browse when the user did not pass `--library`: the first of
/// `$XDG_MUSIC_DIR`, `~/Music` and `~/Музыка` that exists. `YAMUSIQ_MUSIC`
/// overrides everything (tests, custom setups).
pub fn default_root() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("YAMUSIQ_MUSIC") {
        return Some(PathBuf::from(dir));
    }
    if let Some(dir) = std::env::var_os("XDG_MUSIC_DIR").map(PathBuf::from).filter(|d| d.is_dir()) {
        return Some(dir);
    }
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    ["Music", "Музыка"].into_iter().map(|name| home.join(name)).find(|dir| dir.is_dir())
}

/// Expands a user-typed path: a leading `~` becomes the home folder. `None`
/// for an empty string.
pub fn expand(input: &str) -> Option<PathBuf> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    if input == "~" {
        return std::env::var_os("HOME").map(PathBuf::from);
    }
    if let Some(rest) = input.strip_prefix("~/") {
        return Some(std::env::var_os("HOME").map(PathBuf::from)?.join(rest));
    }
    Some(PathBuf::from(input))
}

/// The folder to browse: the configured path (`--library`, the dialog) first,
/// then the platform defaults.
pub fn resolve(configured: Option<&str>) -> Option<PathBuf> {
    configured.and_then(expand).or_else(default_root)
}

/// Pre-computed path suggestions offered in the path dialog.
/// Includes the default candidates in a user-friendly order.
pub fn default_suggestions() -> Vec<String> {
    let mut suggestions = Vec::new();
    // ~/Music first (most common on macOS/Windows/Linux).
    suggestions.push("~/Music".to_string());
    suggestions.push("~/Музыка".to_string());
    // XDG_MUSIC_DIR if set (Linux).
    if let Some(xdg) = std::env::var_os("XDG_MUSIC_DIR") {
        let xdg_str = xdg.to_string_lossy().into_owned();
        // Only add if it's an absolute path (not ~/something which is already covered).
        if !xdg_str.starts_with('~') && !xdg_str.starts_with('/') {
            suggestions.push(format!("~/{}", xdg_str));
        } else {
            suggestions.push(xdg_str);
        }
    }
    suggestions
}

/// Whether `path` has a recognised audio extension.
pub fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| AUDIO.contains(&ext.to_lowercase().as_str()))
}

/// A decoder codec name for a file, so the quality label reads sensibly.
pub fn codec(path: &Path) -> &'static str {
    match path.extension().and_then(|ext| ext.to_str()).map(str::to_lowercase).as_deref() {
        Some("flac") => "flac",
        Some("mp3") => "mp3",
        Some("m4a" | "mp4" | "aac") => "aac",
        Some("ogg" | "opus") => "opus",
        Some("wav") => "pcm",
        _ => "audio",
    }
}

/// Scans `root` recursively for audio files. Durations are probed in parallel;
/// a missing `ffprobe` simply leaves them at zero. Results are sorted by artist
/// then title so the list is stable.
pub fn scan(root: &Path) -> Vec<Track> {
    let mut files = Vec::new();
    collect(root, &mut files);
    let durations = durations(&files);
    let mut tracks: Vec<Track> = files
        .into_iter()
        .map(|path| {
            let title = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            Track {
                id: path.to_string_lossy().into_owned(),
                title,
                artist: artist_of(&path, root),
                album: String::new(),
                duration_secs: durations.get(&path).copied().unwrap_or(0),
                liked: false,
                cached: false,
                album_id: None,
                artist_id: None,
                cover_uri: None,
            }
        })
        .collect();
    tracks.sort_by(|a, b| (&a.artist, &a.title).cmp(&(&b.artist, &b.title)));
    tracks
}

/// Recursively collects audio files, skipping hidden entries. Symlinked
/// folders are followed, but each real folder is visited only once, so a link
/// loop cannot spin forever.
fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    walk(dir, out, &mut HashSet::new());
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>, seen: &mut HashSet<PathBuf>) {
    let Ok(canonical) = std::fs::canonicalize(dir) else { return };
    if !seen.insert(canonical) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut children: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    children.sort();
    for path in children {
        if path.file_name().is_some_and(|name| name.to_string_lossy().starts_with('.')) {
            continue;
        }
        if path.is_dir() {
            walk(&path, out, seen);
        } else if is_audio(&path) {
            out.push(path);
        }
    }
}

/// The track artist: the folder it sits in, unless it is the root itself.
fn artist_of(path: &Path, root: &Path) -> String {
    path.parent()
        .filter(|parent| *parent != root)
        .and_then(|parent| parent.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Probes durations with `ffprobe`, a few files at a time.
fn durations(files: &[PathBuf]) -> HashMap<PathBuf, u32> {
    if files.is_empty() {
        return HashMap::new();
    }
    let index = Arc::new(AtomicUsize::new(0));
    let workers = files.len().min(8);
    let mut found = Vec::new();
    thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                let index = Arc::clone(&index);
                scope.spawn(move || {
                    let mut local = Vec::new();
                    loop {
                        let next = index.fetch_add(1, Ordering::Relaxed);
                        let Some(path) = files.get(next) else { break };
                        if let Some(secs) = probe(path) {
                            local.push((path.clone(), secs));
                        }
                    }
                    local
                })
            })
            .collect();
        for handle in handles {
            if let Ok(local) = handle.join() {
                found.extend(local);
            }
        }
    });
    found.into_iter().collect()
}

/// `ffprobe` duration in whole seconds, if the tool is present and answers.
fn probe(path: &Path) -> Option<u32> {
    let output = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "format=duration", "-of", "default=nw=1:nk=1"])
        .arg(path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let secs = String::from_utf8_lossy(&output.stdout).trim().parse::<f64>().ok()?;
    (secs.is_finite() && secs >= 0.0).then(|| secs.round() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("yamusiq-local-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn recognises_audio_extensions_case_insensitively() {
        for name in ["a.flac", "b.MP3", "c.m4a", "d.opus", "e.WAV"] {
            assert!(is_audio(Path::new(name)), "{name} is audio");
        }
        for name in ["cover.png", "notes.txt", "noext", "clip.mp4.bak"] {
            assert!(!is_audio(Path::new(name)), "{name} is not audio");
        }
        assert_eq!(codec(Path::new("x.flac")), "flac");
        assert_eq!(codec(Path::new("x.mp3")), "mp3");
        assert_eq!(codec(Path::new("x.m4a")), "aac");
    }

    #[test]
    fn scan_builds_tracks_from_file_and_folder_names() {
        let dir = temp_dir("scan");
        std::fs::create_dir_all(dir.join("Кино")).unwrap();
        std::fs::create_dir_all(dir.join(".hidden")).unwrap();
        std::fs::write(dir.join("Кино/Группа крови.flac"), b"x").unwrap();
        std::fs::write(dir.join("Кино/Звезда.mp3"), b"x").unwrap();
        std::fs::write(dir.join("root_track.wav"), b"x").unwrap();
        std::fs::write(dir.join("Кино/cover.png"), b"x").unwrap();
        std::fs::write(dir.join(".hidden/secret.flac"), b"x").unwrap();

        let tracks = scan(&dir);
        assert_eq!(tracks.len(), 3, "audio only, hidden folders skipped: {tracks:?}");
        let titles: Vec<&str> = tracks.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(titles, ["root_track", "Группа крови", "Звезда"], "sorted by artist then title");
        assert_eq!(tracks[0].artist, "", "a file at the root has no artist folder");
        assert_eq!(tracks[1].artist, "Кино");
        assert!(tracks.iter().all(|t| t.id.contains("yamusiq-local-scan")), "ids are absolute paths");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn probing_a_non_audio_file_yields_nothing() {
        let dir = temp_dir("probe");
        let path = dir.join("junk.flac");
        std::fs::write(&path, b"not really audio").unwrap();
        assert_eq!(probe(&path), None);
        assert_eq!(probe(&dir.join("missing.flac")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
