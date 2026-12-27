import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { developmentMessage } from './development';
import type { Source, TaskEntry } from './workspace';

export type BridgeRun = { connection: string; attempt: string; approved_context: string };
export type Assignment = { lease: { attempt_id: string; lease_expires_at: string }; instructions: string; checkout_head: string | null };
type ChangeSet = { branch: string; base_commit: string; head_commit: string; changed_files: string[] };
type Patch = { change_set: ChangeSet; patch: string; fingerprint: string };
type McpLaunch = { command: string; args: string[] };
export type Report = {
  active: { lease_expires_at: string; progress: number | null; message: string | null } | null;
  submissions: { id: string; member_id: string; summary: string; completed: boolean; change_set: ChangeSet | null; patch: string | null; review_queued?: boolean }[];
};

type Props = {
  source: Source; task: TaskEntry; canClaim: boolean; visible: boolean; running: boolean; assigned: Assignment | null;
  onAssignment: (assignment: Assignment | null) => void; openPrompt: () => void;
};

export function BridgePanel({ source, task, canClaim, visible, running, assigned, onAssignment, openPrompt }: Props) {
  const [online, setOnline] = useState<boolean>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [base, setBase] = useState('');
  const [patch, setPatch] = useState<Patch>();
  const [summary, setSummary] = useState('');
  const [approved, setApproved] = useState(false);
  const [notice, setNotice] = useState('');
  const [keepLease, setKeepLease] = useState(false);
  const [renewedUntil, setRenewedUntil] = useState('');
  const attempt = assigned?.lease.attempt_id;

  useEffect(() => {
    if (!canClaim || !visible) return;
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout>;
    async function pulse() {
      try {
        await invoke('bridge_control', { connection: source.id, command: { action: 'heartbeat' } });
        if (!cancelled) setOnline(true);
      } catch { if (!cancelled) setOnline(false); }
      if (!cancelled) timer = setTimeout(() => void pulse(), 5000);
    }
    void pulse();
    return () => { cancelled = true; clearTimeout(timer); };
  }, [canClaim, visible, source.id]);

  useEffect(() => {
    if (!keepLease || !attempt || !canClaim || !visible || running) return;
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout>;
    async function renew() {
      try {
        const until = await invoke<string>('bridge_control', { connection: source.id, command: { action: 'renew', task: task.id, attempt } });
        if (!cancelled) { setRenewedUntil(until); timer = setTimeout(() => void renew(), 25_000); }
      } catch (reason) {
        if (!cancelled) { setKeepLease(false); setError(developmentMessage(reason)); }
      }
    }
    void renew();
    return () => { cancelled = true; clearTimeout(timer); };
  }, [keepLease, attempt, canClaim, visible, running, source.id, task.id]);

  async function action(work: () => Promise<void>) {
    setBusy(true); setError(''); setNotice('');
    try { await work(); }
    catch (reason) { setError(developmentMessage(reason)); }
    finally { setBusy(false); }
  }

  function acquire(claim: boolean) {
    return action(async () => {
      const result = await invoke<Assignment | null>('bridge_task', { connection: source.id, task: task.id, claimVersion: claim ? task.version : null });
      if (result?.lease.attempt_id !== attempt) { setBase(result?.checkout_head ?? ''); setPatch(undefined); setApproved(false); setRenewedUntil(''); setKeepLease(false); }
      onAssignment(result);
      if (!result) setNotice('Нет действующей аренды на этом устройстве.');
    });
  }

  function control(command: 'renew' | 'cancel') {
    if (!assigned) return;
    return action(async () => {
      const deadline = await invoke<string | null>('bridge_control', { connection: source.id, command: { action: command, task: task.id, attempt } });
      if (deadline) setRenewedUntil(deadline);
      if (command === 'cancel') { setKeepLease(false); setRenewedUntil(''); onAssignment(null); setNotice('Попытка отменена.'); }
    });
  }

  return <div className="dev-code dev-bridge" role="region" aria-label="Мост внешних агентов">
    {canClaim && <section className="dev-bridge-box">
      <h2>Внешние агенты · LASP</h2>
      <p role="status">{online === true ? 'Мост подключён' : online === false ? 'Нет связи с мостом' : 'Подключение…'}</p>
      {!assigned && <><p>Сначала привяжите отдельный Git worktree, затем возьмите задачу. Существующую аренду можно восстановить.</p>
        <div className="dev-bridge-actions"><button type="button" disabled={busy || running} onClick={() => void acquire(true)}>Взять задачу через мост</button>
          <button type="button" className="secondary" disabled={busy || running} onClick={() => void acquire(false)}>Найти действующую аренду</button></div></>}
      {assigned && <>
        <p>Аренда · {new Date([assigned.lease.lease_expires_at, renewedUntil].sort().at(-1)!).toLocaleTimeString()} (последнее обновление)</p>
        <div className="dev-bridge-actions">
          <button type="button" disabled={busy || running} onClick={openPrompt}>Открыть OpenCode</button>
          <button type="button" className="secondary" disabled={busy || running} onClick={() => void control('renew')}>Продлить аренду</button>
          <button type="button" className="secondary" disabled={busy || running} onClick={() => void acquire(false)}>Обновить аренду</button>
          <button type="button" className="secondary" disabled={busy || running} onClick={() => void control('cancel')}>Отменить попытку</button>
        </div>
        <details open><summary>Контекст из Host</summary><pre>{assigned.instructions}</pre></details>
        <McpSetup key={assigned.lease.attempt_id} connection={source.id} task={task.id} attempt={assigned.lease.attempt_id} />
        <label className="dev-check"><input type="checkbox" checked={keepLease} disabled={busy || running} onChange={(event) => setKeepLease(event.target.checked)} />Продлевать аренду, пока открыт мост</label>
        <details><summary>Передать результат в комнату</summary><div className="dev-bridge-box">
          <p>Для передачи Git-изменений сделайте коммит в ветке задачи и проверьте diff. Без коммита можно отправить только отчёт.</p>
          <label>Базовый SHA <input value={base} disabled={busy || running} onChange={(event) => { setBase(event.target.value); setPatch(undefined); setApproved(false); }} /></label>
          <div className="dev-bridge-actions"><button type="button" className="secondary" disabled={busy || running || !base.trim()} onClick={() => void action(async () => {
            const preview = await invoke<Patch>('bridge_preview', { connection: source.id, task: task.id, attempt, base: base.trim() });
            setPatch(preview); setApproved(false);
          })}>Показать diff коммита</button>
          {patch && <button type="button" className="secondary" disabled={busy} onClick={() => { setPatch(undefined); setApproved(false); }}>Убрать diff</button>}</div>
          {patch && <details open><summary>{patch.change_set.branch} · {patch.change_set.head_commit.slice(0, 10)}</summary><pre>{patch.patch}</pre></details>}
          <label>Отчёт о работе<textarea value={summary} rows={4} maxLength={16_000} disabled={busy || running} onChange={(event) => { setSummary(event.target.value); setApproved(false); }} /></label>
          <label className="dev-check"><input type="checkbox" checked={approved} disabled={busy || running} onChange={(event) => setApproved(event.target.checked)} />Передать отчёт{patch && ' и показанный diff'} в комнату</label>
          <button type="button" disabled={busy || running || !approved || !summary.trim()} onClick={() => void action(async () => {
            await invoke('bridge_publish', { input: { connection: source.id, task: task.id, attempt, summary: summary.trim(), git: patch ? { base: base.trim(), fingerprint: patch.fingerprint } : null, confirmed: true } });
            setKeepLease(false); setRenewedUntil(''); onAssignment(null); setSummary(''); setPatch(undefined); setApproved(false); setNotice('Результат отправлен на проверку.');
          })}>Отправить результат</button>
        </div></details>
      </>}
      {error && <p className="dev-error" role="alert">{error}</p>}
      {notice && <p role="status">{notice}</p>}
    </section>}
    <BridgeResults source={source} task={task.id} />
  </div>;
}

function McpSetup({ connection, task, attempt }: { connection: string; task: string; attempt: string }) {
  const [client, setClient] = useState<'codex' | 'vscode'>('codex');
  const [launch, setLaunch] = useState<McpLaunch>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [copied, setCopied] = useState(false);
  const config = launch ? client === 'codex'
    ? `[mcp_servers.local_ai_studio]\ncommand = ${JSON.stringify(launch.command)}\nargs = ${JSON.stringify(launch.args)}\n`
    : JSON.stringify({ servers: { local_ai_studio: { type: 'stdio', ...launch } } }, null, 2) : '';

  async function prepare() {
    setBusy(true); setError(''); setCopied(false);
    try { setLaunch(await invoke<McpLaunch>('bridge_mcp_config', { connection, task, attempt })); }
    catch (reason) { setLaunch(undefined); setError(developmentMessage(reason)); }
    finally { setBusy(false); }
  }

  return <details><summary>Подключить другой ИИ через MCP</summary><div className="dev-bridge-box">
    <label>Клиент MCP<select value={client} onChange={(event) => { setClient(event.target.value === 'vscode' ? 'vscode' : 'codex'); setCopied(false); }}>
      <option value="codex">Codex</option><option value="vscode">VS Code / Copilot</option>
    </select></label>
    <p>{client === 'codex' ? 'Добавьте запись в ~/.codex/config.toml.' : 'Добавьте запись через MCP: Open User Configuration в VS Code.'} Затем вызовите <code>read_task_context</code> в открытом worktree.</p>
    <button type="button" className="secondary" disabled={busy} onClick={() => void prepare()}>Получить конфигурацию MCP</button>
    {config && <><textarea aria-label="Конфигурация MCP" readOnly value={config} rows={7} />
      <button type="button" className="secondary" onClick={() => void navigator.clipboard.writeText(config).then(() => setCopied(true), () => setError('Не удалось записать в буфер. Выделите текст конфигурации и скопируйте его.'))}>{copied ? 'Скопировано' : 'Скопировать конфигурацию'}</button></>}
    {error && <p role="alert" className="dev-error">{error}</p>}
  </div></details>;
}

function BridgeResults({ source, task }: { source: Source; task: string }) {
  const [report, setReport] = useState<Report>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  async function refresh() {
    setBusy(true); setError('');
    try { setReport(await invoke<Report>('bridge_submissions', { room: source.id, remote: source.remote, task })); }
    catch (reason) { setReport(undefined); setError(developmentMessage(reason)); }
    finally { setBusy(false); }
  }
  return <section className="dev-bridge-box">
    <h2>Результаты моста</h2>
    <button type="button" className="secondary" disabled={busy} onClick={() => void refresh()}>Обновить результаты</button>
    {error && <p role="alert" className="dev-error">{error}</p>}
    {report?.active && <p>Активная попытка до {new Date(report.active.lease_expires_at).toLocaleTimeString()}{report.active.message ? ` · ${report.active.message}` : ''}{report.active.progress === null ? '' : ` · ${report.active.progress}%`}</p>}
    {report && !report.active && report.submissions.length === 0 && <p>Результатов и активных попыток пока нет.</p>}
    {report?.submissions.map((result) => <article className="dev-bridge-box" key={result.id}>
      <strong>{result.completed ? 'Отправлено на проверку' : 'Незавершённая отправка'}</strong>
      {result.review_queued && <p>Заявка на ревью в очереди. Автоматические проверки ещё не выполнены.</p>}
      {result.summary && <p className="dev-bridge-summary">{result.summary}</p>}
      {result.change_set && <><code>{result.change_set.branch} · {result.change_set.head_commit}</code><p>{result.change_set.changed_files.join(', ')}</p></>}
      {result.patch && <details><summary>Полученный Git diff</summary><pre>{result.patch}</pre></details>}
    </article>)}
  </section>;
}
