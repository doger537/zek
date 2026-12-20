import { invoke } from '@tauri-apps/api/core';
import { isDesktop } from './runtime';

export type Role = 'host' | 'team_lead' | 'developer' | 'reviewer' | 'observer';
export interface LocalRoom { id: string; name: string; owner_member_id: string; version: string; }
export interface Member { id: string; display_name: string; role: Role; revoked: boolean; version: string; }
export interface ChatMessage { id: string; author_member_id: string; text: string; version: string; created_at: string; edited_at: string | null; sequence: string; }
export interface Snapshot { room: LocalRoom; members: Member[]; messages: ChatMessage[]; has_older_messages: boolean; sequence: string; }
export interface Receipt { resource_id: string; version: string; sequence: string; }
export type RoomCommand =
  | { type: 'post_message'; text: string }
  | { type: 'rename_room'; name: string; expected_version: string }
  | { type: 'add_member'; display_name: string; role: Exclude<Role, 'host'>; expected_version: string }
  | { type: 'revoke_member'; member_id: string; expected_version: string }
  | { type: 'change_member_role'; member_id: string; role: Exclude<Role, 'host'>; expected_version: string }
  | { type: 'edit_message'; message_id: string; text: string; expected_version: string };

async function native<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  if (!isDesktop()) throw new Error('Комнаты доступны только в desktop-приложении.');
  return invoke<T>(command, args);
}
export const roomsApi = {
  list: () => native<LocalRoom[]>('list_local_rooms'),
  create: (commandId: string, name: string, ownerName: string) => native<LocalRoom>('create_local_room', { commandId, input: { name, owner_name: ownerName } }),
  snapshot: (roomId: string) => native<Snapshot>('local_room_snapshot', { roomId }),
  execute: (roomId: string, commandId: string, command: RoomCommand) => native<Receipt>('execute_local_room_command', { roomId, commandId, command }),
};

export function roomError(error: unknown): string {
  if (typeof error === 'object' && error !== null && 'code' in error) {
    switch (error.code) {
      case 'INVALID_INPUT': return 'Проверьте поля: имя до 200 байт, текст до 16 КиБ. Пустые поля запрещены.';
      case 'FORBIDDEN': return 'Недостаточно прав. Владелец комнаты не может быть отозван.';
      case 'VERSION_CONFLICT': return 'Комната изменилась. Обновите данные перед новой командой.';
      case 'IDEMPOTENCY_CONFLICT': return 'ID команды уже использован с другим содержимым.';
      case 'NOT_FOUND': return 'Запись не найдена в этой комнате.';
    }
  }
  return 'Не удалось подтвердить операцию. Данные не считаются сохранёнными. Повторите ту же команду без изменения полей; при повторной ошибке проверьте хранилище.';
}

export const roleLabels: Record<Role, string> = { host: 'Host', team_lead: 'Team Lead', developer: 'Developer', reviewer: 'Reviewer', observer: 'Observer' };
