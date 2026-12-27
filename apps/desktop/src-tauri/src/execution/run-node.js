
const { createHash } = require('node:crypto');
const { spawn, execFileSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');

const MAX_BYTES = 16 * 1024 * 1024;
const MAX_HEADER = 1024 * 1024;
const project = '/work/project';
const npm = '/usr/local/bin/npm';
const cache = '/work/npm-cache';
const env = {
  PATH: '/usr/local/bin:/usr/bin:/bin', HOME: '/work/home', TMPDIR: '/tmp', CI: 'true',
  npm_config_userconfig: '/work/npm-user.conf', npm_config_globalconfig: '/work/npm-global.conf',
  npm_config_cache: cache, npm_config_offline: 'true', npm_config_color: 'false',
  npm_config_registry: 'https://registry.npmjs.org/',
};

async function restoreSnapshot() {
  const chunks = [];
  let total = 0;
  for await (const chunk of process.stdin) {
    total += chunk.length;
    if (total > MAX_BYTES + MAX_HEADER + 1) throw new Error('snapshot size');
    chunks.push(chunk);
  }
  const input = Buffer.concat(chunks, total);
  const headerEnd = input.indexOf(10);
  if (headerEnd < 1 || headerEnd > MAX_HEADER) throw new Error('snapshot header');
  const files = JSON.parse(input.subarray(0, headerEnd).toString('utf8'));
  if (!Array.isArray(files) || files.length < 1 || files.length > 1000) throw new Error('snapshot files');
  fs.mkdirSync(project);
  let offset = headerEnd + 1;
  for (const { path: relative, size, mode, sha256 } of files) {
    if (typeof relative !== 'string' || relative.split('/').some((part) => !part || part === '.' || part === '..') || relative.includes('\\')) {
      throw new Error('snapshot path');
    }
    if (!Number.isSafeInteger(size) || size < 0 || size > 2 * 1024 * 1024 || offset + size > input.length) throw new Error('file size');
    if (mode !== '100644' && mode !== '100755') throw new Error('file mode');
    const bytes = input.subarray(offset, offset + size);
    if (createHash('sha256').update(bytes).digest('hex') !== sha256) throw new Error('file digest');
    const file = path.join(project, relative);
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, bytes, { flag: 'wx', mode: mode === '100755' ? 0o755 : 0o644 });
    offset += size;
  }
  if (offset !== input.length || offset - headerEnd - 1 > MAX_BYTES) throw new Error('unexpected snapshot bytes');
}

function runNpm(args) {
  return new Promise((resolve, reject) => {
    // Keep the wrapper's short stdout protocol separate from project-controlled output.
    const child = spawn(npm, args, { cwd: project, env, stdio: ['ignore', 2, 2] });
    child.once('error', reject);
    child.once('exit', (code, signal) => resolve({ code, signal }));
  });
}

function finish(code) {
  process.stdout.write('', () => process.stderr.write('', () => process.exit(code)));
}

async function main() {
  const step = process.argv[1];
  if (step !== 'test' && step !== 'build') throw new Error('invalid step');
  const checks = await checkIsolation({ memory: 1073741824, pids: 128, workNoexec: false });
  if (checks.some((check) => !check.passed)) {
    process.stderr.write(`Container policy: ${checks.filter((check) => !check.passed).map((check) => check.name).join(', ')}\n`);
    return finish(70);
  }
  fs.writeFileSync(env.npm_config_userconfig, '', { flag: 'wx' });
  fs.writeFileSync(env.npm_config_globalconfig, '', { flag: 'wx' });
  const version = execFileSync(npm, ['--version'], { cwd: '/work', env, timeout: 5000, encoding: 'utf8' }).trim();
  process.stdout.write(JSON.stringify({ node: process.versions.node, npm: version }) + '\n');
  await restoreSnapshot();
  const lock = JSON.parse(fs.readFileSync(path.join(project, 'package-lock.json'), 'utf8'));
  if (![2, 3].includes(lock.lockfileVersion) || !Object.hasOwn(lock.packages ?? {}, '')) {
    process.stderr.write('Expected an npm lockfile v2 or v3 with a root package.\n');
    return finish(65);
  }
  fs.mkdirSync(env.HOME);
  fs.mkdirSync(cache);
  const seed = '/opt/las/npm-cache/_cacache';
  if (fs.existsSync(seed)) await fs.promises.cp(seed, path.join(cache, '_cacache'), { recursive: true, verbatimSymlinks: true });
  const install = await runNpm(['--offline', 'ci', '--ignore-scripts', '--no-audit', '--no-fund']);
  process.stdout.write(JSON.stringify({ install }) + '\n');
  if (install.code !== 0) return finish(66);
  const result = await runNpm(['--offline', 'run', step]);
  process.stdout.write(JSON.stringify({ result }) + '\n');
  finish(result.code ?? 67);
}

// This deadline also applies if Studio exits while npm is running.
setTimeout(() => process.exit(124), 230_000).unref();
main().catch((error) => {
  const code = typeof error.code === 'string' && /^[A-Z0-9_]+$/.test(error.code) ? ` (${error.code})` : '';
  process.stderr.write(`Runner setup failed${code}.\n`);
  finish(70);
});
