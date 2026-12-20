import { useEffect, useRef, useState } from 'react';
import { WorkspaceDiscussion } from './WorkspaceDiscussion';
import { ContractDetails } from './AgentPlanning';
import { canPublish } from './agent-planning';
import { allowedMoves, canAccept, editable, isBlock, isTask, priorities, statuses, statusLabel, versionOf, type Status, type Submit, type TaskDetails, type TaskEntry, type Workspace } from './workspace';
import type { Member } from './rooms';

const emptyTask: TaskDetails = { title: '', description: '', criteria: '', priority: 'normal', tags: [], assignee: null, dependencies: [], idea: null };
const priorityNames: Record<TaskDetails['priority'], string> = { low: 'Низкий', normal: 'Обычный', high: 'Высокий', urgent: 'Срочный' };

function initials(name: string) {
  const parts = name.trim().split(/\s+/);
  return (parts.length > 1 ? `${parts[0]?.[0] ?? ''}${parts[1]?.[0] ?? ''}` : (parts[0] ?? '').slice(0, 2)).toUpperCase();
}

function tone(value: string) {
  let sum = 0;
  for (const char of value) sum += char.codePointAt(0) ?? 0;
  return sum % 5;
}

function Avatar({ member }: { member: Member }) {
  return <span className={`kanban-avatar tone-${tone(member.id)}`} aria-label={member.display_name} data-tooltip={member.display_name}>{initials(member.display_name)}</span>;
}

export function Kanban({ workspace, submit, busy }: { workspace: Workspace; submit: Submit; busy: boolean }) {
  const [selectedId, select] = useState('');
  const [creating, setCreating] = useState(false);
  const [dragging, setDragging] = useState<TaskEntry | null>(null);
  const [view, setView] = useState<'board' | 'list'>('board');
  const [mine, setMine] = useState(false);
  const [query, setQuery] = useState('');
  const [priority, setPriority] = useState<TaskDetails['priority'] | ''>('');
  const tasks = workspace.entries.filter(isTask).filter((task) => !task.deleted);
  const search = query.trim().replace(/^#/, '').toLocaleLowerCase();
  const visibleTasks = tasks.filter(({ item }) => {
    const details = item.data.details;
    return (!mine || details.assignee === workspace.actor_id) && (!priority || details.priority === priority)
      && (!search || [details.title, details.description, ...details.tags].some((value) => value.toLocaleLowerCase().includes(search)));
  });
  const selected = tasks.find((task) => task.id === selectedId);
  const members = workspace.members.filter((member) => !member.revoked);
  const membersById = new Map(workspace.members.map((member) => [member.id, member]));
  const commentsByTask = new Map<string, number>();
  for (const comment of workspace.comments) commentsByTask.set(comment.item_id, (commentsByTask.get(comment.item_id) ?? 0) + 1);
  const updatedContracts = new Set(workspace.planning?.plans.flatMap((plan) => plan.tasks.filter((task) => task.seen_version !== plan.version).map((task) => task.id)));
  const columns = useRef<HTMLDivElement>(null);
  const selectedStatus = selected?.item.data.status;
  useEffect(() => {
    const list = columns.current;
    const column = list?.querySelector<HTMLElement>(`[data-status="${selectedStatus}"]`);
    if (!list || !column) return;
    const viewport = list.getBoundingClientRect();
    const bounds = column.getBoundingClientRect();
    if (bounds.left < viewport.left) list.scrollLeft -= viewport.left - bounds.left + 8;
    if (bounds.right > viewport.right) list.scrollLeft += bounds.right - viewport.right + 8;
  }, [selectedStatus, view]);
  const canEdit = editable(workspace.role);
  function move(entry: TaskEntry, status: Status) { return submit({ operation: 'move_task', ...versionOf(entry), status }); }
  function create() { setCreating(true); select(''); }

  return <div className="kanban-workspace">
    <header className="kanban-toolbar">
      <div className="kanban-views" aria-label="Вид задач">
        <button type="button" aria-pressed={view === 'board'} onClick={() => setView('board')}><span aria-hidden="true">▥</span> Доска</button>
        <button type="button" aria-pressed={view === 'list'} onClick={() => setView('list')}><span aria-hidden="true">☰</span> Список</button>
      </div>
      <div className="kanban-controls">
        <div className="kanban-members" aria-label="Участники комнаты">{members.slice(0, 4).map((member) => <Avatar key={member.id} member={member} />)}{members.length > 4 && <span className="kanban-avatar tone-4" aria-label={`Ещё ${members.length - 4}`}>+{members.length - 4}</span>}</div>
        <div className="kanban-ownership" aria-label="Задачи по исполнителю"><button type="button" aria-pressed={!mine} onClick={() => setMine(false)}>Все</button><button type="button" aria-pressed={mine} onClick={() => setMine(true)}>Мои</button></div>
        <details className="kanban-filter">
          <summary>Фильтр{(search || priority) && <i aria-label="Фильтр включён" />}</summary>
          <div className="kanban-filter-fields">
            <label>Поиск задач<input type="search" value={query} onChange={(event) => setQuery(event.target.value)} placeholder="Название или тег" /></label>
            <label>Фильтр по приоритету<select value={priority} onChange={(event) => setPriority(event.target.value as typeof priority)}><option value="">Все приоритеты</option>{priorities.map((value) => <option key={value} value={value}>{priorityNames[value]}</option>)}</select></label>
            {(search || priority) && <button type="button" className="secondary" onClick={() => { setQuery(''); setPriority(''); }}>Сбросить</button>}
          </div>
        </details>
        {canEdit && <button className="kanban-create" type="button" disabled={busy} onClick={create}><span aria-hidden="true">+</span> Новая задача</button>}
      </div>
    </header>
    {visibleTasks.length === 0 && (mine || search || priority) && <p className="kanban-no-results" role="status">Нет задач по этим фильтрам.</p>}
    <div className={`kanban-content${creating || selected ? ' has-inspector' : ''}`}>
      <div className={`kanban-scroll${view === 'list' ? ' is-list' : ''}`} ref={columns} aria-label={view === 'board' ? 'Доска Kanban' : 'Список задач Kanban'}>{statuses.map((status) => {
        const cards = visibleTasks.filter((entry) => entry.item.data.status === status);
        if (view === 'list' && cards.length === 0) return null;
        const dropAllowed = dragging && canEdit && !busy && allowedMoves(dragging.item.data.status).includes(status);
        return <section key={status} data-status={status} className={`kanban-column${dropAllowed ? ' drop-allowed' : ''}`} aria-label={statusLabel(status)} onDragOver={(event) => { if (dropAllowed) event.preventDefault(); }} onDrop={(event) => {
          event.preventDefault(); if (dropAllowed && dragging) void move(dragging, status); setDragging(null);
        }}>
          <header className="kanban-column-head"><h2><i className="kanban-status-dot" aria-hidden="true" />{statusLabel(status)} <small>{cards.length}</small></h2>
            {status === 'backlog' && canEdit && <button type="button" disabled={busy} aria-label="Добавить в Backlog" title="Добавить в Backlog" onClick={create}>+</button>}
          </header>
          {cards.map((entry) => {
            const details = entry.item.data.details;
            const assignee = membersById.get(details.assignee ?? '');
            const commentCount = commentsByTask.get(entry.id) ?? 0;
            return <button key={entry.id} className="kanban-card" aria-label={details.title} aria-pressed={entry.id === selectedId} draggable={canEdit && !busy && view === 'board'} onClick={() => { select(entry.id); setCreating(false); }} onDragEnd={() => setDragging(null)} onDragStart={(event) => {
              event.dataTransfer.setData('text/plain', entry.id); setDragging(entry);
            }}>
              <strong>{details.title}</strong>
              {details.description && <span className="kanban-card-description">{details.description}</span>}
              {updatedContracts.has(entry.id) && <span className="kanban-contract-update">Контракт обновлён</span>}
              <span className="kanban-pills"><span className={`kanban-pill priority-${details.priority}`}>{priorityNames[details.priority]}</span>{details.tags.slice(0, 3).map((tag) => <span key={tag} className={`kanban-pill tone-${tone(tag)}`}>{tag}</span>)}{details.tags.length > 3 && <span className="kanban-pill more-tags">+{details.tags.length - 3}</span>}</span>
              {(commentCount > 0 || assignee || details.dependencies.length > 0) && <span className="kanban-card-meta">
                {details.dependencies.length > 0 && <small title="Зависимости">↪ {details.dependencies.length}</small>}
                {commentCount > 0 && <small title="Комментарии">☏ {commentCount}</small>}
                {assignee && <Avatar member={assignee} />}
              </span>}
            </button>;
          })}
          {status === 'backlog' && canEdit && view === 'board' && <button className="kanban-add-inline" type="button" disabled={busy} onClick={create}><span aria-hidden="true">+</span> Добавить задачу</button>}
        </section>;
      })}</div>
      {(creating || selected) && <aside className="panel planning-inspector kanban-inspector" aria-label="Редактор задачи">
        <TaskInspector key={creating ? 'new-task' : selected?.id} entry={selected} tasks={tasks} workspace={workspace} submit={submit} busy={busy} onCreated={(id) => {
          setMine(false); setQuery(''); setPriority(''); select(id); setCreating(false);
        }} close={() => { setCreating(false); select(''); }} />
      </aside>}
    </div>
  </div>;
}

function TaskInspector({ entry, tasks, workspace, submit, busy, onCreated, close }: { entry?: TaskEntry; tasks: TaskEntry[]; workspace: Workspace; submit: Submit; busy: boolean; onCreated: (id: string) => void; close: () => void }) {
  const [draft, setDraft] = useState<{ value: TaskDetails; version?: string; tagsText?: string } | null>(null);
  const details = draft?.value ?? entry?.item.data.details ?? emptyTask;
  const status = entry?.item.data.status;
  const canEdit = editable(workspace.role);
  const locked = !canEdit || busy || status === 'done';
  const conflicted = Boolean(entry && draft && draft.version !== entry.version);
  const ideas = workspace.entries.filter(isBlock).filter((value) => !value.deleted && value.item.data.kind === 'idea');
  const plan = workspace.planning?.plans.find((plan) => plan.tasks.some((task) => task.id === entry?.id));
  const linkage = plan?.tasks.find((task) => task.id === entry?.id);
  const change = (patch: Partial<TaskDetails>, tagsText = draft?.tagsText) => setDraft({ value: { ...details, ...patch }, version: draft?.version ?? entry?.version, tagsText });
  return <>
    <div className="kanban-inspector-heading"><h2>{entry ? 'Свойства задачи' : 'Новая задача'}</h2><button type="button" onClick={close} aria-label="Закрыть редактор задачи" disabled={busy}>×</button></div>
    <form className="task-fields" onSubmit={async (event) => {
      event.preventDefault();
      const receipt = await submit(entry ? { operation: 'update_task', ...versionOf(entry), details } : { operation: 'create_task', details });
      if (receipt) { setDraft(null); if (!entry) onCreated(receipt.resource_id); }
    }}>
      <label>Название задачи<input value={details.title} onChange={(event) => change({ title: event.target.value })} required maxLength={200} disabled={locked} /></label>
      <label>Описание задачи<textarea value={details.description} onChange={(event) => change({ description: event.target.value })} rows={3} maxLength={4000} disabled={locked} /></label>
      <label>Критерии готовности<textarea value={details.criteria} onChange={(event) => change({ criteria: event.target.value })} rows={2} maxLength={2000} disabled={locked} /></label>
      <label>Приоритет<select value={details.priority} onChange={(event) => change({ priority: event.target.value as TaskDetails['priority'] })} disabled={locked}>{priorities.map((value) => <option value={value} key={value}>{priorityNames[value]}</option>)}</select></label>
      <label>Теги через запятую<input value={draft?.tagsText ?? details.tags.join(', ')} onChange={(event) => change({ tags: [...new Set(event.target.value.split(',').map((tag) => tag.trim().replace(/^#/, '').toLowerCase()).filter(Boolean))] }, event.target.value)} disabled={locked} /></label>
      <label>Исполнитель<select value={details.assignee ?? ''} disabled={locked} onChange={(event) => change({ assignee: event.target.value || null })}><option value="">Не назначен</option>{workspace.members.filter((member) => (!member.revoked && member.role !== 'observer') || member.id === details.assignee).map((member) => <option key={member.id} value={member.id}>{member.display_name}{member.revoked || member.role === 'observer' ? ' (недоступен)' : ''}</option>)}</select></label>
      <label>Связанная идея<select value={details.idea ?? ''} disabled={locked} onChange={(event) => change({ idea: event.target.value || null })}><option value="">Без связи</option>{ideas.map((idea) => <option key={idea.id} value={idea.id}>{idea.item.data.title}</option>)}</select></label>
      <label>Зависимости<select multiple value={details.dependencies} disabled={locked} onChange={(event) => change({ dependencies: Array.from(event.target.selectedOptions, (option) => option.value) })}>{tasks.filter((task) => task.id !== entry?.id).map((task) => <option value={task.id} key={task.id}>{task.item.data.details.title} · {statusLabel(task.item.data.status)}</option>)}</select></label>
      {conflicted && <p className="hint">Версия изменилась. Загрузите актуальные данные перед записью.</p>}
      {draft && entry && <button className="secondary" type="reset" onClick={() => setDraft(null)} disabled={busy}>Отбросить черновик</button>}
      <button type="submit" disabled={locked || conflicted || !details.title.trim() || (!!entry && !draft)}>{entry ? 'Сохранить задачу' : 'Создать задачу'}</button>
    </form>
    {entry && status && <>
      <p className="hint">Статус: {statusLabel(status)}</p>
      {plan && linkage && <section className="agent-panel panel" aria-label="Контракт задачи">
        <p>Контракт v{plan.version}{linkage.seen_version !== plan.version && <span className="kanban-contract-update"> · Обновлён</span>}</p>
        <ContractDetails contract={plan.contract} />
        {linkage.tools.length > 0 && <p className="hint">Инструменты: {linkage.tools.join(', ')}</p>}
        {linkage.resources.length > 0 && <p className="hint">Ресурсы: {linkage.resources.join(', ')}</p>}
        {linkage.seen_version !== plan.version && (canPublish(workspace.role) || entry.item.data.details.assignee === workspace.actor_id && canEdit) && <button type="button" className="secondary" disabled={busy} onClick={() => void submit({ operation: 'planning', command: { action: 'acknowledge', plan_id: plan.id, task_id: entry.id, expected_version: plan.version } })}>Подтвердить ознакомление</button>}
      </section>}
      {canEdit && <label>Переместить в<select value="" disabled={busy || Boolean(draft)} onChange={(event) => { if (event.target.value) void submit({ operation: 'move_task', ...versionOf(entry), status: event.target.value as Status }); }}><option value="">Выберите статус</option>{allowedMoves(status).map((target) => <option key={target} value={target}>{statusLabel(target)}</option>)}</select></label>}
      {canAccept(workspace.role) && status === 'review' && <button className="secondary" disabled={busy || Boolean(draft) || !entry.item.data.details.criteria.trim()} onClick={() => void submit({ operation: 'accept_task', ...versionOf(entry) })}>Принять вручную</button>}
      <WorkspaceDiscussion key={entry.id} workspace={workspace} entry={entry} submit={submit} busy={busy} />
    </>}
  </>;
}
