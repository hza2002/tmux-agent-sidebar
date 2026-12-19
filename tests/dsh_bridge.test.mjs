import test from 'node:test';
import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { initial, metadata, fold, view } from '../integrations/dsh/state.mjs';
import { observe } from '../integrations/dsh/index.mjs';
import { sender } from '../integrations/dsh/transport.mjs';
import { grantDocument, patchDocument, install, id } from '../integrations/dsh/install.mjs';
import { createRequire } from 'node:module';
import { mkdir, mkdtemp, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
const sleep = ms => new Promise(r => setTimeout(r, ms));
const event = (type, data, seq = 1) => ({type, data, seq, time: 100000});
function host() {
  const listeners = {}, observations = [], reports = [];
  const ctx = {
    on(name, fn, options) { (listeners[name] ??= []).push({fn, options}); },
    get(name) { if (name === 'sessionQuery') return { observeSession(id) { return new Promise((resolve,reject) => observations.push({id,resolve,reject})); } }; },
  };
  const observer = observe(ctx, s => reports.push(s));
  const send = (id, e) => listeners['session/event'][0].fn({id}, e);
  const restore = (i, events = []) => observations[i].resolve({header:{cwd:'/repo'}, events, [Symbol.dispose]() { observations[i].disposed = true; }});
  return {observer, listeners, reports, observations, send, restore};
}
test('fold tracks overlapping approvals, cancellation, errors, unknown outcomes and sanitization', () => {
  const state = initial('/repo');
  fold(state, metadata(event('turn/start',{turn:1})));
  for (const id of ['one','two']) fold(state,metadata(event('approval/asked',{id})));
  fold(state,metadata(event('approval/decided',{id:'one'})));
  assert.equal(view(state).wait_id,'approval:two');
  fold(state,metadata(event('approval/decided',{id:'two'})));
  assert.equal(view(state).status,'running');
  fold(state,metadata(event('turn/end',{turn:1,reason:{kind:'aborted'}})));
  assert.equal(view(state).status,'idle');
  fold(state,metadata(event('turn/end',{turn:1,reason:{kind:'error',error:{secret:'never store'}}})));
  assert.equal(view(state).status,'error');
  assert.equal(JSON.stringify(state).includes('secret'),false);
  fold(state,metadata(event('turn/end',{turn:1,reason:{kind:'future'}})));
  assert.equal(view(state).status,'unknown');
  fold(state,metadata(event('session/title',{title:'a\nb'})));
  assert.equal(state.title,'a b');
  assert.equal(metadata(event('assistant/message',{content:'private'})),null);
});
test('authoritative selection, rapid A/B/A and same-ID switch reject stale hydration', async () => {
  const h=host(); await sleep(5); assert.equal(h.reports.at(-1).status,'unknown');
  assert.equal(h.observer.input({sessionId:'a',text:'never retain'}),undefined);
  h.observer.switched({sessionId:'b'}); h.observer.switched({sessionId:'a'});
  h.restore(1,[event('session/title',{title:'wrong'})]); h.restore(0);
  h.restore(2,[event('session/title',{title:'right'}), event('turn/start',{turn:1}), event('turn/end',{turn:1,reason:{kind:'completed'}},2)]);
  await sleep(5);
  assert.equal(h.reports.at(-1).title,'right'); assert.equal(h.reports.at(-1).status,'idle');
  assert.equal(h.reports.at(-1).binding,3);
  h.observer.switched({sessionId:'a'}); h.restore(3); await sleep(5);
  assert.equal(h.reports.at(-1).binding,4);
  assert(h.observations.every(x=>x.disposed)); h.observer.dispose();
});
test('live synchronous start/end survives hydration; parked and child events cannot publish', async () => {
  const h=host(); h.observer.input({sessionId:'parent'});
  h.send('parent',event('turn/start',{turn:2})); h.send('parent',event('turn/end',{turn:2,reason:{kind:'completed'}},4));
  h.restore(0); await sleep(5);
  assert.equal(h.reports.at(-1).status,'completed'); const count=h.reports.length;
  h.send('child',event('turn/start',{turn:3})); h.send('parked',event('turn/end',{turn:5,reason:{kind:'error'}},6));
  await sleep(5); assert.equal(h.reports.length,count);
  h.observer.dispose();
});
test('live events included in the baseline retain their sequence order', async () => {
  const h = host();
  const start = event('turn/start', {turn:2}, 5);
  const end = event('turn/end', {turn:2,reason:{kind:'completed'}}, 6);
  h.observer.input({sessionId:'parent'});
  h.send('parent', start);
  h.restore(0, [start, end]);
  await sleep(5);
  assert.equal(h.reports.at(-1).status, 'idle');

  h.observer.switched({sessionId:'parent'});
  h.send('parent', end);
  h.restore(1, [start, end]);
  await sleep(5);
  assert.equal(h.reports.at(-1).status, 'completed');
  h.observer.dispose();
});
test('question wrapper calls next exactly once and preserves result/rejection and overlapping waits', async () => {
  const h=host(); h.observer.input({sessionId:'a'}); h.restore(0); await sleep(5);
  const {fn,options}=h.listeners['user-questions/request'][0]; assert.equal(options.prepend,true);
  let calls=0, resolveAnswer; const answer={answers:['one']};
  const request=fn({agent:{id:'a'}},()=>{calls++;return new Promise(r=>resolveAnswer=r);});
  await sleep(5); assert.equal(h.reports.at(-1).wait_reason,'question');
  h.send('a',event('approval/asked',{id:'p'})); await sleep(5); assert.equal(h.reports.at(-1).wait_reason,'permission');
  resolveAnswer(answer); assert.equal(await request,answer); assert.equal(calls,1);
  h.send('a',event('approval/decided',{id:'p'})); await sleep(5); assert.equal(h.reports.at(-1).status,'idle');
  const error=new Error('original'); await assert.rejects(fn({agent:{id:'a'}},async()=>{throw error;}),e=>e===error);
  await sleep(5); assert.equal(h.reports.at(-1).wait_reason,null); h.observer.dispose();
});
test('disposal during a read never publishes; failure leaves Unknown instead of false Idle', async () => {
  const h=host(); h.observer.input({sessionId:'a'}); h.observations[0].reject(new Error('offline')); await sleep(5);
  assert.equal(h.reports.at(-1).status,'unknown');
  h.observer.switched({sessionId:'b'}); h.observer.dispose(); const count=h.reports.length; h.restore(1); await sleep(5);
  assert.equal(h.reports.length,count);
});
function fakeSpawn() {
  const calls=[];
  return {calls, spawn(binary,args,options) { const c=new EventEmitter(); c.stdin=new EventEmitter(); c.stdin.end=value=>c.payload=JSON.parse(value); c.kill=()=>{c.killed=true;c.emit('close',null);}; calls.push({binary,args,options,c}); return c; }};
}
test('sender deduplicates unchanged bursts, bounds queue, retries only latest and rejects permanently', async () => {
  const f=fakeSpawn(), s=sender('/binary',{}, {spawnProcess:f.spawn,delay:1,retry:[2],timeout:100});
  for(let i=0;i<800;i++)s.publish({binding:0,status:'unknown'});
  await sleep(5); assert.equal(f.calls.length,1);
  for(let i=1;i<=100;i++)s.publish({binding:i,status:'running'});
  assert.equal(s.pendingCount,2); f.calls[0].c.emit('close',1); await sleep(5);
  assert.equal(f.calls.length,2); assert.equal(f.calls[1].c.payload.binding,100);
  assert.equal(f.calls[1].options.shell,false); assert.equal(f.calls[1].options.detached,true); f.calls[1].c.emit('close',2);
  s.publish({status:'idle'}); await sleep(5); assert.equal(f.calls.length,2);
});
test('sender timeout kills child and release wins over pending work', t => {
  t.mock.timers.enable({apis: ['setTimeout']});
  const f = fakeSpawn();
  const s = sender('/binary', {}, {spawnProcess:f.spawn, delay:1, retry:[2], timeout:10});
  s.publish({status:'running'});
  t.mock.timers.tick(1); // Start the child after the publish delay.
  t.mock.timers.tick(9);
  assert.equal(f.calls[0].c.killed, undefined);
  t.mock.timers.tick(1);
  assert.equal(f.calls[0].c.killed, true);
  s.dispose({status:'idle'});
  assert.equal(f.calls[1].c.payload.status, 'release');
  f.calls[1].c.emit('close', 2);
  t.mock.timers.tick(20);
  assert.equal(f.calls.length, 2, 'no retry after release');
});
test('disposal tries release once when the sidebar binary is unavailable', async () => {
  const f = fakeSpawn();
  const s = sender('/binary', {}, {spawnProcess:f.spawn, delay:1, retry:[1], timeout:50});
  s.publish({status:'running'});
  await sleep(5);
  s.dispose({status:'running'});
  await sleep(5);
  assert.equal(f.calls.length, 2);
  assert.equal(f.calls[1].c.payload.status, 'release');
  f.calls[1].c.emit('error', new Error('sidebar binary missing'));
  await sleep(10);
  assert.equal(f.calls.length, 2);
  assert.equal(s.pendingCount, 0);
});
test('grant install preserves unrelated entries, is idempotent and refuses explicit denial', () => {
  const before=JSON.stringify({grants:{other:['read']},denies:{other:['write']}});
  const after=grantDocument(before); assert.equal(grantDocument(after),after);
  assert.deepEqual(JSON.parse(after).grants.other,['read']);
  assert.equal(JSON.parse(grantDocument(after,true)).grants[id],undefined);
  assert.throws(()=>grantDocument(JSON.stringify({denies:{[id]:['session.input.intercept']}})));
  assert.throws(()=>grantDocument('{bad'));
});
test('grant removal keeps other rules for the observer and preserves no-op input', () => {
  const remaining = [
    {name:'other',scope:'tui/input'},
    {name:'session.input.intercept',scope:'tui/input',activationId:'one'},
    {name:'session.input.intercept',scope:'other'},
  ];
  const before = JSON.stringify({grants:{[id]:remaining}});
  const installed = grantDocument(before);
  assert.deepEqual(JSON.parse(grantDocument(installed, true)), JSON.parse(before));
  assert.equal(grantDocument(before, true), before);
});
test('remove leaves a clean home and existing unrelated files untouched', async t => {
  const home = await mkdtemp(join(tmpdir(), 'sidebar-dsh-remove-'));
  t.after(() => rm(home, {recursive:true,force:true}));
  const options = {home,dshHome:join(home, '.dsh'),remove:true,nativeRoot:join(home, 'absent')};
  const {patch, grants} = await install(options);
  assert.deepEqual(await readdir(home), []);

  await mkdir(dirname(patch), {recursive:true});
  await mkdir(dirname(grants), {recursive:true});
  const patchText = '# Example mentioning # BEGIN tmux-agent-sidebar dsh (managed)\r\n'
    + '- insert:\r\n    - id: other\r\n      config:\r\n        note: |\r\n          # END tmux-agent-sidebar dsh (managed)\r\n';
  const grantText = '{"grants":{"other":[]}}';
  await writeFile(patch, patchText);
  await writeFile(grants, grantText);
  await install(options);
  assert.equal(await readFile(patch, 'utf8'), patchText);
  assert.equal(await readFile(grants, 'utf8'), grantText);
  assert.deepEqual(await readdir(dirname(patch)), ['cordis.patch.yml']);
  assert.deepEqual(await readdir(dirname(grants)), ['extension-grants.json']);
});
test('profile patch retains comments/other plugins and removes only managed block', t => {
  let yaml;
  try { yaml=createRequire(resolve(dirname(process.execPath),'../lib/node_modules/@deepseek-ai/dsh/package.json'))('js-yaml'); }
  catch { t.skip('installed native dsh required for setup fixture');return; }
  for(const before of ['# comment\n[]\n','# comment\n- id: other\n  config: {value: 42}\n',
    '# comment\n- id: other\n  config:\n    marker: "# BEGIN tmux-agent-sidebar dsh (managed)"\n']) {
    const after=patchDocument(before,'/path with spaces/index.mjs','/sidebar',yaml);
    assert.equal(patchDocument(after,'/path with spaces/index.mjs','/sidebar',yaml),after);
    assert.deepEqual(yaml.load(patchDocument(after,'','',yaml,true)),yaml.load(before));
    assert(after.includes('# comment'));
  }
});
test('profile patch refuses duplicate closing markers', () => {
  const before = '# BEGIN tmux-agent-sidebar dsh (managed)\n- insert: []\n'
    + '# END tmux-agent-sidebar dsh (managed)\n'.repeat(2);
  const yaml = {load() { throw new Error('ambiguous boundaries must be rejected before parsing'); }};
  assert.throws(() => patchDocument(before, '/observer', '/sidebar', yaml), /invalid managed patch markers/);
});

test('slow baseline bounds metadata and reporting failures cannot escape callbacks', async () => {
  const h=host(); h.observer.input({sessionId:'a'});
  for(let i=0;i<300;i++)h.send('a',event('session/title',{title:String(i)},i));
  await sleep(5); assert.equal(h.reports.at(-1).title,'299');
  h.restore(0,[event('session/title',{title:'stale'})]); await sleep(5);
  assert.equal(h.reports.at(-1).title,'299'); h.observer.dispose();
  const listeners={};let warned=0;
  const o=observe({on:(name,fn)=>listeners[name]=fn,get:()=>undefined},()=>{throw new Error('broken transport');},()=>warned++);
  await sleep(5); assert(warned>0);o.dispose();
});
