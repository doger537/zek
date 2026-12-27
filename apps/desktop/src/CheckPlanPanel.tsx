import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { CheckRunPanel } from './CheckRunPanel';

type Props = { room: string; run: string; task?: string; sha: string; current: boolean; disabled: boolean };
type Plan = {
  id: string; created: number; sha: string; image: string; policy: string; digest: string; current: boolean;
  commands: string[][]; manifest: { tree: string; bytes: number; digest: string; files: { path: string; size: number; sha256: string; mode: string }[] };
};
const messages: Record<string, string> = {
  EXECUTION_CONFIRM: 'Подтвердите локальное сохранение снимка.', EXECUTION_IMAGE_ID: 'Нужен полный image ID sha256: и 64 строчных hex-символа.',
  EXECUTION_PLAN_STEPS: 'Проверки начинаются с test, затем возможен build.', EXECUTION_NODE_SCRIPT: 'В package.json выбранного коммита не найдены допустимые scripts.test/build.',
  EXECUTION_NODE_PACKAGE: 'Нужны корневые package.json и package-lock.json. package.json — корректный JSON до 64 КиБ.',
  EXECUTION_SNAPSHOT_PATH: 'Снимок содержит закрытые/непереносимые пути, symlink или submodule. Подготовка отклонена целиком.',
  EXECUTION_SNAPSHOT_LIMIT: 'Снимок превышает лимиты: 1000 файлов, 2 МиБ на файл, 16 МиБ суммарно.',
  EXECUTION_SNAPSHOT_SECRET: 'В Git blobs обнаружен маркер приватного ключа. Снимок не сохранён.',
  EXECUTION_SNAPSHOT_FORMAT: 'Git-объекты снимка не соответствуют ожидаемому формату.', EXECUTION_PLAN_CORRUPT: 'Сохранённый план или bytes снимка повреждены. Не используйте его для проверок.',
  EXECUTION_PLAN_LIMIT: 'Для этого кандидата уже сохранено 16 планов.', EXECUTION_BUSY: 'Дождитесь подготовки другого снимка.',
  INTEGRATION_STALE: 'Кандидат или его входы изменились. Обновите интеграцию.', EXECUTION_CANDIDATE: 'Подготовить план можно только для готового интеграционного SHA.',
  FORBIDDEN: 'План доступен только локальному Host.',
};
const explain = (reason: unknown) => typeof reason === 'string' && Object.hasOwn(messages, reason) ? messages[reason]! : 'Подготовка не подтверждена. Команды не запускались.';

export function CheckPlanPanel(props: Props) {
  const [open, setOpen] = useState(false);
  return <details onToggle={(event) => setOpen(event.currentTarget.open)}>
    <summary>План проверок и снимок SHA</summary>
    {open && <PlanForm {...props} />}
  </details>;
}

function PlanForm({ room, run, task, sha, current, disabled }: Props) {
  const [plans, setPlans] = useState<Plan[]>([]);
  const [image, setImage] = useState('');
  const [build, setBuild] = useState(true);
  const [confirmed, setConfirmed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const candidate = task ? { kind: 'single' as const, task, run } : { kind: 'batch' as const, run };
  const locked = busy || disabled;

  useEffect(() => {
    let active = true;
    setBusy(true);
    void invoke<Plan[]>('execution_plans', { room, candidate: task ? { kind: 'single', task, run } : { kind: 'batch', run } })
      .then((next) => { if (active) setPlans(next); }, (reason: unknown) => { if (active) setError(explain(reason)); })
      .finally(() => { if (active) setBusy(false); });
    return () => { active = false; };
  }, [room, run, task, current]);

  async function prepare() {
    if (!current || !confirmed || locked) return;
    setBusy(true); setError('');
    try {
      const plan = await invoke<Plan>('execution_plan_prepare', { input: { room, candidate, sha, image: image.trim(), steps: build ? ['test', 'build'] : ['test'], confirmed: true } });
      setPlans((previous) => [plan, ...previous].slice(0, 8)); setConfirmed(false);
    } catch (reason) { setError(explain(reason)); }
    finally { setBusy(false); }
  }

  return <section className="dev-bridge-box" aria-label="Подготовка проверок SHA">
    <p>Снимок из Git SHA <code>{sha}</code>. Подготовка плана не читает рабочую папку и не запускает команды.</p>
    <label>Image ID для плана<input value={image} placeholder="sha256:…" disabled={locked || !current} onChange={(event) => { setImage(event.target.value); setConfirmed(false); }} /></label>
    <p><code>npm --offline run test</code> — обязательный шаг</p>
    <label className="dev-check"><input type="checkbox" checked={build} disabled={locked || !current} onChange={(event) => { setBuild(event.target.checked); setConfirmed(false); }} />Добавить npm --offline run build</label>
    <label className="dev-check"><input type="checkbox" checked={confirmed} disabled={locked || !current} onChange={(event) => setConfirmed(event.target.checked)} />Проверил коммит; разрешаю сохранить локальный снимок исходников и план без запуска</label>
    <div className="dev-bridge-actions">
      <button type="button" disabled={locked || !current || !confirmed || !/^sha256:[0-9a-f]{64}$/.test(image.trim())} onClick={() => void prepare()}>Подготовить снимок и план</button>
      <button type="button" className="secondary" disabled={locked} onClick={() => {
        setBusy(true); setError('');
        void invoke<Plan[]>('execution_plans', { room, candidate }).then(setPlans, (reason: unknown) => setError(explain(reason))).finally(() => setBusy(false));
      }}>Обновить планы SHA</button>
    </div>
    {error && <p role="alert" className="dev-error">{error}</p>}
    {plans.map((plan) => <article key={plan.id} className="dev-bridge-box">
      <strong>Подготовлен план проверок</strong>
      <small>{new Date(plan.created * 1000).toLocaleString()} · {plan.manifest.files.length} файлов · {plan.manifest.bytes} байт</small>
      <p>SHA: <code>{plan.sha}</code></p><p>Image: <code>{plan.image}</code></p>
      <p>План: <code>{plan.digest}</code></p>
      <ol>{plan.commands.map((argv, index) => <li key={index}><code>{argv.join(' ')}</code></li>)}</ol>
      {(!current || !plan.current) && <p role="status">План устарел: входы кандидата изменились.</p>}
      <CheckRunPanel room={room} candidate={candidate} id={plan.id} sha={plan.sha} digest={plan.digest} current={current && plan.current} disabled={locked} />
      <details><summary>Manifest файлов</summary><ul>{plan.manifest.files.map((file) => <li key={file.path}>{file.path} · {file.size} байт · {file.mode}</li>)}</ul></details>
    </article>)}
    <p className="dev-muted">Результат проверок не разрешает публикацию target.</p>
  </section>;
}
