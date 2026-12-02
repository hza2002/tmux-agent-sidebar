import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { randomUUID } from 'node:crypto';
import { isAbsolute } from 'node:path';
import { initial, metadata, fold, view, directory, clean } from './state.mjs';
import { sender } from './transport.mjs';

export const name = 'tmux-agent-sidebar-dsh';
// Resolve the host after component admission. Static injection breaks standalone
// admission on dsh-TUI 0.19.0; the bounded readiness loop below handles startup.
const exec = promisify(execFile);
const hasSequence = seq => Number.isSafeInteger(seq) && seq >= 0;

// Exported so the exact observer can be exercised with a fake public host.
export function observe(ctx, publish, warn = () => {}) {
  let binding = 0, selected = null, state = initial(process.cwd()), pending, disposed = false;
  let abort, emitTimer;
  const questions = new Map();
  const guard = fn => (...args) => { try { return fn(...args); } catch { warn('observer failed; agent execution is unaffected'); } };
  const snapshot = () => ({ binding, session_id: selected, ...view(state, questions.get(selected)) });
  const emit = () => {
    if (disposed || emitTimer) return;
    emitTimer = setTimeout(() => { emitTimer = undefined; if (!disposed) guard(() => publish(snapshot()))(); }, 0);
    emitTimer.unref?.();
  };
  async function hydrate(id, epoch, signal) {
    let observation;
    try {
      const query = ctx.get('sessionQuery', false);
      if (!query?.observeSession) throw new Error('session observation service unavailable');
      observation = await query.observeSession(id, { signal, projectionMode: 'none' });
      if (disposed || binding !== epoch || signal.aborted) return;
      const restored = initial(directory(observation.header?.cwd, state.cwd));
      restored.status = 'idle';
      // Observation can already include events delivered to the live listener.
      // Fold those at their recorded position, preserving live completion.
      const liveSequences = new Set(pending.map(event => event.seq).filter(hasSequence));
      let through = -1;
      for (const raw of observation.events) {
        const event = metadata(raw);
        if (hasSequence(raw.seq)) through = Math.max(through, raw.seq);
        if (event) fold(restored, event, !liveSequences.has(event.seq));
      }
      for (const event of pending) {
        if (!hasSequence(event.seq) || event.seq > through) fold(restored, event);
      }
      state = restored; pending = null; emit();
    } catch {
      if (!disposed && binding === epoch && !signal.aborted) {
        // Live events remain useful when replay is unavailable, but never guess Idle.
        for (const event of pending ?? []) fold(state, event);
        pending = null; warn('session baseline unavailable; using observed live events'); emit();
      }
    } finally { guard(() => observation?.[Symbol.dispose]?.())(); }
  }
  function bind(event, force) {
    const id = clean(event.sessionId, 64);
    if (!id || (!force && selected === id)) return;
    selected = id; binding++; abort?.abort(); abort = new AbortController();
    state = initial(directory(event.cwd, process.cwd())); pending = [];
    emit(); void hydrate(id, binding, abort.signal);
  }
  ctx.on('session/event', guard((session, raw) => {
    if (session.id !== selected) return;
    const event = metadata(raw); if (!event) return;
    if (pending) {
      // A stuck baseline may not grow an unbounded event queue.
      if (pending.length >= 256) { abort?.abort(); for (const e of pending) fold(state, e); pending = null; warn('baseline delayed; using live metadata'); }
      else { pending.push(event); return; }
    }
    fold(state, event); emit();
  }));
  ctx.on('agent/disposed', guard(({ agent }) => {
    questions.delete(agent.id);
    if (agent.id === selected) { abort?.abort(); pending = null; state = initial(state.cwd); emit(); }
  }));
  ctx.on('user-questions/request', async (request, next) => {
    const id = request.agent?.id, token = randomUUID();
    guard(() => { if (!id) return; if (!questions.has(id)) questions.set(id, new Set()); questions.get(id).add(token); if (id === selected) emit(); })();
    try { return await next(); }
    finally { guard(() => { const asks = questions.get(id); asks?.delete(token); if (!asks?.size) questions.delete(id); if (id === selected) emit(); })(); }
  }, { prepend: true });
  emit();
  return {
    input: guard(event => { bind(event, false); }), // Always undefined: input proceeds unchanged.
    switched: guard(event => { bind(event, true); }),
    snapshot,
    dispose() { disposed = true; abort?.abort(); clearTimeout(emitTimer); questions.clear(); },
  };
}

export function apply(ctx, config = {}) {
  if (!process.env.TMUX || !/^%\d+$/.test(process.env.TMUX_PANE ?? '')) return;
  const log = message => { try { ctx.logger?.warn?.(`${name}: ${message}`); } catch {} };
  let disposed = false, observer, transport, timer, attempts = 0, stops = [];
  ctx.effect(() => () => {
    disposed = true; clearInterval(timer); for (const stop of stops) { try { stop(); } catch {} }
    const last = observer?.snapshot(); observer?.dispose(); if (last) transport?.dispose(last);
  });
  void (async () => {
    try {
      const [{ stdout: start }, { stdout: configured }] = await Promise.all([
        exec('ps', ['-p', String(process.pid), '-o', 'lstart='], { timeout: 1000, env: { ...process.env, LC_ALL: 'C' } }),
        config.binary ? Promise.resolve({ stdout: config.binary }) : exec('tmux', ['show-option', '-gqv', '@agent_sidebar_bin'], { timeout: 1000 }),
      ]);
      if (disposed) return;
      const binary = configured.trim();
      if (!isAbsolute(binary)) throw new Error('sidebar binary must be an absolute configured path');
      transport = sender(binary, { instance: randomUUID(), pid: process.pid,
        process_start: start.trim().replace(/\s+/g, ' '), activation: Math.floor(performance.now() * 1000) }, { warn: log });
      observer = observe(ctx, value => transport.publish(value), log);
      const ready = () => {
        if (disposed) return;
        const partial = [];
        try {
          const host = ctx.get('tuiPluginHost', false);
          if (!host || !host.grants.allows(ctx, 'session.input.intercept', 'tui/input')) throw new Error('host/grant not ready');
          partial.push(host.subscribeDecision(ctx, 'tui/session-switched', observer.switched));
          partial.push(host.subscribeDecision(ctx, 'tui/input', observer.input));
          stops = partial; clearInterval(timer);
        } catch {
          for (const stop of partial) stop();
          if (++attempts >= 100) { clearInterval(timer); log('selection observation unavailable; check admission and tui/input grant, then restart dsh'); }
        }
      };
      timer = setInterval(ready, 200); timer.unref?.();
    } catch { log('cannot initialize sidebar observer; check tmux and configured sidebar binary'); }
  })();
}
