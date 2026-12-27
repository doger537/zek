import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { ConflictEditor } from './ConflictEditor';
import { CheckPlanPanel } from './CheckPlanPanel';

type Candidate = { selection: { task: string; run: string }; title: string; sha: string; directory: string; target_branch: string; target_sha: string };
type Batch = {
  id: string; created: number; candidates: Candidate[]; current: boolean; reviewed_sha: string | null;
  resolution_of?: string;
  outcome: { state: 'ready'; sha: string; diff: string; files: string[] } | { state: 'conflict'; task: string; paths: string[]; completed: number };
};

export function BatchIntegrationPanel({ room, disabled, explain }: { room: string; disabled: boolean; explain: (error: unknown) => string }) {
  const [options, setOptions] = useState<Candidate[]>([]);
  const [selected, setSelected] = useState<string[]>([]);
  const [batches, setBatches] = useState<Batch[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [confirmed, setConfirmed] = useState(false);
  const [review, setReview] = useState('');
  const locked = busy || disabled;
  const inputs = selected.flatMap((id) => options.filter((candidate) => candidate.selection.run === id));
  const first = inputs[0];
  const compatible = (candidate: Candidate) => !first || candidate.directory === first.directory && candidate.target_branch === first.target_branch && candidate.target_sha === first.target_sha;

  const load = () => Promise.all([
    invoke<Candidate[]>('integration_batch_options', { room }),
    invoke<Batch[]>('integration_batch_runs', { room }),
  ]);

  useEffect(() => {
    let active = true;
    setBusy(true);
    void Promise.all([
      invoke<Candidate[]>('integration_batch_options', { room }),
      invoke<Batch[]>('integration_batch_runs', { room }),
    ]).then(([choices, results]) => {
      if (active) { setOptions(choices); setBatches(results); }
    }, (reason: unknown) => { if (active) setError(explain(reason)); }).finally(() => { if (active) setBusy(false); });
    return () => { active = false; };
  }, [room, explain]);

  async function work(operation: () => Promise<void>) {
    setBusy(true); setError('');
    try { await operation(); }
    catch (reason) { setError(explain(reason)); }
    finally { setBusy(false); }
  }

  function update(result: Batch) { setBatches((previous) => [result, ...previous.filter((batch) => batch.id !== result.id)].slice(0, 8)); }

  function move(index: number, offset: number) {
    const next = [...selected];
    const value = next[index];
    const other = next[index + offset];
    if (!value || !other) return;
    next[index] = other; next[index + offset] = value;
    setSelected(next); setConfirmed(false);
  }

  return <section className="dev-bridge-box" aria-label="Пакетная интеграция">
    <h2>Общий кандидат нескольких задач</h2>
    <p>Выберите 2–8 проверенных задач одной целевой ветки. Порядок списка определяет порядок merge.</p>
    <button type="button" className="secondary" disabled={locked} onClick={() => void work(async () => {
      const [choices, results] = await load(); setOptions(choices); setBatches(results); setSelected([]); setConfirmed(false); setReview('');
    })}>Обновить кандидаты и пакеты</button>
    {options.length === 0 && !busy && <p>Нет актуальных кандидатов с подтверждённым ревью.</p>}
    {options.map((candidate) => {
      const id = candidate.selection.run;
      return <label key={id} className="dev-check"><input type="checkbox" checked={selected.includes(id)} disabled={locked || !selected.includes(id) && (selected.length >= 8 || !compatible(candidate))} onChange={(event) => {
        setSelected(event.target.checked ? [...selected, id] : selected.filter((value) => value !== id)); setConfirmed(false);
      }} />{candidate.title} · {candidate.target_branch} · {candidate.sha.slice(0, 10)}</label>;
    })}
    {inputs.length > 0 && <><small>{first?.directory} · {first?.target_branch} · {first?.target_sha.slice(0, 12)}</small>
      <ol>{inputs.map((candidate, index) => <li key={candidate.selection.run}>
        {candidate.title} <button type="button" className="secondary" disabled={locked || index === 0} aria-label={`Раньше: ${candidate.title}`} onClick={() => move(index, -1)}>↑</button>{' '}
        <button type="button" className="secondary" disabled={locked || index === inputs.length - 1} aria-label={`Позже: ${candidate.title}`} onClick={() => move(index, 1)}>↓</button>
      </li>)}</ol>
      <label className="dev-check"><input type="checkbox" checked={confirmed} disabled={locked} onChange={(event) => setConfirmed(event.target.checked)} />Подтверждаю состав и порядок пакета</label>
      <button type="button" disabled={locked || inputs.length < 2 || !confirmed} onClick={() => void work(async () => {
        update(await invoke<Batch>('integration_batch_prepare', { input: { room, selections: inputs.map((candidate) => candidate.selection), confirmed: true } }));
        setConfirmed(false); setReview('');
      })}>Подготовить общий кандидат</button>
    </>}
    {error && <p className="dev-error" role="alert">{error}</p>}
    {batches.map((batch, index) => <details key={batch.id} open={index === 0}>
      <summary>{batch.outcome.state === 'ready' ? 'Общий кандидат' : 'Конфликт пакета'} · {batch.candidates.length} задачи · {new Date(batch.created * 1000).toLocaleString()}</summary>
      <div className="dev-bridge-box">
        <ol>{batch.candidates.map((candidate) => <li key={candidate.selection.task}>{candidate.title} · <code>{candidate.sha}</code></li>)}</ol>
        {batch.resolution_of && <p>Продолжение пакета <code>{batch.resolution_of.slice(0, 8)}</code></p>}
        {!batch.current && <p role="status">Пакет устарел: изменились входные данные.</p>}
        {batch.outcome.state === 'conflict' ? <>
          <p>Остановлено на задаче: {batch.candidates.find((candidate) => candidate.selection.task === (batch.outcome.state === 'conflict' ? batch.outcome.task : ''))?.title}</p>
          <ul>{batch.outcome.paths.map((path) => <li key={path}>{path}</li>)}</ul>
          <p>Объединено задач: {batch.outcome.completed}. Разрешите текстовый конфликт, чтобы продолжить пакет. Исходные ветки сохранены.</p>
          <ConflictEditor<Batch> room={room} run={batch.id} disabled={locked || !batch.current} onResolved={update} explain={explain} />
        </> : <>
          <p>Итоговый SHA: <code>{batch.outcome.sha}</code></p>
          <CheckPlanPanel room={room} run={batch.id} sha={batch.outcome.sha} current={batch.current} disabled={locked} />
          <details><summary>Diff общего кандидата</summary><pre>{batch.outcome.diff}</pre></details>
          {batch.reviewed_sha && <p>{batch.current ? 'Ревью пакета сохранено' : 'Историческое ревью пакета'} для <code>{batch.reviewed_sha}</code>.</p>}
          <label className="dev-check"><input type="checkbox" checked={review === batch.id} disabled={locked || !batch.current} onChange={(event) => setReview(event.target.checked ? batch.id : '')} />Проверил итоговый SHA пакета</label>
          <button type="button" className="secondary" disabled={locked || !batch.current || review !== batch.id} onClick={() => {
            if (batch.outcome.state !== 'ready') return;
            const sha = batch.outcome.sha;
            void work(async () => { update(await invoke<Batch>('integration_batch_approve', { input: { room, run: batch.id, sha, confirmed: true } })); setReview(''); });
          }}>Подтвердить ревью пакета</button>
        </>}
      </div>
    </details>)}
  </section>;
}
