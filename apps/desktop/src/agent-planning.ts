import { invoke } from '@tauri-apps/api/core';
import type { Profile } from './ai-types';
import type { Role } from './rooms';
import type { Source, TaskDetails } from './workspace';

export type ContextSource = { id: string; version: string };
export type Architecture = { summary: string; stack: string[]; modules: { name: string; purpose: string }[]; steps: string[] };
export type ProposedTask = Pick<TaskDetails, 'title' | 'description' | 'criteria' | 'priority' | 'tags'> & { deliverable: string; tools: string[]; resources: string[]; depends_on: number[] };
export type Contract = { name: string; endpoints: { method: string; path: string; description: string; auth: string; request: Record<string, unknown> | null; response: Record<string, unknown>; errors: number[] }[] };
export type Proposal = { sources: ContextSource[]; architecture: Architecture; tasks: ProposedTask[]; contract: Contract };
export type Plan = Omit<Proposal, 'tasks'> & { id: string; version: string; tasks: { id: string; tools: string[]; resources: string[]; seen_version: string }[] };
export type Capacity = { available: boolean; max_active: number; tags: string[]; tools: string[]; resources: string[] };
export type Planning = { plans: Plan[]; capacities: { member_id: string; version: string; capacity: Capacity }[] };
export type Match = { member_id: string; tags: number; active: number; limit: number };
export type PlanningCommand =
  | { action: 'publish'; proposal: Proposal }
  | { action: 'revise_contract'; plan_id: string; expected_version: string; contract: Contract }
  | { action: 'acknowledge'; plan_id: string; task_id: string; expected_version: string }
  | { action: 'set_capacity'; capacity: Capacity; expected_version: string | null }
  | { action: 'assign'; task_id: string; member_id: string; expected_version: string };
export type Stage = { step: 'architect' } | { step: 'tasks'; architecture: Architecture } | { step: 'contract'; architecture: Architecture; tasks: ProposedTask[] };
export type StageResult = { step: 'architect'; architecture: Architecture } | { step: 'tasks'; tasks: ProposedTask[] } | { step: 'contract'; contract: Contract };

export const canPublish = (role: Role) => role === 'host' || role === 'team_lead';
const room = (source: Source) => ({ kind: source.remote ? 'remote' : 'local', id: source.id });
export const generatePlanning = (source: Source, profile: Profile, sources: ContextSource[], stage: Stage) =>
  invoke<StageResult>('planning_generate', { input: { room: room(source), profile, sources, stage, confirmed: true } });
export const suggestAssignment = (source: Source, task: string) => invoke<{ sequence: string; matches: Match[] }>('planning_suggest', { room: room(source), task });

export function downloadContract(contract: Contract) {
  const url = URL.createObjectURL(new Blob([JSON.stringify(contract, null, 2)], { type: 'application/json' }));
  const link = document.createElement('a');
  link.href = url;
  link.download = 'contract.json';
  document.body.appendChild(link);
  link.click();
  link.remove();
  setTimeout(() => URL.revokeObjectURL(url), 30_000);
}
