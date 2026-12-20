import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { describeError } from './AiGateway';
import { providerLabels } from './AiOverview';
import type { Profile } from './ai-types';
import { canPublish, downloadContract, generatePlanning, suggestAssignment, type Architecture, type Capacity, type ContextSource, type Contract, type Match, type Plan, type ProposedTask, type Stage } from './agent-planning';
import { editable, isBlock, isTask, priorities, statusLabel, workspaceError, type Source, type Submit, type Workspace } from './workspace';
import './agent-planning.css';

type Props = { workspace: Workspace; source: Source; submit: Submit; busy: boolean };
type Draft = { sources: ContextSource[]; architecture: Architecture; tasks?: ProposedTask[]; contract?: Contract };

const stageNames = { architect: 'Project Architect', tasks: 'Task Planner', contract: 'Contract Manager' };
const planningErrors: Record<string, string> = {
  CONTEXT_INVALID: 'Выберите одну идею и до пяти текстовых блоков Holst.',
  CONTEXT_CHANGED: 'Выбранные блоки изменились. Начните новый черновик.',
  CONTEXT_TOO_LARGE: 'Контекст слишком большой. Выберите меньше блоков или сократите их текст.',
  DRAFT_INVALID: 'Предыдущий этап вернул неподходящий черновик.',
  OUTPUT_INVALID: 'Модель вернула результат, который не прошёл проверку формата.',
  OUTPUT_TRUNCATED: 'Ответ модели обрезан. Попробуйте сократить контекст или сменить модель.',
  FORBIDDEN: 'Запуск агента доступен владельцу и руководителю команды.',
  ACCESS_DENIED: 'Доступ к комнате недоступен.',
  STORAGE: 'Не удалось прочитать данные комнаты.',
};

export function AgentPlanning(props: Props) {
  const { workspace, source, submit, busy } = props;
  return <div className="agent-planning-grid">
    <div className="agent-planning-column">
      {canPublish(workspace.role) && <PlanDraft {...props} />}
      <section className="panel agent-panel" aria-labelledby="published-plans-heading">
        <h2 id="published-plans-heading">Опубликованные планы</h2>
        {workspace.planning?.plans.length ? workspace.planning.plans.map((plan) => <PublishedPlan key={plan.id} plan={plan} workspace={workspace} submit={submit} busy={busy} />) : <p className="hint">Планов пока нет.</p>}
      </section>
    </div>
    <div className="agent-planning-column">
      {editable(workspace.role) && <CapacityEditor key={workspace.actor_id} {...props} />}
      {canPublish(workspace.role) && <Scheduler key={source.id} {...props} />}
    </div>
  </div>;
}

function PlanDraft({ workspace, source, submit, busy }: Props) {
  const [profile, setProfile] = useState<Profile | null>();
  const [idea, setIdea] = useState('');
  const [extras, setExtras] = useState<string[]>([]);
  const [draft, setDraft] = useState<Draft>();
  const [active, setActive] = useState<Stage['step']>();
  const [approvedSources, approveSources] = useState<ContextSource[]>();
  const [error, setError] = useState('');
  const [failed, setFailed] = useState<Stage['step']>();
  const blocks = workspace.entries.filter(isBlock).filter(({ deleted, item }) => !deleted && ['idea', 'note', 'text'].includes(item.data.kind));
  const selected = idea ? [idea, ...extras].flatMap((id) => blocks.filter((block) => block.id === id)) : [];
  const isCurrent = ({ id, version }: ContextSource) => blocks.some((block) => block.id === id && block.version === version);
  const stale = draft?.sources.some((entry) => !isCurrent(entry));
  const confirmed = Boolean(approvedSources?.every(isCurrent));
  const hasSelection = selected.length === 1 + extras.length;
  const step: Stage = draft?.tasks ? { step: 'contract', architecture: draft.architecture, tasks: draft.tasks }
    : draft ? { step: 'tasks', architecture: draft.architecture } : { step: 'architect' };

  useEffect(() => {
    let cancelled = false;
    void invoke<Profile | null>('ai_profile').then((data) => {
      if (!cancelled) setProfile(data);
    }).catch((reason: unknown) => {
      if (!cancelled) { setProfile(null); setError(describeError(reason)); }
    });
    return () => { cancelled = true; };
  }, []);

  async function generate() {
    if (!profile || !confirmed || !approvedSources || active || stale || draft?.contract) return;
    const sources = approvedSources;
    setActive(step.step);
    approveSources(undefined);
    setError('');
    setFailed(undefined);
    try {
      const result = await generatePlanning(source, profile, sources, step);
      if (result.step === 'architect') setDraft({ sources, architecture: result.architecture });
      else if (draft && result.step === 'tasks') setDraft({ ...draft, tasks: result.tasks });
      else if (draft && result.step === 'contract') setDraft({ ...draft, contract: result.contract });
    } catch (reason) {
      setFailed(step.step);
      const known = typeof reason === 'string' && Object.hasOwn(planningErrors, reason) ? planningErrors[reason] : undefined;
      setError(known ?? describeError(reason));
    } finally { setActive(undefined); }
  }

  function stageStatus(stage: Stage['step'], complete: boolean) {
    if (complete) return 'Готово';
    if (active === stage) return 'В работе';
    return failed === stage ? 'Ошибка' : 'Ожидает';
  }

  async function publish() {
    if (!draft?.tasks || !draft.contract || stale || active) return;
    const { sources, architecture, tasks, contract } = draft;
    if (await submit({ operation: 'planning', command: { action: 'publish', proposal: { sources, architecture, tasks, contract } } })) setDraft(undefined);
  }

  return <section className="panel agent-panel" aria-labelledby="plan-draft-heading">
    <h2 id="plan-draft-heading">Подготовить план из Holst</h2>
    <label>Идея Holst<select value={idea} disabled={Boolean(draft || active)} onChange={(event) => {
      setIdea(event.target.value);
      setExtras([]);
      approveSources(undefined);
    }}>
      <option value="">Выберите идею</option>
      {blocks.filter((entry) => entry.item.data.kind === 'idea').map((entry) => <option key={entry.id} value={entry.id}>{entry.item.data.title}</option>)}
    </select></label>
    {idea && <details><summary>Дополнительный контекст · {extras.length}/5</summary>
      <div className="agent-context">
        {blocks.filter((block) => block.id !== idea).map(({ id, item }) => <label key={id} className="agent-check">
          <input type="checkbox" checked={extras.includes(id)} disabled={Boolean(draft || active || (extras.length >= 5 && !extras.includes(id)))} onChange={(event) => {
            setExtras(event.target.checked ? [...extras, id] : extras.filter((entry) => entry !== id));
            approveSources(undefined);
          }} /> {item.data.title}
        </label>)}
      </div>
    </details>}
    {selected.length > 0 && <details><summary>Что будет отправлено</summary><div className="agent-detail">
      {selected.map(({ id, item }) => <div key={id}><strong>{item.data.title}</strong><p className="agent-source-text">{item.data.text}</p></div>)}
      {draft && <p className="hint">Также отправляется архитектура{draft.tasks ? ' и список задач' : ''} из этого черновика.</p>}
    </div></details>}
    <ol className="agent-stages" aria-label="Этапы планирования">
      <li>Project Architect <span>{stageStatus('architect', Boolean(draft))}</span></li>
      <li>Task Planner <span>{stageStatus('tasks', Boolean(draft?.tasks))}</span></li>
      <li>Contract Manager <span>{stageStatus('contract', Boolean(draft?.contract))}</span></li>
    </ol>
    {draft && <ArchitectureDetails architecture={draft.architecture} />}
    {draft?.tasks && <details open><summary>Задачи · {draft.tasks.length}</summary>
      <ol className="agent-task-preview">{draft.tasks.map((task, index) => <li key={index}>
        <strong>{task.title}</strong><p>{task.description}</p><p>Критерии: {task.criteria}</p><p>Результат: {task.deliverable}</p>
        <p className="hint">{task.priority} · {task.tags.join(', ')}</p>
        {task.tools.length > 0 && <p>Инструменты: {task.tools.join(', ')}</p>}
        {task.resources.length > 0 && <p>Ресурсы: {task.resources.join(', ')}</p>}
        {task.depends_on.length > 0 && <p>Зависимости: {task.depends_on.map((i) => i + 1).join(', ')}</p>}
      </li>)}</ol>
    </details>}
    {draft?.contract && <ContractDetails contract={draft.contract} />}
    {stale && <p className="error" role="alert">Контекст изменился. Начните новый черновик.</p>}
    {idea && !hasSelection && !draft && <p className="error" role="alert">Часть выбранного контекста удалена. Выберите идею заново.</p>}
    {error && <p className="error" role="alert">{error}</p>}
    {active && <p role="status">{stageNames[active]}: запрос к модели…</p>}
    {!draft?.contract && (profile ? <>
      <label className="agent-check"><input type="checkbox" checked={confirmed} disabled={!hasSelection || Boolean(active || stale)} onChange={(event) => approveSources(event.target.checked ? selected.map(({ id, version }) => ({ id, version })) : undefined)} />
        Отправить выбранные блоки{draft ? ' и результаты предыдущих этапов' : ''} в {providerLabels[profile.provider]} · {profile.model} ({profile.base_url}). Лимит ответа — 3200 токенов.
      </label>
      <button type="button" disabled={!confirmed || !hasSelection || Boolean(active || stale || busy)} onClick={() => void generate()}>Запустить {stageNames[step.step]}</button>
    </> : <p className="hint">{profile === null ? 'Настройте локальный профиль в AI Gateway.' : 'Загрузка профиля AI Gateway…'}</p>)}
    <div className="agent-actions">
      {draft?.contract && <button type="button" disabled={busy || stale} onClick={() => void publish()}>Опубликовать план и создать задачи</button>}
      {draft && <button type="button" className="secondary" disabled={busy || Boolean(active)} onClick={() => { setDraft(undefined); setError(''); setFailed(undefined); approveSources(undefined); }}>Начать заново</button>}
    </div>
  </section>;
}

function ArchitectureDetails({ architecture }: { architecture: Architecture }) {
  return <details open><summary>Архитектура</summary>
    <div className="agent-detail"><p>{architecture.summary}</p><p className="hint">{architecture.stack.join(' · ')}</p>
      <ul>{architecture.modules.map(({ name, purpose }, index) => <li key={index}><strong>{name}:</strong> {purpose}</li>)}</ul>
      <ol>{architecture.steps.map((step, index) => <li key={index}>{step}</li>)}</ol>
    </div>
  </details>;
}

export function ContractDetails({ contract }: { contract: Contract }) {
  return <details><summary>Контракт: {contract.name}</summary>
    <div className="agent-detail">
      <pre className="agent-contract-json">{JSON.stringify(contract, null, 2)}</pre>
      <button className="secondary" type="button" onClick={() => downloadContract(contract)}>Скачать contract.json</button>
    </div>
  </details>;
}

function PublishedPlan({ plan, workspace, submit, busy }: { plan: Plan; workspace: Workspace; submit: Submit; busy: boolean }) {
  const [revision, setRevision] = useState<{ text: string; version: string }>();
  const [error, setError] = useState('');
  const tasks = workspace.entries.filter(isTask);
  async function save() {
    if (!revision || revision.version !== plan.version) return;
    let contract: Contract;
    try { contract = JSON.parse(revision.text) as Contract; }
    catch { setError('Проверьте синтаксис JSON.'); return; }
    setError('');
    if (await submit({ operation: 'planning', command: { action: 'revise_contract', plan_id: plan.id, expected_version: revision.version, contract } })) setRevision(undefined);
  }
  return <details><summary>{plan.contract.name} · v{plan.version}</summary>
    <div className="agent-detail">
      <ArchitectureDetails architecture={plan.architecture} />
      <ContractDetails contract={plan.contract} />
      <ul>{plan.tasks.map(({ id, seen_version }) => <li key={id}>{tasks.find((task) => task.id === id)?.item.data.details.title ?? 'Задача недоступна'}{seen_version !== plan.version && ' · контракт обновлён'}</li>)}</ul>
      {canPublish(workspace.role) && (revision ? <form className="agent-detail" onSubmit={(event) => { event.preventDefault(); void save(); }}>
        <label>Новая версия контракта<textarea rows={10} value={revision.text} required disabled={busy} onChange={(event) => setRevision({ ...revision, text: event.target.value })} /></label>
        {revision.version !== plan.version && <p className="error" role="alert">Контракт изменился. Откройте новую версию.</p>}
        {error && <p className="error" role="alert">{error}</p>}
        <div className="agent-actions"><button type="submit" disabled={busy || revision.version !== plan.version}>Сохранить новую версию</button>
          <button className="secondary" type="button" disabled={busy} onClick={() => { setRevision(undefined); setError(''); }}>Отмена</button></div>
      </form> : <button className="secondary" type="button" disabled={busy} onClick={() => setRevision({ text: JSON.stringify(plan.contract, null, 2), version: plan.version })}>Изменить контракт</button>)}
    </div>
  </details>;
}

const defaultCapacity: Capacity = { available: false, max_active: 2, tags: [], tools: [], resources: [] };
const labels = { tags: 'Специализации', tools: 'Инструменты', resources: 'Ресурсы' } as const;

function CapacityEditor({ workspace, submit, busy }: Props) {
  const profile = workspace.planning?.capacities.find(({ member_id }) => member_id === workspace.actor_id);
  const saved = profile?.capacity ?? defaultCapacity;
  const currentVersion = profile?.version ?? null;
  const [draft, setDraft] = useState<{ version: string | null; available: boolean; limit: string; tags: string; tools: string; resources: string }>();
  const value = draft ?? { version: currentVersion, available: saved.available, limit: String(saved.max_active), tags: saved.tags.join(', '), tools: saved.tools.join(', '), resources: saved.resources.join(', ') };
  const stale = value.version !== currentVersion;
  const normalized = (text: string) => [...new Set(text.split(',').map((label) => label.trim().replace(/^#/, '').toLowerCase()).filter(Boolean))];
  return <form className="panel agent-panel" onSubmit={async (event) => {
    event.preventDefault();
    if (!draft || stale) return;
    const capacity = { available: value.available, max_active: Number(value.limit), tags: normalized(value.tags), tools: normalized(value.tools), resources: normalized(value.resources) };
    if (await submit({ operation: 'planning', command: { action: 'set_capacity', capacity, expected_version: draft.version } })) setDraft(undefined);
  }}>
    <h2>Мой профиль для назначений</h2>
    <label className="agent-check"><input type="checkbox" checked={value.available} disabled={busy} onChange={(event) => setDraft({ ...value, available: event.target.checked })} /> Доступен для задач</label>
    <label>Лимит незавершённых задач<input type="number" min="1" max="12" required value={value.limit} disabled={busy} onChange={(event) => setDraft({ ...value, limit: event.target.value })} /></label>
    {(Object.keys(labels) as (keyof typeof labels)[]).map((key) => <label key={key}>{labels[key]}<input value={value[key]} disabled={busy} placeholder="Через запятую, например frontend" onChange={(event) => setDraft({ ...value, [key]: event.target.value })} /></label>)}
    {stale && <p className="error" role="alert">Профиль обновлён в другом окне.</p>}
    <div className="agent-actions"><button type="submit" className="secondary" disabled={busy || !draft || stale}>Сохранить профиль</button>
      {draft && <button type="button" className="secondary" disabled={busy} onClick={() => setDraft(undefined)}>Сбросить правки</button>}</div>
  </form>;
}

function Scheduler({ workspace, source, submit, busy }: Props) {
  const tasks = workspace.entries.filter(isTask).filter(({ deleted, item }) => !deleted && ['backlog', 'planning', 'ready'].includes(item.data.status));
  tasks.sort((a, b) => priorities.indexOf(b.item.data.details.priority) - priorities.indexOf(a.item.data.details.priority) || a.id.localeCompare(b.id));
  const [id, select] = useState('');
  const [result, setResult] = useState<{ task: string; sequence: string; matches: Match[] }>();
  const [pending, setPending] = useState(false);
  const [error, setError] = useState('');
  const task = tasks.find((entry) => entry.id === id);
  const matches = result && result.task === task?.id ? result.matches : undefined;
  const stale = result?.sequence !== workspace.sequence;
  async function suggest() {
    if (!task || pending) return;
    setPending(true);
    setError('');
    setResult(undefined);
    try { setResult({ task: task.id, ...await suggestAssignment(source, task.id) }); }
    catch (reason) { setError(workspaceError(reason)); }
    finally { setPending(false); }
  }
  return <section className="panel agent-panel">
    <h2>Диспетчер задач</h2>
    <label>Задача для назначения<select value={task?.id ?? ''} onChange={(event) => { select(event.target.value); setResult(undefined); setError(''); }} disabled={busy || pending}>
      <option value="">Выберите задачу</option>
      {tasks.map((entry) => <option key={entry.id} value={entry.id}>{entry.item.data.details.title} · {statusLabel(entry.item.data.status)}</option>)}
    </select></label>
    {task && <p className="hint">Теги задачи: {task.item.data.details.tags.join(', ') || 'нет'}</p>}
    <button type="button" className="secondary" disabled={!task || busy || pending} onClick={() => void suggest()}>Подобрать исполнителей</button>
    {pending && <p className="hint" role="status">Подбираем по профилям комнаты…</p>}
    {error && <p className="error" role="alert">{error}</p>}
    {matches && stale && <p className="hint" role="status">Данные комнаты изменились. Обновите подбор.</p>}
    {matches && matches.length === 0 && !stale && <p className="hint">Нет доступных исполнителей или не завершены зависимости задачи.</p>}
    {task && matches?.map(({ member_id, tags, active, limit }) => <div className="agent-match" key={member_id}>
      <div><strong>{workspace.members.find((member) => member.id === member_id)?.display_name ?? 'Участник'}</strong><p className="hint">Теги: {tags} · Загрузка: {active}/{limit}</p></div>
      <button type="button" disabled={busy || stale} onClick={async () => {
        if (await submit({ operation: 'planning', command: { action: 'assign', task_id: task.id, member_id, expected_version: task.version } })) setResult(undefined);
      }}>Назначить</button>
    </div>)}
  </section>;
}
