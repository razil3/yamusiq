# Сборка и разработка

[← yamusiq](../README.md) · [Подробное руководство](guide.md) · [Сборка Linux](linux.md#build-and-verification)

## Из исходников

Нужен Rust с поддержкой edition 2024 и FFmpeg в `PATH`:

```sh
git clone https://github.com/razil3/yamusiq.git
cd yamusiq
cargo run --release --locked
```

Опубликованную версию 1.5.2 можно установить с crates.io через Cargo:

```sh
cargo install yamusiq --version 1.5.2 --locked
```

При `cargo run` и обычном `cargo install` медиакнопки и перемотка работают, но
для собственной системной иконки нужна упаковка:

```sh
cargo build --release --locked
sh scripts/bundle.sh target/release/yamusiq dist/yamusiq.app
./dist/yamusiq.app/Contents/MacOS/yamusiq
# либо: open dist/yamusiq.app
```

Минимальная целевая система — macOS 11.0 для обеих архитектур. Значение хранится
в `.cargo/config.toml`; упаковка проверяет его совпадение с `LSMinimumSystemVersion`
и заголовком Mach-O каждого среза. Это проверка совместимости сборки, не замена
проверке плеера на физическом Mac с macOS 11.

Каталог вывода `bundle.sh` должен быть новым. Локальная сборка и release CI
macOS используют один путь: `dist.sh` → `pack.sh` → `bundle.sh`. Каждый macOS-архив
содержит `yamusiq.app` и консольный launcher `yamusiq`; из распакованного архива
запускайте `./yamusiq`, сохраняя `.app` рядом. Linux-архивы собирает `dist-linux.sh`;
launcher `yamusiq` запускается вместе с соседним `libexec/`.

Имена всех архивов следуют одному шаблону `yamusiq-<версия>-<os>-<арх>.tar.gz`:
например `yamusiq-1.5.2-macos-arm64.tar.gz` и `yamusiq-1.5.2-linux-amd64.tar.gz`.

```sh
# Проверить native .app и архив во временном каталоге, без входа и музыки:
sh scripts/dist.sh --smoke-test
# Все три архива (нужны оба Rust target); существующие артефакты не перезаписываются:
sh scripts/dist.sh --output dist/release-check
# Отдельно проверить bundle, включая безопасный запуск --version:
sh scripts/test-bundle.sh dist/yamusiq.app arm64 --run
```

Для полной сборки нужны targets `aarch64-apple-darwin` и `x86_64-apple-darwin`
(`rustup target add aarch64-apple-darwin x86_64-apple-darwin`). На Apple Silicon
Intel-bundle проходит статическую проверку без запуска и без требования Rosetta;
arm64 и universal дополнительно запускаются с `--version`. После упаковки каждый
архив распаковывается заново: проверяются plist, архитектуры, минимальная macOS,
актуальность ресурсов, execute bits, подпись всех срезов и консольный launcher.
`SHA256SUMS` проверяется автоматически. Ничего из этих скриптов не публикует релиз.

Workflow `bundle-smoke.yml` проверяет PR и `master`: тесты Rust, раскладку окна,
native-архив и отклонение намеренно повреждённых bundle. `release.yml` запускается
по тегу `v*`, требует совпадения тега с Cargo-версией и публикует только успешно
проверенные macOS-архивы arm64, x86_64 и universal, а также Linux amd64 и arm64.
Release notes остаются пустыми для ручного заполнения.

Тесты: `cargo test --locked`; проверки стиля: `cargo clippy --locked --all-targets -- -D warnings`.
Регрессионные тесты упаковки требуют путь к нативному бинарнику:
`cargo build --release --locked && sh scripts/test-packaging.sh target/release/yamusiq`.
Раскладка окна: `node --test scripts/test-window-layout.cjs`.
Живые проверки API не входят в обычный запуск тестов и требуют отдельного осознанного запуска. Текстовый дамп отрисованного экрана: `cargo test dump_screen -- --ignored --nocapture` (`YAMUSIQ_DUMP_AT=<секунды>` задаёт позицию воспроизведения).

## Карта исходников

- `src/service.rs` — трейт `MusicService` (поиск, плейлисты, волна, лайки, скачанное, треки исполнителя, лайк/анлайк, тексты, ссылка на поток);
- `src/login.rs` — вход при первом запуске: инструкция, открытие страницы входа Яндекса, приём ключа или всей ссылки из адресной строки без отображения на экране, проверка и сохранение с правами 600;
- `src/yandex/` — `YandexService` для `api.music.yandex.net`. Это неофициальный API, которым пользуются официальные приложения. Включает подпись запросов для текстов и прямых ссылок на поток;
- `src/player.rs` — трейт `Player` (play, pause, seek, анализ) и `SimPlayer`, плеер только по часам, для тестов и машин без аудиоустройства;
- `src/audio/` — `AudioPlayer`: FFmpeg декодирует поток в PCM, cpal выводит звук, а колбэк вывода снимает то, что реально доходит до динамиков. FFT с окном Ханна и дополнением нулями превращает это в 48 логарифмических полос, уровень и триггерную осциллограмму;
- `src/model.rs` — треки, плейлисты и тексты песен, включая разбор LRC (`[mm:ss.xx] строка`) с откатом на обычный текст;
- `src/app.rs` — состояние, обработка клавиш, очередь, режимы без повтора / повтор трека / повтор плейлиста / случайный порядок, следование за текстом и ручная прокрутка;
- `src/net.rs` — шесть независимых очередей: воспроизведение, каталог, Волна, тексты, действия и загрузки; устаревшие запросы чтения пропускаются, пакетные загрузки поддерживают отмену;
- `src/timing.rs` — необязательная диагностика задержек: только названия этапов и длительности;
- `src/home.rs` — персональные подборки Главной: «Дежавю», «Плейлист дня», «Тайник»;
- `src/radio.rs` — пачки рекомендаций, события feedback и ID исходной пачки для каждого трека;
- `src/media.rs`, `src/media/macos.rs`, `src/media/linux.rs` — системные медиакоманды macOS, MPRIS на Linux и метаданные Now Playing;
- `src/links.rs` — публичные ссылки на треки, разбор ID и буфер обмена (macOS и Linux);
- `src/likes.rs` — метаданные страниц избранного и стабильные упорядоченные списки ID;
- `src/i18n.rs` — русский (по умолчанию), английский и японский интерфейсы, русские числительные, отображение ЙЦУКЕН → QWERTY;
- `src/ui/` — отрисовка: `mod.rs` (раскладка и панели), `visualizer.rs` (визуализатор и оверлей текста), `parts.rs` (шапка, полосы, индикаторы, карточка), `home.rs` (карточки Главной);
- `src/testing/` — поддельный каталог в памяти с оригинальными текстами, компилируется только для тестов.
