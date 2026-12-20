export type Provider = 'open_ai' | 'compatible' | 'anthropic' | 'gemini' | 'deep_seek';
export type Profile = { provider: Provider; base_url: string; model: string };
export type Usage = { prompt_tokens: number | null; completion_tokens: number | null; total_tokens: number | null };
export type Answer = { text: string; model: string | null; usage: Usage | null; truncated: boolean };
export type Budget = { limit: number; input_rate: number; output_rate: number; input_ceiling: number };
export type Meter = { charged: number; exact_estimates: number; held: number; requests: number; prompt_tokens: number; completion_tokens: number };
export type Settings = { profile: Profile; budget: Budget | null; meter: Meter };
export const usd = (micro: number) => `$${(micro / 1_000_000).toFixed(6)}`;
