# Разработка и локальный запуск

Текущий объём: **P1.1–P1.5 и рабочий Holst/Kanban Phase 2** — desktop, Rust IPC, SQLite, HTTPS/WSS Host/Client и совместное планирование. Ручная приёмка P1.6 отложена. [LAN-инструкция](phase1-acceptance.md) · [Holst/Kanban](architecture/PHASE2-workspace.md).

## Windows prerequisites

- Node.js >=20.18.1, npm.
- Rust stable для `x86_64-pc-windows-msvc`, компоненты rustfmt и clippy.
- Visual Studio 2022 Build Tools, C++ workload и Windows SDK.
- WebView2 Evergreen.

Проверено на этом компьютере: Rust/Cargo 1.100.1, Build Tools 17.14.47, Node 20.18.1, npm 11.13.0, WebView2 159.0.4402.55. Команды установки Rust/MSVC были согласованы с владельцем и выполнены через winget/официальные установщики. Firewall не менялся.

`npm run check:environment` ищет Rust и в стандартном `.cargo/bin`. Остальные команды ожидают актуальный PATH. Если новый терминал пока не открыт, для текущего PowerShell можно добавить:

```powershell
$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
```

## Последовательность

```sh
npm ci
npm run check:environment
npm test
npm run test:ui
npm run build
cargo test --workspace --locked
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
npm run desktop:build
npm run test:desktop
npm run test:network
```

`desktop:build` — debug build с встроенным production frontend, без packaging/signing/installer. Binary находится в `target/debug/las-desktop.exe`. В режиме разработки `npm run desktop:dev` запускает Vite на `127.0.0.1:1420` и desktop с hot reload. Занятый port вызывает ошибку, не выбирается молча другой.

## Проверка настольной сборки

`npm run check:environment` проверяет инструменты разработки. `npm run test:desktop` запускает собранный `target/debug/las-desktop.exe`, сверяет PID нативного процесса через IPC и проверяет сценарий комнаты. В пользовательском интерфейсе отдельной вкладки диагностики нет.

## Реальный сценарий P1.2

1. В приложении открыть **«Локальные комнаты»**.
2. Ввести название комнаты и имя владельца; создать комнату.
3. Добавить запись участника с ролью Observer. Это не online-подключение и не приглашение.
4. Сохранить сообщение; UI показывает подтверждение только после SQLite commit.
5. Закрыть приложение и запустить снова. Выбрать сохранённую комнату: сообщение и участник должны сохраниться с прежними ID.
6. Отозвать доступ у записи участника. Владельца отозвать нельзя.

База `workspace.sqlite`: Tauri `app_local_data_dir()` для `studio.localai.desktop.dev`. На Windows обычно `%LOCALAPPDATA%\studio.localai.desktop.dev\workspace.sqlite`. SQLite не зашифрован: это не secret store. Приложение открывает БД лениво при первой операции с комнатами. Runtime query `persistence: not_checked` означает, что **диагностический запрос** состояние БД не проверяет.

Локальный owner UI обновляет выбранную комнату после собственных записей и раз в секунду, чтобы видеть изменения peers. Network screen получает native WSS state/projection раз в секунду; собственно network sync — в Rust. Отображаются последние 100 сообщений, наличие более ранних явно отмечено. Edit/rename доступны через typed command CLI; смена preset-роли и revoke — в local owner UI.

### Локальный CLI

```sh
cargo run -p las-host-cli -- --database ./local-room.sqlite room-create --command-id 11111111-1111-4111-8111-111111111111 --name "My room" --owner "Local owner"
cargo run -p las-host-cli -- --database ./local-room.sqlite room-list
cargo run -p las-host-cli -- --database ./local-room.sqlite room-snapshot --room-id <ID>
```

`room-command --room-id <ID> --command-id <UUID>` читает один JSON из stdin (не shell). Например `{"type":"post_message","text":"Hello"}`. Не менять command ID при retry неизменённой команды; изменение payload требует нового ID. Для `rename_room`, `add_member`, `revoke_member` передавайте текущую `expected_version` комнаты; для `edit_message` — сообщения. Формы команд: [P1.2 contract](architecture/P1.2-local-storage.md).

Это локальная административная утилита от владельца OS/БД, **не способ аутентификации по room ID**. Renderer не выбирает actor и path. Ни один CLI command не открывает сетевой порт.

Оба desktop-сценария автоматизирует `scripts/desktop-smoke.mjs` через Playwright CDP к созданному им WebView2. Тест проверяет совпадение native PID, создаёт данные через UI и проверяет те же message IDs после настоящего перезапуска процесса. HTML в сообщении отображается как текст. Новая БД и отдельные WebView profiles создаются во временной папке; пользовательская БД не затрагивается. Debug-only `LAS_TEST_DATA_DIR` задаётся только test harness, не принимается из renderer и не поддерживается в release build.

Smoke на время теста включает **неаутентифицированный локальный debug endpoint** на случайном loopback port. Не использовать это окружение для секретов или обычной эксплуатации; не запускать тест на общей недоверенной OS session. После теста закрывается только созданное им дерево процессов и удаляется его временный профиль. Обычный запуск приложения CDP не включает.

## Сеть и границы безопасности Phase 1

- IPC allowlist в `src-tauri/build.rs`/capability включает только runtime/room/network operations для локального окна `main`. Renderer не получает session credential/TLS private key и не выбирает principal/path БД.
- AppManifest включает контроль разрешений пользовательских команд; capability не даёт shell/filesystem/network plugins и remote origins.
- Production CSP запрещает внешние connections, frames и unsafe scripts. Dev CSP отдельно разрешает local Vite/HMR.
- Room API слушает только после explicit Host start, HTTPS/WSS only. Native client использует введённый trusted public PEM, без disable certificate verification и redirects/proxy. Browser Origin отклоняется.
- TLS private keys и client session credentials — OS keyring; public metadata в app directory. SQLite хранит verifiers, не исходные tokens. Нет внешних AI calls.
- SQLite хранит данные комнаты и canonical commands для dedup, а не секреты. Audit не содержит текстов сообщений. Владелец OS имеет доступ к БД; app RBAC от него не защищает.
- WebView2 может создавать системные cache/profile файлы; приложение не обещает отсутствия OS-level фоновых операций.
- `npm audit` относится к npm-зависимостям. Rust dependency advisory audit пока отдельно не настроен; не заявлять, что все crates прошли security audit.

## Почему такие версии JS tools

Зависимости зафиксированы точно, транзитивные — lockfile. Vite 6.4.6 выбран как совместимый с имеющимся Node 20.18.1; новые major Vite требуют более нового Node. Vitest 4.1.12 совместим с Node 20 и заменил первоначально проверявшийся 3.x после dependency audit. Текущий audit не сообщает известных npm advisories. Обновления major — отдельная проверяемая задача, без автоматического `audit fix --force`.

Rust compiler зафиксирован в `rust-toolchain.toml` на 1.100.1; Cargo dependencies — в `Cargo.lock`. Если rustup ещё не имеет этого channel под версионным именем, первый cargo-вызов может скачать его, даже если stable сейчас указывает на ту же версию.

Tauri icons воспроизводимо созданы из `apps/desktop/src-tauri/icons/source.svg` командой:

```sh
npm run tauri --workspace @local-ai-studio/desktop -- icon src-tauri/icons/source.svg
```

Наличие сгенерированных mobile icon variants не означает поддержку Android/iOS: целевые платформы продукта — desktop.

## Типичные ошибки

- `cargo not found`: открыть новый терминал после rustup или обновить PATH только для текущего процесса.
- `link.exe not found`: проверить C++ workload через `check:environment`; перезапустить installer, не подменять target на GNU ради обхода.
- Нет SDK: установить Windows SDK через поддерживаемый Microsoft installer.
- IPC-кнопка disabled в браузере: это ожидаемо; запустить desktop, не добавлять mock fallback.
- `test:desktop` не находит binary: сначала `npm run desktop:build`.
- Изменили frontend: пересобрать desktop перед smoke, иначе тестируется предыдущий встроенный bundle.

## Следующий инкремент

Ручная проверка P1.6 ведётся отдельно по [LAN/platform checklist](phase1-acceptance.md). Возможности холста перечислены в [контракте Phase 2](architecture/PHASE2-workspace.md). Провайдеры, бюджеты и общий пул описаны в [контракте Phase 3](architecture/PHASE3-ai-gateway.md). После `npm run desktop:build` можно запустить `npm run test:ai` с выделенными записями Credential Manager, локальным тестовым API и двумя desktop-процессами.
