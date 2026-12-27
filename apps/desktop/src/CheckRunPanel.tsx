import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { IntegrationReviewPanel, type CheckPlanRef } from './IntegrationReviewPanel';

type Candidate = CheckPlanRef['candidate'];
type Props = { room: string; candidate: Candidate; id: string; sha: string; digest: string; current: boolean; disabled: boolean };
type Exit = { code: number | null; signal: string | null };
type Step = {
  step: 'test' | 'build'; command: string[]; versions: { node: string; npm: string } | null;
  install: Exit | null; script: Exit | null; container_exit_code: number | null;
  elapsed_ms: number; log: string; log_truncated: boolean; error: string | null;
};
type Report = {
  run: { id: string; sha: string; tree: string; image: string; manifest: string; plan_digest: string; policy: string };
  finished: number; outcome: 'passed' | 'failed' | 'cancelled' | 'interrupted'; error: string | null;
  cleanup_succeeded: boolean; docker_client: string | null; docker_engine: string | null; checks: Step[];
};
type Status = { active: string | null; busy: boolean; recoverable: boolean; recent: Report[] };

const messages: Record<string, string> = {
  EXECUTION_BUSY: 'В этой локальной базе уже выполняется проверка или очистка.',
  EXECUTION_RECOVERY_REQUIRED: 'Сначала завершите очистку предыдущего запуска.',
  EXECUTION_CLEANUP: 'Не удалось подтвердить удаление контейнера. Проверьте Docker и повторите очистку.',
  EXECUTION_CANCELLED: 'Запуск отменён.', EXECUTION_INTERRUPTED: 'Запуск был прерван до сохранения результата.',
  EXECUTION_TIMEOUT: 'Превышено время ожидания Docker или выполнения шага.', EXECUTION_OOM: 'Контейнер исчерпал лимит памяти.',
  EXECUTION_NPM_CI: 'Offline-установка не прошла. Проверьте lockfile и кеш зависимостей внутри выбранного образа.',
  EXECUTION_SCRIPT_FAILED: 'Скрипт npm завершился с ошибкой.',
  EXECUTION_RUN_SETUP: 'Не удалось подготовить среду или подтвердить ограничения внутри контейнера. Смотрите вывод шага.',
  EXECUTION_CONTAINER_POLICY: 'Конфигурация контейнера не соответствует политике запуска.',
  EXECUTION_IMAGE_POLICY: 'Образ не соответствует политике запуска: нужен Linux/amd64 без VOLUME и посторонних переменных.',
  EXECUTION_DOCKER_UNAVAILABLE: 'Docker engine недоступен или указанный образ не установлен локально.',
  EXECUTION_DOCKER_MISSING: 'Docker Desktop CLI не найден.',
  EXECUTION_ENGINE_POLICY: 'Нужен Docker Desktop Linux engine с cgroup v2.',
  EXECUTION_PLATFORM: 'Контейнерный runner доступен в Windows с Docker Desktop.',
  EXECUTION_RUN_LIMIT: 'Для этого плана уже сохранено 16 попыток. Подготовьте новый план.',
  EXECUTION_CONFIRM: 'Подтвердите запуск выбранного SHA в доверенном образе.',
  INTEGRATION_STALE: 'Входы кандидата изменились. Подготовьте актуальный план.',
  EXECUTION_PLAN_CORRUPT: 'План или сохранённый снимок повреждён.',
  EXECUTION_CONTAINER_EXIT: 'Docker не подтвердил завершение контейнера с ожидаемым кодом.',
  EXECUTION_OUTPUT: 'Не удалось подтвердить формат результата Docker.',
  EXECUTION_STATE: 'Не удалось прочитать или сохранить локальные результаты.',
  EXECUTION_NO_RUN: 'Этот запуск уже завершён или недоступен в текущей комнате.',
};

function explain(reason: unknown) {
  return typeof reason === 'string' && Object.hasOwn(messages, reason) ? messages[reason]! : 'Не удалось подтвердить действие.';
}

const titles = { passed: 'Контейнерные проверки пройдены', failed: 'Контейнерные проверки не пройдены', cancelled: 'Проверки отменены', interrupted: 'Проверки прерваны' };
const exit = (result: Exit | null) => result ? result.code ?? result.signal ?? '—' : '—';

export function CheckRunPanel(props: Props) {
  const [open, setOpen] = useState(false);
  return <details onToggle={(event) => setOpen(event.currentTarget.open)}>
    <summary>Контейнерный запуск</summary>
    {open && <RunControls {...props} />}
  </details>;
}

function RunControls({ room, candidate, id, sha, digest, current, disabled }: Props) {
  const [status, setStatus] = useState<Status>();
  const [busy, setBusy] = useState(false);
  const [confirmed, setConfirmed] = useState(false);
  const [confirmCleanup, setConfirmCleanup] = useState(false);
  const [refresh, setRefresh] = useState(0);
  const [error, setError] = useState('');
  const { kind, run } = candidate;
  const task = candidate.kind === 'single' ? candidate.task : undefined;
  const plan = { room, candidate, plan: id };

  useEffect(() => {
    let closed = false;
    let timer: ReturnType<typeof setTimeout>;
    async function load() {
      const reference = { room, candidate: kind === 'single' ? { kind, run, task } : { kind, run }, plan: id };
      try {
        const next = await invoke<Status>('execution_run_status', { plan: reference });
        if (closed) return;
        setStatus(next);
        if (next.busy || next.active) timer = setTimeout(() => void load(), 1000);
      } catch (reason) { if (!closed) setError(explain(reason)); }
    }
    void load();
    return () => { closed = true; clearTimeout(timer); };
  }, [room, kind, run, task, id, refresh]);

  async function work(action: () => Promise<void>) {
    setBusy(true); setError('');
    try {
      await action();
      setConfirmed(false); setConfirmCleanup(false);
    } catch (reason) { setError(explain(reason)); }
    finally { setBusy(false); setRefresh((previous) => previous + 1); }
  }

  const blocked = busy || disabled || !status || status.busy || status.recoverable;
  return <section className="dev-bridge-box" aria-label="Контейнерные проверки SHA">
    <p>Исходники передаются локальному Docker без подключения папок Host и без сети. Для внешних зависимостей нужен npm cache внутри выбранного образа.</p>
    <label className="dev-check"><input type="checkbox" checked={confirmed} disabled={blocked || !current} onChange={(event) => setConfirmed(event.target.checked)} />Доверяю образу и разрешаю выполнить npm-скрипты этого SHA в контейнере</label>
    <div className="dev-bridge-actions">
      <button type="button" disabled={blocked || !current || !confirmed} onClick={() => void work(async () => {
        const id = await invoke<string>('execution_run_start', { input: { plan, sha, digest, confirmed: true } });
        setStatus((previous) => ({ active: id, busy: true, recoverable: false, recent: previous?.recent ?? [] }));
      })}>Запустить проверки в Docker</button>
      <button type="button" className="secondary" disabled={busy} onClick={() => { setError(''); setRefresh((previous) => previous + 1); }}>Обновить результаты запуска</button>
    </div>
    {status?.active && <div>
      <p role="status">Проверки выполняются. <code>{status.active}</code></p>
      <button type="button" className="secondary" disabled={busy} onClick={() => void work(async () => {
        await invoke('execution_run_cancel', { room, run: status.active });
      })}>Отменить проверки</button>
    </div>}
    {status?.busy && !status.active && <p role="status">Другой контейнерный запуск занимает эту локальную базу.</p>}
    {status?.recoverable && <div>
      <p role="status">Требуется очистка после предыдущей попытки в этой комнате.</p>
      <label className="dev-check"><input type="checkbox" checked={confirmCleanup} disabled={busy} onChange={(event) => setConfirmCleanup(event.target.checked)} />Подтверждаю повторную очистку контейнеров Studio</label>
      <button type="button" className="secondary" disabled={busy || !confirmCleanup} onClick={() => void work(async () => {
        await invoke('execution_run_recover', { room, confirmed: true });
      })}>Завершить очистку запуска</button>
    </div>}
    {error && <p role="alert" className="dev-error">{error}</p>}
    {status?.recent.map((report) => <article className="dev-bridge-box" key={report.run.id}>
      <strong>{titles[report.outcome]}</strong>
      <small>{new Date(report.finished * 1000).toLocaleString()} · {report.run.policy}</small>
      {!current && <p>Исторический результат: план устарел.</p>}
      {report.error && <p>{explain(report.error)}</p>}
      <p>{report.cleanup_succeeded ? 'Контейнеры удалены или не создавались.' : 'Очистка пока не подтверждена.'}</p>
      <details><summary>SHA, образ и версии</summary>
        <p>SHA: <code>{report.run.sha}</code> · tree: <code>{report.run.tree}</code></p>
        <p>Image: <code>{report.run.image}</code></p>
        <p>План: <code>{report.run.plan_digest}</code> · manifest: <code>{report.run.manifest}</code></p>
        <p>Docker CLI {report.docker_client ?? '—'} · engine {report.docker_engine ?? '—'}</p>
      </details>
      {report.checks.map((step) => <details key={step.step}>
        <summary>{step.step} · exit {exit(step.script)} · {step.elapsed_ms} мс</summary>
        <p><code>{step.command.join(' ')}</code> · npm ci exit {exit(step.install)} · container exit {step.container_exit_code ?? '—'}</p>
        {step.versions && <p>Node {step.versions.node} · npm {step.versions.npm}</p>}
        {step.error && <p>{explain(step.error)}</p>}
        {step.log_truncated && <p>Показан только конец вывода (до 32 КиБ).</p>}
        {step.log && <pre>{step.log}</pre>}
      </details>)}
      <IntegrationReviewPanel selection={{ plan, checks: report.run.id }} current={current}
        passed={report.outcome === 'passed' && report.cleanup_succeeded && report.checks.some((step) => step.step === 'build')}
        disabled={blocked} />
    </article>)}
  </section>;
}
