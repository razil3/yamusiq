mod cover;
mod home;
mod startup;
mod app;
mod radio;
mod links;
mod likes;
mod timing;
mod audio;
mod cli;
mod config;
mod detach;
mod i18n;
mod library;
mod local;
mod login;
mod model;
mod media;
mod mode;
mod net;
mod player;
mod service;
mod session;
mod sync;
#[cfg(test)]
mod testing;
mod ui;
mod yandex;

use std::io::{self, stdout, Write};
use std::path::PathBuf;
use std::time::Duration;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::Result;
use crossterm::{
    event::{self, Event, EnableBracketedPaste, DisableBracketedPaste},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen, SetTitle},
};
use ratatui::{backend::CrosstermBackend, Terminal};

use app::{App, ModeRequest};
use audio::AudioPlayer;
use config::Config;
use i18n::Lang;
use player::{Player, SimPlayer};
use mode::{Mode, LocalService, OfflineService};
use net::Worker;
use yandex::YandexService;

/// xterm "push/pop window title": keeps the user's own title to restore on exit.
const PUSH_TITLE: &str = "\x1b[22;0t";
const POP_TITLE: &str = "\x1b[23;0t";
const RESET_BACKGROUND: &str = "\x1b]111\x1b\\";
static BACKGROUND_CHANGED: AtomicBool = AtomicBool::new(false);

fn background_sequence(color: ratatui::style::Color) -> Option<String> {
    match color {
        ratatui::style::Color::Rgb(r, g, b) => Some(format!("\x1b]11;rgb:{r:02x}/{g:02x}/{b:02x}\x1b\\")),
        _ => None,
    }
}

fn reset_background(out: &mut impl Write, changed: &AtomicBool) -> io::Result<()> {
    if changed.swap(false, Ordering::AcqRel) { out.write_all(RESET_BACKGROUND.as_bytes())?; }
    Ok(())
}


fn restore_terminal() {
    let _ = disable_raw_mode();
    let _ = execute!(stdout(), DisableBracketedPaste, LeaveAlternateScreen, crossterm::cursor::Show);
    let _ = reset_background(&mut stdout(), &BACKGROUND_CHANGED);
    let _ = write!(stdout(), "{POP_TITLE}");
    let _ = stdout().flush();
}

/// Re-enters the alternate screen after a temporary exit (an interactive
/// sign-in), restoring raw mode, the background and the window title.
fn resume_tui(theme: app::Theme) -> Result<()> {
    enable_raw_mode()?;
    execute!(stdout(), EnterAlternateScreen, EnableBracketedPaste)?;
    if let Some(sequence) = background_sequence(theme.palette().bg) {
        BACKGROUND_CHANGED.store(true, Ordering::Release);
        write!(stdout(), "{sequence}")?;
    }
    write!(stdout(), "{PUSH_TITLE}")?;
    stdout().flush()?;
    Ok(())
}

/// A failed connection attempt, split by whether a fresh sign-in can help.
enum ConnectError {
    /// The saved key was rejected: ask for a new one.
    Auth,
    /// No usable connection: the TUI starts offline instead of exiting.
    Network(anyhow::Error),
}

/// Validates the saved key. Auth failures and network failures are separated so
/// the TUI can fall back to offline while command-line actions still report the
/// network problem.
fn classify(token: &str) -> std::result::Result<YandexService, ConnectError> {
    match YandexService::connect(token) {
        Ok(service) => Ok(service),
        Err(e) if YandexService::is_auth_error(&e) => Err(ConnectError::Auth),
        Err(e) => Err(ConnectError::Network(e)),
    }
}

fn auth_reason(lang: Lang) -> &'static str {
    match lang {
        Lang::Ru => "Сохранённый ключ больше не принимается (истёк или отозван) — нужен новый.",
        Lang::En => "The saved key is no longer accepted (expired or revoked) — a new one is needed.",
        Lang::Ja => "保存されたキーは受け付けられなくなりました（期限切れまたは取り消し）— 新しいキーが必要です。",
    }
}

/// Signs in with the saved key, or asks for one (first run, or the saved key
/// stopped working). Network problems are reported, not papered over.
fn connect(lang: Lang, force_login: bool) -> Result<YandexService> {
    if force_login {
        return login::login(lang, None);
    }
    let Some(token) = config::token() else {
        return login::login(lang, None);
    };
    eprintln!("yamusiq: подключаюсь к Яндекс Музыке…");
    match classify(&token) {
        Ok(service) => Ok(service),
        Err(ConnectError::Auth) => login::login(lang, Some(auth_reason(lang))),
        Err(ConnectError::Network(e)) => Err(e.context("нет связи с Яндекс Музыкой")),
    }
}

/// The backend name kept for the offline catalogue so a saved session still
/// restores: the session stores the account name, and reusing it lets the same
/// listener resume across an offline restart.
fn offline_name(session: Option<&session::Session>) -> String {
    session
        .map(|s| s.backend.clone())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "YANDEX".to_string())
}

/// Picks the startup mode and catalogue. Without a network the TUI starts
/// offline (saved tracks still play) instead of exiting.
fn choose_service(
    lang: Lang,
    force_login: bool,
    offline: bool,
    session: Option<&session::Session>,
) -> Result<(Mode, Box<dyn service::MusicService>)> {
    if offline {
        eprintln!("yamusiq: офлайн-режим");
        return Ok((Mode::Offline, Box::new(OfflineService::named(offline_name(session)))));
    }
    if force_login {
        return Ok((Mode::Online, Box::new(login::login(lang, None)?)));
    }
    let Some(token) = config::token() else {
        return Ok((Mode::Online, Box::new(login::login(lang, None)?)));
    };
    eprintln!("yamusiq: подключаюсь к Яндекс Музыке…");
    match classify(&token) {
        Ok(service) => Ok((Mode::Online, Box::new(service))),
        Err(ConnectError::Auth) => Ok((Mode::Online, Box::new(login::login(lang, Some(auth_reason(lang)))?))),
        Err(ConnectError::Network(_)) => {
            eprintln!("yamusiq: нет связи — офлайн-режим");
            Ok((Mode::Offline, Box::new(OfflineService::named(offline_name(session)))))
        }
    }
}

fn open_library() -> Result<library::Library> {
    let Some(root) = library::Library::default_root() else { return Ok(library::Library::disabled()) };
    if let Some(old) = library::Library::migrate_legacy(&root) {
        eprintln!("yamusiq: медиатека перенесена из {} в {}", old.display(), root.display());
    }
    library::Library::try_open(root)
}

/// The cache location and shared budget, or `None` when caching is off.
fn cache_dir(config: &Config) -> Option<library::CacheDir> {
    let capacity = config.cache_size.unwrap_or(cli::DEFAULT_CACHE_BYTES);
    library::Library::cache_root()
        .filter(|_| capacity > 0)
        .map(|root| library::CacheDir { root, capacity })
}

fn main() {
    if let Err(e) = real_main() {
        eprintln!("yamusiq: {e:#}");
        std::process::exit(1);
    }
}

fn real_main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |f: &str| args.iter().any(|a| a == f);
    // The value of `--cache-size` and `--library` are not flags of their own;
    // skip them while checking for unknown arguments, and accept the
    // `--cache-size=1GB` form.
    let mut skip_value = false;
    for a in &args {
        if std::mem::take(&mut skip_value) {
            continue;
        }
        if a == "--cache-size" || a == "--library" {
            skip_value = true;
            continue;
        }
        if a.starts_with("--cache-size=") {
            continue;
        }
        if a.starts_with("--library=") {
            continue;
        }
        if !cli::FLAGS.contains(&a.as_str()) {
            eprintln!("yamusiq: неизвестный аргумент {a}\n\n{}", cli::USAGE);
            std::process::exit(2);
        }
    }
    if skip_value {
        let missing = args.last().map(String::as_str).unwrap_or("--cache-size");
        eprintln!("yamusiq: {missing} требует значение\n\n{}", cli::USAGE);
        std::process::exit(2);
    }
    let cache_size_arg = args
        .iter()
        .find_map(|a| a.strip_prefix("--cache-size=").map(str::to_string))
        .or_else(|| args.iter().position(|a| a == "--cache-size").and_then(|i| args.get(i + 1)).cloned());
    let library_arg = args
        .iter()
        .find_map(|a| a.strip_prefix("--library=").map(str::to_string))
        .or_else(|| args.iter().position(|a| a == "--library").and_then(|i| args.get(i + 1)).cloned());
    if has("--help") || has("-h") {
        print!("{}", cli::USAGE);
        return Ok(());
    }
    if has("--version") || has("-V") {
        println!("yamusiq {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if has("--download-all") && has("--dont-download-all") {
        eprintln!("yamusiq: --download-all и --dont-download-all взаимоисключающие");
        std::process::exit(2);
    }

    let mut config = Config::load();
    let lang = config.resolve();
    if has("--logout") {
        let had = config::delete_token()?;
        println!("{}", if had { "Ключ удалён. При следующем запуске yamusiq попросит войти." } else { "Сохранённого ключа не было." });
        if std::env::var_os("YAMUSIQ_TOKEN").is_some() {
            println!("Переменная YAMUSIQ_TOKEN всё ещё задана — удалите её, чтобы выйти полностью.");
        }
        return Ok(());
    }

    // Mode switches are remembered in the config.
    if has("--download-all") || has("--dont-download-all") {
        let on = has("--download-all");
        config.auto_download = Some(on);
        config.save()?;
        eprintln!("yamusiq: режим «скачивать каждый включённый трек» {}", if on { "включён" } else { "выключен" });
    }

    // The cache budget is remembered too; the cache itself is opened below.
    if let Some(spec) = &cache_size_arg {
        let bytes = cli::parse_size(spec)?;
        config.cache_size = Some(bytes);
        config.save()?;
        eprintln!("yamusiq: предел кэша прослушанного — {}", library::human_size(bytes));
    }

    // The local music folder can be set from the CLI; validated and saved.
    if let Some(path) = &library_arg {
        let expanded = crate::local::expand(path).unwrap_or_else(|| PathBuf::from(path));
        anyhow::ensure!(
            expanded.is_dir(),
            "папка «{}» не найдена — укажите существующую директорию\n\n{}",
            path,
            cli::USAGE,
        );
        config.library = Some(path.clone());
        config.save()?;
        eprintln!("yamusiq: локальная библиотека — {path}");
    }

    // One-shot actions run without the player and exit.
    let actions = ["--remove-all-downloaded", "--download-fav", "--download-to-music"];
    if actions.iter().any(|a| has(a)) {
        let mut lib = open_library()?;
        if !lib.enabled() {
            anyhow::bail!("не удалось определить папку медиатеки");
        }
        if has("--remove-all-downloaded") {
            cli::remove_all(&mut lib, has("--yes") || has("-y"))?;
        }
        if has("--download-fav") {
            anyhow::ensure!(!has("--offline"), "--download-fav требует сеть и несовместим с --offline");
            let service = connect(lang, has("--login"))?;
            cli::download_fav(&service, &mut lib, config.quality())?;
        }
        if has("--download-to-music") {
            cli::export_to_music(&lib)?;
        }
        return Ok(());
    }

    if startup::open_terminal_if_needed(&args)? { return Ok(()); }
    let session = session::Session::load();
    // Ask before launch once the mode has been changed by hand, unless the last
    // manual change ended in a working online session.
    let ask = !has("--offline") && !has("--login") && config.mode_manual && !config.online_confirmed;
    let (mode, service) = if ask {
        (Mode::Offline, Box::new(OfflineService::named(offline_name(session.as_ref()))) as Box<dyn service::MusicService>)
    } else {
        choose_service(lang, has("--login"), has("--offline"), session.as_ref())?
    };
    let (player, problem): (Box<dyn Player>, Option<String>) = match AudioPlayer::new() {
        Ok(p) => (Box::new(p), None),
        // Browsing still works without an audio device; playback keeps time only.
        Err(e) => (Box::new(SimPlayer::default()), Some(format!("{e:#}"))),
    };
    let mut library = open_library()?;
    // Downloads run without a controlling terminal; the app retains ownership
    // and stops/reaps its children on exit.
    library.set_detached(true);
    let cache_dir = cache_dir(&config);
    let mut cache = match cache_dir.clone() {
        Some(dir) => library::Library::try_open_cache(dir.root, dir.capacity)?,
        None => library::Library::disabled(),
    };
    cache.set_detached(true);

    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        default_hook(info);
    }));

    write!(stdout(), "{PUSH_TITLE}")?;
    let result = (|| {
        enable_raw_mode()?;
        execute!(stdout(), EnterAlternateScreen, EnableBracketedPaste)?;
        if let Some(sequence) = background_sequence(config.theme().palette().bg) {
            // Default terminal background also colours terminal-owned padding
            // where OSC 11 is supported. Mark before writing so partial setup
            // failures still attempt the profile-background reset.
            BACKGROUND_CHANGED.store(true, Ordering::Release);
            write!(stdout(), "{sequence}")?;
            stdout().flush()?;
        }
        let mut terminal = Terminal::new(CrosstermBackend::new(stdout()))?;
        run(&mut terminal, Startup { service, player, library, cache, cache_dir, problem, mode, session, ask })
    })();
    restore_terminal();
    result
}

/// Everything the TUI loop needs to start, gathered to keep `run` tidy.
struct Startup {
    service: Box<dyn service::MusicService>,
    player: Box<dyn Player>,
    library: library::Library,
    cache: library::Library,
    cache_dir: Option<library::CacheDir>,
    problem: Option<String>,
    mode: Mode,
    session: Option<session::Session>,
    ask: bool,
}

fn run(terminal: &mut Terminal<CrosstermBackend<io::Stdout>>, startup: Startup) -> Result<()> {
    let Startup { service, player, library, cache, cache_dir, problem, mode, session, ask } = startup;
    let config = Config::load();
    let lang = config.resolve();
    let theme = config.theme();
    let mut offline_backend = if mode == Mode::Online {
        service.name().to_string()
    } else {
        offline_name(session.as_ref())
    };
    let mut app = App::new(service, player, lang, theme);
    app.quality_pref = config.quality();
    app.auto_download = config.auto_download.unwrap_or(false);
    app.library = library;
    app.cache = cache;
    app.local_setting = config.library.clone();
    app.local_root = local::resolve(config.library.as_deref());
    app.conn = mode;
    // Replace the service with LocalService for local-only mode.
    if matches!(mode, Mode::Local) {
        app.service = Box::new(LocalService::new());
        app.net = Worker::spawn(app.service.clone_boxed());
    }
    if let Some(session) = session {
        app.restore(session);
    }
    if mode.is_offline() && !matches!(mode, Mode::Local) {
        app.start_offline();
    } else if matches!(mode, Mode::Local) {
        app.start_local();
    } else {
        app.load_home();
    }
    if ask {
        app.open_mode_dialog(true);
    }
    let audio_available = problem.is_none();
    if let Some(problem) = problem {
        app.status = app::Status::AudioDown(problem);
    }
    let mut manual = config.mode_manual;
    let mut online_ok = config.online_confirmed;
    let mut probe: Option<std::sync::mpsc::Receiver<anyhow::Result<YandexService>>> = None;
    // A windowless AppKit pump services MediaPlayer callbacks. Do not claim
    // system playback when the audio device failed and SimPlayer is in use.
    let mut media = audio_available.then(|| media::Controls::new(cache_dir));
    let mut titled = None;
    let mut background_theme = theme;
    while !app.should_quit {
        // Closing the mode dialog cancels the online request. A late probe
        // must not reconnect after Escape or replace a newly chosen account.
        if !app.mode_dialog.as_ref().is_some_and(|dialog| dialog.probing) {
            probe = None;
        }
        if let Some(request) = app.take_mode_request() {
            probe = None;
            match request {
                ModeRequest::Offline => {
                    app.apply_mode(Mode::Offline, Box::new(OfflineService::named(offline_backend.clone())));
                    manual = true;
                    online_ok = false;
                }
                ModeRequest::Local => {
                    app.apply_mode(Mode::Local, Box::new(LocalService::new()));
                    manual = true;
                    online_ok = false;
                }
                ModeRequest::Online => match config::token() {
                    Some(token) => {
                        app.mode_probing(true);
                        let (tx, rx) = std::sync::mpsc::channel();
                        std::thread::spawn(move || { let _ = tx.send(YandexService::connect(&token)); });
                        probe = Some(rx);
                    }
                    None => app.mode_note(app.lang.t().mode_no_token),
                },
                ModeRequest::Login => {
                    // Interactive sign-in needs the real terminal: leave the TUI,
                    // run the login flow, then re-enter and redraw.
                    restore_terminal();
                    let result = login::login(lang, None);
                    resume_tui(app.theme)?;
                    terminal.clear()?;
                    match result {
                        Ok(service) => {
                            offline_backend = service::MusicService::name(&service).to_string();
                            app.apply_mode(Mode::Online, Box::new(service));
                            manual = true;
                            online_ok = true;
                        }
                        Err(e) => app.mode_note(format!("{e:#}")),
                    }
                }
            }
        }
        if let Some(rx) = probe.as_ref() {
            use std::sync::mpsc::TryRecvError;
            match rx.try_recv() {
                Ok(Ok(service)) => {
                    offline_backend = service::MusicService::name(&service).to_string();
                    app.apply_mode(Mode::Online, Box::new(service));
                    manual = true;
                    online_ok = true;
                    probe = None;
                }
                Ok(Err(_)) => { app.mode_note(app.lang.t().mode_no_network); probe = None; }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => { app.mode_note(app.lang.t().mode_no_network); probe = None; }
            }
        }
        if let Some(media) = media.as_mut() {
            for command in media.poll() { app.on_media_command(command); }
            let snapshot = app.media_snapshot();
            media.update(&snapshot);
            app.cover_preview = snapshot.track.as_ref().and_then(|track|
                media.preview().map(|preview| (track.id.clone(), preview)));
        }
        if app.theme != background_theme {
            if let Some(sequence) = background_sequence(app.theme.palette().bg) {
                BACKGROUND_CHANGED.store(true, Ordering::Release);
                write!(terminal.backend_mut(), "{sequence}")?;
                terminal.backend_mut().flush()?;
            }
            background_theme = app.theme;
        }
        // Window title follows the interface language.
        if titled != Some(app.lang) {
            execute!(terminal.backend_mut(), SetTitle(app.lang.t().window_title))?;
            titled = Some(app.lang);
        }
        terminal.draw(|frame| ui::draw(frame, &app))?;
        if event::poll(Duration::from_millis(20))? {
            match event::read()? {
                Event::Key(key) => app.on_key(key),
                Event::Paste(text) => app.on_paste(&text),
                _ => {}
            }
        }
        app.tick();
    }
    // Remember where we were; a failed write must not spoil the exit.
    let _ = app.snapshot().save();
    let mut updated = config.clone();
    updated.lang = Some(app.lang.id().into());
    updated.theme = Some(app.theme.id().into());
    updated.quality = Some(app.quality_pref.id().into());
    updated.auto_download = Some(app.auto_download);
    updated.mode = Some(app.conn.id().into());
    updated.mode_manual = manual;
    updated.online_confirmed = online_ok;
    updated.library = app.local_setting.clone();
    if updated != config {
        // Losing a preference is not worth failing the exit over.
        let _ = updated.save();
    }
    Ok(())
}

#[cfg(test)]
mod terminal_tests {
    use super::*;

    #[test]
    fn background_uses_the_same_rgb_as_the_ui() {
        assert_eq!(background_sequence(app::PALETTE.bg).unwrap(), "\x1b]11;rgb:11/11/13\x1b\\");
        assert!(background_sequence(ratatui::style::Color::Reset).is_none());
    }

    #[test]
    fn cleanup_resets_the_profile_background_only_once() {
        let changed = AtomicBool::new(true);
        let mut out = Vec::new();
        reset_background(&mut out, &changed).unwrap();
        reset_background(&mut out, &changed).unwrap();
        assert_eq!(out, RESET_BACKGROUND.as_bytes());
        assert!(!changed.load(Ordering::Acquire));
        let mut unchanged = Vec::new();
        reset_background(&mut unchanged, &AtomicBool::new(false)).unwrap();
        assert!(unchanged.is_empty(), "do not reset a background the app never changed");
    }
}

#[cfg(test)]
mod startup_tests {
    use super::*;
    use crate::app::{Focus, ListKind, PlaybackMode};

    fn session_with(backend: &str) -> session::Session {
        session::Session {
            backend: backend.to_string(),
            list: ListKind::Overview,
            entries: Vec::new(),
            selected: 0,
            playlist_parent: None,
            playlist_parent_kind: None,
            section: 0,
            focus: Focus::Nav,
            queue: Vec::new(),
            queue_pos: None,
            position_secs: 0.0,
            radio: None,
            radio_list: None,
            likes_list: None,
            likes_queue: None,
            mode: PlaybackMode::All,
            volume: 70,
        }
    }

    #[test]
    fn offline_name_defaults_and_follows_the_saved_session() {
        assert_eq!(offline_name(None), "YANDEX");
        assert_eq!(offline_name(Some(&session_with("YANDEX · tester"))), "YANDEX · tester");
    }

    #[test]
    fn offline_flag_starts_offline_without_touching_the_network() {
        let session = session_with("YANDEX · tester");
        let (mode, service) = choose_service(Lang::Ru, false, true, Some(&session)).unwrap();
        assert_eq!(mode, Mode::Offline);
        assert_eq!(service.name(), "YANDEX · tester");
        assert!(service.likes().is_err());
    }

    #[test]
    fn offline_flag_is_registered_and_documented() {
        assert!(cli::FLAGS.contains(&"--offline"));
        assert!(cli::USAGE.contains("--offline"));
    }
}
