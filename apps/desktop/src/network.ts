import { invoke } from '@tauri-apps/api/core';
import { isDesktop } from './runtime';
import type { Receipt, Role, RoomCommand, Snapshot } from './rooms';

export interface HostView { running: boolean; address: string; endpoint: string; certificate: string; }
export interface ConnectionView { id: string; endpoint: string; room_id: string; member_id: string; expires_at: number; status: string; error: string | null; snapshot: Snapshot | null; presence: { member_id: string; connections: number }[]; }
export interface NetworkView { host: HostView | null; connections: ConnectionView[]; }
export interface Invitation { token: string; room_id: string; expires_at: number; role: Role; }
async function native<T>(name: string, args?: Record<string, unknown>): Promise<T> {
  if (!isDesktop()) throw new Error('DESKTOP_REQUIRED');
  return invoke<T>(name, args);
}
export const networkApi = {
  state: () => native<NetworkView>('network_state'),
  start: (bindIp: string, port: number, advertisedHost: string, allowLan: boolean, rotateCertificate: boolean) => native<HostView>('start_host', { input: { bind_ip: bindIp, port, advertised_host: advertisedHost, allow_lan: allowLan, rotate_certificate: rotateCertificate } }),
  stop: () => native<void>('stop_host'),
  invitation: (roomId: string, role: Exclude<Role, 'host'>) => native<Invitation>('create_invitation', { roomId, role }),
  revokeInvitations: (roomId: string) => native<void>('revoke_invitations', { roomId }),
  join: (endpoint: string, certificate: string, invitation: string, displayName: string, trustConfirmed: boolean) => native<string>('join_remote', { input: { endpoint, certificate, invitation, display_name: displayName, trust_confirmed: trustConfirmed } }),
  execute: (connectionId: string, commandId: string, command: RoomCommand) => native<Receipt>('remote_command', { connectionId, input: { command_id: commandId, command } }),
  leave: (connectionId: string) => native<void>('leave_remote', { connectionId }),
  refresh: (connectionId: string) => native<void>('refresh_remote_session', { connectionId }),
  forget: (connectionId: string, acknowledgeNotRevoked: boolean) => native<void>('forget_remote', { connectionId, acknowledgeNotRevoked }),
};
export function networkError(reason: unknown): string {
  switch (reason) {
    case 'OS_SECRET_STORE_UNAVAILABLE': return 'Системное хранилище секретов недоступно. Ключи в открытый файл не сохраняются.';
    case 'ACCESS_DENIED': return 'Доступ запрещён: приглашение или сессия истекли, отозваны либо уже использованы.';
    case 'TLS_OR_NETWORK_ERROR': return 'Не удалось установить защищённое соединение. Проверьте адрес, имя в сертификате, доверенный PEM и доступность хоста.';
    case 'TLS_NAMES_CHANGED': return 'Хост уже привязан к другому имени/IP. Используйте прежний адрес или явно подтвердите выпуск нового сертификата; клиенты должны будут доверить его заново.';
    case 'VERSION_CONFLICT': return 'Версия изменилась. Дождитесь обновления данных.';
    case 'IDEMPOTENCY_CONFLICT': return 'ID команды уже использован с другим содержимым.';
    case 'RATE_LIMITED': return 'Достигнут лимит запросов. Повторите позднее.';
    case 'INVALID_INPUT': return 'Некорректные поля запроса.';
    case 'BIND_FAILED': return 'Не удалось открыть выбранный адрес/порт. Возможно, он занят.';
    case 'CERTIFICATE_TRUST_REQUIRED': return 'Подтвердите проверку сертификата по независимому доверенному каналу.';
    default: return 'Операция не подтверждена. Проверьте настройки и соединение; секреты в диагностике не отображаются.';
  }
}
