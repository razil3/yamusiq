//! A borderless, playback-only surface. Browser state stays in App untouched.
use ratatui::{
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Paragraph},
    Frame,
};

use crate::{app::{App, Palette}, i18n::Lang, model::format_time, player::PlayerState};
use super::{parts, set_str, text_width, visualizer};

pub(super) fn draw(frame: &mut Frame, area: Rect, app: &App, p: &Palette) {
    let hints = footer_lines(app.lang, area.width);
    let hint_height = (hints.len().min(u16::MAX as usize) as u16).min((area.height / 3).max(1));
    let rows = Layout::vertical([Constraint::Min(0), Constraint::Length(7), Constraint::Length(hint_height)])
        .split(area);
    // The canvas is painted first. Artwork and text explicitly restore their
    // own background, so the low-contrast waveform never overwrites content.
    visualizer::ambient(frame, rows[0], app, p);
    if app.show_lyrics {
        let halves = Layout::default().direction(Direction::Horizontal)
            .constraints([Constraint::Ratio(1, 2), Constraint::Ratio(1, 2)])
            .spacing(u16::from(area.width >= 20) * 2).split(rows[0]);
        artwork(frame, halves[0], app, p);
        visualizer::lyrics(frame, halves[1], app, p);
    } else {
        artwork(frame, rows[0], app, p);
    }
    controls(frame, rows[1], app, p);
    frame.render_widget(Paragraph::new(hints).alignment(Alignment::Center)
        .style(Style::default().fg(p.muted).bg(p.bg)), rows[2]);
}

/// Keep the actions quiet but readable, wrapping rather than clipping the
/// single long shortcut string. The explicit exit instruction stays last.
fn footer_lines(lang: Lang, width: u16) -> Vec<Line<'static>> {
    let (actions, exit) = match lang {
        Lang::Ru => (
            "Space пауза · L лайк · ←/→ ±5 с · Shift+←/→ или b/n пред./след. · +/− громкость · v визуализатор · y текст · Ctrl+C выход",
            "Esc / F — выйти из плеера",
        ),
        Lang::En => (
            "Space pause · L like · ←/→ ±5s · Shift+←/→ or b/n prev/next · +/− volume · v visualizer · y lyrics · Ctrl+C quit",
            "Esc / F — leave player",
        ),
        Lang::Ja => (
            "Space 一時停止 · L お気に入り · ←/→ ±5秒 · Shift+←/→ / b/n 前/次 · +/− 音量 · v 波形 · y 歌詞 · Ctrl+C 終了",
            "Esc / F — プレーヤーを閉じる",
        ),
    };
    let mut lines: Vec<Line<'static>> = parts::wrap_words(actions, usize::from(width))
        .into_iter().map(Line::from).collect();
    lines.extend(parts::wrap_words(exit, usize::from(width)).into_iter().map(Line::from));
    lines
}

fn artwork(frame: &mut Frame, area: Rect, app: &App, p: &Palette) {
    if area.width == 0 || area.height == 0 { return; }
    let rows = area.height.saturating_sub(2).min(area.width.saturating_sub(4) / 2);
    let width = rows * 2;
    if rows >= 3 && let Some(track) = app.current_track()
        && let Some((id, preview)) = &app.cover_preview && id == &track.id
    {
        let image = Rect::new(area.x + (area.width - width) / 2,
            area.y + (area.height - rows) / 2, width, rows);
        frame.render_widget(Block::default().style(Style::default().bg(p.bg)), image);
        for y in 0..rows { for x in 0..width {
            let (ch, fg, bg) = preview.cell(x.into(), y.into(), width.into(), rows.into());
            frame.buffer_mut()[(image.x + x, image.y + y)]
                .set_char(ch).set_style(Style::default().fg(p.artwork(fg)).bg(p.artwork(bg)));
        } }
        return;
    }
    let label = if app.current_track().is_some() { "♪" } else { app.lang.t().not_playing };
    let row = Rect::new(area.x, area.y + area.height / 2, area.width, 1);
    frame.render_widget(Paragraph::new(label).alignment(Alignment::Center)
        .style(Style::default().fg(p.muted).bg(p.bg)), row);
}

fn controls(frame: &mut Frame, area: Rect, app: &App, p: &Palette) {
    if area.width == 0 || area.height == 0 { return; }
    let width = area.width.saturating_sub(4).clamp(1, 80).min(area.width);
    let area = Rect { x: area.x + (area.width - width) / 2, width, ..area };
    let icon = match app.player.state() {
        PlayerState::Playing => "▶", PlayerState::Paused => "⏸", PlayerState::Stopped => "■",
    };
    frame.render_widget(Paragraph::new(icon).alignment(Alignment::Center)
        .style(Style::default().fg(p.accent)), Rect { height: 1, ..area });
    let Some(track) = app.current_track() else { return; };
    if area.height >= 3 {
        let row = Rect::new(area.x, area.y + 2, area.width, 1);
        let pos = app.player.position().min(track.duration());
        let elapsed = format_time(pos);
        let duration = format_time(track.duration());
        let left = text_width(&elapsed) as u16;
        let right = text_width(&duration) as u16;
        if row.width >= left + right + 3 {
            let buf = frame.buffer_mut();
            set_str(buf, row, 0, 0, &elapsed, Style::default().fg(p.text).bg(p.bg));
            set_str(buf, row, row.width - right, 0, &duration, Style::default().fg(p.muted).bg(p.bg));
            let ratio = if track.duration().is_zero() { 0.0 }
                else { pos.as_secs_f64() / track.duration().as_secs_f64() };
            parts::thin_bar(buf, Rect::new(row.x + left + 1, row.y, row.width - left - right - 2, 1), ratio, p);
        } else {
            frame.render_widget(Paragraph::new(parts::ellipsize(&format!("{elapsed} / {duration}"), width.into()))
                .alignment(Alignment::Center).style(Style::default().fg(p.muted)), row);
        }
    }
    if area.height >= 5 {
        let heart = if track.liked { " ♥" } else { "" };
        let title_width = usize::from(area.width).saturating_sub(text_width(heart));
        let title = parts::ellipsize(&format!("{} - {}", track.title, track.artist), title_width);
        frame.render_widget(Paragraph::new(Line::from(vec![
            Span::styled(title, Style::default().fg(p.accent).add_modifier(Modifier::BOLD)),
            Span::styled(heart, Style::default().fg(p.accent)),
        ])).alignment(Alignment::Center), Rect::new(area.x, area.y + 4, area.width, 1));
    }
}
