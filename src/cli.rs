//! Command-line actions that run without the TUI.

use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{bail, Result};

use crate::library::Library;
use crate::model::Quality;
use crate::service::MusicService;
use crate::sync::Sync;

pub const USAGE: &str = "yamusiq — Яндекс Музыка в терминале

Запуск:
  yamusiq                          открыть плеер (при первом запуске — вход в Яндекс Музыку)
  yamusiq --login                  войти заново / сменить аккаунт, затем открыть плеер
  yamusiq --logout                 забыть сохранённый ключ
  yamusiq --offline                запустить без сети (играет «Сохранённое»)
  yamusiq --version                показать версию

Режим скачивания (запоминается):
  --download-all                   подкачивать на устройство каждый включённый трек
  --dont-download-all              выключить этот режим

Действия (выполняются без плеера и завершаются):
  --download-fav                   синхронизировать Избранное: скачать всё, чего ещё нет
  --download-to-music              собрать медиатеку скачанного в ~/Music/yamusiq
  --remove-all-downloaded [--yes]  удалить всё скачанное (с подтверждением)

Скачанное хранится в ~/Library/yamusiq (YAMUSIQ_LIBRARY — другое место).

Кэш прослушанного (запоминается):
  --cache-size 2GB                 предел кэша (1GB, 1.5GB, 512MB; по умолчанию 1GB)

Локальная библиотека:
  --library <путь>                 папка с музыкой (по умолчанию ~/Music)
";

/// Flags yamusiq understands.
pub const FLAGS: [&str; 16] = [
    "--login",
    "--logout",
    "--offline",
    "--version",
    "--download-all",
    "--dont-download-all",
    "--cache-size",
    "--library",
    "--download-fav",
    "--download-to-music",
    "--remove-all-downloaded",
    "--yes",
    "-y",
    "--help",
    "-h",
    "-V",
];

/// Default playback-cache budget: 1 GB, overridable with `--cache-size`.
pub const DEFAULT_CACHE_BYTES: u64 = 1_000_000_000;

/// Parses a cache size such as `1GB`, `1.5GB` or `512MB` into bytes.
pub fn parse_size(input: &str) -> Result<u64> {
    let s = input.trim().to_lowercase();
    let (num, mult) = if let Some(v) = s.strip_suffix("gb").or_else(|| s.strip_suffix('g')) {
        (v, 1e9)
    } else if let Some(v) = s.strip_suffix("mb").or_else(|| s.strip_suffix('m')) {
        (v, 1e6)
    } else if let Some(v) = s.strip_suffix("kb").or_else(|| s.strip_suffix('k')) {
        (v, 1e3)
    } else {
        bail!("укажите размер кэша так: 1GB, 1.5GB или 512MB");
    };
    let value: f64 = num.trim().parse().map_err(|_| anyhow::anyhow!("не число: {input}"))?;
    anyhow::ensure!(value >= 0.0, "размер кэша не может быть отрицательным");
    Ok((value * mult) as u64)
}

fn gb(bytes: u64) -> String {
    format!("{:.2} ГБ", bytes as f64 / 1e9)
}

/// `--remove-all-downloaded`: asks before deleting unless `yes`.
pub fn remove_all(lib: &mut Library, yes: bool) -> Result<()> {
    let (count, bytes) = lib.stats();
    if count == 0 {
        println!("Скачанного нет — удалять нечего.");
        return Ok(());
    }
    if !yes {
        if !std::io::stdin().is_terminal() {
            bail!("для удаления без подтверждения добавьте --yes");
        }
        print!("Удалить все скачанные треки: {count} шт., {}? [y/N] ", gb(bytes));
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim().to_lowercase().as_str(), "y" | "yes" | "д" | "да") {
            println!("Отменено.");
            return Ok(());
        }
    }
    let (n, freed) = lib.remove_all()?;
    println!("Удалено треков: {n}, объём файлов {}.", gb(freed));
    Ok(())
}

/// `--download-to-music`: browsable copy of the library in ~/Music/yamusiq.
pub fn export_to_music(lib: &Library) -> Result<()> {
    let Some(home) = std::env::var_os("HOME") else { bail!("не найден HOME") };
    let dest = PathBuf::from(home).join("Music/yamusiq");
    let (count, _) = lib.stats();
    if count == 0 {
        println!("Скачанного нет — сначала сохраните треки (D, ⌥⇧D или --download-fav).");
        return Ok(());
    }
    let (added, skipped) = lib.export_to(&dest)?;
    println!("Медиатека в {}: добавлено {added}, уже было {skipped}.", dest.display());
    Ok(())
}

/// `--download-fav`: favourites sync with a progress bar in the terminal.
pub fn download_fav(service: &dyn MusicService, lib: &mut Library, quality: Quality) -> Result<()> {
    eprintln!("Загружаю список Избранного…");
    let mut sync = Sync::new(service.likes_all()?, lib);
    eprintln!("Избранное: уже скачано {}, к загрузке {}.", sync.already, sync.total);
    if sync.total == 0 {
        return Ok(());
    }
    let tty = std::io::stderr().is_terminal();
    let mut last_printed = usize::MAX;
    loop {
        sync.pump(lib, service, quality);
        for done in lib.poll() {
            sync.on_finished(&done);
        }
        let frac = sync.fraction(lib);
        if tty {
            let width = 30;
            let filled = (frac * width as f64).round() as usize;
            eprint!(
                "\r⇣ {}/{}  {}{} {:>3.0}%  ошибок: {}  ",
                sync.finished_count(),
                sync.total,
                "━".repeat(filled),
                "─".repeat(width - filled),
                frac * 100.0,
                sync.failed
            );
        } else if sync.finished_count() != last_printed {
            last_printed = sync.finished_count();
            eprintln!("⇣ {}/{}", last_printed, sync.total);
        }
        if sync.is_done() {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    if tty {
        eprintln!();
    }
    println!("Готово: сохранено {}, ошибок {}.", sync.saved, sync.failed);
    if sync.failed > 0 {
        bail!("синхронизация завершилась с ошибками: {}", sync.failed);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_cache_sizes() {
        assert_eq!(parse_size("1GB").unwrap(), 1_000_000_000);
        assert_eq!(parse_size("1.5GB").unwrap(), 1_500_000_000);
        assert_eq!(parse_size("512MB").unwrap(), 512_000_000);
        assert_eq!(parse_size("2g").unwrap(), 2_000_000_000);
        assert_eq!(parse_size(" 750 mb ").unwrap(), 750_000_000);
        assert!(parse_size("lots").is_err(), "no unit is rejected");
        assert!(parse_size("10").is_err(), "a bare number is ambiguous");
    }

    #[test]
    fn download_fav_returns_error_when_downloads_fail() {
        let service = crate::testing::FakeService::default();
        let mut library = Library::disabled();
        assert!(download_fav(&service, &mut library, Quality::Lossless).is_err());
    }
}
