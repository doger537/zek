// Windows-only real WebView2 smoke. No downloaded browser or mock native/storage data.
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { existsSync } from 'node:fs';
import { mkdir, mkdtemp, rm } from 'node:fs/promises';
import { createServer } from 'node:net';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { setTimeout as delay } from 'node:timers/promises';
import { chromium } from 'playwright-core';

if (process.platform !== 'win32') throw new Error('This smoke test currently supports Windows WebView2 only.');
const root = fileURLToPath(new URL('../', import.meta.url));
const executable = process.env.LAS_DESKTOP_TEST_EXE ?? join(root, 'target', 'debug', 'las-desktop.exe');
if (!existsSync(executable)) throw new Error('Build the desktop binary first: npm run desktop:build');
const tempRoot = join(process.env.LOCALAPPDATA, 'Temp', 'opencode');
await mkdir(tempRoot, { recursive: true });
const directory = await mkdtemp(join(tempRoot, 'las-desktop-smoke-'));
const artifacts = join(root, '.local', 'smoke');
await mkdir(artifacts, { recursive: true });

async function launch(iteration) {
  const port = await new Promise((resolve, reject) => {
    const server = createServer();
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const address = server.address();
      server.close((error) => error ? reject(error) : resolve(address.port));
    });
  });
  const child = spawn(executable, [], {
    cwd: root,
    env: {
      ...process.env,
      LAS_TEST_DATA_DIR: join(directory, 'data'), // honored only by debug desktop builds
      WEBVIEW2_USER_DATA_FOLDER: join(directory, `webview-${iteration}`),
      WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-address=127.0.0.1 --remote-debugging-port=${port}`,
    },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let output = '';
  let launchError;
  let browser;
  child.on('error', (error) => { launchError = error; });
  for (const stream of [child.stdout, child.stderr]) stream.on('data', (data) => { output = (output + data.toString()).slice(-8000); });
  async function close() {
    await browser?.close().catch(() => {});
    if (child.pid && child.exitCode === null) spawnSync('taskkill.exe', ['/PID', String(child.pid), '/T', '/F'], { windowsHide: true, stdio: 'ignore' });
    if (child.pid && child.exitCode === null) await Promise.race([new Promise((resolve) => child.once('exit', resolve)), delay(5000)]);
  }
  try {
    const baseUrl = `http://127.0.0.1:${port}`;
    const deadline = Date.now() + 45_000;
    let ready = false;
    // Readiness of this script's own child, not an OpenCode background job.
    while (Date.now() < deadline) {
      if (launchError) throw launchError;
      if (child.exitCode !== null) throw new Error(`Desktop exited (${child.exitCode}): ${output}`);
      try {
        const response = await fetch(`${baseUrl}/json/version`, { signal: AbortSignal.timeout(1000) });
        if (response.ok) { ready = true; break; }
      } catch { /* Debug endpoint not ready yet. */ }
      await delay(200);
    }
    assert.ok(ready, `WebView2 startup timed out: ${output}`);
    browser = await chromium.connectOverCDP(baseUrl);
    const context = browser.contexts()[0];
    assert.ok(context, 'WebView2 context exists');
    const page = context.pages()[0] ?? await context.waitForEvent('page', { timeout: 15_000 });
    const errors = [];
    page.on('pageerror', (error) => errors.push(error.message));
    await page.getByRole('heading', { name: 'Рабочий стол', exact: true }).waitFor({ timeout: 20_000 });
    assert.match(page.url(), /^(?:https?:\/\/tauri\.localhost|tauri:\/\/localhost)\//);
    return { child, page, errors, close };
  } catch (error) { await close(); throw error; }
}

let running;
try {
  running = await launch(1);
  let { page } = running;
  const runtime = await page.evaluate(() => window.__TAURI_INTERNALS__.invoke('get_runtime_info'));
  assert.equal(runtime.processId, running.child.pid);
  assert.equal(await page.getByRole('button', { name: 'Состояние системы', exact: true }).count(), 0);
  await page.screenshot({ path: join(artifacts, 'desktop.png'), fullPage: true });
  await page.getByRole('button', { name: 'Локальные комнаты', exact: true }).first().click();
  await page.getByLabel('Название комнаты', { exact: true }).fill('Smoke: настоящая комната');
  await page.getByLabel('Имя владельца', { exact: true }).fill('Локальный владелец');
  await page.getByRole('button', { name: 'Создать комнату', exact: true }).click();
  await page.getByRole('heading', { name: 'Smoke: настоящая комната', exact: true }).waitFor();
  await page.getByLabel('Имя участника', { exact: true }).fill('Smoke Observer');
  const role = page.getByRole('combobox', { name: /^Роль участника/ });
  const visuals = await role.evaluate((element) => ({
    appearance: getComputedStyle(element).appearance,
    radius: getComputedStyle(element, '::picker(select)').borderRadius,
    scrollbar: getComputedStyle(document.querySelector('.chat-history'), '::-webkit-scrollbar').width,
  }));
  assert.deepEqual(visuals, { appearance: 'base-select', radius: '10px', scrollbar: '9px' });
  await role.click();
  await page.waitForFunction(() => {
    const open = document.querySelector('select:open');
    return open && getComputedStyle(open, '::picker(select)').opacity === '1';
  });
  await page.screenshot({ path: join(artifacts, 'role-picker.png'), fullPage: true });
  await page.keyboard.press('End');
  await page.keyboard.press('Enter');
  assert.equal(await role.inputValue(), 'observer');
  await page.getByRole('button', { name: 'Добавить запись участника' }).click();
  await page.getByRole('list').getByText('Smoke Observer', { exact: true }).waitFor();
  const message = 'Сообщение пережило перезапуск. <script>window.__smokeXss = true</script>';
  await page.getByLabel('Сообщение', { exact: true }).fill(message);
  await page.getByRole('button', { name: 'Сохранить сообщение' }).click();
  await page.locator('.chat-message').getByText(message, { exact: true }).waitFor();
  assert.equal(await page.locator('.chat-message').count(), 1);
  assert.equal(await page.evaluate(() => window.__smokeXss), undefined);
  const messageId = await page.locator('.chat-message').getAttribute('data-message-id');
  assert.ok(messageId);
  await page.screenshot({ path: join(artifacts, 'local-room.png'), fullPage: true });
  assert.deepEqual(running.errors, []);
  await running.close();
  running = await launch(2); // same database, new OS process and WebView profile
  page = running.page;
  await page.getByRole('button', { name: 'Локальные комнаты', exact: true }).first().click();
  await page.getByRole('button', { name: /Smoke: настоящая комната/ }).click();
  await page.locator('.chat-message').getByText(message, { exact: true }).waitFor();
  await page.getByRole('list').getByText('Smoke Observer', { exact: true }).waitFor();
  assert.equal(await page.locator('.chat-message').count(), 1);
  assert.equal(await page.locator('.chat-message').getAttribute('data-message-id'), messageId);
  assert.equal(await page.evaluate(() => window.__smokeXss), undefined);
  await page.getByRole('button', { name: 'Отозвать доступ: Smoke Observer' }).click();
  await page.getByText('Observer · Доступ отозван', { exact: true }).waitFor();
  await page.screenshot({ path: join(artifacts, 'local-room-reopened.png'), fullPage: true });
  assert.deepEqual(running.errors, []);
  console.log('PASS: real native IPC; SQLite room/member/message; safe text rendering; process restart preserves IDs/content; revoke; no renderer errors.');
  console.log('Screenshots: .local/smoke/desktop.png, local-room.png, local-room-reopened.png');
} catch (error) {
  await running?.page.screenshot({ path: join(artifacts, 'failure.png'), fullPage: true }).catch(() => {});
  throw error;
} finally {
  await running?.close();
  // Only the uniquely generated directory owned by this smoke test is removed.
  await rm(directory, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
}
