//! Connectivity modes and the offline catalogue.
//!
//! `online` talks to Yandex Music; `offline` starts without a network, where the
//! saved library (and, later, the cache) still plays; `local` (added later)
//! drops the account entirely. While offline every catalogue call fails with a
//! clear message, so nothing hangs and the TUI can fall back to on-disk content.

use anyhow::{bail, Result};

use crate::model::{Lyrics, Playlist, Quality, SearchResults, SearchType, Stream, Track};
use crate::service::MusicService;

/// How the player reaches its catalogue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Signed in, with a network connection.
    Online,
    /// Signed in, but the network is unavailable.
    Offline,
    /// No account: only the local library.
    #[allow(dead_code)] // built by the local mode, added in task 1d
    Local,
}

impl Mode {
    /// `true` when catalogue calls must not touch the network.
    pub fn is_offline(self) -> bool { matches!(self, Mode::Offline | Mode::Local) }

    /// Index into the translated mode names.
    pub fn index(self) -> usize {
        match self {
            Mode::Online => 0,
            Mode::Offline => 1,
            Mode::Local => 2,
        }
    }

    /// Stable identifier persisted in the config.
    pub fn id(self) -> &'static str {
        match self {
            Mode::Online => "online",
            Mode::Offline => "offline",
            Mode::Local => "local",
        }
    }

    #[allow(dead_code)] // used when the local mode reads the saved mode (task 1d)
    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "online" => Some(Mode::Online),
            "offline" => Some(Mode::Offline),
            "local" => Some(Mode::Local),
            _ => None,
        }
    }
}

/// Message reported for every catalogue call attempted without a connection.
const NO_NETWORK: &str = "нет связи с Яндекс Музыкой";

/// A [`MusicService`] used while offline: it never touches the network and
/// reports a clear error instead of hanging or failing silently. On-disk
/// content (the saved library, and later the cache) is played before the
/// service is ever asked for a stream.
pub struct OfflineService {
    name: String,
}

impl OfflineService {
    /// The backend name is preserved so a restored session still matches: the
    /// session stores the account name, and keeping it lets the same listener
    /// resume offline across restarts.
    pub fn named(name: impl Into<String>) -> Self {
        Self { name: name.into() }
    }
}

impl MusicService for OfflineService {
    fn name(&self) -> &str { &self.name }

    fn search(&self, _query: &str, _search_type: SearchType) -> Result<SearchResults> { bail!(NO_NETWORK) }
    fn playlists(&self) -> Result<Vec<Playlist>> { bail!(NO_NETWORK) }
    fn playlist_tracks(&self, _playlist_id: &str) -> Result<Vec<Track>> { bail!(NO_NETWORK) }
    fn album_tracks(&self, _album_id: &str) -> Result<Vec<Track>> { bail!(NO_NETWORK) }
    fn playlist_create(&mut self, _title: &str) -> Result<Playlist> { bail!(NO_NETWORK) }
    fn playlist_remove_track(&mut self, _playlist_id: &str, _track_id: &str) -> Result<()> { bail!(NO_NETWORK) }
    fn playlist_delete(&mut self, _playlist_id: &str) -> Result<()> { bail!(NO_NETWORK) }
    fn my_wave(&self) -> Result<Vec<Track>> { bail!(NO_NETWORK) }
    fn likes(&self) -> Result<Vec<Track>> { bail!(NO_NETWORK) }
    fn cached(&self) -> Result<Vec<Track>> { bail!(NO_NETWORK) }
    fn artist_tracks(&self, _track: &Track, _all: bool) -> Result<Vec<Track>> { bail!(NO_NETWORK) }
    fn set_liked(&mut self, _track_id: &str, _liked: bool) -> Result<()> { bail!(NO_NETWORK) }
    fn lyrics(&self, _track_id: &str) -> Result<Option<Lyrics>> { bail!(NO_NETWORK) }
    fn stream(&self, _track_id: &str, _quality: Quality) -> Result<Option<Stream>> { bail!(NO_NETWORK) }
    fn track(&self, _id: &str) -> Result<Option<Track>> { bail!(NO_NETWORK) }
    fn home_playlists(&self) -> Result<Vec<crate::home::Recommendation>> { bail!(NO_NETWORK) }

    fn clone_boxed(&self) -> Box<dyn MusicService> { Box::new(Self::named(self.name.clone())) }
}

/// A [`MusicService`] for local-only mode: no account, no network, only the
/// local music folder. All catalogue calls fail with a clear message.
pub struct LocalService {
    name: String,
}

impl LocalService {
    pub fn new() -> Self {
        Self { name: "LOCAL".to_string() }
    }
}

impl MusicService for LocalService {
    fn name(&self) -> &str { &self.name }

    fn search(&self, _query: &str, _search_type: SearchType) -> Result<SearchResults> { bail!("local mode — no network search") }
    fn playlists(&self) -> Result<Vec<Playlist>> { bail!("local mode — no playlists") }
    fn playlist_tracks(&self, _playlist_id: &str) -> Result<Vec<Track>> { bail!("local mode — no playlists") }
    fn album_tracks(&self, _album_id: &str) -> Result<Vec<Track>> { bail!("local mode — no albums") }
    fn playlist_create(&mut self, _title: &str) -> Result<Playlist> { bail!("local mode — no playlist creation") }
    fn playlist_remove_track(&mut self, _playlist_id: &str, _track_id: &str) -> Result<()> { bail!("local mode — no playlist track removal") }
    fn playlist_delete(&mut self, _playlist_id: &str) -> Result<()> { bail!("local mode — no playlist deletion") }
    fn my_wave(&self) -> Result<Vec<Track>> { bail!("local mode — no wave") }
    fn likes(&self) -> Result<Vec<Track>> { bail!("local mode — no likes") }
    fn cached(&self) -> Result<Vec<Track>> { bail!("local mode — no cache") }
    fn artist_tracks(&self, _track: &Track, _all: bool) -> Result<Vec<Track>> { bail!("local mode — no artist tracks") }
    fn set_liked(&mut self, _track_id: &str, _liked: bool) -> Result<()> { bail!("local mode — no likes") }
    fn lyrics(&self, _track_id: &str) -> Result<Option<Lyrics>> { bail!("local mode — no lyrics") }
    fn stream(&self, _track_id: &str, _quality: Quality) -> Result<Option<Stream>> { bail!("local mode — no streams") }
    fn track(&self, _id: &str) -> Result<Option<Track>> { bail!("local mode — no track lookup") }
    fn home_playlists(&self) -> Result<Vec<crate::home::Recommendation>> { bail!("local mode — no home") }

    fn clone_boxed(&self) -> Box<dyn MusicService> { Box::new(Self::new()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_mode_is_the_network_free_one() {
        assert!(!Mode::Online.is_offline());
        assert!(Mode::Offline.is_offline());
        assert!(Mode::Local.is_offline());
    }

    #[test]
    fn offline_service_reports_no_network_and_keeps_its_name() {
        let mut service = OfflineService::named("YANDEX · tester");
        assert_eq!(service.name(), "YANDEX · tester");
        assert!(service.search("anything", SearchType::Tracks).is_err());
        assert!(service.playlists().is_err());
        assert!(service.playlist_tracks("1").is_err());
        assert!(service.my_wave().is_err());
        assert!(service.likes().is_err());
        assert!(service.cached().is_err());
        assert!(service.lyrics("1").is_err());
        assert!(service.stream("1", Quality::High).is_err());
        assert!(service.track("1").is_err());
        assert!(service.home_playlists().is_err());
        assert!(service.set_liked("1", true).is_err());
        let track = Track {
            id: "1".into(), album_id: None, title: "t".into(), artist: "a".into(), album: "al".into(),
            duration_secs: 1, liked: false, cached: false, artist_id: None, cover_uri: None,
        };
        assert!(service.artist_tracks(&track, false).is_err());
    }

    #[test]
    fn cloned_offline_service_still_works() {
        let service = OfflineService::named("YANDEX");
        let clone = service.clone_boxed();
        assert_eq!(clone.name(), "YANDEX");
        assert!(clone.likes().is_err());
    }

    #[test]
    fn local_service_reports_no_network_and_keeps_its_name() {
        let mut service = LocalService::new();
        assert_eq!(service.name(), "LOCAL");
        assert!(service.search("anything", SearchType::Tracks).is_err());
        assert!(service.playlists().is_err());
        assert!(service.playlist_tracks("1").is_err());
        assert!(service.my_wave().is_err());
        assert!(service.likes().is_err());
        assert!(service.cached().is_err());
        assert!(service.lyrics("1").is_err());
        assert!(service.stream("1", Quality::High).is_err());
        assert!(service.track("1").is_err());
        assert!(service.home_playlists().is_err());
        assert!(service.set_liked("1", true).is_err());
    }

    #[test]
    fn cloned_local_service_still_works() {
        let service = LocalService::new();
        let clone = service.clone_boxed();
        assert_eq!(clone.name(), "LOCAL");
        assert!(clone.likes().is_err());
    }
}
