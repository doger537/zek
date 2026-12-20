import { useEffect, useRef, useState } from 'react';
import { networkApi, networkError, type Invitation, type NetworkView } from './network';
import { roomsApi, roleLabels, type LocalRoom } from './rooms';
import { isDesktop } from './runtime';

export function NetworkWorkspace() {
  const [state, setState] = useState<NetworkView>({ host: null, connections: [] });
  const [rooms, setRooms] = useState<LocalRoom[]>([]);
  const [roomId, setRoomId] = useState('');
  const [role, setRole] = useState<'developer' | 'observer' | 'reviewer' | 'team_lead'>('developer');
  const [invite, setInvite] = useState<Invitation | null>(null);
  const [bind, setBind] = useState('127.0.0.1');
  const [port, setPort] = useState(8000);
  const [hostname, setHostname] = useState('127.0.0.1');
  const [lan, setLan] = useState(false);
  const [rotate, setRotate] = useState(false);
  const [endpoint, setEndpoint] = useState('');
  const [certificate, setCertificate] = useState('');
  const [token, setToken] = useState('');
  const [displayName, setDisplayName] = useState('');
  const [trusted, setTrusted] = useState(false);
  const [text, setText] = useState('');
  const [selected, setSelected] = useState('');
  const [forgetConfirmed, setForgetConfirmed] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const pending = useRef<{ key: string; id: string } | null>(null);
  const locked = useRef(false);
  const desktop = isDesktop();

  useEffect(() => {
    if (!desktop) return;
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout>;
    async function refresh() {
      try {
        const [next, list] = await Promise.all([networkApi.state(), roomsApi.list()]);
        if (!cancelled) { setState(next); setRooms(list); }
      } catch (reason) { if (!cancelled) setError(networkError(reason)); }
      if (!cancelled) timer = setTimeout(() => void refresh(), 1000);
    }
    void refresh();
    return () => { cancelled = true; clearTimeout(timer); };
  }, [desktop]);

  async function action(run: () => Promise<void>) {
    if (locked.current) return;
    locked.current = true; setBusy(true); setError(null); setNotice(null);
    try { await run(); setState(await networkApi.state()); }
    catch (reason) { setError(networkError(reason)); }
    finally { locked.current = false; setBusy(false); }
  }
  const connection = state.connections.find((value) => value.id === selected) ?? state.connections[0];
  const snapshot = connection?.snapshot;
  const member = snapshot?.members.find((value) => value.id === connection?.member_id);
  const canWrite = connection?.status === 'online' && member?.role !== 'observer';

  return <div className="content">
    <div className="page-heading"><h1>Командное подключение</h1></div>
    {!desktop && <p className="notice">Подключение доступно в настольном приложении.</p>}
    {error && <p className="error" role="alert">{error}</p>}{notice && <p className="commit-notice" role="status">{notice}</p>}
    <section className="panel"><div className="panel-heading"><h2>Host на этом компьютере</h2><span className="badge">{state.host?.running ? 'Запущен' : 'Остановлен'}</span></div>
      {state.host?.running ? <div className="local-form"><p>Адрес: <code data-testid="host-endpoint">{state.host.endpoint}</code></p><label>Публичный сертификат<textarea data-testid="host-certificate" readOnly value={state.host.certificate} rows={5} /></label><p className="hint">Передайте сертификат по доверенному каналу.</p><button disabled={busy} onClick={() => void action(async () => { await networkApi.stop(); })}>Остановить Host</button></div> : <form className="local-form" onSubmit={(event) => { event.preventDefault(); void action(async () => { await networkApi.start(bind, port, hostname, lan, rotate); setRotate(false); }); }}>
        <div className="create-form"><label>Bind IP<input value={bind} onChange={(e) => setBind(e.target.value)} disabled={busy} required /></label><label>Имя или IP в сертификате<input value={hostname} onChange={(e) => setHostname(e.target.value)} disabled={busy} required /></label><label>Порт Host<input type="number" min={0} max={65535} value={port} onChange={(e) => setPort(Number(e.target.value))} disabled={busy} required /></label></div>
        <label className="checkbox-label"><input type="checkbox" checked={lan} onChange={(e) => setLan(e.target.checked)} disabled={busy} />Разрешить подключения из локальной сети</label><label className="checkbox-label"><input type="checkbox" checked={rotate} onChange={(e) => setRotate(e.target.checked)} disabled={busy} />Явно заменить сертификат — участникам понадобится новый</label><button disabled={!desktop || busy} type="submit">Запустить Host</button>
      </form>}
    </section>
    <div className="details-grid">
      <section className="panel"><div className="panel-heading"><h2>Одноразовое приглашение</h2><span className="badge">10 минут</span></div><form className="local-form" onSubmit={(event) => { event.preventDefault(); void action(async () => { setInvite(await networkApi.invitation(roomId || rooms[0]?.id || '', role)); }); }}><label>Комната приглашения<select value={roomId || rooms[0]?.id || ''} onChange={(e) => { setRoomId(e.target.value); setInvite(null); }} disabled={busy}><option value="" disabled>Сначала создайте локальную комнату</option>{rooms.map((room) => <option key={room.id} value={room.id}>{room.name}</option>)}</select></label><label>Роль приглашения<select value={role} onChange={(e) => setRole(e.target.value as typeof role)} disabled={busy}>{(['developer', 'observer', 'reviewer', 'team_lead'] as const).map((role) => <option key={role} value={role}>{roleLabels[role]}</option>)}</select></label><button disabled={!desktop || busy || rooms.length === 0} type="submit">Выдать приглашение</button>
        {invite && <><label>Код приглашения<input data-testid="invitation-token" readOnly value={invite.token} /></label><small className="hint">Действует до {new Date(invite.expires_at * 1000).toLocaleTimeString('ru-RU')}. Не публикуйте код.</small><button className="secondary" type="button" onClick={() => setInvite(null)}>Скрыть код</button></>}
        <button className="secondary" disabled={!desktop || busy || rooms.length === 0} type="button" onClick={() => void action(async () => { await networkApi.revokeInvitations(roomId || rooms[0]!.id); setInvite(null); setNotice('Все неиспользованные приглашения комнаты отозваны.'); })}>Отозвать приглашения комнаты</button>
      </form></section>
      <section className="panel"><div className="panel-heading"><h2>Подключиться к Host</h2></div><form className="local-form" onSubmit={(event) => { event.preventDefault(); void action(async () => { const id = await networkApi.join(endpoint, certificate, token, displayName, trusted); setSelected(id); setToken(''); setTrusted(false); setNotice('Подключено.'); }); }}><label>HTTPS-адрес<input value={endpoint} onChange={(e) => setEndpoint(e.target.value)} required disabled={busy} placeholder="https://192.168.1.15:8000" /></label><label>Доверенный PEM сертификат<textarea value={certificate} onChange={(e) => { setCertificate(e.target.value); setTrusted(false); }} rows={4} required disabled={busy} /></label><label>Код для входа<input type="password" value={token} onChange={(e) => setToken(e.target.value)} required disabled={busy} autoComplete="off" /></label><label>Ваше имя<input value={displayName} onChange={(e) => setDisplayName(e.target.value)} required disabled={busy} maxLength={200} /></label><label className="checkbox-label"><input type="checkbox" checked={trusted} onChange={(e) => setTrusted(e.target.checked)} disabled={busy} />Проверил PEM по доверенному каналу</label><button type="submit" disabled={!desktop || busy || !trusted}>Подключиться защищённо</button></form></section>
    </div>
    <section className="panel"><div className="panel-heading"><h2>Сетевые комнаты</h2></div><div className="room-list">{state.connections.length === 0 ? <p className="muted">Сохранённых сетевых подключений нет.</p> : state.connections.map((value) => <button key={value.id} className="room-choice" onClick={() => { setSelected(value.id); setText(''); }} disabled={busy}>{value.snapshot?.room.name ?? value.endpoint}<small>{value.status}</small></button>)}</div></section>
    {connection && <section className="panel"><div className="panel-heading"><div><h2>{snapshot?.room.name ?? 'Подключение'}</h2><p>{connection.endpoint}{member ? ` · ${roleLabels[member.role]}` : ''}</p></div><span className="badge">{connection.status}</span></div>
      <div className="local-form"><div className="send-row"><button className="secondary" disabled={busy || connection.status !== 'online'} onClick={() => void action(async () => { await networkApi.refresh(connection.id); setNotice('Credential сессии обновлён. Старый больше не действует.'); })}>Обновить сессию</button><button className="secondary" disabled={busy} onClick={() => void action(async () => { await networkApi.leave(connection.id); setSelected(''); })}>Выйти и отозвать сессию</button></div>{connection.error && <p className="hint">{networkError(connection.error)}</p>}
        {snapshot && <><ul className="scope-list">{snapshot.members.map((member) => <li key={member.id}>{member.display_name}<span>{roleLabels[member.role]} · {member.revoked ? 'Доступ отозван' : connection.presence.some((p) => p.member_id === member.id) ? 'Online' : 'Offline'}</span></li>)}</ul><div className="chat-history" aria-label="Сетевые сообщения">{snapshot.messages.map((message) => <article className="chat-message" key={message.id}><header><strong>{snapshot.members.find((member) => member.id === message.author_member_id)?.display_name}</strong><time>{new Date(message.created_at).toLocaleString('ru-RU')}</time></header><p>{message.text}</p>{message.edited_at && <small>Изменено</small>}</article>)}</div>{snapshot.has_older_messages && <p className="hint">Показаны последние 100 сообщений.</p>}</>}
        {connection.status !== 'online' && <><label className="checkbox-label"><input type="checkbox" checked={forgetConfirmed} onChange={(e) => setForgetConfirmed(e.target.checked)} />Понимаю: удаление доступа только на этом компьютере не отзывает сессию на Host. Её нужно отозвать у владельца или дождаться истечения.</label><button className="secondary" disabled={busy || !forgetConfirmed} onClick={() => void action(async () => { await networkApi.forget(connection.id, forgetConfirmed); setForgetConfirmed(false); setSelected(''); })}>Забыть подключение локально</button></>}
      </div>
      <form className="local-form" onSubmit={(event) => { event.preventDefault(); const key = JSON.stringify({ id: connection.id, text }); if (pending.current?.key !== key) pending.current = { key, id: crypto.randomUUID() }; const commandId = pending.current.id; void action(async () => { await networkApi.execute(connection.id, commandId, { type: 'post_message', text }); pending.current = null; setText(''); setNotice('Host подтвердил запись сообщения.'); }); }}><label>Сетевое сообщение<textarea value={text} onChange={(e) => setText(e.target.value)} disabled={busy || !canWrite} rows={3} maxLength={16384} /></label><button type="submit" disabled={busy || !canWrite || !text.trim()}>Отправить в комнату</button>{member?.role === 'observer' && <p className="hint">Observer может читать, но не отправлять сообщения.</p>}</form>
    </section>}
  </div>;
}
