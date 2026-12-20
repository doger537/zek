import { useEffect, useRef, useState, type ReactNode } from 'react';
import { isDesktop } from './runtime';
import { networkApi } from './network';
import { roomsApi } from './rooms';
import { commitWorkspace, loadAttachment, loadWorkspace, workspaceError, type Source, type Submit, type Workspace } from './workspace';
import { Holst } from './Holst';
import { Kanban } from './Kanban';
import { AgentPlanning } from './AgentPlanning';
import './planning.css';

type PlanningMode = 'holst' | 'kanban' | 'agents';

export function PlanningWorkspace({ mode }: { mode: PlanningMode }) {
  const [sources, setSources] = useState<Source[]>([]);
  const [sourceId, setSourceId] = useState('');
  const [error, setError] = useState(false);
  const desktop = isDesktop();
  useEffect(() => {
    if (!desktop) return;
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout>;
    async function tick() {
      const [local, network] = await Promise.allSettled([roomsApi.list(), networkApi.state()]);
      if (cancelled) return;
      const options: Source[] = (local.status === 'fulfilled' ? local.value : []).map((room) => ({ id: room.id, title: room.name, remote: false, available: true }));
      if (network.status === 'fulfilled') {
        options.push(...network.value.connections.map((connection) => {
          const person = connection.snapshot?.members.find((member) => member.id === connection.member_id);
          const name = connection.snapshot?.room.name ?? connection.endpoint;
          return { id: connection.id, title: person ? `${name} · ${person.display_name}` : name, remote: true, available: connection.status === 'online', sequence: connection.snapshot?.sequence };
        }));
      }
      setSources(options);
      setError(local.status === 'rejected' || network.status === 'rejected');
      timer = setTimeout(() => void tick(), 1000);
    }
    void tick();
    return () => { cancelled = true; clearTimeout(timer); };
  }, [desktop]);
  const source = sources.find((item) => item.id === sourceId) ?? sources[0];
  const roomSelector = <label className="planning-room"><span>Комната планирования</span><select value={source?.id ?? ''} onChange={(event) => setSourceId(event.target.value)}>
    {sources.length === 0 && <option value="">Нет доступных комнат</option>}
    {sources.map((room) => <option key={room.id} value={room.id}>{room.title} · {room.remote ? 'Сетевая' : 'Локальная'}</option>)}
  </select></label>;
  if (mode === 'holst') return <div className="holst-shell" aria-label="Рабочее пространство Holst">
    {!desktop && <p className="notice">Открой desktop-приложение: в браузере доска недоступна.</p>}
    {error && <p role="alert" className="error">Не удалось получить часть списка комнат.</p>}
    {desktop && !source && <p className="notice">Создай локальную комнату или подключись к команде.</p>}
    {source && <RoomPlanning key={`holst-${source.id}`} source={source} mode={mode} roomSelector={roomSelector} />}
  </div>;
  if (mode === 'agents') return <div className="content planning">
    <div className="page-heading"><h1>Планирование ИИ</h1>{roomSelector}</div>
    {!desktop && <p className="notice">Откройте desktop-приложение, чтобы работать с планами.</p>}
    {error && <p role="alert" className="error">Не удалось получить часть списка комнат.</p>}
    {desktop && !source && <p className="notice">Создайте локальную комнату или подключитесь к команде.</p>}
    {source && <RoomPlanning key={`agents-${source.id}`} source={source} mode={mode} />}
  </div>;
  return <div className="content planning kanban-page">
    <div className="kanban-page-header">
      <div className="kanban-title"><span className="kanban-project-mark" aria-hidden="true">▥</span><div><p>Планирование</p><h1>{source?.title ?? 'Kanban'}</h1></div></div>
      {roomSelector}
    </div>
    {!desktop && <p className="notice">Откройте desktop-приложение: в браузере доска недоступна.</p>}
    {error && <p role="alert" className="error">Не удалось получить часть списка комнат.</p>}
    {desktop && !source && <p className="notice">Создайте локальную комнату или подключитесь к команде.</p>}
    {source && <RoomPlanning key={`${mode}-${source.id}`} source={source} mode={mode} />}
  </div>;
}

function RoomPlanning({ source, mode, roomSelector }: { source: Source; mode: PlanningMode; roomSelector?: ReactNode }) {
  const [workspace, setWorkspace] = useState<Workspace | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState(false);
  const loaded = useRef<string | undefined>(undefined);
  const active = useRef(false);
  const pending = useRef<{ id: string; key: string } | null>(null);
  const sourceRef = useRef(source);
  sourceRef.current = source;

  function apply(next: Workspace) {
    if (loaded.current !== undefined && BigInt(loaded.current) > BigInt(next.sequence)) return;
    loaded.current = next.sequence;
    setWorkspace(next);
    setLoadError(null);
  }
  useEffect(() => {
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout>;
    async function tick() {
      const current = sourceRef.current;
      if (!current.available) {
        loaded.current = undefined;
        setWorkspace(null);
      } else if (!active.current && (!current.remote || loaded.current === undefined || BigInt(current.sequence ?? 0) > BigInt(loaded.current))) {
        try {
          const next = await loadWorkspace(current);
          if (!cancelled && sourceRef.current.available && !active.current) apply(next);
        } catch (reason) {
          if (!cancelled && !active.current) { loaded.current = undefined; setLoadError(workspaceError(reason)); setWorkspace(null); }
        }
      }
      if (!cancelled) timer = setTimeout(() => void tick(), 850);
    }
    void tick();
    return () => { cancelled = true; clearTimeout(timer); };
  }, []);

  const submit: Submit = async (change) => {
    const current = sourceRef.current;
    if (active.current || !current.available) return null;
    active.current = true; setBusy(true); setError(null); setNotice(false);
    const key = JSON.stringify(change);
    if (pending.current?.key !== key) pending.current = { key, id: crypto.randomUUID() };
    let receipt = null;
    try {
      receipt = await commitWorkspace(current, pending.current.id, change);
      pending.current = null;
      setNotice(true);
      apply(await loadWorkspace(current));
    } catch (reason) {
      setError(receipt ? 'Изменение сохранено, но экран пока не обновился.' : workspaceError(reason));
      loaded.current = undefined;
    } finally { active.current = false; setBusy(false); }
    return receipt;
  };

  if (!source.available) return <>{roomSelector}<p className="notice">Подключение недоступно. Дождитесь восстановления связи.</p></>;
  if (!workspace) return <>{roomSelector}<p className="notice" role={loadError ? 'alert' : 'status'}>{loadError ?? 'Загрузка рабочего пространства…'}</p></>;
  const status = <>
    {error && <p className="error" role="alert">{error}</p>}
    {loadError && <p className="error" role="alert">{loadError}</p>}
    {notice && <p className="commit-notice" role="status">Изменение сохранено.</p>}
  </>;
  if (mode === 'agents') return <>{status}<AgentPlanning source={source} workspace={workspace} submit={submit} busy={busy} /></>;
  return mode === 'holst'
    ? <Holst workspace={workspace} submit={submit} busy={busy} roomSelector={roomSelector} status={status} download={(id) => loadAttachment(source, id)} />
    : <>{status}<Kanban workspace={workspace} submit={submit} busy={busy} /></>;
}
