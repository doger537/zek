import { useState } from 'react';
import { invoke } from '@tauri-apps/api/core';

type FileVersion = { path: string; base: string | null; target: string | null; source: string | null; result: string | null };
type Bundle = { tree: string; merge_base: string; files: FileVersion[] };
type Resolution = { path: string; content: string | null };

export function ConflictEditor<T>({ room, task, run, disabled, onResolved, explain }: {
  room: string; task?: string; run: string; disabled: boolean;
  onResolved: (result: T) => void; explain: (reason: unknown) => string;
}) {
  const [bundle, setBundle] = useState<Bundle>();
  const [resolutions, setResolutions] = useState<Resolution[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [confirmed, setConfirmed] = useState(false);
  const locked = busy || disabled;

  function change(path: string, content: string | null) {
    setResolutions((previous) => previous.map((entry) => entry.path === path ? { path, content } : entry));
    setConfirmed(false);
  }

  async function load() {
    setBusy(true); setError(''); setConfirmed(false);
    try {
      const data = await invoke<Bundle>(task ? 'integration_conflicts' : 'integration_batch_conflicts', { input: task ? { room, task, run } : { room, run } });
      setBundle(data);
      setResolutions(data.files.map((file) => ({ path: file.path, content: file.result })));
    } catch (reason) { setError(explain(reason)); }
    finally { setBusy(false); }
  }

  async function save() {
    if (!bundle || !confirmed || locked) return;
    setBusy(true); setError('');
    try {
      const result = await invoke<T>(task ? 'integration_resolve' : 'integration_batch_resolve', { input: { room, ...(task ? { task } : {}), run, tree: bundle.tree, resolutions, confirmed: true } });
      setConfirmed(false); setBundle(undefined); setResolutions([]); onResolved(result);
    } catch (reason) { setError(explain(reason)); }
    finally { setBusy(false); }
  }

  return <section className="dev-bridge-box" aria-label={task ? 'Разрешение конфликтов' : 'Разрешение конфликтов пакета'}>
    {!bundle && <button type="button" className="secondary" disabled={locked} onClick={() => void load()}>Открыть редактор конфликтов</button>}
    {bundle && <>
      <p>Merge-base: <code>{bundle.merge_base}</code></p>
      {bundle.files.map((file) => {
        const draft = resolutions.find((entry) => entry.path === file.path);
        const content = draft?.content ?? null;
        return <section className="dev-bridge-box" key={file.path}>
          <strong>{file.path}</strong>
          <div className="dev-conflict-versions">
            {([['База', file.base], [task ? 'Целевая ветка' : 'Накопленный результат', file.target], ['Задача', file.source]] as const).map(([name, text]) => <details key={name}>
              <summary>{name}</summary><pre>{text ?? 'Файл отсутствует'}</pre>
            </details>)}
          </div>
          <div className="dev-bridge-actions">
            <button type="button" className="secondary" disabled={locked} onClick={() => change(file.path, file.target)}>{task ? 'Взять целевую версию' : 'Взять накопленный результат'}</button>
            <button type="button" className="secondary" disabled={locked} onClick={() => change(file.path, file.source)}>Взять версию задачи</button>
          </div>
          <label className="dev-check"><input type="checkbox" checked={content === null} disabled={locked} onChange={(event) => change(file.path, event.target.checked ? null : (file.result ?? file.target ?? file.source ?? ''))} />Удалить {file.path}</label>
          {content !== null && <label>Решение для {file.path}<textarea rows={12} value={content} disabled={locked} onChange={(event) => change(file.path, event.target.value)} /></label>}
        </section>;
      })}
      {!task && <p>После решения Studio продолжит оставшиеся задачи. Следующий конфликт потребует нового подтверждения.</p>}
      <label className="dev-check"><input type="checkbox" checked={confirmed} disabled={locked} onChange={(event) => setConfirmed(event.target.checked)} />Проверил решение; создать новый кандидат без изменения исходных веток</label>
      <div className="dev-bridge-actions">
        <button type="button" disabled={locked || !confirmed} onClick={() => void save()}>Создать кандидат из решения</button>
        <button type="button" className="secondary" disabled={busy} onClick={() => { setBundle(undefined); setResolutions([]); setConfirmed(false); setError(''); }}>Закрыть редактор конфликтов</button>
      </div>
    </>}
    {error && <p className="dev-error" role="alert">{error}</p>}
  </section>;
}
