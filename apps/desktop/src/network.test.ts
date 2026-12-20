import { afterEach, describe, expect, it, vi } from 'vitest';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { NetworkWorkspace } from './NetworkWorkspace';
import { networkApi, networkError } from './network';

afterEach(() => { vi.doUnmock('@tauri-apps/api/core'); vi.resetModules(); });
describe('native network UI boundary', () => {
  it('does not simulate host or credentials in browser mode', async () => {
    await expect(networkApi.state()).rejects.toThrow('DESKTOP_REQUIRED');
    const html = renderToStaticMarkup(createElement(NetworkWorkspace));
    expect(html).toContain('Подключение доступно в настольном приложении.');
    expect(html).toContain('Сохранённых сетевых подключений нет');
    expect(html).toContain('Остановлен');
  });
  it('passes explicit trust and never returns session tokens to renderer', async () => {
    vi.resetModules();
    const invoke = vi.fn().mockResolvedValue('connection-id');
    vi.doMock('@tauri-apps/api/core', () => ({ isTauri: () => true, invoke }));
    const { networkApi: native } = await import('./network');
    await expect(native.join('https://127.0.0.1:8000', 'public PEM', 'synthetic-invite', 'Member', true)).resolves.toBe('connection-id');
    expect(invoke).toHaveBeenCalledWith('join_remote', { input: { endpoint: 'https://127.0.0.1:8000', certificate: 'public PEM', invitation: 'synthetic-invite', display_name: 'Member', trust_confirmed: true } });
    await native.execute('connection-id', 'command-id', { type: 'post_message', text: 'hello' });
    expect(invoke).toHaveBeenLastCalledWith('remote_command', { connectionId: 'connection-id', input: { command_id: 'command-id', command: { type: 'post_message', text: 'hello' } } });
  });
  it('redacts unknown native errors and explains TLS/keyring failures', () => {
    expect(networkError('synthetic-secret')).not.toContain('synthetic-secret');
    expect(networkError('OS_SECRET_STORE_UNAVAILABLE')).toContain('открытый файл не сохраняются');
    expect(networkError('TLS_OR_NETWORK_ERROR')).toContain('сертификате');
  });
});
