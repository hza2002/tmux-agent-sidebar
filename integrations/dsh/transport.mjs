import { spawn } from 'node:child_process';
// One in-flight child and one replaceable pending value; no shell or token events.
export function sender(binary, identity, { spawnProcess = spawn, delay = 100, timeout = 2000, retry = [1000, 2000, 5000, 30000], warn = () => {} } = {}) {
  let latest, previous, timer, child, closed = false, disposing = false, failures = 0, revision = 0;
  function killChild() {
    if (!child) return;
    // The hook can be waiting on ps/tmux. Kill its private process group too,
    // so a timed-out delivery cannot leave an orphan writer behind.
    try { if (Number.isInteger(child.pid)) { process.kill(-child.pid, 'SIGKILL'); return; } } catch {}
    child.kill('SIGKILL');
  }
  function schedule(ms) {
    if (!timer && !closed) { timer = setTimeout(flush, ms); timer.unref?.(); }
  }
  function flush() {
    timer = undefined;
    if (closed || child || !latest) return;
    const payload = latest, releasing = disposing; latest = undefined;
    let done = false, deadline;
    const finish = code => {
      if (done) return; done = true; clearTimeout(deadline); child = undefined;
      if (releasing) { closed = true; return; }
      if (disposing) { schedule(0); return; }
      if (code === 2) { closed = true; latest = undefined; warn('snapshot rejected; restart after checking plugin/sidebar versions'); return; }
      if (code !== 0) {
        latest ??= payload;
        if (failures === 0) warn('sidebar unavailable; retrying the latest state');
        schedule(retry[Math.min(failures++, retry.length - 1)]);
      } else { failures = 0; if (latest) schedule(delay); }
    };
    try {
      child = spawnProcess(binary, ['hook', 'dsh', 'snapshot'], { stdio: ['pipe', 'ignore', 'ignore'], shell: false, detached: true });
      child.on('error', () => finish(1));
      child.on('close', code => finish(code ?? 1));
      child.stdin.on('error', () => {});
      child.stdin.end(payload);
      deadline = setTimeout(killChild, timeout);
      deadline.unref?.();
    } catch { finish(1); }
  }
  return {
    publish(state) {
      if (closed) return;
      const signature = JSON.stringify(state);
      if (signature === previous) return;
      previous = signature;
      latest = JSON.stringify({ version: 1, ...identity, revision: ++revision, ...state });
      if (Buffer.byteLength(latest) > 65536) { latest = undefined; warn('snapshot too large'); return; }
      schedule(delay);
    },
    dispose(state) {
      if (closed || disposing) return;
      disposing = true;
      this.publish({ ...state, status: 'release' });
      clearTimeout(timer); timer = undefined;
      if (child) killChild();
      else flush();
      // Best effort release. Bulk process liveness remains authoritative on exit.
      const stop = setTimeout(() => { closed = true; latest = undefined; clearTimeout(timer); killChild(); }, timeout + 250);
      stop.unref?.();
    },
    get pendingCount() { return Number(!!child) + Number(!!latest); },
  };
}
