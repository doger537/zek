import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { mkdir, mkdtemp, readFile, rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { launchDesktop } from './desktop-harness.mjs';

if (process.platform !== 'win32') throw new Error('This smoke test uses Windows WebView2 and Credential Manager.');

const root = fileURLToPath(new URL('../', import.meta.url));
const scratch = join(process.env.LOCALAPPDATA, 'Temp', 'opencode');
await mkdir(scratch, { recursive: true });
const directory = await mkdtemp(join(scratch, 'las-ai-smoke-'));
const profileId = randomUUID();
const fixtureKey = `smoke-${randomUUID()}`;
const requests = [];
const architecture = { summary: 'A small notes service', stack: ['Rust'], modules: [{ name: 'Notes', purpose: 'Store notes' }], steps: ['Design the storage API'] };
const task = { title: 'Store notes', description: 'Implement notes storage', criteria: 'A saved note can be read', deliverable: 'Notes storage module', priority: 'high', tags: ['backend'], tools: ['rust'], resources: ['sqlite'], depends_on: [] };
const contract = { name: 'Notes API', endpoints: [{ method: 'GET', path: '/notes', description: 'List notes', auth: 'none', request: null, response: { notes: 'array' }, errors: [500] }] };
let invalidPlannerOnce = true;
const server = createServer(async (req, res) => {
  const body = [];
  for await (const chunk of req) body.push(chunk);
  const payload = JSON.parse(Buffer.concat(body).toString());
  requests.push({ url: req.url, method: req.method, authorized: req.headers.authorization === `Bearer ${fixtureKey}`, body: payload });
  const prompt = payload.messages[0].content;
  if (prompt === 'Проверка квоты') {
    res.writeHead(429, { 'content-type': 'application/json' });
    res.end(JSON.stringify({ error: { message: 'PRIVATE_FIXTURE_ERROR_BODY' } }));
    return;
  }
  let content = '<b>Ответ локального тестового API</b>';
  if (prompt.startsWith('Project Architect:')) content = JSON.stringify(architecture);
  if (prompt.startsWith('Task Planner:')) {
    content = invalidPlannerOnce ? '{"tasks":[]}' : JSON.stringify({ tasks: [task, { ...task, title: 'List notes', priority: 'normal', depends_on: [0] }] });
    invalidPlannerOnce = false;
  }
  if (prompt.startsWith('Contract Manager:')) content = JSON.stringify(contract);
  res.writeHead(200, { 'content-type': 'application/json' });
  res.end(JSON.stringify({ model: 'test-model', choices: [{ message: { content }, finish_reason: 'stop' }], usage: { prompt_tokens: 5, completion_tokens: 9, total_tokens: 14 } }));
});
let desktop;
let host;
const hostDirectory = join(directory, 'host');
const hostProfileId = randomUUID();
const button = (page, name) => page.getByRole('button', { name, exact: true });
async function open(profile) {
  desktop = await launchDesktop(root, directory, profile, { LAS_TEST_AI_PROFILE: profileId });
  await desktop.page.getByRole('button', { name: 'AI Gateway', exact: true }).click();
  return desktop.page;
}

async function exercisePool(peer) {
  host = await launchDesktop(root, hostDirectory, 'ai-host', { LAS_TEST_AI_PROFILE: hostProfileId });
  const page = host.page;
  await button(page, 'Локальные комнаты').click();
  await page.getByLabel('Название комнаты', { exact: true }).fill('AI team');
  await page.getByLabel('Имя владельца', { exact: true }).fill('AI Host');
  await button(page, 'Создать комнату').click();
  await page.getByRole('heading', { name: 'AI team', exact: true }).waitFor();
  await button(page, 'Командное подключение').click();
  await page.getByLabel('Порт Host', { exact: true }).fill('0');
  await button(page, 'Запустить Host').click();
  const url = page.getByTestId('host-endpoint');
  await url.waitFor();
  const cert = await page.getByTestId('host-certificate').inputValue();
  await button(page, 'Выдать приглашение').click();
  const invitation = page.getByTestId('invitation-token');
  await invitation.waitFor();

  await button(peer, 'Командное подключение').click();
  await peer.getByLabel('HTTPS-адрес', { exact: true }).fill(await url.innerText());
  await peer.getByRole('textbox', { name: /^Доверенный PEM сертификат/ }).fill(cert);
  await peer.getByLabel('Код для входа', { exact: true }).fill(await invitation.inputValue());
  await peer.getByLabel('Ваше имя', { exact: true }).fill('AI contributor');
  await peer.getByRole('checkbox', { name: /^Проверил PEM/ }).check();
  await button(peer, 'Подключиться защищённо').click();
  await peer.getByText('online', { exact: true }).first().waitFor();

  await button(peer, 'AI Gateway').click();
  await peer.getByRole('checkbox', { name: 'Ограничить доступ выбранными участниками' }).check();
  await peer.getByRole('listbox', { name: /^Кому разрешить доступ/ }).selectOption({ label: 'AI Host' });
  await peer.getByRole('checkbox', { name: /^Опубликовать модель/ }).check();
  await button(peer, 'Опубликовать общий ресурс').click();
  await button(peer, 'Отозвать общий ресурс').waitFor();

  await button(page, 'AI Gateway').click();
  await page.getByRole('combobox', { name: /^Общая модель/ }).selectOption({ label: 'test-model' });
  await page.getByRole('textbox', { name: /^Текст для общей модели/ }).fill('Запрос от Host другому участнику');
  await page.getByRole('checkbox', { name: /^Передать этот текст владельцу/ }).check();
  await button(page, 'Создать заявку').click();
  await page.getByText('Заявка ожидает подтверждения владельца.', { exact: true }).waitFor();
  const previous = requests.length;
  await button(peer, 'Обновить пул и входящие').click();
  await peer.getByText('Запрос от Host другому участнику', { exact: true }).waitFor();
  assert.equal(previous, 2, 'a queued job does not call the provider before approval');
  assert.equal(requests.length, previous);
  await button(peer, 'Подтвердить и вызвать модель').click();
  await page.getByText('<b>Ответ локального тестового API</b>', { exact: true }).waitFor();
  assert.equal(requests.length, previous + 1);
  assert.equal(requests.at(-1).authorized, true);
  assert.deepEqual(requests.at(-1).body.messages, [{ role: 'user', content: 'Запрос от Host другому участнику' }]);
  await button(peer, 'Отозвать общий ресурс').click();
  await button(peer, 'Опубликовать общий ресурс').waitFor();

  await peer.getByText('Personal API — перенести результат из IDE вручную', { exact: true }).click();
  await peer.getByRole('textbox', { name: /^Результат из IDE/ }).fill('Передан только результат IDE');
  const handoff = button(peer, 'Поделиться результатом в чате');
  assert.equal(await handoff.isEnabled(), true);
  // The two native WebView2 windows can overlap: pointer focus may go to Host.
  // Submit through the actual button handler, then verify receipt and Host data.
  await handoff.evaluate((element) => element.click());
  await peer.getByText('Результат отправлен в чат выбранной комнаты.', { exact: true }).waitFor();
  await button(page, 'Локальные комнаты').click();
  await page.getByRole('button', { name: /^AI team/ }).click();
  await page.locator('.chat-message').getByText(/Передан только результат IDE/).waitFor();
  assert.equal(await page.locator('.chat-message').filter({ hasText: 'Передан только результат IDE' }).count(), 1);
  assert.deepEqual(host.errors, []);
}

async function exercisePlanning(peer) {
  const page = host.page;
  await button(page, 'AI Gateway').click();
  await page.getByRole('combobox', { name: /^Тип провайдера/ }).selectOption('compatible');
  await page.getByLabel('Базовый адрес API', { exact: true }).fill(`http://127.0.0.1:${server.address().port}/v1`);
  await page.getByLabel('Имя модели', { exact: true }).fill('test-model');
  await page.getByLabel('API-ключ', { exact: true }).fill(fixtureKey);
  await button(page, 'Сохранить подключение').click();
  await page.getByText('Профиль сохранён', { exact: true }).waitFor();

  await button(page, 'Holst').click();
  await button(page, 'Больше инструментов').click();
  await page.getByText('Шаблоны', { exact: true }).click();
  await button(page, 'Разбор идеи').click();
  await page.getByTestId('holst-block').filter({ hasText: 'Что может помешать?' }).waitFor();
  await page.getByRole('combobox', { name: 'Рабочее пространство', exact: true }).selectOption({ label: 'Планирование ИИ' });
  await page.getByRole('combobox', { name: /^Идея Holst/ }).selectOption({ label: 'Идея' });
  const confirmation = page.getByRole('checkbox', { name: /^Отправить выбранные блоки/ });
  const start = button(page, 'Запустить Project Architect');
  assert.equal(await start.isDisabled(), true);
  const before = requests.length;
  await confirmation.check();
  await start.click();
  await page.getByText(architecture.summary, { exact: true }).waitFor();
  assert.equal(requests.length, before + 1);
  assert.match(requests.at(-1).body.messages[0].content, /Для кого мы это делаем/);
  assert.doesNotMatch(requests.at(-1).body.messages[0].content, /Риски|Что может помешать|Передан только результат IDE/);

  const run = async (stage) => { await confirmation.check(); await button(page, `Запустить ${stage}`).click(); };
  await run('Task Planner');
  await page.getByRole('alert').filter({ hasText: /не прошёл проверку формата/ }).waitFor();
  await run('Task Planner');
  await page.getByText('Задачи · 2', { exact: true }).waitFor();
  await run('Contract Manager');
  const publish = button(page, 'Опубликовать план и создать задачи');
  await publish.waitFor();
  assert.equal(requests.length, before + 4);
  assert.equal(requests.at(-1).body.max_tokens, 3200);
  assert.equal(requests.slice(before).every((request) => request.authorized && request.url === '/v1/chat/completions'), true);

  await button(peer, 'Kanban').click();
  await peer.getByRole('region', { name: 'Backlog', exact: true }).waitFor();
  assert.equal(await button(peer, 'Store notes').count(), 0);
  await publish.click();
  await button(peer, 'Store notes').waitFor();
  await button(peer, 'List notes').waitFor();

  await button(peer, 'Планирование ИИ').click();
  await peer.getByText('Notes API · v1', { exact: true }).waitFor();
  assert.equal(await peer.getByRole('heading', { name: 'Подготовить план из Holst' }).count(), 0);
  await peer.getByRole('checkbox', { name: 'Доступен для задач' }).check();
  await peer.getByLabel('Специализации', { exact: true }).fill('#BACKEND');
  await peer.getByLabel('Инструменты', { exact: true }).fill('rust');
  await peer.getByLabel('Ресурсы', { exact: true }).fill('sqlite');
  await button(peer, 'Сохранить профиль').click();
  await peer.getByText('Изменение сохранено.', { exact: true }).waitFor();

  const taskSelect = page.getByRole('combobox', { name: /^Задача для назначения/ });
  const match = button(page, 'Подобрать исполнителей');
  await taskSelect.selectOption({ label: 'List notes · Backlog' });
  await match.click();
  await page.getByText(/Нет доступных исполнителей или не завершены зависимости/).waitFor();
  await taskSelect.selectOption({ label: 'Store notes · Backlog' });
  await match.click();
  await page.getByText('Теги: 1 · Загрузка: 0/2', { exact: true }).waitFor();
  await button(page, 'Назначить').click();

  await page.getByText('Notes API · v1', { exact: true }).click();
  await page.getByText('Контракт: Notes API', { exact: true }).click();
  const download = page.waitForEvent('download');
  await button(page, 'Скачать contract.json').click();
  const saved = await download;
  assert.equal(saved.suggestedFilename(), 'contract.json');
  assert.deepEqual(JSON.parse(await readFile(await saved.path(), 'utf8')), contract);
  await button(page, 'Изменить контракт').evaluate((element) => element.click());
  await page.getByRole('textbox', { name: /^Новая версия контракта/ }).fill(JSON.stringify({ ...contract, name: 'Notes API updated' }));
  await button(page, 'Сохранить новую версию').click();
  await page.getByText('Notes API updated · v2', { exact: true }).waitFor();

  await button(peer, 'Kanban').click();
  await button(peer, 'Store notes').click();
  assert.equal(await peer.getByRole('combobox', { name: /^Исполнитель/ }).locator('option:checked').textContent(), 'AI contributor');
  await button(peer, 'Подтвердить ознакомление').click();
  const inspector = peer.getByRole('complementary', { name: 'Редактор задачи', exact: true });
  await inspector.getByText('Обновлён', { exact: false }).waitFor({ state: 'hidden' });
  assert.equal(requests.length, before + 4, 'publishing, scheduling and contract revision never call the model');
}

try {
  await new Promise((resolve, reject) => { server.once('error', reject); server.listen(0, '127.0.0.1', resolve); });
  let page = await open('ai-webview-1');
  await page.getByRole('combobox', { name: /^Тип провайдера/ }).selectOption('compatible');
  await page.getByLabel('Базовый адрес API', { exact: true }).fill(`http://127.0.0.1:${server.address().port}/v1`);
  await page.getByLabel('Имя модели', { exact: true }).fill('test-model');
  await page.getByLabel('API-ключ', { exact: true }).fill(fixtureKey);
  await page.getByRole('checkbox', { name: 'Применить бюджет и тарифы профиля', exact: true }).check();
  await page.getByLabel('Бюджет профиля, USD', { exact: true }).fill('0.75');
  await page.getByLabel('Ввод, USD / млн токенов', { exact: true }).fill('10');
  await page.getByLabel('Вывод, USD / млн токенов', { exact: true }).fill('40');
  await page.getByLabel('Верхняя граница входа модели, токены', { exact: true }).fill('32768');
  await page.getByRole('button', { name: 'Сохранить подключение', exact: true }).click();
  await page.getByText('Профиль сохранён', { exact: true }).waitFor();
  assert.equal(requests.length, 0);
  await desktop.close();

  page = await open('ai-webview-2');
  await page.getByText('Профиль сохранён', { exact: true }).waitFor();
  assert.equal(await page.getByLabel('Имя модели', { exact: true }).inputValue(), 'test-model');
  assert.equal(await page.getByLabel('API-ключ', { exact: true }).inputValue(), '');
  const prompt = page.getByRole('textbox', { name: /^Текст запроса/ });
  await prompt.fill('Проверка без данных комнаты');
  const send = page.getByRole('button', { name: 'Отправить запрос', exact: true });
  assert.equal(await send.isDisabled(), true);
  await page.getByRole('checkbox', { name: /^Отправить текст выбранному провайдеру/ }).check();
  await send.click();
  await page.getByText('<b>Ответ локального тестового API</b>', { exact: true }).waitFor();
  await page.getByText('Токены: вход 5 · выход 9 · всего 14', { exact: true }).waitFor();
  assert.equal(requests.length, 1);
  assert.equal(requests[0].authorized, true);
  assert.equal(requests[0].method, 'POST');
  assert.equal(requests[0].url, '/v1/chat/completions');
  assert.deepEqual(requests[0].body, { model: 'test-model', messages: [{ role: 'user', content: 'Проверка без данных комнаты' }], stream: false, max_tokens: 512 });
  await page.getByTestId('ai-request-count').filter({ hasText: /^1$/ }).waitFor();
  await page.getByText('Вход 5 · выход 9', { exact: true }).waitFor();
  await page.getByText('$0.000410', { exact: true }).waitFor();
  const artifacts = join(root, '.local', 'smoke');
  await mkdir(artifacts, { recursive: true });
  await page.locator('body').evaluate(() => window.scrollTo(0, 0));
  await page.screenshot({ path: join(artifacts, 'ai-gateway.png') });
  await prompt.fill('Проверка квоты');
  await page.getByRole('checkbox', { name: /^Отправить текст выбранному провайдеру/ }).check();
  await send.click();
  await page.getByRole('alert').filter({ hasText: 'Провайдер сообщил о лимите запросов или исчерпанной квоте.' }).waitFor();
  assert.equal(await page.getByText('PRIVATE_FIXTURE_ERROR_BODY', { exact: true }).count(), 0);
  assert.equal(requests.length, 2);
  await page.getByLabel('Максимум токенов ответа', { exact: true }).fill('4096');
  await page.getByRole('checkbox', { name: /^Отправить текст выбранному провайдеру/ }).check();
  await send.click();
  await page.getByRole('alert').filter({ hasText: 'Лимит бюджета не позволяет зарезервировать стоимость запроса.' }).waitFor();
  assert.equal(requests.length, 2);
  await exercisePool(page);
  await exercisePlanning(page);
  await button(page, 'AI Gateway').click();
  await page.getByRole('button', { name: 'Удалить локальный профиль', exact: true }).click();
  await page.getByText('Не настроен', { exact: true }).waitFor();
  await page.getByRole('button', { name: 'Перечитать настройки', exact: true }).click();
  assert.equal(await send.isDisabled(), true);
  assert.deepEqual(desktop.errors, []);
  assert.deepEqual(host.errors, []);
  console.log('PASS: AI Gateway, two-desktop shared pool, and Phase 4 from scoped Holst context to explicit publication, assignment, and contract revision. No paid provider called.');
} catch (error) {
  console.error('AI smoke: local provider request count:', requests.length);
  for (const instance of [desktop, host]) {
    if (instance) console.error('AI smoke: visible notices:', await instance.page.getByRole('alert').allTextContents().catch(() => []));
  }
  throw error;
} finally {
  await desktop?.close();
  await host?.close();
  await new Promise((resolve) => server.close(resolve));
  function forget(target) { spawnSync('cmdkey.exe', [`/delete:${target}`], { windowsHide: true, stdio: 'ignore' }); }
  forget(`test-${profileId}.local-ai-studio-ai`);
  forget(`test-${hostProfileId}.local-ai-studio-ai`);
  try {
    const connections = JSON.parse(await readFile(join(directory, 'data', 'connections.json'), 'utf8'));
    for (const { id } of connections) forget(`${id}.local-ai-studio-session`);
  } catch { /* No connection created. */ }
  try {
    const identity = JSON.parse(await readFile(join(hostDirectory, 'data', 'host-certificate.json'), 'utf8'));
    forget(`${identity.key_id}.local-ai-studio-host`);
  } catch { /* No host identity created. */ }
  await rm(directory, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
}
