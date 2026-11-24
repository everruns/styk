export type Artifact =
  | { kind: 'file'; path: string; version: number }
  | { kind: 'commit'; repository: string; sha: string }
  | { kind: 'external'; url: string; revision: string };
export interface Task {
  id: string;
  preview: string;
  brief: { parts: Array<Record<string, unknown>>; author: string };
  owner: string;
  state: 'ready' | 'waiting' | 'claimed' | 'blocked' | 'completed' | 'failed' | 'canceled';
  revision: number;
  result_revision: number;
  result: string | null;
  artifacts: Artifact[];
  stale: boolean;
  reviews: Array<{ id: string; reviewer: string; verdict: 'approved' | 'changes_requested'; note: string; stale: boolean }>;
  url: string;
}
export interface Page {
  events: Array<Record<string, unknown>>;
  next: string;
  has_more: boolean;
  timed_out?: boolean;
  cursor?: string;
  generation?: string;
}
export class StykError extends Error { status?: number; code?: string; result?: unknown }
export class Styk {
  constructor(options: { token: string; url?: string; fetch?: typeof fetch });
  call<T = Record<string, unknown>>(name: string, args?: Record<string, unknown>, options?: { signal?: AbortSignal }): Promise<T>;
  claimTask(taskId: string, options?: { leaseSeconds?: number }): Promise<Task & { claim_token: string }>;
  waitFor(taskId: string, options?: { since?: string; timeoutMs?: number; signal?: AbortSignal }): Promise<Page>;
  subscription(name: string): {
    create(options?: Record<string, unknown>): Promise<{ name: string; cursor: string; generation: string }>;
    read(options?: { limit?: number }): Promise<Page & { name: string; cursor: string; generation: string }>;
    ack(page: Page & { cursor: string; generation: string }): Promise<{ name: string; cursor: string; generation: string }>;
    delete(): Promise<{ deleted: boolean }>;
  };
  runTask(taskId: string, work: (context: { task: Task; signal: AbortSignal }) => Promise<{ result: string; artifacts: Artifact[] }>, options?: { leaseSeconds?: number }): Promise<Task>;
}
