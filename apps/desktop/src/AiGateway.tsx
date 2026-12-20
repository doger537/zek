import { useEffect, useRef, useState, type FormEvent } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { isDesktop } from './runtime';
import { AiPool } from './AiPool';
import { AiMetrics, AiRoute, providerLabels } from './AiOverview';
import { type Answer, type Budget, type Profile, type Provider, type Settings } from './ai-types';
import './ai-gateway.css';

const defaults: Record<Provider, string> = { open_ai: 'https://api.openai.com/v1', compatible: '', anthropic: 'https://api.anthropic.com/v1', gemini: 'https://generativelanguage.googleapis.com/v1beta', deep_seek: 'https://api.deepseek.com/v1' };
const emptyProfile: Profile = { provider: 'open_ai', base_url: defaults.open_ai, model: '' };
const defaultBudget = { limit: '1', input: '', output: '', ceiling: '' };
function micro(value: string) {
  if (!/^\d{1,4}(\.\d{1,6})?$/.test(value)) return NaN;
  const [dollars, fraction = ''] = value.split('.');
  return Number(dollars) * 1_000_000 + Number(fraction.padEnd(6, '0'));
}
const errorMessages: Record<string, string> = {
  invalid_endpoint: 'Укажи базовый HTTPS-адрес API без логина, параметров или фрагмента. HTTP доступен только по loopback IP.',
  invalid_model: 'Укажи имя модели, которое принимает провайдер.',
  invalid_key: 'Нужен действующий ключ без пробелов. Пустой ключ допустим только для локального loopback API.',
  invalid_prompt: 'Введи непустой запрос размером до 16 КиБ.',
  invalid_output_limit: 'Лимит выхода должен быть от 1 до 4096 токенов.',
  keyring_unavailable: 'Системное хранилище ключей недоступно или запись повреждена.',
  not_configured: 'Профиль не настроен или изменился в другом окне. Перечитай настройки.',
  busy: 'Дождись завершения текущего запроса в приложении.',
  network: 'Не удалось завершить сетевой запрос. Проверь адрес и доступность API.',
  timeout: 'Провайдер не ответил вовремя. Запрос не отправлен повторно; провайдер мог его обработать.',
  authentication: 'Провайдер отклонил ключ или доступ к модели.',
  rate_limit: 'Провайдер сообщил о лимите запросов или исчерпанной квоте.',
  request_rejected: 'Провайдер не принял запрос. Проверь имя модели, API-адрес и совместимость Chat Completions.',
  provider_unavailable: 'Ошибка на стороне провайдера. Автоматического повтора не было.',
  invalid_response: 'Ответ не соответствует формату Chat Completions.',
  response_too_large: 'Ответ провайдера превысил допустимый объём.',
  no_text: 'Модель не вернула текст. Проверь модель и лимит ответа.',
  invalid_budget: 'Проверь бюджет $0.000001–1000, тарифы $0–1000 и верхнюю границу входа (до 2 млн токенов).',
  budget_exceeded: 'Лимит бюджета не позволяет зарезервировать стоимость запроса.',
  ledger_unavailable: 'Не удалось обновить локальный учёт расходов.',
};
export function describeError(error: unknown): string {
  if (typeof error === 'string' && Object.hasOwn(errorMessages, error)) {
    return errorMessages[error] ?? 'Неизвестная ошибка AI Gateway.';
  }
  return 'Не удалось завершить операцию AI Gateway.';
}

export function AiGateway() {
  const desktop = isDesktop();
  const [profile, setProfile] = useState<Profile | null>(null);
  const [settings, setSettings] = useState<Settings | null>(null);
  const [draft, setDraft] = useState(emptyProfile);
  const [budgetEnabled, enableBudget] = useState(false);
  const [budgetDraft, setBudgetDraft] = useState(defaultBudget);
  const [replaceProfile, setReplaceProfile] = useState(false);
  const [ready, setReady] = useState(false);
  const [working, setWorking] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState('');
  const [prompt, setPrompt] = useState('');
  const [outputLimit, setOutputLimit] = useState('512');
  const [confirmed, setConfirmed] = useState(false);
  const [answer, setAnswer] = useState<Answer | null>(null);
  const [context, setContext] = useState('');
  const [structured, setStructured] = useState(false);
  const keyInput = useRef<HTMLInputElement>(null);
  const locked = useRef(false);

  function applyProfile(next: Settings | null) {
    setSettings(next);
    setProfile(next?.profile ?? null);
    setDraft(next?.profile ?? emptyProfile);
    const budget = next?.budget;
    enableBudget(Boolean(budget));
    setBudgetDraft(budget ? { limit: String(budget.limit / 1_000_000), input: String(budget.input_rate / 1_000_000), output: String(budget.output_rate / 1_000_000), ceiling: String(budget.input_ceiling) } : defaultBudget);
    setReplaceProfile(false);
    setConfirmed(false);
    setAnswer(null);
    setReady(true);
  }
  useEffect(() => {
    if (!desktop) return;
    let cancelled = false;
    void invoke<Settings | null>('ai_settings').then((value) => {
      if (!cancelled) applyProfile(value);
    }).catch((reason: unknown) => {
      if (!cancelled) { setError(describeError(reason)); setReady(true); }
    });
    return () => { cancelled = true; };
  }, [desktop]);

  async function action(run: () => Promise<void>) {
    if (!desktop || !ready || locked.current) return;
    locked.current = true;
    setWorking(true); setError(null); setNotice('');
    try { await run(); }
    catch (reason) { setError(describeError(reason)); }
    finally { locked.current = false; setWorking(false); }
  }
  function save(event: FormEvent) {
    event.preventDefault();
    if (profile && !replaceProfile) return;
    void action(async () => {
      const budget: Budget | null = budgetEnabled ? { limit: micro(budgetDraft.limit), input_rate: micro(budgetDraft.input), output_rate: micro(budgetDraft.output), input_ceiling: Number(budgetDraft.ceiling) } : null;
      if (budget && Object.values(budget).some((value) => !Number.isSafeInteger(value))) throw 'invalid_budget';
      const key = keyInput.current?.value.trim() || null;
      if (keyInput.current) keyInput.current.value = '';
      await invoke<Profile>('save_ai_profile', { configuration: { profile: draft, api_key: key, budget } });
      applyProfile(await invoke<Settings | null>('ai_settings'));
      setNotice('Настройки сохранены.');
    });
  }
  function ask(event: FormEvent) {
    event.preventDefault();
    if (!profile || !confirmed || !prompt.trim() || !draftMatchesProfile) return;
    void action(async () => {
      setConfirmed(false); setAnswer(null);
      const parts = [prompt];
      if (context.trim()) parts.push(`Контекст, который выбрал пользователь:\n${context}`);
      if (structured) parts.push('Верни только JSON-объект с полями title (строка), summary (строка), steps (массив строк).');
      try {
        const result = await invoke<Answer>('ask_ai', { profile, prompt: parts.join('\n\n'), maxOutputTokens: Number(outputLimit) });
        setAnswer(result);
        if (structured && !validPlan(result.text)) setError('Ответ получен, но модель не соблюла JSON-формат title / summary / steps.');
      } finally {
        // Keep the original request error visible if refreshing the meter fails.
        try { setSettings(await invoke<Settings | null>('ai_settings')); } catch { /* Read again manually. */ }
      }
    });
  }
  const disabled = !desktop || !ready || working;
  const draftMatchesProfile = profile !== null && profile.provider === draft.provider && profile.base_url === draft.base_url && profile.model === draft.model;
  return <div className="content ai-gateway">
    <div className="ai-dashboard-header">
      <div><h1>AI Gateway</h1><p>Профиль на этом устройстве</p></div>
      <nav className="ai-dashboard-links" aria-label="Разделы AI Gateway">
        <a href="#gateway-overview">▥ Обзор</a><a href="#gateway-request">↗ Запрос</a>{desktop && <a href="#gateway-team">◉ Общий пул</a>}
      </nav>
    </div>
    {!desktop && <p className="notice">Настройки и отправка доступны только в desktop-приложении.</p>}
    {error && <p className="error" role="alert">{error}</p>}
    {notice && <p className="commit-notice" role="status">{notice}</p>}
    <AiMetrics settings={settings} />
    <div className="ai-dashboard-grid">
      <section className="panel ai-provider-panel" aria-labelledby="ai-provider-heading">
        <div className="panel-heading"><h2 id="ai-provider-heading">Профиль провайдера</h2><span className={`badge${profile ? ' success' : ''}`}>{profile ? 'Профиль сохранён' : 'Не настроен'}</span></div>
        <form className="local-form" onSubmit={save}>
          <label>Тип провайдера<select value={draft.provider} disabled={disabled} onChange={(event) => {
            const provider = event.target.value as Provider;
            if (keyInput.current) keyInput.current.value = '';
            setDraft({ ...draft, provider, base_url: defaults[provider] });
            setConfirmed(false);
          }}>{(Object.keys(providerLabels) as Provider[]).map((value) => <option value={value} key={value}>{providerLabels[value]}</option>)}</select></label>
          <label>Базовый адрес API<input type="url" value={draft.base_url} maxLength={512} required disabled={disabled} readOnly={draft.provider !== 'compatible'} placeholder="http://127.0.0.1:11434/v1" onChange={(event) => {
            if (keyInput.current) keyInput.current.value = '';
            setDraft({ ...draft, base_url: event.target.value });
            setConfirmed(false);
          }} /></label>
          <label>Имя модели<input value={draft.model} required maxLength={160} disabled={disabled} onChange={(event) => { setDraft({ ...draft, model: event.target.value }); setConfirmed(false); }} /></label>
          <label>API-ключ<input type="password" ref={keyInput} autoComplete="off" maxLength={512} disabled={disabled} required={draft.provider !== 'compatible'} /></label>
          {draft.provider === 'compatible' && <p className="hint">Для локального API ключ может быть не нужен.</p>}
          <label className="checkbox-label"><input type="checkbox" checked={budgetEnabled} disabled={disabled} onChange={(event) => enableBudget(event.target.checked)} />Применить бюджет и тарифы профиля</label>
          {budgetEnabled && <div className="geometry-fields">
            {([['limit', 'Бюджет профиля, USD'], ['input', 'Ввод, USD / млн токенов'], ['output', 'Вывод, USD / млн токенов'], ['ceiling', 'Верхняя граница входа модели, токены']] as const).map(([field, label]) => <label key={field}>{label}<input inputMode={field === 'ceiling' ? 'numeric' : 'decimal'} value={budgetDraft[field]} required disabled={disabled} onChange={(event) => setBudgetDraft({ ...budgetDraft, [field]: event.target.value })} /></label>)}
          </div>}
          {budgetEnabled && <p className="hint">Расход — оценка по указанным тарифам. Неизвестный расход не снимает резерв.</p>}
          {profile && <label className="checkbox-label"><input type="checkbox" checked={replaceProfile} disabled={disabled} onChange={(event) => setReplaceProfile(event.target.checked)} />Заменить профиль и начать новый бюджет</label>}
          <button type="submit" disabled={disabled || (!!profile && !replaceProfile)}>Сохранить подключение</button>
          <div className="ai-actions">
            <button type="button" className="secondary" disabled={disabled} onClick={() => void action(async () => { if (keyInput.current) keyInput.current.value = ''; applyProfile(await invoke<Settings | null>('ai_settings')); })}>Перечитать настройки</button>
            <button type="button" className="secondary" disabled={disabled || (!profile && !error)} onClick={() => void action(async () => {
              await invoke('forget_ai_profile');
              if (keyInput.current) keyInput.current.value = '';
              applyProfile(null);
              setNotice('Локальный профиль удалён. Ключ у провайдера не отозван.');
            })}>Удалить локальный профиль</button>
          </div>
        </form>
      </section>
      <div className="ai-dashboard-main">
      <AiRoute settings={settings} />
      <section id="gateway-request" className="panel ai-request-panel" aria-labelledby="ai-request-heading">
        <div className="panel-heading"><h2 id="ai-request-heading">Запрос к модели</h2></div>
        <form className="local-form" onSubmit={ask}>
          {profile && <p className="hint">Получатель: <code>{profile.base_url}</code> · <strong>{profile.model}</strong></p>}
          {profile && !draftMatchesProfile && <p className="hint">Сохраните изменённые настройки или перечитайте профиль перед отправкой.</p>}
          <label>Текст запроса<textarea value={prompt} disabled={disabled || !profile} rows={4} maxLength={16384} required onChange={(event) => { setPrompt(event.target.value); setConfirmed(false); }} /></label>
          <details><summary>Приложить выбранный текст или запросить JSON</summary><label>Дополнительный контекст<textarea value={context} rows={3} maxLength={12000} disabled={disabled || !profile} onChange={(event) => { setContext(event.target.value); setConfirmed(false); }} /></label><label className="checkbox-label"><input type="checkbox" checked={structured} disabled={disabled || !profile} onChange={(event) => { setStructured(event.target.checked); setConfirmed(false); }} />Проверять JSON-план: заголовок, описание и шаги</label></details>
          <label>Максимум токенов ответа<input type="number" min={1} max={4096} required value={outputLimit} disabled={disabled || !profile} onChange={(event) => { setOutputLimit(event.target.value); setConfirmed(false); }} /></label>
          <label className="checkbox-label"><input type="checkbox" checked={confirmed} disabled={disabled || !draftMatchesProfile} onChange={(event) => setConfirmed(event.target.checked)} />Отправить текст выбранному провайдеру. Запрос может быть платным.</label>
          <button type="submit" disabled={disabled || !draftMatchesProfile || !confirmed || !prompt.trim() || !outputLimit}>Отправить запрос</button>
          {working && <p className="hint" role="status">Выполняется операция…</p>}
        </form>
      </section>
    {answer && <section className="panel" aria-labelledby="ai-response-heading">
      <div className="panel-heading"><div><h2 id="ai-response-heading">Ответ модели</h2><p>{answer.model ?? 'Имя модели не возвращено провайдером'}</p></div>{answer.truncated && <span className="badge">Достигнут лимит ответа</span>}</div>
      <div className="local-form"><pre className="ai-answer">{answer.text}</pre>
        <p className="hint">{answer.usage ? `Токены: вход ${answer.usage.prompt_tokens ?? '—'} · выход ${answer.usage.completion_tokens ?? '—'} · всего ${answer.usage.total_tokens ?? '—'}` : 'Провайдер не сообщил расход токенов.'}</p>
      </div>
    </section>}
      </div>
    </div>
    {desktop && <div id="gateway-team"><AiPool settings={settings} refreshMeter={async () => setSettings(await invoke<Settings | null>('ai_settings'))} /></div>}
  </div>;
}

function validPlan(text: string) {
  try {
    const value: unknown = JSON.parse(text);
    return typeof value === 'object' && value !== null && 'title' in value && typeof value.title === 'string' && 'summary' in value && typeof value.summary === 'string' && 'steps' in value && Array.isArray(value.steps) && value.steps.every((step) => typeof step === 'string');
  } catch { return false; }
}
