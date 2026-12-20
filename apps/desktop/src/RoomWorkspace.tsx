import { useEffect, useRef, useState } from 'react';
import { isDesktop } from './runtime';
import { roleLabels, roomError, roomsApi, type LocalRoom, type RoomCommand, type Snapshot } from './rooms';

interface Pending { key: string; id: string; }
export function RoomWorkspace() {
  const [rooms, setRooms] = useState<LocalRoom[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const [name, setName] = useState('');
  const [owner, setOwner] = useState('');
  const [text, setText] = useState('');
  const [memberName, setMemberName] = useState('');
  const [role, setRole] = useState<'developer' | 'reviewer' | 'team_lead' | 'observer'>('developer');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const pending = useRef<Pending | null>(null);
  const activeRoom = useRef<string | null>(null);
  const locked = useRef(false);
  const desktop = isDesktop();

  useEffect(() => {
    if (!desktop) return;
    let cancelled = false;
    void roomsApi.list().then((value) => { if (!cancelled && !locked.current) { setRooms(value); setLoaded(true); } }).catch((reason: unknown) => { if (!cancelled && !locked.current) setError(roomError(reason)); });
    return () => { cancelled = true; };
  }, [desktop]);

  useEffect(() => {
    if (!desktop) return;
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout>;
    async function syncLocal() {
      const roomId = activeRoom.current;
      if (roomId && !locked.current) {
        try {
          const next = await roomsApi.snapshot(roomId);
          if (!cancelled && !locked.current && activeRoom.current === roomId) setSnapshot(next);
        } catch { /* Explicit read/write actions display errors; background refresh must not erase a pending command. */ }
      }
      if (!cancelled) timer = setTimeout(() => void syncLocal(), 1000);
    }
    timer = setTimeout(() => void syncLocal(), 1000);
    return () => { cancelled = true; clearTimeout(timer); };
  }, [desktop]);

  async function refresh(roomId: string | null) {
    const list = await roomsApi.list();
    setRooms(list);
    setLoaded(true);
    if (roomId) setSnapshot(await roomsApi.snapshot(roomId));
  }
  async function read(roomId: string | null) {
    if (locked.current) return;
    locked.current = true;
    setBusy(true); setError(null); setNotice(null);
    if (activeRoom.current !== roomId) { setSnapshot(null); setText(''); }
    activeRoom.current = roomId;
    try { await refresh(roomId); } catch (reason) { setError(roomError(reason)); }
    finally { locked.current = false; setBusy(false); }
  }
  async function mutate(key: string, action: (commandId: string) => Promise<string>, onCommit: () => void) {
    if (locked.current) return;
    locked.current = true;
    setBusy(true); setError(null); setNotice(null);
    if (!pending.current || pending.current.key !== key) pending.current = { key, id: crypto.randomUUID() };
    let committed = false;
    try {
      const roomId = await action(pending.current.id);
      committed = true;
      pending.current = null;
      activeRoom.current = roomId;
      onCommit();
      setNotice('Сохранено.');
      await refresh(roomId);
    } catch (reason) {
      setError(committed ? 'Запись подтверждена, но обновление экрана не удалось. Нажмите «Обновить», не отправляйте сообщение заново.' : roomError(reason));
    } finally { locked.current = false; setBusy(false); }
  }
  async function send(command: RoomCommand, clear: () => void = () => {}) {
    if (!snapshot) return;
    const roomId = snapshot.room.id;
    await mutate(JSON.stringify({ roomId, command }), async (commandId) => { await roomsApi.execute(roomId, commandId, command); return roomId; }, clear);
  }

  return <div className="content local-workspace">
    <div className="page-heading"><h1>Локальные комнаты</h1><button className="secondary" disabled={!desktop || busy} onClick={() => void read(activeRoom.current)}>Обновить</button></div>
    {!desktop && <p className="notice">Комнаты доступны в настольном приложении.</p>}
    {error && <p className="error" role="alert">{error}</p>}
    {notice && <p className="commit-notice" role="status">{notice}</p>}
    <section className="panel" aria-labelledby="create-heading"><div className="panel-heading"><h2 id="create-heading">Новая комната</h2></div>
      <form className="local-form create-form" onSubmit={(event) => { event.preventDefault(); void mutate(JSON.stringify({ name, owner }), async (commandId) => (await roomsApi.create(commandId, name, owner)).id, () => { setName(''); setOwner(''); }); }}>
        <label>Название комнаты<input value={name} disabled={busy || !desktop} onChange={(e) => setName(e.target.value)} required maxLength={200} /></label>
        <label>Имя владельца<input value={owner} disabled={busy || !desktop} onChange={(e) => setOwner(e.target.value)} required maxLength={200} /></label>
        <button disabled={!desktop || busy || !name.trim() || !owner.trim()} type="submit">Создать комнату</button>
      </form>
    </section>
    <section className="panel"><div className="panel-heading"><h2>Сохранённые комнаты</h2></div>
      <div className="room-list">{!loaded && desktop ? <p className="muted">Загрузка…</p> : rooms.length === 0 ? <p className="muted">Сохранённых комнат пока нет.</p> : rooms.map((room) => <button key={room.id} className={snapshot?.room.id === room.id ? 'room-choice selected' : 'room-choice'} disabled={busy} onClick={() => void read(room.id)} aria-pressed={snapshot?.room.id === room.id}>{room.name}</button>)}</div>
    </section>
    {snapshot && <>
      <div className="room-title"><h2>{snapshot.room.name}</h2></div>
      <div className="local-columns">
        <section className="panel" aria-labelledby="chat-heading"><div className="panel-heading"><h2 id="chat-heading">Сообщения</h2></div>
          {snapshot.has_older_messages && <p className="notice">Показаны последние 100 сообщений.</p>}
          <div className="chat-history" aria-label="Сохранённые сообщения">{snapshot.messages.length === 0 ? <p className="muted">Сообщений пока нет.</p> : snapshot.messages.map((message) => <article className="chat-message" key={message.id} data-message-id={message.id}><header><strong>{snapshot.members.find((member) => member.id === message.author_member_id)?.display_name ?? 'Участник'}</strong><time dateTime={message.created_at}>{new Date(message.created_at).toLocaleString('ru-RU')}</time></header><p>{message.text}</p>{message.edited_at && <small>Изменено</small>}</article>)}</div>
          <form className="local-form" onSubmit={(event) => { event.preventDefault(); void send({ type: 'post_message', text }, () => setText('')); }}><label>Сообщение<textarea value={text} disabled={busy} onChange={(e) => setText(e.target.value)} required rows={3} maxLength={16384} /></label><button disabled={busy || !text.trim()} type="submit">Сохранить сообщение</button></form>
        </section>
        <section className="panel" aria-labelledby="members-heading"><div className="panel-heading"><h2 id="members-heading">Участники и роли</h2></div>
          <ul className="member-list">{snapshot.members.map((member) => <li key={member.id}><div><strong>{member.display_name}</strong>{(member.role === 'host' || member.revoked) && <small>{roleLabels[member.role]}{member.revoked && ' · Доступ отозван'}</small>}{member.role !== 'host' && !member.revoked && <select aria-label={`Роль: ${member.display_name}`} value={member.role} disabled={busy} onChange={(e) => void send({ type: 'change_member_role', member_id: member.id, role: e.target.value as Exclude<typeof member.role, 'host'>, expected_version: snapshot.room.version })}>{(['developer', 'reviewer', 'team_lead', 'observer'] as const).map((value) => <option key={value} value={value}>{roleLabels[value]}</option>)}</select>}</div>{member.role !== 'host' && !member.revoked && <button className="secondary" disabled={busy} onClick={() => void send({ type: 'revoke_member', member_id: member.id, expected_version: snapshot.room.version })} aria-label={`Отозвать доступ: ${member.display_name}`}>Отозвать</button>}</li>)}</ul>
          <form className="local-form" onSubmit={(event) => { event.preventDefault(); void send({ type: 'add_member', display_name: memberName, role, expected_version: snapshot.room.version }, () => setMemberName('')); }}><label>Имя участника<input value={memberName} onChange={(e) => setMemberName(e.target.value)} disabled={busy} required maxLength={200} /></label><label>Роль участника<select value={role} disabled={busy} onChange={(e) => setRole(e.target.value as typeof role)}>{(['developer', 'reviewer', 'team_lead', 'observer'] as const).map((value) => <option key={value} value={value}>{roleLabels[value]}</option>)}</select></label><button type="submit" disabled={busy || !memberName.trim()}>Добавить запись участника</button></form>
        </section>
      </div>
    </>}
  </div>;
}
