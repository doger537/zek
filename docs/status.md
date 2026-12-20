# Состояние проекта

Обновлено: 2026-12-20.

## Граница задания

Пользователь отложил ручную LAN-проверку Phase 1 и попросил продолжить Phase 2.

**Работают P1.1–P1.5, Holst/Kanban Phase 2, AI Gateway Phase 3 и планирование Phase 4.** По отдельному запросу владельца добавлен рабочий экран разработки с локальным OpenCode. LASP, полный Git pipeline и изолированный запуск проекта относятся к следующим фазам. Ручная приёмка на двух физических компьютерах отложена; кроссплатформенная поддержка не подтверждена.

## Что работает

- Экран «Состояние системы» и служебные надписи убраны из интерфейса; IPC-диагностика осталась для тестов. Светлый Holst и тёмные разделы получили оформленные полосы прокрутки, меню и разворачиваемые панели с поддержкой уменьшенного движения.
- Kanban: компактные карточки с тегами, приоритетом и исполнителями, виды «Доска» / «Список», фильтры и редактор по запросу. AI Gateway: сводка по локальному профилю, схема маршрута и панели настроек, запроса и общего пула.

### Архитектура и P1.1

- Исходное ТЗ сохранено без изменений: `docs/requirements/master-prompt.txt`; digest проверяется тестом.
- ADD, data models, task/agent state machines, модель угроз, LASP draft и roadmap.
- Rust workspace с lockfile, compiler 1.100.1, Tauri 2 + React/TypeScript, реальный native IPC.
- Query процесса отдаёт реальные OS/arch/PID/version; host/persistence `not_checked` означает, что **диагностический query** не проверяет их, а не «сервер не реализован».

### P1.2 — устойчивые данные

- `las-domain`, application port `RoomRepository`, `las-storage` SQLx/SQLite.
- Комнаты и local owner bootstrap, membership, чат, rename/edit, version conflicts.
- WAL, FULL synchronous, foreign keys, BEGIN IMMEDIATE writer, atomic state/event/audit/dedup.
- Стабильные command IDs: одинаковый повтор возвращает прежний receipt; другой payload отклоняется.
- Пять preset-ролей, смена роли и revoke. Owner нельзя удалить/понизить/отозвать; Host не выдаётся приглашением.
- Snapshot последних 100 сообщений с флагом older history, без автоматического удаления.
- Проверены две независимые SQLite pools, migration upgrade, rollback на failure между writes, crash subprocess с незавершённой transaction.

### P1.3 — transport/auth

- `las-protocol`, `las-host` Axum HTTPS/WSS и `las-client` native Rust transport.
- Room OpenAPI + sync JSON Schema, отдельные от агентского LASP.
- TLS через rustls/AWS-LC; rcgen certificate с SAN и сроком один год; private key в OS keyring.
- Явное доверие public PEM; hostname/expiry/signature validation не отключаются. Нет TLS bypass/TOFU.
- Default loopback, LAN bind только с подтверждением владельца. Firewall не менялся.
- Single-use приглашения 10 минут; атомарный redeem → member/device/session, credential 24 часа.
- Credentials случайные CSPRNG, SQLite хранит только стандартные SHA-256 verifiers. Нет plaintext fallback.
- Session refresh rotation, used-refresh reuse отзывает family; logout/member revoke; active session checks в той же транзакции, что state/query/dedup.
- Native-only API: browser Origin отклоняется, credentials не передаются URL/renderer. Bounded bodies/frames/connections/handlers/rate limits/timeouts.
- Explicit certificate rotation на остановленном Host с предупреждением о повторном доверии клиентов.
- Security audit фиксирует создание/отзыв/refresh/reuse/часть auth-denials без token/content. Не обещаем полное forensic/security logging всех сетевых отказов.

### P1.4 — синхронизация

- Согласованный snapshot watermark, durable ordered event replay через WSS, ACK после применения snapshot.
- Небольшой серверный polling durable journal (250ms), не broadcast-only; post-commit события не теряются при обрыве.
- Client reconnect с bounded backoff, fresh snapshot после restart, real WSS presence/heartbeat/expiry.
- После revoke cached projection удаляется. Ранее уже отправленные сетевые данные невозможно отозвать задним числом.
- Cursor не сохраняется отдельно от projection; после перезапуска fresh snapshot. Не реализована durable offline queue.

### P1.5 — desktop и обслуживание

- Локальные комнаты/чат, роли/revoke; сетевой экран запуска/остановки Host, invitation/revoke, join/доверие PEM, сообщения, роли и online/offline/reconnecting states.
- Credentials после join сохраняются в Windows Credential Manager; после client restart восстанавливаются native-кодом. Public connection metadata не содержат token.
- Logout с remote revoke; отдельное **явное локальное забывание**, не выдаваемое за отзыв на недоступном Host.
- Consistent online backup через SQLite VACUUM INTO; restore только в новый файл, integrity check/migrations и обязательный revoke всех восстановленных sessions/invites.
- CLI local commands, backup/restore. CLI не запускает сетевой сервер; Host lifecycle управляется desktop.

### Phase 2 — Holst и Kanban

- Рабочее пространство в общей комнате и миграция `0004_workspace.sql`, доступ через локальный IPC и проверенную HTTPS-сессию.
- Идеи, заметки, текст, ссылки, стрелки, JPEG-копии изображений, группы/секции и два встроенных шаблона. Расположение, размер и цвет редактируются по версиям; устаревшая запись не перезаписывает чужую. Автосохранение подтверждается коммитом SQLite.
- Отмена и повтор последнего собственного изменения, комментарии и последние события; операция сохраняет историю.
- Kanban с девятью колонками, задачами, тегами, приоритетом, исполнителем, критериями, зависимостями и привязкой к идее. Конкурентные команды не образуют цикл, Done требует отдельной ручной приёмки.
- Роли проверяются на Host. Observer читает, Reviewer комментирует и принимает, остальные рабочие роли редактируют.
- Обновлён интерфейс Holst: светлая точечная доска, инструменты слева, палитры, панорамирование и масштаб. Карандаш, редактируемые стрелки и вложения синхронизируются в комнате. Байты файлов лежат отдельно от проекции рабочего пространства (`0006_workspace_attachments.sql`).
- TLS/WSS desktop-сценарий: правки в обе стороны, комментарии, идея → задача → Done, восстановление данных после перезапуска и проверка Observer. [Использование и границы Phase 2](architecture/PHASE2-workspace.md).

### Phase 3 — AI Gateway

- Экран AI Gateway: OpenAI, OpenAI-compatible, Anthropic, Gemini, DeepSeek; идентификатор модели вводится вручную.
- Конфигурация и ключ хранятся в одной записи системного хранилища, IPC возвращает только несекретные настройки. HTTP допускается только на loopback.
- Отправляются введённый запрос и явно приложенный контекст. Можно запросить JSON-план и проверить его форму. Показывается расход токенов от API, если он доступен.
- Локальный и командный учёт в SQLite: денежный резерв до отправки, сверка с usage, отказ при недостатке бюджета. Стоимость рассчитывается по заданным тарифам, неизвестный расход не освобождает резерв.
- Общий пул: один активный ресурс пользователя на комнату, назначаемый доступ, очередь и ручное подтверждение на машине владельца ресурса, где остаётся ключ. Возможны отмена до запуска и отзыв ресурса; автоматического повтора нет.
- Personal API: перенос выбранного результата из IDE в чат вручную, без передачи ключа. Автоматические IDE-адаптеры — Phase 5.
- Ошибки, таймаут и пределы размера обрабатываются в Rust. Потоковых ответов пока нет. Реальные платные API не вызывались в проверках. [Контракт и инструкция](architecture/PHASE3-ai-gateway.md).

### Phase 4 — планирование ИИ

- Project Architect, Task Planner и Contract Manager запускаются по отдельности с явным подтверждением отправки. Context Manager собирает данные только из выбранных текстовых блоков Holst и фиксирует их версии. Экран ведёт состояния этапов и сохраняет завершённые части черновика до публикации, сброса или выхода.
- Host/Team Lead публикует план, контракт и задачи Backlog одной версионированной командой. Проверяются зависимости и версии контекста. Контракт скачивается как `contract.json`; новые ревизии видны на связанных задачах и требуют ознакомления.
- Диспетчер учитывает теги, инструменты, ресурсы, доступность и загрузку. Назначение подтверждает человек, а Host повторно проверяет предложение перед записью. [Контракт Phase 4](architecture/PHASE4-agents.md).

### Рабочий стол разработки

- Основной экран: участники, очередь «Мои / Все», задача из Kanban, «Запрос / Код / Diff» и отдельный Preview справа.
- Локальная привязка уже созданного Git worktree к задаче, чтение текстовых файлов, Git Diff и проверка синтаксиса contract.json. Через AI Gateway можно явно запросить ревью diff.
- Поддерживаемый CLI OpenCode v2 в отдельном процессе, события через локальный IPC, ключ только для запуска, локальные сеансы, прерывание. Не подключается к общему OpenCode-сеансу и не пересылает ленту в комнату.
- Preview использует отдельный WebView с закреплённым loopback origin, без IPC-разрешений Studio. Проектный сервер запускается вручную. Подробности: [рабочий стол](architecture/development-workspace.md).

## Проверки

`npm run test:development`: настоящий OpenCode v2.6.4 с локальным тестовым API; показ ответа/событий и правка файла в отдельном Git worktree, обновлённый Diff, исходная ветка не изменена. Preview в отдельном WebView загрузился, вызов тестовой IPC-команды из него отклонён. Внешний или платный API не использовался.

| Проверка | Последний подтверждённый результат |
| --- | --- |
| `npm test` | 144 теста контрактов/документов/config, все пройдены |
| `npm run test:ui` | 25 тестов, включая геометрию холста |
| `cargo test --workspace --locked` | 54 Rust-теста, включая атомарную публикацию, проверку ролей и версий, `contract.json` и порядок назначения по загрузке. `crash_child` запускается родительским recovery test |
| `cargo fmt --all -- --check` | Пройдено |
| `cargo clippy --workspace --all-targets -- -D warnings` | Пройдено |
| `npm run build` / `npm run desktop:build` | TypeScript/Vite production frontend + Windows debug Tauri executable собраны |
| `npm run test:desktop` | Реальный WebView2/IPC/SQLite, restart с теми же message IDs, HTML-as-text и revoke — пройдено |
| `npm run test:network` | Пройдено: два desktop-процесса, чат по TLS/WSS, перемещение блока, изменение изгиба и конца стрелки, карандаш, текст, фото, импорт и скачивание вложения с идентичными байтами, шаблон, Kanban и восстановление после перезапуска |
| `npm run test:ai` | Пройдено в двух Windows desktop-процессах: профиль, бюджет, общий пул и Phase 4 — выбор контекста, отклонение неверного ответа, публикация, назначение, скачивание и смена версии контракта, ознакомление исполнителя. Использован локальный тестовый API |
| `npm audit` | 0 известных npm advisories по последнему registry audit |

Rust-тесты включают проверки TLS, приглашений и сессий, Observer/cross-room, смены роли, отзыва доступа, ACK и heartbeat, лимитов транспорта, backup/restore и восстановления после сбоя. Тесты Phase 2 проверяют конфликты версий, гонку при создании зависимости, ручную приёмку, шаблоны, циклы вложенности и отклонение неверного формата изображения.

Desktop smoke использует только собственные temp directories и test-generated UUID keyring entries; пользовательская БД не очищается. Секреты не включаются в screenshots (при отказе invitation/password fields редактируются на `[redacted]`). Скриншоты `.local/smoke/` — локальные артефакты, не tracked/published.

## Окружение

Windows x86_64; Git 2.45.1; Node 20.18.1/npm 11.13.0; Rust/Cargo 1.100.1 MSVC; C++ Build Tools 17.14.47, Windows SDK; WebView2 159.0.4402.72. Rust/MSVC установлены с согласия пользователя. Docker не требуется Phase 1. Настроен Git remote `https://github.com/doger537/zek.git`.

## Что осталось до полной приёмки Phase 1

1. **Два физических компьютера в LAN/VPN**: реальные адреса/доверие PEM, firewall/network availability, разрыв соединения и restart — ожидает ручного выполнения. Два процесса на одной машине это не заменяют.
2. Linux/macOS builds и platform smoke — не выполнены, cross-platform ready не заявляется.
3. Ручная эксплуатационная backup/restore проверка по инструкции на отдельной копии данных; автоматические SQLite/CLI tests пройдены.

Инструкция и checklist: [phase1-acceptance.md](phase1-acceptance.md). Сетевой контракт: [PHASE1-network.md](architecture/PHASE1-network.md).

## Известные ограничения

- Ранняя debug-сборка без installer/signing/release optimization/CI. Независимый security audit и Rust dependency advisory audit не выполнены; npm audit не покрывает crates.
- Preset-роли, одна роль/member. Произвольные permission sets, multi-role и ownership transfer не реализованы.
- Чат: последние 100 сообщений в UI; pagination/history export/retention не реализованы. Данные не удаляются автоматически.
- Pending command ID/draft переживает retry в текущем mounted экране, но не закрытие окна; нет durable offline outbox. При неизвестном результате сначала проверить историю.
- Ротация сертификата требует повторного доверия/подключения клиента, не автоматической замены roots.
- Недоступное/повреждённое keyring/connection metadata вызывает понятный отказ, не plaintext fallback или скрытый сброс.
- OS user/Host administrator имеет доступ к данным своей машины; SQLite не encrypted secret store.
- Host — single point of failure; нет host migration/NAT traversal/собственного VPN.
- Базовые connection/rate limits рассчитаны на небольшую команду, не гарантируют защиту от volumetric DoS.
- Holst: фотографии для предпросмотра хранятся как JPEG-копии; оригинальные файлы можно прикрепить до 2 МиБ. Нет форматированного текста. Отмена/повтор ограничены последним собственным изменением элемента. Нет устойчивых офлайн-черновиков и полной пагинации истории.
- Live-приёмка платных провайдеров отдельно с разрешённым ключом; автоматические проверки не расходуют платную квоту. Учёт — оценка по введённому тарифу, а не провайдерский счёт. Очередь пула не восстанавливается после перезапуска Host; бюджетные резервы сохраняются. Phase 5–9 не начаты.
