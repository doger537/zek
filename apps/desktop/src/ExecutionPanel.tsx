import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';

type Environment = { state: string; engine_version: string | null; project_execution_enabled: boolean };
type Report = { id: string; image: string; outcome: string; error: string | null; cleanup_succeeded: boolean; elapsed_ms: number; checks: { name: string; passed: boolean }[] };
type Status = { active: { id: string; image: string } | null; latest: Report | null; cleaning: boolean; project_execution_enabled: boolean };

const reasons: Record<string, string> = {
  ready_for_probe: 'Linux engine отвечает. Контейнерная проба ещё не подтверждает готовность проектных тестов.',
  unsupported_engine: 'Нужен Linux engine с cgroup v2. Текущий движок не поддерживается.',
  EXECUTION_PLATFORM: 'Этот backend пока доступен только в Windows с Docker Desktop Linux engine.',
  EXECUTION_DOCKER_MISSING: 'Docker Desktop CLI не найден.',
  EXECUTION_DOCKER_UNAVAILABLE: 'Docker Linux engine недоступен. Проверьте SVM/виртуализацию и запустите Docker Desktop.',
  EXECUTION_TIMEOUT: 'Docker не ответил за отведённое время.',
  EXECUTION_IMAGE_ID: 'Укажите полный локальный image ID: sha256: и 64 строчных hex-символа.',
  EXECUTION_IMAGE_POLICY: 'Образ не соответствует политике пробы: Linux/amd64, без VOLUME и посторонних env.',
  EXECUTION_CONTAINER_POLICY: 'Созданный контейнер не прошёл проверку ограничений. Start не разрешён.',
  EXECUTION_PROBE_FAILED: 'Контейнерная диагностика не подтвердила все ограничения.',
  EXECUTION_CREATE: 'Docker не создал ожидаемый контейнер. Автоматического pull нет.',
  EXECUTION_CLEANUP: 'Удаление собственного пробного контейнера не подтверждено. Повторите очистку после восстановления Docker.',
  EXECUTION_CANCELLED: 'Проба отменена.',
  EXECUTION_BUSY: 'Дождитесь текущей пробы или очистки.',
  EXECUTION_OUTPUT: 'Вывод Docker превышен или не соответствует ожидаемому формату.',
  EXECUTION_ENGINE_POLICY: 'Engine не соответствует политике диагностического запуска.',
  EXECUTION_STATE: 'Не удалось подготовить временную конфигурацию Docker.',
  FORBIDDEN: 'Диагностика доступна локальному владельцу комнаты.',
};
const checks: Record<string, string> = {
  unprivileged_user: 'Непривилегированный UID', no_capabilities: 'Capabilities отключены', no_new_privileges: 'Повышение привилегий запрещено',
  seccomp: 'Seccomp включён', readonly_root: 'Корневая ФС read-only', scratch_writable: 'Запись только в scratch', no_host_paths: 'Нет путей Host и Docker socket',
  no_inherited_secrets: 'Нет лишних env', network_interfaces: 'Нет сетевых интерфейсов кроме loopback', network_egress: 'Нет исходящего соединения',
  memory_limit: 'Лимит RAM', pid_limit: 'Лимит процессов', cpu_limit: 'Лимит CPU',
};
const explain = (reason: unknown) => typeof reason === 'string' && Object.hasOwn(reasons, reason) ? reasons[reason]! : 'Диагностика не подтверждена.';

export function ExecutionPanel({ room }: { room: string }) {
  const [environment, setEnvironment] = useState<Environment>();
  const [status, setStatus] = useState<Status>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [image, setImage] = useState('');
  const [confirmed, setConfirmed] = useState(false);
  const [cleanup, setCleanup] = useState('');
  const [confirmCleanup, setConfirmCleanup] = useState(false);

  useEffect(() => {
    let closed = false;
    let timer: ReturnType<typeof setTimeout>;
    async function refresh() {
      try {
        const next = await invoke<Status>('execution_status', { room });
        if (closed) return;
        setStatus(next);
        if (next.active || next.cleaning) timer = setTimeout(() => void refresh(), 1000);
      } catch (reason) { if (!closed) setError(explain(reason)); }
    }
    void refresh();
    return () => { closed = true; clearTimeout(timer); };
  }, [room, busy]);

  async function work(action: () => Promise<void>) {
    setBusy(true); setError('');
    try { await action(); }
    catch (reason) { setError(explain(reason)); }
    finally { setBusy(false); }
  }

  const running = status?.active;
  const latest = status?.latest;
  const blocked = busy || !!running || !!status?.cleaning;
  return <section className="dev-bridge-box" aria-label="Окружение проверок">
    <h2>Контейнерная диагностика</h2>
    <p>Только фиксированная проба, без проекта, ключей и host mounts. Это ещё не запуск тестов или сборки.</p>
    <button type="button" className="secondary" disabled={blocked} onClick={() => void work(async () => {
      setEnvironment(await invoke<Environment>('execution_environment', { room }));
    })}>Проверить Docker engine</button>
    {environment && <p role="status">{explain(environment.state)}{environment.engine_version ? ` Docker ${environment.engine_version}.` : ''}</p>}
    <label>Локальный Node image ID<input value={image} placeholder="sha256:…" disabled={blocked} onChange={(event) => { setImage(event.target.value); setConfirmed(false); }} /></label>
    <label className="dev-check"><input type="checkbox" checked={confirmed} disabled={blocked} onChange={(event) => setConfirmed(event.target.checked)} />Доверяю локальному образу; разрешаю фиксированную диагностическую пробу</label>
    <button type="button" disabled={blocked || !confirmed || !/^sha256:[0-9a-f]{64}$/.test(image.trim()) || latest?.cleanup_succeeded === false} onClick={() => void work(async () => {
      await invoke('execution_probe', { input: { room, image: image.trim(), confirmed: true } }); setConfirmed(false);
    })}>Запустить пробу ограничений</button>
    {running && <div className="dev-bridge-box"><p role="status">Проба выполняется: <code>{running.id}</code></p>
      <button type="button" className="secondary" disabled={busy} onClick={() => void work(async () => { await invoke('execution_cancel', { room, probe: running.id }); })}>Отменить пробу</button>
    </div>}
    {latest && <article className="dev-bridge-box">
      <strong>{latest.outcome === 'passed_probe_only' ? 'Пройдена только синтетическая проба' : latest.outcome === 'cancelled' ? 'Проба отменена' : 'Проба не пройдена'}</strong>
      <code>{latest.id}</code><small>{latest.image} · {latest.elapsed_ms} мс</small>
      {latest.error && <p>{explain(latest.error)}</p>}
      <p>{latest.cleanup_succeeded ? 'Удаление пробного контейнера подтверждено или контейнер не создавался.' : 'Очистка не подтверждена. Новая проба заблокирована.'}</p>
      {latest.checks.length > 0 && <ul>{latest.checks.map((check) => <li key={check.name}>{check.passed ? '✓' : '×'} {checks[check.name] ?? check.name}</li>)}</ul>}
      {!latest.cleanup_succeeded && <button type="button" className="secondary" disabled={blocked} onClick={() => { setCleanup(latest.id); setConfirmCleanup(false); }}>Подготовить повторную очистку</button>}
    </article>}
    <details><summary>Удалить пробу после прерывания</summary><div className="dev-bridge-box">
      <label>UUID пробного запуска<input value={cleanup} disabled={blocked} onChange={(event) => { setCleanup(event.target.value); setConfirmCleanup(false); }} /></label>
      <label className="dev-check"><input type="checkbox" checked={confirmCleanup} disabled={blocked} onChange={(event) => setConfirmCleanup(event.target.checked)} />Удалить только собственный контейнер этой пробы с совпадающим label</label>
      <button type="button" className="secondary" disabled={blocked || !confirmCleanup || !/^[0-9a-f-]{36}$/i.test(cleanup)} onClick={() => void work(async () => {
        await invoke('execution_cleanup', { room, probe: cleanup, confirmed: true }); setConfirmCleanup(false);
      })}>Удалить собственную пробу</button>
    </div></details>
    {error && <p className="dev-error" role="alert">{error}</p>}
    <p className="dev-muted">Для запуска тестов и сборки откройте план проверок конкретного SHA.</p>
  </section>;
}
