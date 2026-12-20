import { invoke } from '@tauri-apps/api/core';
import type { Member, Receipt, Role } from './rooms';
import type { Planning, PlanningCommand } from './agent-planning';

export const blockKinds = ['idea', 'note', 'text', 'link', 'arrow', 'image', 'group', 'section', 'stroke', 'file'] as const;
export const colors = ['slate', 'blue', 'green', 'amber', 'violet', 'rose', 'peach', 'mint'] as const;
export const statuses = ['backlog', 'planning', 'ready', 'in_progress', 'review', 'testing', 'integration', 'done', 'blocked'] as const;
export const statusLabels = ['Backlog', 'Planning', 'Ready', 'In Progress', 'Review', 'Testing', 'Integration', 'Done', 'Blocked'];
export const priorities = ['low', 'normal', 'high', 'urgent'] as const;
export type Status = typeof statuses[number];
export type Point = { x: number; y: number };
export type Connector = { start: Point; end: Point; bend: Point; style: 'straight' | 'curve' | 'elbow' };
export type Block = {
  kind: typeof blockKinds[number]; title: string; text: string;
  x: number; y: number; width: number; height: number;
  color: typeof colors[number]; from: string | null; to: string | null; parent?: string | null; image?: string;
  connector?: Connector; ink?: Point[]; attachment?: { name: string; size: number };
};
export type TaskDetails = { title: string; description: string; criteria: string; priority: typeof priorities[number]; tags: string[]; assignee: string | null; dependencies: string[]; idea: string | null };
export type Item = { kind: 'block'; data: Block } | { kind: 'task'; data: { details: TaskDetails; status: Status } };
type EntryBase = { id: string; version: string; deleted: boolean; last_actor: string; last_action: string };
export type Entry = EntryBase & { item: Item };
export type BlockEntry = EntryBase & { item: Extract<Item, { kind: 'block' }> };
export type TaskEntry = EntryBase & { item: Extract<Item, { kind: 'task' }> };
export const isBlock = (entry: Entry): entry is BlockEntry => entry.item.kind === 'block';
export const isTask = (entry: Entry): entry is TaskEntry => entry.item.kind === 'task';
type Versioned = { id: string; expected_version: string };
export type Change =
  | { operation: 'planning'; command: PlanningCommand }
  | { operation: 'apply_template'; template: 'idea_review' | 'sprint_planning'; position?: Point }
  | { operation: 'create_block'; block: Block }
  | { operation: 'import_file'; name: string; data: string; x: number; y: number }
  | ({ operation: 'update_block'; block: Block } & Versioned)
  | ({ operation: 'delete_block' | 'undo_block' | 'redo_block' } & Versioned)
  | { operation: 'create_task'; details: TaskDetails }
  | ({ operation: 'update_task'; details: TaskDetails } & Versioned)
  | ({ operation: 'move_task'; status: Status } & Versioned)
  | ({ operation: 'accept_task' } & Versioned)
  | { operation: 'comment'; item_id: string; text: string };
export type Workspace = {
  planning?: Planning;
  actor_id: string; role: Role; sequence: string; members: Member[]; entries: Entry[];
  comments: { id: string; item_id: string; author_id: string; text: string; created_at: string }[];
  history: { sequence: string; item_id: string; actor_id: string; action: string; occurred_at: string }[];
};
export type Source = { id: string; title: string; remote: boolean; available: boolean; sequence?: string };
export type Submit = (change: Change) => Promise<Receipt | null>;
export function loadWorkspace(source: Source) {
  return source.remote ? invoke<Workspace>('remote_workspace', { connectionId: source.id }) : invoke<Workspace>('local_workspace', { roomId: source.id });
}
export function commitWorkspace(source: Source, commandId: string, change: Change) {
  if (source.remote && change.operation === 'import_file') {
    const { name, data, x, y } = change;
    return invoke<Receipt>('remote_import_file', { connectionId: source.id, upload: { command_id: commandId, name, data, x, y } });
  }
  const command = { type: 'workspace', change };
  return source.remote
    ? invoke<Receipt>('remote_command', { connectionId: source.id, input: { command_id: commandId, command } })
    : invoke<Receipt>('execute_local_room_command', { roomId: source.id, commandId, command });
}
export function loadAttachment(source: Source, itemId: string) {
  return invoke<{ name: string; data: string }>(source.remote ? 'remote_attachment' : 'local_attachment', source.remote ? { connectionId: source.id, itemId } : { roomId: source.id, itemId });
}
export const editable = (role: Role) => role === 'host' || role === 'team_lead' || role === 'developer';
export const canAccept = (role: Role) => role === 'host' || role === 'team_lead' || role === 'reviewer';
const moves: Record<Status, Status[]> = {
  backlog: ['planning', 'blocked'], planning: ['backlog', 'ready', 'blocked'], ready: ['planning', 'in_progress', 'blocked'],
  in_progress: ['review', 'blocked'], review: ['in_progress', 'testing', 'blocked'], testing: ['in_progress', 'integration', 'review', 'blocked'],
  integration: ['in_progress', 'review', 'blocked'], done: ['planning'], blocked: ['backlog', 'planning', 'ready', 'in_progress'],
};
export const allowedMoves = (status: Status) => moves[status];
export const statusLabel = (status: Status) => statusLabels[statuses.indexOf(status)];
export const versionOf = (entry: Entry) => ({ id: entry.id, expected_version: entry.version });
export function workspaceError(reason: unknown) {
  const code = typeof reason === 'object' && reason !== null && 'code' in reason ? reason.code : reason;
  switch (code) {
    case 'VERSION_CONFLICT': return 'Версия изменилась: перечитайте актуальную запись перед повтором.';
    case 'IDEMPOTENCY_CONFLICT': return 'Этот ID команды уже использован с другими данными.';
    case 'ACCESS_DENIED': case 'FORBIDDEN': return 'Для этой операции нет доступа.';
    case 'INVALID_INPUT': return 'Изменение отклонено: проверьте поля, связи и ограничения задачи или блока.';
    case 'NOT_FOUND': return 'Связанная запись отсутствует или уже удалена.';
    default: return 'Операция не подтверждена. При повторе того же изменения используется прежний ID команды.';
  }
}
