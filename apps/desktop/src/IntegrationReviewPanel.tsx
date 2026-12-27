import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { Profile, Usage } from './ai-types';
import { TargetPublicationPanel } from './TargetPublicationPanel';

export type CheckPlanRef = { room: string; candidate: { kind: 'single'; task: string; run: string } | { kind: 'batch'; run: string }; plan: string };
export type ReviewSelection = { plan: CheckPlanRef; checks: string };
type Selection = ReviewSelection;
type Preview = { profile: Profile; sha: string; prompt: string; digest: string; expires: number; max_output_tokens: number };
type Severity = 'critical' | 'high' | 'medium' | 'low' | 'informational';
type Finding = { severity: Severity; file: string; side: 'old' | 'new'; line: number; description: string; reason: string; suggested_fix: string };
type Review = {
  sha: string; target: string; policy: string; created: number; evidence_expires: number;
  evidence_digest: string; prompt_digest: string; profile: Profile; model: string | null;
  usage: Usage | null; summary: string; blocking: boolean; entries: { id: string; finding: Finding }[];
};
type SavedReview = { review: Review; current: boolean };

const severityLabels = { critical: 'Критическое', high: 'Высокое', medium: 'Среднее', low: 'Низкое', informational: 'Информация' };
const reasons: Record<string, string> = {
  REVIEW_CHECKS_REQUIRED: 'Для AI-ревью нужны успешные test и build и подтверждённая очистка.',
  REVIEW_CHECKS_EXPIRED: 'Срок действия проверок истёк. Запустите test и build снова.',
  REVIEW_CHECKS_SUPERSEDED: 'Есть более поздняя попытка. Откройте её отчёт или повторите проверки.',
  REVIEW_CHECKS_MISMATCH: 'Отчёт не соответствует этому снимку и SHA.',
  REVIEW_CONTEXT_LIMIT: 'Diff и контракт не помещаются в допустимый запрос. Разделите изменение на меньшие кандидаты.',
  REVIEW_CONTEXT_SECRET: 'В тексте запроса обнаружен маркер приватного ключа. Отправка заблокирована.',
  REVIEW_EMPTY_DIFF: 'У кандидата нет изменений относительно выбранного target.',
  REVIEW_ALREADY_SAVED: 'Для этой попытки уже сохранено AI-ревью. Обновите результат.',
  REVIEW_CONFIRM: 'Подтвердите отправку показанного запроса.',
  REVIEW_PREVIEW_CHANGED: 'Данные или результаты изменились. Подготовьте предпросмотр снова.',
  REVIEW_OUTPUT_INVALID: 'Модель вернула неверный формат или сослалась на строку вне проверяемого файла. Результат не сохранён.',
  REVIEW_OUTPUT_TRUNCATED: 'Ответ модели был обрезан. Результат не сохранён.',
  INTEGRATION_STALE: 'Кандидат устарел. Обновите проверку интеграции.',
  EXECUTION_BUSY: 'Уже выполняется контейнерная проверка, очистка или AI-ревью.',
  EXECUTION_RECOVERY_REQUIRED: 'Перед AI-ревью завершите очистку предыдущего запуска.',
  EXECUTION_PLAN_CORRUPT: 'Снимок или план проверок повреждён.',
  EXECUTION_STATE: 'Не удалось сохранить или прочитать локальное AI-ревью.',
  not_configured: 'Настройте локальный профиль в AI Gateway или обновите подтверждение, если профиль изменился.',
  budget_exceeded: 'В локальном бюджете не хватает средств для этого запроса.',
  busy: 'AI Gateway занят другим запросом.',
  authentication: 'Провайдер отклонил ключ AI Gateway.',
  timeout: 'Провайдер не ответил за отведённое время. Автоматического повтора не было.',
};
function explain(error: unknown) {
  if (typeof error === 'string' && Object.hasOwn(reasons, error)) return reasons[error]!;
  const code = typeof error === 'string' && /^[a-z_]{1,60}$/i.test(error) ? ` (${error})` : '';
  return `AI-ревью не подтверждено${code}. Автоматического повтора не было.`;
}

export function IntegrationReviewPanel(props: { selection: Selection; current: boolean; passed: boolean; disabled: boolean }) {
  const [open, setOpen] = useState(false);
  return <details onToggle={(event) => setOpen(event.currentTarget.open)}>
    <summary>AI-ревью</summary>
    {open && <ReviewControls {...props} />}
  </details>;
}

function ReviewControls({ selection, current, passed, disabled }: { selection: Selection; current: boolean; passed: boolean; disabled: boolean }) {
  const [result, setResult] = useState<SavedReview | null>();
  const [preview, setPreview] = useState<Preview>();
  const [confirmed, setConfirmed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [refresh, setRefresh] = useState(0);
  const { room, candidate, plan } = selection.plan;
  const { kind, run } = candidate;
  const task = kind === 'single' ? candidate.task : undefined;
  const { checks } = selection;

  useEffect(() => {
    let closed = false;
    const reference = { plan: { room, candidate: kind === 'single' ? { kind, task, run } : { kind, run }, plan }, checks };
    void invoke<SavedReview | null>('integration_review_result', { selection: reference }).then(
      (review) => { if (!closed) setResult((previous) => review ?? previous ?? null); },
      (reason: unknown) => { if (!closed) setError(explain(reason)); },
    );
    return () => { closed = true; };
  }, [room, kind, run, task, plan, checks, refresh, disabled]);

  async function act(action: () => Promise<void>) {
    setBusy(true); setError('');
    try { await action(); }
    catch (reason) { setError(explain(reason)); }
    finally { setBusy(false); }
  }

  const saved = result?.review;
  const locked = busy || disabled || !current || !passed || result !== null;
  return <section className="dev-bridge-box" aria-label="AI-ревью проверенного SHA">
    {saved && <>
      <strong>{saved.blocking ? 'AI-ревью: есть блокирующие замечания' : 'AI-ревью: блокирующих замечаний нет'}</strong>
      <p>{saved.summary}</p>
      {(!current || !result?.current || saved.evidence_expires * 1000 <= Date.now()) && <p>Историческое AI-ревью.</p>}
      <small>{new Date(saved.created * 1000).toLocaleString()} · {saved.model ?? saved.profile.model} · {saved.policy}</small>
      <details><summary>Проверенный SHA и результаты</summary>
        <p>SHA: <code>{saved.sha}</code> · target: <code>{saved.target}</code></p>
        <p>Отчёт проверок: <code>{saved.evidence_digest}</code></p>
        <p>Запрос: <code>{saved.prompt_digest}</code></p>
        {saved.usage && <p>Токены: {saved.usage.total_tokens ?? 'нет данных'}</p>}
      </details>
      {saved.entries.length > 0 && <ol>{saved.entries.map(({ id, finding }) => <li key={id}>
        <strong>{id} · {severityLabels[finding.severity]}</strong> · <code>{finding.file}:{finding.line}</code> ({finding.side === 'old' ? 'до изменения' : 'после изменения'})
        <p>{finding.description}</p><p>Причина: {finding.reason}</p><p>Исправление: {finding.suggested_fix}</p>
      </li>)}</ol>}
      <TargetPublicationPanel selection={selection} eligible={current && !!result?.current && !saved.blocking && !disabled} />
    </>}
    {!passed && !saved && <p>Для AI-ревью нужны успешные test и build и подтверждённая очистка.</p>}
    {!saved && <div className="dev-bridge-actions">
      <button type="button" disabled={locked} onClick={() => void act(async () => {
        setPreview(undefined); setConfirmed(false);
        setPreview(await invoke<Preview>('integration_review_preview', { selection }));
      })}>Подготовить запрос AI-ревью</button>
      <button type="button" className="secondary" disabled={busy} onClick={() => { setError(''); setRefresh((previous) => previous + 1); }}>Обновить AI-ревью</button>
    </div>}
    {preview && !saved && <>
      <p>SHA <code>{preview.sha}</code> · модель <code>{preview.profile.model}</code> · {preview.profile.base_url}</p>
      <small>Проверки действуют до {new Date(preview.expires * 1000).toLocaleString()} · до {preview.max_output_tokens} токенов ответа</small>
      <pre aria-label="Точный запрос AI-ревью">{preview.prompt}</pre>
      <label className="dev-check"><input type="checkbox" disabled={locked} checked={confirmed} onChange={(event) => setConfirmed(event.target.checked)} />Проверил запрос, разрешаю отправку этому провайдеру и возможный расход</label>
      <button type="button" disabled={locked || !confirmed} onClick={() => void act(async () => {
        setConfirmed(false);
        const review = await invoke<Review>('integration_review_submit', { input: { selection, digest: preview.digest, profile: preview.profile, confirmed: true } });
        setResult({ review, current: true });
        setPreview(undefined);
      })}>Запустить AI-ревью</button>
    </>}
    {busy && <p role="status">AI-ревью обрабатывается…</p>}
    {error && <p role="alert" className="dev-error">{error}</p>}
  </section>;
}
