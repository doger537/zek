import { useEffect, useRef, useState, type FormEvent } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { networkApi } from './network';
import { roomsApi } from './rooms';
import { usd, type Answer, type Budget, type Settings } from './ai-types';

type Room = { kind: 'local'; room_id: string } | { kind: 'remote'; connection_id: string };
type Source = { id: string; name: string; room: Room };
type Offer = { model: string; destination: string; budget: Budget; max_output_tokens: number; profile_id: string; participants?: string[] };
type Grant = { id: string; owner: string; offer: Offer; charged: number };
type Job = { id: string; grant: Grant; requester: string; prompt: string; output_limit: number };
type Participant = { id: string; name: string };
type Reply = { type: 'listed'; member: string; grants: Grant[]; participants: Participant[] } | { type: 'inbox'; jobs: Job[] } | { type: 'finished'; answer: Answer } | { type: 'failed' | 'pending' | 'accepted' | 'published' };
type Intent = { operation: 'list' | 'inbox' }
  | { operation: 'publish'; max_output_tokens: number; participants: string[] }
  | { operation: 'submit'; id: string; grant_id: string; prompt: string; output_limit: number }
  | { operation: 'poll' | 'cancel'; id: string }
  | { operation: 'revoke'; grant_id: string }
  | { operation: 'approve'; job: Job };

const errors: Record<string, string> = {
  ACCESS_DENIED: 'Нет доступа к общему пулу этой комнаты.', FORBIDDEN: 'Нет доступа к общему пулу этой комнаты.',
  POOL_BUDGET: 'В бюджете общего ресурса не хватает средств для резерва.', budget_exceeded: 'Не хватает локального бюджета владельца.',
  POOL_BUSY: 'Очередь заполнена. Повторите позже.', POOL_EXISTS: 'Уже есть опубликованный ресурс или заявка уже обработана.',
  POOL_MISSING: 'Ресурс или заявка больше не доступны.', POOL_CHANGED: 'Заявка изменилась после просмотра. Запрос к модели не отправлен.',
  not_configured: 'Локальный профиль изменился. Отзовите прежний ресурс и опубликуйте новый.',
  invalid_budget: 'Для общего ресурса сначала настройте бюджет локального профиля.',
  invalid_output_limit: 'Укажите лимит токенов от 1 до 4096.', STORAGE: 'Хранилище временно недоступно.',
};
function describe(reason: unknown) {
  return typeof reason === 'string' && Object.hasOwn(errors, reason) ? errors[reason] ?? 'Ошибка общего пула.' : 'Операция не подтверждена. Проверьте статус заявки перед повтором.';
}
async function relay(room: Room, intent: Intent) {
  return invoke<Reply>('ai_pool', { room, intent });
}

export function AiPool({ settings, refreshMeter }: { settings: Settings | null; refreshMeter: () => Promise<void> }) {
  const [sources, setSources] = useState<Source[]>([]);
  const [roomId, setRoomId] = useState('');
  const [loadError, setLoadError] = useState(false);
  const refresh = async () => {
    const [local, remote] = await Promise.allSettled([roomsApi.list(), networkApi.state()]);
    const rooms: Source[] = local.status === 'fulfilled' ? local.value.map((room) => ({ id: `local-${room.id}`, name: `${room.name} · локальная`, room: { kind: 'local', room_id: room.id } })) : [];
    if (remote.status === 'fulfilled') {
      for (const connection of remote.value.connections) {
        if (connection.status === 'online') rooms.push({ id: `remote-${connection.id}`, name: `${connection.snapshot?.room.name ?? connection.endpoint} · сетевая`, room: { kind: 'remote', connection_id: connection.id } });
      }
    }
    setSources(rooms);
    setLoadError(local.status === 'rejected' || remote.status === 'rejected');
  };
  useEffect(() => { void refresh(); }, []);
  const current = sources.find((source) => source.id === roomId) ?? sources[0];
  return <section className="panel" aria-labelledby="ai-pool-heading">
    <div className="panel-heading"><h2 id="ai-pool-heading">Командный AI Gateway</h2></div>
    <div className="local-form">
      <div className="ai-actions"><label>AI-комната<select value={current?.id ?? ''} disabled={!current} onChange={(event) => setRoomId(event.target.value)}>
        {!current && <option value="">Нет доступных комнат</option>}{sources.map((source) => <option key={source.id} value={source.id}>{source.name}</option>)}
      </select></label><button className="secondary" type="button" onClick={() => void refresh()}>Обновить список AI-комнат</button></div>
      {loadError && <p className="hint">Часть списка комнат недоступна.</p>}
      {current && <RoomPool key={current.id} room={current.room} settings={settings} refreshMeter={refreshMeter} />}
    </div>
  </section>;
}

function RoomPool({ room, settings, refreshMeter }: { room: Room; settings: Settings | null; refreshMeter: () => Promise<void> }) {
  const [grants, setGrants] = useState<Grant[]>([]);
  const [jobs, setJobs] = useState<Job[]>([]);
  const [member, setMember] = useState('');
  const [participants, setParticipants] = useState<Participant[]>([]);
  const [restricted, setRestricted] = useState(false);
  const [allowed, setAllowed] = useState<string[]>([]);
  const [grantId, setGrantId] = useState('');
  const [prompt, setPrompt] = useState('');
  const [limit, setLimit] = useState(512);
  const [share, setShare] = useState(false);
  const [confirmed, confirm] = useState(false);
  const [queued, setQueued] = useState('');
  const [answer, setAnswer] = useState<Answer | null>(null);
  const [localResult, setLocalResult] = useState('');
  const [error, setError] = useState('');
  const [status, setStatus] = useState('');
  const [busy, setBusy] = useState(false);
  const locked = useRef(false);
  const pendingHandoff = useRef<{ id: string; text: string } | null>(null);
  const own = grants.find((grant) => grant.owner === member);
  const selected = grants.find((grant) => grant.id === grantId);

  async function refresh() {
    const listed = await relay(room, { operation: 'list' });
    if (listed.type === 'listed') { setMember(listed.member); setGrants(listed.grants); setParticipants(listed.participants); }
    const inbox = await relay(room, { operation: 'inbox' });
    if (inbox.type === 'inbox') setJobs(inbox.jobs);
  }
  useEffect(() => { void refresh().catch((reason: unknown) => setError(describe(reason))); }, []);

  useEffect(() => {
    if (!queued) return;
    let closed = false;
    let timer: ReturnType<typeof setTimeout>;
    async function poll() {
      try {
        if (!locked.current) {
          const result = await relay(room, { operation: 'poll', id: queued });
          if (closed) return;
          if (result.type === 'finished' || result.type === 'failed') {
            setQueued('');
            if (result.type === 'finished') { setAnswer(result.answer); setStatus('Ответ доставлен.'); }
            else { setError('Владелец отклонил запрос или не удалось получить ответ. Автоповтора не было.'); setStatus(''); }
            void refresh().catch(() => {});
            return;
          }
        }
      } catch (reason) {
        if (!closed) { setError(describe(reason)); setQueued(''); setStatus(''); }
        return;
      }
      if (!closed) timer = setTimeout(() => void poll(), 2200);
    }
    timer = setTimeout(() => void poll(), 2200);
    return () => { closed = true; clearTimeout(timer); };
  }, [queued, room]);

  async function run(action: () => Promise<void>) {
    if (locked.current) return;
    locked.current = true; setBusy(true); setError(''); setStatus('');
    try { await action(); }
    catch (reason) { setError(describe(reason)); }
    finally { locked.current = false; setBusy(false); }
  }

  function publish(event: FormEvent) {
    event.preventDefault();
    if (!share || !settings?.budget || (restricted && allowed.length === 0)) return;
    void run(async () => { await relay(room, { operation: 'publish', max_output_tokens: limit, participants: restricted ? allowed : [] }); setShare(false); await refresh(); });
  }
  function submit(event: FormEvent) {
    event.preventDefault();
    if (!selected || !confirmed || !prompt.trim() || queued) return;
    void run(async () => {
      const id = crypto.randomUUID();
      setAnswer(null);
      confirm(false);
      // Keep the id even if the network reply was lost so this operation isn't silently repeated.
      setQueued(id);
      try { await relay(room, { operation: 'submit', id, grant_id: selected.id, prompt, output_limit: limit }); }
      catch (reason) {
        if (typeof reason === 'string' && ['POOL_BUDGET', 'POOL_BUSY', 'ACCESS_DENIED', 'POOL_MISSING', 'INVALID_REQUEST'].includes(reason)) setQueued('');
        throw reason;
      }
      setStatus('Заявка ожидает подтверждения владельца.');
    });
  }

  return <>
    {error && <p className="error" role="alert">{error}</p>}{status && <p className="commit-notice" role="status">{status}</p>}
    <div className="planning-tools"><label>Лимит вывода для пула<input type="number" min={1} max={4096} value={limit} disabled={busy} onChange={(event) => { setLimit(Number(event.target.value)); confirm(false); }} /></label><button className="secondary" type="button" disabled={busy} onClick={() => void run(refresh)}>Обновить пул и входящие</button></div>
    <div className="details-grid ai-grid">
      <form className="ai-subform" onSubmit={publish}>
        <h3>Предложить свою модель</h3>
        {own ? <><p className="hint">Опубликовано: {own.offer.model} · учтено {usd(own.charged)} из {usd(own.offer.budget.limit)}</p><button type="button" className="secondary" disabled={busy} onClick={() => void run(async () => { await relay(room, { operation: 'revoke', grant_id: own.id }); await refresh(); })}>Отозвать общий ресурс</button></>
          : <><p className="hint">{settings?.budget ? `Модель: ${settings.profile.model}. Локальный бюджет: ${usd(settings.budget.limit)}.` : 'Для публикации нужен локальный профиль с бюджетом.'}</p>
            <label className="checkbox-label"><input type="checkbox" checked={restricted} disabled={busy || !settings?.budget || !member} onChange={(event) => setRestricted(event.target.checked)} />Ограничить доступ выбранными участниками</label>
            {restricted && <label>Кому разрешить доступ<select multiple size={Math.min(5, Math.max(2, participants.length))} value={allowed} disabled={busy} onChange={(event) => setAllowed(Array.from(event.target.selectedOptions, (option) => option.value))}>{participants.filter((participant) => participant.id !== member).map((participant) => <option key={participant.id} value={participant.id}>{participant.name}</option>)}</select></label>}
            <label className="checkbox-label"><input type="checkbox" checked={share} disabled={busy || !settings?.budget || !member} onChange={(event) => setShare(event.target.checked)} />Опубликовать модель для участников этой комнаты. Каждый вызов подтверждаю отдельно.</label><button type="submit" disabled={busy || !settings?.budget || !member || !share || !limit || (restricted && !allowed.length)}>Опубликовать общий ресурс</button></>}
      </form>
      <form className="ai-subform" onSubmit={submit}>
        <h3>Запрос к общей модели</h3>
        <label>Общая модель<select value={selected?.id ?? ''} disabled={busy || !!queued} onChange={(event) => { setGrantId(event.target.value); confirm(false); }}><option value="">Выберите ресурс</option>{grants.map((grant) => <option key={grant.id} value={grant.id}>{grant.offer.model}</option>)}</select></label>
        {selected && <p className="hint">API: {selected.offer.destination} · лимит ответа {selected.offer.max_output_tokens} · учтено {usd(selected.charged)} из {usd(selected.offer.budget.limit)}</p>}
        <label>Текст для общей модели<textarea rows={3} disabled={busy || !!queued} value={prompt} maxLength={16384} onChange={(event) => { setPrompt(event.target.value); confirm(false); }} /></label>
        <label className="checkbox-label"><input type="checkbox" checked={confirmed} disabled={busy || !selected || !!queued} onChange={(event) => confirm(event.target.checked)} />Передать этот текст владельцу ресурса через Host. При подтверждении его получит провайдер.</label>
        <button type="submit" disabled={busy || !!queued || !selected || !confirmed || !prompt.trim() || limit < 1 || limit > selected.offer.max_output_tokens}>Создать заявку</button>
        {queued && <button type="button" className="secondary" disabled={busy} onClick={() => void run(async () => { await relay(room, { operation: 'cancel', id: queued }); setQueued(''); setStatus('Заявка отменена.'); })}>Отменить до запуска</button>}
      </form>
    </div>
    {jobs.length > 0 && <div className="ai-subform"><h3>Входящие заявки для подтверждения</h3>{jobs.map((job) => <article className="ai-job" key={job.id}>
      <p className="hint">{job.grant.offer.model} · {job.grant.offer.destination} · максимум {job.output_limit} токенов</p><pre className="ai-answer">{job.prompt}</pre>
      <div className="ai-actions"><button type="button" disabled={busy} onClick={() => void run(async () => {
        try { await relay(room, { operation: 'approve', job }); setStatus('Ответ отправлен автору заявки.'); }
        finally { await Promise.allSettled([refresh(), refreshMeter()]); }
      })}>Подтвердить и вызвать модель</button><button type="button" className="secondary" disabled={busy} onClick={() => void run(async () => { await relay(room, { operation: 'cancel', id: job.id }); await refresh(); })}>Отклонить заявку</button></div>
    </article>)}</div>}
    {answer && <div className="ai-subform"><h3>Ответ общей модели</h3><pre className="ai-answer">{answer.text}</pre><p className="hint">{answer.usage ? `Токены: вход ${answer.usage.prompt_tokens ?? '—'} · выход ${answer.usage.completion_tokens ?? '—'}` : 'Провайдер не вернул расход токенов.'}{answer.truncated && ' · ответ ограничен'}</p></div>}
    <details><summary>Personal API — перенести результат из IDE вручную</summary><form className="ai-subform" onSubmit={(event) => {
      event.preventDefault();
      if (!localResult.trim()) return;
      void run(async () => {
        const command = { type: 'post_message' as const, text: `Результат из локального инструмента:\n${localResult}` };
        if (pendingHandoff.current?.text !== command.text) pendingHandoff.current = { id: crypto.randomUUID(), text: command.text };
        const id = pendingHandoff.current.id;
        if (room.kind === 'local') await roomsApi.execute(room.room_id, id, command);
        else await networkApi.execute(room.connection_id, id, command);
        pendingHandoff.current = null;
        setLocalResult(''); setStatus('Результат отправлен в чат выбранной комнаты.');
      });
    }}><label>Результат из IDE<textarea rows={4} maxLength={12000} value={localResult} disabled={busy} onChange={(event) => setLocalResult(event.target.value)} /></label><button type="submit" disabled={busy || !localResult.trim()}>Поделиться результатом в чате</button></form></details>
  </>;
}
