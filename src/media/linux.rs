//! Linux system media controls via MPRIS.
//!
//! Serves `org.mpris.MediaPlayer2` on the session bus so desktop environments,
//! media keys and `playerctl` can drive the player. zbus runs the bus I/O on its
//! own executor thread; the interface callbacks only enqueue [`Command`]s, which
//! the TUI drains through [`Controls::poll`].
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use zbus::blocking::connection::Builder;
use zbus::blocking::Connection;
use zbus::zvariant::{ObjectPath, OwnedValue, Value};

use super::{
    mpris_capabilities, mpris_shift, mpris_status, mpris_track_path, Command, PreviewLoader,
    Snapshot,
};

const BUS_NAME: &str = "org.mpris.MediaPlayer2.yamusiq";
const OBJECT_PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER_INTERFACE: &str = "org.mpris.MediaPlayer2.Player";

/// State shared between the TUI thread and the D-Bus interface callbacks.
#[derive(Default)]
struct Shared {
    commands: VecDeque<Command>,
    snapshot: Option<Snapshot>,
}

/// `org.mpris.MediaPlayer2` root interface.
struct Root;

#[zbus::interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    fn raise(&self) {}
    fn quit(&self) {}

    #[zbus(property)]
    fn can_quit(&self) -> bool { false }
    #[zbus(property)]
    fn can_raise(&self) -> bool { false }
    #[zbus(property)]
    fn has_track_list(&self) -> bool { false }
    #[zbus(property)]
    fn identity(&self) -> String { "yamusiq".to_string() }
    #[zbus(property)]
    fn desktop_entry(&self) -> String { "yamusiq".to_string() }
    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<String> { Vec::new() }
    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> { Vec::new() }
}

/// `org.mpris.MediaPlayer2.Player` interface.
struct Player {
    shared: Arc<Mutex<Shared>>,
}

impl Player {
    fn enqueue(&self, command: Command) {
        if let Ok(mut shared) = self.shared.lock() {
            shared.commands.push_back(command);
        }
    }

    fn snapshot(&self) -> Option<Snapshot> {
        self.shared.lock().ok().and_then(|shared| shared.snapshot.clone())
    }

    fn track_path(&self) -> Option<String> {
        self.snapshot()
            .and_then(|snapshot| snapshot.track)
            .map(|track| mpris_track_path(&track.id))
    }
}

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl Player {
    fn next(&self) { self.enqueue(Command::Next); }
    fn previous(&self) { self.enqueue(Command::Previous); }
    fn pause(&self) { self.enqueue(Command::Pause); }
    fn play_pause(&self) { self.enqueue(Command::Toggle); }
    fn stop(&self) { self.enqueue(Command::Pause); }
    fn play(&self) { self.enqueue(Command::Play); }

    fn seek(&self, offset: i64) {
        let position = self.snapshot().map(|snapshot| snapshot.position).unwrap_or_default();
        self.enqueue(Command::Seek(mpris_shift(position, offset)));
    }

    fn set_position(&self, track_id: ObjectPath<'_>, position: i64) {
        if self.track_path().as_deref() == Some(track_id.as_str()) {
            self.enqueue(Command::Seek(Duration::from_micros(position.max(0) as u64)));
        }
    }

    fn open_uri(&self, _uri: String) {}

    #[zbus(property)]
    fn playback_status(&self) -> String {
        self.snapshot().map_or("Stopped", |snapshot| mpris_status(snapshot.state)).to_string()
    }
    #[zbus(property)]
    fn loop_status(&self) -> String { "None".to_string() }
    #[zbus(property)]
    fn rate(&self) -> f64 { 1.0 }
    #[zbus(property)]
    fn shuffle(&self) -> bool { false }
    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, OwnedValue> {
        self.snapshot().map_or_else(HashMap::new, |snapshot| metadata(&snapshot))
    }
    #[zbus(property)]
    fn volume(&self) -> f64 { 1.0 }
    #[zbus(property)]
    fn position(&self) -> i64 {
        self.snapshot().map_or(0, |snapshot| snapshot.position.as_micros() as i64)
    }
    #[zbus(property)]
    fn minimum_rate(&self) -> f64 { 1.0 }
    #[zbus(property)]
    fn maximum_rate(&self) -> f64 { 1.0 }
    #[zbus(property)]
    fn can_go_next(&self) -> bool { self.snapshot().is_some_and(|s| s.can_navigate) }
    #[zbus(property)]
    fn can_go_previous(&self) -> bool { self.snapshot().is_some_and(|s| s.can_navigate) }
    #[zbus(property)]
    fn can_play(&self) -> bool { self.snapshot().is_some_and(|s| s.can_play) }
    #[zbus(property)]
    fn can_pause(&self) -> bool { self.snapshot().is_some_and(|s| s.track.is_some()) }
    #[zbus(property)]
    fn can_seek(&self) -> bool { self.snapshot().is_some_and(|s| s.can_seek) }
    #[zbus(property)]
    fn can_control(&self) -> bool { true }
}

/// Linux media controls: MPRIS plus the shared cover preview used by the TUI.
pub struct Controls {
    cover: PreviewLoader,
    shared: Arc<Mutex<Shared>>,
    connection: Option<Connection>,
}

impl Controls {
    pub fn new(cache: Option<crate::library::CacheDir>) -> Self {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let connection = connect(&shared).ok();
        Self { cover: PreviewLoader::new(cache), shared, connection }
    }

    pub fn poll(&self) -> Vec<Command> {
        self.shared
            .lock()
            .map(|mut shared| shared.commands.drain(..).collect())
            .unwrap_or_default()
    }

    pub fn update(&mut self, snapshot: &Snapshot) {
        self.cover.request(snapshot.track.as_ref().and_then(|track| track.cover_uri.as_deref()), snapshot.offline);
        self.cover.poll();
        self.publish(snapshot);
    }

    pub fn preview(&self) -> Option<Arc<crate::cover::Preview>> {
        self.cover.preview.clone()
    }

    fn publish(&self, snapshot: &Snapshot) {
        let Some(connection) = &self.connection else { return; };
        let (changed, invalidated) = {
            let Ok(mut shared) = self.shared.lock() else { return; };
            let previous = shared.snapshot.replace(snapshot.clone());
            changes(previous.as_ref(), snapshot)
        };
        if changed.is_empty() && invalidated.is_empty() { return; }
        let _ = connection.emit_signal(
            None::<&str>,
            OBJECT_PATH,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            &(PLAYER_INTERFACE, changed, invalidated),
        );
    }
}

impl Default for Controls {
    fn default() -> Self { Self::new(None) }
}

#[cfg(test)]
impl Controls {
    pub(crate) fn with_cover(cover: PreviewLoader) -> Self {
        Self { cover, shared: Arc::new(Mutex::new(Shared::default())), connection: None }
    }
}

fn connect(shared: &Arc<Mutex<Shared>>) -> zbus::Result<Connection> {
    Builder::session()?
        .name(BUS_NAME)?
        .serve_at(OBJECT_PATH, Root)?
        .serve_at(OBJECT_PATH, Player { shared: Arc::clone(shared) })?
        .build()
}

/// Build the MPRIS metadata dictionary for the current track.
fn metadata(snapshot: &Snapshot) -> HashMap<String, OwnedValue> {
    let mut map = HashMap::new();
    let Some(track) = &snapshot.track else { return map; };
    if let Ok(path) = ObjectPath::try_from(mpris_track_path(&track.id)) {
        map.insert("mpris:trackid".to_string(), owned(path));
    }
    map.insert("xesam:title".to_string(), owned(track.title.clone()));
    map.insert("xesam:artist".to_string(), owned(vec![track.artist.clone()]));
    map.insert("xesam:album".to_string(), owned(track.album.clone()));
    map.insert("mpris:length".to_string(), owned(track.duration.as_micros() as i64));
    if let Some(url) = track.cover_uri.as_deref().and_then(super::artwork::image_url) {
        map.insert("mpris:artUrl".to_string(), owned(url));
    }
    map
}

fn owned<'a>(value: impl Into<Value<'a>>) -> OwnedValue {
    OwnedValue::try_from(value.into()).expect("metadata value is never a file descriptor")
}

/// The `PropertiesChanged` payload for the player interface: properties whose
/// value differs from the previously published snapshot.
fn changes(
    previous: Option<&Snapshot>,
    current: &Snapshot,
) -> (HashMap<&'static str, Value<'static>>, Vec<&'static str>) {
    let mut changed: HashMap<&'static str, Value<'static>> = HashMap::new();
    if previous.map(|snapshot| snapshot.state) != Some(current.state) {
        changed.insert("PlaybackStatus", Value::from(mpris_status(current.state)));
    }
    if previous.and_then(|snapshot| snapshot.track.as_ref()) != current.track.as_ref() {
        changed.insert("Metadata", Value::from(metadata(current)));
    }
    let before = previous.map(mpris_capabilities);
    for (index, (name, value)) in mpris_capabilities(current).into_iter().enumerate() {
        if before.map(|caps| caps[index].1) != Some(value) {
            changed.insert(name, Value::from(value));
        }
    }
    (changed, Vec::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{Metadata, State};

    fn snapshot() -> Snapshot {
        Snapshot {
            track: Some(Metadata {
                id: "1:2".into(),
                title: "Title".into(),
                artist: "Artist".into(),
                album: "Album".into(),
                duration: Duration::from_secs(180),
                cover_uri: Some("avatars.yandex.net/get-music-content/1/abc/%%".into()),
            }),
            state: State::Playing,
            position: Duration::from_secs(1),
            can_play: true,
            can_navigate: true,
            can_seek: true,
            offline: false,
        }
    }

    #[test]
    fn metadata_carries_a_valid_track_id_and_art_url() {
        let map = metadata(&snapshot());
        assert!(map.contains_key("mpris:trackid"));
        assert!(map.contains_key("mpris:length"));
        assert!(map.contains_key("mpris:artUrl"));
        assert!(map.contains_key("xesam:title"));
    }

    #[test]
    fn changes_reports_new_state_and_metadata_but_nothing_when_unchanged() {
        let snapshot = snapshot();
        let (changed, invalidated) = changes(None, &snapshot);
        assert!(changed.contains_key("PlaybackStatus"));
        assert!(changed.contains_key("Metadata"));
        assert!(changed.contains_key("CanPlay"));
        assert!(invalidated.is_empty());
        assert!(changes(Some(&snapshot), &snapshot).0.is_empty());
        let mut paused = snapshot.clone();
        paused.state = State::Paused;
        let (changed, _) = changes(Some(&snapshot), &paused);
        assert_eq!(changed.keys().copied().collect::<Vec<_>>(), vec!["PlaybackStatus"]);
    }
}
