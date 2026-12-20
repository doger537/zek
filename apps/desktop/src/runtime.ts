import { invoke, isTauri } from '@tauri-apps/api/core';

export interface RuntimeInfo {
  productName: string;
  version: string;
  operatingSystem: string;
  architecture: string;
  processId: number;
  hostService: 'not_checked';
  persistence: 'not_checked';
}

export const isDesktop = (): boolean => isTauri();

export function parseRuntimeInfo(value: unknown): RuntimeInfo {
  if (typeof value !== 'object' || value === null) throw new Error('Rust-ядро вернуло некорректный ответ.');
  const report = value as Record<string, unknown>;
  if (
    report.productName !== 'Local AI Studio' ||
    typeof report.version !== 'string' || report.version.length === 0 ||
    typeof report.operatingSystem !== 'string' || report.operatingSystem.length === 0 ||
    typeof report.architecture !== 'string' || report.architecture.length === 0 ||
    typeof report.processId !== 'number' || !Number.isSafeInteger(report.processId) || report.processId <= 0 ||
    report.hostService !== 'not_checked' || report.persistence !== 'not_checked'
  ) throw new Error('Ответ Rust-ядра не соответствует контракту текущей версии.');
  return report as unknown as RuntimeInfo;
}

export async function readRuntimeInfo(): Promise<RuntimeInfo> {
  if (!isDesktop()) throw new Error('Rust-ядро доступно только в desktop-приложении.');
  return parseRuntimeInfo(await invoke<unknown>('get_runtime_info'));
}
