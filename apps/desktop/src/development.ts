import { Channel, invoke } from '@tauri-apps/api/core';
import type { BridgeRun } from './BridgePanel';

export type Checkout = { directory: string; branch: string; linked: boolean };
export type Changes = { text: string; status: string; whitespace: string; contract: string };
export type Activity = { kind: 'activity'; label: string } | { kind: 'text'; text: string } | { kind: 'finished'; status: string };
export type RunInput = { task: string; model: string; endpoint: string | null; api_key: string; prompt: string; attach_contract: boolean; confirmed: boolean; bridge?: BridgeRun };

export const desktopDevelopment = {
  engine: () => invoke<string>('development_engine'),
  checkout: (task: string) => invoke<Checkout | null>('development_checkout', { task }),
  bind: (task: string, directory: string) => invoke<Checkout>('development_bind', { task, directory }),
  unbind: (task: string) => invoke<void>('development_unbind', { task }),
  files: (task: string) => invoke<string[]>('development_files', { task }),
  read: (task: string, file: string) => invoke<string>('development_read', { task, file }),
  diff: (task: string) => invoke<Changes>('development_diff', { task }),
  run: (input: RunInput, receive: (event: Activity) => void) => {
    const events = new Channel<Activity>();
    events.onmessage = receive;
    return invoke<string>('development_run', { input, events });
  },
  stop: (run: string) => invoke<void>('development_stop', { run }),
};

const messages: Record<string, string> = {
  OPENCODE_MISSING: 'OpenCode не найден. Установи CLI v2 и проверь, что opencode доступен на этом компьютере.',
  OPENCODE_VERSION: 'Нужен OpenCode v2.6 или новее (в ветке v2).',
  ABSOLUTE_PATH_REQUIRED: 'Укажи полный путь к папке.', PATH_UNAVAILABLE: 'Папка не найдена или недоступна.',
  NOT_GIT_ROOT: 'Выбери корень Git-репозитория или отдельного worktree.',
  LINKED_WORKTREE_REQUIRED: 'Для изменений нужна отдельная ветка в связанном Git worktree. main/master и detached HEAD не запускаются.',
  EXTERNAL_PROJECT_CONFIG: 'В папке или выше обнаружена конфигурация OpenCode. Запуск Studio для такой папки отключён.',
  CHECKOUT_CHANGED: 'Ветка или папка изменились. Подключи рабочую папку заново.',
  RUN_ACTIVE: 'Для этой задачи уже выполняется запрос. Дождись результата или останови его.',
  RESYNC_REQUIRED: 'Поток событий требует пересинхронизации. Обновите аренду в разделе «Мост».',
  RUN_CAPACITY: 'Достигнут лимит четырёх локальных запусков.',
  WORKTREE_IN_USE: 'Эта папка уже привязана к задаче в Studio. Сначала отвяжите её.',
  WORKTREE_LOCK_UNAVAILABLE: 'Не удалось заблокировать рабочую папку. Запуск запрещён.',
  WORKTREE_DIRTY: 'В worktree есть незакоммиченные изменения. Сохраните их отдельным коммитом или перенесите вручную перед запуском.',
  WORKTREE_OPERATION_ACTIVE: 'Завершите merge/rebase/cherry-pick в этой папке перед запуском.',
  INVALID_KEY: 'Введи API-ключ для этого запуска без пробелов.',
  INVALID_MODEL: 'Укажи модель в формате provider/model, например openai/gpt-4.1-mini или studio/имя-модели.',
  INVALID_PROVIDER_URL: 'Для совместимой модели укажи базовый HTTPS URL или HTTP адрес loopback IP.',
  INVALID_PROMPT: 'Введи непустой запрос не больше 24 КиБ с учётом данных задачи.',
  CONTRACT_UNAVAILABLE: 'В корне рабочей папки не найден читаемый contract.json.',
  CONTRACT_INVALID: 'contract.json должен быть корректным JSON объёмом до 16 КиБ.',
  FILE_NOT_AVAILABLE: 'Файл не доступен для просмотра.', FILE_NOT_TEXT: 'Файл двоичный, не UTF-8 или превышает 256 КиБ.',
  GIT_LIMIT: 'Результат Git превышает 256 КиБ.', GIT_UNAVAILABLE: 'Не найден Git CLI.',
  GIT_FILTERS_UNSUPPORTED: 'В Git включены внешние фильтры (например Git LFS). Diff и OpenCode для этой папки отключены.',
  failed: 'OpenCode не завершил запрос успешно.', STOPPED: 'Запрос остановлен локально.', RUN_TIMEOUT: 'Запрос остановлен по таймауту.',
  OUTPUT_LIMIT: 'Превышен лимит вывода OpenCode.', completed: 'OpenCode завершил запрос.',
  ACCESS_DENIED: 'Нет доступа к мосту или записи задачи.', FORBIDDEN: 'Эта задача или операция недоступна участнику.',
  CONFLICT: 'Активная попытка уже есть или версия задачи изменилась. Обновите данные.',
  INVALID_STATE: 'Операция недоступна на текущем этапе.', INVALID_MESSAGE: 'Некорректный формат отчёта или Git-данных.',
  STALE_ATTEMPT: 'Задача, назначение или контракт изменились. Обновите аренду.', LEASE_EXPIRED: 'Срок аренды истёк. Получите новую попытку.',
  CONTEXT_CHANGED: 'Выданный контекст изменился. Перечитайте его в разделе «Мост».',
  NO_COMMITTED_DIFF: 'Между базовым SHA и HEAD нет изменений в коммитах.', INVALID_GIT_METADATA: 'Проверьте полный SHA и его принадлежность истории ветки.',
  GIT_PATH_RESTRICTED: 'Diff содержит неподдерживаемые пути или закрытые файлы.', PATCH_CHANGED: 'Git diff изменился. Проверьте предпросмотр заново.',
  RESOURCE_LIMIT: 'Превышен лимит размера данных моста.', IDEMPOTENCY_CONFLICT: 'Отчёт уже частично отправлен с другими данными. Проверьте результаты.',
  TLS_OR_NETWORK_ERROR: 'Нет связи с Host или не подтверждён его TLS-сертификат.', NETWORK_ERROR: 'Соединение с мостом прервано.',
  MCP_UNAVAILABLE: 'Не удалось подготовить локальный запуск MCP.',
};
export function developmentMessage(reason: unknown): string {
  return typeof reason === 'string' && Object.hasOwn(messages, reason) ? messages[reason]! : 'Операция рабочего стола не завершилась.';
}

export function previewAddress(value: string): string | null {
  try {
    const url = new URL(value.trim());
    return url.protocol === 'http:' && url.hostname === '127.0.0.1' && !!url.port && !url.username && !url.password ? url.href : null;
  } catch { return null; }
}
