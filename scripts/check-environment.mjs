import { execFileSync } from 'node:child_process';
import { existsSync, readdirSync } from 'node:fs';
import { delimiter, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

export const MIN_NODE_VERSION = '20.18.1';

export function versionAtLeast(actual, minimum) {
  const parse = (value) => /^v?(\d+)\.(\d+)\.(\d+)$/.exec(value)?.slice(1).map(Number);
  const left = parse(actual);
  const right = parse(minimum);
  if (!left || !right) return false;
  for (let index = 0; index < 3; index += 1) {
    if (left[index] !== right[index]) return left[index] > right[index];
  }
  return true;
}

export function probe(executable, args) {
  try {
    const output = execFileSync(executable, args, {
      encoding: 'utf8',
      timeout: 10_000,
      maxBuffer: 1024 * 1024,
      windowsHide: true,
      shell: false,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    return { ok: true, output: output.trim() };
  } catch (error) {
    return { ok: false, output: '', reason: error.code === 'ENOENT' ? 'not found' : 'probe failed or timed out' };
  }
}

function findTool(name, { platform = process.platform, env = process.env } = {}) {
  const names = platform === 'win32' ? [`${name}.exe`] : [name];
  const directories = (env.PATH ?? env.Path ?? '').split(delimiter).filter(Boolean);
  if (name === 'cargo' || name === 'rustc') {
    const home = env.USERPROFILE ?? env.HOME;
    if (env.CARGO_HOME) directories.push(join(env.CARGO_HOME, 'bin'));
    if (home) directories.push(join(home, '.cargo', 'bin'));
  }
  for (const directory of directories) {
    for (const filename of names) {
      const path = join(directory.replace(/^"|"$/g, ''), filename);
      if (existsSync(path)) return path;
    }
  }
  return name;
}

export function parseVswhereOutput(output) {
  try {
    const instances = JSON.parse(output.replace(/^\uFEFF/, ''));
    if (!Array.isArray(instances)) return [];
    return instances
      .filter((item) => item && item.isComplete === true && item.isLaunchable === true && typeof item.installationPath === 'string')
      .map((item) => item.installationPath);
  } catch {
    return [];
  }
}

function inspectWindows(run, env) {
  const checks = [];
  const programFilesX86 = env['ProgramFiles(x86)'];
  const vswhere = programFilesX86 && join(programFilesX86, 'Microsoft Visual Studio', 'Installer', 'vswhere.exe');
  const vsResult = vswhere && existsSync(vswhere)
    ? run(vswhere, ['-products', '*', '-requires', 'Microsoft.VisualStudio.Component.VC.Tools.x86.x64', '-format', 'json'])
    : { ok: false, output: '' };
  const installations = vsResult.ok ? parseVswhereOutput(vsResult.output) : [];
  checks.push({ name: 'Microsoft C++ Build Tools', ok: installations.length > 0, detail: installations.join(', ') || 'MSVC C++ workload not detected' });

  const includeRoot = programFilesX86 && join(programFilesX86, 'Windows Kits', '10', 'Include');
  let sdkDetected = false;
  if (includeRoot && existsSync(includeRoot)) {
    try {
      sdkDetected = readdirSync(includeRoot).some((version) =>
        existsSync(join(includeRoot, version, 'um', 'Windows.h')) && existsSync(join(includeRoot, version, 'ucrt', 'stdio.h')),
      );
    } catch {
      sdkDetected = false;
    }
  }
  checks.push({ name: 'Windows SDK headers', ok: sdkDetected, detail: sdkDetected ? includeRoot : 'Windows 10/11 SDK headers not detected in the standard location' });

  const client = '{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';
  const registryKeys = [
    `HKLM\\SOFTWARE\\WOW6432Node\\Microsoft\\EdgeUpdate\\Clients\\${client}`,
    `HKLM\\SOFTWARE\\Microsoft\\EdgeUpdate\\Clients\\${client}`,
    `HKCU\\Software\\Microsoft\\EdgeUpdate\\Clients\\${client}`,
  ];
  let webviewVersion;
  for (const key of registryKeys) {
    const result = run('reg.exe', ['query', key, '/v', 'pv']);
    if (result.ok) {
      const value = /\bpv\s+REG_SZ\s+(\d+\.\d+\.\d+\.\d+)/i.exec(result.output)?.[1];
      if (value && value !== '0.0.0.0') {
        webviewVersion = value;
        break;
      }
    }
  }
  checks.push({ name: 'WebView2', ok: Boolean(webviewVersion), detail: webviewVersion ?? 'Evergreen runtime not detected' });
  return checks;
}

export function inspectEnvironment({ platform = process.platform, env = process.env, run = probe, nodeVersion = process.versions.node } = {}) {
  const checks = [{ name: 'Node.js', ok: versionAtLeast(nodeVersion, MIN_NODE_VERSION), detail: `${nodeVersion}; required >=${MIN_NODE_VERSION}` }];
  for (const tool of ['git', 'rustc', 'cargo']) {
    const path = findTool(tool, { platform, env });
    const result = run(path, ['--version']);
    checks.push({ name: tool, ok: result.ok, detail: result.ok ? result.output.split(/\r?\n/)[0] : `${tool}: ${result.reason}` });
  }

  if (platform === 'win32') {
    const result = run(findTool('rustc', { platform, env }), ['-vV']);
    const msvc = result.ok && /^host: .+-pc-windows-msvc$/m.test(result.output.replace(/\r/g, ''));
    checks.push({ name: 'Rust MSVC host', ok: msvc, detail: msvc ? 'MSVC target detected' : 'Rust MSVC toolchain required' });
    checks.push(...inspectWindows(run, env));
  } else if (platform === 'darwin') {
    const result = run('xcode-select', ['-p']);
    checks.push({ name: 'Xcode developer tools', ok: result.ok, detail: result.ok ? result.output : 'Xcode developer tools not detected' });
  } else if (platform === 'linux') {
    for (const module of ['webkit2gtk-4.1', 'ayatana-appindicator3-0.1']) {
      const result = run('pkg-config', ['--modversion', module]);
      checks.push({ name: module, ok: result.ok, detail: result.ok ? result.output : 'development package not detected' });
    }
  } else {
    checks.push({ name: 'Desktop platform', ok: false, detail: `unsupported platform: ${platform}` });
  }
  return { platform, checks, ok: checks.every((check) => check.ok) };
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const result = inspectEnvironment();
  console.log(`Local AI Studio — environment preflight (${result.platform})`);
  for (const check of result.checks) console.log(`[${check.ok ? 'OK' : 'MISSING'}] ${check.name}: ${check.detail}`);
  console.log('\nPreflight only: successful detection does not replace a Rust/Tauri smoke build. No software was installed.');
  process.exitCode = result.ok ? 0 : 1;
}
