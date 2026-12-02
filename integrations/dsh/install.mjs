#!/usr/bin/env node
// Install the local package through Cordis' supported profile patch layer.
// No npm operation is needed: the observer imports only Node builtins.
import { readFile, writeFile, mkdir, rename, access } from 'node:fs/promises';
import { constants } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { homedir } from 'node:os';
import { fileURLToPath } from 'node:url';
import { createRequire } from 'node:module';

export const id = 'local.tmux-agent-sidebar.dsh';
const begin = '# BEGIN tmux-agent-sidebar dsh (managed)';
const end = '# END tmux-agent-sidebar dsh (managed)';
const grant = { name: 'session.input.intercept', scope: 'tui/input' };
const isManagedGrant = rule => rule?.name === grant.name && rule.scope === grant.scope && !rule.activationId;
export function patchDocument(text, entry, binary, yaml, remove = false) {
  const lines = text.split('\n');
  const markers = lines.map((line, index) => ({ line: line.trimEnd(), index }))
    .filter(({ line }) => line === begin || line === end);
  if (markers.length && (markers.length !== 2 || markers[0].line !== begin || markers[1].line !== end)) {
    throw new Error('invalid managed patch markers');
  }
  if (remove && !markers.length) return text;
  if (markers.length) text = [...lines.slice(0, markers[0].index), ...lines.slice(markers[1].index + 1)].join('\n');
  const parsed = yaml.load(text);
  if (parsed !== undefined && parsed !== null && !Array.isArray(parsed)) throw new Error('profile patch must be a YAML array');
  if (!remove && JSON.stringify(parsed ?? []).includes('tmux-agent-sidebar-dsh')) throw new Error('unmanaged sidebar plugin entry already exists');
  if (remove) return text.trim() && (parsed?.length ?? 0) ? text : `${text.replace(/^\s*\[\]\s*$/m, '').trimEnd()}\n[]\n`;
  if (!parsed?.length) text = text.replace(/^\s*\[\]\s*$/m, '');
  const block = `- insert:\n    - id: tmux-agent-sidebar-dsh\n      name: ${JSON.stringify(entry)}\n      config:\n        binary: ${JSON.stringify(binary)}\n`;
  const result = `${text.trimEnd()}\n${begin}\n${block}${end}\n`;
  if (!Array.isArray(yaml.load(result))) throw new Error('invalid resulting profile patch');
  return result;
}
export function grantDocument(text, remove = false) {
  const doc = JSON.parse(text);
  if (!doc || Array.isArray(doc) || typeof doc !== 'object' || Object.keys(doc).some(k => !['grants', 'denies'].includes(k))) throw new Error('invalid grant document');
  for (const section of Object.values(doc)) {
    if (!section || Array.isArray(section) || typeof section !== 'object') throw new Error('invalid grant section');
    for (const rules of Object.values(section)) if (!Array.isArray(rules)) throw new Error('invalid grant rules');
  }
  const rules = doc.grants?.[id] ?? [];
  if (remove) {
    const remaining = rules.filter(rule => !isManagedGrant(rule));
    if (remaining.length === rules.length) return text;
    if (remaining.length) doc.grants[id] = remaining;
    else delete doc.grants[id];
  }
  else {
    if (doc.denies?.[id]?.length) throw new Error('explicit sidebar grant denial exists; resolve it before installing');
    doc.grants ??= {};
    doc.grants[id] = rules.some(isManagedGrant) ? rules : [...rules, grant];
  }
  return `${JSON.stringify(doc, null, 2)}\n`;
}
const read = async (path, fallback) => { try { return await readFile(path, 'utf8'); } catch (e) { if (e.code === 'ENOENT') return fallback; throw e; } };
async function atomic(path, text) {
  await mkdir(dirname(path), { recursive: true });
  const tmp = `${path}.sidebar-${process.pid}`;
  await writeFile(tmp, text, { mode: 0o600, flag: 'wx' }); await rename(tmp, path);
}
export async function install({ binary, home = homedir(), dshHome = process.env.DSH_HOME || join(home, '.dsh'), remove = false, nativeRoot = resolve(dirname(process.execPath), '../lib/node_modules/@deepseek-ai/dsh') }) {
  const [major, minor] = process.versions.node.split('.').map(Number);
  if (major < 24 || (major === 24 && minor < 9)) throw new Error('Node >=24.9 is required');
  const profile = join(dshHome, 'profiles/dsh-tui');
  const nativePackage = join(nativeRoot, 'package.json');
  if (!remove) {
    const native = JSON.parse(await readFile(nativePackage, 'utf8'));
    if (native.version !== '0.2.2-rc.1') throw new Error(`untested native dsh version ${native.version}; expected 0.2.2-rc.1`);
    const tui = JSON.parse(await readFile(join(profile, 'node_modules/@deepseek-harness-tui/dsh-tui/package.json'), 'utf8'));
    if (tui.version !== '0.19.0') throw new Error(`untested dsh-tui version ${tui.version}; expected 0.19.0`);
    await access(binary, constants.X_OK);
  }
  const patch = join(profile, 'cordis.patch.yml'), grants = join(home, '.dsh-tui/extension-grants.json');
  const beforePatch = await read(patch, '[]\n'), beforeGrants = await read(grants, '{}');
  const entry = join(dirname(fileURLToPath(import.meta.url)), 'index.mjs');
  const require = createRequire(nativePackage);
  const yaml = { load: text => require('js-yaml').load(text) };
  const afterPatch = patchDocument(beforePatch, entry, binary, yaml, remove);
  const afterGrants = grantDocument(beforeGrants, remove);
  // Parse both files before writing either; preserve an exact one-time backup.
  for (const [path, before, after] of [[grants,beforeGrants,afterGrants], [patch,beforePatch,afterPatch]]) {
    if (before === after) continue;
    try { await writeFile(`${path}.before-sidebar`, before, { flag: 'wx', mode: 0o600 }); }
    catch (e) { if (e.code === 'ENOENT') { await mkdir(dirname(path), { recursive: true }); await writeFile(`${path}.before-sidebar`, before, { flag: 'wx', mode: 0o600 }); } else if (e.code !== 'EEXIST') throw e; }
    await atomic(path, after);
  }
  return { patch, grants };
}
if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2), options = {};
  try {
    for (let i = 0; i < args.length; i++) {
      if (args[i] === '--remove') options.remove = true;
      else if (['--binary','--home','--dsh-home','--native-root'].includes(args[i]) && args[i+1]) {
        const key = {'--binary':'binary','--home':'home','--dsh-home':'dshHome','--native-root':'nativeRoot'}[args[i]];
        options[key] = resolve(args[++i]);
      } else throw new Error(`unknown or incomplete argument: ${args[i]}`);
    }
    if (!options.binary && !options.remove) throw new Error('--binary ABSOLUTE_PATH is required');
    await install(options);
    console.log(options.remove ? 'dsh observer removed. Restart affected dsh TUIs when convenient.' : 'dsh observer installed from this checkout. Restart affected dsh TUIs when convenient.');
  } catch (error) { console.error(`dsh setup: ${error.message}`); process.exitCode = 1; }
}
