import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { Report } from './BridgePanel';
import { developmentMessage } from './development';
import { ConflictEditor } from './ConflictEditor';
import { BatchIntegrationPanel } from './BatchIntegrationPanel';
import { ExecutionPanel } from './ExecutionPanel';
import { CheckPlanPanel } from './CheckPlanPanel';

type Run = {
  id: string; created: number; submission: string; directory: string; source_branch: string; target_branch: string;
  base_sha: string; source_sha: string; target_sha: string; files: string[]; reviewed_sha?: string;
  current: boolean;
  resolution_of?: string;
  outcome: { state: 'ready'; sha: string; diff: string } | { state: 'conflict'; paths: string[] };
};

const messages: Record<string, string> = {
  INTEGRATION_BRANCH: 'Проверьте имена веток. Ветка задачи и целевая ветка должны отличаться.',
  INTEGRATION_OBJECTS: 'В локальном репозитории Host не найдены нужные объекты или SHA больше не совпадают.',
  INTEGRATION_SCOPE: 'Фактический список файлов отличается от присланного.',
  INTEGRATION_CONTRACT: 'В коммите нет contract.json действующей версии или он отличается от контракта задачи.',
  INTEGRATION_WHITESPACE: 'Git обнаружил ошибки пробелов или маркеры конфликта в diff.',
  INTEGRATION_MERGE: 'Не удалось подготовить промежуточный коммит.',
  INTEGRATION_STORAGE: 'Не удалось сохранить или открыть результат проверки.',
  INTEGRATION_STALE: 'Задача, контракт или Git-ветка изменились. Подготовьте новую проверку.',
  INTEGRATION_ALREADY_MERGED: 'Коммит задачи уже входит в целевую ветку.',
  INTEGRATION_SUBMISSION: 'В задании нет завершённой отправки с Git-коммитом.',
  INTEGRATION_CONFLICT_TYPE: 'Этот конфликт нельзя открыть как обычный текстовый файл. Разрешите его в отдельной Git-ветке.',
  INTEGRATION_CONFLICT_LIMIT: 'Конфликт превышает ограничения редактора: до 8 файлов и 64 КиБ на версию файла.',
  INTEGRATION_CONFLICT_MARKERS: 'В решении остались маркеры конфликта. Уберите их перед созданием кандидата.',
  INTEGRATION_BATCH_SELECTION: 'Выберите от двух до восьми разных задач.',
  INTEGRATION_BATCH_TARGET: 'У кандидатов должны совпадать локальный репозиторий, целевая ветка и её исходный SHA.',
  INTEGRATION_BATCH_REVIEW: 'Каждый входной кандидат должен пройти отдельное ревью.',
  INTEGRATION_BATCH_EMPTY: 'В итоговом пакете нет изменений относительно целевой ветки.',
};

function explain(reason: unknown) {
  return typeof reason === 'string' && Object.hasOwn(messages, reason) ? messages[reason]! : developmentMessage(reason);
}

export function IntegrationPanel({ room, task }: { room: string; task: string }) {
  const [runs, setRuns] = useState<Run[]>([]);
  const [submissions, setSubmissions] = useState<Report['submissions']>([]);
  const [selected, select] = useState('');
  const [directory, setDirectory] = useState('');
  const [target, setTarget] = useState('main');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [confirmed, setConfirmed] = useState(false);
  const [reviewedRun, setReviewedRun] = useState('');
  const [batchOpen, setBatchOpen] = useState(false);
  const [executionOpen, setExecutionOpen] = useState(false);

  const read = () => Promise.all([
    invoke<Run[]>('integration_runs', { room, task }),
    invoke<Report>('bridge_submissions', { room, remote: false, task }),
  ]);

  async function work(operation: () => Promise<void>) {
    setBusy(true); setError('');
    try { await operation(); }
    catch (reason) { setError(explain(reason)); }
    finally { setBusy(false); }
  }

  function update(next: Run) {
    setRuns((previous) => [next, ...previous.filter((run) => run.id !== next.id)].slice(0, 8));
  }

  useEffect(() => {
    let active = true;
    setBusy(true);
    void Promise.all([
      invoke<Run[]>('integration_runs', { room, task }),
      invoke<Report>('bridge_submissions', { room, remote: false, task }),
    ]).then(([nextRuns, report]) => {
      if (active) { setRuns(nextRuns); setSubmissions(report.submissions); }
    }, (reason: unknown) => { if (active) setError(explain(reason)); }).finally(() => { if (active) setBusy(false); });
    return () => { active = false; };
  }, [room, task]);

  const available = submissions.filter((item) => item.completed && item.change_set);
  const submission = available.find((item) => item.id === selected) ?? available[0];
  return <div className="dev-bridge-pane"><section className="dev-code dev-bridge" aria-label="Git-интеграция">
    <form className="dev-bridge-box" onSubmit={(event) => {
      event.preventDefault();
      if (!submission || !confirmed) return;
      void work(async () => {
        update(await invoke<Run>('integration_prepare', { input: { room, task, submission: submission.id, directory: directory.trim(), target: target.trim(), confirmed: true } }));
        setConfirmed(false);
      });
    }}>
      <h2>Проверка Git-коммита</h2>
      <button type="button" className="secondary" disabled={busy} onClick={() => void work(async () => {
        const [nextRuns, report] = await read(); setRuns(nextRuns); setSubmissions(report.submissions);
      })}>Обновить отправки и проверки</button>
      <label>Отправка задачи<select value={submission?.id ?? ''} disabled={busy || !submission} onChange={(event) => { select(event.target.value); setConfirmed(false); }}>
        {!submission && <option value="">Нет завершённых отправок с Git</option>}
        {available.map((item) => <option key={item.id} value={item.id}>{item.change_set!.branch} · {item.change_set!.head_commit.slice(0, 12)}</option>)}
      </select></label>
      <label>Корень Git у Host<input required value={directory} disabled={busy} onChange={(event) => { setDirectory(event.target.value); setConfirmed(false); }} /></label>
      <label>Целевая ветка<input required value={target} disabled={busy} onChange={(event) => { setTarget(event.target.value); setConfirmed(false); }} /></label>
      <label className="dev-check"><input type="checkbox" checked={confirmed} disabled={busy} onChange={(event) => setConfirmed(event.target.checked)} />Разрешаю прочитать этот локальный репозиторий</label>
      <button type="submit" disabled={busy || !submission || !directory.trim() || !target.trim() || !confirmed}>Подготовить интеграционный коммит</button>
    </form>
    {error && <p role="alert" className="dev-error">{error}</p>}
    <p className="dev-muted">Проектные тесты, сборка и публикация целевой ветки недоступны до подключения изолированного запуска.</p>
    <details onToggle={(event) => setExecutionOpen(event.currentTarget.open)}><summary>Окружение проверок</summary>
      {executionOpen && <ExecutionPanel room={room} />}
    </details>
    {runs.map((run, index) => <details key={run.id} open={index === 0}>
      <summary>{run.outcome.state === 'ready' ? 'Интеграционный коммит' : 'Конфликт'} · {run.target_branch} · {new Date(run.created * 1000).toLocaleString()}</summary>
      <div className="dev-bridge-box">
        <small>База: <code>{run.base_sha}</code><br />Задача: <code>{run.source_sha}</code><br />Цель: <code>{run.target_sha}</code></small>
        <p>{run.files.join(', ')}</p>
        {run.resolution_of && <p>Решение конфликта <code>{run.resolution_of.slice(0, 8)}</code></p>}
        {!run.current && <p role="status">Проверка устарела: задача, контракт или Git-ветка изменились.</p>}
        {run.outcome.state === 'conflict' ? <><p>Конфликтующие пути:</p><ul>{run.outcome.paths.map((path) => <li key={path}>{path}</li>)}</ul>
          <ConflictEditor<Run> room={room} task={task} run={run.id} disabled={busy || !run.current} onResolved={update} explain={explain} />
        </> : <>
          <p>SHA: <code>{run.outcome.sha}</code></p>
          <CheckPlanPanel room={room} task={task} run={run.id} sha={run.outcome.sha} current={run.current} disabled={busy} />
          <details><summary>Diff интеграционного коммита</summary><pre>{run.outcome.diff}</pre></details>
          {run.reviewed_sha && <p>{run.current ? 'Ревью сохранено' : 'Историческое ревью'} для <code>{run.reviewed_sha}</code>.</p>}
          <label className="dev-check"><input type="checkbox" checked={reviewedRun === run.id} disabled={busy || !run.current} onChange={(event) => setReviewedRun(event.target.checked ? run.id : '')} />Проверил изменения этого SHA</label>
          <button type="button" className="secondary" disabled={busy || !run.current || reviewedRun !== run.id} onClick={() => {
            if (run.outcome.state !== 'ready') return;
            const sha = run.outcome.sha;
            void work(async () => { update(await invoke<Run>('integration_approve', { input: { room, task, run: run.id, sha, confirmed: true } })); setReviewedRun(''); });
          }}>Подтвердить ревью</button>
        </>}
      </div>
    </details>)}
    <details onToggle={(event) => setBatchOpen(event.currentTarget.open)}><summary>Несколько задач</summary>
      {batchOpen && <BatchIntegrationPanel room={room} disabled={busy} explain={explain} />}
    </details>
  </section></div>;
}
