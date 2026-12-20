import { useState } from 'react';
import type { Entry, Submit, Workspace } from './workspace';

const labels: Record<string, string> = {
  'workspace.template_applied': 'Шаблон добавлен',
  'workspace.file_imported': 'Файл импортирован',
  'workspace.block_created': 'Блок создан', 'workspace.block_updated': 'Блок обновлён', 'workspace.block_deleted': 'Блок удалён',
  'workspace.block_undone': 'Отмена изменения', 'workspace.block_redone': 'Повтор изменения',
  'workspace.task_created': 'Задача создана', 'workspace.task_updated': 'Задача обновлена',
  'workspace.task_moved': 'Статус изменён', 'workspace.task_accepted': 'Задача принята вручную', 'workspace.comment_added': 'Комментарий добавлен',
};

export function WorkspaceDiscussion({ workspace, entry, submit, busy }: { workspace: Workspace; entry: Entry; submit: Submit; busy: boolean }) {
  const [text, setText] = useState('');
  const member = (id: string) => workspace.members.find((person) => person.id === id)?.display_name ?? 'Участник';
  const comments = workspace.comments.filter((comment) => comment.item_id === entry.id);
  const history = workspace.history.filter((action) => action.item_id === entry.id);
  return <div className="planning-discussion">
    <h3>Комментарии</h3>
    {comments.length === 0 && <p className="hint">Комментариев пока нет.</p>}
    {comments.map((comment) => <article className="planning-comment" key={comment.id}><strong>{member(comment.author_id)}</strong><p>{comment.text}</p></article>)}
    {!entry.deleted && workspace.role !== 'observer' && <form onSubmit={async (event) => {
      event.preventDefault();
      if (await submit({ operation: 'comment', item_id: entry.id, text })) setText('');
    }}><label>Текст комментария<textarea value={text} onChange={(event) => setText(event.target.value)} maxLength={2000} disabled={busy} rows={2} /></label><button type="submit" disabled={busy || !text.trim()}>Добавить комментарий</button></form>}
    <details><summary>История изменений</summary>
      {history.length === 0 && <p className="hint">Нет недавних записей.</p>}
      <ul>{history.map((action) => <li key={action.sequence}>{labels[action.action] ?? action.action} · {member(action.actor_id)} · {new Date(action.occurred_at).toLocaleString('ru-RU')}</li>)}</ul>
    </details>
  </div>;
}
