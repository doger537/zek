import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { ReviewSelection } from './IntegrationReviewPanel';

type Proposal = { destination: { path: string }; branch: string; expected: string; sha: string; expires: number };
type Preview = { proposal: Proposal; digest: string };
type Outcome = 'applied' | 'not_applied' | 'target_changed' | 'uncertain';
type Publication = {
  intent: { id: string; proposal: Proposal; started: number };
  result: { outcome: Outcome; observed: string | null; error: string | null } | null;
};

const messages: Record<string, string> = {
  PUBLICATION_DESTINATION: 'Укажите корень существующего локального bare-репозитория за пределами хранилища Studio.',
  PUBLICATION_DESTINATION_CHANGED: 'Каталог назначения изменился. Состояние прежней ветки проверить не удалось.',
  PUBLICATION_WORKTREES: 'У этого bare-репозитория есть рабочие копии. Выберите репозиторий без worktree.',
  PUBLICATION_TARGET_CHANGED: 'Целевая ветка сдвинулась или отсутствует. Обновление остановлено.',
  PUBLICATION_SYMBOLIC_REF: 'Целевая ветка должна быть прямой ссылкой Git.',
  PUBLICATION_NOT_FAST_FORWARD: 'Подтверждённый SHA не продолжает историю целевой ветки.',
  PUBLICATION_HUMAN_REQUIRED: 'Сначала сохраните человеческое ревью этого точного SHA.',
  PUBLICATION_AI_REQUIRED: 'Для обновления нужно AI-ревью по этому отчёту проверок.',
  PUBLICATION_AI_BLOCKED: 'В AI-ревью есть блокирующие замечания.',
  PUBLICATION_AI_STALE: 'AI-ревью не соответствует текущему отчёту проверок.',
  PUBLICATION_CONFIRM_SHA: 'Подтвердите полный новый SHA из предпросмотра.',
  PUBLICATION_PREVIEW_CHANGED: 'Условия обновления изменились. Подготовьте новый предпросмотр.',
  PUBLICATION_RECOVERY_REQUIRED: 'Сначала сверьте результат предыдущей попытки.',
  PUBLICATION_ALREADY_APPLIED: 'Этот подтверждённый SHA уже был применён в данном репозитории.',
  PUBLICATION_REF_TRANSACTION: 'Git не подтвердил транзакцию ветки. Проверьте состояние попытки.',
  PUBLICATION_IMPORT: 'Git не смог импортировать проверенный коммит в репозиторий назначения.',
  REVIEW_CHECKS_EXPIRED: 'Срок действия проверок истёк. Нужны новые test, build и AI-ревью.',
  REVIEW_CHECKS_SUPERSEDED: 'Для кандидата есть более поздняя попытка проверок.',
  INTEGRATION_STALE: 'Входы кандидата изменились. Подготовьте актуальный кандидат.',
  EXECUTION_BUSY: 'Подождите завершения текущих проверок или обновления ветки.',
  EXECUTION_RECOVERY_REQUIRED: 'Сначала завершите очистку контейнерного запуска.',
  EXECUTION_STATE: 'Не удалось прочитать или сохранить состояние операции.',
  PUBLICATION_STATE: 'Не удалось прочитать или сохранить состояние операции.',
};
const outcomes: Record<Outcome, string> = {
  applied: 'Целевая ветка обновлена', not_applied: 'Обновление не применено',
  target_changed: 'Ветка уже изменилась', uncertain: 'Применение не удалось однозначно подтвердить',
};
function explain(error: unknown) {
  if (typeof error === 'string' && Object.hasOwn(messages, error)) return messages[error]!;
  return typeof error === 'string' && /^[A-Z_]+$/.test(error) ? `Операция не подтверждена (${error}).` : 'Операция не подтверждена.';
}

export function TargetPublicationPanel(props: { selection: ReviewSelection; eligible: boolean }) {
  const [open, setOpen] = useState(false);
  return <details onToggle={(event) => setOpen(event.currentTarget.open)}>
    <summary>Обновление целевой ветки</summary>
    {open && <PublicationControls {...props} />}
  </details>;
}

function PublicationControls({ selection, eligible }: { selection: ReviewSelection; eligible: boolean }) {
  const [destination, setDestination] = useState('');
  const [preview, setPreview] = useState<Preview>();
  const [sha, setSha] = useState('');
  const [history, setHistory] = useState<Publication[]>();
  const [refresh, setRefresh] = useState(0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const { candidate, room, plan } = selection.plan;
  const { kind, run } = candidate;
  const task = kind === 'single' ? candidate.task : undefined;
  const { checks } = selection;

  useEffect(() => {
    let closed = false;
    const reference = { plan: { room, candidate: kind === 'single' ? { kind, task, run } : { kind, run }, plan }, checks };
    void invoke<Publication[]>('integration_publish_history', { selection: reference }).then(
      (rows) => { if (!closed) setHistory(rows); },
      (reason: unknown) => { if (!closed) setError(explain(reason)); },
    );
    return () => { closed = true; };
  }, [checks, kind, plan, room, run, task, refresh]);

  async function act(action: () => Promise<void>, reload = false) {
    setBusy(true); setError('');
    try { await action(); }
    catch (reason) { setError(explain(reason)); }
    finally { setBusy(false); if (reload) setRefresh((previous) => previous + 1); }
  }

  const pending = history?.some((item) => !item.result);
  const locked = busy || !eligible || !history || pending;
  return <section className="dev-bridge-box" aria-label="Обновление целевой ветки Git">
    <p>Укажите локальный bare-репозиторий без рабочих копий. Git обновит ветку только с ожидаемого старого SHA.</p>
    {!eligible && <p>Для обновления нужны актуальные проверки, AI-ревью без блокирующих замечаний и человеческое подтверждение SHA.</p>}
    <label>Путь к локальному bare-репозиторию<input value={destination} disabled={locked} onChange={(event) => {
      setDestination(event.target.value); setPreview(undefined); setSha('');
    }} /></label>
    <div className="dev-bridge-actions">
      <button type="button" disabled={locked || !destination.trim()} onClick={() => void act(async () => {
        setPreview(undefined); setSha('');
        setPreview(await invoke<Preview>('integration_publish_preview', { input: { selection, destination: destination.trim() } }));
      })}>Подготовить обновление ветки</button>
      <button type="button" className="secondary" disabled={busy} onClick={() => { setError(''); setRefresh((previous) => previous + 1); }}>Обновить журнал Git</button>
    </div>
    {preview && <>
      <p>Репозиторий: <code>{preview.proposal.destination.path}</code> · ветка <code>{preview.proposal.branch}</code></p>
      <p>Старый SHA: <code>{preview.proposal.expected}</code></p>
      <p>Новый SHA: <code aria-label="Новый SHA целевой ветки">{preview.proposal.sha}</code></p>
      <label>Подтвердите полный новый SHA<input value={sha} disabled={locked} onChange={(event) => setSha(event.target.value)} /></label>
      <button type="button" disabled={locked || sha.trim() !== preview.proposal.sha} onClick={() => void act(async () => {
        setPreview(undefined); setSha('');
        await invoke('integration_publish_apply', { input: { selection, destination: preview.proposal.destination.path, digest: preview.digest, confirmed_sha: sha.trim() } });
      }, true)}>Обновить целевую ветку</button>
    </>}
    {busy && <p role="status">Git проверяет состояние операции…</p>}
    {error && <p role="alert" className="dev-error">{error}</p>}
    {history?.map(({ intent, result }) => <div className="dev-bridge-box" key={intent.id}>
      <strong>{result ? outcomes[result.outcome] : 'Нужно сверить состояние ветки'}</strong>
      <small>{new Date(intent.started * 1000).toLocaleString()} · {intent.proposal.destination.path} · {intent.proposal.branch}</small>
      <p><code>{intent.proposal.expected}</code> → <code>{intent.proposal.sha}</code></p>
      {result?.observed && <p>Наблюдаемый SHA: <code>{result.observed}</code></p>}
      {result?.error && <p>{explain(result.error)}</p>}
      {!result && <button type="button" className="secondary" disabled={busy} onClick={() => void act(async () => {
        await invoke('integration_publish_recover', { selection, id: intent.id });
      }, true)}>Сверить результат прерванного обновления</button>}
    </div>)}
  </section>;
}
