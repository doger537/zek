# Жизненные циклы v0.1

**Проект правил. Runtime-проверки будут реализованы в Rust domain/application. JSON Schema не заменяет state machine.**

## 1. Задача

```mermaid
stateDiagram-v2
  [*] --> Backlog
  Backlog --> Planning
  Planning --> Ready
  Ready --> InProgress
  InProgress --> Review
  Review --> InProgress: исправления
  Review --> Testing: обязательные pre-review и AI review пройдены
  Testing --> InProgress: ошибка
  Testing --> Integration: тесты пройдены
  Integration --> InProgress: исправления/конфликт
  Integration --> Done: проверен и одобрен итоговый commit
  Done --> Planning: явное переоткрытие
```

`Blocked` доступен из любого незавершённого состояния. Сохраняются `blocked_reason` и `resume_status`; возврат выполняет повторную проверку предпосылок. В UI — отдельная колонка. Архивирование/отмена — отдельные поля/команды; не путать с успешным Done.

| Переход | Требования | Кто |
| --- | --- | --- |
| Backlog → Planning | Чёткий предмет задачи | Planner с approval либо member с tasks.plan |
| Planning → Ready | Критерии готовности, контракты, tags, корректный DAG | Lead / разрешённый planner |
| Ready → In Progress | Исполнитель, workspace, зависимости Done, lease новой попытки | Assignee / dispatch policy |
| In Progress → Review | Реальные artifacts + проверяемый changeset; обязательный pre-review успешен | Host pipeline по запросу исполнителя |
| Review → Testing | Нет блокирующих findings; обязательное review выполнено | Pipeline / reviewer согласно policy |
| Testing → Integration | Обязательные тесты по актуальному SHA пройдены | Pipeline |
| Integration → Done | Итоговый commit проверен, approval актуален, target обновлён безопасно | Host integration coordinator |
| Любое → Blocked | Причина и ссылки на препятствия | Pipeline / уполномоченный member |
| Done → Planning | Причина переоткрытия, сохранение evidence | Lead / разрешённый member |

В ранних фазах, пока pipeline не реализован, UI не выдаёт ручной Done за проверенную интеграцию. Для задач без кода применяется отдельная явно выбранная policy `manual_acceptance`: критерии и запись принятия reviewer. Необязательное AI review может отсутствовать только по заранее заданной policy; это видно в истории.

### Цикл проверки

Baseline pipeline:

`submitted SHA → mandatory local checks/contracts → AI review if required → tests → integration branch → final build/smoke → approval → target update`.

Если тесты требуются для корректного AI review, они запускаются уже в pre-review. Повторная integration build всё равно обязательна. Нет платного review при обязательных failed checks.

Изменение source SHA, контрактов, target SHA либо policy инвалидирует соответствующие downstream evidence. Assignment и progress не равны completion.

## 2. Execution attempt

```mermaid
stateDiagram-v2
  [*] --> Offered
  Offered --> Accepted
  Offered --> Cancelled
  Offered --> Expired
  Accepted --> Running
  Accepted --> Cancelled
  Accepted --> Interrupted
  Running --> Submitted
  Running --> Failed
  Running --> CancelRequested
  Running --> Interrupted
  CancelRequested --> Cancelled
  CancelRequested --> Interrupted
  Submitted --> Validating
  Validating --> AcceptedResult
  Validating --> RejectedResult
```

`AcceptedResult` означает принятую submission, **не Task.Done**. Fixes выполняются новой attempt с новым generation; старый результат сохраняется для аудита.

Инварианты:

- Только одна активная attempt на задачу.
- Сторона host выдаёт `attempt_id` и lease; агент не выбирает generation.
- Heartbeat сессии не продлевает автоматически любой task lease. Lease renew требует task scope и допустимую attempt.
- При expiry/cancellation/revocation старый executor теряет право менять задачу.
- Результат с устаревшей attempt возвращает `STALE_ATTEMPT`; не перезаписывает новый результат.
- Reconnect не перезапускает автоматически выполнение и не повторяет побочные эффекты.
- `task_completed` от агента — просьба зафиксировать окончание attempt/submission, не приказ поставить Done.

## 3. Внешний агент

```mermaid
stateDiagram-v2
  [*] --> Registered
  Registered --> Connecting
  Connecting --> Online: auth + negotiation
  Connecting --> Rejected
  Online --> Degraded: missed heartbeat
  Degraded --> Online: valid reconnect
  Degraded --> Offline: timeout
  Online --> Offline: disconnect
  Offline --> Connecting
  Online --> Revoked
  Offline --> Revoked
  Connecting --> Revoked
```

Availability: Offline/Online/Degraded/Revoked. Execution load: Idle/Busy/AtCapacity, отдельно от availability. Error последней задачи не обязан отключать весь агент. Capabilities versioned; изменение capabilities инвалидирует предложения scheduler, если изменились их предпосылки.

Отзыв доступа закрывает live session, запрещает refresh и будущие commands; текущие попытки отменяются best-effort и отмечаются для recovery. Host не может гарантировать остановку процесса на чужом отключённом компьютере. Поэтому host перестаёт принимать его записи независимо от подтверждения отмены.

## 4. Интеграционная операция

`Queued → Preparing → Merging → Verifying → AwaitingApproval → UpdatingTarget → Succeeded`.

Из активного шага возможны `Failed`, `Conflicted`, `Cancelled`, `RecoveryRequired`. Каждый шаг сохраняет checkpoint. Повтор UpdateTarget сначала проверяет фактический Git target: если точный integration SHA уже опубликован, фиксирует результат без повторного merge. Если target другой — не force overwrite, а новая интеграция.

## 5. Общие правила событий

- Каждый accepted transition даёт domain event с before/after version и actor/correlation.
- Rejected transition не меняет state; чувствительный отказ может создавать redacted audit entry.
- Нельзя принимать произвольный `set_status` в обход guard conditions.
- Ручное вмешательство — отдельная разрешённая команда с причиной, не редактирование БД.
- Тесты включают запрещённые переходы, concurrent updates, duplicate delivery, crash after commit, lease expiry и revoked actor.
