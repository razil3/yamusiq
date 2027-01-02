//! Rendering — a restrained, palette-driven terminal player.
//!
//! Design rules: theme field and ink, brightest accent reserved for
//! whatever is live; only the two primary screens (visualiser, track table)
//! are framed, everything else is an open section (title rule, content, key
//! hints); thin line-work instead of solid blocks; sentence-case labels.

mod parts;
mod home;
mod visualizer;
mod fullscreen;
mod like_effect;

use ratatui::{
    buffer::Buffer,
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Clear, List, ListItem, ListState, Paragraph},
    Frame,
};

use crate::app::{App, Entry, Focus, Palette, Section};
use crate::i18n::{fill, Lang};
use crate::model::format_time;
use crate::player::PlayerState;

use parts::quiet;

pub fn draw(frame: &mut Frame, app: &App) {
    let p = &app.theme.palette();
    let area = frame.area();
    frame.render_widget(Block::default().style(Style::default().bg(p.bg).fg(p.text)), area);

    if app.fullscreen {
        fullscreen::draw(frame, area, app, p);
        return;
    }

    let bottom_h = match area.height {
        22.. => 3,
        _ => 0,
    };
    let gap = u16::from(area.height >= 24);
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(gap),
            Constraint::Min(8),
            Constraint::Length(bottom_h),
            Constraint::Length(1),
            Constraint::Length(footer_height(app, area.width)),
        ])
        .split(area);
    parts::header(frame, rows[0], app, p);
    draw_main(frame, rows[2], app, p);
    if bottom_h > 0 {
        draw_bottom(frame, rows[3], app, p);
    }
    draw_status(frame, rows[4], app, p);
    draw_footer(frame, rows[5], app, p);

    if app.help {
        draw_help(frame, area, app, p);
    }
    if app.link_dialog.is_some() { draw_link_dialog(frame, area, app, p); }
    if app.path_dialog.is_some() { draw_path_dialog(frame, area, app, p); }
    if app.mode_dialog.is_some() { draw_mode_dialog(frame, area, app, p); }
    if app.playlist_picker.is_some() { draw_playlist_picker(frame, area, app, p); }
    if app.playlist_dialog.is_some() { draw_playlist_dialog(frame, area, app, p); }
}

// ── primitives ───────────────────────────────────────────────────────────────

fn text_width(s: &str) -> usize {
    Span::raw(s).width()
}

fn set(buf: &mut Buffer, area: Rect, x: u16, y: u16, sym: &str, style: Style) {
    if x < area.width && y < area.height {
        buf[(area.x + x, area.y + y)].set_symbol(sym).set_style(style);
    }
}

/// Writes `s` at (x, y) inside `area`, clipped to the area.
fn set_str(buf: &mut Buffer, area: Rect, x: u16, y: u16, s: &str, style: Style) {
    if y >= area.height || x >= area.width {
        return;
    }
    let max = usize::from(area.width - x);
    buf.set_stringn(area.x + x, area.y + y, s, max, style);
}

/// "key desc · key desc" with keys picked out in light grey.
fn hint_line(hint: &str, p: &Palette) -> Line<'static> {
    let mut spans = vec![Span::raw(" ")];
    for (i, part) in hint.split(" · ").enumerate() {
        if i > 0 {
            spans.push(Span::styled(" · ", Style::default().fg(p.muted)));
        }
        let (key, desc) = part.split_once(' ').unwrap_or((part, ""));
        spans.push(Span::styled(key.to_string(), Style::default().fg(p.text).add_modifier(Modifier::BOLD)));
        if !desc.is_empty() {
            spans.push(Span::styled(format!(" {desc}"), Style::default().fg(p.muted)));
        }
    }
    spans.push(Span::raw(" "));
    Line::from(spans)
}

/// Rounded frame with the panel's key hints in the bottom border.
fn frame_block(hint: &str, focused: bool, p: &Palette) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(if focused { p.muted } else { p.line }))
        .style(Style::default().bg(p.bg))
        .title_bottom(hint_line(hint, p).right_aligned())
}

/// Open section: "● Title ──────" / content / right-aligned hints.
fn hud_panel(frame: &mut Frame, area: Rect, label: &str, hint: &str, focused: bool, p: &Palette) -> Rect {
    panel(frame, area, label, hint, focused, false, p)
}

/// Framed variant — used for the primary "screens".
fn framed_panel(frame: &mut Frame, area: Rect, label: &str, hint: &str, focused: bool, p: &Palette) -> Rect {
    panel(frame, area, label, hint, focused, true, p)
}

fn panel(frame: &mut Frame, area: Rect, label: &str, hint: &str, focused: bool, framed: bool, p: &Palette) -> Rect {
    let label = &quiet(label);
    let title_style = if focused {
        Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(p.text)
    };
    if framed {
        let block = frame_block(hint, focused, p).title(Line::from(vec![
            Span::raw(" "),
            Span::styled(if focused { "● " } else { "" }, Style::default().fg(p.accent)),
            Span::styled(label.to_string(), title_style),
            Span::raw(" "),
        ]));
        let inner = block.inner(area);
        frame.render_widget(block, area);
        return Rect { x: inner.x + 1, width: inner.width.saturating_sub(2), ..inner };
    }
    if area.height < 3 || area.width < 4 {
        return area;
    }
    let marker = if focused { "● " } else { "" };
    let used = text_width(marker) + text_width(label) + 1;
    let rule = "─".repeat(usize::from(area.width).saturating_sub(used));
    let head = Line::from(vec![
        Span::styled(marker, Style::default().fg(p.accent)),
        Span::styled(label.to_string(), title_style),
        Span::raw(" "),
        Span::styled(rule, Style::default().fg(p.line)),
    ]);
    frame.render_widget(Paragraph::new(head), Rect { height: 1, ..area });
    let foot = Rect { y: area.y + area.height - 1, height: 1, ..area };
    frame.render_widget(Paragraph::new(hint_line(hint, p)).alignment(Alignment::Right), foot);
    Rect { y: area.y + 1, height: area.height - 2, ..area }
}

// ── main grid ────────────────────────────────────────────────────────────────

fn draw_main(frame: &mut Frame, area: Rect, app: &App, p: &Palette) {
    let c = (area.width * 27 / 100).clamp(22, 38);
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Fill(1), Constraint::Length(c)])
        .spacing(3)
        .split(area);

    // Column A: the visualiser is the hero; the track table sits beneath.
    let a = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(if area.height >= 26 { 56 } else { 48 }), Constraint::Min(5)])
        .spacing(1)
        .split(cols[0]);
    visualizer::draw(frame, a[0], app, p);
    draw_list(frame, a[1], app, p);

    let t = app.lang.t();

    // Library and track card; the former meter column belongs to the music now.
    let ccol = Layout::default()
        .direction(Direction::Vertical)
        // The section nav keeps its full height; the track card below yields
        // first and cuts its tail on a short terminal.
        .constraints([Constraint::Length(app.visible_sections().len() as u16 + 2), Constraint::Min(0)])
        .spacing(1)
        .split(cols[1]);
    draw_library(frame, ccol[0], app, p);
    let inner = hud_panel(frame, ccol[1], t.lbl_info, t.hint_info, false, p);
    parts::info(frame, inner, app, p);
}

fn draw_list(frame: &mut Frame, area: Rect, app: &App, p: &Palette) {
    if app.list == crate::app::ListKind::Overview {
        home::draw(frame, area, app, p);
        return;
    }
    let t = app.lang.t();
    let focused = app.focus == Focus::List;
    let playlists = matches!(app.list, crate::app::ListKind::Playlists);
    let in_playlist = app.is_playlist_view();
    let entity_search = matches!(app.list, crate::app::ListKind::Search(_, crate::model::SearchType::Artists | crate::model::SearchType::Albums | crate::model::SearchType::Playlists));
    let hint = if playlists {
        t.hint_list_playlists
    } else if in_playlist {
        t.hint_playlist_tracks
    } else if matches!(app.list, crate::app::ListKind::Artist(_) | crate::app::ListKind::ArtistAll(_)) {
        t.hint_list_artist
    } else if entity_search {
        t.hint_list_search
    } else {
        t.hint_list
    };
    let back_hint = if app.can_back_to_search() { Some(t.hint_back_search) }
        else if app.can_back_to_likes() { Some(t.hint_back_likes) }
        else if matches!(app.list, crate::app::ListKind::Playlist(_) | crate::app::ListKind::HomePlaylist(_)) {
            Some(if app.playlist_parent_is_home() { match app.lang { Lang::Ru => "Shift+← Главная", Lang::En => "Shift+← Home", Lang::Ja => "Shift+← ホーム" } } else { t.hint_back_playlists })
        }
        else { None };
    let back_width = if let Some(back_hint) = back_hint { (text_width(back_hint) as u16 + 2).min(area.width.saturating_sub(2)) } else { 0 };
    let available = usize::from(area.width.saturating_sub(4 + back_width));
    let full = if playlists || entity_search { hint.to_string() } else if in_playlist { format!("{hint} · {}", t.hint_track_actions[1..].join(" · ")) } else { format!("{hint} · {}", t.hint_track_actions.join(" · ")) };
    let compact = if matches!(app.list, crate::app::ListKind::Artist(_) | crate::app::ListKind::ArtistAll(_)) { t.hint_artist_compact }
        else if entity_search { t.hint_list_search }
        else if playlists { t.hint_playlists_compact }
        else if in_playlist { t.hint_playlist_tracks_compact }
        else { t.hint_list_compact };
    // Keep whole key/action pairs on narrow playlist panels, rather than
    // replacing their descriptions with an unexplained row of keys.
    let mut playlist_hint = compact;
    if playlists || in_playlist {
        while text_width(playlist_hint) > available {
            playlist_hint = playlist_hint.rsplit_once(" · ").map_or("", |(prefix, _)| prefix);
        }
    }
    let mut action_hint = t.hint_action_keys;
    while text_width(action_hint) > available {
        action_hint = action_hint.rsplit_once(" · ").map_or("", |(prefix, _)| prefix);
    }
    let hint = if text_width(&full) <= available { full.as_str() }
        else if (playlists || in_playlist) && text_width(hint) <= available { hint }
        else if playlists || in_playlist { playlist_hint }
        else if text_width(compact) <= available { compact }
        else { action_hint };
    let inner = framed_panel(frame, area, &app.list_caption(), if back_hint.is_some() { "" } else { hint }, focused, p);
    if let Some(back_hint) = back_hint.filter(|_| area.height > 0) {
        // Keep back navigation on the left, with the other actions sharing
        // the same bottom border instead of occupying extra screen rows.
        let width = area.width.saturating_sub(2);
        let back = Rect::new(area.x + 1, area.y + area.height - 1, back_width, 1);
        frame.render_widget(Paragraph::new(hint_line(back_hint, p)), back);
        let rest = Rect::new(back.x + back_width, back.y, width - back_width, 1);
        frame.render_widget(Paragraph::new(hint_line(hint, p)).alignment(Alignment::Right), rest);
    }

    if app.entries.is_empty() {
        let pad = usize::from(inner.height.saturating_sub(2) / 2);
        let mut lines = vec![Line::from(""); pad];
        for s in t.empty_list {
            lines.push(Line::from(Span::styled(s, Style::default().fg(p.muted))));
        }
        frame.render_widget(Paragraph::new(lines).alignment(Alignment::Center), inner);
        return;
    }
    if inner.height < 2 {
        return;
    }

    // Quiet column header.
    let is_search = matches!(app.list, crate::app::ListKind::Search(_, _));
    let search_type = if is_search {
        if let crate::app::ListKind::Search(_, st) = &app.list { Some(*st) } else { None }
    } else { None };
    let left = format!("   №  {}", if playlists || search_type == Some(crate::model::SearchType::Playlists) { t.tbl_playlist } else if search_type == Some(crate::model::SearchType::Artists) { t.tbl_artist } else if search_type == Some(crate::model::SearchType::Albums) { t.tbl_album } else { t.tbl_track });
    let right = if playlists || matches!(search_type, Some(crate::model::SearchType::Artists | crate::model::SearchType::Albums | crate::model::SearchType::Playlists)) { String::new() } else { format!("♥  {:>5}", t.tbl_time) };
    let pad = usize::from(inner.width).saturating_sub(text_width(&left) + text_width(&right));
    let head = Line::from(Span::styled(format!("{left}{}{right}", " ".repeat(pad)), Style::default().fg(p.muted)));
    frame.render_widget(Paragraph::new(head), Rect { height: 1, ..inner });

    let width = usize::from(inner.width.saturating_sub(2));
    let playing_id = app.current_track().map(|tr| tr.id.as_str());
    // The marker follows the player, not the queue: a paused track keeps its row
    // marked but swaps ▶ for ⏸, so the list says what you are hearing right now.
    let live = app.player.state();
    let items: Vec<ListItem> = app
        .entries
        .iter()
        .enumerate()
        .map(|(i, e)| match e {
            Entry::Track(tr) => {
                let playing = Some(tr.id.as_str()) == playing_id;
                let (num, num_color) = match (playing, live) {
                    (true, PlayerState::Playing) => (" ▶  ".to_string(), p.accent),
                    (true, PlayerState::Paused) => (" ⏸  ".to_string(), p.accent),
                    (true, PlayerState::Stopped) => (format!("{:>2}  ", i + 1), p.muted),
                    (false, _) => (format!("{:>2}  ", i + 1), p.muted),
                };
                let main = format!("{} — {}", tr.artist, tr.title);
                // Saved-to-library mark right after the title; progress while saving.
                let saved = match app.library.progress(&tr.id) {
                    Some(f) => format!(" ⇣ {:.0}%", f * 100.0),
                    None if app.is_saved(tr) => " ⇣".to_string(),
                    None => String::new(),
                };
                let saving = app.library.is_downloading(&tr.id);
                let flags = format!("{}  ", if tr.liked { "♥" } else { " " });
                let dur = format_time(tr.duration());
                let used = [num.as_str(), &main, &saved, &flags, &dur].iter().map(|s| text_width(s)).sum::<usize>();
                let main_style = if playing { Style::default().fg(p.accent).add_modifier(Modifier::BOLD) } else { Style::default().fg(p.text) };
                ListItem::new(Line::from(vec![
                    Span::styled(num, Style::default().fg(num_color)),
                    Span::styled(main, main_style),
                    Span::styled(saved, Style::default().fg(if saving { p.muted } else { p.text })),
                    Span::raw(" ".repeat(width.saturating_sub(used))),
                    Span::styled(flags, Style::default().fg(p.text)),
                    Span::styled(dur, Style::default().fg(p.muted)),
                ]))
            }
            Entry::Artist(a) => {
                let line = format!("{:>2}  {} · {}", i + 1, a.name, t.tbl_artist);
                ListItem::new(Line::from(Span::styled(line, Style::default().fg(p.text))))
            }
            Entry::Album(a) => {
                let year_str = if a.year > 0 { format!(" ({})", a.year) } else { String::new() };
                let line = format!("{:>2}  {} — {}{} · {}", i + 1, a.artist, a.title, year_str, t.tbl_album);
                ListItem::new(Line::from(Span::styled(line, Style::default().fg(p.text))))
            }
            Entry::Playlist(pl) => ListItem::new(Line::from(vec![
                Span::styled(format!("{:>2}  ", i + 1), Style::default().fg(p.muted)),
                Span::styled(pl.title.clone(), Style::default().fg(p.text)),
                Span::styled(format!("  ·  {}", app.lang.tracks(pl.track_count)), Style::default().fg(p.muted)),
            ])),
        })
        .collect();
    let highlight = if focused { Style::default().bg(p.fill).add_modifier(Modifier::BOLD) } else { Style::default().add_modifier(Modifier::BOLD) };
    let mut state = ListState::default().with_selected(Some(app.selected));
    let body = Rect { y: inner.y + 1, height: inner.height - 1, ..inner };
    frame.render_stateful_widget(List::new(items).highlight_style(highlight).highlight_symbol("› "), body, &mut state);
}

fn draw_library(frame: &mut Frame, area: Rect, app: &App, p: &Palette) {
    let t = app.lang.t();
    let focused = app.focus == Focus::Nav;
    let inner = hud_panel(frame, area, t.lbl_library, t.hint_library, focused, p);
    // Hidden sections (the cache online) are omitted; the cursor maps onto the
    // displayed rows rather than the full `Section::ALL` list.
    let visible = app.visible_sections();
    let items: Vec<ListItem> = visible
        .iter()
        .map(|s| {
            let label = if app.section_available(*s) { p.text } else { p.muted };
            ListItem::new(Line::from(vec![
                Span::styled(format!("{} ", s.icon()), Style::default().fg(p.muted)),
                Span::styled(s.label(app.lang), Style::default().fg(label)),
            ]))
        })
        .collect();
    let highlight = if focused { Style::default().bg(p.fill).add_modifier(Modifier::BOLD) } else { Style::default().add_modifier(Modifier::BOLD) };
    let current = Section::ALL.get(app.section).copied();
    let selected = visible.iter().position(|s| Some(*s) == current);
    let mut state = ListState::default().with_selected(selected);
    frame.render_stateful_widget(List::new(items).highlight_style(highlight).highlight_symbol("› "), inner, &mut state);
}

// ── bottom: volume ──────────────────────────────────────────────────────────

fn draw_bottom(frame: &mut Frame, area: Rect, app: &App, p: &Palette) {
    let t = app.lang.t();
    let label = fill(t.lbl_volume, &[&app.volume.to_string()]);
    let inner = hud_panel(frame, area, &label, t.hint_volume, false, p);
    parts::thin_bar(frame.buffer_mut(), Rect { height: 1, ..inner }, f64::from(app.volume) / 100.0, p);
}

// ── status / footer / help ───────────────────────────────────────────────────

fn draw_status(frame: &mut Frame, area: Rect, app: &App, p: &Palette) {
    let t = app.lang.t();
    match &app.query {
        Some(q) => {
            let cursor = if (app.frame / 5).is_multiple_of(2) { "▏" } else { " " };
            let st = app.search_type;
            let type_label = match st {
                crate::model::SearchType::Tracks => format!("♪ {}", t.search_types[0]),
                crate::model::SearchType::Artists => format!("♫ {}", t.search_types[1]),
                crate::model::SearchType::Albums => format!("◈ {}", t.search_types[2]),
                crate::model::SearchType::Playlists => format!("▤ {}", t.search_types[3]),
            };
            let line = Line::from(vec![
                Span::styled(format!(" {} {} ", t.search_prompt, type_label), Style::default().fg(p.accent).add_modifier(Modifier::BOLD)),
                Span::styled(q.clone(), Style::default().fg(p.accent)),
                Span::styled(cursor, Style::default().fg(p.accent)),
            ]);
            // Hints must never overwrite the query or its type on narrow terminals.
            let used = (line.width().saturating_add(2)).min(usize::from(area.width)) as u16;
            let hint_area = Rect { x: area.x + used, width: area.width - used, ..area };
            let mut hint = t.hint_search;
            while text_width(hint) > usize::from(hint_area.width) {
                hint = hint.rsplit_once(" · ").map_or("", |(prefix, _)| prefix);
            }
            frame.render_widget(Paragraph::new(line), area);
            frame.render_widget(Paragraph::new(hint_line(hint, p)).alignment(Alignment::Right), hint_area);
        }
        None => {
            let line = Line::from(vec![
                Span::styled(" › ", Style::default().fg(p.muted)),
                Span::styled(app.status.text(app.lang), Style::default().fg(p.text)),
            ]);
            frame.render_widget(Paragraph::new(line), area);
        }
    }
}

fn footer_right(app: &App, p: &Palette) -> Line<'static> {
    let t = app.lang.t();
    let lang = if app.lang == Lang::Ru { "RU" } else { "EN" };
    let mut spans = Vec::new();
    if app.auto_download {
        spans.push(Span::styled(format!("{} · ", t.auto_label), Style::default().fg(p.text)));
    }
    spans.push(Span::styled(format!("{lang} · v{} ", env!("CARGO_PKG_VERSION")), Style::default().fg(p.muted)));
    Line::from(spans)
}

fn footer_height(app: &App, width: u16) -> u16 {
    let p = &app.theme.palette();
    let needed = hint_line(app.lang.t().hint_footer, p).width()
        + text_width(app.lang.t().hint_playback) + footer_right(app, p).width() + 6;
    if app.sync.is_some() || needed > usize::from(width) { 2 } else { 1 }
}

fn draw_footer(frame: &mut Frame, area: Rect, app: &App, p: &Palette) {
    if area.height == 0 { return; }
    let t = app.lang.t();
    let hints = hint_line(t.hint_footer, p);
    let hints_w = hints.width() as u16;
    let right = footer_right(app, p);
    let right_w = right.width() as u16;
    let separate = footer_height(app, area.width) > 1;
    let base = Rect { y: area.y + area.height - 1, height: 1, ..area };
    let right_area = Rect { x: area.x + area.width.saturating_sub(right_w), width: right_w.min(area.width), ..base };
    let left_area = Rect { width: hints_w.min(area.width.saturating_sub(right_area.width)), ..base };
    frame.render_widget(Paragraph::new(hints), left_area);
    frame.render_widget(Paragraph::new(right).alignment(Alignment::Right), right_area);

    // Three clear cells on each side of the centred playback controls.
    // If the groups cannot fit, give playback its own row instead of
    // overwriting the global shortcuts, language or download indicator.
    let controls = if separate {
        Rect { x: area.x + area.width.min(3), width: area.width.saturating_sub(6), height: 1, ..area }
    } else {
        Rect { x: area.x + hints_w + 3, width: area.width.saturating_sub(hints_w + right_w + 6), ..base }
    };
    let mut playback = hint_line(t.hint_playback, p);
    playback.spans.remove(0);
    playback.spans.pop();
    frame.render_widget(Paragraph::new(playback).alignment(Alignment::Center), controls);
    let area = base;

    // Sync progress lives in the gap between the hints and the language.
    let Some(sync) = &app.sync else { return };
    let gap_x = area.x + hints_w + 2;
    let gap_end = (area.x + area.width).saturating_sub(right_w + 2);
    if gap_end <= gap_x + 8 {
        return;
    }
    let gap = Rect { x: gap_x, width: gap_end - gap_x, ..area };
    let frac = sync.fraction(&app.library);
    let count = format!("⇣ {}/{} ", sync.finished_count(), sync.total);
    let pct = format!(" {:>3.0}%", frac * 100.0);
    let bar_w = usize::from(gap.width).saturating_sub(text_width(&count) + text_width(&pct)).min(32);
    let filled = (bar_w as f64 * frac).round() as usize;
    let mut spans = vec![
        Span::styled(count, Style::default().fg(p.text)),
        Span::styled("━".repeat(filled), Style::default().fg(p.accent)),
        Span::styled("─".repeat(bar_w - filled), Style::default().fg(p.line)),
        Span::styled(pct, Style::default().fg(p.text).add_modifier(Modifier::BOLD)),
    ];
    if bar_w < 6 {
        spans = vec![Span::styled(format!("⇣ {:.0}%", frac * 100.0), Style::default().fg(p.text))];
    }
    frame.render_widget(Paragraph::new(Line::from(spans)).alignment(Alignment::Center), gap);
}

fn draw_link_dialog(frame: &mut Frame, area: Rect, app: &App, p: &Palette) {
    let Some(dialog) = &app.link_dialog else { return };
    let t = app.lang.t();
    let width = area.width.min(78);
    let height = area.height.min(11);
    let popup = Rect::new(area.x + (area.width - width) / 2, area.y + (area.height - height) / 2, width, height);
    frame.render_widget(Clear, popup);
    let inner = framed_panel(frame, popup, t.link_title, t.link_hint, true, p);
    let input_width = usize::from(inner.width.saturating_sub(2));
    let input: String = dialog.input.chars().rev().take(input_width).collect::<Vec<_>>().into_iter().rev().collect();
    let mut lines = vec![
        Line::from(""),
        Line::from(Span::styled(t.link_prompt, Style::default().fg(p.text))),
        Line::from(Span::styled(format!("> {input}▏"), Style::default().fg(p.accent))),
        Line::from(""),
    ];
    if dialog.loading { lines.push(Line::from(Span::styled(t.buffering, Style::default().fg(p.muted)))); }
    if let Some(error) = &dialog.error { lines.push(Line::from(Span::styled(error.clone(), Style::default().fg(p.text)))); }
    frame.render_widget(Paragraph::new(lines).wrap(ratatui::widgets::Wrap { trim: false }), inner);
}

fn draw_playlist_picker(frame: &mut Frame, area: Rect, app: &App, p: &Palette) {
    let Some(picker) = &app.playlist_picker else { return };
    let t = app.lang.t();
    let width = area.width.min(78);
    let height = area.height.min(18);
    let popup = Rect::new(area.x + (area.width - width) / 2, area.y + (area.height - height) / 2, width, height);
    frame.render_widget(Clear, popup);
    let inner = framed_panel(frame, popup, t.playlist_picker_title, t.playlist_picker_hint, true, p);
    let rows = Layout::vertical([
        Constraint::Length(2), Constraint::Length(u16::from(picker.busy)),
        Constraint::Min(0), Constraint::Length(if picker.error.is_some() { 3 } else { 0 }),
    ]).split(inner);
    frame.render_widget(Paragraph::new(format!("{} — {}", picker.track.artist, picker.track.title)), rows[0]);
    if picker.busy { frame.render_widget(Paragraph::new(t.buffering), rows[1]); }
    if picker.playlists.is_empty() && !picker.busy {
        frame.render_widget(Paragraph::new(t.playlist_picker_empty), rows[2]);
    } else {
        let items: Vec<ListItem> = picker.playlists.iter().map(|playlist|
            ListItem::new(format!("{} · {}", playlist.title, app.lang.tracks(playlist.track_count)))
        ).collect();
        let list = List::new(items).highlight_symbol("› ").highlight_style(Style::default().fg(p.accent).add_modifier(Modifier::BOLD));
        let mut state = ListState::default().with_selected(Some(picker.selected));
        frame.render_stateful_widget(list, rows[2], &mut state);
    }
    if let Some(error) = &picker.error {
        frame.render_widget(Paragraph::new(error.as_str()).wrap(ratatui::widgets::Wrap { trim: false }), rows[3]);
    }
}

fn draw_playlist_dialog(frame: &mut Frame, area: Rect, app: &App, p: &Palette) {
    let Some(dialog) = &app.playlist_dialog else { return };
    let t = app.lang.t();
    let width = area.width.min(56);
    let height = area.height.min(8);
    let popup = Rect::new(area.x + (area.width - width) / 2, area.y + (area.height - height) / 2, width, height);
    frame.render_widget(Clear, popup);
    let inner = framed_panel(frame, popup, t.playlist_create_title, t.playlist_create_hint, true, p);
    let input_width = usize::from(inner.width.saturating_sub(2));
    let input: String = dialog.input.chars().rev().take(input_width).collect::<Vec<_>>().into_iter().rev().collect();
    let mut lines = vec![
        Line::from(""),
        Line::from(Span::styled(t.playlist_create_title, Style::default().fg(p.text))),
        Line::from(Span::styled(format!("> {input}▏"), Style::default().fg(p.accent))),
        Line::from(""),
    ];
    if let Some(error) = &dialog.error { lines.push(Line::from(Span::styled(error.clone(), Style::default().fg(p.text)))); }
    frame.render_widget(Paragraph::new(lines).wrap(ratatui::widgets::Wrap { trim: false }), inner);
}

fn draw_path_dialog(frame: &mut Frame, area: Rect, app: &App, p: &Palette) {
    let Some(dialog) = &app.path_dialog else { return };
    let t = app.lang.t();
    let width = area.width.min(78);
    let height = area.height.min(11);
    let popup = Rect::new(area.x + (area.width - width) / 2, area.y + (area.height - height) / 2, width, height);
    frame.render_widget(Clear, popup);
    let inner = framed_panel(frame, popup, t.path_title, t.path_hint, true, p);
    let input_width = usize::from(inner.width.saturating_sub(2));
    let input: String = dialog.input.chars().rev().take(input_width).collect::<Vec<_>>().into_iter().rev().collect();
    let mut lines = vec![
        Line::from(""),
        Line::from(Span::styled(t.path_prompt, Style::default().fg(p.text))),
        Line::from(Span::styled(format!("> {input}▏"), Style::default().fg(p.accent))),
        Line::from(""),
    ];
    // Show numbered suggestions.
    for (i, suggestion) in dialog.suggestions.iter().enumerate() {
        let num = i + 1;
        let style = if dialog.selected_suggestion == Some(i) {
            Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(p.muted)
        };
        lines.push(Line::from(Span::styled(format!("  {num}. {suggestion}"), style)));
    }
    if let Some(error) = &dialog.error { lines.push(Line::from(Span::styled(error.clone(), Style::default().fg(p.text)))); }
    frame.render_widget(Paragraph::new(lines).wrap(ratatui::widgets::Wrap { trim: false }), inner);
}

fn draw_mode_dialog(frame: &mut Frame, area: Rect, app: &App, p: &Palette) {
    let Some(dialog) = &app.mode_dialog else { return };
    let t = app.lang.t();
    let w = area.width.min(64);
    let h = area.height.min(11);
    let popup = Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h };
    frame.render_widget(Clear, popup);
    let inner = framed_panel(frame, popup, t.mode_title, t.mode_hint, true, p);
    let mut lines = vec![
        Line::from(Span::styled(fill(t.mode_now, &[t.mode_names[app.conn.index()]]), Style::default().fg(p.muted))),
        Line::from(""),
    ];
    for (i, action) in t.mode_actions.iter().enumerate() {
        let marker = if i == dialog.selected { "› " } else { "  " };
        let style = if i == dialog.selected {
            Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(p.text)
        };
        lines.push(Line::from(Span::styled(format!("{marker}{action}"), style)));
    }
    if dialog.probing {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(t.mode_probing, Style::default().fg(p.muted))));
    } else if let Some(note) = &dialog.note {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(note.clone(), Style::default().fg(p.text))));
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_help(frame: &mut Frame, area: Rect, app: &App, p: &Palette) {
    let t = app.lang.t();
    let w = area.width.min(104);
    let h = area.height.saturating_sub(u16::from(area.height > 8) * 2);
    let popup = Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h };
    frame.render_widget(Clear, popup);
    let title = format!("{} · {}/{}", quiet(t.lbl_help), app.help_scroll + 1, t.help.len());
    let inner = framed_panel(frame, popup, &title, t.hint_help, true, p);
    let key_w = t.help.iter().map(|(k, _)| text_width(k)).max().unwrap_or(0)
        .min(usize::from(inner.width) / 3);
    let desc_max = usize::from(inner.width).saturating_sub(key_w + 2);
    let mut lines = Vec::new();
    // Scroll by entries rather than terminal rows: every wrapped description
    // remains reachable, even after resizing or changing the UI language.
    for (i, (key, desc)) in t.help.iter().enumerate().skip(app.help_scroll) {
        if key.is_empty() {
            if i != app.help_scroll { lines.push(Line::from("")); }
            for row in wrap_text(desc, usize::from(inner.width)) {
                lines.push(Line::from(Span::styled(row, Style::default().fg(p.accent).add_modifier(Modifier::BOLD))));
            }
            continue;
        }
        if inner.width < 36 {
            lines.push(Line::from(Span::styled(*key, Style::default().fg(p.accent).add_modifier(Modifier::BOLD))));
            for row in wrap_text(desc, usize::from(inner.width)) {
                lines.push(Line::from(Span::styled(row, Style::default().fg(p.text))));
            }
        } else {
            let keys = wrap_text(key, key_w);
            let descriptions = wrap_text(desc, desc_max);
            for row in 0..keys.len().max(descriptions.len()) {
                let key = keys.get(row).map_or("", String::as_str);
                let padding = " ".repeat(key_w.saturating_sub(text_width(key)) + 2);
                lines.push(Line::from(vec![
                    Span::styled(format!("{key}{padding}"), Style::default().fg(p.accent).add_modifier(Modifier::BOLD)),
                    Span::styled(descriptions.get(row).cloned().unwrap_or_default(), Style::default().fg(p.text)),
                ]));
            }
        }
    }
    frame.render_widget(Paragraph::new(lines).style(Style::default().bg(p.bg)), inner);
}

/// Wrap `text` into lines of at most `max_width` display columns.
fn wrap_text(text: &str, max_width: usize) -> Vec<String> {
    if max_width == 0 {
        return vec![String::new()];
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut current_width = 0;
    for word in text.split(' ') {
        let word_width = text_width(word);
        if current.is_empty() {
            current.push_str(word);
            current_width = word_width;
        } else if current_width + 1 + word_width <= max_width {
            current.push(' ');
            current.push_str(word);
            current_width += 1 + word_width;
        } else {
            lines.push(current);
            current = word.to_string();
            current_width = word_width;
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::{backend::TestBackend, Terminal};

    use super::draw;
    use crate::app::{App, PALETTE, Theme};
    use crate::i18n::Lang;
    use crate::player::SimPlayer;
    use crate::testing::FakeService;

    fn app() -> App {
        App::new(Box::new(FakeService::default()), Box::new(SimPlayer::default()), Lang::Ru, Theme::Graphite)
    }

    fn term(app: &App, w: u16, h: u16) -> Terminal<TestBackend> {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| draw(f, app)).unwrap();
        term
    }

    fn render(app: &App, w: u16, h: u16) -> String {
        term(app, w, h).backend().buffer().content().iter().map(|c| c.symbol()).collect()
    }

    #[test]
    fn fullscreen_artwork_lyrics_and_controls_render_in_all_themes() {
        let preview = crate::cover::decode(include_bytes!("../../assets/macos/AppIcon.png")).unwrap();
        let braille = |ch: char| ('\u{2801}'..='\u{28ff}').contains(&ch);
        for theme in Theme::ALL {
            let mut a = playing_at(37);
            a.theme = theme;
            a.fullscreen = true;
            a.visualizer = false;
            a.show_lyrics = false;
            a.queue[a.queue_pos.unwrap()].liked = true;
            a.cover_preview = Some((a.current_track().unwrap().id.clone(), preview.clone()));
            for lang in [Lang::Ru, Lang::En, Lang::Ja] {
                a.lang = lang;
                let screen = render(&a, 130, 40);
                assert!(screen.contains("Static Bloom - Neon Harbor ♥"));
                assert!(screen.contains("0:37") && screen.contains("Esc / F"));
                assert!(screen.chars().any(braille), "large cover must be visible");
                assert!(!screen.contains("y a m u s i q"));
                assert!(!screen.contains(super::quiet(lang.t().lbl_library).as_str()));
                assert!(!screen.contains(super::quiet(lang.t().lbl_visualizer).as_str()));
                a.show_lyrics = true;
                let terminal = term(&a, 130, 40);
                let buf = terminal.backend().buffer();
                let right: String = (0..32).flat_map(|y| (66..130).map(move |x| (x, y)))
                    .map(|xy| buf[xy].symbol()).collect();
                assert!(right.contains("light") || right.contains("Static Bloom"), "lyrics or title in right half: {right}");
                let left_has_cover = (0..32).any(|y| (0..64).any(|x| buf[(x,y)].symbol().chars().any(braille)));
                assert!(left_has_cover);
                a.show_lyrics = false;
                for (w,h) in [(0,0),(1,1),(8,4),(20,6),(40,12),(80,24)] {
                    let _ = render(&a,w,h);
                }
            }
            a.cover_preview = None;
            a.visualizer = false;
            assert!(!render(&a,130,40).chars().any(braille));
            a.visualizer = true;
            assert!(render(&a,130,40).chars().any(braille));
        }
    }

    #[test]
    fn fullscreen_like_feedback_restores_waves_and_keeps_controls_readable() {
        use std::time::Instant;
        for theme in Theme::ALL {
            let mut a = playing_at(37);
            a.theme = theme;
            a.fullscreen = true;
            a.show_lyrics = false;
            a.wave = Some((0..256).map(|i| (i as f32 * 0.1).sin() * 0.3).collect());
            a.wave_history = std::collections::VecDeque::from(vec![vec![0.1;256],vec![-0.1;256],vec![0.2;256]]);
            let p = theme.palette();
            let ordinary = render(&a,130,40);
            let terminal = term(&a,130,40);
            assert!(terminal.backend().buffer().content().iter().any(|c| c.fg == p.accent && c.symbol().chars().any(|ch| ('\u{2801}'..='\u{28ff}').contains(&ch))));
            let id = a.current_track().unwrap().id.clone();
            a.queue[a.queue_pos.unwrap()].liked = true;
            a.like_effect = Some((id,Instant::now()-Duration::from_secs(3)));
            let hearts = render(&a,130,40);
            assert_ne!(ordinary, hearts);
            assert!(hearts.contains("Static Bloom - Neon Harbor ♥"));
            assert!(hearts.contains("Esc / F"));
            for (w,h) in [(1,1),(20,6),(40,12),(80,24)] { let _ = render(&a,w,h); }
            a.like_effect.as_mut().unwrap().1 -= Duration::from_secs(8);
            assert!(a.like_effect_elapsed().is_none());
            a.visualizer = false;
            let screen = render(&a,130,40);
            assert!(!screen.chars().any(|ch| ('\u{2801}'..='\u{28ff}').contains(&ch)));
        }
    }

    #[test]
    fn normal_visualizer_renders_like_hearts_in_every_theme() {
        for theme in Theme::ALL {
            let mut a = playing_at(37);
            a.theme = theme;
            a.show_lyrics = false;
            a.queue[a.queue_pos.unwrap()].liked = true;
            let ordinary = render(&a, 130, 40);
            a.like_effect = Some((a.current_track().unwrap().id.clone(), std::time::Instant::now() - Duration::from_secs(3)));
            assert!(a.like_effect_elapsed().is_some());
            assert_ne!(ordinary, render(&a, 130, 40));
            a.fullscreen = true;
            assert!(a.like_effect_elapsed().is_some(), "switching modes preserves the transition");
        }
    }

    #[test]
    fn fullscreen_hints_are_visible_muted_and_wrap_on_narrow_screens() {
        let mut a = playing_at(37);
        a.fullscreen = true;
        for lang in [Lang::Ru, Lang::En, Lang::Ja] {
            a.lang = lang;
            for (w, h) in [(80, 24), (130, 40), (200, 60)] {
                let terminal = term(&a, w, h);
                let buf = terminal.backend().buffer();
                let footer: String = (h - h / 3..h).flat_map(|y| (0..w).map(move |x| (x, y)))
                    .map(|xy| buf[xy].symbol()).collect();
                for key in ["Space", "L", "←/→", "Shift+←/→", "b/n", "+/−", "v", "y", "Ctrl+C", "Esc / F"] {
                    assert!(footer.contains(key), "missing {key} in {lang:?} at {w}: {footer}");
                }
                assert!(!footer.split_whitespace().any(|word| word == "q" || word == "i"));
                assert_eq!(buf[(w / 2, h - 1)].fg, a.theme.palette().muted);
            }
        }
    }

    #[test]
    fn grouped_help_is_reachable_in_all_languages_and_removed_panels_stay_gone() {
        let mut a = app();
        for lang in [Lang::Ru, Lang::En, Lang::Ja] {
            a.lang = lang;
            let normal = render(&a,160,50);
            for obsolete in ["Частоты", "Frequencies", "周波数", "Избранное: 0%", "Liked: 0%", "Сохранено: 0%"] {
                assert!(!normal.contains(obsolete), "removed panel: {obsolete}");
            }
            a.help = true;
            for (i,(key,desc)) in lang.t().help.iter().enumerate() {
                a.help_scroll = i;
                let screen = render(&a,130,40);
                if key.is_empty() { assert!(screen.replace(' ', "").contains(&desc.replace(' ', "")), "missing section {desc}"); }
                else { assert!(screen.contains(key), "missing key {key}"); }
            }
            for (w,h) in [(1,1),(20,6),(40,12),(80,24)] { let _ = render(&a,w,h); }
            a.help = false;
        }
    }

    #[test]
    fn themes_color_every_screen_without_graphite_leaking() {
        let preview = crate::cover::decode(include_bytes!("../../assets/macos/AppIcon.png")).unwrap();
        for theme in Theme::ALL {
            let mut a = playing_at(37);
            a.theme = theme;
            a.cover_preview = Some((a.current_track().unwrap().id.clone(), preview.clone()));
            let p = theme.palette();
            for help in [false, true] {
                a.help = help;
                for (w, h) in [(1, 1), (40, 12), (130, 40), (200, 60)] {
                    let terminal = term(&a, w, h);
                    if theme != Theme::Graphite {
                        for cell in terminal.backend().buffer().content() {
                            assert_ne!(cell.fg, PALETTE.accent, "{theme:?} has white ink");
                            assert_ne!(cell.bg, PALETTE.bg, "{theme:?} has graphite background");
                        }
                    }
                }
            }
            a.help = false;
            assert_eq!(term(&a, 130, 40).backend().buffer()[(0, 0)].bg, p.bg);
            a.load_home();
            settle(&mut a);
            for i in 0..3 { a.home.set_preview(i, preview.clone()); }
            let terminal = term(&a, 160, 50);
            if theme != Theme::Graphite {
                assert!(terminal.backend().buffer().content().iter().all(|c| c.bg == p.bg || c.bg == p.fill));
            }
        }
    }

    #[test]
    fn search_prompt_shows_localized_type_and_keeps_query_clear_of_hints() {
        use crate::model::SearchType;
        let mut a = app();
        a.query = Some("test".into());
        for lang in [Lang::Ru, Lang::En, Lang::Ja] {
            a.lang = lang;
            for (i, st) in [SearchType::Tracks, SearchType::Artists, SearchType::Albums, SearchType::Playlists].into_iter().enumerate() {
                a.search_type = st;
                let label = lang.t().search_types[i];
                for width in [60, 80, 120, 160] {
                    let screen = render(&a, width, 40);
                    // TestBackend retains a blank continuation cell after wide glyphs.
                    let expected: String = format!("{label} test").chars().map(|c| {
                        format!("{c}{}", " ".repeat(super::text_width(&c.to_string()).saturating_sub(1)))
                    }).collect();
                    assert!(screen.contains(&expected), "{lang:?} {st:?} at {width}");
                }
                assert!(render(&a, 160, 40).contains("Ctrl+T"));
                for width in [0, 1, 20, 30] { let _ = render(&a, width, 10); }
            }
        }
    }

    #[test]
    fn search_headers_match_entities_and_tracks_keep_duration_column() {
        use crate::app::{Entry, ListKind};
        use crate::model::SearchType;
        use crate::service::MusicService;
        let mut a = app();
        a.lang = Lang::En;
        let track = FakeService::default().likes().unwrap().remove(0);
        for st in [SearchType::Tracks, SearchType::Artists, SearchType::Albums, SearchType::Playlists] {
            a.list = ListKind::Search("query".into(), st);
            a.entries = vec![match st {
                SearchType::Tracks => Entry::Track(track.clone()),
                SearchType::Artists => Entry::Artist(crate::model::Artist { id: "3".into(), name: "Artist name".into(), cover_uri: None }),
                SearchType::Albums => Entry::Album(crate::model::Album { id: "4".into(), title: "Album name".into(), artist: "Artist name".into(), year: 2026, track_count: 2, cover_uri: None }),
                SearchType::Playlists => Entry::Playlist(crate::model::Playlist { id: "1:5".into(), title: "Playlist name".into(), track_count: 2 }),
            }];
            let t = a.lang.t();
            let label = match st {
                SearchType::Tracks => t.tbl_track, SearchType::Artists => t.tbl_artist,
                SearchType::Albums => t.tbl_album, SearchType::Playlists => t.tbl_playlist,
            };
            let screen = render(&a, 120, 40);
            assert!(screen.contains(label), "missing header for {st:?}");
            assert_eq!(screen.contains(t.tbl_time), st == SearchType::Tracks);
            for (w, h) in [(1, 1), (30, 10), (80, 24)] { let _ = render(&a, w, h); }
        }
    }

    fn press(app: &mut App, code: KeyCode) {
        app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    /// Presses a key that starts a catalogue request, then settles: the worker
    /// answers off-thread and the UI only collects it on a tick.
    fn press_wait(app: &mut App, code: KeyCode) {
        press(app, code);
        settle(app);
    }

    fn settle(app: &mut App) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while app.net.is_busy() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(2));
            app.tick();
        }
        app.tick();
    }

    #[test]
    fn loading_stream_renders_buffering_and_keeps_keyboard_working() {
        let fake = FakeService::parked();
        let gate = fake.gate();
        let mut a = App::new(Box::new(fake), Box::new(SimPlayer::default()), Lang::Ru, Theme::Graphite);
        press_wait(&mut a, KeyCode::Char('w'));
        gate.hold();
        press(&mut a, KeyCode::Enter);
        assert!(a.net.loading_stream());
        for _ in 0..5 {
            a.tick();
            assert!(render(&a, 130, 40).contains("буферизация"));
        }
        press(&mut a, KeyCode::Char('-'));
        assert_eq!(a.volume, 65);
        press(&mut a, KeyCode::Char('i'));
        assert!(render(&a, 130, 40).contains("buffering"));
        gate.release();
        settle(&mut a);
        assert!(!a.net.loading_stream());
    }

    /// Play "Static Bloom" (synced lyrics) and jump to `secs`.
    fn playing_at(secs: u64) -> App {
        let mut a = app();
        press_wait(&mut a, KeyCode::Char('w'));
        press_wait(&mut a, KeyCode::Enter);
        a.player.seek(Duration::from_secs(secs));
        for _ in 0..40 {
            a.tick();
        }
        a
    }

    #[test]
    fn focus_dot_moves_between_library_and_track_list() {
        let mut a = app();
        press_wait(&mut a, KeyCode::Char('l'));
        for lang in [Lang::Ru, Lang::En] {
            a.lang = lang;
            let list = super::quiet(&a.list.title(lang));
            let library = super::quiet(lang.t().lbl_library);
            a.focus = crate::app::Focus::List;
            let active = render(&a, 130, 40);
            assert!(active.contains(&format!("● {list}")));
            assert!(!active.contains(&format!("● {library}")));
            press(&mut a, KeyCode::Tab);
            let inactive = render(&a, 130, 40);
            assert!(inactive.contains(&format!("● {library}")));
            assert!(!inactive.contains(&format!("● {list}")));
            press(&mut a, KeyCode::Tab);
            assert!(render(&a, 130, 40).contains(&format!("● {list}")));
        }
    }

    #[test]
    fn favourites_title_distinguishes_loaded_rows_from_the_total() {
        let fake = FakeService::default().with_liked_tracks(350);
        let mut a = App::new(Box::new(fake), Box::new(SimPlayer::default()), Lang::Ru, Theme::Graphite);
        press_wait(&mut a, KeyCode::Char('l'));
        for lang in [Lang::Ru, Lang::En] {
            a.lang = lang;
            assert!(render(&a, 160, 40).contains("100/350"));
        }
    }

    #[test]
    fn track_action_shortcuts_share_the_list_bottom_border() {
        let mut a = app();
        press_wait(&mut a, KeyCode::Char('l'));
        for lang in [Lang::Ru, Lang::En] {
            a.lang = lang;
            for width in [30, 56, 120] {
                let area = ratatui::layout::Rect::new(2, 2, width, 16);
                let mut term = Terminal::new(TestBackend::new(width + 4, 20)).unwrap();
                term.draw(|f| super::draw_list(f, area, &a, &PALETTE)).unwrap();
                let buf = term.backend().buffer();
                let y = area.y + area.height - 1;
                assert_eq!(buf[(area.x, y)].symbol(), "╰");
                assert_eq!(buf[(area.x + width - 1, y)].symbol(), "╯");
                let footer: String = (area.x..area.x + width).map(|x| buf[(x, y)].symbol()).collect();
                assert!(footer.contains(lang.t().hint_track_actions[0]), "missing labeled playlist action at width {width}: {footer}");
                if width == 120 {
                    for hint in lang.t().hint_track_actions { assert!(footer.contains(hint), "missing {hint}"); }
                }
                let below: String = (area.x..area.x + width).map(|x| buf[(x, y + 1)].symbol()).collect();
                assert!(!below.contains('W'), "no extra shortcut row below the frame");
            }
        }
    }

    #[test]
    fn shared_link_modal_is_bilingual_and_survives_small_terminals() {
        let mut a = app();
        press(&mut a, KeyCode::Char('O'));
        a.on_paste("https://music.yandex.ru/track/123");
        for lang in [Lang::Ru, Lang::En] {
            a.lang = lang;
            let screen = render(&a, 130, 40);
            assert!(screen.contains(lang.t().link_title));
            assert!(screen.contains("https://music.yandex.ru/track/123"));
            assert!(screen.contains(lang.t().link_hint));
            for (w, h) in [(1, 1), (10, 5), (40, 12)] { render(&a, w, h); }
        }
    }

    #[test]
    fn playlist_picker_is_localized_and_survives_tiny_terminals() {
        let mut a = app();
        press_wait(&mut a, KeyCode::Char('l'));
        a.focus = crate::app::Focus::List;
        press_wait(&mut a, KeyCode::Char('P'));
        for lang in [Lang::Ru, Lang::En, Lang::Ja] {
            a.lang = lang;
            let screen = render(&a, 130, 40);
            let visible: String = screen.chars().filter(|c| !c.is_whitespace()).collect();
            let title: String = lang.t().playlist_picker_title.chars().filter(|c| !c.is_whitespace()).collect();
            assert!(visible.contains(&title));
            assert!(screen.contains("N"));
            for (w, h) in [(1, 1), (10, 5), (40, 12)] { render(&a, w, h); }
        }
    }

    #[test]
    fn playlist_border_hints_keep_action_labels_at_different_widths() {
        let mut a = app();
        for lang in [Lang::Ru, Lang::En, Lang::Ja] {
            a.lang = lang;
            for (list, compact) in [
                (crate::app::ListKind::Playlists, lang.t().hint_playlists_compact),
                (crate::app::ListKind::Playlist("test".into()), lang.t().hint_playlist_tracks_compact),
            ] {
                a.list = list;
                for width in [60, 80, 140] {
                    let mut terminal = Terminal::new(TestBackend::new(width, 14)).unwrap();
                    terminal.draw(|frame| super::draw_list(frame, frame.area(), &a, &PALETTE)).unwrap();
                    let buffer = terminal.backend().buffer();
                    let border: String = (0..width).map(|x| buffer[(x, 13)].symbol()).collect();
                    let action = compact.split(" · ").next().unwrap();
                    // Wide Japanese glyphs occupy a trailing blank buffer cell.
                    let visible: String = border.chars().filter(|c| !c.is_whitespace()).collect();
                    let expected: String = action.chars().filter(|c| !c.is_whitespace()).collect();
                    assert!(visible.contains(&expected), "missing labeled action {action:?}: {border}");
                    assert!(!border.contains("↑↓ · ⏎"), "unlabeled keys: {border}");
                }
            }
        }
    }

    #[test]
    fn playlist_back_hint_is_on_the_bottom_left_in_both_languages() {
        let mut a = app();
        press_wait(&mut a, KeyCode::Char('p'));
        press_wait(&mut a, KeyCode::Enter);
        for lang in [Lang::Ru, Lang::En] {
            a.lang = lang;
            for width in [24, 40, 80] {
                let mut term = Terminal::new(TestBackend::new(width + 6, 18)).unwrap();
                let area = ratatui::layout::Rect::new(3, 2, width, 14);
                term.draw(|f| super::draw_list(f, area, &a, &PALETTE)).unwrap();
                let buf = term.backend().buffer();
                let text = lang.t().hint_back_playlists;
                let x = area.x + 2;
                let row = (area.y..area.y + area.height).find(|&y| {
                    (x..x + super::text_width(text) as u16).map(|x| buf[(x, y)].symbol()).collect::<String>() == text
                }).expect("left-aligned back hint on the list's bottom border");
                assert_eq!(buf[(area.x, row)].symbol(), "╰", "back hint shares the bottom border");
            }
            a.list = crate::app::ListKind::Likes;
            assert!(!render(&a, 130, 40).contains(lang.t().hint_back_playlists));
            a.list = crate::app::ListKind::Playlist("test".into());
        }
    }

    #[test]
    fn artist_back_hint_only_appears_for_a_likes_origin() {
        let mut a = app();
        press_wait(&mut a, KeyCode::Char('l'));
        press_wait(&mut a, KeyCode::Char('s'));
        for lang in [Lang::Ru, Lang::En] {
            a.lang = lang;
            let mut term = Terminal::new(TestBackend::new(86, 18)).unwrap();
            let area = ratatui::layout::Rect::new(3, 2, 80, 14);
            term.draw(|f| super::draw_list(f, area, &a, &PALETTE)).unwrap();
            let buf = term.backend().buffer();
            let border: String = (area.x..area.x + area.width)
                .map(|x| buf[(x, area.y + area.height - 1)].symbol()).collect();
            assert!(border.contains(lang.t().hint_back_likes));
        }
        a.on_key(KeyEvent::new(KeyCode::Left, KeyModifiers::SHIFT));
        assert!(!render(&a, 130, 40).contains(a.lang.t().hint_back_likes));
        press_wait(&mut a, KeyCode::Char('p'));
        press_wait(&mut a, KeyCode::Char('s'));
        assert!(!render(&a, 130, 40).contains(a.lang.t().hint_back_likes));
    }

    #[test]
    fn loop_modes_have_distinct_visible_labels() {
        let mut a = playing_at(10);
        for lang in [Lang::Ru, Lang::En] {
            a.lang = lang;
            for mode in [crate::app::PlaybackMode::All, crate::app::PlaybackMode::Repeat, crate::app::PlaybackMode::PlaylistLoop] {
                a.mode = mode;
                assert!(render(&a, 180, 45).contains(mode.label(lang)), "missing mode label: {}", mode.label(lang));
            }
        }
    }

    #[test]
    fn renders_every_section_in_russian_and_english() {
        let mut a = app();
        let idle = render(&a, 130, 40);
        for needle in [
            "Визуализатор", "Данные трека", "Библиотека",
            "Громкость: 70%", "нет сигнала", "Ничего не играет", "y a m u s i q", "▄█████▄", "справка", "╭",
        ] {
            assert!(idle.contains(needle), "missing {needle:?}");
        }
        press_wait(&mut a, KeyCode::Char('w'));
        press_wait(&mut a, KeyCode::Enter);
        let screen = render(&a, 130, 40);
        for needle in ["Играет", "Static Bloom", "Моя волна", "ИСПОЛНИТЕЛЬ — ТРЕК", "буферизация", "Альбом"] {
            assert!(screen.contains(needle), "missing {needle:?}");
        }
        press(&mut a, KeyCode::Char('?'));
        assert!(render(&a, 130, 40).contains("перемотка на 5 секунд"));
        press(&mut a, KeyCode::Esc);
        press(&mut a, KeyCode::Char('i'));
        let en = render(&a, 130, 40);
        assert!(en.contains("Library") && en.contains("Playing") && en.contains("Visualizer"));
    }

    #[test]
    fn cache_section_is_drawn_only_offline() {
        let mut a = app();
        assert!(!render(&a, 130, 40).contains("Кэш"), "the cache is hidden online");
        a.conn = crate::mode::Mode::Offline;
        assert!(render(&a, 130, 40).contains("Кэш"), "the cache is listed offline");
        assert!(render(&a, 80, 24).contains("Кэш"), "the cache is listed on a small terminal");
    }

    #[test]
    fn header_shows_current_track_icon_title_and_progress_in_three_rows() {
        let mut a = playing_at(42);
        press_wait(&mut a, KeyCode::Char('l'));
        let row = |a: &App, y| {
            let term = term(a, 130, 40);
            let buf = term.backend().buffer();
            (0..130).map(|x| buf[(x, y)].symbol()).collect::<String>()
        };
        assert!(row(&a, 0).contains('▶'));
        assert!(row(&a, 1).contains("Static Bloom"), "header follows playback, not list selection");
        assert!(row(&a, 1).contains("Static Bloom - Neon Harbor"));
        let progress = row(&a, 2);
        assert!(progress.contains("0:42"));
        assert!(progress.contains("3:07"));
        assert!(progress.contains('━') && progress.contains('─'));
        assert!(!render(&a, 130, 40).contains("Прогресс трека"), "bottom progress block is removed");
        press(&mut a, KeyCode::Char(' '));
        assert!(row(&a, 0).contains('⏸'));
        assert!(!row(&a, 0).contains('▶'));
        a.queue[a.queue_pos.unwrap()].title = "Очень длинное название песни ".repeat(20);
        assert!(row(&a, 1).contains('…'));
        assert!(row(&a, 0).contains("Пауза"), "right-hand summary stays visible");
        assert!(row(&a, 0).contains("y a m u s i q"), "brand stays visible");
    }

    #[test]
    fn unknown_duration_header_preserves_elapsed_time() {
        let mut a = playing_at(42);
        a.queue[a.queue_pos.unwrap()].duration_secs = 0;
        let term = term(&a, 130, 40);
        let buffer = term.backend().buffer();
        let progress: String = (0..130).map(|x| buffer[(x, 2)].symbol()).collect();
        assert!(progress.contains("0:42"), "centre header keeps elapsed time: {progress}");
        let summary: String = (0..130).map(|x| buffer[(x, 1)].symbol()).collect();
        assert!(summary.contains("0:42 / 0:00"), "summary keeps elapsed time: {summary}");
        assert!(!progress.contains('━'), "unknown duration has no made-up progress");
    }

    #[test]
    fn visualizer_centres_track_title_without_lyrics_but_not_when_hidden() {
        let mut a = playing_at(10);
        for width in [30, 80] {
            for height in [12, 21] {
                for state in 0..3 {
                    a.lyrics = match state {
                        0 => None, // still loading
                        _ => Some(crate::app::LyricsView { track_id: a.current_track().unwrap().id.clone(),
                            lyrics: if state == 1 { None } else { Some(crate::model::Lyrics::parse("")) }, scroll: 0.0, manual: None }),
                    };
                    let area = ratatui::layout::Rect::new(3, 2, width, height);
                    for visible in [true, false] {
                        a.show_lyrics = visible;
                        let mut term = Terminal::new(TestBackend::new(width + 6, height + 4)).unwrap();
                        term.draw(|f| super::visualizer::draw(f, area, &a, &PALETTE)).unwrap();
                        let buf = term.backend().buffer();
                        let inner = ratatui::layout::Rect::new(area.x + 2, area.y + 1, width - 4, height - 2);
                        let text = "Static Bloom";
                        let x = inner.x + (inner.width - super::text_width(text) as u16) / 2;
                        let y = inner.y + inner.height / 2;
                        let actual: String = (x..x + text.len() as u16).map(|x| buf[(x, y)].symbol()).collect();
                        assert_eq!(actual == text, visible, "{width}×{height}, state {state}, visible {visible}");
                        if visible { assert_eq!(buf[(x, y)].fg, PALETTE.accent); }
                    }
                }
            }
        }
    }

    #[test]
    fn lyrics_overlay_shows_current_line_on_background() {
        // 0:38 → "Bloom, bloom — the static in my head" (from 0:36).
        let a = playing_at(38);
        let t = term(&a, 130, 40);
        let buf = t.backend().buffer();
        let screen: String = buf.content().iter().map(|c| c.symbol()).collect();
        assert!(screen.contains("Bloom, bloom — the static"), "current line visible");
        assert!(screen.contains("and something in the noise"), "previous lines stay above");
        // The current line is bright and sits on the background colour.
        let (w, h) = (buf.area.width, buf.area.height);
        let row = (0..h)
            .find(|&y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>().contains("Bloom, bloom — the static"))
            .unwrap();
        let x = (0..w).find(|&x| buf[(x, row)].symbol() == "B").unwrap();
        assert_eq!(buf[(x, row)].fg, PALETTE.accent);
        assert_eq!(buf[(x, row)].bg, PALETTE.bg);
    }

    #[test]
    fn lyrics_stay_centred_at_different_visualizer_sizes() {
        let mut a = playing_at(0);
        let view = a.lyrics.as_mut().unwrap();
        view.lyrics = Some(crate::model::Lyrics::parse(
            "[00:00.00]Short\n[00:10.00]A longer line\n[00:20.00]Тихий свет",
        ));
        view.scroll = 0.0;
        for width in [24, 51, 80, 121] {
            for height in [12, 21] {
                let area = ratatui::layout::Rect::new(5, 3, width, height);
                let mut term = Terminal::new(TestBackend::new(width + 10, height + 6)).unwrap();
                term.draw(|f| super::visualizer::draw(f, area, &a, &PALETTE)).unwrap();
                let buf = term.backend().buffer();
                let inner = ratatui::layout::Rect::new(area.x + 2, area.y + 1, width - 4, height - 2);
                for (i, text) in ["Short", "A longer line", "Тихий свет"].iter().enumerate() {
                    let y = inner.y + (f64::from(inner.height) / 2.0).round() as u16 + i as u16;
                    let x = inner.x + (inner.width - super::text_width(text) as u16) / 2;
                    let actual: String = (x..x + super::text_width(text) as u16).map(|x| buf[(x, y)].symbol()).collect();
                    assert_eq!(actual, *text, "{width}×{height}: row {i} is centred");
                }
            }
        }
    }

    #[test]
    fn lyrics_can_be_hidden_and_absent_lyrics_are_labelled() {
        let mut a = playing_at(38);
        press(&mut a, KeyCode::Char('y'));
        let s = render(&a, 130, 40);
        assert!(!s.contains("Bloom, bloom — the static"));
        assert!(s.contains("текст скрыт"));

        let mut b = app();
        press_wait(&mut b, KeyCode::Char('w'));
        press(&mut b, KeyCode::Char('j')); // "Low Tide": no lyrics
        press_wait(&mut b, KeyCode::Enter);
        assert!(render(&b, 130, 40).contains("без текста"));
    }

    #[test]
    fn real_waveform_replaces_the_model() {
        let mut a = playing_at(10);
        a.wave = Some((0..640).map(|i| (i as f32 / 640.0 * std::f32::consts::TAU * 3.0).sin() * 0.5).collect());
        a.wave_history.push_front(vec![0.0; 640]);
        let t = term(&a, 130, 40);
        let buf = t.backend().buffer();
        let screen: String = buf.content().iter().map(|c| c.symbol()).collect();
        assert!(screen.contains("спектр ·") && screen.contains("dBFS"), "real-audio readout");
        assert!(!screen.contains("буферизация"), "real audio replaces the buffering note");
        let braille_bright = buf.content().iter().filter(|c| c.fg == PALETTE.accent && ('\u{2800}'..='\u{28FF}').contains(&c.symbol().chars().next().unwrap_or(' '))).count();
        assert!(braille_bright > 20, "the live trace is drawn in the accent colour ({braille_bright} cells)");
    }

    #[test]
    fn experimental_cover_keeps_metadata_and_hides_in_small_or_stale_cards() {
        let mut a = playing_at(10);
        let id = a.current_track().unwrap().id.clone();
        a.cover_preview = Some((id, std::sync::Arc::new(crate::cover::Preview::from_luma([128; crate::cover::SIDE * crate::cover::SIDE]))));
        a.quality = Some("FLAC · lossless".into());
        let is_cover = |symbol: &str| symbol.chars().any(|c| ('\u{2800}'..='\u{28ff}').contains(&c));
        for (width, height, visible) in [(54, 24, true), (42, 20, true), (38, 18, true), (32, 14, true), (22, 10, false), (38, 7, false)] {
            let area = ratatui::layout::Rect::new(2, 2, width, height);
            let mut term = Terminal::new(TestBackend::new(width + 6, height + 4)).unwrap();
            term.draw(|f| super::parts::info(f, area, &a, &PALETTE)).unwrap();
            let buf = term.backend().buffer();
            let content = buf.content().iter().map(|c| c.symbol()).collect::<String>();
            assert_eq!(is_cover(&content), visible, "{width}x{height}");
            assert!(content.contains("FLAC"));
            if visible {
                assert!(content.contains("lossless"));
                assert!(!content.contains(a.lang.t().info_keys[1]));
                assert!(!content.contains(a.lang.t().info_keys[4]));
                assert!(content.contains(a.lang.t().info_keys[3]));
                for y in 0..height+4 { assert!(!is_cover(buf[(area.x + width, y)].symbol())); }
            }
        }
        a.cover_preview.as_mut().unwrap().0 = "another track".into();
        let mut term = Terminal::new(TestBackend::new(38, 18)).unwrap();
        term.draw(|f| super::parts::info(f, f.area(), &a, &PALETTE)).unwrap();
        assert!(!term.backend().buffer().content().iter().any(|c| is_cover(c.symbol())));
    }

    #[test]
    fn cover_uses_full_card_width_and_all_text_is_below_it() {
        let mut a = playing_at(10);
        let id = a.current_track().unwrap().id.clone();
        a.cover_preview = Some((id, std::sync::Arc::new(crate::cover::Preview::from_luma([128; crate::cover::SIDE * crate::cover::SIDE]))));
        a.quality = Some("FLAC · lossless".into());
        a.lossless_missing = true;
        let is_cover = |symbol: &str| symbol.chars().any(|c| ('\u{2800}'..='\u{28ff}').contains(&c));
        for (width, height) in [(31u16, 40u16), (38, 44), (55, 50)] {
            let area = ratatui::layout::Rect::new(3, 2, width, height);
            let mut term = Terminal::new(TestBackend::new(width + 8, height + 6)).unwrap();
            term.draw(|f| super::parts::info(f, area, &a, &PALETTE)).unwrap();
            let buf = term.backend().buffer();
            let rows = width.div_ceil(2);
            for y in area.y..area.y + rows {
                for x in area.x..area.x + width {
                    assert!(is_cover(buf[(x, y)].symbol()), "{width}x{height}: cover fills width");
                }
            }
            let text: String = (area.y + rows + 1..area.y + height)
                .flat_map(|y| (area.x..area.x + width).map(move |x| buf[(x, y)].symbol())).collect();
            assert!(text.contains(&a.current_track().unwrap().title));
            assert!(text.contains(&a.current_track().unwrap().artist));
            assert!(text.contains("lossless"));
            assert!(text.contains(a.lang.t().lossless_missing));
            assert!(!text.contains(a.lang.t().info_keys[1]));
            assert!(!text.contains(a.lang.t().info_keys[4]));
            assert!(text.contains(a.lang.t().info_keys[3]));
            assert!(!is_cover(&text));
            for y in 0..height + 6 {
                assert_eq!(buf[(area.x - 1, y)].symbol(), " ");
                assert_eq!(buf[(area.x + width, y)].symbol(), " ");
            }
        }
    }

    #[test]
    fn track_title_wraps_without_losing_words_or_crossing_card_bounds() {
        for title in ["Alpha Beta Gamma Delta Epsilon Zeta Eta Theta", "Очень длинное название трека с дополнительными словами", "夜空 星々 静かな 音楽 朝の 光と 夢の 世界"] {
            for with_cover in [false, true] {
                for width in [24u16, 35] {
                    let mut a = playing_at(10);
                    let track = &mut a.queue[a.queue_pos.unwrap()];
                    track.title = title.into();
                    track.artist = "Artist".into();
                    track.cached = true;
                    if with_cover {
                        a.cover_preview = Some((track.id.clone(), std::sync::Arc::new(crate::cover::Preview::from_luma([128; crate::cover::SIDE * crate::cover::SIDE]))));
                    }
                    let area = ratatui::layout::Rect::new(3, 2, width, 46);
                    let mut term = Terminal::new(TestBackend::new(width + 8, 52)).unwrap();
                    term.draw(|f| super::parts::info(f, area, &a, &PALETTE)).unwrap();
                    let buf = term.backend().buffer();
                    let rows: Vec<String> = (area.y..area.y + area.height).map(|y| {
                        let mut row = String::new();
                        let mut x = area.x;
                        while x < area.x + width {
                            let symbol = buf[(x, y)].symbol();
                            row.push_str(symbol);
                            x += super::text_width(symbol).max(1) as u16;
                        }
                        row
                    }).collect();
                    let artist = rows.iter().position(|row| row.trim() == "Artist").unwrap();
                    let first_word = title.split_whitespace().next().unwrap();
                    let start = rows.iter().position(|row| row.trim_start().starts_with(first_word)).unwrap();
                    let restored = rows[start..artist].iter().map(|row| row.trim()).collect::<Vec<_>>().join(" ");
                    assert_eq!(restored, format!("{title} ⇣"), "width {width}, cover {with_cover}");
                    assert!(artist - start > 1);
                    for y in 0..52 {
                        assert_eq!(buf[(area.x + width, y)].symbol(), " ");
                    }
                }
            }
        }
    }

    #[test]
    fn album_name_wraps_under_the_value_without_touching_neighbours() {
        let mut a = playing_at(10);
        a.queue[a.queue_pos.unwrap()].album = "Alpha Beta Gamma Delta Epsilon".into();
        for lang in [Lang::Ru, Lang::En] {
            a.lang = lang;
            for width in [28, 36] {
                let area = ratatui::layout::Rect::new(3, 2, width, 20);
                let mut term = Terminal::new(TestBackend::new(width + 6, 24)).unwrap();
                term.draw(|f| {
                    f.render_widget(ratatui::widgets::Paragraph::new("X".repeat(24)).wrap(ratatui::widgets::Wrap { trim: false }), ratatui::layout::Rect::new(area.x + width, 0, 1, 24));
                    super::parts::info(f, area, &a, &PALETTE);
                }).unwrap();
                let buf = term.backend().buffer();
                let indent = lang.t().info_keys.iter().map(|key| super::text_width(key)).max().unwrap() + 4;
                let lines: Vec<_> = (area.y..area.y + area.height).map(|y| (area.x..area.x + width).map(|x| buf[(x, y)].symbol()).collect::<String>()).collect();
                let album_row = lines.iter().position(|line| line.contains(lang.t().info_keys[0])).unwrap();
                assert!(lines[album_row].contains("Alpha"));
                let mut album = String::new();
                for line in &lines[album_row..] {
                    if line.contains(lang.t().info_keys[3]) { break; }
                    let value: String = line.chars().skip(indent).collect();
                    if !album.is_empty() { album.push(' '); }
                    album.push_str(value.trim());
                }
                assert_eq!(album, "Alpha Beta Gamma Delta Epsilon");
                for y in 0..24 { assert_eq!(buf[(area.x + width, y)].symbol(), "X", "card must not overwrite its neighbour"); }
            }
        }
    }

    #[test]
    fn card_says_when_lossless_is_unavailable() {
        let mut a = playing_at(10);
        a.quality = Some("MP3 320".into());
        a.lossless_missing = true;
        let s = render(&a, 130, 40);
        assert!(s.contains("MP3 320"));
        assert!(s.contains("lossless недоступен"));
        // Narrow layouts still show it (without the indent).
        assert!(render(&a, 96, 30).contains("lossless недоступен"));
        a.lossless_missing = false;
        assert!(!render(&a, 130, 40).contains("lossless недоступен"));
    }

    #[test]
    fn saved_tracks_show_the_mark_next_to_the_title() {
        let mut a = playing_at(5);
        // Mark the second wave track as saved by the backend flag.
        if let Some(crate::app::Entry::Track(t)) = a.entries.get_mut(1) {
            t.cached = true;
        }
        let s = render(&a, 130, 40);
        assert!(s.contains("Neon Harbor — Low Tide ⇣"), "mark sits right after the title");
        assert!(!s.contains("Static Bloom ⇣"), "unsaved tracks have no mark");
    }

    #[test]
    fn playing_marker_switches_between_play_and_pause() {
        let mut a = playing_at(5);
        let playing = render(&a, 130, 40);
        assert!(playing.contains("▶"), "a playing track is marked ▶");
        assert!(!playing.contains("⏸"), "no pause glyph while playing");

        press(&mut a, KeyCode::Char(' '));
        assert_eq!(a.player.state(), crate::player::PlayerState::Paused);
        let paused = render(&a, 130, 40);
        assert!(paused.contains("⏸"), "a paused track is marked ⏸");
        assert!(!paused.contains("▶"), "the play glyph goes away while paused");

        press(&mut a, KeyCode::Char(' '));
        let resumed = render(&a, 130, 40);
        assert!(resumed.contains("▶"), "resuming brings ▶ back");
        assert!(!resumed.contains("⏸"));
    }

    #[test]
    fn playback_footer_hints_are_centred_with_three_cell_gaps() {
        let mut a = app();
        for lang in [Lang::Ru, Lang::En] {
            a.lang = lang;
            for width in [80, 130, 180, 220] {
                let height = super::footer_height(&a, width);
                let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
                term.draw(|f| super::draw_footer(f, f.area(), &a, &PALETTE)).unwrap();
                let buf = term.backend().buffer();
                let controls_row: String = (0..width).map(|x| buf[(x, 0)].symbol()).collect();
                assert!(controls_row.contains(lang.t().hint_playback), "missing controls at {width}: {controls_row}");
                let (start, end) = if height == 1 {
                    let left = super::hint_line(lang.t().hint_footer, &PALETTE).width() as u16;
                    let right = width - super::footer_right(&a, &PALETTE).width() as u16;
                    for x in left..left + 3 { assert_eq!(buf[(x, 0)].symbol(), " "); }
                    for x in right - 3..right { assert_eq!(buf[(x, 0)].symbol(), " "); }
                    (left + 3, right - 3)
                } else { (3, width - 3) };
                let occupied: Vec<_> = (start..end).filter(|&x| buf[(x, 0)].symbol() != " ").collect();
                let left_pad = occupied[0] - start;
                let right_pad = end - 1 - occupied[occupied.len() - 1];
                assert!(left_pad.abs_diff(right_pad) <= 1, "playback controls are centred");
                let screen = render(&a, width, 40);
                assert!(!screen.contains("Прогресс трека") && !screen.contains("Track progress"));
                assert!(!controls_row.contains("n/b"));
            }
        }
    }

    #[test]
    fn footer_shows_sync_progress_and_auto_mode() {
        let mut a = app();
        let liked = a.service.likes().unwrap();
        let n = liked.len();
        a.sync = Some(crate::sync::Sync::new(liked, &a.library));
        a.auto_download = true;
        let s = render(&a, 160, 40);
        let footer: String = s.chars().rev().take(160).collect::<Vec<_>>().into_iter().rev().collect();
        assert!(footer.contains(&format!("⇣ 0/{n}")), "count in the footer: {footer}");
        assert!(footer.contains("0%"));
        assert!(footer.contains("⇣ авто"));
        // The bar sits between the hints and the language label.
        let (bar, lang, quit) = (footer.find("⇣ 0/").unwrap(), footer.find("RU").unwrap(), footer.find("выход").unwrap());
        assert!(quit < bar && bar < lang);
    }

    #[test]
    fn plain_russian_lyrics_follow_progress() {
        let mut a = app();
        press_wait(&mut a, KeyCode::Char('w'));
        for _ in 0..7 {
            press(&mut a, KeyCode::Char('j')); // "Электричка": plain text, no timestamps
        }
        press_wait(&mut a, KeyCode::Enter);
        assert_eq!(a.current_track().unwrap().title, "Электричка");
        for _ in 0..40 {
            a.tick();
        }
        let s = render(&a, 130, 40);
        assert!(s.contains("текст без таймкодов"));
        assert!(s.contains("Электричка уходит в шесть"));
    }

    #[test]
    fn opened_home_playlists_localize_panel_and_status_and_version_is_footer_only() {
        let mut a = app();
        for lang in [Lang::Ru, Lang::En] {
            a.lang = lang;
            for kind in crate::home::Kind::ALL {
                a.list = crate::app::ListKind::HomePlaylist(kind);
                a.status = crate::app::Status::Loaded(a.list.clone(), 60);
                let terminal = term(&a, 160, 50);
                let buf = terminal.backend().buffer();
                let row = |y| (0..160).map(|x| buf[(x, y)].symbol()).collect::<String>();
                let screen = render(&a, 160, 50);
                let title = kind.title(lang);
                assert!(screen.contains(&format!("Playlist: {title}")) || screen.contains(&format!("Плейлист: {title}")));
                assert!(screen.contains(&a.status.text(lang)));
                if lang == Lang::En { assert!(!screen.contains(kind.title(Lang::Ru))); }
                if lang == Lang::Ru {
                    assert!(screen.contains("Shift+← Главная"));
                    assert!(!screen.chars().any(|c| ('\u{3040}'..='\u{30ff}').contains(&c) || ('\u{4e00}'..='\u{9fff}').contains(&c)), "Japanese text leaked into Russian UI");
                }
                let version = format!("v{}", env!("CARGO_PKG_VERSION"));
                for y in 0..3 { assert!(!row(y).contains(&version), "no version in the brand"); }
                assert!(row(2).contains("TEST"), "keep the service name in the brand");
                assert_eq!(screen.matches(&version).count(), 1, "version appears exactly once");
                assert!(row(49).trim_end().ends_with(&version), "version remains bottom-right");
            }
        }
    }

    #[test]
    fn home_cards_render_wide_narrow_loading_missing_and_error_states() {
        let mut a = app();
        a.load_home();
        settle(&mut a);
        let preview = std::sync::Arc::new(crate::cover::Preview::from_luma(std::array::from_fn(|i| (i % 256) as u8)));
        for index in 0..3 { a.home.set_preview(index, preview.clone()); }
        for lang in [Lang::Ru, Lang::En] {
            a.lang = lang;
            a.focus = crate::app::Focus::List;
            a.selected = 1;
            let wide = render(&a, 160, 50);
            for kind in crate::home::Kind::ALL { assert!(wide.contains(kind.title(lang)), "{wide}"); }
            assert!(wide.contains("‹ 2 / 3 ›"));
            let narrow = render(&a, 70, 28);
            assert!(narrow.contains("2 / 3"));
            assert!(!narrow.contains("1 / 3"));
            for (w, h) in [(1, 1), (20, 6), (40, 12), (60, 20), (80, 24), (130, 40), (200, 60)] {
                render(&a, w, h);
            }
        }
        a.lang = Lang::Ru;
        a.home = crate::home::Home::default();
        a.home.loading = true;
        assert!(render(&a, 160, 50).contains("Загрузка…"));
        a.home.loading = false;
        a.home.failed = true;
        assert!(render(&a, 160, 50).contains("Enter: повторить"));
        a.home.failed = false;
        a.home.loaded = true;
        assert!(render(&a, 160, 50).contains("Пока недоступен"));
    }

    #[test]
    fn real_raster_images_render_as_braille_on_home_and_playing_track() {
        let preview = crate::cover::decode(include_bytes!("../../assets/macos/AppIcon.png")).unwrap();
        let mut a = playing_at(37);
        a.cover_preview = Some((a.current_track().unwrap().id.clone(), preview.clone()));
        let has_braille = |text: &str| text.chars().any(|c| ('\u{2801}'..='\u{28ff}').contains(&c));
        assert!(has_braille(&render(&a, 160, 50)), "decoded playing cover is visible");
        a.load_home();
        settle(&mut a);
        for index in 0..3 { a.home.set_preview(index, preview.clone()); }
        assert!(has_braille(&render(&a, 160, 50)), "decoded Home covers are visible");
    }

    /// Offline Home snapshot: optional image bytes, no catalogue or playback I/O.
    #[test]
    #[ignore]
    fn dump_home_screen() {
        let mut a = app();
        a.load_home();
        settle(&mut a);
        a.focus = crate::app::Focus::List;
        a.selected = 1;
        if let Ok(path) = std::env::var("YAMUSIQ_PREVIEW_IMAGE") {
            let bytes = std::fs::read(path).unwrap();
            let preview = crate::media::preview_for_test(&bytes).unwrap();
            for index in 0..3 { a.home.set_preview(index, preview.clone()); }
        }
        for (w, h) in [(130u16, 40u16), (96, 28), (160, 50)] {
            let terminal = term(&a, w, h);
            let buf = terminal.backend().buffer();
            if let Ok(path) = std::env::var("YAMUSIQ_PREVIEW_FRAME") {
                let color = |c: ratatui::style::Color| match c {
                    ratatui::style::Color::Rgb(r,g,b) => format!("#{r:02x}{g:02x}{b:02x}"),
                    _ => "#111113".into(),
                };
                let cells = buf.content().iter().map(|c| (c.symbol(), color(c.fg), color(c.bg))).collect::<Vec<_>>();
                std::fs::write(format!("{path}-{w}x{h}.json"), serde_json::to_vec(&serde_json::json!({"width":w,"height":h,"cells":cells})).unwrap()).unwrap();
            }
            for y in 0..h { println!("{}", (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>()); }
        }
    }

    /// Debug helper: `cargo test dump_screen -- --ignored --nocapture`.
    /// `YAMUSIQ_DUMP_AT=38` picks the playback position in seconds.
    #[test]
    #[ignore]
    fn dump_screen() {
        let at = std::env::var("YAMUSIQ_DUMP_AT").ok().and_then(|s| s.parse().ok()).unwrap_or(37);
        let mut a = playing_at(at);
        if let Ok(theme) = std::env::var("YAMUSIQ_THEME") {
            a.theme = Theme::from_id(&theme).expect("known preview theme");
        }
        if let Ok(path) = std::env::var("YAMUSIQ_PREVIEW_IMAGE") {
            let bytes = std::fs::read(path).unwrap();
            let id = a.current_track().unwrap().id.clone();
            a.cover_preview = crate::media::preview_for_test(&bytes).map(|preview| (id, preview));
            a.quality = Some("FLAC · lossless".into());
        }
        a.fullscreen = std::env::var_os("YAMUSIQ_PREVIEW_FULLSCREEN").is_some();
        if std::env::var_os("YAMUSIQ_PREVIEW_NO_LYRICS").is_some() { a.show_lyrics = false; }
        if let Ok(seconds) = std::env::var("YAMUSIQ_PREVIEW_HEARTS") {
            a.queue[a.queue_pos.unwrap()].liked = true;
            a.like_effect = Some((a.current_track().unwrap().id.clone(), std::time::Instant::now() - Duration::from_secs_f64(seconds.parse().unwrap())));
        }
        // Optional long-title fixture for visually checking the card layout.
        if std::env::var_os("YAMUSIQ_PREVIEW_LAYOUT").is_some() {
            a.queue[a.queue_pos.unwrap()].title = "Static Bloom — A Longer Version Recorded Under the Northern Lights".into();

        }
        // Let real time pass so the analyser and peaks fill in.
        for _ in 0..24 {
            std::thread::sleep(Duration::from_millis(95));
            a.tick();
        }
        for (w, h) in [(130u16, 40u16), (96, 28), (130, 65)] {
            let t = term(&a, w, h);
            let buf = t.backend().buffer();
            if let Ok(path) = std::env::var("YAMUSIQ_PREVIEW_FRAME") {
                let color = |c: ratatui::style::Color| match c {
                    ratatui::style::Color::Rgb(r,g,b) => format!("#{r:02x}{g:02x}{b:02x}"),
                    _ => "#111113".into(),
                };
                let cells = buf.content().iter().map(|c| (c.symbol(), color(c.fg), color(c.bg))).collect::<Vec<_>>();
                std::fs::write(format!("{path}-{w}x{h}.json"), serde_json::to_vec(&serde_json::json!({"width":w,"height":h,"cells":cells})).unwrap()).unwrap();
            }
            for y in 0..h {
                println!("{}", (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>());
            }
            println!();
        }
    }

    #[test]
    fn survives_tiny_terminals() {
        let mut a = playing_at(40);
        for (w, h) in [(20, 6), (1, 1), (40, 12), (60, 20), (80, 24), (200, 60)] {
            render(&a, w, h);
            press(&mut a, KeyCode::Char('?'));
            render(&a, w, h);
            press(&mut a, KeyCode::Esc);
        }
    }
}
