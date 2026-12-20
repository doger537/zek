// Two real desktop processes, two separate databases, OS keyring and HTTPS/WSS.
// This does NOT claim two-physical-machine LAN acceptance.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { mkdir, mkdtemp, readFile, rm } from 'node:fs/promises';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { launchDesktop } from './desktop-harness.mjs';

if (process.platform !== 'win32') throw new Error('Windows desktop smoke only.');
const root = fileURLToPath(new URL('../', import.meta.url));
const temp = join(process.env.LOCALAPPDATA, 'Temp', 'opencode');
await mkdir(temp, { recursive: true });
const directory = await mkdtemp(join(temp, 'las-network-smoke-'));
const artifacts = join(root, '.local/smoke');
await mkdir(artifacts, { recursive: true });
let host;
let peer;
const keyIds = new Set();
const nav = async (page, name) => {
  if (await page.locator('.holst-focus .mobile-section').count()) return page.locator('.holst-focus .mobile-section').selectOption({ label: name });
  // Window overlap can give WebView2 native mouse focus to the other test window during navigation.
  return page.getByRole('button', { name, exact: true }).first().evaluate((button) => button.click());
};
const waitMessage = (page, text) => page.locator('.chat-message').getByText(text, { exact: true }).waitFor({ timeout: 45_000 });

async function joinPeer(page, endpoint, certificate, token, name) {
  await page.getByLabel('HTTPS-адрес', { exact: true }).fill(endpoint);
  await page.getByRole('textbox', { name: /^Доверенный PEM сертификат/ }).fill(certificate);
  await page.getByLabel('Код для входа', { exact: true }).fill(token);
  await page.getByLabel('Ваше имя', { exact: true }).fill(name);
  await page.getByRole('checkbox', { name: /Проверил PEM/ }).check();
  await page.getByRole('button', { name: 'Подключиться защищённо', exact: true }).click();
  await page.getByText('Подключено.', { exact: true }).waitFor();
  await page.getByRole('button', { name: 'Обновить сессию', exact: true }).waitFor();
}
async function invitation(page, role) {
  const hide=page.getByRole('button',{name:'Скрыть код',exact:true});
  if(await hide.isVisible()) await hide.click();
  await page.getByRole('combobox', { name: /^Роль приглашения/ }).selectOption(role);
  await page.getByRole('button', { name: 'Выдать приглашение', exact: true }).click();
  const token = page.getByTestId('invitation-token');
  await token.waitFor();
  return token.inputValue();
}
async function sendPeer(page, text) {
  await page.getByLabel('Сетевое сообщение', { exact: true }).fill(text);
  await page.getByRole('button', { name: 'Отправить в комнату', exact: true }).click();
  await waitMessage(page, text);
}

async function planningScenario(hostPage, peerPage) {
  await nav(hostPage, 'Holst');
  await nav(peerPage, 'Holst');
  const tool = (page, name) => page.getByRole('button', { name, exact: true });
  const canvas = hostPage.getByLabel('Общий холст', { exact: true });
  await tool(hostPage, 'Блок (B)').click();
  await canvas.click({ position: { x: 140, y: 114 } });
  await hostPage.getByLabel('Заголовок блока', { exact: true }).fill('Shared release idea');
  const hostBlock = hostPage.getByTestId('holst-block').filter({ hasText: 'Shared release idea' });
  const peerBlock = peerPage.getByTestId('holst-block').filter({ hasText: 'Shared release idea' });
  await peerBlock.waitFor(); // Host persisted autosave, peer detected the WSS watermark.
  await peerBlock.click();
  await peerPage.getByLabel('Текст блока', { exact: true }).fill('Proposal visible to both clients');
  await hostBlock.getByText('Proposal visible to both clients', { exact: true }).waitFor();
  await peerPage.getByRole('button', { name: 'Отменить моё изменение', exact: true }).click();
  await hostBlock.getByText('Proposal visible to both clients', { exact: true }).waitFor({ state: 'detached' });
  await peerPage.getByRole('button', { name: 'Повторить изменение', exact: true }).click();
  await hostBlock.getByText('Proposal visible to both clients', { exact: true }).waitFor();
  await peerPage.getByText('Расположение и размер', { exact: true }).click();
  await peerPage.getByLabel('Ширина блока', { exact: true }).fill('280');
  await peerPage.getByLabel('Текст комментария', { exact: true }).fill('Remote planning comment');
  await peerPage.getByRole('button', { name: 'Добавить комментарий', exact: true }).click();
  await hostPage.getByText('Remote planning comment', { exact: true }).waitFor();
  // Wait for durable width, not a style or input present only in the peer draft.
  await hostPage.locator('[data-testid="holst-block"][style*="width: 280px"]').waitFor();
  async function gesture(page, points) {
    await page.mouse.move(points[0].x, points[0].y);
    await page.mouse.down();
    for (const point of points.slice(1)) await page.mouse.move(point.x, point.y, { steps: 8 });
    await page.mouse.up();
  }
  const box = await hostBlock.boundingBox();
  await gesture(hostPage, [{ x: box.x + 24, y: box.y + 21 }, { x: box.x + 68, y: box.y + 43 }]);
  await peerPage.locator('[data-testid="holst-block"][style*="left: 184px"]').filter({ hasText: 'Shared release idea' }).waitFor();
  await tool(hostPage, 'Стикер (N)').click();
  await tool(hostPage, 'Розовый').click();
  await canvas.click({ position: { x: 493, y: 272 } });
  const note = hostPage.getByTestId('holst-block').filter({ hasText: 'Стикер' });
  await peerPage.getByTestId('holst-block').filter({ hasText: 'Стикер' }).waitFor();
  await tool(hostPage, 'Стрелка (A)').click();
  const [start, end] = await Promise.all([hostBlock.boundingBox(), note.boundingBox()]);
  await gesture(hostPage, [{ x: start.x + start.width - 10, y: start.y + 63 }, { x: end.x + 8, y: end.y + 40 }]);
  const arrow = peerPage.getByTestId('holst-connector').locator('path[marker-end]');
  await arrow.waitFor({ state: 'attached' });
  const original = await arrow.getAttribute('d');
  const handle = await hostPage.getByTestId('connector-bend').boundingBox();
  await gesture(hostPage, [{ x: handle.x + 6, y: handle.y + 6 }, { x: handle.x + 24, y: handle.y + 6 }]);
  await peerPage.waitForFunction((path) => document.querySelector('[data-testid="holst-connector"] path[marker-end]')?.getAttribute('d') !== path, original);
  assert.notEqual(await arrow.getAttribute('d'), original);
  const previous = await arrow.getAttribute('d');
  const endHandle = await hostPage.getByTestId('connector-end').boundingBox();
  await gesture(hostPage, [{ x: endHandle.x + 6, y: endHandle.y + 6 }, { x: endHandle.x + 150, y: endHandle.y - 120 }]);
  await peerPage.waitForFunction((path) => document.querySelector('[data-testid="holst-connector"] path[marker-end]')?.getAttribute('d') !== path, previous);

  await tool(hostPage, 'Карандаш (P)').click();
  await tool(hostPage, 'Голубой').click();
  const view = await canvas.boundingBox();
  await gesture(hostPage, [{ x: view.x + 248, y: view.y + 382 }, { x: view.x + 298, y: view.y + 439 }, { x: view.x + 373, y: view.y + 366 }]);
  await peerPage.getByTestId('holst-stroke').waitFor({ state: 'attached' });
  await tool(hostPage, 'Текст (T)').click();
  await canvas.click({ position: { x: 132, y: 242 } });
  await hostPage.getByRole('textbox', { name: /^Текст блока/ }).fill('Free text on the canvas');
  await peerPage.getByTestId('holst-block').getByText('Free text on the canvas').waitFor();
  await tool(hostPage, 'Увеличить масштаб').click();
  await hostPage.getByRole('button', { name: '120%', exact: true }).waitFor();
  await tool(hostPage, 'Показать весь холст').click();
  const testImage = await hostPage.evaluate(() => {
    const canvas = document.createElement('canvas');
    canvas.width = 64; canvas.height = 48;
    const context = canvas.getContext('2d');
    context.fillStyle = '#376ad4'; context.fillRect(0, 0, 64, 48);
    return canvas.toDataURL('image/png').split(',')[1];
  });
  await hostPage.locator('input[aria-label="Фото для импорта"]').setInputFiles({ name: 'phase2.png', mimeType: 'image/png', buffer: Buffer.from(testImage, 'base64') });
  const image = peerPage.getByRole('img', { name: 'phase2.png', exact: true });
  await image.waitFor({ state: 'attached' });
  assert.equal(await image.evaluate(async (element) => { await element.decode(); return element.naturalWidth; }), 64);
  const closeInspector = tool(hostPage, 'Закрыть свойства');
  if (await closeInspector.isVisible()) await closeInspector.click();
  const fixture = Buffer.alloc(310_000, 'A');
  await peerPage.locator('input[aria-label="Файлы для импорта"]').setInputFiles({ name: 'board-attachment.txt', mimeType: 'text/plain', buffer: fixture });
  const attachment = hostPage.getByTestId('holst-block').filter({ hasText: 'board-attachment.txt' });
  await attachment.waitFor();
  await attachment.click();
  const download = hostPage.waitForEvent('download', { timeout: 15000 });
  await tool(hostPage, 'Скачать вложение').click();
  const saved = await download;
  assert.equal(saved.suggestedFilename(), 'board-attachment.txt');
  assert.deepEqual(await readFile(await saved.path()), fixture);
  const peerCanvas = peerPage.getByLabel('Общий холст', { exact: true });
  const peerView = await peerCanvas.boundingBox();
  const dropped = await peerPage.evaluateHandle(() => {
    const transfer = new DataTransfer();
    transfer.items.add(new File(['Drop fixture'], 'dropped.txt', { type: 'text/plain' }));
    return transfer;
  });
  await peerCanvas.dispatchEvent('drop', { dataTransfer: dropped, clientX: peerView.x + 770, clientY: peerView.y + 380 });
  await dropped.dispose();
  await hostPage.getByTestId('holst-block').filter({ hasText: 'dropped.txt' }).waitFor();
  await tool(hostPage, 'Больше инструментов').click();
  await hostPage.getByText('Шаблоны', { exact: true }).click();
  await tool(hostPage, 'Разбор идеи').click();
  await peerPage.getByTestId('holst-block').filter({ hasText: 'Разбор идеи' }).waitFor();
  await peerPage.getByTestId('holst-block').filter({ hasText: 'Что может помешать?' }).waitFor();
  await hostPage.screenshot({ path: join(artifacts, 'holst.png'), fullPage: true });

  await nav(hostPage, 'Kanban');
  await nav(peerPage, 'Kanban');
  await peerPage.getByRole('button', { name: 'Новая задача', exact: true }).evaluate((button) => button.click());
  await peerPage.getByLabel('Название задачи', { exact: true }).fill('Ship the release');
  await peerPage.getByRole('textbox', { name: /^Критерии готовности/ }).fill('Verified release notes');
  await peerPage.getByLabel('Теги через запятую', { exact: true }).fill('release, docs');
  await peerPage.getByRole('combobox', { name: /^Исполнитель/ }).selectOption({ label: 'Remote developer' });
  await peerPage.getByRole('combobox', { name: /^Связанная идея/ }).selectOption({ label: 'Shared release idea' });
  await peerPage.getByRole('button', { name: 'Создать задачу', exact: true }).evaluate((button) => button.click());
  const planningCard = hostPage.getByRole('button', { name: /Ship the release/ });
  await planningCard.waitFor();
  await hostPage.getByRole('button', { name: 'Мои', exact: true }).evaluate((button) => button.click());
  await planningCard.waitFor({ state: 'detached' });
  await hostPage.getByRole('button', { name: 'Все', exact: true }).evaluate((button) => button.click());
  await hostPage.getByRole('button', { name: 'Список', exact: true }).evaluate((button) => button.click());
  await hostPage.getByLabel('Список задач Kanban').getByRole('button', { name: 'Ship the release', exact: true }).waitFor();
  await hostPage.getByRole('button', { name: 'Доска', exact: true }).evaluate((button) => button.click());
  await hostPage.getByText('Фильтр', { exact: true }).click();
  const search = hostPage.getByRole('searchbox', { name: 'Поиск задач', exact: true });
  await search.fill('#unmatched');
  await planningCard.waitFor({ state: 'detached' });
  await search.fill('#release');
  await planningCard.waitFor();
  await hostPage.getByRole('button', { name: 'Сбросить', exact: true }).click();
  await hostPage.getByText('Фильтр', { exact: true }).click();
  const readyMove = peerPage.getByRole('combobox', { name: /^Переместить в/ });
  for (const [value, label] of [['planning', 'Planning'], ['ready', 'Ready'], ['in_progress', 'In Progress'], ['review', 'Review']]) {
    await readyMove.selectOption(value);
    await hostPage.getByRole('region', { name: label, exact: true }).getByRole('button', { name: /Ship the release/ }).waitFor();
  }
  assert.equal(await peerPage.getByRole('button', { name: 'Принять вручную', exact: true }).count(), 0);
  await planningCard.evaluate((button) => button.click());
  await hostPage.getByRole('button', { name: 'Принять вручную', exact: true }).evaluate((button) => button.click());
  await peerPage.getByRole('region', { name: 'Done', exact: true }).getByRole('button', { name: /Ship the release/ }).waitFor();
  await hostPage.getByRole('button', { name: 'Закрыть редактор задачи', exact: true }).evaluate((button) => button.click());
  await hostPage.screenshot({ path: join(artifacts, 'kanban.png'), fullPage: true });
  await nav(hostPage, 'Командное подключение');
  await nav(peerPage, 'Командное подключение');
}
async function collectKeys() {
  try { const meta = JSON.parse(await readFile(join(directory, 'host/data/host-certificate.json'), 'utf8')); keyIds.add(`${meta.key_id}.local-ai-studio-host`); } catch { /* Not generated yet. */ }
  try { for (const meta of JSON.parse(await readFile(join(directory, 'peer/data/connections.json'), 'utf8'))) keyIds.add(`${meta.id}.local-ai-studio-session`); } catch { /* No connection file yet. */ }
}

try {
  host = await launchDesktop(root, join(directory, 'host'), 'webview-1');
  peer = await launchDesktop(root, join(directory, 'peer'), 'webview-1');
  await nav(host.page, 'Локальные комнаты');
  await host.page.getByLabel('Название комнаты', { exact: true }).fill('Network smoke room');
  await host.page.getByLabel('Имя владельца', { exact: true }).fill('Host owner');
  await host.page.getByRole('button', { name: 'Создать комнату', exact: true }).click();
  await host.page.getByRole('heading', { name: 'Network smoke room', exact: true }).waitFor();
  await nav(host.page, 'Командное подключение');
  await host.page.getByLabel('Порт Host', { exact: true }).fill('0');
  await host.page.getByRole('button', { name: 'Запустить Host', exact: true }).click();
  await host.page.getByTestId('host-endpoint').waitFor({ timeout: 45_000 });
  const endpoint = await host.page.getByTestId('host-endpoint').innerText();
  const certificate = await host.page.getByTestId('host-certificate').inputValue();
  const port = new URL(endpoint).port;
  const token = await invitation(host.page, 'developer');
  await nav(peer.page, 'Командное подключение');
  await joinPeer(peer.page, endpoint, certificate, token, 'Remote developer');
  await sendPeer(peer.page, 'Peer message over verified TLS');
  await nav(host.page, 'Локальные комнаты');
  await host.page.getByRole('button', { name: /Network smoke room/ }).click();
  await waitMessage(host.page, 'Peer message over verified TLS');
  await host.page.getByLabel('Сообщение', { exact: true }).fill('Host reply over durable journal');
  await host.page.getByRole('button', { name: 'Сохранить сообщение', exact: true }).click();
  await waitMessage(peer.page, 'Host reply over durable journal');
  await peer.page.getByText('Developer · Online', { exact: true }).waitFor({ timeout: 20_000 });
  await peer.page.screenshot({ path: join(artifacts, 'network-peer.png'), fullPage: true });
  await planningScenario(host.page, peer.page);
  await collectKeys();
  assert.deepEqual(host.errors, []); assert.deepEqual(peer.errors, []);
  await host.close();
  await peer.page.getByText('reconnecting', { exact: true }).last().waitFor({ timeout: 30_000 });
  assert.equal(await peer.page.getByRole('button', { name: 'Отправить в комнату', exact: true }).isDisabled(), true);
  host = await launchDesktop(root, join(directory, 'host'), 'webview-2');
  await nav(host.page, 'Командное подключение');
  await host.page.getByLabel('Порт Host', { exact: true }).fill(port);
  await host.page.getByRole('button', { name: 'Запустить Host', exact: true }).click();
  await host.page.getByTestId('host-endpoint').waitFor();
  assert.equal(await host.page.getByTestId('host-certificate').inputValue(), certificate);
  await sendPeer(peer.page, 'Reconnected after real host restart');
  await peer.close();
  peer = await launchDesktop(root, join(directory, 'peer'), 'webview-2');
  await nav(peer.page, 'Командное подключение');
  await waitMessage(peer.page, 'Reconnected after real host restart');
  await nav(peer.page, 'Kanban');
  await peer.page.getByRole('region', { name: 'Done', exact: true }).getByRole('button', { name: /Ship the release/ }).waitFor();
  await nav(peer.page, 'Командное подключение');
  await sendPeer(peer.page, 'Credential restored from OS keyring');
  await peer.page.getByRole('button', { name: 'Обновить сессию', exact: true }).click();
  await peer.page.getByText('Credential сессии обновлён. Старый больше не действует.', { exact: true }).waitFor();
  await sendPeer(peer.page, 'After session rotation');
  const reader = await invitation(host.page, 'observer');
  await joinPeer(peer.page, endpoint, certificate, reader, 'Remote observer');
  await peer.page.getByText('Observer может читать, но не отправлять сообщения.', { exact: true }).waitFor();
  assert.equal(await peer.page.getByRole('button', { name: 'Отправить в комнату', exact: true }).isDisabled(), true);
  await waitMessage(peer.page, 'After session rotation');
  await nav(peer.page, 'Holst');
  await peer.page.getByRole('combobox', { name: /^Комната планирования/ }).selectOption({ label: 'Network smoke room · Remote observer · Сетевая' });
  await peer.page.getByTestId('holst-block').filter({ hasText: 'Shared release idea' }).waitFor();
  assert.equal(await peer.page.getByRole('button', { name: 'Блок (B)', exact: true }).isDisabled(), true);
  await peer.page.getByTestId('holst-block').filter({ hasText: 'board-attachment.txt' }).waitFor();
  await nav(peer.page, 'Командное подключение');
  await collectKeys();
  await peer.page.screenshot({ path: join(artifacts, 'network-observer.png'), fullPage: true });
  await peer.page.getByRole('button', { name: 'Выйти и отозвать сессию', exact: true }).click();
  await peer.page.getByText('Developer · Online', { exact: true }).waitFor({ timeout: 20_000 });
  await peer.page.getByRole('button', { name: 'Выйти и отозвать сессию', exact: true }).click();
  await peer.page.getByText('Сохранённых сетевых подключений нет.', { exact: true }).waitFor();
  const revokedToken=await invitation(host.page,'developer');
  await joinPeer(peer.page,endpoint,certificate,revokedToken,'Revoked live member');
  await sendPeer(peer.page,'Before live revoke');
  await nav(host.page,'Локальные комнаты');
  await host.page.getByRole('button',{name:/Network smoke room/}).click();
  await host.page.getByRole('button',{name:'Отозвать доступ: Revoked live member',exact:true}).click();
  await peer.page.getByText('access_denied',{exact:true}).last().waitFor({timeout:20000});
  assert.equal(await peer.page.locator('.chat-message').count(),0,'revoked connection drops cached projection');
  await peer.page.getByRole('button',{name:'Выйти и отозвать сессию',exact:true}).click();
  await collectKeys();
  await nav(host.page,'Командное подключение');
  await host.page.getByRole('button', { name: 'Остановить Host', exact: true }).click();
  await host.page.getByRole('button', { name: 'Запустить Host', exact: true }).waitFor();
  await host.page.getByRole('checkbox',{name:/Явно заменить сертификат/}).check();
  await host.page.getByRole('button',{name:'Запустить Host',exact:true}).click();
  await host.page.getByTestId('host-certificate').waitFor();
  assert.notEqual(await host.page.getByTestId('host-certificate').inputValue(),certificate,'explicit certificate rotation creates a new trust identity');
  await collectKeys();
  await host.page.getByRole('button',{name:'Остановить Host',exact:true}).click();
  assert.deepEqual(host.errors, []); assert.deepEqual(peer.errors, []);
  console.log('PASS: two real desktops: TLS chat, shared Holst with editable connectors, drawing, text, photos and exact attachment download, linked Kanban, restart and permissions. Not a two-machine LAN test.');
} catch (error) {
  // Never screenshot the still-visible invitation or password input on failure.
  await host?.page.getByTestId('invitation-token').evaluateAll((nodes) => nodes.forEach((node) => { node.value = '[redacted]'; })).catch(() => {});
  await peer?.page.locator('input[type="password"]').evaluateAll((nodes) => nodes.forEach((node) => { node.value = '[redacted]'; })).catch(() => {});
  await host?.page.screenshot({ path: join(artifacts, 'network-host-failure.png'), fullPage: true }).catch(() => {});
  await peer?.page.screenshot({ path: join(artifacts, 'network-peer-failure.png'), fullPage: true }).catch(() => {});
  throw error;
} finally {
  await collectKeys();
  await peer?.close(); await host?.close();
  // Only test-generated UUID entries, never all application credentials.
  for (const key of keyIds) spawnSync('cmdkey.exe', [`/delete:${key}`], { windowsHide: true, stdio: 'ignore' });
  await rm(directory, { recursive: true, force: true, maxRetries: 10, retryDelay: 300 });
}
