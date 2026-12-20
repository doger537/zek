import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { createServer } from 'node:net';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { chromium } from 'playwright-core';

export async function launchDesktop(root, directory, profileName, extraEnv = {}) {
  const port = await new Promise((resolve, reject) => {
    const server = createServer();
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      const address = server.address();
      server.close((error) => error ? reject(error) : resolve(address.port));
    });
  });
  const child = spawn(process.env.LAS_DESKTOP_TEST_EXE ?? join(root, 'target/debug/las-desktop.exe'), [], {
    cwd: root,
    env: { ...process.env, ...extraEnv, LAS_TEST_DATA_DIR: join(directory, 'data'), WEBVIEW2_USER_DATA_FOLDER: join(directory, profileName), WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-address=127.0.0.1 --remote-debugging-port=${port}` },
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  let browser;
  let launchError;
  child.on('error', (error) => { launchError = error; });
  async function close() {
    await browser?.close().catch(() => {});
    if (child.pid && child.exitCode === null) spawnSync('taskkill.exe', ['/PID', String(child.pid), '/T', '/F'], { windowsHide: true, stdio: 'ignore' });
    if (child.pid && child.exitCode === null) await Promise.race([new Promise((resolve) => child.once('exit', resolve)), delay(5000)]);
  }
  try {
    const deadline = Date.now() + 45_000;
    let ready = false;
    while (Date.now() < deadline) {
      if (launchError) throw launchError;
      if (child.exitCode !== null) throw new Error(`Desktop exited ${child.exitCode}`);
      try { if ((await fetch(`http://127.0.0.1:${port}/json/version`, { signal: AbortSignal.timeout(1000) })).ok) { ready = true; break; } } catch { /* Own child readiness only. */ }
      await delay(200);
    }
    assert.ok(ready, 'Desktop debug endpoint ready');
    browser = await chromium.connectOverCDP(`http://127.0.0.1:${port}`);
    const context = browser.contexts()[0];
    assert.ok(context);
    const page = context.pages()[0] ?? await context.waitForEvent('page', { timeout: 15_000 });
    page.setDefaultTimeout(30_000);
    const errors = [];
    page.on('pageerror', (error) => errors.push(error.message));
    await page.getByRole('heading', { name: 'Рабочий стол', exact: true }).waitFor({ timeout: 20_000 });
    return { page, child, close, errors };
  } catch (error) { await close(); throw error; }
}
