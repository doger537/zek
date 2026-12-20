import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { launchDesktop } from './desktop-harness.mjs';

if (process.platform !== 'win32') throw new Error('Development desktop smoke requires Windows.');
const root = fileURLToPath(new URL('../', import.meta.url));
const temp = join(process.env.LOCALAPPDATA, 'Temp', 'opencode');
await mkdir(temp, { recursive: true });
const scratch = await mkdtemp(join(temp, 'las-development-smoke-'));
const primary = join(scratch, 'sample');
const worktree = join(scratch, 'task-login');
await mkdir(primary);
const git = (...args) => execFileSync('git', args, { cwd: primary, stdio: 'pipe', windowsHide: true });
git('init', '-q', '-b', 'main');
await writeFile(join(primary, 'index.html'), '<div>Before</div>\n');
await writeFile(join(primary, 'contract.json'), '{"marker":"LOGIN_CONTRACT_FIXTURE"}');
git('add', '--', 'index.html', 'contract.json');
git('-c', 'user.name=Studio Smoke', '-c', 'user.email=studio@example.test', 'commit', '-qm', 'Fixture');
git('worktree', 'add', '-qb', 'task/login', worktree);
await writeFile(join(worktree, 'index.html'), '<main>Local change</main>\n');

const fixtureKey = 'studio-local-fixture-only';
const modelReply = 'OpenCode вернул ответ от локального тестового провайдера.';
const editReply = 'OpenCode обработал проверочную правку.';
const records = [];
const fixture = createServer(async (req, res) => {
  if (req.url === '/sample') {
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
    res.end('<h1>Preview fixture</h1><p id="result"></p><script>(async()=>{let safe=true;try { if(window.__TAURI_INTERNALS__) await window.__TAURI_INTERNALS__.invoke("get_runtime_info"); else throw new Error("no internal API"); safe=false; } catch {} document.getElementById("result").textContent = safe ? "No desktop IPC" : "Unexpected access";})()</script>');
    return;
  }
  if (req.url !== '/v1/chat/completions') { res.writeHead(404); res.end(); return; }
  const chunks = [];
  for await (const chunk of req) chunks.push(chunk);
  const body = JSON.parse(Buffer.concat(chunks).toString('utf8'));
  records.push({ authorized: req.headers.authorization === `Bearer ${fixtureKey}`, body });
  const edit = JSON.stringify(body.messages).includes('EDIT_STUDIO_FIXTURE');
  const hasToolReply = body.messages.some((message) => message.role === 'tool');
  const editTool = body.tools?.find((tool) => tool.function?.name === 'edit');
  if (!body.stream) {
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(JSON.stringify({ id: 'fixture', object: 'chat.completion', model: 'test-model', choices: [{ index: 0, message: { role: 'assistant', content: modelReply }, finish_reason: 'stop' }], usage: { prompt_tokens: 5, completion_tokens: 10, total_tokens: 15 } }));
    return;
  }
  res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-cache' });
  const frame = (delta, finish_reason) => res.write(`data: ${JSON.stringify({ id: 'fixture', model: 'test-model', object: 'chat.completion.chunk', created: 1, choices: [{ index: 0, delta, finish_reason }] })}\n\n`);
  if (edit && !hasToolReply && editTool) {
    frame({ role: 'assistant', tool_calls: [{ index: 0, id: 'call_studio_fixture', type: 'function', function: { name: 'edit', arguments: JSON.stringify({ path: 'index.html', oldString: '<main>Local change</main>', newString: '<main>Edited by OpenCode</main>' }) } }] }, null);
    frame({}, 'tool_calls');
  } else {
    frame({ role: 'assistant', content: edit ? editReply : modelReply }, null);
    frame({}, 'stop');
  }
  res.end('data: [DONE]\n\n');
});

let desktop;
const button = (page, name) => page.getByRole('button', { name, exact: true });
try {
  await new Promise((resolve, reject) => { fixture.once('error', reject); fixture.listen(0, '127.0.0.1', resolve); });
  const address = `http://127.0.0.1:${fixture.address().port}`;
  desktop = await launchDesktop(root, scratch, 'work-webview');
  const page = desktop.page;
  await button(page, 'Локальные комнаты').evaluate((node) => node.click());
  await page.getByLabel('Название комнаты', { exact: true }).fill('Studio Development');
  await page.getByLabel('Имя владельца', { exact: true }).fill('Smoke Owner');
  await button(page, 'Создать комнату').evaluate((node) => node.click());
  await page.getByRole('heading', { name: 'Studio Development', exact: true }).waitFor();
  await button(page, 'Kanban').evaluate((node) => node.click());
  await button(page, 'Новая задача').evaluate((node) => node.click());
  await page.getByLabel('Название задачи', { exact: true }).fill('Login form');
  await page.getByLabel('Теги через запятую', { exact: true }).fill('frontend');
  await page.getByRole('combobox', { name: /^Исполнитель/ }).selectOption({ label: 'Smoke Owner' });
  await button(page, 'Создать задачу').evaluate((node) => node.click());
  await page.getByRole('button', { name: /Login form/ }).waitFor();
  await button(page, 'Работа').evaluate((node) => node.click());
  await page.getByRole('button', { name: /Login form/ }).evaluate((node) => node.click());
  await page.getByLabel('Папка Git worktree', { exact: true }).fill(worktree);
  await button(page, 'Привязать').evaluate((node) => node.click());
  await page.getByText(/Отдельный worktree/).waitFor();
  await button(page, 'Код').evaluate((node) => node.click());
  await page.getByRole('combobox', { name: /^Файл/ }).selectOption('index.html');
  await page.getByText('<main>Local change</main>', { exact: false }).waitFor();
  await button(page, 'Diff').evaluate((node) => node.click());
  await page.getByText(/contract.json: корректный JSON/).waitFor();
  await page.getByText(/\+<main>Local change<\/main>/).waitFor();

  await page.getByLabel('Адрес Preview', { exact: true }).fill(`${address}/sample`);
  await button(page, 'Загрузить Preview').evaluate((node) => node.click());
  let preview;
  const context = page.context();
  const deadline = Date.now() + 15000;
  while (!preview && Date.now() < deadline) {
    preview = context.pages().find((candidate) => candidate.url() === `${address}/sample`);
    if (!preview) await new Promise((resolve) => setTimeout(resolve, 100));
  }
  assert(preview, 'separate preview webview must load its own page');
  await preview.getByRole('heading', { name: 'Preview fixture' }).waitFor();
  await preview.getByText('No desktop IPC', { exact: true }).waitFor();

  await button(page, 'Запрос').evaluate((node) => node.click());
  await page.getByLabel('Модель OpenCode', { exact: true }).fill('studio/test-model');
  await page.getByLabel('Базовый URL совместимого API', { exact: true }).fill(`${address}/v1`);
  await page.getByLabel('Запрос агенту', { exact: true }).fill('Оцени форму входа. Не меняй файлы.');
  await page.getByLabel('Ключ на один запуск', { exact: true }).fill(fixtureKey);
  await page.getByRole('checkbox', { name: 'contract.json', exact: true }).check();
  await page.getByRole('checkbox', { name: /^Доверяю папке/ }).check();
  await page.getByRole('button', { name: /^Отправить ↑/ }).evaluate((node) => node.click());
  const feed = page.getByRole('log', { name: 'Лента OpenCode' });
  await feed.getByText(modelReply, { exact: true }).waitFor({ timeout: 45000 });
  await feed.getByText('OpenCode завершил запрос.', { exact: true }).waitFor();
  assert(records.some(({ authorized, body }) => authorized && JSON.stringify(body.messages).includes('LOGIN_CONTRACT_FIXTURE')));
  assert(records.every(({ body }) => !JSON.stringify(body.messages).includes(fixtureKey)));
  assert.equal(await readFile(join(worktree, 'index.html'), 'utf8'), '<main>Local change</main>\n');
  await page.getByLabel('Запрос агенту', { exact: true }).fill('EDIT_STUDIO_FIXTURE: замени содержимое main в index.html.');
  await page.getByLabel('Ключ на один запуск', { exact: true }).fill(fixtureKey);
  await page.getByRole('checkbox', { name: /^Доверяю папке/ }).check();
  await page.getByRole('button', { name: /^Отправить ↑/ }).evaluate((node) => node.click());
  await feed.getByText(editReply, { exact: true }).waitFor({ timeout: 45000 });
  await feed.getByText('OpenCode завершил запрос.', { exact: true }).nth(1).waitFor();
  assert.equal(await readFile(join(worktree, 'index.html'), 'utf8'), '<main>Edited by OpenCode</main>\n');
  assert.equal(await readFile(join(primary, 'index.html'), 'utf8'), '<div>Before</div>\n');
  await button(page, 'Diff').evaluate((node) => node.click());
  await page.getByText(/\+<main>Edited by OpenCode<\/main>/).waitFor();
  await button(page, 'Запрос').evaluate((node) => node.click());
  await button(page, 'Скрыть настройки').evaluate((node) => node.click());
  const output = join(root, '.local', 'smoke'); await mkdir(output, { recursive: true });
  await page.screenshot({ path: join(output, 'development.png') });
  await preview.screenshot({ path: join(output, 'development-preview.png') });
  git('config', 'filter.fixture.clean', 'unexpected-command');
  await button(page, 'Diff').evaluate((node) => node.click());
  await page.getByRole('alert').filter({ hasText: 'В Git включены внешние фильтры' }).waitFor();
  git('config', '--remove-section', 'filter.fixture');
  assert.deepEqual(desktop.errors, []);
  console.log('PASS: real desktop, linked Git worktree, isolated Preview WebView, structured OpenCode stream, edit tool and updated Diff using a local fixture provider.');
} catch (error) {
  console.error('Local provider request count:', records.length);
  if (desktop) console.error('OpenCode feed:', await desktop.page.locator('.dev-feed').allTextContents());
  throw error;
} finally {
  await desktop?.close();
  fixture.closeAllConnections();
  await new Promise((resolve) => fixture.close(resolve));
  await rm(scratch, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
}
