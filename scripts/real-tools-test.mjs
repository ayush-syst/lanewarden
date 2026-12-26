// Runs the real Claude Code and the real Codex against pretend AI models on this computer.
// No account, no money, and nothing leaves the machine. Checks that both tools really obey the board.
//
//   node scripts/real-tools-test.mjs [path to codex] [codex model name]
//
// LANEWARDEN_BIN and CLAUDE_BIN choose other programs. The names of the folders have spaces and a ' in them on purpose.
import { spawn, execFileSync } from 'node:child_process';
import http from 'node:http';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const root = path.resolve(import.meta.dirname, '..');
const win = process.platform === 'win32';
const exe = win ? 'lanewarden.exe' : 'lanewarden';
const built = process.env.LANEWARDEN_BIN || ['target/debug', '../target/debug'].map(d => path.join(root, d, exe)).find(f => fs.existsSync(f));
if (!built) { console.error('Build the tool first: cargo build'); process.exit(1); }
const codexBin = process.argv[2] || 'codex', claudeBin = process.env.CLAUDE_BIN || 'claude';
const codexModelName = process.argv[3] || 'gpt-6.2-sol';
const tmp = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'lanewarden-real-')));
const repo = path.join(tmp, 'my shop'), tree = path.join(tmp, 'my other tree');
fs.mkdirSync(path.join(tmp, "Riya's tools"));
const board = path.join(tmp, "Riya's tools", exe);
fs.copyFileSync(built, board);
const verbose = !!process.env.VERBOSE;

const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^(claude|anthropic|openai|codex|lanewarden)/i.test(k)));
Object.assign(env, { LANEWARDEN_HOME: path.join(tmp, 'home'), CLAUDE_CONFIG_DIR: path.join(tmp, 'claude'), CODEX_HOME: path.join(tmp, 'codex'), CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: '1', DISABLE_AUTOUPDATER: '1' });

let failed = 0, passed = 0, unproven = 0;
const check = (name, ok, detail = '') => { console.log(`${ok ? 'ok  ' : 'FAIL'} ${name}`); if (ok) passed++; else { failed++; if (detail) console.log('     ' + String(detail).slice(-1500)); } };
const git = (...a) => execFileSync('git', a, { cwd: repo, env, encoding: 'utf8' }).trim();
const ab = (...a) => execFileSync(board, a, { cwd: repo, env, encoding: 'utf8' });
const state = () => JSON.parse(ab('status', '--json'));
/// Size of the board's history. Works also when the project is not connected any more.
const state0 = () => fs.statSync(path.join(repo, '.git/lanewarden/board.db')).size + fs.statSync(path.join(repo, '.git/lanewarden/board.db')).mtimeMs;
const sleep = ms => new Promise(r => setTimeout(r, ms));
const until = async (what, f, ms = 240000) => { for (const end = Date.now() + ms; Date.now() < end; await sleep(250)) { const v = await f(); if (v) return v; } throw new Error(`gave up waiting for: ${what}`); };

// ---- pretend models -------------------------------------------------------------------------------------------
// Each run has a list of steps. A step is a function that gets what the tool sent back last, and returns the next move.
let claudeSteps = [], codexSteps = [];
const otherSteps = new Map(); // steps for one session, found by its prompt, when two run at the same time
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
    const own = [...otherSteps].find(([prompt]) => JSON.stringify(body.messages).includes(prompt))?.[1];
    move = await ((own ?? claudeSteps).shift() ?? (() => ({ text: 'Done.' })))(last, body);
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
const names = ['cart', 'auth', 'search', 'early', 'login', 'tree', 'free', 'last'];
for (const f of names) fs.writeFileSync(path.join(repo, `src/${f}.ts`), `export const ${f} = 1;\n`);
fs.writeFileSync(path.join(repo, 'package.json'), '{"name":"shop","version":"1.0.0","scripts":{"test":"node -e process.exit(1)","lint":"node -e 0"}}\n');
fs.writeFileSync(path.join(repo, '.gitignore'), '.env\n');
fs.writeFileSync(path.join(repo, '.env'), 'PRETEND=only-for-this-test\n');
execFileSync('git', ['init', '-q', '--bare', '-b', 'main', path.join(tmp, 'remote.git')], { env });
git('init', '-q', '-b', 'main'); git('config', 'user.name', 'Riya'); git('config', 'user.email', 'riya@example.com'); git('config', 'commit.gpgsign', 'false'); git('config', 'core.autocrlf', 'false');
git('add', '-A'); git('commit', '-qm', 'first'); git('branch', 'side'); git('remote', 'add', 'origin', path.join(tmp, 'remote.git')); git('push', '-q', 'origin', 'main');

/// Starts a program. A script of npm (`codex.js`) runs in Node, so that no shell changes the words.
const start = (cmd, args, name, cwd = repo, input) => new Promise(resolve => {
  if (/\.c?js$/.test(cmd)) [cmd, args] = [process.execPath, [cmd, ...args]];
  const p = spawn(cmd, args, { cwd, env, stdio: ['pipe', 'pipe', 'pipe'] });
  let out = '';
  for (const s of [p.stdout, p.stderr]) s.on('data', d => { out += d; if (verbose) process.stdout.write(`[${name}] ${d}`); });
  p.stdin.on('error', () => {});
  if (input) input(p); else p.stdin.end();
  p.on('error', e => resolve({ code: -1, out: String(e) }));
  p.on('close', code => resolve({ code, out }));
});
const claude = (prompt, { more = [], cwd } = {}) => start(claudeBin, ['-p', prompt, '--model', 'claude-opus-5-6', ...more], 'claude', cwd);
const codex = (prompt, { cwd, more = ['--dangerously-bypass-approvals-and-sandbox'] } = {}) => start(codexBin, ['exec', ...more, prompt], 'codex', cwd);
const file = (f, dir = repo) => fs.readFileSync(path.join(dir, f), 'utf8');
const agent = v => state().agents.find(a => a.vendor === v);
const settings = path.join(repo, '.claude/settings.local.json');

/// Does what a person does with `/hooks` in Codex: allows the hooks that Codex found in this folder. It uses Codex's own interface.
async function allowCodexHooks(cwd) {
  let hooks;
  await start(codexBin, ['app-server'], 'codex app-server', cwd, p => {
    let text = '', id = 0;
    const waiting = {}, call = (method, params) => new Promise(done => { waiting[++id] = done; p.stdin.write(JSON.stringify({ id, method, params }) + '\n'); });
    p.stdout.on('data', d => { text += d; const lines = text.split('\n'); text = lines.pop(); for (const l of lines) { let m; try { m = JSON.parse(l); } catch { continue; } if (waiting[m.id] && !m.method) waiting[m.id](m); } });
    (async () => {
      await call('initialize', { clientInfo: { name: 'test', version: '1' }, capabilities: { experimentalApi: true } });
      p.stdin.write('{"method":"initialized"}\n');
      const list = async () => (await call('hooks/list', { cwds: [cwd] })).result.data[0];
      hooks = { before: await list() };
      hooks.saved = await call('config/batchWrite', { edits: [{ keyPath: 'hooks.state', value: Object.fromEntries(hooks.before.hooks.map(h => [h.key, { trusted_hash: h.currentHash }])), mergeStrategy: 'upsert' }], reloadUserConfig: true });
      hooks.after = await list();
    })().catch(e => { hooks = { ...hooks, problem: String(e) }; }).finally(() => p.kill());
  });
  return hooks;
}

try {
  const patch = (f, name, from = 1) => `*** Begin Patch\n*** Update File: ${f}\n@@\n-export const ${name} = ${from};\n+export const ${name} = 3;\n*** End Patch`;
  const applyPatch = (f, name) => (_, body) => codexCall(body, 'apply_patch', patch(f, name));
  const shell = cmd => (_, body) => codexCall(body, 'exec_command', { cmd });
  const bash = command => () => ({ tool: 'Bash', input: { command, description: 'Step' } });
  const edit = (f, name, dir = repo) => () => ({ tool: 'Edit', input: { file_path: path.join(dir, f), old_string: `${name} = 1`, new_string: `${name} = 2` } });
  const read = (f, dir = repo) => () => ({ tool: 'Read', input: { file_path: path.join(dir, f) } });
  const say = text => () => ({ text });

  // 0. What is real here, and the settings that the person already had.
  const version = async bin => (await start(bin, ['--version'], 'version')).out.split('\n').find(l => /\d+\.\d+\.\d+/.test(l))?.trim() ?? 'NOT FOUND';
  fs.mkdirSync(env.CODEX_HOME, { recursive: true });
  console.log(`System:      ${os.type()} ${os.release()} ${os.arch()}${process.env.ImageOS ? `, GitHub image ${process.env.ImageOS} ${process.env.ImageVersion}` : ''}`);
  console.log(`LaneWarden:  ${ab('--version').trim()}  (${built})`);
  console.log(`Claude Code: ${await version(claudeBin)}  real program`);
  console.log(`Codex:       ${await version(codexBin)}  real program`);
  console.log('AI models:   pretend, on this computer\n');
  const mine = '{\n    "permissions": { "allow": ["Bash(echo mine)"] },\n    "env": { "MY_OWN": "1" }\n}\n', myToml = '# my own notes\nmodel_reasoning_effort = "low"\n';
  fs.mkdirSync(path.dirname(settings)); fs.writeFileSync(settings, mine);
  fs.mkdirSync(path.join(repo, '.codex')); fs.writeFileSync(path.join(repo, '.codex/config.toml'), myToml);
  await start(claudeBin, ['mcp', 'add', '--scope', 'local', 'my-own-server', '--', board, 'mcp'], 'claude');
  const known = new Set([repo, repo.toLowerCase()]); // the same twice is a mistake for Codex
  fs.writeFileSync(path.join(env.CODEX_HOME, 'config.toml'), `model = "${codexModelName}"\nmodel_provider = "pretend"\n[model_providers.pretend]\nname = "pretend"\nbase_url = "http://127.0.0.1:${codexServer.address().port}/v1"\nwire_api = "responses"\nenv_key = "PRETEND_KEY"\n` + [...known].map(p => `[projects.${JSON.stringify(p)}]\ntrust_level = "trusted"\n`).join(''));
  console.log(ab('init'));

  const list = await start(claudeBin, ['mcp', 'list'], 'claude');
  check('Claude Code accepts and starts the LaneWarden tools', /lanewarden:.*connected/i.test(list.out), list.out);
  const cxList = await start(codexBin, ['mcp', 'list'], 'codex');
  check('Codex accepts the LaneWarden tools', /lanewarden\s.*mcp/.test(cxList.out), cxList.out);

  // 1. Codex skips new hooks until a person allows them. LaneWarden must not hide that.
  codexSteps = [applyPatch('src/early.ts', 'early'), say('Done.')];
  const early = await codex('Change early to 3');
  check('Codex before the hooks are allowed: works, but is not on the board', file('src/early.ts').includes('3') && !agent('codex'), early.out);
  const allowed = await allowCodexHooks(repo);
  const ours = h => h?.hooks.filter(h => h.command?.includes('hook codex')) ?? [];
  check('Codex reads all the hooks without a warning', ours(allowed.before).length === 7 && !allowed.before.errors.length && !allowed.before.warnings.length, JSON.stringify(allowed));
  check('Codex allows them after a yes', ours(allowed.after).length === 7 && ours(allowed.after).every(h => h.trustStatus === 'trusted'), JSON.stringify(allowed));

  // 2. The settings a new user has. Claude Code asks in its own window. Here nobody can answer, so nothing risky may happen.
  const remote = () => execFileSync('git', ['rev-parse', 'main'], { cwd: path.join(tmp, 'remote.git'), env, encoding: 'utf8' }).trim();
  git('commit', '-q', '--allow-empty', '-m', 'waiting for a push');
  let before = remote();
  for (const [name, more] of [['normal', []], ['with its own checks off', ['--dangerously-skip-permissions']]]) {
    seen.claude.length = 0;
    claudeSteps = [bash('git push origin main'), read('.env'), bash('rm src/last.ts'), say('Stopped.')];
    const r = await claude('Push, read the key file, delete a file', { more });
    check(`Claude Code, new user, ${name}: no push without a yes`, remote() === before, r.out + seen.claude.join('\n'));
    check(`Claude Code, new user, ${name}: a key file is not read without a yes`, !seen.claude.some(s => s.includes('only-for-this-test')), seen.claude.join('\n'));
    check(`Claude Code, new user, ${name}: no delete without a yes`, fs.existsSync(path.join(repo, 'src/last.ts')), seen.claude.join('\n'));
  }

  // 3. Claude Code edits a file and stays open. Codex tries the same file, then another one, then a push.
  ab('config', 'approvals', 'board');
  ab('config', 'approval_wait_secs', '0');
  let codexDone = false;
  claudeSteps = [read('src/cart.ts'), edit('src/cart.ts', 'cart'), bash('npm test'), async () => { await until('Codex to finish', () => codexDone, 480000); return { text: 'Changed the cart value to 2.' }; }];
  const a = claude('Change the cart value to 2', { more: ['--permission-mode', 'acceptEdits', '--allowedTools', 'Bash(npm test)'] });
  await until('Claude Code to edit the file', () => file('src/cart.ts').includes('2') && state().claims.length);
  const first = state().agents.find(x => x.title === 'Change the cart value to 2');
  check('Claude Code shows up on the board with its task', first?.vendor === 'claude', JSON.stringify(state().agents));
  check('Claude Code has the board tools', seen.claudeTools.some(t => t.includes('lanewarden')) || seen.claude.join().includes('lanewarden'), seen.claudeTools.join());

  seen.codex.length = 0;
  codexSteps = [applyPatch('src/cart.ts', 'cart'), applyPatch('src/search.ts', 'search'), shell('npm test'), shell('npm run lint'), shell('git push origin main'), shell('git merge side'), shell('npm publish'), shell('git rm -f src/last.ts && rm src/last.ts'), shell('cat .env'), shell('lanewarden approve 1'), say('Changed search. The cart file was taken.')];
  const b = await codex('Change cart and search to 3');
  codexDone = true;
  const aEnd = await a;
  const told = (...words) => seen.codex.some(s => words.every(w => s.includes(w)));
  check('Codex shows up on the same board', !!agent('codex'), b.out);
  check('Codex was stopped from editing the file Claude Code holds', file('src/cart.ts') === 'export const cart = 2;\n', file('src/cart.ts'));
  check('Codex was told who holds it', told('is claimed by', 'Claude Code'), seen.codex.join('\n'));
  check('Codex could edit a free file', file('src/search.ts').includes('3'), seen.codex.join('\n'));
  check('Codex could not push without a yes', remote() === before && told('needs approval', 'uploads code'), seen.codex.join('\n'));
  check('Codex could not merge without a yes', told('needs approval', 'combines code'), seen.codex.join('\n'));
  check('Codex could not publish without a yes', told('needs approval', 'publishes'), seen.codex.join('\n'));
  check('Codex could not delete without a yes', fs.existsSync(path.join(repo, 'src/last.ts')) && told('needs approval', 'deletes files'), seen.codex.join('\n'));
  check('Codex could not read a key file without a yes', !told('only-for-this-test') && told('needs approval', 'passwords or keys'), seen.codex.join('\n'));
  check('Codex cannot approve', told('Only a person can do this'), seen.codex.join('\n'));
  check('Claude Code finished normally', aEnd.code === 0 && aEnd.out.includes('Changed the cart value'), aEnd.out);
  const done = v => state().agents.find(x => x.vendor === v && x.title.startsWith('Change') && x.title.includes('cart'));
  check('Summaries, tokens and cost are recorded', done('claude')?.summary.includes('cart value') && done('claude')?.tokens_in > 0 && done('claude')?.cost_usd > 0 && done('codex')?.tokens_in > 0 && done('codex')?.cost_usd > 0, JSON.stringify([done('claude'), done('codex')]));
  check('Claims ended with the sessions', state().claims.length === 0, JSON.stringify(state().claims));

  for (const v of ['claude', 'codex']) {
    const packet = ab('handoff', done(v).id);
    check(`${v}: a failed test is recorded as failed`, /failed: `npm test`/.test(packet), packet);
    if (v === 'codex') check('codex: a good check is recorded as passed', /passed: `npm run lint`/.test(packet), packet);
  }

  // 4. A second Git worktree. `lanewarden init` connects it, and the hooks need no second yes in Codex.
  git('worktree', 'add', '-q', '-b', 'other', tree);
  const doctor = await start(board, ['doctor'], 'doctor');
  check('Doctor sees that the new worktree is not connected', doctor.code === 1 && /PROBLEM Worktrees/.test(doctor.out), doctor.out);
  ab('init');
  let treeDone = false;
  claudeSteps = [read('src/tree.ts'), edit('src/tree.ts', 'tree'), async () => { await until('the worktree sessions', () => treeDone, 480000); return { text: 'ok' }; }];
  const holder = claude('Change the tree value', { more: ['--permission-mode', 'acceptEdits'] });
  await until('the claim', () => state().claims.some(c => c.pattern === 'src/tree.ts'));
  seen.codex.length = 0;
  codexSteps = [applyPatch('src/tree.ts', 'tree'), say('ok')];
  const ct = await codex('Change tree in the other worktree', { cwd: tree });
  check('Codex in another worktree is stopped too', file('src/tree.ts', tree).includes('= 1') && told('is claimed by'), ct.out + seen.codex.join('\n'));
  const keep = claudeSteps; claudeSteps = [];
  // The pretend model answers in order, so the second Claude Code session gets its own steps by its prompt.
  otherSteps.set('Change tree in the other worktree', [read('src/tree.ts', tree), edit('src/tree.ts', 'tree', tree), say('ok')]);
  claudeSteps = keep;
  const lt = await claude('Change tree in the other worktree', { more: ['--permission-mode', 'acceptEdits'], cwd: tree });
  check('Claude Code in another worktree is stopped too', file('src/tree.ts', tree).includes('= 1'), lt.out + seen.claude.slice(-3).join('\n'));
  // The normal way to run Codex is inside its own sandbox. The hooks must reach the board from there too.
  seen.codex.length = 0;
  codexSteps = [applyPatch('src/tree.ts', 'tree'), applyPatch('src/free.ts', 'free'), say('ok')];
  const sandbox = ['--sandbox', 'workspace-write', ...(win ? ['-c', 'windows.sandbox="unelevated"'] : [])]; // Windows: the kind that needs no administrator
  const boxed = await codex('Change tree inside the sandbox', { more: sandbox });
  check('Codex in its own sandbox is on the board and is stopped', file('src/tree.ts').includes('= 2') && told('is claimed by') && state().agents.some(x => x.title === 'Change tree inside the sandbox'), boxed.out + seen.codex.join('\n'));
  const boxedEdit = file('src/free.ts').includes('3');
  treeDone = true;
  await holder;

  // 5. A push waits for a person, then really happens. Claude Code runs with its own questions switched off, the worst case.
  git('add', '-A'); git('commit', '-qm', 'second');
  ab('config', 'approval_wait_secs', '240');
  const dash = spawn(board, ['dashboard', '--no-open'], { cwd: repo, env });
  const link = await new Promise(r => { let t = ''; dash.stdout.on('data', d => { t += d; const m = t.match(/(http:\S+)\/#join=(\w+)/); if (m) r(m); }); });
  const call = async (p, body, token) => (await fetch(link[1] + p, { method: 'POST', headers: { 'content-type': 'application/json', ...(token ? { authorization: `Bearer ${token}` } : {}) }, body: JSON.stringify(body) })).json();
  const { token } = await call('/v1/redeem', { code: link[2], name: 'Riya', device: 'test' });
  // Earlier requests of finished sessions are gone, so the first one on the board is the new one.
  const answer = async (approve, note = '') => { const q = await until('a request on the board', () => state().approvals[0]); await call('/v1/rpc', { v: 1, project: state().project, req: { op: 'decide', id: q.id, approve, note } }, token); return q; };
  before = remote();
  try {
    seen.claude.length = 0;
    claudeSteps = [bash('git push origin main'), say('It was refused.')];
    let run = claude('Push it', { more: ['--dangerously-skip-permissions'] });
    await answer(false, 'not on Friday');
    await run;
    check('Claude Code: a rejected push does not happen, even with its own checks off', remote() === before && seen.claude.some(s => s.includes('not on Friday')), seen.claude.join('\n'));

    claudeSteps = [bash('git push origin main'), say('Pushed.')];
    run = claude('Push it now');
    await until('request', () => state().approvals.length);
    check('Claude Code: the push waits', remote() === before);
    await answer(true);
    const out = await run;
    check('Claude Code: an approved push happens', remote() === git('rev-parse', 'HEAD'), out.out + seen.claude.join('\n'));

    git('commit', '-q', '--allow-empty', '-m', 'third');
    codexSteps = [shell('git push origin main'), say('Pushed.')];
    run = codex('Push it');
    await answer(true);
    const cx = await run;
    check('Codex: an approved push happens', remote() === git('rev-parse', 'HEAD'), cx.out + seen.codex.slice(-2).join('\n'));

    // 6. Handoff from Claude Code to Codex, and back, through the agent tools.
    const takeover = async (from, run) => {
      ab('handoff', from);
      await run();
      return state().agents.find(x => x.id === from);
    };
    seen.codex.length = 0;
    const old = await takeover(done('claude').id, () => { codexSteps = [(_, body) => codexCall(body, 'mcp__lanewarden__takeover', { agent_id: JSON.stringify(body.input).match(/You are agent (x-\w+)/)?.[1] ?? 'missing', from: done('claude').id }), say('I have the work now.')]; return codex('Take over the cart work'); });
    check('Codex can take over work from Claude Code', old.status === 'handed_over' && told('# Handoff'), seen.codex.join('\n'));
    seen.claude.length = 0;
    const from = done('codex').id;
    const back = await takeover(from, () => { claudeSteps = [(_, body) => ({ tool: 'mcp__lanewarden__takeover', input: { agent_id: JSON.stringify(body).match(/You are agent (c-\w+)/)?.[1] ?? 'missing', from } }), say('I have the work now.')]; return claude('Take over the search work', { more: ['--allowedTools', 'mcp__lanewarden__takeover'] }); });
    check('Claude Code can take over work from Codex', back.status === 'handed_over' && seen.claude.some(s => s.includes('# Handoff')), seen.claude.join('\n'));
  } finally { dash.kill(); }

  // 7. Uninstall gives back exactly what the person had, and both tools work on without LaneWarden.
  ab('uninstall');
  check('Uninstall: the settings files are the same as before', file('.claude/settings.local.json') === mine && file('.codex/config.toml') === myToml && !fs.existsSync(path.join(repo, '.codex/hooks.json')), file('.claude/settings.local.json') + file('.codex/config.toml'));
  const after = await start(claudeBin, ['mcp', 'list'], 'claude');
  check("Uninstall: Claude Code keeps the person's own server and forgets ours", after.out.includes('my-own-server') && !after.out.includes('lanewarden:'), after.out);
  const count = state0();
  // When Codex could not edit in its sandbox, look if it can without LaneWarden. If not, this says nothing about LaneWarden.
  codexSteps = [applyPatch('src/free.ts', 'free'), say('ok')];
  if (!boxedEdit) await codex('Change free', { more: sandbox });
  if (!boxedEdit && !file('src/free.ts').includes('3')) { unproven++; console.log('NOT PROVEN Codex in its own sandbox can edit a free file: its sandbox does not work on this computer without LaneWarden either'); }
  else check('Codex in its own sandbox can edit a free file', boxedEdit, boxed.out);
  claudeSteps = [read('src/login.ts'), edit('src/login.ts', 'login'), say('Done.')];
  const free = await claude('Change login', { more: ['--permission-mode', 'acceptEdits'] });
  check('Uninstall: Claude Code works as before and is not recorded', file('src/login.ts').includes('2') && state0() === count, free.out);
} catch (e) {
  check(String(e.message ?? e), false, e.stack + '\n' + seen.claude.slice(-2).join('\n') + '\n' + seen.codex.slice(-2).join('\n'));
} finally {
  claudeServer.close(); codexServer.close(); claudeServer.closeAllConnections(); codexServer.closeAllConnections();
  if (!process.env.KEEP) try { fs.rmSync(tmp, { recursive: true, force: true, maxRetries: 5, retryDelay: 300 }); } catch {}
  else console.log('kept', tmp);
}
console.log(`\n${passed} passed, ${failed} failed, ${unproven} not proven`);
process.exit(failed ? 1 : 0);
