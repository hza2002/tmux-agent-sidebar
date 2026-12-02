// Only semantic metadata crosses this boundary. Never retain message/tool bodies.
import { isAbsolute } from 'node:path';
export const relevant = new Set(['turn/start', 'turn/end', 'approval/asked', 'approval/decided', 'session/title', 'working-directory/change']);
export const clean = (value, limit = 512) => typeof value === 'string'
  ? [...value.replace(/\p{Cc}/gu, ' ').trim()].slice(0, limit).join('') : '';
export const directory = (value, fallback) => typeof value === 'string' && isAbsolute(value)
  && !/\p{Cc}/u.test(value) && Buffer.byteLength(value) <= 4096 ? value : fallback;
export function initial(cwd) {
  return { cwd, title: '', status: 'unknown', turn_id: null, started_at: null, completion_id: null, approvals: new Map() };
}
export function metadata(event) {
  if (!relevant.has(event.type)) return null;
  const d = event.data ?? {};
  return { type: event.type, seq: event.seq, time: event.time,
    data: { turn: d.turn, kind: d.reason?.kind, id: clean(d.id, 64), title: clean(d.title), cwd: d.cwd } };
}
export function fold(state, event, baseline = false) {
  const d = event.data;
  switch (event.type) {
    case 'turn/start':
      state.status = 'running'; state.turn_id = String(d.turn); state.completion_id = null;
      state.started_at = Number.isFinite(event.time) && event.time > 0 ? Math.floor(event.time / 1000) : null;
      state.approvals.clear(); break;
    case 'turn/end':
      if (state.turn_id !== null && state.turn_id !== String(d.turn)) break;
      state.turn_id = String(d.turn); state.started_at = null; state.approvals.clear();
      state.completion_id = `${d.turn}:${event.seq}`;
      state.status = baseline ? 'idle' : ({completed:'completed', error:'error', aborted:'idle', interrupted:'idle', blocked:'error', 'max-tokens':'error'}[d.kind] ?? 'unknown');
      break;
    case 'approval/asked': if (d.id) state.approvals.set(d.id, 'permission'); break;
    case 'approval/decided': state.approvals.delete(d.id); break;
    case 'session/title': state.title = d.title; break;
    case 'working-directory/change': state.cwd = directory(d.cwd, state.cwd); break;
  }
  return state;
}
export function view(state, questions = new Set()) {
  const wait = state.approvals.keys().next().value ?? questions.values().next().value;
  const permission = state.approvals.size > 0;
  return { cwd: state.cwd, title: state.title, status: wait ? 'waiting' : state.status,
    turn_id: state.turn_id, started_at: state.started_at, completion_id: state.completion_id,
    wait_id: wait ? `${permission ? 'approval' : 'question'}:${wait}` : null,
    wait_reason: wait ? (permission ? 'permission' : 'question') : null };
}
