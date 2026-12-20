import { usd, type Provider, type Settings } from './ai-types';

export const providerLabels: Record<Provider, string> = {
  open_ai: 'OpenAI', compatible: 'OpenAI-compatible', anthropic: 'Anthropic', gemini: 'Google Gemini', deep_seek: 'DeepSeek',
};
const number = new Intl.NumberFormat('ru-RU');
const paths = {
  requests: 'M4 6h16v10H9l-5 4V6z M8 10h8m-8 3h5',
  tokens: 'M4 7l8-4 8 4-8 4-8-4z M4 12l8 4 8-4 M4 17l8 4 8-4',
  charge: 'M3 5h18v14H3z M7 9v6m10-6v6m-5-1.5a1.5 1.5 0 1 0 0-3 1.5 1.5 0 0 0 0 3z',
  budget: 'M12 3l8 3v5c0 5-3 8-8 10-5-2-8-5-8-10V6l8-3z M9 12l2 2 4-5',
  route: 'M4 4h6v5H4z M14 15h6v5h-6z M7 9v8h7',
};

function Glyph({ name }: { name: keyof typeof paths }) {
  return <svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true"><path d={paths[name]} /></svg>;
}

export function AiMetrics({ settings }: { settings: Settings | null }) {
  const { meter, budget } = settings ?? {};
  const tokens = meter ? meter.prompt_tokens + meter.completion_tokens : 0;
  const usedRatio = budget && meter ? Math.min(meter.charged / budget.limit, 1) : 0;
  return <div id="gateway-overview" className="ai-metrics" aria-label="Сводка по профилю">
    <section className="ai-metric metric-blue"><h2><Glyph name="requests" /> Запросы</h2><div className="ai-metric-value" data-testid="ai-request-count">{meter ? number.format(meter.requests) : '—'}</div><p>За всё время профиля</p></section>
    <section className="ai-metric metric-violet"><h2><Glyph name="tokens" /> Токены</h2><div className="ai-metric-value">{meter ? number.format(tokens) : '—'}</div>
      <p>{meter ? `Вход ${number.format(meter.prompt_tokens)} · выход ${number.format(meter.completion_tokens)}` : 'По данным провайдера'}</p>
      {meter && tokens > 0 && <span className="ai-metric-bar token-bar" aria-hidden="true"><span style={{ width: `${meter.prompt_tokens / tokens * 100}%` }} /></span>}
    </section>
    <section className="ai-metric metric-amber"><h2><Glyph name="charge" /> Учтено</h2><div className="ai-metric-value">{meter && budget ? usd(meter.charged) : '—'}</div><p>{meter && budget ? `В резерве ${usd(meter.held)}` : 'По тарифам профиля'}</p></section>
    <section className="ai-metric metric-green"><h2><Glyph name="budget" /> Остаток бюджета</h2><div className="ai-metric-value">{meter && budget ? usd(Math.max(0, budget.limit - meter.charged)) : '—'}</div>
      <p>{budget ? `Лимит ${usd(budget.limit)}` : 'Лимит не задан'}</p>
      {meter && budget && <span className="ai-metric-bar" aria-hidden="true"><span style={{ width: `${usedRatio * 100}%` }} /></span>}
    </section>
  </div>;
}

export function AiRoute({ settings }: { settings: Settings | null }) {
  const profile = settings?.profile;
  const provider = profile && providerLabels[profile.provider];
  return <section className="panel ai-route-panel" aria-labelledby="ai-route-heading">
    <div className="panel-heading"><h2 id="ai-route-heading"><Glyph name="route" /> Маршрут запросов</h2><span className="badge">Локальный профиль</span></div>
    <div className="ai-route-diagram">
      <div className="ai-route-node"><strong>AI Gateway</strong><small>Local AI Studio</small></div>
      <span className="ai-route-wire" aria-hidden="true" />
      {profile ? <div className="ai-route-node ai-route-provider"><div><strong>{provider}</strong><code>{profile.model}</code></div><span className="ai-route-configured">Настроен</span></div>
        : <div className="ai-route-node ai-route-provider is-empty"><strong>Подключите провайдера</strong><small>Профиль не настроен</small></div>}
    </div>
  </section>;
}
