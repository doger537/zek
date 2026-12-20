# Безопасность и модель угроз v0.1

**Архитектурные требования.** В Phase 1 реализованы Tauri capabilities/CSP, SQLite atomic writes, preset RBAC, HTTPS/WSS с явным доверием PEM, invites/sessions/rotation/revoke, OS keyring, replay/ACK/reconnect и базовые resource/rate limits. LAN/platform приёмка ещё не выполнена: [checklist](../phase1-acceptance.md). Настраиваемые permission sets и execution isolation ещё не реализованы. Local ownership определяется native binding текущей БД; room/member/device UUID не являются credentials.

## 1. Активы и границы доверия

Активы: исходники, личные/общие API-ресурсы, identities и session credentials, содержимое комнаты, бюджет, целостность Git history, процессы/файлы машины, artifacts, журнал решений.

Trust boundaries:

1. UI ↔ Tauri IPC ↔ OS.
2. Desktop client ↔ сеть ↔ Host.
3. Host services ↔ SQLite / credential store.
4. Host ↔ agent adapter ↔ внешний инструмент.
5. Gateway ↔ provider; данные покидают локальную среду только по разрешению.
6. Coordinator ↔ sandbox ↔ пользовательский/сгенерированный код.
7. Preview application ↔ пользовательский renderer; у Preview нет привилегий оболочки.

Владелец host OS контролирует машину и БД. RBAC приложения не защищает от администратора этой ОС. Задача personal API — не передавать ключи host вообще; shared resource требует доверия владельцу исполняющей машины. Не обещать «нулевое доверие к хосту» при центральном хранении общего контента.

## 2. Идентификация и подключение

- TLS для LAN/IP/VPN, WSS для событий. Никаких секретов в URL/query string.
- Проверка host identity через доверенный CA либо сверенный вне канала fingerprint. Не отключать проверку сертификата для IP-connect.
- Приглашение ограничено комнатой, сроком и начальной ролью, single-use с атомарным consume.
- В БД — только verifier приглашения/session credential, не исходное значение. Использовать стандартные библиотеки и CSPRNG, не собственную криптографию.
- Credentials хранятся в OS store. Для WebSocket preferred Rust-side connection; если browser transport необходим — отдельный короткоживущий одноразовый ticket через authenticated request, не долгоживущий token в URL.
- Точная схема rotation/replay detection фиксируется API-contract тестами до LAN режима.
- Не включать wildcard CORS. Проверять Origin при WS handshake, но не считать его заменой authentication.
- Bind на loopback по умолчанию. Изменение bind/firewall — явное действие владельца.

## 3. RBAC и capabilities

Права проверяются на сервере на каждой команде, query, подписке, artifact download, replay и gateway call. Agent получает подмножество owner permissions и task scope.

Начальные roles — presets, permissions настраиваются. Host ownership — отдельно от произвольного названия роли, чтобы пользовательская роль «Host» не давала права остановить сервер.

| Действие | Host | Lead | Developer | Reviewer | Observer |
| --- | --- | --- | --- | --- | --- |
| Читать разрешённое состояние/чат | Да | Да | Да | Да | Да |
| Писать чат | Да | Да | Да | Да | Нет по умолчанию |
| Редактировать Holst/задачи | Да | Да | Да в scope | Комментарии/review | Нет |
| Назначать чужие задачи/менять контракты | Да | Да | Нет по умолчанию | Нет по умолчанию | Нет |
| Отправить changeset своей задачи | Да | Да | Да | По назначению | Нет |
| Одобрить review | При разрешении | Да | Нет для собственного изменения | Да, не своё изменение | Нет |
| Интеграция target branch | Да по policy | Да по policy | Нет | Только approval по policy | Нет |
| Управлять membership/roles | Да | Ограниченно | Нет | Нет | Нет |
| Включить LAN/остановить host | Только владелец host | Нет | Нет | Нет | Нет |
| Выдать shared API grant | Только владелец ресурса, независимо от роли | То же | То же | То же | То же |

Separation of duties настраивается, но не отключается незаметно. Self-approval запрещён для политик, требующих независимого review. Последний владелец не может случайно отозвать собственный доступ без передачи ownership.

## 4. Основные угрозы и меры

| Угроза | Требуемая защита | Проверка |
| --- | --- | --- |
| Посторонний в LAN | TLS, invitation, session auth, rate limits | Отказ без credentials, неверному host trust |
| Replay/duplicate command | Idempotency key + request fingerprint + актуальные права | Повтор после commit, разные payload с одним ID |
| Подмена чужого room/task ID | Object-level authorization, composite room links | Cross-room tests на каждом endpoint |
| Revoked client продолжает получать данные | Close WS + session revoke + recheck на read/replay | Открытое соединение после revoke |
| UI XSS / malicious markdown | Plain text/sanitization, CSP, no unsafe HTML, no eval | Stored content rendering tests |
| Prompt injection из repo/agent | Контент — данные, не policy; scoped tools + approvals | Недоверенный текст не запускает команды |
| Path traversal / symlink escape | Canonical paths, repo root boundary, no following unsafe links, isolation | `../`, absolute/UNC paths, symlink tests |
| Shell injection | Executable+argument vector, no shell interpolation | Metacharacters остаются аргументами |
| SSRF через base_url/Preview | URL policy, explicit allowed targets, redirect/DNS checks | Metadata/loopback/private targets по policy |
| Secret leakage в logs/context | Redaction, no full prompt logging, allowlist context, OS store | Canary secret не появляется в logs/artifacts |
| Agent отправляет ложный success | Verify commits/artifacts/tests, state guards | Несуществующий SHA, stale result |
| Resource exhaustion | Payload/asset/log limits, bounded queues, timeouts, concurrency quotas | Oversized frame, slow consumer, flood |
| Злонамеренный dependency/build script | Approval + sandbox без host secrets | Build не читает произвольные host файлы |
| Расход API сверх лимита | Budget reservation, per-grant limits, concurrency control | Параллельные calls не обходят общий лимит |
| Stale review / race target update | Exact SHA evidence, CAS target update | Изменение target во время интеграции |
| Crash между commit и событием | Transaction journal + replay | Restart восстанавливает подтверждённое состояние |

## 5. Секреты

- Не сохранять secrets в `.env` репозитория, browser localStorage, room snapshot, LASP, audit или diagnostics.
- SQLite содержит только credential references/verifiers и redacted metadata.
- OS stores: Windows Credential Manager, macOS Keychain, Linux Secret Service через поддерживаемый adapter. Нет plaintext fallback. Если store недоступен — функция требует явного безопасного решения или отключается.
- Защита памяти — минимизация copies/lifetime; zeroization где поддерживается. Нельзя гарантировать полное отсутствие копий в managed/runtime/network buffers.
- Shared grant можно отозвать; уже ушедший провайдеру запрос не всегда можно отменить/обнулить стоимость.
- Export diagnostics проходит redaction; отправка наружу только по инициативе пользователя.

Реализация Phase 1: CSPRNG opaque tokens, стандартный SHA-256 verifier через sha2, TLS через rustls и поддерживаемые библиотеки. Backup/restore не включает OS keyring secrets; restore отзывает восстановленные sessions/invites, чтобы не воскрешать ранее отозванный доступ. SQLite не зашифрован и хранит контент комнаты; не помещать туда API-ключи/пароли. Эти меры — defensive engineering, не собственный криптографический протокол и не независимый security audit.

## 6. Недоверенный код и Preview

До Phase 6 определить backend изоляции, включая Git hooks/filters, linters и tests. Execution backend должен подтверждать filesystem/network/process/resource controls. Worktree и timeout не являются sandbox.

Без backend не выполнять недоверенные project scripts «временно без изоляции». Отдельная утилита диагностики окружения запускает только заранее заданные tool version queries; она не читает команды из репозитория.

Preview имеет отдельный unprivileged origin/webview, без room auth cookies и Tauri IPC. Proxy routes привязаны к session и membership; нельзя подставить произвольный upstream URL. При завершении session routes удаляются и процессы останавливаются с контролем process tree в поддерживаемой среде.

## 7. Начальные лимиты (проектные значения)

- LASP/room frame: до 256 KiB **в байтах** после decoding, до parsing при возможности; отдельные лимиты decompression.
- Chat: до 16 KiB UTF-8. Ограничение JSON Schema по числу символов само по себе недостаточно.
- Progress text: до 2000 символов; процент 0–100 или null.
- Artifacts идут отдельным ограниченным upload/download, не base64 в WS frame. На старте возможны только artifact references без upload implementation.
- Неизвестные операции/версии/поля отклоняются. Протокольное расширение требует version negotiation.
- Per-principal/IP rate limit и queue quotas выбираются в Phase 1 load tests. Значения становятся конфигурацией, а не hardcoded обещанием.

## 8. Gate перед сетевой демонстрацией Phase 1

1. Auth/RBAC не обходятся через query, WS и reconnect.
2. TLS trust работает на двух устройствах; invalid/untrusted identity отклоняется.
3. Session revoke прекращает дальнейшее чтение и мутации.
4. Повтор/перестановка команды не повреждают данные.
5. Нет секретов в logs/SQLite/snapshot/Git fixtures.
6. Есть backup/restore и crash-recovery tests.
7. Известные ограничения и инструкции подключения документированы.

Тесты протокольной схемы на этапе 0 **не закрывают** эти gates.
