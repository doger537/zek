import assert from 'node:assert/strict';
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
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
let worker;
const workerDirectory = join(scratch, 'worker');
const button = (page, name) => page.getByRole('button', { name, exact: true });
const click = (page, name) => button(page, name).evaluate((element) => element.click());

async function checkMcp(launch, afterRead) {
  const child = spawn(launch.command, launch.args, { stdio: ['pipe', 'pipe', 'pipe'], windowsHide: true });
  const pending = new Map();
  const lines = createInterface({ input: child.stdout });
  let number = 0;
  lines.on('line', (line) => {
    const reply = JSON.parse(line);
    pending.get(reply.id)?.(reply);
  });
  function request(method, params = {}) {
    const id = ++number;
    return new Promise((resolve, reject) => {
      const timeout = setTimeout(() => { pending.delete(id); reject(new Error(`MCP ${method} timed out`)); }, 20_000);
      pending.set(id, (reply) => { clearTimeout(timeout); pending.delete(id); resolve(reply); });
      child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id, method, params })}\n`, (error) => {
        if (error) { clearTimeout(timeout); pending.delete(id); reject(error); }
      });
    });
  }
  child.on('error', () => {});
  try {
    const init = await request('initialize', { protocolVersion: '2025-11-25', capabilities: {}, clientInfo: { name: 'studio-stdio-smoke', version: '1' } });
    assert.equal(init.result.protocolVersion, '2025-11-25');
    child.stdin.write('{"jsonrpc":"2.0","method":"notifications/initialized"}\n');
    const tools = await request('tools/list');
    assert.deepEqual(tools.result.tools.map(({ name }) => name), ['read_task_context']);
    const invalid = await request('tools/call', { name: 'read_task_context', arguments: { task: 'another task' } });
    assert.equal(invalid.error.code, -32602);
    const read = () => request('tools/call', { name: 'read_task_context' });
    const context = await read();
    assert.equal(context.result.isError, false);
    assert.equal(JSON.parse(context.result.content[0].text).task.description, 'HOST_SCOPED_TASK_FIXTURE');
    await afterRead();
    const closed = await read();
    assert.equal(closed.result.isError, true);
    assert.doesNotMatch(closed.result.content[0].text, /HOST_SCOPED_TASK_FIXTURE/);
  } finally {
    child.stdin.end();
    lines.close();
    child.kill();
  }
}

async function batchScenario(host, peer, targetBefore) {
  const branch = join(scratch, 'batch-second');
  git('worktree', 'add', '-qb', 'task/second', branch);
  await click(host, 'Kanban');
  await click(host, 'Новая задача');
  await host.getByLabel('Название задачи', { exact: true }).fill('Batch second');
  await host.getByRole('textbox', { name: /^Критерии готовности/ }).fill('Contains second task file');
  await host.getByRole('combobox', { name: /^Исполнитель/ }).selectOption({ label: 'Bridge developer' });
  await click(host, 'Создать задачу');
  const move = host.getByRole('combobox', { name: /^Переместить в/ });
  await move.selectOption('planning');
  await host.getByRole('region', { name: 'Planning', exact: true }).getByRole('button', { name: 'Batch second' }).waitFor();
  await move.selectOption('ready');
  await host.getByRole('region', { name: 'Ready', exact: true }).getByRole('button', { name: 'Batch second' }).waitFor();

  await click(peer, 'Работа');
  await peer.getByRole('button', { name: /^Batch second/ }).evaluate((element) => element.click());
  await peer.getByLabel('Папка Git worktree', { exact: true }).fill(branch);
  await click(peer, 'Привязать');
  await peer.getByText(/Отдельный worktree/).waitFor();
  await click(peer, 'Мост');
  await click(peer, 'Взять задачу через мост');
  await peer.getByText('Контекст из Host', { exact: true }).waitFor();
  await writeFile(join(branch, 'second.txt'), 'Independent second task\n');
  git('-C', branch, 'add', '--', 'second.txt');
  git('-C', branch, '-c', 'user.name=Studio Smoke', '-c', 'user.email=studio@example.test', 'commit', '-qm', 'Second task fixture');
  await peer.getByText('Передать результат в комнату', { exact: true }).click();
  await click(peer, 'Показать diff коммита');
  await peer.locator('.dev-bridge pre').filter({ hasText: /\+Independent second task/ }).waitFor();
  await peer.getByRole('textbox', { name: /^Отчёт о работе/ }).fill('Independent task result');
  await peer.getByRole('checkbox', { name: /^Передать отчёт/ }).check();
  await click(peer, 'Отправить результат');
  await peer.getByText('Результат отправлен на проверку.', { exact: true }).waitFor();

  await click(host, 'Работа');
  await host.getByRole('button', { name: /^Batch second/ }).evaluate((element) => element.click());
  await click(host, 'Интеграция');
  await host.getByRole('combobox', { name: /^Отправка задачи/ }).locator('option').filter({ hasText: 'task/second' }).waitFor({ state: 'attached' });
  await host.getByLabel('Корень Git у Host', { exact: true }).fill(primary);
  await host.getByRole('checkbox', { name: 'Разрешаю прочитать этот локальный репозиторий' }).check();
  await click(host, 'Подготовить интеграционный коммит');
  await host.getByText(/^Интеграционный коммит · main ·/).waitFor();
  await host.getByRole('checkbox', { name: 'Проверил изменения этого SHA' }).check();
  await click(host, 'Подтвердить ревью');
  await host.getByText(/Ревью сохранено/).waitFor();
  await host.getByText('Несколько задач', { exact: true }).click();
  const batches = host.getByRole('region', { name: 'Пакетная интеграция' });
  await batches.getByRole('checkbox', { name: /^Bridge notes/ }).check();
  await batches.getByRole('checkbox', { name: /^Batch second/ }).check();
  await batches.getByRole('checkbox', { name: 'Подтверждаю состав и порядок пакета' }).check();
  await batches.getByRole('button', { name: 'Подготовить общий кандидат', exact: true }).click();
  await batches.getByText(/^Общий кандидат · 2 задачи ·/).waitFor();
  await batches.getByText('Diff общего кандидата', { exact: true }).click();
  await batches.locator('pre').filter({ hasText: /\+Independent second task/ }).waitFor();
  await batches.locator('pre').filter({ hasText: /\+<main>Edited by OpenCode/ }).waitFor();
  await batches.getByRole('checkbox', { name: 'Проверил итоговый SHA пакета' }).check();
  await batches.getByRole('button', { name: 'Подтвердить ревью пакета', exact: true }).click();
  await batches.getByText(/Ревью пакета сохранено/).waitFor();
  assert.equal(git('rev-parse', 'refs/heads/main').toString().trim(), targetBefore);
  await batchConflictScenario(host, peer, targetBefore);
  await host.getByRole('button', { name: /^Bridge notes/ }).evaluate((element) => element.click());
  await click(host, 'Интеграция');
  await host.getByText(/^Интеграционный коммит · main ·/).waitFor();
}

async function batchConflictScenario(host, peer, targetBefore) {
  const branch = join(scratch, 'batch-third');
  git('worktree', 'add', '-qb', 'task/third', branch);
  await click(host, 'Kanban');
  await click(host, 'Новая задача');
  await host.getByLabel('Название задачи', { exact: true }).fill('Batch third');
  await host.getByRole('textbox', { name: /^Критерии готовности/ }).fill('Combine changes to the main element');
  await host.getByRole('combobox', { name: /^Исполнитель/ }).selectOption({ label: 'Bridge developer' });
  await click(host, 'Создать задачу');
  const move = host.getByRole('combobox', { name: /^Переместить в/ });
  await move.selectOption('planning');
  await host.getByRole('region', { name: 'Planning', exact: true }).getByRole('button', { name: 'Batch third' }).waitFor();
  await move.selectOption('ready');
  await host.getByRole('region', { name: 'Ready', exact: true }).getByRole('button', { name: 'Batch third' }).waitFor();
  await click(peer, 'Работа');
  await peer.getByRole('button', { name: /^Batch third/ }).evaluate((element) => element.click());
  await peer.getByLabel('Папка Git worktree', { exact: true }).fill(branch);
  await click(peer, 'Привязать');
  await peer.getByText(/Отдельный worktree/).waitFor();
  await click(peer, 'Мост');
  await click(peer, 'Взять задачу через мост');
  await peer.getByText('Контекст из Host', { exact: true }).waitFor();
  await writeFile(join(branch, 'index.html'), '<main>Third task</main>\n');
  git('-C', branch, 'add', '--', 'index.html');
  git('-C', branch, '-c', 'user.name=Studio Smoke', '-c', 'user.email=studio@example.test', 'commit', '-qm', 'Third task fixture');
  await peer.getByText('Передать результат в комнату', { exact: true }).click();
  await click(peer, 'Показать diff коммита');
  await peer.locator('.dev-bridge pre').filter({ hasText: /\+<main>Third task/ }).waitFor();
  await peer.getByRole('textbox', { name: /^Отчёт о работе/ }).fill('Third task result');
  await peer.getByRole('checkbox', { name: /^Передать отчёт/ }).check();
  await click(peer, 'Отправить результат');
  await peer.getByText('Результат отправлен на проверку.', { exact: true }).waitFor();
  await click(host, 'Работа');
  await host.getByRole('button', { name: /^Batch third/ }).evaluate((element) => element.click());
  await click(host, 'Интеграция');
  await host.getByRole('combobox', { name: /^Отправка задачи/ }).locator('option').filter({ hasText: 'task/third' }).waitFor({ state: 'attached' });
  await host.getByLabel('Корень Git у Host', { exact: true }).fill(primary);
  await host.getByRole('checkbox', { name: 'Разрешаю прочитать этот локальный репозиторий' }).check();
  await click(host, 'Подготовить интеграционный коммит');
  await host.getByText(/^Интеграционный коммит · main ·/).waitFor();
  await host.getByRole('checkbox', { name: 'Проверил изменения этого SHA' }).check();
  await click(host, 'Подтвердить ревью');
  await host.getByText(/Ревью сохранено/).waitFor();
  await host.getByText('Несколько задач', { exact: true }).click();
  const batches = host.getByRole('region', { name: 'Пакетная интеграция' });
  for (const title of ['Bridge notes', 'Batch third', 'Batch second']) {
    await batches.getByRole('checkbox', { name: new RegExp(`^${title}`) }).check();
  }
  await batches.getByRole('checkbox', { name: 'Подтверждаю состав и порядок пакета' }).check();
  await batches.getByRole('button', { name: 'Подготовить общий кандидат', exact: true }).evaluate((element) => element.click());
  await batches.getByText(/^Конфликт пакета · 3 задачи ·/).waitFor();
  const editor = batches.getByRole('region', { name: 'Разрешение конфликтов пакета' });
  await editor.getByRole('button', { name: 'Открыть редактор конфликтов', exact: true }).click();
  const resolution = editor.getByRole('textbox', { name: 'Решение для index.html', exact: true });
  await resolution.waitFor();
  assert.match(await resolution.inputValue(), /<<<<<<< /);
  await editor.getByRole('checkbox', { name: /^Проверил решение;/ }).check();
  await editor.getByRole('button', { name: 'Создать кандидат из решения', exact: true }).click();
  await editor.getByRole('alert').filter({ hasText: /остались маркеры конфликта/ }).waitFor();
  await resolution.fill('<main>Combined three tasks</main>\n');
  await editor.getByRole('checkbox', { name: /^Проверил решение;/ }).check();
  await editor.getByRole('button', { name: 'Создать кандидат из решения', exact: true }).click();
  const continued = batches.locator(':scope > details').filter({ hasText: 'Продолжение пакета' });
  await continued.getByText(/^Общий кандидат · 3 задачи ·/).waitFor();
  assert.equal(await continued.getByRole('button', { name: 'Подтвердить ревью пакета', exact: true }).isDisabled(), true);
  await continued.getByText('Diff общего кандидата', { exact: true }).evaluate((element) => element.click());
  const preview = continued.locator('pre').filter({ hasText: /\+<main>Combined three tasks<\/main>/ });
  await preview.waitFor();
  const diff = await preview.textContent();
  assert.match(diff, /\+<main>Combined three tasks<\/main>/);
  assert.match(diff, /\+Independent second task/, 'the task after the conflict must be merged too');
  await continued.getByRole('checkbox', { name: 'Проверил итоговый SHA пакета' }).check();
  await continued.getByRole('button', { name: 'Подтвердить ревью пакета', exact: true }).click();
  await continued.getByText(/Ревью пакета сохранено/).waitFor();
  assert.equal(git('rev-parse', 'refs/heads/main').toString().trim(), targetBefore);
  assert.equal(await readFile(join(primary, 'index.html'), 'utf8'), '<div>Before</div>\n');
  assert.equal(await readFile(join(branch, 'index.html'), 'utf8'), '<main>Third task</main>\n');
}

async function bridgeScenario(host, address) {
  const branch = join(scratch, 'bridge-task');
  git('worktree', 'add', '-qb', 'task/bridge', branch);
  await writeFile(join(branch, 'index.html'), '<main>Local change</main>\n');
  worker = await launchDesktop(root, workerDirectory, 'bridge-worker');
  const peer = worker.page;
  await click(host, 'Командное подключение');
  await host.getByLabel('Порт Host', { exact: true }).fill('0');
  await click(host, 'Запустить Host');
  const url = host.getByTestId('host-endpoint');
  await url.waitFor();
  const cert = await host.getByTestId('host-certificate').inputValue();
  await host.getByRole('combobox', { name: /^Роль приглашения/ }).selectOption('developer');
  await click(host, 'Выдать приглашение');
  const invitation = host.getByTestId('invitation-token');
  await invitation.waitFor();

  await click(peer, 'Командное подключение');
  await peer.getByLabel('HTTPS-адрес', { exact: true }).fill(await url.innerText());
  await peer.getByRole('textbox', { name: /^Доверенный PEM сертификат/ }).fill(cert);
  await peer.getByLabel('Код для входа', { exact: true }).fill(await invitation.inputValue());
  await peer.getByLabel('Ваше имя', { exact: true }).fill('Bridge developer');
  await peer.getByRole('checkbox', { name: /Проверил PEM/ }).check();
  await click(peer, 'Подключиться защищённо');
  await peer.getByText('Подключено.', { exact: true }).waitFor();

  await click(host, 'Kanban');
  await click(host, 'Новая задача');
  await host.getByLabel('Название задачи', { exact: true }).fill('Bridge notes');
  await host.getByLabel('Описание задачи', { exact: true }).fill('HOST_SCOPED_TASK_FIXTURE');
  await host.getByRole('textbox', { name: /^Критерии готовности/ }).fill('Show new root element');
  await host.getByRole('combobox', { name: /^Исполнитель/ }).selectOption({ label: 'Bridge developer' });
  await click(host, 'Создать задачу');
  const move = host.getByRole('combobox', { name: /^Переместить в/ });
  await move.selectOption('planning');
  await host.getByRole('region', { name: 'Planning', exact: true }).getByRole('button', { name: 'Bridge notes' }).waitFor();
  await move.selectOption('ready');
  await host.getByRole('region', { name: 'Ready', exact: true }).getByRole('button', { name: 'Bridge notes' }).waitFor();

  await click(peer, 'Работа');
  await peer.getByRole('button', { name: /^Bridge notes/ }).evaluate((element) => element.click());
  await peer.getByLabel('Папка Git worktree', { exact: true }).fill(branch);
  await click(peer, 'Привязать');
  await peer.getByText(/Отдельный worktree/).waitFor();
  await peer.getByLabel('Модель OpenCode', { exact: true }).fill('studio/test-model');
  await peer.getByLabel('Базовый URL совместимого API', { exact: true }).fill(`${address}/v1`);
  await click(peer, 'Мост');
  await peer.getByText('Мост подключён', { exact: true }).waitFor();
  await click(peer, 'Взять задачу через мост');
  await peer.locator('.dev-bridge pre').filter({ hasText: /HOST_SCOPED_TASK_FIXTURE/ }).waitFor();
  await peer.getByText('Подключить другой ИИ через MCP', { exact: true }).evaluate((element) => element.click());
  await click(peer, 'Получить конфигурацию MCP');
  const config = peer.getByRole('textbox', { name: 'Конфигурация MCP' });
  await config.waitFor();
  assert.match(await config.inputValue(), /\[mcp_servers\.local_ai_studio\]/);
  await peer.getByRole('combobox', { name: /^Клиент MCP/ }).selectOption('vscode');
  const launch = JSON.parse(await config.inputValue()).servers.local_ai_studio;
  assert.equal(launch.type, 'stdio');
  assert.equal(launch.args[0], '--lasp-mcp');
  assert.equal(launch.args.length, 5);
  assert.doesNotMatch(await config.inputValue(), /HOST_SCOPED_TASK_FIXTURE|studio-local-fixture-only/);
  await checkMcp(launch, async () => {
    await click(peer, 'Отменить попытку');
    await peer.getByText('Попытка отменена.', { exact: true }).waitFor();
  });
  await click(peer, 'Взять задачу через мост');
  await peer.locator('.dev-bridge pre').filter({ hasText: /HOST_SCOPED_TASK_FIXTURE/ }).waitFor();
  await click(peer, 'Открыть OpenCode');
  await peer.getByLabel('Запрос агенту', { exact: true }).fill('EDIT_STUDIO_FIXTURE: замени содержимое main в index.html.');
  await peer.getByLabel('Ключ на один запуск', { exact: true }).fill(fixtureKey);
  await peer.getByRole('checkbox', { name: /^Доверяю папке/ }).check();
  await click(peer, 'Отправить ↑');
  await peer.getByRole('log', { name: 'Лента OpenCode' }).getByText('OpenCode завершил запрос.', { exact: true }).waitFor({ timeout: 45000 });
  assert(records.some(({ authorized, body }) => authorized && JSON.stringify(body.messages).includes('HOST_SCOPED_TASK_FIXTURE')));
  assert.equal(await readFile(join(branch, 'index.html'), 'utf8'), '<main>Edited by OpenCode</main>\n');
  git('-C', branch, '-c', 'user.name=Studio Smoke', '-c', 'user.email=studio@example.test', 'commit', '-qm', 'Bridge result', '--', 'index.html');
  const head = git('-C', branch, 'rev-parse', 'HEAD').toString().trim();

  await click(peer, 'Мост');
  await peer.getByText('Передать результат в комнату', { exact: true }).click();
  await click(peer, 'Показать diff коммита');
  await peer.locator('.dev-bridge pre').filter({ hasText: /\+<main>Edited by OpenCode/ }).waitFor();
  await peer.getByRole('textbox', { name: /^Отчёт о работе/ }).fill('Edited index.html with OpenCode');
  assert.equal(await button(peer, 'Отправить результат').isDisabled(), true);
  await peer.getByRole('checkbox', { name: /^Передать отчёт/ }).check();
  await click(peer, 'Отправить результат');
  await peer.getByText('Результат отправлен на проверку.', { exact: true }).waitFor();

  await click(host, 'Работа');
  await host.getByRole('button', { name: /^Bridge notes/ }).evaluate((element) => element.click());
  await click(host, 'Мост');
  await click(host, 'Обновить результаты');
  await host.getByText('Edited index.html with OpenCode', { exact: true }).waitFor();
  await host.getByText(`task/bridge · ${head}`, { exact: true }).waitFor();
  await host.getByText('Полученный Git diff', { exact: true }).click();
  await host.locator('.dev-bridge pre').filter({ hasText: /\+<main>Edited by OpenCode/ }).waitFor();
  const targetBefore = git('rev-parse', 'refs/heads/main').toString().trim();
  await click(host, 'Интеграция');
  await host.getByRole('combobox', { name: /^Отправка задачи/ }).locator('option').filter({ hasText: 'task/bridge' }).waitFor({ state: 'attached' });
  await host.getByLabel('Корень Git у Host', { exact: true }).fill(primary);
  await host.getByRole('checkbox', { name: 'Разрешаю прочитать этот локальный репозиторий' }).check();
  await click(host, 'Подготовить интеграционный коммит');
  const integration = host.getByRole('region', { name: 'Git-интеграция' });
  await integration.getByText(/^Интеграционный коммит · main ·/).waitFor();
  await integration.getByRole('checkbox', { name: 'Проверил изменения этого SHA' }).check();
  await click(host, 'Подтвердить ревью');
  await integration.getByText(/Ревью сохранено/).waitFor();
  assert.equal(git('rev-parse', 'refs/heads/main').toString().trim(), targetBefore);
  await batchScenario(host, peer, targetBefore);
  // Advance only the test fixture target, then verify the earlier approval is historical.
  await writeFile(join(primary, 'index.html'), '<main>Host conflict</main>\n');
  git('add', '--', 'index.html');
  git('-c', 'user.name=Studio Smoke', '-c', 'user.email=studio@example.test', 'commit', '-qm', 'Conflicting target fixture');
  const advancedTarget = git('rev-parse', 'refs/heads/main').toString().trim();
  await click(host, 'Обновить отправки и проверки');
  await integration.getByText(/Историческое ревью/).waitFor();
  assert.equal(await button(host, 'Подтвердить ревью').isDisabled(), true);
  await host.getByLabel('Корень Git у Host', { exact: true }).fill(primary);
  await host.getByRole('checkbox', { name: 'Разрешаю прочитать этот локальный репозиторий' }).check();
  await click(host, 'Подготовить интеграционный коммит');
  await integration.getByText(/^Конфликт · main ·/).waitFor();
  await integration.getByRole('listitem').filter({ hasText: /^index\.html$/ }).waitFor();
  assert.equal(git('rev-parse', 'refs/heads/main').toString().trim(), advancedTarget);

  await desktop.close();
  desktop = await launchDesktop(root, scratch, 'work-webview-restored');
  host = desktop.page;
  await host.getByRole('button', { name: /^Bridge notes/ }).evaluate((element) => element.click());
  await click(host, 'Интеграция');
  await host.getByText(/^Конфликт · main ·/).waitFor();
  await host.getByText(/^Интеграционный коммит · main ·/).waitFor();
  assert.equal(git('rev-parse', 'refs/heads/main').toString().trim(), advancedTarget);
  await host.getByText('Несколько задач', { exact: true }).click();
  const batches = host.getByRole('region', { name: 'Пакетная интеграция' });
  await batches.getByText(/^Общий кандидат · 2 задачи ·/).waitFor();
  await batches.getByText(/^Общий кандидат · 3 задачи ·/).waitFor();
  await batches.getByText(/^Конфликт пакета · 3 задачи ·/).waitFor();
  await batches.getByText('Пакет устарел: изменились входные данные.', { exact: true }).first().waitFor();
  await batches.getByText(/Историческое ревью пакета/).first().waitFor();
  assert.equal(await batches.getByRole('button', { name: 'Подтвердить ревью пакета', exact: true }).first().isDisabled(), true);
  await host.getByText('Несколько задач', { exact: true }).click();
  await click(host, 'Открыть редактор конфликтов');
  const resolution = host.getByRole('textbox', { name: 'Решение для index.html', exact: true });
  await resolution.waitFor();
  assert.match(await resolution.inputValue(), /<<<<<<< /);
  const approveResolution = host.getByRole('checkbox', { name: /^Проверил решение; создать новый кандидат/ });
  await approveResolution.check();
  await click(host, 'Создать кандидат из решения');
  await host.getByRole('alert').filter({ hasText: /В решении остались маркеры конфликта/ }).waitFor();
  await resolution.fill('<main>Host and OpenCode resolved</main>\n');
  await approveResolution.check();
  await click(host, 'Создать кандидат из решения');
  await host.getByText(/^Решение конфликта /).waitFor();
  await host.getByRole('checkbox', { name: 'Проверил изменения этого SHA', exact: true }).check();
  await click(host, 'Подтвердить ревью');
  await host.getByText(/Ревью сохранено/).first().waitFor();
  assert.equal(git('rev-parse', 'refs/heads/main').toString().trim(), advancedTarget);
  assert.equal(await readFile(join(primary, 'index.html'), 'utf8'), '<main>Host conflict</main>\n');
  assert.equal(await readFile(join(branch, 'index.html'), 'utf8'), '<main>Edited by OpenCode</main>\n');
  await click(host, 'Kanban');
  await host.getByRole('region', { name: 'Ready', exact: true }).getByRole('button', { name: 'Bridge notes' }).waitFor();
  assert.deepEqual(worker.errors, []);
}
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
  await feed.locator('.dev-feed-item.is-text').filter({ hasText: modelReply }).waitFor({ state: 'attached', timeout: 45000 });
  await feed.getByText('OpenCode завершил запрос.', { exact: true }).waitFor();
  assert(records.some(({ authorized, body }) => authorized && JSON.stringify(body.messages).includes('LOGIN_CONTRACT_FIXTURE')));
  assert(records.every(({ body }) => !JSON.stringify(body.messages).includes(fixtureKey)));
  assert.equal(await readFile(join(worktree, 'index.html'), 'utf8'), '<main>Local change</main>\n');
  await page.getByLabel('Запрос агенту', { exact: true }).fill('EDIT_STUDIO_FIXTURE: замени содержимое main в index.html.');
  await page.getByLabel('Ключ на один запуск', { exact: true }).fill(fixtureKey);
  await page.getByRole('checkbox', { name: /^Доверяю папке/ }).check();
  await page.getByRole('button', { name: /^Отправить ↑/ }).evaluate((node) => node.click());
  await feed.locator('.dev-feed-item.is-text').filter({ hasText: editReply }).waitFor({ state: 'attached', timeout: 45000 });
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
  await bridgeScenario(page, address);
  assert.deepEqual(desktop.errors, []);
  console.log('PASS: OpenCode, Preview, LASP/MCP; batch conflict resolution continued the third task, reset review, persisted history and preserved main/worktrees.');
} catch (error) {
  console.error('Local provider request count:', records.length);
  if (desktop) console.error('Desktop notices:', await desktop.page.locator('.dev-error').allTextContents());
  if (desktop) console.error('OpenCode feed:', await desktop.page.locator('.dev-feed').allTextContents());
  throw error;
} finally {
  await worker?.close();
  await desktop?.close();
  const forget = (target) => spawnSync('cmdkey.exe', [`/delete:${target}`], { windowsHide: true, stdio: 'ignore' });
  try {
    const connections = JSON.parse(await readFile(join(workerDirectory, 'data', 'connections.json'), 'utf8'));
    for (const { id } of connections) forget(`${id}.local-ai-studio-session`);
  } catch { /* No test connection created. */ }
  try {
    const identity = JSON.parse(await readFile(join(scratch, 'data', 'host-certificate.json'), 'utf8'));
    forget(`${identity.key_id}.local-ai-studio-host`);
  } catch { /* No test Host created. */ }
  fixture.closeAllConnections();
  await new Promise((resolve) => fixture.close(resolve));
  await rm(scratch, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
}
