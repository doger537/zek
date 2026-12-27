# LASP — Local AI Studio Protocol 0.1

**LASP 0.1.** Runtime запросов, ответов, событий и адаптеры описаны в [Phase 5](../architecture/PHASE5-bridge.md). Сохраняемый replay ограничен последними 512 событиями устройства. `request_review` подтверждает только постановку отправки в очередь; запуск pipeline относится к Phase 6.

Машиночитаемая форма: `contracts/lasp/v0.1.schema.json` (JSON Schema draft-07). Примеры: `contracts/lasp/v0.1.examples.json`. Схема проверяет структуру; правила авторизации, размера в байтах, состояния, Git и leases проверяются приложением.

## 1. Область применения

Аутентифицированный обмен между host Bridge и participant-local agent adapter. Не предназначен для передачи API-ключей, удалённого shell или замены Room API. Личный агент работает в собственной workspace; host выдаёт ограниченный контекст и принимает проверяемые результаты.

Transport: WSS, один JSON object на text frame, максимум 256 KiB UTF-8. Binary frames не поддерживаются в 0.1. Upload текстового patch — [отдельный HTTPS API](../architecture/PHASE5-bridge.md) по immutable ID. Не отправлять diff/base64 больших файлов в frame.

В Phase 5 `agent_id` равен `device_id`, выданному Host при входе в комнату. `connect` не позволяет самостоятельно зарегистрировать identity или назначить роль. Authentication выполняется при handshake и проверяется на каждой операции; payload не содержит bearer/API secrets.

## 2. Envelope

| Поле | Правило |
| --- | --- |
| protocol | Строго `lasp` |
| version | Строго `0.1` для этого schema |
| kind | `request`, `response`, `event` |
| message_id | UUID; стабильный ID запроса при retry |
| room_id / agent_id | UUID; сверяются с authenticated principal |
| session_id | UUID; обязателен кроме connect request и rejected connect response |
| operation | Разрешённая операция для данного kind |
| payload | Типизированный object; неизвестные поля отклоняются |
| correlation_id | Для response обязателен и равен message_id request; для request/event отсутствует |
| event_sequence | Только для event: десятичная неотрицательная строка |

Request ID одновременно idempotency key в scope `(room_id, authenticated_principal, message_id)`; повтор использует тот же ID, operation и payload. После reconnect envelope session_id обновляется на текущую аутентифицированную сессию: это transport metadata, исключённая из fingerprint логической команды. Fingerprint охватывает protocol/version, room_id, agent_id, operation и канонический payload. Смена principal или payload не является retry той же команды. Новый connect handshake получает новый message_id. Response получает собственный message_id и correlation_id исходного request. Retry не является командой «повторно выполнить side effect».

Request timestamp не применяется для принятия решений безопасности. Lease/session expiry оценивается часами host. Event sequences относятся к **потоку LASP-сессии/её возобновлению**, а не обязательно ко всем room events; пропуски допустимы. Сравнивать как целые, не JS Number.

Текущий Host сохраняет sequence на устройство комнаты и допускает возобновление в пределах 24 часов и удерживаемого окна. Терминальное `session_revoked` для утратившего авторизацию сокета передаётся best-effort перед закрытием; оно не восстанавливает права и не переигрывается как отзыв новой разрешённой сессии. Внутри активного соединения `resync_required` требует свежей проекции; runtime клиента перечитывает разрешённые задачи перед следующей мутацией.

## 3. Negotiation и reconnect

1. TLS trust и authentication до получения room context.
2. Первый request — `connect`, с adapter name/version, supported_versions и реальными capabilities.
3. Host выбирает совместимую версию; в 0.1 только `0.1`. Неподдерживаемый envelope version отклоняется transport-level без попытки интерпретировать payload. Список supported_versions подготавливает будущую negotiation; bootstrap формат фиксируется новой спецификацией до следующей major несовместимости.
4. Accepted connect response содержит session_id, negotiated_version, heartbeat_interval_seconds, max_frame_bytes и resume_status (`new`, `resumed`, `resync_required`).
5. Reconnect использует **новую** authenticated connection и необязательную пару resume_session_id/resume_after_sequence. Старый session ID сам по себе не credential.
6. Host проверяет owner, expiry/revocation и retained events. Восстановление не возвращает истёкшие права.
7. При невозможном replay — accepted session с `resync_required`, затем query задач/attempts. Старые команды не переисполняются вслепую.

## 4. Операции запросов

| Operation | Payload | Семантика |
| --- | --- | --- |
| connect | supported_versions, adapter, capabilities, optional resume pair | Создать/восстановить разрешённую session |
| get_tasks | limit, optional cursor | Доступные/назначенные задачи и собственные active_attempt для recovery; cursor opaque |
| get_context | task_id, attempt_id, scope | Scoped context по текущим permissions и lease |
| task_started | task_id, expected_task_version | Атомарно принять назначение/получить новую attempt и lease |
| progress_update | task_id, attempt_id, progress, message | progress 0–100 либо null; task-specific renewal активного lease |
| submit_result | task_id, attempt_id, summary, artifact_ids, test_report_ids | Зафиксировать отчёт/артефакты; вернуть resource_id submission |
| submit_changes | task_id, attempt_id, change_set | Git metadata + artifact references; вернуть resource_id changeset |
| request_review | task_id, attempt_id, change_set_id | Проверить готовность и поставить pipeline в очередь |
| task_completed | task_id, attempt_id, submission_id | Закрыть submission исполнителя, не поставить Task.Done |
| heartbeat | last_received_sequence, active_attempt_ids | ACK событий и признак связи; не продлевает все task leases автоматически |
| cancel_task | task_id, attempt_id, reason | Запрос отмены собственной попытки; host применяет policy |
| error_report | code, message, optional task_id+attempt_id | Bounded diagnostic; не shell command и не secret dump |

`get_context.scope`: `task`, `contracts`, `files`. Request не содержит произвольного host path. Host возвращает manifest разрешённых references и инструкции задачи, а не весь проект по умолчанию. Artifact URLs/IDs не обходят authorization.

Capabilities: normalized specializations (без обязательного символа `#`), supported tool names, max_concurrent_tasks, supported_operations. Host пересекает их с permissions; произвольное объявление `security` не даёт доступ к секретам.

### ChangeSet

`repository_id`, `base_commit`, `head_commit`, `branch`, `changed_files`, `artifact_ids`. Object IDs — 40 или 64 hex chars. Native-адаптер OpenCode вычисляет эти данные из коммитов локального worktree и проверяет ancestry. Host проверяет форму SHA, ветку, границы путей и принадлежность артефакта попытке. Проверка объектов и точного diff по доверенному репозиторию на стороне Host относится к Phase 6.

Changed_files — декларация для проверки. Patch отображается как текст и не применяется мостом. В scope текущей комнаты используется один стабильный идентификатор репозитория; регистрация нескольких репозиториев ожидает Phase 6.

## 5. Responses

Response operation совпадает с исходной. Payload:

- `status: accepted` и operation-specific result: connect settings; get_tasks page; get_context bundle; task_started attempt_id/lease_expires_at; progress_update новое lease_expires_at. Остальные операции возвращают generic ACK с необязательным resource_id.
- `status: rejected`, `error: {code, message, retryable}`.

Accepted означает только описанный эффект: ACK request_review — постановка проверки в очередь, не успешное review; ACK submit_changes — сохранение submission, не доверие к SHA; ACK task_completed — завершение попытки, не merge.

Основные error codes: `UNAUTHENTICATED`, `FORBIDDEN`, `UNSUPPORTED_VERSION`, `INVALID_MESSAGE`, `INVALID_STATE`, `CONFLICT`, `IDEMPOTENCY_CONFLICT`, `STALE_ATTEMPT`, `LEASE_EXPIRED`, `NOT_FOUND`, `RATE_LIMITED`, `RESYNC_REQUIRED`, `RESOURCE_LIMIT`, `INTERNAL`.

Неверный JSON/frame до envelope не обязан получать обычный response; соединение закрывается с redacted protocol error. Не отражать сырой frame в error. `retryable` — подсказка после устранения причины; не разрешение на неконтролируемый повтор побочного эффекта. Повтор после изменения payload требует нового message_id.

## 6. Host events

| Operation | Payload | Действие адаптера |
| --- | --- | --- |
| task_available | task_id, task_version | Обновить доступные задачи; это ещё не lease |
| task_cancelled | task_id, attempt_id, reason | Best-effort остановить соответствующую попытку |
| session_revoked | reason | Остановить отправку команд, очистить локальную session |
| resync_required | reason | Перезапросить разрешённое состояние |

Events at-least-once. Adapter дедуплицирует event_sequence/message_id, применяет упорядоченно и ACK через heartbeat. После resync cursor обновляется согласованно с local state. Revoke немедленно запрещает доступ на host, независимо от того, дошёл ли event до клиента.

## 7. Порядок и recovery

- Host сериализует переходы одной задачи; optimistic version conflicts возвращаются явно.
- Stable request ID + durable dedup result устраняют повторное применение команд в объявленном retention window. На старте dedup автоматически не очищается.
- Отсутствие response не означает, что команда не закоммичена; retry с прежним ID возвращает outcome после повторной проверки прав.
- Stale attempt не обновляет новую generation и не интегрирует поздний changeset.
- Повтор progress_update с тем же ID возвращает первоначальную deadline и не продлевает lease ещё раз. Новое renewal — новая логическая команда с новым message_id; adapter не считает повтор ACK доказательством неистёкшего lease.
- В 0.1 `progress_update` — явное task-specific renewal: host атомарно проверяет assignment, неистёкший lease и текущую attempt, затем возвращает новое lease_expires_at. Начальная policy: lease 120 секунд, renewal не реже раза в 30 секунд; окончательная deadline всегда берётся из ответа host. Если численный прогресс неизвестен, отправляются null и честное сообщение о состоянии. Heartbeat сам по себе lease не продлевает. Уже истёкший lease не воскрешается: `LEASE_EXPIRED` и recovery через get_tasks. При reconnect page возвращает active_attempt только её текущему владельцу; адаптер не начинает задачу заново, пока не согласует состояние.
- Долгие операции асинхронны: ACK очереди и последующий query/event. WS handler не выполняет LLM/Git/build внутри DB transaction.

## 8. Что проверяет схема, а что приложение

Схема: обязательные поля, operation/kind, response correlation, connect-only поля, UUID/date-time formats, рамки text/counts, базовый path/SHA shape, unknown fields, response-specific payload.

Runtime: TLS, credentials/RBAC, correlation с реально существующим запросом, одинаковые operation/room/agent в ответе, session binding, версии сущностей, lease, DAG, byte-size/frame limits, реальные Git refs/objects/paths, artifact ownership, budget/quotas и idempotency transaction.

Contract tests используют только синтетические IDs/содержимое. Успешный schema test не означает наличие рабочего host или внешнего агента.
