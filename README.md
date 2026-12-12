# yamusiq

[![macOS Apple Silicon](docs/badges/macos-apple-silicon.svg)](https://github.com/razil3/yamusiq/releases/latest)
[![macOS Intel](docs/badges/macos-intel.svg)](https://github.com/razil3/yamusiq/releases/latest)
[![Linux arm64](docs/badges/linux-arm64.svg)](https://github.com/razil3/yamusiq/releases/latest)
[![Linux amd64](docs/badges/linux-amd64.svg)](https://github.com/razil3/yamusiq/releases/latest)
[![Rust](docs/badges/rust.svg)](https://www.rust-lang.org/)
[![crates.io](docs/badges/cargo.svg)](https://crates.io/crates/yamusiq)

[English](README.en.md) · **1.4.1**

**Яндекс Музыка в терминале.** Плеер с управлением с клавиатуры для macOS и Linux: музыка, тексты и живой визуализатор — без браузера.

![yamusiq — плеер в терминале](docs/preview_ru.png)

## Возможности

- Поиск треков, исполнителей, альбомов и плейлистов; открытие результатов прямо из списка.
- «Моя волна», персональные подборки, лайки и страницы исполнителей.
- Плейлисты: создание, добавление и удаление треков, удаление плейлистов.
- Качество до FLAC lossless, тексты песен и визуализатор реального аудиосигнала.
- Скачивание, оффлайн-прослушивание и отдельный режим для локальной музыки.
- Системные медиаклавиши: macOS Now Playing и Linux MPRIS.
- Интерфейс на русском, английском и японском; горячие клавиши работают и в русской раскладке.

## Установка

Через [Homebrew](https://github.com/razil3/homebrew-tap) на macOS и Linux (сборка из исходников):

```sh
brew install razil3/tap/yamusiq
```

Или готовая сборка без компиляции:

```sh
curl -fsSL https://raw.githubusercontent.com/razil3/yamusiq/master/scripts/install.sh | sh
yamusiq
```

Установщик скачает готовую сборку и проверит SHA-256 — Rust и компиляция не нужны. Для обновления повторите ту же команду; настройки и медиатека сохранятся.

| Система | Требования |
| --- | --- |
| macOS | 11.0+, Apple Silicon или Intel; FFmpeg через [Homebrew](https://brew.sh/) |
| Linux | amd64 или arm64, glibc ≥ 2.36; FFmpeg и ALSA |

При нехватке зависимостей установщик запросит подтверждение на их установку. При первом запуске yamusiq поможет получить и сохранить ключ доступа к Яндекс Музыке.

[Другие способы установки и обновление](docs/guide.md#установка-и-обновление) · [Особенности Linux](docs/linux.md)

## Управление

`↑↓` — выбор, `Enter` — открыть или играть, `Space` — пауза, `Tab` — смена фокуса.

| Клавиши | Действие |
| --- | --- |
| `f` · `p` · `w` · `l` | Поиск · плейлисты · моя волна · лайки |
| `t` в поиске | Переключить тип результатов: треки → исполнители → альбомы → плейлисты |
| `Shift+←` | Вернуться к результатам поиска из открытого альбома, исполнителя или плейлиста |
| `P` (`Shift+p`) | Добавить трек в плейлист: выберите плейлист и нажмите `Enter`; `N` — создать новый |
| `L` · `D` | Лайк · сохранить трек на диск |
| `m` · `o` · `i` | Режим онлайн/оффлайн/локально · качество · язык |
| `?` · `q` | Все подсказки · выход |

## Настройка и аргументы

```sh
yamusiq --login                   # войти заново / сменить аккаунт
yamusiq --offline                 # слушать сохранённое без сети
yamusiq --library ~/Music         # выбрать папку локальной музыки
yamusiq --cache-size 2GB          # задать размер кэша прослушанного
yamusiq --help                    # все аргументы
```

`--download-all` / `--dont-download-all` включают и выключают автосохранение треков. `--download-fav` скачивает избранное без запуска интерфейса; `--logout` удаляет сохранённый ключ.

Настройки и сессия хранятся в `~/.config/yamusiq/`, скачанная музыка — в `~/Library/yamusiq/`. Язык и качество запоминаются на выходе. Переменные `YAMUSIQ_LANG=ru|en|ja` и `YAMUSIQ_LIBRARY` позволяют переопределить язык и папку скачанного.

[Подробное руководство](docs/guide.md) · [Сборка, тесты и карта исходников](docs/build.md)
