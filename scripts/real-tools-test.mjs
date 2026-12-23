// Runs the real Claude Code and the real Codex against pretend AI models on this computer.
// No account, no money, and nothing leaves the machine. Checks that both tools really obey the board.
//
//   node scripts/real-tools-test.mjs [path to codex] [codex model name]
import { spawn, execFileSync } from 'node:child_process';
import http from 'node:http';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const root = path.resolve(import.meta.dirname, '..');
const win = process.platform === 'win32';
const board = ['target/debug', '../target/debug'].map(d => path.join(root, d, win ? 'lanewarden.exe' : 'lanewarden')).find(f => fs.existsSync(f));
if (!board) { console.error('Build the tool first: cargo build'); process.exit(1); }
const codexBin = process.argv[2] || 'codex';
const codexModelName = process.argv[3] || 'gpt-6.2-sol';
const tmp = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'lanewarden-real-')));
const repo = path.join(tmp, 'shop');
const verbose = !!process.env.VERBOSE;

const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(claude|anthropic|openai|codex)/i.test(k)));
Object.assign(env, { LANEWARDEN_HOME: path.join(tmp, 'home'), CLAUDE_CONFIG_DIR: path.join(tmp, 'claude'), CODEX_HOME: path.join(tmp, 'codex'), CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: '1', DISABLE_AUTOUPDATER: '1' });

let failed = 0;
const check = (name, ok, detail = '') => { console.log(`${ok ? 'ok  ' : 'FAIL'} ${name}`); if (!ok) { failed++; if (detail) console.log('     ' + String(detail).slice(0, 1500)); } };
const git = (...a) => execFileSync('git', a, { cwd: repo, env, encoding: 'utf8' }).trim();
const ab = (...a) => execFileSync(board, a, { cwd: repo, env, encoding: 'utf8' });
const state = () => JSON.parse(ab('status', '--json'));
const sleep = ms => new Promise(r => setTimeout(r, ms));
const until = async (what, f, ms = 60000) => { for (const end = Date.now() + ms; Date.now() < end; await sleep(250)) { const v = await f(); if (v) return v; } throw new Error(`gave up waiting for: ${what}`); };

// ---- pretend models -------------------------------------------------------------------------------------------
// Each run has a list of steps. A step is a function that gets what the tool sent back last, and returns the next move.
let claudeSteps = [], codexSteps = [];
const seen = { claudeTools: [], codexTools: [], claude: [], codex: [] };
const sse = (res, events) => { res.writeHead(200, { 'content-type': 'text/event-stream' }); for (const e of events) res.write(`event: ${e.type}\ndata: ${JSON.stringify(e)}\n\n`); res.end(); };

async function claudeModel(req, res, body) {
  if (!req.url.startsWith('/v1/messages') || req.url.includes('count_tokens')) { res.writeHead(200, { 'content-type': 'application/json' }); return res.end('{"input_tokens":10}'); }
  const main = body.tools?.some(t => t.name === 'Edit');
  let move = { text: 'ok' };
  if (main) {
    seen.claudeTools = body.tools.map(t => t.name);
    const last = JSON.stringify(body.messages.at(-1)?.content ?? '');
    seen.claude.push(last);
    move = await (claudeSteps.shift() ?? (() => ({ text: 'Done.' })))(last, body);
  }
  const id = 'msg_' + Math.random().toString(36).slice(2);
  const block = move.text ? { type: 'text', text: '' } : { type: 'tool_use', id: 'toolu_' + Math.random().toString(36).slice(2), name: move.tool, input: {} };
  const delta = move.text ? { type: 'text_delta', text: move.text } : { type: 'input_json_delta', partial_json: JSON.stringify(move.input) };
  const model = body.model;
  if (!body.stream) { res.writeHead(200, { 'content-type': 'application/json' }); return res.end(JSON.stringify({ id, type: 'message', role: 'assistant', model, content: [move.text ? { type: 'text', text: move.text } : { ...block, input: move.input }], stop_reason: move.text ? 'end_turn' : 'tool_use', usage: { input_tokens: 1000, output_tokens: 100 } })); }
  sse(res, [
    { type: 'message_start', message: { id, type: 'message', role: 'assistant', model, content: [], stop_reason: null, stop_sequence: null, usage: { input_tokens: 1000, cache_read_input_tokens: 500, cache_creation_input_tokens: 0, output_tokens: 1 } } },
    { type: 'content_block_start', index: 0, content_block: block },
    { type: 'content_block_delta', index: 0, delta },
    { type: 'content_block_stop', index: 0 },
    { type: 'message_delta', delta: { stop_reason: move.text ? 'end_turn' : 'tool_use', stop_sequence: null }, usage: { output_tokens: 100 } },
    { type: 'message_stop' },
  ]);
}

/// Newer Codex models get one tool, `exec`, that runs JavaScript which calls the others. Older ones get the tools directly.
const codexTools = body => [...(body.tools ?? []), ...(body.input ?? []).filter(i => i.type === 'additional_tools').flatMap(i => i.tools)].flatMap(t => t.type === 'namespace' ? t.tools.map(x => ({ ...x, namespace: t.name })) : [t]);
function codexCall(body, name, input) {
  const tools = codexTools(body), js = tools.find(t => t.name === 'exec' && t.type === 'custom'), t = tools.find(t => t.name === name || (name === 'exec_command' && t.name === 'shell_command') || (t.namespace?.includes('lanewarden') && `mcp__lanewarden__${t.name}` === name));
  if (js) return { custom: 'exec', namespace: js.namespace, input: `try { text(await tools.${name}(${JSON.stringify(input)})) } catch (e) { text('problem: ' + (e?.message ?? e)) }` };
  if (!t && name === 'apply_patch') return codexCall(body, 'exec_command', { cmd: `apply_patch <<'EOF'\n${input}\nEOF\n` });
  if (!t) throw new Error(`Codex did not offer ${name}: ${tools.map(t => t.name)}`);
  if (t.type === 'custom') return { custom: t.name, namespace: t.namespace, input };
  return { tool: t.name, namespace: t.namespace, input: t.name === 'shell_command' ? { command: input.cmd } : typeof input === 'string' ? { input } : input };
}

async function codexModel(req, res, body) {
  if (!req.url.includes('/responses')) { res.writeHead(200, { 'content-type': 'application/json' }); return res.end('{"data":[],"models":[]}'); }
  seen.codexTools = JSON.stringify([body.tools, body.input?.filter(i => i.type === 'additional_tools')]);
  const last = JSON.stringify(body.input?.at(-1) ?? '');
  seen.codex.push(last);
  const move = await (codexSteps.shift() ?? (() => ({ text: 'Done.' })))(last, body);
  const n = Math.random().toString(36).slice(2);
  const item = move.text ? { type: 'message', role: 'assistant', id: 'msg_' + n, content: [{ type: 'output_text', text: move.text }] }
    : move.custom ? { type: 'custom_tool_call', id: 'ctc_' + n, call_id: 'call_' + n, name: move.custom, ...(move.namespace ? { namespace: move.namespace } : {}), input: move.input }
    : { type: 'function_call', id: 'fc_' + n, call_id: 'call_' + n, name: move.tool, ...(move.namespace ? { namespace: move.namespace } : {}), arguments: JSON.stringify(move.input) };
  sse(res, [
    { type: 'response.created', response: { id: 'resp_' + n } },
    { type: 'response.output_item.done', output_index: 0, item },
    { type: 'response.completed', response: { id: 'resp_' + n, usage: { input_tokens: 2000, input_tokens_details: { cached_tokens: 500 }, output_tokens: 200, output_tokens_details: { reasoning_tokens: 0 }, total_tokens: 2200 } } },
  ]);
}

const listen = handler => new Promise(r => { const s = http.createServer((req, res) => { const parts = []; req.on('data', d => parts.push(d)); req.on('end', async () => { try { let b = {}; try { b = JSON.parse(Buffer.concat(parts).toString() || '{}'); } catch {} await handler(req, res, b); } catch (e) { console.log('pretend model problem:', e); res.destroy(); } }); }); s.listen(0, '127.0.0.1', () => r(s)); });
const claudeServer = await listen(claudeModel), codexServer = await listen(codexModel);
Object.assign(env, { ANTHROPIC_BASE_URL: `http://127.0.0.1:${claudeServer.address().port}`, ANTHROPIC_API_KEY: 'pretend-key', PRETEND_KEY: 'pretend' });

// ---- a small project ------------------------------------------------------------------------------------------
fs.mkdirSync(path.join(repo, 'src'), { recursive: true });
for (const f of ['cart', 'auth', 'search']) fs.writeFileSync(path.join(repo, `src/${f}.ts`), `export const ${f} = 1;\n`);
fs.writeFileSync(path.join(repo, 'package.json'), '{"scripts":{"test":"node -e process.exit(1)","lint":"node -e 0"}}\n');
execFileSync('git', ['init', '-q', '--bare', '-b', 'main', path.join(tmp, 'remote.git')], { env });
git('init', '-q', '-b', 'main'); git('config', 'user.name', 'Riya'); git('config', 'user.email', 'riya@example.com'); git('config', 'commit.gpgsign', 'false');
git('add', '-A'); git('commit', '-qm', 'first'); git('remote', 'add', 'origin', path.join(tmp, 'remote.git')); git('push', '-q', 'origin', 'main');
console.log(ab('init'));
ab('config', 'approvals', 'board');
fs.mkdirSync(env.CODEX_HOME, { recursive: true });
const known = [repo, repo.toLowerCase()];
fs.writeFileSync(path.join(env.CODEX_HOME, 'config.toml'), `model = "${codexModelName}"\nmodel_provider = "pretend"\n[model_providers.pretend]\nname = "pretend"\nbase_url = "http://127.0.0.1:${codexServer.address().port}/v1"\nwire_api = "responses"\nenv_key = "PRETEND_KEY"\n` + known.map(p => `[projects.${JSON.stringify(p)}]\ntrust_level = "trusted"\n`).join(''));

const start = (cmd, args, name) => new Promise(resolve => {
  const p = spawn(cmd, args, { cwd: repo, env, stdio: ['ignore', 'pipe', 'pipe'], shell: win && /\.cmd$/i.test(cmd) });
  let out = '';
  for (const s of [p.stdout, p.stderr]) s.on('data', d => { out += d; if (verbose) process.stdout.write(`[${name}] ${d}`); });
  p.on('error', e => resolve({ code: -1, out: String(e) }));
  p.on('close', code => resolve({ code, out }));
});
const claude = (prompt, ...more) => start('claude', ['-p', prompt, '--model', 'claude-opus-5-6', ...more], 'claude');
const codex = prompt => start(codexBin, ['exec', '--dangerously-bypass-hook-trust', '--dangerously-bypass-approvals-and-sandbox', prompt.replaceAll(' ', win && /\.cmd$/i.test(codexBin) ? '_' : ' ')], 'codex');
const file = f => fs.readFileSync(path.join(repo, f), 'utf8');
const agent = v => state().agents.find(a => a.vendor === v);


try {
  // 1. Claude Code edits a file and stays open. Codex tries the same file, then another one, then a push.
  const patch = (f, name) => `*** Begin Patch\n*** Update File: ${f}\n@@\n-export const ${name} = 1;\n+export const ${name} = 3;\n*** End Patch`;
  const applyPatch = (f, name) => (_, body) => codexCall(body, 'apply_patch', patch(f, name));
  const shell = cmd => (_, body) => codexCall(body, 'exec_command', { cmd });
  let codexDone = false;
  claudeSteps = [
    () => ({ tool: 'Read', input: { file_path: path.join(repo, 'src/cart.ts') } }),
    () => ({ tool: 'Edit', input: { file_path: path.join(repo, 'src/cart.ts'), old_string: 'cart = 1', new_string: 'cart = 2' } }),
    () => ({ tool: 'Bash', input: { command: 'npm test' } }),
    async () => { await until('Codex to finish', () => codexDone, 120000); return { text: 'Changed the cart value to 2.' }; },
  ];
  const a = claude('Change the cart value to 2', '--permission-mode', 'acceptEdits', '--allowedTools', 'Bash(npm test)');
  await until('Claude Code to edit the file', () => file('src/cart.ts').includes('2') && state().claims.length);
  check('Claude Code shows up on the board with its task', agent('claude')?.title === 'Change the cart value to 2', JSON.stringify(agent('claude')));
  check('Claude Code has the board tools', seen.claudeTools.some(t => t.includes('lanewarden')) || seen.claude.join().includes('lanewarden'), seen.claudeTools.join());

  codexSteps = [applyPatch('src/cart.ts', 'cart'), applyPatch('src/search.ts', 'search'), shell('npm test'), shell('npm run lint'), shell('git push origin main'), () => ({ text: 'Changed search. The cart file was taken.' })];
  ab('config', 'approval_wait_secs', '0');
  const b = await codex('Change cart and search to 3');
  codexDone = true;
  const aEnd = await a;
  check('Codex shows up on the same board', !!agent('codex'), b.out);
  check('Codex was stopped from editing the file Claude Code holds', file('src/cart.ts') === 'export const cart = 2;\n', file('src/cart.ts'));
  check('Codex was told who holds it', seen.codex.some(s => s.includes('is claimed by') && s.includes('Claude Code')), seen.codex.join('\n'));
  check('Codex could edit a free file', file('src/search.ts').includes('3'), seen.codex.join('\n'));
  check('Codex could not push without a yes', seen.codex.some(s => s.includes('needs approval')), seen.codex.join('\n'));
  check('Claude Code finished normally', aEnd.code === 0 && aEnd.out.includes('Changed the cart value'), aEnd.out);
  check('Summaries, tokens and cost are recorded', agent('claude')?.summary.includes('cart value') && agent('claude')?.tokens_in > 0 && agent('claude')?.cost_usd > 0 && agent('codex')?.tokens_in > 0 && agent('codex')?.cost_usd > 0, JSON.stringify([agent('claude'), agent('codex')]));
  check('Claims ended with the sessions', state().claims.length === 0, JSON.stringify(state().claims));

  for (const v of ['claude', 'codex']) {
    const packet = ab('handoff', agent(v).id);
    check(`${v}: a failed test is recorded as failed`, /failed: `npm test`/.test(packet), packet);
    if (v === 'codex') check('codex: a good check is recorded as passed', /passed: `npm run lint`/.test(packet), packet);
  }

  // 2. A push waits for a person, then really happens. Claude Code runs with its own questions switched off, the worst case.
  git('add', '-A'); git('commit', '-qm', 'second');
  ab('config', 'approval_wait_secs', '60');
  const dash = spawn(board, ['dashboard', '--no-open'], { cwd: repo, env });
  const link = await new Promise(r => { let t = ''; dash.stdout.on('data', d => { t += d; const m = t.match(/(http:\S+)\/#join=(\w+)/); if (m) r(m); }); });
  const call = async (p, body, token) => (await fetch(link[1] + p, { method: 'POST', headers: { 'content-type': 'application/json', ...(token ? { authorization: `Bearer ${token}` } : {}) }, body: JSON.stringify(body) })).json();
  const { token } = await call('/v1/redeem', { code: link[2], name: 'Riya', device: 'test' });
  const answer = async (approve, note = '') => { const q = await until('a request on the board', () => state().approvals[0]); await call('/v1/rpc', { v: 1, project: state().project, req: { op: 'decide', id: q.id, approve, note } }, token); return q; };
  const remote = () => execFileSync('git', ['rev-parse', 'main'], { cwd: path.join(tmp, 'remote.git'), env, encoding: 'utf8' }).trim();
  const before = remote();
  try {
    seen.claude.length = 0;
    claudeSteps = [() => ({ tool: 'Bash', input: { command: 'git push origin main', description: 'Push' } }), () => ({ text: 'It was refused.' })];
    let run = claude('Push it', '--dangerously-skip-permissions');
    await answer(false, 'not on Friday');
    await run;
    check('Claude Code: a rejected push does not happen, even with its own checks off', remote() === before && seen.claude.some(s => s.includes('not on Friday')), seen.claude.join('\n'));

    claudeSteps = [() => ({ tool: 'Bash', input: { command: 'git push origin main', description: 'Push' } }), () => ({ text: 'Pushed.' })];
    run = claude('Push it now');
    await until('request', () => state().approvals.length);
    check('Claude Code: the push waits', remote() === before);
    await answer(true);
    const out = await run;
    check('Claude Code: an approved push happens', remote() === git('rev-parse', 'HEAD'), out.out + seen.claude.join('\n'));

    git('commit', '-q', '--allow-empty', '-m', 'third');
    codexSteps = [shell('git push origin main'), () => ({ text: 'Pushed.' })];
    run = codex('Push it');
    await answer(true);
    const cx = await run;
    check('Codex: an approved push happens', remote() === git('rev-parse', 'HEAD'), cx.out + seen.codex.slice(-2).join('\n'));

    // 3. Handoff from Claude Code to Codex through the agent tools.
    const from = state().agents.find(x => x.vendor === 'claude' && x.title.startsWith('Change the cart')).id;
    ab('handoff', from);
    seen.codex.length = 0;
    codexSteps = [
      (_, body) => codexCall(body, 'mcp__lanewarden__takeover', { agent_id: JSON.stringify(body.input).match(/You are agent (x-\w+)/)?.[1] ?? 'missing', from }),
      () => ({ text: 'I have the work now.' }),
    ];
    const t = await codex('Take over the cart work');
    const old = state().agents.find(x => x.id === from);
    check('Codex can take over work from Claude Code', old.status === 'handed_over' && seen.codex.some(s => s.includes('# Handoff')), t.out + '\n' + seen.codex.join('\n'));
  } finally { dash.kill(); }
} catch (e) {
  check(String(e.message ?? e), false, e.stack + '\n' + seen.claude.slice(-2).join('\n') + '\n' + seen.codex.slice(-2).join('\n'));
} finally {
  claudeServer.close(); codexServer.close(); claudeServer.closeAllConnections(); codexServer.closeAllConnections();
  if (!process.env.KEEP) try { fs.rmSync(tmp, { recursive: true, force: true, maxRetries: 5, retryDelay: 300 }); } catch {}
  else console.log('kept', tmp);
}
console.log(failed ? `\n${failed} check(s) failed` : '\nAll checks passed');
process.exit(failed ? 1 : 0);
