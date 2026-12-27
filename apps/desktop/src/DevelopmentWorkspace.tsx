import { useEffect, useRef, useState, type FormEvent } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { networkApi } from './network';
import { roomsApi, roleLabels } from './rooms';
import { editable, isTask, loadWorkspace, statusLabel, type Source, type TaskEntry, type Workspace } from './workspace';
import { isDesktop } from './runtime';
import { desktopDevelopment as api, developmentMessage, previewAddress, type Checkout, type Changes } from './development';
import type { Answer, Profile } from './ai-types';
import { BridgePanel, type Assignment, type BridgeRun } from './BridgePanel';
import { IntegrationPanel } from './IntegrationPanel';
import './development.css';

type RoomSource = Source & { online: string[] };
type Entry = { kind: 'user' | 'activity' | 'text'; text: string };
type Active = { task: string; id?: string };
type StartFields = { model: string; endpoint: string | null; key: string; prompt: string; contract: boolean; confirmed: boolean; bridge?: BridgeRun };
const tabs = { prompt: 'Запрос', code: 'Код', diff: 'Diff' } as const;

export function DevelopmentWorkspace({ visible, openBoard }: { visible: boolean; openBoard: () => void }) {
  const desktop = isDesktop();
  const [sources, setSources] = useState<RoomSource[]>([]);
  const [roomId, setRoomId] = useState('');
  const [room, setRoom] = useState<{ source: string; data: Workspace } | null>(null);
  const [taskId, setTaskId] = useState('');
  const [mine, setMine] = useState(false);
  const [engine, setEngine] = useState<string | null>();
  const [active, setActive] = useState<Record<string, Active>>({});
  const [feeds, setFeeds] = useState<Record<string, Entry[]>>({});
  const activeRef = useRef<Record<string, Active>>({});
  const roomRef = useRef(room);
  roomRef.current = room;
  const defaultSource = sources[0]?.id;
  const source = sources.find((value) => value.id === (roomId || defaultSource));
  const workspace = source && room?.source === source.id ? room.data : null;
  const tasks = workspace?.entries.filter(isTask) ?? [];
  const queued = tasks.filter((task) => task.item.data.status !== 'done' && (!mine || task.item.data.details.assignee === workspace?.actor_id));
  const selected = queued.find((task) => task.id === taskId);

  useEffect(() => {
    if (!desktop || !visible) return;
    void api.engine().then(setEngine, () => setEngine(null));
    let disposed = false;
    let next: ReturnType<typeof setTimeout>;
    async function refresh() {
      const [local, network] = await Promise.allSettled([roomsApi.list(), networkApi.state()]);
      if (disposed) return;
      const nextSources: RoomSource[] = local.status === 'fulfilled' ? local.value.map((item) => ({ id: item.id, title: item.name, remote: false, available: true, online: [] })) : [];
      if (network.status === 'fulfilled') for (const item of network.value.connections) {
        nextSources.push({ id: item.id, title: item.snapshot?.room.name ?? item.endpoint, remote: true, available: item.status === 'online', sequence: item.snapshot?.sequence, online: item.presence.map((person) => person.member_id) });
      }
      setSources(nextSources);
      const chosen = nextSources.find((item) => item.id === (roomId || nextSources[0]?.id));
      if (!chosen?.available) setRoom(null);
      else if (!chosen.remote || !roomRef.current || roomRef.current.source !== chosen.id || (chosen.sequence && BigInt(chosen.sequence) > BigInt(roomRef.current.data.sequence))) {
        try {
          const data = await loadWorkspace(chosen);
          if (!disposed) setRoom((previous) => previous?.source === chosen.id && previous.data.sequence === data.sequence ? previous : { source: chosen.id, data });
        } catch { if (!disposed) setRoom(null); }
      }
      if (!disposed) next = setTimeout(() => void refresh(), 3200);
    }
    void refresh();
    return () => { disposed = true; clearTimeout(next); };
  }, [desktop, visible, roomId]);

  function append(task: string, entry: Entry) {
    setFeeds((previous) => {
      const events = previous[task] ?? [];
      const last = events.at(-1);
      const merged = entry.kind === 'text' && last?.kind === 'text'
        ? [...events.slice(0, -1), { ...last, text: (last.text + entry.text).slice(-100_000) }]
        : [...events, entry];
      return { ...previous, [task]: merged.slice(-120) };
    });
  }

  async function start(task: string, fields: StartFields) {
    if (activeRef.current[task] || Object.keys(activeRef.current).length >= 4) return;
    const job: Active = { task };
    activeRef.current = { ...activeRef.current, [task]: job }; setActive(activeRef.current);
    const finish = () => {
      if (activeRef.current[task] !== job) return;
      const next = { ...activeRef.current }; delete next[task];
      activeRef.current = next; setActive(next);
    };
    append(task, { kind: 'user', text: fields.prompt });
    const item = tasks.find((value) => value.id === task)?.item.data.details;
    const context = item ? `Задача: ${item.title}\nОписание: ${item.description}\nКритерии: ${item.criteria}\n\nЗапрос пользователя:\n` : '';
    try {
      const id = await api.run({ task, model: fields.model, endpoint: fields.endpoint, api_key: fields.key, prompt: fields.bridge ? fields.prompt : context + fields.prompt, attach_contract: fields.contract, confirmed: fields.confirmed, bridge: fields.bridge }, (event) => {
        if (event.kind === 'finished') {
          append(task, { kind: 'activity', text: developmentMessage(event.status) });
          finish();
        } else if (event.kind === 'activity') append(task, { kind: 'activity', text: event.label });
        else append(task, { kind: 'text', text: event.text });
      });
      if (activeRef.current[task] === job) { job.id = id; setActive({ ...activeRef.current }); }
    } catch (reason) {
      append(task, { kind: 'activity', text: developmentMessage(reason) });
      finish();
    }
  }

  return <div className="dev-screen" aria-label="Рабочий стол разработки">
    <aside className="dev-left" aria-label="Комната и задачи">
      <header className="dev-heading"><span className="dev-product-mark" aria-hidden="true">◈</span><h1>Рабочий стол</h1></header>
      <label className="dev-room">Комната<select value={source?.id ?? ''} onChange={(event) => { setRoomId(event.target.value); setTaskId(''); }}>
        {sources.length === 0 && <option value="">Комнаты не найдены</option>}{sources.map((item) => <option key={item.id} value={item.id}>{item.title} · {item.remote ? 'сеть' : 'локально'}</option>)}
      </select></label>
      <div className="dev-left-content">
        <section className="dev-members"><h2>Участники <small>{workspace?.members.filter((item) => !item.revoked).length ?? 0}</small></h2>
          {!workspace && <p>Нет данных комнаты</p>}
          {workspace?.members.filter((person) => !person.revoked).map((person) => {
            const tags = [...new Set(tasks.filter((task) => task.item.data.details.assignee === person.id).flatMap((task) => task.item.data.details.tags))].slice(0, 2);
            const self = person.id === workspace.actor_id;
            const online = self || source?.online.includes(person.id);
            return <div key={person.id} className="dev-member"><span className="dev-avatar" aria-hidden="true">{person.display_name.slice(0, 2).toUpperCase()}</span><div><b>{person.display_name}{self && ' · ты'}</b><small>{self && engine ? 'OpenCode' : roleLabels[person.role]}{tags.map((tag) => ` · #${tag}`).join('')}</small></div><i className={online ? 'is-online' : ''} title={online ? 'В комнате' : 'Нет данных присутствия'} /></div>;
          })}
        </section>
        <section className="dev-queue"><h2>Очередь задач <small>{queued.length}</small></h2>
          <div className="dev-segments" aria-label="Фильтр задач"><button type="button" aria-pressed={!mine} onClick={() => setMine(false)}>Все</button><button type="button" aria-pressed={mine} onClick={() => setMine(true)}>Мои</button></div>
          {Object.keys(active).length > 0 && <p role="status">Локальных запусков: {Object.keys(active).length}/4</p>}
          {queued.length === 0 && <p>Нет активных задач в этом списке.</p>}
          {queued.map((task) => <button key={task.id} className="dev-task" type="button" aria-pressed={task.id === taskId} onClick={() => setTaskId(task.id)}><i /><span><b>{task.item.data.details.title}</b><small>{statusLabel(task.item.data.status)}{task.item.data.details.tags.slice(0, 2).map((tag) => ` · #${tag}`).join('')}</small></span></button>)}
          <button className="dev-link" type="button" onClick={openBoard}>Перейти в Kanban ↗</button>
        </section>
      </div>
      <div className="dev-engine"><i className={engine ? 'is-online' : ''} /><span><b>OpenCode</b><small>{engine ? `CLI ${engine} · локально` : engine === null ? 'CLI не обнаружен' : 'Проверка CLI…'}</small></span></div>
    </aside>

    {selected && source && workspace ? <TaskPanel key={`${source.id}/${selected.id}`} task={selected} source={source} visible={visible} engine={engine} editing={editable(workspace.role)} actor={workspace.actor_id} role={workspace.role} active={active[selected.id] ?? null} atCapacity={Object.keys(active).length >= 4} feed={feeds[selected.id] ?? []} start={start} /> : <section className="dev-center">
      <header className="dev-panel-top"><strong>Запрос / Код / Diff</strong></header>
      <div className="dev-empty"><span aria-hidden="true">⌘</span><h2>Выбери задачу</h2>{!desktop && <p>Запусти desktop-приложение для работы с OpenCode.</p>}</div>
    </section>}
    <Preview visible={visible} />
  </div>;
}

function TaskPanel({ task, source, visible, engine, editing, actor, role, active, atCapacity, feed, start }: { task: TaskEntry; source: Source; visible: boolean; engine: string | null | undefined; editing: boolean; actor: string; role: Workspace['role']; active: Active | null; atCapacity: boolean; feed: Entry[]; start: (task: string, fields: StartFields) => Promise<void> }) {
  const [tab, setTab] = useState<keyof typeof tabs | 'bridge' | 'integration'>('prompt');
  const [bridgeOpened, setBridgeOpened] = useState(false);
  const [assignment, setAssignment] = useState<Assignment | null>(null);
  const [checkout, setCheckout] = useState<Checkout | null>(null);
  const [path, setPath] = useState('');
  const [binding, setBinding] = useState(false);
  const [settings, showSettings] = useState(true);
  const [model, setModel] = useState('');
  const [endpoint, setEndpoint] = useState('');
  const [prompt, setPrompt] = useState('');
  const [attach, setAttach] = useState(false);
  const [confirmed, setConfirmed] = useState(false);
  const [error, setError] = useState('');
  const [files, setFiles] = useState<string[]>([]);
  const [file, setFile] = useState('');
  const [code, setCode] = useState('');
  const [diff, setDiff] = useState<Changes | null>(null);
  const [review, setReview] = useState<Answer | null>(null);
  const [reviewing, setReviewing] = useState(false);
  const [approveReview, setApproveReview] = useState(false);
  const key = useRef<HTMLInputElement>(null);
  const log = useRef<HTMLDivElement>(null);
  const wasRunning = useRef(false);
  const ownRun = active?.task === task.id ? active : null;
  const details = task.item.data.details;
  const maySeeBridge = ['host', 'team_lead', 'reviewer'].includes(role) || (editing && details.assignee === actor);
  const mayClaim = source.remote && editing && details.assignee === actor && ['ready', 'in_progress'].includes(task.item.data.status);
  const canRun = editing && !!engine && checkout?.linked && checkout.branch && !['main', 'master'].includes(checkout.branch);

  useEffect(() => {
    let disposed = false;
    void api.checkout(task.id).then((current) => { if (!disposed) { setCheckout(current); setPath(current?.directory ?? ''); } }, () => {});
    return () => { disposed = true; };
  }, [task.id]);
  useEffect(() => { if (log.current) log.current.scrollTop = log.current.scrollHeight; }, [feed]);
  useEffect(() => {
    if (!checkout) return;
    let current = true;
    if (tab === 'code') void api.files(task.id).then((result) => { if (current) setFiles(result); }, (reason: unknown) => { if (current) setError(developmentMessage(reason)); });
    if (tab === 'diff' || wasRunning.current && !ownRun) {
      setDiff(null);
      setApproveReview(false);
      void api.diff(task.id).then((result) => { if (current) setDiff(result); }, (reason: unknown) => { if (current) setError(developmentMessage(reason)); });
    }
    wasRunning.current = !!ownRun;
    return () => { current = false; };
  }, [tab, checkout, task.id, ownRun]);
  useEffect(() => {
    if (!file) return;
    let current = true;
    void api.read(task.id, file).then((text) => { if (current) setCode(text); }, (reason: unknown) => { if (current) setError(developmentMessage(reason)); });
    return () => { current = false; };
  }, [file, task.id]);

  async function bind(event: FormEvent) {
    event.preventDefault(); setError(''); setBinding(true);
    try { setCheckout(await api.bind(task.id, path.trim())); setFile(''); setCode(''); setDiff(null); setConfirmed(false); }
    catch (reason) { setError(developmentMessage(reason)); }
    finally { setBinding(false); }
  }

  async function run(event: FormEvent) {
    event.preventDefault();
    if (!canRun || !confirmed || active || atCapacity || !prompt.trim()) return;
    const bridge = assignment ? { connection: source.id, attempt: assignment.lease.attempt_id, approved_context: assignment.instructions } : undefined;
    const fields: StartFields = { model: model.trim(), endpoint: endpoint.trim() || null, key: key.current?.value.trim() ?? '', prompt: prompt.trim(), contract: !bridge && attach, confirmed, bridge };
    if (!fields.key) { setError(developmentMessage('INVALID_KEY')); return; }
    if (key.current) key.current.value = '';
    setPrompt(''); setConfirmed(false); setError('');
    await start(task.id, fields);
  }

  async function reviewChanges() {
    if (!diff?.text || !approveReview) return;
    setReviewing(true); setApproveReview(false); setReview(null);
    try {
      const profile = await invoke<Profile | null>('ai_profile');
      if (!profile) { setError('Сначала настрой модель в AI Gateway.'); return; }
      const message = `Проведи ревью только этого Git diff. Ищи функциональные регрессии, пробелы тестирования и расхождения с назначением задачи. Не выполняй команды.\nЗадача: ${details.title}\n\n${diff.text}`;
      if (new TextEncoder().encode(message).length > 16 * 1024) { setError('Diff слишком большой для одного запроса AI Gateway (16 КиБ).'); return; }
      setReview(await invoke<Answer>('ask_ai', { profile, prompt: message, maxOutputTokens: 1024 }));
      setError('');
    } catch { setError('Не удалось получить ревью. Проверь подключение и бюджет в AI Gateway.'); }
    finally { setReviewing(false); }
  }

  return <section className="dev-center" aria-label="Редактор задачи">
    <header className="dev-panel-top dev-center-head"><div><small>ЗАДАЧА · {statusLabel(task.item.data.status)}</small><strong>{details.title}</strong></div><span className="dev-branch">⑂ {checkout?.branch || 'Нет ветки'}</span></header>
    <div className="dev-center-nav"><div className="dev-segments" aria-label="Вкладки задачи">{Object.entries(tabs).map(([id, label]) => <button type="button" key={id} aria-pressed={tab === id} onClick={() => { setError(''); setTab(id as keyof typeof tabs); }}>{label}</button>)}
      {maySeeBridge && <button type="button" aria-pressed={tab === 'bridge'} onClick={() => { setError(''); setTab('bridge'); setBridgeOpened(true); }}>Мост</button>}
      {!source.remote && role === 'host' && <button type="button" aria-pressed={tab === 'integration'} onClick={() => { setError(''); setTab('integration'); }}>Интеграция</button>}</div>
      <button type="button" className="dev-link" onClick={() => showSettings(!settings)}>{settings ? 'Скрыть настройки' : 'Подключение'}</button></div>
    {error && <p className="dev-error" role="alert">{error}</p>}
    {(!checkout || settings) && <div className="dev-connection">
      <form onSubmit={bind}><label>Папка Git worktree<input value={path} placeholder="D:\\projects\\task_login" onChange={(event) => setPath(event.target.value)} /></label><button type="submit" disabled={binding || !!active || !path.trim()}>Привязать</button></form>
      {checkout && <small>{checkout.linked ? 'Отдельный worktree' : 'Основной checkout: доступен только просмотр'} · {checkout.directory}</small>}
      {checkout && <button type="button" className="secondary" disabled={binding || !!active} onClick={() => {
        setBinding(true); setError('');
        void api.unbind(task.id).then(() => { setCheckout(null); setFile(''); setCode(''); setDiff(null); setConfirmed(false); }, (reason: unknown) => setError(developmentMessage(reason))).finally(() => setBinding(false));
      }}>Отвязать worktree</button>}
      <label>Модель OpenCode<input value={model} placeholder="openai/gpt-4.1-mini" onChange={(event) => { setModel(event.target.value); setConfirmed(false); }} /></label>
      {model.startsWith('studio/') && <label>Базовый URL совместимого API<input value={endpoint} placeholder="http://127.0.0.1:11434/v1" onChange={(event) => { setEndpoint(event.target.value); setConfirmed(false); }} /></label>}
    </div>}

    {tab === 'prompt' && <>
      <div className="dev-feed" ref={log} aria-label="Лента OpenCode" role="log">
        <details className="dev-task-context"><summary>Контекст задачи</summary><p>{details.description || 'Описание не задано.'}</p>{details.criteria && <p><b>Критерии:</b> {details.criteria}</p>}</details>
      {!feed.length && <div className="dev-empty dev-chat-empty"><span aria-hidden="true">›_</span><h2>OpenCode</h2><p>{checkout ? 'Напиши, что нужно сделать.' : 'Привяжи ветку задачи для начала.'}</p></div>}
        {feed.map((line, index) => <div key={index} className={`dev-feed-item is-${line.kind}`}><small>{line.kind === 'user' ? 'Ты' : line.kind === 'text' ? 'OpenCode' : 'Событие'}</small><div>{line.text}</div></div>)}
      </div>
      <form className="dev-composer" onSubmit={(event) => void run(event)}>
        <textarea aria-label="Запрос агенту" placeholder="Что нужно сделать в этой задаче?" rows={3} value={prompt} onChange={(event) => setPrompt(event.target.value)} disabled={!editing} />
         <div className="dev-send-settings"><label>Ключ на один запуск<input aria-label="Ключ на один запуск" type="password" ref={key} autoComplete="off" disabled={!!active || !editing} /></label>{assignment ? <span>Контекст взят из моста</span> : <label className="dev-check"><input type="checkbox" checked={attach} onChange={(event) => setAttach(event.target.checked)} />contract.json</label>}</div>
        <div className="dev-send-settings"><label className="dev-check"><input type="checkbox" checked={confirmed} onChange={(event) => setConfirmed(event.target.checked)} />Доверяю папке и разрешаю отправить контекст модели</label>
          {ownRun ? <button type="button" disabled={!ownRun.id} onClick={() => ownRun.id && void api.stop(ownRun.id).catch((reason: unknown) => setError(developmentMessage(reason)))}>Стоп</button> : <button type="submit" disabled={!canRun || !!active || atCapacity || !model.trim() || !prompt.trim() || !confirmed}>Отправить ↑</button>}</div>
      </form>
    </>}

    {tab === 'code' && <div className="dev-code" role="region" aria-label="Исходный код">
      {!checkout ? <div className="dev-empty"><p>Привяжи папку для просмотра файлов.</p></div> : <><label className="dev-code-select">Файл<select value={file} onChange={(event) => { setFile(event.target.value); setCode(''); setError(''); }}><option value="">Выбрать файл</option>{files.map((item) => <option key={item} value={item}>{item}</option>)}</select></label>{file && <pre>{code.split('\n').map((line, i) => <span className="dev-code-line" key={i}><i>{i + 1}</i>{line || ' '}</span>)}</pre>}</>}
    </div>}
    {tab === 'diff' && <div className="dev-code dev-diff" role="region" aria-label="Git Diff">
      {diff ? <><p>{diff.contract} · {diff.whitespace}</p><p className="dev-muted">Новые файлы перечислены в статусе. Проверка синтаксиса JSON не подтверждает соответствие схеме.</p>
        {diff.status && <pre className="dev-file-status">{diff.status}</pre>}
        {diff.text ? <pre>{diff.text.split('\n').map((line, i) => <span className={line.startsWith('+') ? 'diff-add' : line.startsWith('-') ? 'diff-remove' : line.startsWith('@@') ? 'diff-hunk' : ''} key={i}>{line}{'\n'}</span>)}</pre> : <p>В отслеживаемых файлах нет изменений.</p>}
        {diff.text && <div className="dev-review"><label className="dev-check"><input type="checkbox" checked={approveReview} onChange={(event) => setApproveReview(event.target.checked)} />Разрешить отправку diff модели из AI Gateway</label><button type="button" disabled={!editing || !!ownRun || reviewing || !approveReview} onClick={() => void reviewChanges()}>Отправить на ревью</button>{review && <pre>{review.text}</pre>}</div>}</> : <div className="dev-empty"><p>Подключи папку, чтобы посмотреть Git Diff.</p></div>}
    </div>}
    {bridgeOpened && maySeeBridge && <div className="dev-bridge-pane" hidden={tab !== 'bridge'}>
      <BridgePanel source={source} task={task} canClaim={mayClaim} assigned={assignment} running={!!active} visible={visible && tab === 'bridge'}
        onAssignment={(value) => { setAssignment(value); setConfirmed(false); }} openPrompt={() => setTab('prompt')} />
    </div>}
    {tab === 'integration' && !source.remote && role === 'host' && <IntegrationPanel room={source.id} task={task.id} />}
  </section>;
}

function Preview({ visible }: { visible: boolean }) {
  const [draft, setDraft] = useState('http://127.0.0.1:5173');
  const [url, setUrl] = useState('');
  const [device, setDevice] = useState<'desktop' | 'phone'>('phone');
  const [invalid, setInvalid] = useState(false);
  const [failed, setFailed] = useState(false);
  const [opening, setOpening] = useState(false);
  const surface = useRef<HTMLDivElement>(null);
  const generation = useRef(0);
  function bounds() {
    const rect = surface.current?.getBoundingClientRect();
    return rect ? { x: rect.x, y: rect.y, width: rect.width, height: rect.height } : null;
  }
  useEffect(() => {
    if (!visible || !isDesktop()) return;
    const element = surface.current;
    if (!element) return;
    const relayout = () => {
      const rectangle = bounds();
      if (rectangle) void invoke('development_preview_layout', { bounds: rectangle }).catch(() => {});
    };
    const observer = new ResizeObserver(relayout);
    observer.observe(element);
    window.addEventListener('resize', relayout);
    window.addEventListener('scroll', relayout, true);
    return () => {
      generation.current += 1;
      observer.disconnect();
      window.removeEventListener('resize', relayout);
      window.removeEventListener('scroll', relayout, true);
      void invoke('development_preview_close').catch(() => {});
      setUrl(''); setFailed(false); setOpening(false);
    };
  }, [visible]);
  async function open(event: FormEvent) {
    event.preventDefault();
    const value = previewAddress(draft);
    const rectangle = bounds();
    setInvalid(!value); setFailed(false);
    if (!value || !rectangle || opening) return;
    const current = ++generation.current;
    setOpening(true);
    try {
      await invoke('development_preview_open', { address: value, bounds: rectangle });
      if (generation.current === current) setUrl(value);
      else await invoke('development_preview_close');
    } catch { if (generation.current === current) { setUrl(''); setFailed(true); } }
    finally { if (generation.current === current) setOpening(false); }
  }
  return <aside className="dev-preview" aria-label="Preview">
    <header className="dev-panel-top"><strong>Preview</strong><div className="dev-segments" aria-label="Размер предпросмотра"><button type="button" aria-pressed={device === 'phone'} onClick={() => setDevice('phone')}>Телефон</button><button type="button" aria-pressed={device === 'desktop'} onClick={() => setDevice('desktop')}>Окно</button></div></header>
    <form className="dev-preview-url" onSubmit={(event) => void open(event)}><input aria-label="Адрес Preview" value={draft} onChange={(event) => { setDraft(event.target.value); setInvalid(false); }} /><button type="submit" disabled={!isDesktop() || opening} aria-label="Загрузить Preview" title="Загрузить / обновить">↻</button>
      {url && <button type="button" aria-label="Закрыть Preview" onClick={() => void invoke('development_preview_close').then(() => setUrl(''), () => setFailed(true))}>×</button>}
    </form>
    {invalid && <p className="dev-error" role="alert">Нужен адрес запущенного сервера: http://127.0.0.1:порт</p>}
    {failed && <p className="dev-error" role="alert">Не удалось открыть отдельный Preview WebView.</p>}
    <div className={`dev-preview-canvas is-${device}`}>
      <div className={`dev-preview-surface${url ? ' is-open' : ''}`} ref={surface}>{!url && <div className="dev-empty"><span aria-hidden="true">▣</span><h2>Предпросмотр проекта</h2><p>Укажи адрес запущенного локального сервера.</p></div>}</div>
    </div>
  </aside>;
}
