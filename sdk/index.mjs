/** A stateless MCP client. Mutations are never retried automatically. */
export class StykError extends Error {
  constructor(message, { status, result } = {}) {
    super(message);
    this.name = 'StykError';
    this.status = status;
    this.result = result;
    this.code = /^([a-z_]+):?/.exec(message)?.[1];
  }
}

export class Styk {
  constructor({ url = 'https://styk.everruns.com/mcp', token, fetch: fetchImpl = globalThis.fetch } = {}) {
    if (!token) throw new StykError('A Styk OAuth access token or API key is required');
    this.url = new URL(url);
    if (this.url.protocol !== 'https:' && !(this.url.protocol === 'http:' && ['localhost', '127.0.0.1', '[::1]'].includes(this.url.hostname))) {
      throw new StykError('Use HTTPS, or HTTP on localhost for development');
    }
    this.token = token;
    this.fetch = fetchImpl;
    this.sequence = 0;
  }

  async call(name, args = {}, { signal } = {}) {
    const id = ++this.sequence;
    const response = await this.fetch(this.url, {
      method: 'POST', signal: signal ? AbortSignal.any([signal, AbortSignal.timeout(35_000)]) : AbortSignal.timeout(35_000),
      headers: { authorization: `Bearer ${this.token}`, 'content-type': 'application/json', accept: 'application/json, text/event-stream' },
      body: JSON.stringify({ jsonrpc: '2.0', id, method: 'tools/call', params: { name, arguments: args } }),
    });
    if (!response.ok) throw new StykError(`Styk returned HTTP ${response.status}`, { status: response.status });
    const raw = await response.text();
    let envelope;
    if (response.headers.get('content-type')?.includes('text/event-stream')) {
      for (const frame of raw.split(/\r?\n\r?\n/)) {
        const data = frame.split(/\r?\n/).filter(line => line.startsWith('data:')).map(line => line.slice(5).trimStart()).join('\n');
        if (data) { const item = JSON.parse(data); if (item.id === id) envelope = item; }
      }
    } else { envelope = JSON.parse(raw); }
    if (!envelope || envelope.id !== id) throw new StykError('Invalid MCP response');
    if (envelope.error) throw new StykError(envelope.error.message, { result: envelope.error });
    const result = envelope.result;
    if (result?.isError) throw new StykError(result.content?.filter(c => c.type === 'text').map(c => c.text).join('\n') || 'Tool failed', { result });
    if (!result || (!result.structuredContent && !Array.isArray(result.content))) throw new StykError('Invalid MCP tool result');
    return result.structuredContent ?? result;
  }

  async claimTask(taskId, { leaseSeconds = 300 } = {}) {
    return this.call('claim_task', { task_id: taskId, lease_seconds: leaseSeconds });
  }

  /** Continue from each returned cursor, including across long-poll reconnects. */
  async waitFor(taskId, { since, timeoutMs = 60_000, signal } = {}) {
    if (!Number.isFinite(timeoutMs) || timeoutMs < 0) throw new StykError('timeoutMs must be finite and nonnegative');
    const deadline = Date.now() + timeoutMs;
    let cursor = since;
    do {
      signal?.throwIfAborted();
      const page = await this.call('wait_for_updates', {
        task_id: taskId, ...(cursor === undefined ? {} : { since: cursor }),
        timeout_seconds: Math.min(25, Math.max(0, Math.ceil((deadline - Date.now()) / 1000))),
      }, { signal });
      cursor = page.next;
      if (!page.timed_out || Date.now() >= deadline || timeoutMs === 0) return page;
    } while (Date.now() < deadline);
    return { events: [], next: cursor, timed_out: true, has_more: false };
  }

  subscription(name) {
    return {
      create: options => this.call('create_subscription', { ...options, name }),
      read: options => this.call('read_subscription', { ...options, name }),
      ack: page => this.call('ack_subscription', { name, cursor: page.next, if_cursor: page.cursor, generation: page.generation }),
      delete: () => this.call('delete_subscription', { name }),
    };
  }

  /** The callback must stop on abort. CLI run terminates its subprocess for you. */
  async runTask(taskId, work, { leaseSeconds = 300 } = {}) {
    const claim = await this.claimTask(taskId, { leaseSeconds });
    const capability = { task_id: taskId, claim_token: claim.claim_token };
    const controller = new AbortController();
    let stopped = false;
    let renewal = Promise.resolve();
    let timer;
    let rejectLost;
    const lost = new Promise((_, reject) => { rejectLost = reject; });
    const tick = () => {
      timer = setTimeout(() => {
        renewal = this.call('renew_task', capability).then(() => { if (!stopped) tick(); }).catch(error => {
          controller.abort(error);
          rejectLost(error);
        });
      }, Math.max(100, leaseSeconds * 1000 / 3));
    };
    tick();
    try {
      const result = await Promise.race([Promise.resolve().then(() => work({ task: claim, signal: controller.signal })), lost]);
      stopped = true;
      clearTimeout(timer);
      await renewal;
      controller.signal.throwIfAborted();
      return await this.call('complete_task', { ...capability, result: result.result, artifacts: result.artifacts });
    } catch (error) {
      stopped = true;
      clearTimeout(timer);
      await renewal;
      if (!controller.signal.aborted) {
        controller.abort(error);
        try { await this.call('fail_task', { ...capability, reason: String(error.message ?? error).slice(0, 4096) || 'Worker failed' }); }
        catch { /* The original error wins; never settle under a replacement claim. */ }
      }
      throw error;
    } finally {
      stopped = true;
      clearTimeout(timer);
    }
  }
}
