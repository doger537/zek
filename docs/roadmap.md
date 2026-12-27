# План реализации и приёмки

Статусы: **этап 0, P1.1–P1.5, Holst/Kanban Phase 2, AI Gateway Phase 3 и планирование Phase 4 реализованы. Phase 5 принята для документированного Windows-сценария: события/replay, очередь ревью и локальная параллельность. В Phase 6 реализован локальный Windows-сценарий Git/Node: Docker-проверки, AI-ревью и подтверждённое обновление целевой ветки в bare-репозитории. Ручная приёмка P1.6 и проверки с реальными платными ключами отложены. Phase 7–9 не начаты.** Чек-листы ниже — целевые критерии, не заявление о полной приёмке продукта.

## Этап 0 — архитектура и контракты

Результат: ADD, схема компонентов/каталогов, Host/Client, AI Gateway, Bridge, LASP, модели данных, state machines, Git flow, безопасность, риски и этот план.

Проверка: тесты protocol schema и отрицательных примеров, сохранённый первоисточник, трассировка к ТЗ, диагностика окружения. Архитектура будет корректироваться решениями с указанием причин. Это **не** рабочий desktop MVP.

## Phase 1 — Core Infrastructure

### P1.1 — воспроизводимый skeleton

**Завершено на Windows:** Rust/Tauri toolchain, application crate, диагностический CLI, desktop shell/React, настоящий read-only IPC, сборка и native WebView2 smoke. Проверки и ограничения: [status.md](status.md). Domain/storage/host/client crates вводятся с первой рабочей логикой, а не пустыми заглушками.

- Подготовить Rust MSVC/C++ toolchain с разрешения владельца.
- Создать минимальные domain/application/storage/host/client crates, host CLI и Tauri + React.
- Root workspace commands, lockfiles, форматирование, lint, test, build.
- Desktop открывается без фиктивных комнат/участников и без избыточных IPC permissions.

Проверка: Rust unit smoke, headless startup/shutdown, frontend typecheck/build, реальный запуск Tauri на Windows. Не добавлять пустые crates только ради дерева: создавать при появлении первого поведения.

### P1.2 — durable room и membership

**Реализовано:** SQLx/SQLite migrations, local owner bootstrap, комнаты, одна preset-роль/member, add/revoke, chat post/edit, rename, atomic events/audit/dedup, consistent bounded snapshot. Настраиваемые multi-role permissions и identity/auth относятся к дальнейшим задачам. Проверены migration upgrade, duplicate/concurrent writes, cross-room FK, rollback и реальный process-kill/WAL recovery. Локальный CLI и desktop UI работают с настоящими данными; desktop restart сохраняет message IDs/содержимое. Полный scope: [контракт P1.2](architecture/P1.2-local-storage.md).

- SQLite migrations, owner bootstrap через локальный interface.
- Rooms, members, roles; transaction boundary + audit + event journal.
- Chat persistence как первый законченный use case.

Проверка: temp SQLite, foreign keys, duplicate command, expected_version conflict, crash/reopen, migration upgrade, no secrets in state.

### P1.3 — auth и transport contracts

Реализовано: OpenAPI/Room sync schema, HTTPS/WSS с explicit PEM trust без bypass, приглашения, sessions/expiry/rotation/revoke, OS keyring, middleware limits/Origin policy и транзакционные session+membership checks. Сервер default loopback; explicit LAN bind, firewall автоматически не меняется. Preset-role change/revoke поддержаны; произвольные multi-role permissions пока нет. [Контракт](architecture/PHASE1-network.md).

- Room API OpenAPI/schema до реализации endpoints.
- TLS onboarding, invitations, sessions, expiry/rotation/revoke.
- Server-side RBAC, cross-room checks, CORS/Origin policy, лимиты.
- Loopback по умолчанию; LAN включается только после security tests.

Проверка: unauthorized/forbidden, expired/used invitation, revoked session, untrusted certificate, role change на активном соединении, secret redaction.

### P1.4 — snapshot / replay / live sync

Реализовано: snapshot+durable journal replay, WSS ACK, reconnect, heartbeat/presence, resync-required. Проверены snapshot→subscribe race, disconnected writes, actual host restart, будущий/неверный ACK и heartbeat timeout. Используется bounded чтение SQLite journal каждые 250ms, а не недолговечный broadcast-only канал. Offline outbox не реализован; повтор команды требует сохранённого command ID.

- Согласованный snapshot, durable event sequence, ACK, reconnect cursor.
- Snapshot→subscription без потери событий, dedup, slow consumer handling.
- Heartbeats и presence без потери membership/истории.

Проверка: два клиента; disconnect во время commit; crash после commit до broadcast; повтор/задержка; cursor gap/resync; bounded queue overflow.

### P1.5 — desktop room и чат

Реализовано: desktop host/start/stop, explicit LAN/trust, invites, join, сетевой чат, реальные statuses/presence, OS keyring restore, session refresh/logout, роль/revoke в локальном owner UI. Windows E2E с двумя отдельными desktop-процессами и разными SQLite пройден. CLI backup/restore с revoke restored sessions также проверен. Это не two-machine LAN acceptance.

- Создать/запустить host, подключиться к host, принять приглашение.
- Список участников и реальные connection states.
- Чат, история, pending/failed/committed состояния и retry без дубликатов.
- Настройки подключения и понятные ошибки; credentials в OS store.

Проверка: component tests + реальные desktop E2E. Нет кнопок, ведущих к несуществующим AI/Holst/Preview функциям.

### P1.6 — приёмка фазы

**Частично:** автоматические Windows checks и multi-process TLS/WSS desktop E2E пройдены. **Два физических компьютера и Linux/macOS builds не проверены.** Пользователь разрешил продолжить Phase 2 до ручной приёмки, статус P1.6 не изменился. Чек-лист: [phase1-acceptance.md](phase1-acceptance.md).

Демонстрация: **два компьютера** в LAN/VPN → один host → защищённое подключение → участники/чат → отключение клиента → reconnect → restart host → сохранённая история. Observer не выполняет запрещённые мутации; revoked участник больше не получает данные.

Документы: запуск на Windows, TLS trust, network/firewall instructions без автоматического открытия доступа, backup/restore, troubleshooting. Сборки Linux/macOS либо проверены на соответствующих системах, либо честно отмечены как неподтверждённые. Кроссплатформенная готовность заявляется только после platform matrix tests.

**Gate:** рабочий сценарий, автоматические проверки auth/storage/sync, документированные ограничения, отсутствие известных critical defects в реализованном scope. Нет перехода к Phase 2 на основании одного frontend mockup.

## Phase 2 — Holst и Task Management

Работают блоки и стрелки, изображения, группы/секции, встроенные шаблоны, перемещение/размер/цвет, автосохранение, версия и undo/redo последнего собственного изменения, комментарии и история. Kanban поддерживает теги, исполнителя, критерии, зависимости, связь с идеей и ручную приёмку. Объём и ограничения: [PHASE2-workspace.md](architecture/PHASE2-workspace.md).

Инкременты: typed board elements → совместные element updates → comments/history/autosave → tasks/tags/DAG → Kanban и разрешённые переходы.

Проверки: два клиента редактируют разные/один элемент; stale version; undo чужих изменений не затирает их; reload после autosave; cycle rejection; concurrent dependency edits; permission tests.

Демонстрация: совместная идея → связанные задачи → назначение/изменение статуса → reconnect без потери данных. Done для manual-only задач требует явной acceptance policy, а не фиктивного Git pipeline.

## Phase 3 — AI Gateway

Реализовано: [Phase 3](architecture/PHASE3-ai-gateway.md), пять вариантов подключения, системное хранение, выбор контекста, проверка JSON, учёт usage и денежный резерв, защищённая передача общей заявки владельцу ресурса и отзыв. Вызов общей модели подтверждается вручную на машине владельца. Personal API работает как ручной перенос выбранного результата из IDE в чат; автоматические мосты — Phase 5. Онлайн-приёмка с реальными платными ключами не проведена, ответы пока запрашиваются целиком.

Инкременты: normalized provider interface → OpenAI-compatible adapter → независимый provider adapter → scoped context/structured response → usage/budget reservation → shared local resource grant → participant-local gateway worker.

Personal API означает отсутствие ключа в host: только результаты от локального инструмента; конкретный внешний adapter полноценно подключается в Phase 5. Не выдавать ещё не подключённую IDE за готовый Personal API путь.

Проверки: errors/rate limits/cancel/stream interruption, unsupported capability, schema-invalid model output, parallel budget race, revoke, redaction. Unit tests используют doubles; реальный opt-in provider smoke выполняется только с разрешённым ключом/лимитом и учитывается отдельно.

Демонстрация: реальный запрос к настроенному провайдеру, usage и отказ при лимите; ресурс с удалённой машины — только после появления worker. Нет фиктивных token/cost counters.

## Phase 4 — Agent System

Реализация: [планирование и назначения](architecture/PHASE4-agents.md). Контекст выбранных блоков Holst, Project Architect, Task Planner, Contract Manager, статусы и повтор этапов, атомарная публикация, версионирование контракта и детерминированные назначения с подтверждением.

Проверки: structured outputs, approvals до массового создания задач, DAG, contract version invalidation, scheduler hard filters/stable tie-break/load scoring, context scoping/token budget.

Демонстрация: выбранная область Holst → предложения архитектуры/задач/контрактов → человеческое подтверждение → объяснимое предложение исполнителей. ИИ не назначает себе полномочия.

## Phase 5 — External Agent Bridge

[Мост внешних агентов](architecture/PHASE5-bridge.md): WSS с валидатором запросов/ответов/событий LASP, heartbeat, replay устройства в сохраняемом окне, восстановление актуальной аренды, контекст задачи, передача текстового отчёта и diff, отмена и отсечение поздних результатов. `request_review` ставит Git-результат в устойчивую очередь без выполнения pipeline, `error_report` сохраняет ограниченную диагностику. Git-проверка объектов на Host и интеграция относятся к Phase 6.

Поддерживаются встроенный OpenCode CLI v2 и локальный MCP stdio для получения контекста из Codex или VS Code/Copilot. Отправка результатов для обоих вариантов выполняется в Studio.

Проверки: версии, неизвестные операции, revoked/expired lease, duplicate submission, late result после reassignment, невозможность получить чужой context, invalid Git metadata. Runtime обязан соответствовать contract fixtures этапа 0.

Демонстрация: реальный внешний агент в собственной workspace получает задачу и scoped context, возвращает проверяемый commit/artifacts; host не считает это автоматическим Done.

## Phase 6 — Development и Git

Работают [проверка коммитов, контракт, промежуточный Git-коммит, ручное ревью, общий кандидат нескольких задач и продолжение пакета после текстовых конфликтов](architecture/PHASE6-integration.md). Node runner сохраняет `test` и `build` для точного SHA. [AI Reviewer](architecture/PHASE6-integration.md#обязательное-ai-ревью) допускается по свежим успешным проверкам и сохраняет структурированные замечания. [Локальное обновление target](architecture/PHASE6-integration.md#обновление-target-и-восстановление) — compare-and-swap с полной проверкой evidence, явным подтверждением SHA и сверкой после прерывания. Сетевой push, другие стеки и разрешение конфликтов неподдерживаемых типов файлов остаются вне проверенного сценария.

[Docker Desktop runner и диагностическая проба](architecture/PHASE6-execution.md) проверяются реальными Windows-сценариями.

Снимок Git blobs, manifest и план Node `test` → `build` сохраняются локально с проверкой целостности/устаревания. Runner использует подготовленный владельцем локальный образ с npm cache, сохраняет коды выхода и хвост вывода, поддерживает отмену и очистку после прерывания. Другие стеки пока не поддерживаются.

Локальная параллельность до четырёх задач использует эксклюзивные привязки worktree и обязательный clean status перед каждым запуском. Не обеспечивается OS sandbox или запрет изменений внешним редактором во время запуска; интеграция коммитов не доказывает происхождение каждой строки кода.

Проверки: dirty repo preservation, path/symlink safety, scripts в изоляции, failed mandatory check blocks AI review, review/test evidence pinned to SHA, concurrent target update, crash checkpoints, merge conflict без потери исходников.

Демонстрация: две независимые задачи/worktrees → реальные изменения → обязательные проверки → review → integration branch → final build → approval → target update. Отдельно воспроизвести конфликт и interrupted operation.

**Gate безопасности:** пока isolation backend не доказан, недоверенные tests/build/hooks не исполняются на host с полными правами.

## Phase 7 — Preview

Инкременты: approved launch config → sandbox lifecycle → logs/readiness → unprivileged embedded browser → authorized proxy/HMR → shared view.

Проверки: filesystem/network/resource restrictions, process-tree cleanup, port collision, startup failure, proxy auth/SSRF, отсутствие Tauri IPC и room credentials у проекта.

Демонстрация: host запускает веб-проект в изоляции; второй участник смотрит тот же session без локального запуска; reload/HMR/stop работают; ошибки видны, не скрыты.

## Phase 8 — Presentation

Инкременты: structured slides → editor → element collaboration/history/comments → scoped project data → presentation agents через общий gateway → PPTX/PDF export.

Проверки: concurrent edits, undo/versions, image limits, реальная provenance данных, deterministic export snapshot, открытие PPTX/PDF в независимом viewer, элементы PPTX остаются редактируемыми где формат поддерживает.

Демонстрация: два участника редактируют одну презентацию, ИИ создаёт подтверждаемое предложение, экспорт открывается и соответствует выбранной revision.

## Phase 9 — Advanced Features

Только после стабильных предыдущих gates: новые IDE/providers, visual feedback в Preview, более сложный scheduler, автоматический анализ проекта, глубокая связь Development/Preview/Presentation, расширенный recovery.

Для каждого расширения: отдельные scope/риски/контракт/тесты. Не превращать эту фазу в разрешение на скрытую автоматизацию или расход API.

## Общая Definition of Done

Рабочая логика + обработка отказов + тесты + документация + реальная демонстрация + отсутствие известных critical defects в scope. В отчёте разделяются: «реализовано», «проверено автоматически», «проверено вручную», «не проверено», «не реализовано». До появления CI локальные тесты не называются CI.
