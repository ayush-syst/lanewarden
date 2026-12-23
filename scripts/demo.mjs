// Shows the board with pretend agents, so you can see it without Claude Code or Codex.
//   node scripts/demo.mjs          makes a demo project in a temporary folder and opens the dashboard
//   node scripts/demo.mjs --quiet  the same, but does not open a browser
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const root = path.resolve(import.meta.dirname, '..');
const exe = process.platform === 'win32' ? 'lanewarden.exe' : 'lanewarden';
const board = ['target/release', 'target/debug', '../target/release', '../target/debug'].map(d => path.join(root, d, exe)).find(f => fs.existsSync(f));
if (!board) { console.error('Build the tool first: cargo build --release'); process.exit(1); }

const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'lanewarden-demo-'));
const repo = path.join(tmp, 'shop');
const env = { ...process.env, LANEWARDEN_HOME: path.join(tmp, 'home'), COMPUTERNAME: 'demo-laptop', HOSTNAME: 'demo-laptop' };
const run = (cmd, args) => execFileSync(cmd, args, { cwd: repo, env, encoding: 'utf8' });
const who = name => run('git', ['config', 'user.name', name]);
fs.mkdirSync(path.join(repo, 'src'), { recursive: true });
for (const f of ['cart', 'checkout', 'search', 'login']) fs.writeFileSync(path.join(repo, `src/${f}.ts`), `export const ${f} = 1;\n`);
run('git', ['init', '-q', '-b', 'main']); who('Riya'); run('git', ['config', 'user.email', 'demo@example.com']); run('git', ['config', 'commit.gpgsign', 'false']);
run('git', ['add', '-A']); run('git', ['commit', '-qm', 'Start']); run('git', ['switch', '-qc', 'fix/cart-total']);
run(board, ['init', '--no-mcp']); run(board, ['config', 'approvals', 'board']); run(board, ['config', 'approval_wait_secs', '0']);

const agent = (vendor, session, model) => {
  const send = (event, extra = {}) => { const r = spawnSync(board, ['hook', vendor], { cwd: repo, env, encoding: 'utf8', input: JSON.stringify({ session_id: session, hook_event_name: event, cwd: repo, model, transcript_path: path.join(tmp, `${session}.jsonl`), ...extra }) }); return r.stdout ? JSON.parse(r.stdout) : null; };
  const patch = f => vendor === 'claude' ? { tool_name: 'Edit', tool_input: { file_path: path.join(repo, f) } } : { tool_name: 'apply_patch', tool_input: { command: `*** Begin Patch\n*** Update File: ${f}\n*** End Patch` } };
  return {
    say: prompt => send('UserPromptSubmit', { prompt }),
    edit: f => { const no = send('PreToolUse', patch(f))?.hookSpecificOutput?.permissionDecisionReason; if (no) return no; fs.appendFileSync(path.join(repo, f), `// changed by ${session}\n`); send('PostToolUse', { ...patch(f), tool_response: {} }); },
    run: (command, ok = true) => { const no = send('PreToolUse', { tool_name: 'Bash', tool_input: { command }, tool_use_id: command }); if (no) return no; send(ok ? 'PostToolUse' : 'PostToolUseFailure', { tool_name: 'Bash', tool_input: { command }, tool_use_id: command, ...(ok ? { tool_response: { stdout: 'ok' } } : { error: 'Exit code 1\n1 test failed' }) }); },
    plan: plan => send('PreToolUse', { tool_name: 'ExitPlanMode', tool_input: { plan } }),
    stop: (text, tokens) => {
      const [i, c, o] = tokens;
      fs.writeFileSync(path.join(tmp, `${session}.jsonl`), vendor === 'claude'
        ? JSON.stringify({ message: { id: 'm', model, usage: { input_tokens: i, cache_read_input_tokens: c, output_tokens: o } } })
        : [{ payload: { model } }, { payload: { info: { total_token_usage: { input_tokens: i + c, cached_input_tokens: c, output_tokens: o } } } }].map(x => JSON.stringify(x)).join('\n'));
      send('Stop', { last_assistant_message: text });
    },
    limit: () => send('StopFailure', { error: 'rate_limit' }),
    end: () => send('SessionEnd'),
  };
};

const a = agent('claude', 'riya-1', 'claude-opus-5-6');
a.say('Fix the rounding error in the cart total');
a.plan('1. Add a test that shows the wrong total\n2. Round each line, then add them up\n3. Run all tests');
a.edit('src/cart.ts'); a.run('npm test', false); a.edit('src/cart.ts'); a.run('npm test');
a.stop('The cart total is now right. I round each line before adding. All tests pass.', [84_000, 910_000, 21_000]);
a.say('Do the same for the checkout page'); a.edit('src/checkout.ts');

who('Sam');
const b = agent('codex', 'sam-1', 'gpt-6.2-sol');
b.say('Show a discount line in src/cart.ts');
console.log('Codex tried to edit src/cart.ts and was told:\n  ' + b.edit('src/cart.ts') + '\n');
b.edit('src/search.ts'); b.stop('The cart file is taken, so I prepared the search part first.', [52_000, 300_000, 9_000]);
b.say('Push what you have'); b.run('git push origin fix/cart-total');

who('Mina');
const c = agent('claude', 'mina-1', 'claude-sonnet-5-6');
c.say('Add a "forgot password" link to the login page'); c.edit('src/login.ts');
c.stop('The link is there. The email text is still missing.', [30_000, 120_000, 6_000]); c.limit();
const d = agent('codex', 'mina-2', 'gpt-6.1-terra');
d.say('Write the release notes'); d.stop('Done.', [9_000, 0, 2_000]); d.end();
who('Riya');

console.log(run(board, ['status']));
console.log(`The demo project is in ${repo}\nTry the review packet there:  "${board}" packet\n`);
spawn(board, ['dashboard', ...(process.argv.includes('--quiet') ? ['--no-open'] : [])], { cwd: repo, env, stdio: 'inherit' });
