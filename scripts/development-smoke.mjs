import assert from 'node:assert/strict';
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { mkdir, mkdtemp, readdir, readFile, rm, writeFile } from 'node:fs/promises';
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
const publishTarget = join(scratch, 'publication.git');
const racingTarget = join(scratch, 'competing-publication.git');
await mkdir(primary);
const git = (...args) => execFileSync('git', args, { cwd: primary, stdio: 'pipe', windowsHide: true });
git('init', '-q', '-b', 'main');
git('config', 'core.autocrlf', 'false');
await writeFile(join(primary, 'index.html'), '<div>Before</div>\n');
await writeFile(join(primary, 'contract.json'), '{"marker":"LOGIN_CONTRACT_FIXTURE"}');
const workspace = { name: 'las-check-fixture', workspaces: ['packages/*'] };
await writeFile(join(primary, 'package.json'), JSON.stringify({ ...workspace, private: true, scripts: {
  preinstall: 'node -e "process.exit(19)"', test: 'node test.js', build: 'node build.js',
} }));
await writeFile(join(primary, 'package-lock.json'), JSON.stringify({ name: workspace.name, lockfileVersion: 3, packages: {
  '': workspace, 'node_modules/las-fixture-dep': { resolved: 'packages/dep', link: true }, 'packages/dep': { name: 'las-fixture-dep', version: '1.0.0' },
} }));
await mkdir(join(primary, 'packages', 'dep'), { recursive: true });
await writeFile(join(primary, 'packages', 'dep', 'package.json'), '{"name":"las-fixture-dep","version":"1.0.0","main":"index.js"}');
await writeFile(join(primary, 'packages', 'dep', 'index.js'), 'module.exports = 42;\n');
await writeFile(join(primary, 'check-mode.sh'), '#!/bin/sh\nprintf mode-ok\n');
await writeFile(join(primary, 'checks.bin'), Buffer.from([0, 255, 127, 10]));
await writeFile(join(primary, 'test.js'), `
const assert = require('node:assert/strict');
const fs = require('node:fs');
if (fs.readFileSync('index.html', 'utf8').includes('Combined three tasks')) {
  console.error('LAS_CONTAINER_EXPECTED_FAILURE');
  process.exit(7);
}
assert.equal(require('las-fixture-dep'), 42);
assert.deepEqual([...fs.readFileSync('checks.bin')], [0, 255, 127, 10]);
assert.equal(require('node:child_process').execFileSync('./check-mode.sh', { encoding: 'utf8' }), 'mode-ok');
assert.equal(fs.existsSync('host-uncommitted.txt'), false);
fs.writeFileSync('only-in-test', 'discard after test');
console.log('LAS_CONTAINER_TEST_OK');
`);
await writeFile(join(primary, 'build.js'), `
const assert = require('node:assert/strict');
assert.equal(require('las-fixture-dep'), 42);
assert.equal(require('node:fs').existsSync('only-in-test'), false);
console.log('LAS_CONTAINER_BUILD_OK');
`);
git('add', '--all');
git('update-index', '--chmod=+x', 'check-mode.sh');
git('-c', 'user.name=Studio Smoke', '-c', 'user.email=studio@example.test', 'commit', '-qm', 'Fixture');
if (process.env.LAS_EXECUTION_TEST_IMAGE) {
  for (const destination of [publishTarget, racingTarget]) git('clone', '--bare', '--no-hardlinks', '--', primary, destination);
}
git('worktree', 'add', '-qb', 'task/login', worktree);
await writeFile(join(worktree, 'index.html'), '<main>Local change</main>\n');

const fixtureKey = 'studio-local-fixture-only';
const reviewProfile = randomUUID();
const reviewEnv = { LAS_TEST_AI_PROFILE: reviewProfile };
const reviewRequests = [];
const modelReply = 'OpenCode вернул ответ от локального тестового провайдера.';
const editReply = 'OpenCode обработал проверочную правку.';
const records = [];
const parallelWaiters = [];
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
  const reviewPrompt = body.messages.find((message) => typeof message.content === 'string' && message.content.startsWith('Integration Reviewer:'))?.content;
  if (reviewPrompt) {
    const valid = req.headers.authorization === `Bearer ${fixtureKey}`;
    reviewRequests.push({ valid, prompt: reviewPrompt });
    // A finding beyond the checked blob must not create a durable review or an automatic retry.
    const content = JSON.stringify({
      summary: 'Ревью тестового изменения', findings: [{ severity: reviewRequests.length <= 2 ? 'high' : 'medium', file: 'index.html', side: 'new', line: reviewRequests.length === 1 ? 999 : 1,
        description: 'Замечание тестового провайдера', reason: 'Тест структуры результата', suggested_fix: 'Уточнить проверку' }],
    });
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(JSON.stringify({ model: 'studio/test-reviewer', choices: [{ message: { role: 'assistant', content }, finish_reason: 'stop' }], usage: { prompt_tokens: 150, completion_tokens: 50, total_tokens: 200 } }));
    return;
  }
  records.push({ authorized: req.headers.authorization === `Bearer ${fixtureKey}`, body });
  const edit = JSON.stringify(body.messages).includes('EDIT_STUDIO_FIXTURE');
  const hasToolReply = body.messages.some((message) => message.role === 'tool');
  const editTool = body.tools?.find((tool) => tool.function?.name === 'edit');
  if (!body.stream) {
    res.writeHead(200, { 'content-type': 'application/json' });
    res.end(JSON.stringify({ id: 'fixture', object: 'chat.completion', model: 'test-model', choices: [{ index: 0, message: { role: 'assistant', content: modelReply }, finish_reason: 'stop' }], usage: { prompt_tokens: 5, completion_tokens: 10, total_tokens: 15 } }));
    return;
  }
  if (JSON.stringify(body.messages).includes('PARALLEL_STUDIO_FIXTURE')) {
    res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-cache' });
    parallelWaiters.push(res);
    if (parallelWaiters.length === 2) {
      for (const reply of parallelWaiters.splice(0)) {
        reply.write(`data: ${JSON.stringify({ id: 'parallel', object: 'chat.completion.chunk', model: 'test-model', choices: [{ index: 0, delta: { role: 'assistant', content: 'Parallel fixture completed.' }, finish_reason: null }] })}\n\n`);
        reply.end(`data: ${JSON.stringify({ id: 'parallel', object: 'chat.completion.chunk', model: 'test-model', choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] })}\n\ndata: [DONE]\n\n`);
      }
    }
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

async function publishBatch(region, panel, scope) {
  const destination = panel.getByRole('textbox', { name: 'Путь к локальному bare-репозиторию', exact: true });
  const preview = button(panel, 'Подготовить обновление ветки');
  const publish = button(panel, 'Обновить целевую ветку');
  const confirmation = panel.getByRole('textbox', { name: 'Подтвердите полный новый SHA', exact: true });
  await destination.fill(racingTarget);
  await preview.click();
  await panel.getByRole('alert').filter({ hasText: 'Сначала сохраните человеческое ревью этого точного SHA.' }).waitFor();
  await region.getByRole('checkbox', { name: 'Проверил итоговый SHA пакета' }).check();
  await button(region, 'Подтвердить ревью пакета').click();
  await region.getByText(/Ревью пакета сохранено/).waitFor();
  await preview.click();
  await confirmation.waitFor();
  const shown = await panel.getByLabel('Новый SHA целевой ветки').textContent();
  assert.equal(shown, scope.candidate_sha);
  assert.equal(await publish.isDisabled(), true);
  await confirmation.fill(scope.target_sha);
  assert.equal(await publish.isDisabled(), true);
  const competing = git('-C', racingTarget, '-c', 'user.name=Studio Smoke', '-c', 'user.email=studio@example.test',
    'commit-tree', `${scope.target_sha}^{tree}`, '-p', scope.target_sha, '-m', 'Competing publication fixture').toString().trim();
  git('-C', racingTarget, 'update-ref', 'refs/heads/main', competing, scope.target_sha);
  await confirmation.fill(shown);
  await publish.click();
  await panel.getByRole('alert').filter({ hasText: /Целевая ветка сдвинулась/ }).waitFor();
  assert.equal(git('-C', racingTarget, 'rev-parse', 'refs/heads/main').toString().trim(), competing);
  await destination.fill(publishTarget);
  await preview.click();
  await confirmation.fill(shown);
  await publish.click();
  const applied = panel.getByText('Целевая ветка обновлена', { exact: true });
  await applied.or(panel.getByRole('alert')).waitFor();
  assert.equal(await applied.count(), 1, await panel.getByRole('alert').allTextContents());
  assert.equal(git('-C', publishTarget, 'rev-parse', 'refs/heads/main').toString().trim(), shown);
  assert.equal(git('rev-parse', 'refs/heads/main').toString().trim(), scope.target_sha);
  const artifacts = join(root, '.local', 'smoke');
  await mkdir(artifacts, { recursive: true });
  await panel.screenshot({ path: join(artifacts, 'target-publication.png') });
}

async function prepareCheckPlan(region, expectFailure = false, verifyPublication = false) {
  await region.getByText('План проверок и снимок SHA', { exact: true }).evaluate((element) => element.click());
  const panel = region.getByRole('region', { name: 'Подготовка проверок SHA' });
  const image = panel.getByRole('textbox', { name: 'Image ID для плана', exact: true });
  const approve = panel.getByRole('checkbox', { name: /^Проверил коммит; разрешаю сохранить/ });
  const prepare = panel.getByRole('button', { name: 'Подготовить снимок и план', exact: true });
  await image.fill('node:latest');
  await approve.check();
  assert.equal(await prepare.isDisabled(), true);
  await image.fill(process.env.LAS_EXECUTION_TEST_IMAGE || `sha256:${'0'.repeat(64)}`);
  await approve.check();
  await prepare.evaluate((element) => element.click());
  await panel.getByText('Подготовлен план проверок', { exact: true }).waitFor();
  await panel.getByText('npm --offline run build', { exact: true }).waitFor();
  await panel.getByText('Результат проверок не разрешает публикацию target.', { exact: true }).waitFor();
  await panel.getByText('Manifest файлов', { exact: true }).click();
  await panel.getByRole('listitem').filter({ hasText: /^package\.json ·/ }).waitFor();
  assert.equal(await panel.getByRole('listitem').filter({ hasText: /^host-uncommitted\.txt ·/ }).count(), 0);
  if (process.env.LAS_EXECUTION_TEST_IMAGE) {
    await panel.getByText('Контейнерный запуск', { exact: true }).evaluate((element) => element.click());
    const runner = panel.getByRole('region', { name: 'Контейнерные проверки SHA' });
    const start = button(runner, 'Запустить проверки в Docker');
    assert.equal(await start.isDisabled(), true);
    await runner.getByRole('checkbox', { name: /^Доверяю образу и разрешаю выполнить/ }).check();
    await start.evaluate((element) => element.click());
    const report = runner.getByRole('article');
    await report.waitFor({ timeout: 90000 });
    await report.getByText('Контейнеры удалены или не создавались.', { exact: true }).waitFor();
    const reviewCount = reviewRequests.length;
    await report.getByText('AI-ревью', { exact: true }).evaluate((element) => element.click());
    const review = report.getByRole('region', { name: 'AI-ревью проверенного SHA' });
    const preview = button(review, 'Подготовить запрос AI-ревью');
    if (expectFailure) {
      assert.match(await report.textContent(), /Контейнерные проверки не пройдены/);
      await report.getByText(/^test · exit 7/).click();
      await report.getByText(/LAS_CONTAINER_EXPECTED_FAILURE/).waitFor();
      assert.equal(await report.locator('summary').filter({ hasText: /^build ·/ }).count(), 0);
      assert.equal(await preview.isDisabled(), true);
      assert.equal(reviewRequests.length, reviewCount, 'a failed mandatory check must not reach the provider');
    } else {
      assert.match(await report.textContent(), /Контейнерные проверки пройдены/);
      await report.getByText(/^test · exit 0/).click();
      await report.getByText(/^build · exit 0/).click();
      await report.getByText(/LAS_CONTAINER_TEST_OK/).waitFor();
      await report.getByText(/LAS_CONTAINER_BUILD_OK/).waitFor();
      await preview.click();
      const prompt = review.getByLabel('Точный запрос AI-ревью');
      await prompt.waitFor();
      const shown = await prompt.textContent();
      const scope = JSON.parse(shown.split('\nScope (JSON): ')[1]);
      assert.match(scope.diff, /index\.html/);
      assert.deepEqual(scope.mandatory_checks.checks.map(({ command, exit }) => [command.at(-1), exit]), [['test', 0], ['build', 0]]);
      for (const excluded of ['LAS_CONTAINER_TEST_OK', 'LAS_CONTAINER_BUILD_OK', fixtureKey, 'host-uncommitted.txt']) {
        assert.equal(shown.includes(excluded), false);
      }
      const confirm = review.getByRole('checkbox', { name: /^Проверил запрос, разрешаю отправку/ });
      const send = button(review, 'Запустить AI-ревью');
      assert.equal(await send.isDisabled(), true);
      assert.equal(reviewRequests.length, reviewCount, 'preview must not contact the provider');
      await confirm.check();
      await send.click();
      if (reviewCount === 0) {
        await review.getByRole('alert').filter({ hasText: /Модель вернула неверный формат/ }).waitFor();
        assert.equal(reviewRequests.length, 1);
        assert.equal(await send.isDisabled(), true);
        await confirm.check();
        await send.click();
      }
      const outcome = review.getByText(verifyPublication ? 'AI-ревью: блокирующих замечаний нет' : 'AI-ревью: есть блокирующие замечания', { exact: true });
      await outcome.or(review.getByRole('alert')).waitFor();
      assert.equal(await outcome.count(), 1, await review.getByRole('alert').allTextContents());
      await review.getByText('Замечание тестового провайдера', { exact: true }).waitFor();
      assert.equal(reviewRequests.at(-1).prompt, shown);
      assert.ok(reviewRequests.at(-1).valid);
      await review.getByText('Обновление целевой ветки', { exact: true }).evaluate((element) => element.click());
      const publication = review.getByRole('region', { name: 'Обновление целевой ветки Git' });
      if (verifyPublication) await publishBatch(region, publication, scope);
      else assert.equal(await button(publication, 'Подготовить обновление ветки').isDisabled(), true);
      const artifacts = join(root, '.local', 'smoke');
      await mkdir(artifacts, { recursive: true });
      await runner.screenshot({ path: join(artifacts, 'execution-runner.png') });
      await review.screenshot({ path: join(artifacts, 'integration-review.png') });
    }
  }
  await region.getByText('План проверок и снимок SHA', { exact: true }).evaluate((element) => element.click());
}

async function parallelScenario(page, address) {
  const paths = [];
  for (const index of [1, 2]) {
    const path = join(scratch, `parallel-${index}`); paths.push(path);
    git('worktree', 'add', '-qb', `task/parallel-${index}`, path);
    await click(page, 'Kanban'); await click(page, 'Новая задача');
    await page.getByLabel('Название задачи', { exact: true }).fill(`Parallel task ${index}`);
    await click(page, 'Создать задачу');
    await page.getByRole('button', { name: `Parallel task ${index}`, exact: true }).waitFor();
  }
  await click(page, 'Работа');
  await page.getByRole('button', { name: /^Parallel task 1/ }).evaluate((element) => element.click());
  await page.getByLabel('Папка Git worktree', { exact: true }).fill(paths[0]); await click(page, 'Привязать');
  await page.getByText(/Отдельный worktree/).waitFor();
  await page.getByRole('button', { name: /^Parallel task 2/ }).evaluate((element) => element.click());
  await page.getByLabel('Папка Git worktree', { exact: true }).fill(paths[0]); await click(page, 'Привязать');
  await page.getByRole('alert').filter({ hasText: 'Эта папка уже привязана к задаче' }).waitFor();
  await page.getByLabel('Папка Git worktree', { exact: true }).fill(paths[1]); await click(page, 'Привязать');
  await page.getByText(/Отдельный worktree/).waitFor();
  for (const index of [1, 2]) {
    await page.getByRole('button', { name: new RegExp(`^Parallel task ${index}`) }).evaluate((element) => element.click());
    await page.getByLabel('Модель OpenCode', { exact: true }).fill('studio/test-model');
    await page.getByLabel('Базовый URL совместимого API', { exact: true }).fill(`${address}/v1`);
    await page.getByLabel('Запрос агенту', { exact: true }).fill('PARALLEL_STUDIO_FIXTURE: return the parallel fixture response without edits.');
    await page.getByLabel('Ключ на один запуск', { exact: true }).fill(fixtureKey);
    await page.getByRole('checkbox', { name: /^Доверяю папке/ }).check();
    await click(page, 'Отправить ↑');
  }
  const feed = page.getByRole('log', { name: 'Лента OpenCode' });
  await feed.getByText('OpenCode завершил запрос.', { exact: true }).waitFor({ timeout: 45000 });
  await feed.locator('.dev-feed-item.is-text').filter({ hasText: 'Parallel fixture completed.' }).waitFor();
  await page.getByRole('button', { name: /^Parallel task 1/ }).evaluate((element) => element.click());
  await feed.getByText('OpenCode завершил запрос.', { exact: true }).waitFor({ timeout: 45000 });
  await feed.locator('.dev-feed-item.is-text').filter({ hasText: 'Parallel fixture completed.' }).waitFor();
  await click(page, 'Отвязать worktree');
  await page.getByRole('button', { name: 'Отвязать worktree', exact: true }).waitFor({ state: 'hidden' });
  assert.equal(parallelWaiters.length, 0);
}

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
  const batch = batches.locator(':scope > details').filter({ hasText: /^Общий кандидат · 2 задачи ·/ });
  if (!process.env.LAS_EXECUTION_TEST_IMAGE) {
    await batch.getByRole('checkbox', { name: 'Проверил итоговый SHA пакета' }).check();
    await button(batch, 'Подтвердить ревью пакета').click();
    await batch.getByText(/Ревью пакета сохранено/).waitFor();
  }
  await prepareCheckPlan(batch, false, true);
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
  if (process.env.LAS_EXECUTION_TEST_IMAGE) await prepareCheckPlan(continued, true);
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
  git('-C', branch, '-c', 'user.name=Studio Smoke', '-c', 'user.email=studio@example.test', 'commit', '-qm', 'Clean starting worktree', '--', 'index.html');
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
  // The fixture saved its initial local edit as a task commit to meet the clean-run policy.
  // Submit the complete task range from the unchanged target, not just its last agent edit.
  await peer.getByRole('textbox', { name: /^Базовый SHA/ }).fill(git('rev-parse', 'refs/heads/main').toString().trim());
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
  await host.getByText('Окружение проверок', { exact: true }).evaluate((element) => element.click());
  const execution = host.getByRole('region', { name: 'Окружение проверок' });
  await execution.getByRole('button', { name: 'Проверить Docker engine', exact: true }).click();
  await execution.getByRole('status').waitFor({ timeout: 15000 });
  assert.equal(await execution.getByRole('button', { name: 'Запустить пробу ограничений', exact: true }).isDisabled(), true);
  const image = execution.getByRole('textbox', { name: 'Локальный Node image ID', exact: true });
  const confirmProbe = execution.getByRole('checkbox', { name: /^Доверяю локальному образу/ });
  await image.fill('node:latest');
  await confirmProbe.check();
  assert.equal(await execution.getByRole('button', { name: 'Запустить пробу ограничений', exact: true }).isDisabled(), true);
  // Deliberately nonexistent immutable ID: this tests fail-closed without running an image.
  await image.fill(`sha256:${'0'.repeat(64)}`);
  await confirmProbe.check();
  await execution.getByRole('button', { name: 'Запустить пробу ограничений', exact: true }).evaluate((element) => element.click());
  await execution.getByText('Проба не пройдена', { exact: true }).waitFor({ timeout: 25000 });
  await execution.getByText('Удаление пробного контейнера подтверждено или контейнер не создавался.', { exact: true }).waitFor();
  if (process.env.LAS_EXECUTION_TEST_IMAGE) {
    assert.match(process.env.LAS_EXECUTION_TEST_IMAGE, /^sha256:[0-9a-f]{64}$/);
    // Explicit opt-in only. Image must already exist locally; no pull in this smoke.
    await image.fill(process.env.LAS_EXECUTION_TEST_IMAGE);
    await confirmProbe.check();
    await execution.getByRole('button', { name: 'Запустить пробу ограничений', exact: true }).evaluate((element) => element.click());
    const report = execution.getByRole('article').filter({ hasText: process.env.LAS_EXECUTION_TEST_IMAGE });
    await report.waitFor({ timeout: 30000 });
    assert.match(await report.innerText(), /Пройдена только синтетическая проба/);
    const results = await report.getByRole('listitem').allTextContents();
    assert.equal(results.length, 13);
    assert(results.every((result) => result.startsWith('✓')));
    await report.getByText('Удаление пробного контейнера подтверждено или контейнер не создавался.', { exact: true }).waitFor();
    const artifacts = join(root, '.local', 'smoke');
    await mkdir(artifacts, { recursive: true });
    await execution.screenshot({ path: join(artifacts, 'execution-probe.png') });
  }
  await execution.getByText('Для запуска тестов и сборки откройте план проверок конкретного SHA.', { exact: true }).waitFor();
  await host.getByText('Окружение проверок', { exact: true }).evaluate((element) => element.click());
  await host.getByLabel('Корень Git у Host', { exact: true }).fill(primary);
  await host.getByRole('checkbox', { name: 'Разрешаю прочитать этот локальный репозиторий' }).check();
  await click(host, 'Подготовить интеграционный коммит');
  const integration = host.getByRole('region', { name: 'Git-интеграция' });
  await integration.getByText(/^Интеграционный коммит · main ·/).waitFor();
  await writeFile(join(primary, 'host-uncommitted.txt'), 'Never include working copy text in snapshots\n');
  const initialCandidate = integration.locator(':scope > details').filter({ hasText: /^Интеграционный коммит · main ·/ });
  await prepareCheckPlan(initialCandidate);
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
  await integration.getByText('План проверок и снимок SHA', { exact: true }).evaluate((element) => element.click());
  await integration.getByText('План устарел: входы кандидата изменились.', { exact: true }).waitFor();
  await integration.getByText('План проверок и снимок SHA', { exact: true }).evaluate((element) => element.click());
  assert.equal(await button(host, 'Подтвердить ревью').isDisabled(), true);
  await host.getByLabel('Корень Git у Host', { exact: true }).fill(primary);
  await host.getByRole('checkbox', { name: 'Разрешаю прочитать этот локальный репозиторий' }).check();
  await click(host, 'Подготовить интеграционный коммит');
  await integration.getByText(/^Конфликт · main ·/).waitFor();
  await integration.getByRole('listitem').filter({ hasText: /^index\.html$/ }).waitFor();
  assert.equal(git('rev-parse', 'refs/heads/main').toString().trim(), advancedTarget);

  await desktop.close();
  if (process.env.LAS_EXECUTION_TEST_IMAGE) {
    // Keep the durable intent/checkpoint and committed Git ref. Simulate a process
    // interrupted before the result write on this test's private data directory.
    const plans = join(scratch, 'data', 'execution-plans');
    const results = (await readdir(plans, { recursive: true })).filter((path) => /[\\/]publications[\\/][a-f0-9-]+[\\/]result\.json$/.test(path));
    assert.equal(results.length, 1);
    const path = join(plans, results[0]);
    const result = JSON.parse(await readFile(path, 'utf8'));
    assert.equal(result.outcome, 'applied');
    await rm(path);
  }
  desktop = await launchDesktop(root, scratch, 'work-webview-restored', reviewEnv);
  host = desktop.page;
  await host.getByRole('button', { name: /^Bridge notes/ }).evaluate((element) => element.click());
  await click(host, 'Интеграция');
  await host.getByText(/^Конфликт · main ·/).waitFor();
  await host.getByText(/^Интеграционный коммит · main ·/).waitFor();
  const historical = host.getByRole('region', { name: 'Git-интеграция' }).locator(':scope > details').filter({ hasText: /^Интеграционный коммит · main ·/ });
  await historical.locator(':scope > summary').evaluate((element) => element.click());
  await historical.getByText('План проверок и снимок SHA', { exact: true }).evaluate((element) => element.click());
  await historical.getByText('Подготовлен план проверок', { exact: true }).waitFor();
  await historical.getByText('План устарел: входы кандидата изменились.', { exact: true }).waitFor();
  if (process.env.LAS_EXECUTION_TEST_IMAGE) {
    await historical.getByText('Контейнерный запуск', { exact: true }).evaluate((element) => element.click());
    await historical.getByText('Контейнерные проверки пройдены', { exact: true }).waitFor();
    await historical.getByText('Исторический результат: план устарел.', { exact: true }).waitFor();
    assert.equal(await button(historical, 'Запустить проверки в Docker').isDisabled(), true);
    await historical.getByText('AI-ревью', { exact: true }).evaluate((element) => element.click());
    await historical.getByText('Историческое AI-ревью.', { exact: true }).waitFor();
    await historical.getByText('Замечание тестового провайдера', { exact: true }).waitFor();
  }
  await historical.locator(':scope > summary').evaluate((element) => element.click());
  assert.equal(git('rev-parse', 'refs/heads/main').toString().trim(), advancedTarget);
  await host.getByText('Несколько задач', { exact: true }).click();
  const batches = host.getByRole('region', { name: 'Пакетная интеграция' });
  await batches.getByText(/^Общий кандидат · 2 задачи ·/).waitFor();
  await batches.getByText(/^Общий кандидат · 3 задачи ·/).waitFor();
  await batches.getByText(/^Конфликт пакета · 3 задачи ·/).waitFor();
  await batches.getByText('Пакет устарел: изменились входные данные.', { exact: true }).first().waitFor();
  await batches.getByText(/Историческое ревью пакета/).first().waitFor();
  assert.equal(await batches.getByRole('button', { name: 'Подтвердить ревью пакета', exact: true }).first().isDisabled(), true);
  if (process.env.LAS_EXECUTION_TEST_IMAGE) {
    const batch = batches.locator(':scope > details').filter({ hasText: /^Общий кандидат · 2 задачи ·/ });
    await batch.locator(':scope > summary').evaluate((element) => element.click());
    for (const title of ['План проверок и снимок SHA', 'Контейнерный запуск', 'AI-ревью', 'Обновление целевой ветки']) {
      await batch.getByText(title, { exact: true }).evaluate((element) => element.click());
    }
    const panel = batch.getByRole('region', { name: 'Обновление целевой ветки Git' });
    await panel.getByText('Нужно сверить состояние ветки', { exact: true }).waitFor();
    const before = git('-C', publishTarget, 'rev-parse', 'refs/heads/main').toString().trim();
    const reflog = git('-C', publishTarget, 'reflog', 'show', '--format=%H %gs', 'refs/heads/main').toString();
    await button(panel, 'Сверить результат прерванного обновления').click();
    const recovered = panel.getByText('Целевая ветка обновлена', { exact: true });
    await recovered.or(panel.getByRole('alert')).waitFor();
    assert.equal(await recovered.count(), 1, await panel.getByRole('alert').allTextContents());
    assert.equal(git('-C', publishTarget, 'rev-parse', 'refs/heads/main').toString().trim(), before);
    assert.equal(git('-C', publishTarget, 'reflog', 'show', '--format=%H %gs', 'refs/heads/main').toString(), reflog);
    assert.equal(await button(panel, 'Подготовить обновление ветки').isDisabled(), true);
  }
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
  desktop = await launchDesktop(root, scratch, 'work-webview', reviewEnv);
  const page = desktop.page;
  if (process.env.LAS_EXECUTION_TEST_IMAGE) {
    await page.evaluate(({ base_url, api_key }) => window.__TAURI_INTERNALS__.invoke('save_ai_profile', { configuration: {
      profile: { provider: 'compatible', base_url, model: 'studio/test-reviewer' }, api_key, budget: null,
    } }), { base_url: `${address}/v1`, api_key: fixtureKey });
  }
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
  await feed.getByText(/В worktree есть незакоммиченные изменения/).waitFor();
  assert.equal(records.length, 0, 'dirty worktree must not call the provider');
  assert.equal(await readFile(join(worktree, 'index.html'), 'utf8'), '<main>Local change</main>\n');
  git('-C', worktree, '-c', 'user.name=Studio Smoke', '-c', 'user.email=studio@example.test', 'commit', '-qm', 'Clean initial worktree', '--', 'index.html');
  await page.getByLabel('Запрос агенту', { exact: true }).fill('Оцени форму входа. Не меняй файлы.');
  await page.getByLabel('Ключ на один запуск', { exact: true }).fill(fixtureKey);
  await page.getByRole('checkbox', { name: /^Доверяю папке/ }).check();
  await click(page, 'Отправить ↑');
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
  await parallelScenario(page, address);
  await bridgeScenario(page, address);
  assert.deepEqual(desktop.errors, []);
  console.log(`PASS: OpenCode/parallel worktrees, LASP/MCP, Git candidates/conflicts, and SHA-bound source snapshots/check plans for single and batch candidates. ${process.env.LAS_EXECUTION_TEST_IMAGE ? 'Docker test/build, AI review and exact-SHA local bare publication passed.' : 'Docker execution, AI review and target publication skipped.'}`);
} catch (error) {
  console.error('Local provider request count:', records.length);
  console.error('Local reviewer request count:', reviewRequests.length);
  if (desktop) console.error('Desktop notices:', await desktop.page.locator('.dev-error').allTextContents());
  if (desktop) console.error('OpenCode feed:', await desktop.page.locator('.dev-feed').allTextContents());
  throw error;
} finally {
  await worker?.close();
  await desktop?.close();
  const forget = (target) => spawnSync('cmdkey.exe', [`/delete:${target}`], { windowsHide: true, stdio: 'ignore' });
  forget(`test-${reviewProfile}.local-ai-studio-ai`);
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
