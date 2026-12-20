# Модели данных v0.1

**Целевая схема.** В Phase 1 реализованы комнаты, membership с одной preset-ролью, local owner bootstrap, chat/events/audit/dedup, devices, invitations/sessions/used credentials и security audit. Migrations: `crates/las-storage/migrations/`; ограничения: [P1.2](P1.2-local-storage.md) и [network](PHASE1-network.md). Произвольные permissions/multi-role и последующие фазы пока планируются. Device UUID — ID регистрации сессии, не hardware attestation. Не создавать таблицы всех девяти фаз заранее.

## Общие соглашения

- Сущности имеют UUID `id`, `room_id`, серверные `created_at`, `updated_at` в UTC; изменяемые агрегаты — `version`.
- `version`, event sequence и cursor по сети — неотрицательные десятичные строки; в SQLite — integer с проверкой диапазона.
- Внешние ссылки проверяются внутри одной комнаты: UUID не является разрешением доступа.
- Actor определяется сессией. Переданное клиентом поле author/role не повышает права.
- Неструктурированный текст ограничивается размером и не исполняется. Типизированные поля не прячутся в произвольный JSON.
- JSON допустим для версионируемого content, capabilities, event payload и tool-specific результатов с schema validation.
- Удаление критических сущностей — архивирование/tombstone, когда на них ссылается история. Секреты не попадают даже в tombstones.

## Phase 1 — комнаты, идентичности, чат, события

| Entity / таблица | Основные поля | Инварианты |
| --- | --- | --- |
| Room / `rooms` | id, name, owner_member_id, state, version | Не менее одного действующего владельца; ownership transfer отдельной командой |
| Member / `members` | id, room_id, display_name, state | Display name не уникальная identity; revoked не получает новые события |
| Device / `devices` | id, member_id, identity_reference, revoked_at | Credential reference, не private key |
| Role / `roles` | id, room_id, name, permissions, built_in | Пользовательские permissions — из известного registry |
| MemberRole / `member_roles` | member_id, role_id | Unique pair; одна комната |
| Invitation / `invitations` | id, room_id, verifier, expires_at, used_at, revoked_at, initial_role_id | Одноразовое, ограниченное временем; сырой token не сохраняется |
| Session / `sessions` | id, device_id, room_id, credential_verifier, expires_at, revoked_at | Rotation/revocation; session secrets только в OS store клиента |
| ChatMessage / `chat_messages` | id, room_id, author_member_id, text, version, edited_at, deleted_at | Пустое/слишком длинное сообщение отклоняется; права на edit/delete |
| CommandResult / `command_results` | room_id, principal_id, command_id, request_fingerprint, outcome, result, created_at | Composite unique; сохраняется атомарно с результатом команды |
| RoomEvent / `room_events` | event_id, room_id, sequence, type, schema_version, aggregate_id, aggregate_version, actor_id, command_id, payload, occurred_at | Unique room+sequence; только committed events |
| AuditEntry / `audit_entries` | id, room_id, actor_id, action, resource_id, outcome, correlation_id, timestamp, redacted_metadata | Append-only через application; нет credentials/content по умолчанию |

Presence не является историей membership: `connection_id`, `last_heartbeat`, `online_status` хранятся отдельно от устойчивого состояния. После рестарта хоста все старые соединения считаются disconnected.

### Минимальная ER-схема

```mermaid
erDiagram
  ROOM ||--|{ MEMBER : contains
  MEMBER ||--o{ DEVICE : uses
  DEVICE ||--o{ SESSION : authenticates
  ROOM ||--o{ ROLE : defines
  MEMBER ||--o{ MEMBER_ROLE : receives
  ROLE ||--o{ MEMBER_ROLE : grants
  ROOM ||--o{ INVITATION : issues
  ROOM ||--o{ CHAT_MESSAGE : stores
  MEMBER ||--o{ CHAT_MESSAGE : writes
  ROOM ||--o{ ROOM_EVENT : journals
  ROOM ||--o{ COMMAND_RESULT : deduplicates
  ROOM ||--o{ AUDIT_ENTRY : audits
```

### Транзакция команды

1. Проверить schema, размер запроса, authentication и membership.
2. Открыть короткую write transaction; найти dedup result и повторно проверить актуальные права.
3. Сравнить fingerprint канонического запроса; mismatch — idempotency conflict.
4. Проверить expected_version и domain invariant.
5. Изменить aggregate, добавить event, audit и command result.
6. Commit; только затем ответ и публикация события.

Read snapshot содержит только разрешённые клиенту данные, watermark и schema version, никогда session verifiers. При replay старых данных проверяются **текущие**, а не исторические права. Сохранённый dedup result не возвращается отозванному principal.

## Phase 2 — Holst и задачи

Реализованная компактная схема использует `workspace_items` с типизированным JSON, `block_revisions` и `workspace_comments`; миграция `0004_workspace.sql`. Зависимости, связи, вложенность и версии проверяются в SQLite writer transaction. Подробности: [Phase 2](PHASE2-workspace.md). Таблица ниже описывает целевую модель.

| Entity | Поля |
| --- | --- |
| Board | id, room_id, title, version |
| BoardElement | id, board_id, kind, position, size, z_order, content, style, parent_id, version, deleted_at |
| BoardConnection | id, board_id, source_element_id, target_element_id, labels, version |
| Asset | id, room_id, media_type, size_bytes, content_digest, storage_reference, owner_id |
| Comment | id, room_id, target_type, target_id, parent_comment_id, author_id, body, version |
| Task | id, room_id, title, description, status, priority, progress, version, acceptance_criteria, expected_outputs |
| TaskTag | task_id, tag_id, requirement_kind (`mandatory` / `preferred`) |
| Tag | id, room_id, normalized_name |
| TaskDependency | task_id, depends_on_task_id, kind (`finish_to_start` первоначально) |
| TaskContract | task_id, contract_version_id |
| TaskAssignment | id, task_id, executor_type, executor_id, proposed_by, approved_by, state, generation |
| TaskHistory | Через room_events с target task_id; не вторая несогласованная история |

Инварианты:

- DAG зависимостей; запрет self-edge и циклов, включая конкурентное добавление рёбер.
- Один активный executor на задачу; human и agent — разные типы, agent имеет owner.
- `progress` — подтверждённое сообщение исполнителя с источником, не таймер или выдуманный процент. Отсутствие прогресса — `null`.
- Статус не задаётся произвольной строкой: state machine и permissions.
- Готовность всех dependencies проверяется при назначении и начале работы.
- Размеры/координаты конечны и ограничены; parent groups не образуют циклы.
- Attachments не содержат абсолютных путей хоста; получение asset авторизуется.

## Phase 3–5 — модели, контракты и исполнение агентов

| Entity | Поля |
| --- | --- |
| ProviderConnection | id, owner_member_id, provider_kind, base_url_policy, credential_reference, state |
| ModelDefinition | id, provider_id, provider_model_name, capabilities, pricing_version |
| SharedResourceGrant | id, owner_id, model_ids, allowed_principals, budget_policy_id, expires_at, revoked_at |
| BudgetPolicy | id, currency, window, hard_limit, concurrency_limit, max_output_tokens |
| UsageReservation | id, request_id, grant_id, amount_reserved, state, expires_at |
| UsageRecord | id, request_id, model_id, input_tokens, output_tokens, cost_estimate, settled_cost, source, pricing_version |
| Contract | id, room_id, kind, name |
| ContractVersion | id, contract_id, version_number, schema_uri, artifact_id, content_digest, state, approved_by |
| Agent | id, room_id, owner_member_id, name, adapter_kind, availability_state, capability_version |
| AgentCapability | agent_id, tags, tools, runtime, resource_limits, supported_operations |
| AgentSession | id, agent_id, device_id, protocol_version, heartbeat_deadline, revoked_at |
| ExecutionAttempt | id, task_id, assignment_id, agent_id, generation, state, lease_expires_at, base_commit, started_at, finished_at |
| ContextBundle | id, task_id, attempt_id, manifest, source_versions, token_budget, expires_at |
| ResultSubmission | id, attempt_id, report, artifact_ids, submitted_at |

Связанный контракт — immutable version, не mutable «последний файл». Новый контракт помечает связанные задачи как требующие revalidation; ранее пройденные проверки не считаются актуальными автоматически.

Agent capabilities не являются разрешением. Доступ равен пересечению membership permissions, agent grant, task scope и текущего lease. Наличие общего API-ресурса не даёт права просматривать его ключ.

Context manifest хранит provenance: какие файлы/диапазоны/версии включены. Secret scanning — дополнительный слой, не гарантия отсутствия секретов. Пользовательское согласие на external transmission необходимо до первого провайдерского запроса.

## Phase 6 — Git, проверки и интеграция

| Entity | Поля |
| --- | --- |
| Repository | id, room_id, allowed_remote, default_target_branch |
| LocalWorkspace | id, repository_id, owner_device_id, local_path_reference, state |
| ChangeSet | id, task_id, attempt_id, repository_id, base_sha, source_sha, branch, changed_files, artifact_ids |
| CheckRun | id, change_set_id, checked_sha, tool, tool_version, policy_version, contract_versions, status, exit_code, logs_artifact_id |
| Review | id, change_set_id, reviewed_sha, reviewer_type, reviewer_id, state, context_bundle_id |
| ReviewFinding | id, review_id, severity, file, line, description, reason, suggested_fix, state |
| IntegrationOperation | id, repository_id, source_sha, expected_target_sha, integration_sha, state, policy_version, approval_id |
| Approval | id, actor_id, operation_id, exact_sha, policy_version, decision, timestamp |
| RecoveryOperation | id, operation_type, target_id, phase, checkpoints, outcome |

Git SHA поддерживает формат object IDs репозитория (не жёстко только 40 символов). Evidence относится к точному commit, а не к плавающему branch name. Обновлённый SHA инвалидирует approval/checks. Patch — недоверенный artifact; path traversal, symlinks, binary size и repo boundary проверяются до применения в изолированной области.

## Phase 7–8 — Preview и Presentation

| Entity | Поля |
| --- | --- |
| LaunchConfiguration | id, repository_id, revision, executable, arguments, working_dir, secret_references, readiness_probe, isolation_policy_id |
| PreviewSession | id, room_id, launch_config_id, source_sha, execution_id, state, internal_route_id, owner_id |
| Presentation | id, room_id, title, theme, version |
| Slide | id, presentation_id, order_key, notes, version |
| SlideElement | id, slide_id, type, content, x, y, width, height, z_order, style, version |
| ExportJob | id, presentation_id, document_revision, format, state, artifact_id, error_code |
| ElementLease | document_id, element_id, holder_id, expires_at, generation |

Graphs/tables содержат исходные данные и provenance. Не генерировать выдуманную статистику проекта. Export привязан к revision документа; во время редактирования исходная версия экспорта остаётся определённой.

## Индексы, миграции и резервирование

Основные индексы: events(room_id, sequence), tasks(room_id, status, priority), messages(room_id, created_at, id), attempts(task_id, generation), active grants/sessions, audit(room_id, timestamp). Unique constraints и foreign keys закрепляют инварианты, которые иначе подвержены гонкам.

ID из другого room всегда отклоняются, даже если foreign key физически существует. Для связей использовать composite FK с room_id там, где это необходимо.

Каждая migration имеет тест чистой установки и upgrade с предыдущей версии. Backup/restore тестируется с активным WAL и незавершёнными operations. Владелец OS имеет доступ к файлу БД; app-level RBAC не защищает от скомпрометированной OS.
