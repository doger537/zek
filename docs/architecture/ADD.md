# Architecture Design Document — Local AI Studio

Версия: 0.1, 2026-12-19. **Статус: целевая архитектура продукта. Есть рабочие P1.1–P1.5 и Holst/Kanban Phase 2. Ручная LAN/platform-приёмка P1.6 отложена.** Текущие контракты: [P1.2](P1.2-local-storage.md), [network](PHASE1-network.md), [Phase 2](PHASE2-workspace.md); [чек-лист приёмки](../phase1-acceptance.md).

## 1. Назначение и границы

Local AI Studio координирует людей, IDE и агентов, но не заменяет IDE. Основной процесс: Holst → согласованная архитектура → задачи и контракты → изолированная разработка → проверки → контролируемая Git-интеграция → Preview → Presentation.

Целевые платформы: Windows, Linux, macOS. Первый исполняемый инкремент разрабатывается на Windows. Поддержка остальных платформ подтверждается сборками и тестами на них, а не только использованием Tauri.

### Качественные свойства

- Подтверждённая мутация переживает перезапуск процесса хоста.
- Нет двух авторитетных источников состояния комнаты.
- Повторы команд не создают дубликаты.
- Любая чувствительная операция имеет проверку прав и аудит.
- Ошибка адаптера не повреждает данные комнаты.
- При отсутствии провайдера/песочницы функция недоступна с объяснением, а не имитируется.
- LAN/VPN не считаются доверенной средой; сетевой режим использует защищённый транспорт.

### Не входит в первую версию

Host migration, активный multi-host, офлайн-редактирование с последующим merge, собственный VPN/NAT traversal, полная IDE, исполнение недоверенного кода без реальной изоляции, все возможные агентские адаптеры.

## 2. Основные решения

| Решение | Выбор и обоснование |
| --- | --- |
| Desktop | Tauri 2 + React + TypeScript: нативный lifecycle и web UI |
| Core | Rust, Tokio: типизированная модель и управляемая конкурентность |
| Host transport | Axum, HTTPS/WSS, JSON; TCP port 8000 — настраиваемое значение, не гарантия доступности |
| Persistence | SQLite через SQLx; migrations, foreign keys, WAL, короткие транзакции |
| Consistency | Один host-writer на комнату, optimistic concurrency сущностей |
| Delivery | At-least-once + deduplication; не обещаем exactly-once delivery |
| Sync | Snapshot + журнал упорядоченных событий + reconnect replay |
| Git | Вызов Git CLI с аргументами, без shell-конкатенации |
| AI | Capability-based адаптеры; никакой зависимости domain от SDK провайдера |
| Secret storage | OS credential store; в SQLite только ссылки на секреты |
| Collaboration v1 | Host-ordered element updates с version checks, без CRDT на первом этапе |
| Isolation | Отдельный execution backend; без доступной песочницы запуск недоверенного кода запрещён |

Использование конкретных библиотек TLS и credential store уточняется при подготовке Phase 1 на основании поддерживаемых платформ. Собственные криптографические примитивы не разрабатываются.

## 3. Схема компонентов

```mermaid
flowchart TB
  UI[React: Holst / Development / Preview / Presentation]
  Desktop[Tauri shell + narrow IPC]
  Local[Local service / connection manager]
  API[Axum host API + room sync]
  App[Application services + authorization]
  Domain[Domain: rooms / tasks / contracts / policies]
  DB[(SQLite + event journal + audit)]
  Scheduler[Deterministic scheduler]
  AI[AI Gateway + context + budget policy]
  Bridge[External Agent Bridge / LASP]
  Git[Git workspaces + integration coordinator]
  Runner[Isolated execution backend]
  Providers[External model providers]
  Agents[Agent adapters on participant machines]
  UI --> Desktop --> Local
  Local <-->|HTTPS / WSS| API
  API --> App --> Domain
  App --> DB
  App --> Scheduler
  App --> AI --> Providers
  App --> Bridge
  Bridge <-->|LASP| Agents
  App --> Git
  Git --> Runner
```

React не имеет прямого доступа к SQLite, произвольному filesystem или процессам. Недоверенный Preview не загружается в WebView с Tauri IPC permissions.

## 4. Модули и направление зависимостей

`domain ← application ← infrastructure / transport / desktop`. Domain не импортирует Axum, SQLx, Tauri или провайдерские SDK. Адаптеры реализуют ports application layer. Не создавать отдельный crate на каждую сущность: шесть стартовых crates ниже достаточно; более поздние модули выделяются при необходимости.

| Модуль | Ответственность | Основной интерфейс | Фаза |
| --- | --- | --- | --- |
| Domain | Инварианты, ID, роли, переходы | Чистые типы/функции | 1 |
| Application | Use cases, транзакционные границы, политики | Command handler / query service | 1 |
| Storage | SQLx, migrations, repositories, journal | UnitOfWork, RoomRepository, EventRepository | 1 |
| Host | HTTP/WS, auth middleware, limits | Versioned API | 1 |
| Desktop | Окна, lifecycle, local host handle, keychain | Narrow Tauri commands | 1 |
| Sync client | Snapshot/replay, cursor, reconnect | RoomConnection | 1 |
| Holst/tasks | Согласованное редактирование и Kanban | BoardService, TaskService | 2 |
| AI Gateway | Providers, budgets, usage, cancellation | ModelProvider, GatewayService | 3 |
| Coordination | Context, agents, scheduler | ContextBuilder, AssignmentPolicy | 4 |
| Bridge | LASP sessions, leases, adapters | AgentAdapter, BridgeService | 5 |
| Development | Git, checks, review, integration, recovery | GitWorkspace, CheckRunner, Integrator | 6 |
| Preview | Launch configs, isolation, proxy, process lifecycle | ExecutionBackend, PreviewService | 7 |
| Presentation | Slide document, collaboration, export | PresentationService, Exporter | 8 |

Интерфейсы в таблице — целевые архитектурные имена. В P1.2 введён application port `RoomRepository` с SQLx-реализацией; прочие интерфейсы создаются вместе с соответствующей логикой.

## 5. Структура каталогов

```text
local-ai-studio/
  AGENTS.md
  README.md
  package.json
  contracts/
    lasp/v0.1.schema.json         # существует
    lasp/v0.1.examples.json       # существует
    room/                        # существует: OpenAPI + sync schema
  docs/                          # существует
  scripts/                       # существует: environment checker
  tests/                         # существует: protocol contract tests
  apps/
    desktop/
      src/                       # существует: React status UI
      src-tauri/                 # существует: entry point, capabilities, read-only IPC
  crates/
    las-domain/                  # существует: room/chat/member-role commands, counters/invariants
    las-application/             # существует: runtime_info + RoomRepository port
    las-storage/                 # существует: SQLx SQLite + 4 migrations, sessions, Holst/Kanban
    las-protocol/                # существует: Room API/sync DTOs, не LASP runtime
    las-host/                    # существует: Axum HTTPS/WSS, TLS/keyring identity, limits
    las-client/                  # существует: explicit-root HTTPS/WSS + OS keyring credentials
    las-host-cli/                # существует: --check + local room commands + backup/restore
  adapters/                      # Phase 5+: отдельно версионируемые adapters
```

`src-tauri` использует общие Rust crates; сервер не зашивается только в desktop binary. Host CLI необходим для интеграционных тестов, диагностики и будущих headless-сценариев.

## 6. Host / Client

### Создание комнаты

1. Desktop генерирует локальную identity через поддерживаемую библиотеку/OS store.
2. Поднимает host service по умолчанию **только на loopback**.
3. Host создаёт комнату и владельца в одной транзакции, пишет аудит.
4. Сетевой режим включается отдельным действием: адрес bind, сертификат/доверие, firewall-инструкция, срок приглашения.
5. Пользователь видит реальный bind address, port и состояние запуска. Занятый port — ошибка, а не «Online».

### Подключение участника

```mermaid
sequenceDiagram
  participant C as Client desktop
  participant H as Host API
  participant D as SQLite
  C->>H: TLS connect; проверка доверия вне недоверенного канала
  C->>H: Redeem single-use invitation + device identity
  H->>D: Consume invitation + create membership/session (transaction)
  H-->>C: Session credentials + room metadata
  C->>H: Authenticated snapshot request
  H-->>C: Snapshot at sequence S
  C->>H: WSS subscribe after S
  H-->>C: Replay events S+1..N, then live events
  C->>H: Command(command_id, expected_version)
  H->>D: Authorize + mutate + event + command result (transaction)
  H-->>C: Committed result and correlated event
```

Доверие к сертификату устанавливается через доверенный CA или проверку fingerprint по независимому каналу. Кнопки «игнорировать TLS ошибки» нет. Одноразовое приглашение не заменяет TLS. Персональные секреты не включаются в invitation.

### Планируемый Room API v1

Отдельный от LASP интерфейс людей/desktop-клиентов. До реализации фиксируется OpenAPI и schema событий.

| Endpoint | Назначение | Правила |
| --- | --- | --- |
| `GET /health/live` | Процесс жив | Без room state, версий ОС и секретов |
| `POST /api/v1/invitations/redeem` | Обмен приглашения | Rate limit, single-use, expiry |
| `POST /api/v1/sessions/refresh` | Rotation session | Revocation check, replay policy |
| `DELETE /api/v1/sessions/current` | Logout | Отзыв на сервере |
| `GET /api/v1/rooms/{room_id}/snapshot` | Ролевой snapshot | Авторизация, sequence watermark |
| `POST /api/v1/rooms/{room_id}/commands` | Изменения состояния | command_id, expected_version, RBAC |
| `GET /api/v1/rooms/{room_id}/events` | WSS sync | Auth до выдачи событий, Origin policy |

Создание host/room и bootstrap владельца идут через локальный защищённый IPC/CLI, не через незащищённый публичный endpoint.

## 7. Persistence и синхронизация

- SQLite — authoritative store; UI state — только projection/cache.
- Foreign keys включаются на **каждом** соединении. WAL, busy timeout, `synchronous=FULL` для подтверждённых durable writes; длительные операции вне транзакций.
- Любая мутация содержит `command_id`, `room_id`, actor из authenticated session и `expected_version` затрагиваемой сущности.
- Dedup scope: `(room_id, principal_id, command_id)`. Повтор с тем же содержимым возвращает сохранённый результат; с другим содержимым — `IDEMPOTENCY_CONFLICT`.
- State update, event append и command result записываются атомарно. Успех возвращается только после commit.
- `sequence` монотонен внутри комнаты и передаётся десятичной строкой, чтобы избежать потери точности JavaScript. Возможны пропуски, но не перестановки.
- Snapshot согласован на watermark S. Подписка after S сначала воспроизводит журнал, затем переключается на live без окна потери событий.
- WS broadcast — ускорение доставки, но не durable queue. Отставший клиент получает replay; overflow/disconnect не теряет подтверждённую запись.
- ACK означает «клиент применил события до S», а не commit нового изменения. Cursor сохраняется вместе с соответствующей локальной projection либо projection перестраивается с snapshot.
- При устаревшем cursor — `RESYNC_REQUIRED` и новый snapshot. Срок хранения журнала и dedup results объявляется сервером; нельзя обещать бессрочную идемпотентность после их удаления.
- На старте v1 журнал и dedup results не очищаются автоматически. Объём контролируется; retention/compaction вводится отдельно с тестами.
- UI не показывает optimistic update как подтверждённый. Отклонённая версия — конфликт с актуальной сущностью, не silent overwrite.

Presence эфемерна: heartbeat и timeout отмечают соединение, но не удаляют задачи. Время сервера применяется для expiry; локальные часы клиента не авторитетны.

## 8. AI Gateway

```mermaid
flowchart LR
  Request[Task / user request] --> Auth[Permission + explicit data scope]
  Auth --> Context[Context builder: allowlist + token budget]
  Context --> Budget[Reserve budget + concurrency slot]
  Budget --> Route[Capability / model routing]
  Route --> Adapter[Provider adapter]
  Adapter --> API[Provider API]
  API --> Normalize[Normalized response + usage]
  Normalize --> Ledger[Settle usage / release reservation]
  Normalize --> Validate[Validate structured result]
  Validate --> Proposal[Persist proposal; approval for side effects]
```

`ModelProvider` описывает capabilities (streaming, structured output, tool calls), models, deadlines, cancellation и normalized errors. Не все провайдеры поддерживают одни функции. Первыми реализуются OpenAI-compatible и один независимый provider; остальные честно `not_implemented`.

- **Personal API:** только разрешённые результаты от локального инструмента; host не получает ключ.
- **Shared pool:** owner явно задаёт модели, участников, лимиты и revoke. References на ключи хранятся только на машине-владельце. Если ресурс на другом компьютере — вызов через его авторизованный gateway worker, не пересылка ключа host. Это отдельный последующий инкремент Phase 3.
- Host вправе координировать budget, но untrusted peer не может доказать истинную стоимость провайдера. Учёт помечает источник и достоверность.
- Reserve worst-case budget до вызова; неизвестная цена — запрет расходуемого shared call до настройки цены/жёсткого лимита. Финальная стоимость зависит от provider usage и тарифов; показывать estimate отдельно.
- Не повторять автоматически платный запрос при неоднозначном timeout без provider idempotency/reconciliation. Ошибка может означать, что провайдер уже выполнил запрос.
- Ответ LLM — недоверенное предложение. Tool execution проходит ту же политику прав, что пользовательская команда.

## 9. External Agent Bridge

```mermaid
flowchart LR
  Host[Tasks / scoped context / leases] <--> Bridge[LASP bridge]
  Bridge <-->|Authenticated WSS| Adapter[Participant-local adapter]
  Adapter <-->|Documented native interface| Agent[External tool]
  Agent --> Workspace[Local task worktree]
  Workspace --> Result[Commit / branch / diff metadata]
  Result --> Bridge
  Bridge --> Verify[Artifact and Git verification]
  Verify --> Review[Checks and review; not auto-Done]
```

LASP — собственный протокол, не сторонний стандарт. Он не является универсальным API для всех IDE. Подробности и схема: [LASP](../protocols/LASP-v0.1.md).

Адаптер обязан объявить реальные capabilities. Первый адаптер выбирается после проверки официального поддерживаемого API; управление кликами в чужом UI и выдуманные endpoints не считаются интеграцией. Разработка OpenCode adapter требует отдельного исследования актуальных поддерживаемых SDK/API на Phase 5.

## 10. Детерминированная координация

Scheduler сначала исключает offline, revoked, capacity-exhausted исполнителей, незавершённые dependencies и отсутствие обязательных tags/tools/resources. Затем рассчитывает объяснимый score по дополнительным tags и загрузке; при равенстве — стабильная сортировка по ID. Приоритет сортирует **задачи**, но не обходит ограничения исполнителя. Результат — предложение с причинами, а не скрытое назначение. Ручное назначение также не обходит права и safety constraints.

Contract Validator выбирает адаптер по формату: OpenAPI request/response validation, JSON Schema, TypeScript compiler, AST/language-specific проверки. Не использовать regex как универсальную проверку языка.

Pre-review сохраняет exit code, tool version, command specification, bounded logs, source commit и длительность. Обязательная ошибка блокирует платный AI Review.

## 11. Git и интеграция

1. Привязать репозиторий с явным согласием и проверить рабочую директорию. Не выполнять destructive cleanup.
2. Создать task branch/worktree на компьютере исполнителя от известного base commit.
3. Получить commit/branch и список изменений; убедиться в доступности объектов в разрешённом remote. Одной строки SHA от агента недостаточно.
4. Проверить ожидаемый base и source SHA, scope файлов, контракты и локальные проверки.
5. Выполнить AI Review, если оно настроено и обязательно по policy. При недоступном обязательном reviewer блокировать pipeline, а не пропускать проверку.
6. Запустить тесты в execution backend. Все evidence привязаны к точному commit и версиям policy/contracts.
7. Сериализовать integration operations на репозиторий. Создать отдельную integration branch от текущего target.
8. Merge source SHA, затем сборка и smoke tests **итогового** commit. Новые изменения target инвалидируют старую готовность.
9. Требуемый reviewer/Team Lead одобряет точный integration SHA. Обновление target — compare-and-swap ожидаемого SHA; при гонке повторить интеграцию/проверки.
10. Сохранить audit и provenance; не делать force push в main. Rollback опубликованных изменений — отдельный проверяемый revert, не reset истории.

При conflict сохранить base/ours/theirs и worktree. Conflict Resolver создаёт предложение, которое повторно проверяется. Хуки Git и filters могут выполнять код: операции с недоверенными репозиториями используют ограниченный config и изоляцию; никогда не доверять project hooks автоматически.

## 12. Holst и Presentation

Общий механизм документов: document → elements со стабильными ID, координатами, размерами, z-order, typed content и style. Обновления element-level с expected_version; параллельные независимые элементы не конфликтуют. Для редактирования одного элемента — краткоживущий lease/lock и явный конфликт, без обещания Google Docs-style посимвольного merge в v1.

Undo — новая компенсирующая команда с version check, а не удаление глобальной истории. Autosave означает подтверждённый host commit. Images — assets с лимитами, не произвольный файловый путь. HTML/scripts в text запрещены или строго sanitized.

Слайды остаются структурированными. Экспорт PPTX/PDF работает через отдельный exporter с тестами layout и реального открытия файлов; не выдавать скриншот слайда за редактируемую презентацию.

## 13. Preview и execution

Launch config содержит список разрешённых программ/аргументов, workspace, env references, ports, readiness probe, resources и network policy. Наличие launch config в репозитории **не является** согласием на исполнение.

`ExecutionBackend` предоставляет start/status/logs/cancel/cleanup и capabilities изоляции. Песочница ограничивает filesystem, network, CPU/RAM/processes и секреты. Docker сам по себе не гарантирует безопасной конфигурации. Windows/Linux/macOS backends могут различаться; неподдерживаемая конфигурация закрывается fail-closed.

Preview proxy выдаёт авторизованный доступ к конкретной session, поддерживает требуемый HMR/WS и не становится открытым proxy/SSRF endpoint. Cookies/headers room auth не передаются проекту. Нельзя загружать проект в привилегированный Tauri webview. Экранные комментарии — более поздняя фаза.

## 14. Сбои и эксплуатация

- Host crash: транзакции, journal replay, recovery scan незавершённых operations. Host не мигрирует автоматически на другую машину.
- Agent disconnect: lease expiry, attempt → interrupted; reassignment только с новой generation. Поздний result старой попытки не интегрируется.
- Backpressure: bounded queues; отсоединение медленных клиентов с последующим replay.
- Backup: SQLite backup API/согласованный snapshot; нельзя просто копировать один `.sqlite`, игнорируя WAL.
- Schema migration: backup, migration transaction где возможно, понятный отказ при ошибке; не обещать универсальный downgrade.
- Logs: structured tracing с correlation IDs, без содержимого секретов/полного контекста по умолчанию. Audit хранится в той же trust boundary host, не объявляется защитой от владельца ОС.

## 15. Проверки и критерии готовности

Domain unit tests, application tests с failure injection, SQLx integration tests на реальной временной SQLite, HTTP/WS multi-client tests, frontend typecheck/component tests, desktop E2E, matrix сборок по ОС. Проверки транспорта и auth идут до LAN-demo. Точные критерии фаз — [roadmap](../roadmap.md).

## 16. Риски и открытые решения

| Риск/ограничение | Решение/следующий шаг |
| --- | --- |
| Rust/C++ toolchain первоначально отсутствовал | Установлен с согласия владельца; P1.1 Windows build/smoke пройдены |
| TLS onboarding в LAN сложнее HTTP по IP | Явное доверие сертификату; тест двух устройств |
| Host — single point of failure | Backup/recovery; migration не обещается в v1 |
| Windows/macOS isolation различается | Отдельный research spike до execution features |
| Tauri CSP и разные WebView | Platform smoke tests; минимальные IPC capabilities |
| Provider API и цены меняются | Адаптеры, versioned price config, integration tests без секретов в CI |
| У инструмента может не быть public integration API | Не поддерживать до появления честного адаптера |
| Snapshot/journal растут | Size monitoring; retention вводится с курсорами и resync policy |
| LLM hallucinations/prompt injection | Скоуп контекста, structured validation, approvals |
| Сложный совместный rich-text | Element-level concurrency сначала; CRDT только по измеренной потребности |
| Лицензии, telemetry, распространение | Решение владельца до публикации; telemetry по умолчанию выключена |

Принятие этой архитектуры не подтверждает работоспособность продукта. Phase 1 начинается с небольших проверяемых инкрементов, а не с генерации всех будущих модулей.
