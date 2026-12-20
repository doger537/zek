import { afterEach, describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import { createElement } from 'react';
import { RoomWorkspace } from './RoomWorkspace';
import { roomError, roomsApi } from './rooms';

afterEach(() => { vi.doUnmock('@tauri-apps/api/core'); vi.resetModules(); });

describe('local rooms contract', () => {
  it('does not substitute a mock database in browser mode', async () => {
    await expect(roomsApi.list()).rejects.toThrow('desktop');
    const html = renderToStaticMarkup(createElement(RoomWorkspace));
    expect(html).toContain('Комнаты доступны в настольном приложении.');
    expect(html).toContain('disabled');
    expect(html).not.toContain('Сохранено.');
  });
  it('passes stable command IDs and typed commands without actor or path parameters', async () => {
    vi.resetModules();
    const invoke = vi.fn().mockResolvedValue({});
    vi.doMock('@tauri-apps/api/core', () => ({ isTauri: () => true, invoke }));
    const { roomsApi: native } = await import('./rooms');
    await native.create('command-id', 'Room', 'Owner');
    expect(invoke).toHaveBeenLastCalledWith('create_local_room', { commandId: 'command-id', input: { name: 'Room', owner_name: 'Owner' } });
    await native.execute('room-id', 'stable-id', { type: 'post_message', text: 'text' });
    expect(invoke).toHaveBeenLastCalledWith('execute_local_room_command', { roomId: 'room-id', commandId: 'stable-id', command: { type: 'post_message', text: 'text' } });
    await native.snapshot('room-id');
    expect(invoke).toHaveBeenLastCalledWith('local_room_snapshot', { roomId: 'room-id' });
  });
  it('maps errors without reflecting arbitrary native content', () => {
    for (const code of ['INVALID_INPUT', 'FORBIDDEN', 'VERSION_CONFLICT', 'IDEMPOTENCY_CONFLICT', 'NOT_FOUND', 'STORAGE']) {
      const message = roomError({ code, message: 'secret-canary' });
      expect(message).not.toContain('secret-canary');
      expect(message.length).toBeGreaterThan(10);
    }
    expect(roomError('secret-canary')).not.toContain('secret-canary');
  });
});
