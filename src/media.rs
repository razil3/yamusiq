//! System media controls. Native callbacks only enqueue commands; the TUI
//! owns playback, queue changes and radio feedback on its existing thread.
use std::time::Duration;
#[cfg(any(target_os = "macos", test))]
use std::time::Instant;

mod artwork;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub use macos::Controls;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::Controls;

// Only the macOS backend produces these commands; Linux currently polls a stub.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Play,
    Pause,
    Toggle,
    Previous,
    Next,
    Seek(Duration),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Stopped,
    Paused,
    Playing,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Metadata {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: Duration,
    pub cover_uri: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub track: Option<Metadata>,
    pub state: State,
    pub position: Duration,
    pub can_play: bool,
    pub can_navigate: bool,
    pub can_seek: bool,
    /// Offline: artwork is served from the on-disk cache, never the network.
    pub offline: bool,
}

impl Command {
    #[cfg(target_os = "macos")]
    fn bit(self) -> u8 {
        1 << match self {
            Self::Play => 0,
            Self::Pause => 1,
            Self::Toggle => 2,
            Self::Previous => 3,
            Self::Next => 4,
            Self::Seek(_) => 5,
        }
    }
}

impl Snapshot {
    pub fn accepts(&self, command: Command) -> bool {
        match command {
            Command::Play | Command::Toggle => self.can_play,
            Command::Pause => self.track.is_some(),
            Command::Previous | Command::Next => self.can_navigate,
            Command::Seek(_) => self.can_seek,
        }
    }
}

/// MPRIS mapping helpers shared with the Linux backend and unit-tested here.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn mpris_status(state: State) -> &'static str {
    match state {
        State::Stopped => "Stopped",
        State::Paused => "Paused",
        State::Playing => "Playing",
    }
}

/// MPRIS `mpris:trackid` must be a D-Bus object path, so the numeric track ID is
/// sanitised into a single path element.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn mpris_track_path(id: &str) -> String {
    let mut element: String = id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    if element.is_empty() { element.push('0'); }
    format!("/org/mpris/MediaPlayer2/Track/{element}")
}

/// Apply an MPRIS seek offset (microseconds, possibly negative) to a position.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn mpris_shift(position: Duration, offset: i64) -> Duration {
    Duration::from_micros((position.as_micros() as i64 + offset).max(0) as u64)
}

/// The MPRIS capability properties derived from a snapshot.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn mpris_capabilities(snapshot: &Snapshot) -> [(&'static str, bool); 5] {
    [
        ("CanGoNext", snapshot.can_navigate),
        ("CanGoPrevious", snapshot.can_navigate),
        ("CanPlay", snapshot.can_play),
        ("CanPause", snapshot.track.is_some()),
        ("CanSeek", snapshot.can_seek),
    ]
}

/// Publish state changes/seeks immediately, but do not flood the framework
/// with wall-clock progress every TUI frame. macOS extrapolates at playbackRate.
#[cfg(any(target_os = "macos", test))]
#[derive(Default)]
struct Publication {
    last: Option<(Snapshot, Instant)>,
}

#[cfg(any(target_os = "macos", test))]
impl Publication {
    fn due(&mut self, snapshot: &Snapshot, now: Instant) -> bool {
        let publish = self.last.as_ref().is_none_or(|(last, at)| {
            snapshot.track != last.track
                || snapshot.state != last.state
                || snapshot.can_play != last.can_play
                || snapshot.can_navigate != last.can_navigate
                || snapshot.can_seek != last.can_seek
                || snapshot.position.abs_diff(last.position) >= Duration::from_secs(2)
                || (snapshot != last && now.duration_since(*at) >= Duration::from_secs(1))
        });
        if publish {
            self.last = Some((snapshot.clone(), now));
        }
        publish
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub struct Controls {
    cover: PreviewLoader,
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
impl Controls {
    pub fn new(cache: Option<crate::library::CacheDir>) -> Self {
        Self { cover: PreviewLoader::new(cache) }
    }
    pub fn poll(&self) -> Vec<Command> {
        Vec::new()
    }
    pub fn update(&mut self, snapshot: &Snapshot) {
        self.cover.request(snapshot.track.as_ref().and_then(|t| t.cover_uri.as_deref()), snapshot.offline);
        self.cover.poll();
    }
    pub fn preview(&self) -> Option<std::sync::Arc<crate::cover::Preview>> {
        self.cover.preview.clone()
    }
}

/// Optional artwork for non-playing cards. Each slot has its own latest-only
/// worker, so three Home requests cannot supersede one another or Now Playing.
#[derive(Default)]
pub struct PreviewLoader {
    pub preview: Option<std::sync::Arc<crate::cover::Preview>>,
    loader: Option<artwork::Loader>,
    cache: Option<crate::library::CacheDir>,
}
impl PreviewLoader {
    /// macOS media controls keep their own raw-byte loader, so this constructor
    /// is only reached on Linux and the fallback backend.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub fn new(cache: Option<crate::library::CacheDir>) -> Self {
        Self { preview: None, loader: None, cache }
    }

    pub fn request(&mut self, uri: Option<&str>, offline: bool) {
        if uri.is_none() && self.loader.is_none() { return; }
        let cache = self.cache.clone();
        let loader = self.loader.get_or_insert_with(|| artwork::Loader::new(cache));
        if loader.request(uri, offline) { self.preview = None; }
    }

    pub fn poll(&mut self) {
        if let Some(bytes) = self.loader.as_ref().and_then(artwork::Loader::poll) {
            self.preview = bytes.as_deref().and_then(crate::cover::decode);
        }
    }
}

#[cfg(test)]
pub(crate) fn preview_for_test(bytes: &[u8]) -> Option<std::sync::Arc<crate::cover::Preview>> {
    crate::cover::decode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_loader(bytes: Vec<u8>) -> PreviewLoader {
        PreviewLoader {
            preview: None,
            loader: Some(artwork::Loader::with_fetch(move |_| Some(bytes.clone().into()))),
            cache: None,
        }
    }

    fn wait_for_preview(loader: &mut PreviewLoader) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while loader.preview.is_none() {
            loader.poll();
            assert!(Instant::now() < deadline, "image worker never produced a preview");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn image_worker_decodes_png_jpeg_and_clears_changed_or_removed_covers() {
        for format in [image::ImageFormat::Png, image::ImageFormat::Jpeg] {
            let mut loader = fixture_loader(crate::cover::tests::encoded_fixture(format));
            loader.request(Some("avatars.yandex.net/get-music-content/first/%%"), false);
            wait_for_preview(&mut loader);
            let first = loader.preview.clone().unwrap();
            loader.request(Some("avatars.yandex.net/get-music-content/first/%%"), false);
            assert!(std::sync::Arc::ptr_eq(&first, loader.preview.as_ref().unwrap()));
            loader.request(Some("avatars.yandex.net/get-music-content/second/%%"), false);
            assert!(loader.preview.is_none(), "old image disappears immediately");
            wait_for_preview(&mut loader);
            loader.request(None, false);
            assert!(loader.preview.is_none());
            loader.request(Some("https://evil.test/cover.png"), false);
            loader.poll();
            assert!(loader.preview.is_none());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_playing_track_fetches_and_publishes_a_real_cover() {
        let mut controls = Controls::with_cover(
            fixture_loader(include_bytes!("../assets/macos/AppIcon.png").to_vec()),
        );
        let mut state = snapshot();
        state.track.as_mut().unwrap().cover_uri = Some("avatars.yandex.net/get-music-content/track/%%".into());
        let deadline = Instant::now() + Duration::from_secs(3);
        while controls.preview().is_none() {
            controls.update(&state);
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        state.track = None;
        controls.update(&state);
        assert!(controls.preview().is_none());
    }

    fn snapshot() -> Snapshot {
        Snapshot {
            track: Some(Metadata {
                id: "1".into(),
                title: "Title".into(),
                artist: "Artist".into(),
                album: "Album".into(),
                duration: Duration::from_secs(180),
                cover_uri: None,
            }),
            state: State::Playing,
            position: Duration::ZERO,
            can_play: true,
            can_navigate: true,
            can_seek: true,
            offline: false,
        }
    }

    #[test]
    fn publication_throttles_progress_but_not_pause_track_changes_or_seeks() {
        let mut publication = Publication::default();
        let mut s = snapshot();
        let now = Instant::now();
        assert!(publication.due(&s, now));
        assert!(!publication.due(&s, now + Duration::from_secs(1)));
        s.position = Duration::from_millis(80);
        assert!(!publication.due(&s, now + Duration::from_millis(80)));
        s.position = Duration::from_secs(1);
        assert!(publication.due(&s, now + Duration::from_secs(1)));
        s.state = State::Paused;
        assert!(publication.due(&s, now + Duration::from_millis(1010)));
        s.position = Duration::from_secs(20);
        assert!(publication.due(&s, now + Duration::from_millis(1020)));
        s.track.as_mut().unwrap().id = "2".into();
        assert!(publication.due(&s, now + Duration::from_millis(1030)));
        s.can_navigate = false;
        assert!(publication.due(&s, now + Duration::from_millis(1040)));
        s.track = None;
        s.state = State::Stopped;
        assert!(publication.due(&s, now + Duration::from_millis(1050)));
    }

    #[test]
    fn seek_availability_is_published_immediately() {
        let mut publication = Publication::default();
        let mut s = snapshot();
        let now = Instant::now();
        assert!(s.accepts(Command::Seek(Duration::from_secs(42))));
        assert!(publication.due(&s, now));
        s.can_seek = false;
        assert!(!s.accepts(Command::Seek(Duration::ZERO)));
        assert!(publication.due(&s, now + Duration::from_millis(1)));
    }

    #[test]
    fn commands_require_available_content() {
        let mut s = snapshot();
        for command in [
            Command::Play,
            Command::Pause,
            Command::Toggle,
            Command::Previous,
            Command::Next,
        ] {
            assert!(s.accepts(command));
        }
        s.track = None;
        s.can_navigate = false;
        assert!(s.accepts(Command::Play)); // a selected row can start playback
        assert!(!s.accepts(Command::Pause));
        assert!(!s.accepts(Command::Next));
        s.can_play = false;
        assert!(!s.accepts(Command::Toggle));
    }

    #[test]
    fn mpris_track_paths_are_valid_object_paths() {
        assert_eq!(mpris_track_path("123"), "/org/mpris/MediaPlayer2/Track/123");
        assert_eq!(mpris_track_path("123:456"), "/org/mpris/MediaPlayer2/Track/123_456");
        assert_eq!(mpris_track_path(""), "/org/mpris/MediaPlayer2/Track/0");
        let element = mpris_track_path("a/b c").rsplit('/').next().unwrap().to_string();
        assert!(element.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'), "{element}");
    }

    #[test]
    fn mpris_shift_clamps_negative_offsets() {
        assert_eq!(mpris_shift(Duration::from_secs(10), 5_000_000), Duration::from_secs(15));
        assert_eq!(mpris_shift(Duration::from_secs(10), -5_000_000), Duration::from_secs(5));
        assert_eq!(mpris_shift(Duration::from_secs(1), -5_000_000), Duration::ZERO);
    }

    #[test]
    fn mpris_status_and_capabilities_track_the_snapshot() {
        assert_eq!(mpris_status(State::Playing), "Playing");
        assert_eq!(mpris_status(State::Paused), "Paused");
        assert_eq!(mpris_status(State::Stopped), "Stopped");
        assert!(mpris_capabilities(&snapshot()).iter().all(|(_, on)| *on));
        let mut stopped = snapshot();
        stopped.track = None;
        stopped.can_navigate = false;
        let caps = mpris_capabilities(&stopped);
        assert!(caps.contains(&("CanGoNext", false)));
        assert!(caps.contains(&("CanPause", false)));
    }
}
