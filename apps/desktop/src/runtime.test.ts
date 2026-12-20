import { describe, expect, it, vi } from 'vitest';
import { parseRuntimeInfo } from './runtime';

const report = { productName: 'Local AI Studio', version: '0.0.0', operatingSystem: 'windows', architecture: 'x86_64', processId: 12345, hostService: 'not_checked', persistence: 'not_checked' };

describe('Rust IPC contract', () => {
  it('accepts the runtime report without inventing an online host', () => {
    expect(parseRuntimeInfo(report)).toEqual(report);
  });
  it.each([null, undefined, [], 'online', {}, { ...report, hostService: 'online' }, { ...report, persistence: 'ready' }, { ...report, processId: 0 }, { ...report, processId: 1.5 }, { ...report, processId: '123' }])('rejects invalid runtime data %#', (value) => {
    expect(() => parseRuntimeInfo(value)).toThrow();
  });
  it('does not silently substitute browser data for native IPC', async () => {
    const { readRuntimeInfo } = await import('./runtime');
    await expect(readRuntimeInfo()).rejects.toThrow('только в desktop');
  });
  it('invokes the actual native command name when running in Tauri', async () => {
    vi.resetModules();
    const invoke = vi.fn().mockResolvedValue(report);
    vi.doMock('@tauri-apps/api/core', () => ({ isTauri: () => true, invoke }));
    try {
      const { readRuntimeInfo } = await import('./runtime');
      await expect(readRuntimeInfo()).resolves.toEqual(report);
      expect(invoke).toHaveBeenCalledExactlyOnceWith('get_runtime_info');
    } finally {
      vi.doUnmock('@tauri-apps/api/core');
      vi.resetModules();
    }
  });
});
