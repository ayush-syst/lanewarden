// Does what a new user does: the install lines word for word from README.md, then the first day with LaneWarden.
//
//   node scripts/new-user-test.mjs public            the files on the public releases page
//   node scripts/new-user-test.mjs <folder>          a new package with its checksums.txt, before it is public
//   node scripts/new-user-test.mjs cargo [address]   the line for Rust; an address of a Git project replaces the public one
//
// It puts the program on the PATH of this computer, so it only runs on a test computer of GitHub (CI is set).
// With --here it also runs on your own computer. It then leaves PATH alone and says what it could not prove.
import { execFileSync, spawn, spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import http from 'node:http';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';

const root = path.resolve(import.meta.dirname, '..'), win = process.platform === 'win32', mac = process.platform === 'darwin';
const here = process.argv.includes('--here'), [source, address] = process.argv.slice(2).filter(a => a !== '--here');
if (!source || (!process.env.CI && !here)) { console.error('Read the first lines of this file.'); process.exit(1); }
const exe = win ? 'lanewarden.exe' : 'lanewarden', cargo = source === 'cargo';
const tmp = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), 'lanewarden-new-')));
const downloads = path.join(tmp, 'Downloads'), repo = path.join(tmp, "New User's projects", 'my shop');
for (const d of [downloads, path.join(repo, 'src')]) fs.mkdirSync(d, { recursive: true });

let passed = 0, failed = 0, unproven = 0;
const check = (name, ok, detail = '') => { console.log(`${ok ? 'ok  ' : 'FAIL'} ${name}`); if (ok) passed++; else { failed++; console.log('     ' + String(detail).trim().slice(-1500).replaceAll('\n', '\n     ')); } };
const notProven = (name, why) => { unproven++; console.log(`NOT PROVEN ${name}: ${why}`); };
const info = (name, text) => console.log(`info ${name}: ${String(text).trim().replaceAll('\n', '\n     ')}`);
const sleep = ms => new Promise(r => setTimeout(r, ms));
const until = async (what, f, ms = 60000) => { for (const end = Date.now() + ms; Date.now() < end; await sleep(200)) { const v = await f(); if (v) return v; } throw new Error(`gave up waiting for: ${what}`); };

// ---- a terminal of a new user: only what the system gives, nothing from the tests ---------------------------------
const psPath = "[Environment]::GetEnvironmentVariable('Path','Machine') + ';' + [Environment]::GetEnvironmentVariable('Path','User')";
delete process.env.PSModulePath; // from a newer PowerShell around us; the one of Windows then does not find its own commands
const ps = (script, env = process.env, cwd = tmp) => spawnSync('powershell', ['-NoProfile', '-Command', script], { env, cwd, encoding: 'utf8' });
const own = { LANEWARDEN_HOME: path.join(tmp, 'home'), CLAUDE_CONFIG_DIR: path.join(tmp, 'claude'), CODEX_HOME: path.join(tmp, 'codex') };
/// Runs lines in a new terminal. It reads PATH again, as a new window does.
function terminal(lines, cwd, more = {}) {
  let r;
  if (win) r = ps(lines, { ...Object.fromEntries(Object.entries(process.env).filter(([k]) => !/^path$/i.test(k))), ...own, Path: ps(psPath).stdout.trim(), ...more }, cwd);
  else {
    const [shell, ...args] = mac ? ['/bin/zsh', '-l', '-e', '-c'] : ['/bin/bash', '-l', '-e', '-c'];
    r = spawnSync(shell, [...args, lines], { cwd, encoding: 'utf8', env: { HOME: os.homedir(), USER: os.userInfo().username, LANG: 'en_US.UTF-8', TERM: 'xterm', ...own, ...more } });
  }
  return { code: r.status, out: (r.stdout ?? '') + (r.stderr ?? '') + (r.error ?? '') };
}

// ---- what is this computer ---------------------------------------------------------------------------------------
const quick = (cmd, ...args) => { const r = spawnSync(cmd, args, { encoding: 'utf8', timeout: 60000 }); return r.error ? String(r.error) : (r.stdout + r.stderr).trim(); };
info('system', `${mac ? quick('sw_vers').replaceAll('\n', ' ') : win ? ps("(Get-CimInstance Win32_OperatingSystem | ForEach-Object { $_.Caption + ' ' + $_.Version })").stdout.trim() : quick('uname', '-sr')}, ${os.arch()}`);
if (process.env.ImageOS) info('GitHub image', `${process.env.ImageOS} ${process.env.ImageVersion}`);
info('installed from', cargo ? address ?? 'the public project, with Rust' : source === 'public' ? 'the public releases page' : `a new package in ${source}`);

// ---- 1. install, with the lines from README.md --------------------------------------------------------------------
const readme = fs.readFileSync(path.join(root, 'README.md'), 'utf8').replaceAll('\r\n', '\n'); // in the public copy, OWNER is the real name
const lines = title => { const part = readme.split(`\n### ${title}\n`)[1]?.split(/\n##+ /)[0]; if (!part) throw new Error(`README.md has no part "${title}"`); return [...part.matchAll(/```(?:sh|powershell)\n([\s\S]*?)```/g)].map(m => m[1]); };
const elsewhere = 'Linux, a Mac with an Intel chip, or another computer';
const pack = `lanewarden-${win ? 'Windows' : mac ? 'macOS' : 'Linux'}-${os.arch().toUpperCase()}.${win ? 'zip' : 'tar.gz'}`;
let server;
async function install() {
  const before = terminal(win ? 'Get-Command lanewarden' : 'command -v lanewarden', tmp);
  if (!here) check('Before the install, the terminal does not know lanewarden', before.code !== 0, before.out);
  if (cargo) {
    const home = path.join(tmp, 'cargo home');
    const line = address ? lines(elsewhere)[0].replace(/https:\/\/github\.com\/\S+/, () => `"${address}"`) : lines(elsewhere)[0];
    console.log(`\n${line}`);
    // Rust itself is on this computer already. Its installer puts it on PATH; here the test does that.
    const bin = path.dirname(quick(win ? 'where.exe' : 'which', 'cargo').split('\n')[0].trim());
    const rust = { CARGO_HOME: home, RUSTUP_HOME: process.env.RUSTUP_HOME ?? path.join(os.homedir(), '.rustup'), ...(win ? { Path: `${bin};${process.env.Path}` } : { PATH: `${bin}:/usr/bin:/bin:/usr/sbin:/sbin` }) };
    const r = terminal(line, downloads, rust);
    check('The line for Rust works, with nothing downloaded before', r.code === 0, r.out);
    info('cargo', r.out.split('\n').slice(-6).join('\n'));
    return path.join(home, 'bin', exe);
  }
  let [get, put] = win ? lines('Windows') : lines('Mac with an Apple chip');
  // README.md says for Linux: the same as on a Mac, with another file name and `sha256sum`.
  if (!win && !mac) [get, put] = [get, put].map(t => t.replaceAll('lanewarden-macOS-ARM64', 'lanewarden-Linux-X64').replaceAll('shasum -a 256', 'sha256sum'));
  if (source !== 'public') {
    server = http.createServer((q, r) => { const f = path.join(source, path.basename(q.url)); if (fs.existsSync(f)) fs.createReadStream(f).pipe(r); else { r.writeHead(404); r.end(); } });
    await new Promise(r => server.listen(0, '127.0.0.1', r));
    get = get.replaceAll(/https:\/\/github\.com\/[\w-]+\/lanewarden\/releases\/latest\/download/g, `http://127.0.0.1:${server.address().port}`);
  }
  console.log(`\n${get}`);
  // The lines run in their own process, so that our small web server can answer.
  const shell = win ? ['powershell', '-NoProfile', '-Command', get] : [mac ? '/bin/zsh' : '/bin/bash', '-e', '-c', get];
  const got = await new Promise(done => { const p = spawn(shell[0], shell.slice(1), { cwd: downloads }); let t = ''; for (const s of [p.stdout, p.stderr]) s.on('data', d => (t += d)); p.on('close', code => done({ code, out: t })); });
  server?.close();
  check('Download works, and the check says OK', got.code === 0 && /\bOK\s*$/.test(got.out), got.out);
  info('sha256', `${pack} ${createHash('sha256').update(fs.readFileSync(path.join(downloads, pack))).digest('hex')}`);

  const bad = path.join(tmp, 'bad'); fs.cpSync(downloads, bad, { recursive: true }); fs.appendFileSync(path.join(bad, pack), 'x');
  const second = terminal(get.trim().split('\n').at(-1), bad);
  check('The check finds a file that was changed', !/\bOK\s*$/.test(second.out), second.out);

  if (here) { // the same without PATH and without sudo
    put = win ? put.replace(/^\[Environment\].*$/m, '').replace('$env:LOCALAPPDATA', () => tmp) : put.replace(/sudo /g, '').replaceAll('/usr/local/bin', path.join(tmp, 'bin'));
    if (!win) put = put.replace('lanewarden --version', '');
    notProven('PATH', 'not changed on your own computer');
  }
  console.log(put);
  const done = terminal(put, downloads);
  check('Unpacking and PATH work', done.code === 0, done.out);
  return here ? path.join(tmp, win ? 'Programs/lanewarden' : 'bin', exe) : win ? path.join(process.env.LOCALAPPDATA, 'Programs', 'lanewarden', exe) : `/usr/local/bin/${exe}`;
}
let prog = await install();
if (!cargo && !here) {
  const found = terminal(win ? '(Get-Command lanewarden).Source' : 'command -v lanewarden', tmp);
  check('A new terminal finds it in the folder from README.md', path.normalize(found.out.trim().split('\n').at(-1).trim()) === path.normalize(prog), found.out);
}
if (!fs.existsSync(prog)) { check('The program is there', false, prog); process.exit(1); }

// ---- 2. warnings of the system --------------------------------------------------------------------------------------
const bytes = fs.readFileSync(prog), copy = path.join(tmp, `from a browser ${exe}`);
info('size', `${(bytes.length / 1e6).toFixed(1)} MB`);
if (win) {
  if (!cargo) check('It needs no extra Microsoft files', !bytes.includes('VCRUNTIME140'), 'the program asks for VCRUNTIME140.dll, which a new Windows does not have');
  info('signature', ps(`(Get-AuthenticodeSignature '${prog}').Status`).stdout);
  info('Smart App Control on this computer', ps('(Get-MpComputerStatus).SmartAppControlState').stdout || 'not known');
  check('The installed file is not marked as "from the internet"', !ps(`Get-Item '${prog}' -Stream Zone.Identifier`).stdout, 'it is marked');
  fs.copyFileSync(prog, copy);
  ps(`Set-Content -LiteralPath '${copy.replaceAll("'", "''")}' -Stream Zone.Identifier -Value '[ZoneTransfer]','ZoneId=3'`);
} else if (mac) {
  info('signature', quick('codesign', '-dv', prog).split('\n').filter(l => /Signature|Format/.test(l)).join(', '));
  info('oldest macOS', quick('otool', '-l', prog).match(/minos ([\d.]+)/)?.[1]);
  info('Gatekeeper on this computer', quick('spctl', '--status'));
  info('what Gatekeeper says about the program', quick('spctl', '-a', '-vv', '-t', 'execute', prog));
  check('The installed file is not marked as "from the internet"', !quick('xattr', prog).includes('com.apple.quarantine'), quick('xattr', prog));
  fs.copyFileSync(prog, copy);
  quick('xattr', '-w', 'com.apple.quarantine', '0083;00000000;Safari;', copy);
}
if (win || mac) {
  const r = spawnSync(win ? 'powershell' : '/bin/zsh', win ? ['-NoProfile', '-Command', `& '${copy.replaceAll("'", "''")}' --version`] : ['-c', '"$0" --version', copy], { encoding: 'utf8', timeout: 20000, killSignal: 'SIGKILL' });
  info('a copy that this test marked by hand as "from the internet", started in a terminal', r.error ? `does not start (${r.error.code})` : r.status === 0 ? `starts: ${r.stdout.trim()}` : `does not start: ${r.signal ?? r.status} ${r.stdout}${r.stderr}`);
  notProven('What a person sees after a download with a browser', 'needs a real person at a screen. The mark above was set by hand');
}

// ---- 3. a project with a space in its name, and settings that the person already has ----------------------------------
const env = { ...process.env, ...own };
if (here) for (const k of Object.keys(env)) if (/^(claude|codex)/i.test(k) && !own[k]) delete env[k];
const run = (args, input) => { const r = spawnSync(prog, args, { cwd: repo, env, encoding: 'utf8', input: input ?? '' }); return { code: r.status, out: (r.stdout ?? '') + (r.stderr ?? '') + (r.error ?? ''), text: r.stdout ?? '' }; };
const git = (...a) => execFileSync('git', a, { cwd: repo, encoding: 'utf8' }).trim();
const nl = win ? '\r\n' : '\n';
const mine = { // written like people write, not like a program does
  '.claude/settings.local.json': `{${nl}   "permissions": {"allow": ["Bash(npm test)"],"deny": []},${nl}   "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "echo done"}]}]}}${nl}`,
  '.claude/settings.json': '{"model":"opus"}',
  '.codex/config.toml': `# my notes${nl}model = "gpt-6.2-sol"   # the good one${nl}${nl}[mcp_servers.mine]${nl}command = "my-server"${nl}`,
  'src/cart.ts': 'export const cart = 1;\n', 'src/auth.ts': 'export const auth = 1;\n', 'README.md': '# My shop\n',
};
for (const [f, t] of Object.entries(mine)) { fs.mkdirSync(path.dirname(path.join(repo, f)), { recursive: true }); fs.writeFileSync(path.join(repo, f), t); }
git('init', '-q', '-b', 'main'); git('config', 'user.name', 'New User'); git('config', 'user.email', 'new@example.com'); git('config', 'commit.gpgsign', 'false'); git('config', 'core.autocrlf', 'false');
git('add', 'src', 'README.md'); git('commit', '-qm', 'first'); fs.appendFileSync(path.join(repo, 'src/cart.ts'), '// not committed yet\n');
/// Every file and folder of the project, and what LaneWarden could touch inside `.git`.
const picture = () => Object.fromEntries([...fs.readdirSync(repo, { recursive: true, withFileTypes: true })].map(e => [path.relative(repo, path.join(e.parentPath, e.name)).replaceAll('\\', '/'), e]).filter(([f]) => !f.startsWith('.git/') || /^\.git\/(config|HEAD|info|hooks|refs)/.test(f)).map(([f, e]) => [f, e.isFile() ? createHash('sha256').update(fs.readFileSync(path.join(repo, f))).digest('hex') : 'folder']));
const different = (a, b) => [...new Set([...Object.keys(a), ...Object.keys(b)])].filter(f => a[f] !== b[f]);
const start = picture(), status = git('status', '--porcelain');

const [connect] = lines('Connect a project');
console.log(`\n${connect}`);
const first = cargo || here ? run(['init']) : terminal(connect.replace('your-project', '"my shop"'), path.dirname(repo));
check('init works in a folder with spaces', first.code === 0, first.out); console.log(first.out);
check('init changes only the settings files it names', different(start, picture()).every(f => ['.claude/settings.local.json', '.codex/hooks.json', '.codex/config.toml', '.git/info/exclude'].includes(f)), different(start, picture()));
const news = git('status', '--porcelain').split('\n').filter(l => !status.split('\n').includes(l));
check('git status shows nothing new', !news.length, news);
const doctor = run(['doctor']); console.log(doctor.out);
const missing = [['claude', 'Claude Code'], ['codex', 'Codex']].filter(([c]) => spawnSync(win ? 'where.exe' : 'which', [c], { env }).status !== 0);
check(`doctor finds no problem, and tells which tools are not on this computer (${missing.map(m => m[1]).join(', ')})`, doctor.code === 0 && missing.every(([, t]) => doctor.out.includes(`${t} was not found on this computer`)), doctor.out);
check('status works', run(['status']).code === 0, run(['status']).out);

// ---- 4. the first day, with two pretend agents that call the program as the real tools do ------------------------------
run(['config', 'approvals', 'board']); run(['config', 'approval_wait_secs', '0']);
const hook = (vendor, event, more = {}) => JSON.parse(run(['hook', vendor], JSON.stringify({ session_id: vendor, hook_event_name: event, cwd: repo, transcript_path: null, permission_mode: 'default', model: vendor === 'claude' ? 'claude-opus-5-6' : 'gpt-6.2-sol', tool_use_id: 't1', ...more })).text || '{}').hookSpecificOutput ?? {};
const claudeEdit = f => hook('claude', 'PreToolUse', { tool_name: 'Edit', tool_input: { file_path: path.join(repo, f), old_string: '1', new_string: '2' } });
const codexEdit = f => hook('codex', 'PreToolUse', { tool_name: 'apply_patch', tool_input: { command: `*** Begin Patch\n*** Update File: ${f}\n@@\n-a\n+b\n*** End Patch\n` } });
const codexRuns = command => hook('codex', 'PreToolUse', { tool_name: 'Bash', tool_input: { command } });
const state = () => JSON.parse(run(['status', '--json']).text);
hook('claude', 'SessionStart', { source: 'startup' }); hook('claude', 'UserPromptSubmit', { prompt: 'Fix the cart total' });
hook('codex', 'SessionStart', { source: 'startup' }); hook('codex', 'UserPromptSubmit', { prompt: 'Add a discount line' });
check('The first agent may edit a file', !claudeEdit('src/cart.ts').permissionDecision);
const stopped = codexEdit('src/cart.ts');
check('The second agent is stopped, and is told who has the file', stopped.permissionDecision === 'deny' && /src\/cart\.ts is claimed by c-\w+ \(Claude Code, run by New User\) working on "Fix the cart total"/.test(stopped.permissionDecisionReason), JSON.stringify(stopped));
check('The second agent may edit another file', !codexEdit('src/auth.ts').permissionDecision);

const waits = codexRuns('git push origin main');
check('A push waits for a person', waits.permissionDecision === 'deny' && waits.permissionDecisionReason.includes('needs approval from a person'), JSON.stringify(waits));
const id = String(state().approvals[0]?.id);
check('A program without a terminal cannot say yes', run(['approve', id]).code !== 0 && codexRuns('git push origin main').permissionDecision === 'deny');
// A real terminal, as a person has it.
const typed = win ? ps(`(Start-Process -FilePath '${prog.replaceAll("'", "''")}' -ArgumentList approve,${id} -Wait -PassThru -WindowStyle Minimized).ExitCode`, env, repo) // its own window
  : mac ? spawnSync('/bin/sh', ['-c', ': | script -q /dev/null "$0" approve "$1"', prog, id], { cwd: repo, env, encoding: 'utf8', timeout: 60000 })
  : spawnSync('script', ['-qec', `'${prog}' approve ${id}`, '/dev/null'], { cwd: repo, env, encoding: 'utf8', timeout: 60000 });
check('A person in a real terminal can say yes', win ? typed.stdout.trim() === '0' : /approved/.test(typed.stdout ?? ''), `${typed.error ?? ''} ${typed.stdout} ${typed.stderr}`);
check('A yes does not count for another command', codexRuns('git push origin other').permissionDecision === 'deny');
check('The yes counts for that command', codexRuns('git push origin main').permissionDecision !== 'deny');
check('The yes counts only once', codexRuns('git push origin main').permissionDecision === 'deny');

hook('codex', 'PostToolUse', { tool_name: 'Bash', tool_input: { command: 'npm test | tail -5' }, tool_response: 'ok' });
const packet = run(['packet']).text;
check('A test result that is not certain is "not recorded", not "passed"', /not recorded: `npm test/i.test(packet) && !/passed[^\n]*npm test/i.test(packet), packet);

// ---- 5. the dashboard in a real browser ---------------------------------------------------------------------------------
const chrome = [process.env.CHROME, '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome', 'C:/Program Files/Google/Chrome/Application/chrome.exe', '/usr/bin/google-chrome'].find(f => f && fs.existsSync(f));
const dashboard = async (args, use) => {
  const p = spawn(prog, ['dashboard', ...args], { cwd: repo, env, stdio: ['ignore', 'pipe', 'pipe'] });
  let text = ''; for (const s of [p.stdout, p.stderr]) s.on('data', d => (text += d));
  try { await use(await until('the link of the dashboard', () => text.match(/(http:\/\/127\.0\.0\.1:\d+)\/#join=(\w+)/))); } finally { p.kill(); }
};
if (!chrome) notProven('The dashboard in a real browser', 'Chrome is not on this computer');
else await dashboard(['--no-open'], async ([link]) => {
  const p = spawn(chrome, ['--headless=new', '--disable-gpu', '--no-first-run', '--no-default-browser-check', ...(win || mac ? [] : ['--no-sandbox']), `--user-data-dir=${path.join(tmp, 'chrome')}`, '--virtual-time-budget=10000', '--dump-dom', link], { stdio: ['ignore', 'pipe', 'ignore'] });
  let page = ''; p.stdout.on('data', d => (page += d));
  await Promise.race([new Promise(r => p.on('close', r)), sleep(90000)]); p.kill();
  check('The dashboard shows both agents and the claim in a real browser', ['Fix the cart total', 'Add a discount line', 'src/cart.ts'].every(t => page.includes(t)), page.replace(/<[^>]+>/g, ' ').slice(-1500));
});
if (here) notProven('dashboard opens the browser by itself', 'not tried on your own computer');
else await dashboard([], async ([, url, code]) => {
  await sleep(25000); // the link works once, so it is used up when a browser opened it
  const r = await fetch(`${url}/v1/redeem`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ code, name: 'x', device: 'x' }) });
  if (r.ok) notProven('dashboard opens the browser by itself', 'no browser opened on this test computer');
  else check('dashboard opens the browser by itself', true);
});

// ---- 6. used alone, it connects to nobody ----------------------------------------------------------------------------------
const alone = () => [['doctor'], ['status'], ['packet'], ['init', '--no-mcp']];
if (mac) {
  const box = '(version 1)(allow default)(deny network-outbound (remote ip) (with send-signal SIGKILL))(deny network-outbound (literal "/private/var/run/mDNSResponder") (with send-signal SIGKILL))';
  const boxed = (cmd, args, input = '') => spawnSync('/usr/bin/sandbox-exec', ['-p', box, cmd, ...args], { cwd: repo, env, encoding: 'utf8', input });
  const control = boxed('/usr/bin/curl', ['-sS', '-m', '20', 'https://example.com']);
  const all = [...alone().map(a => boxed(prog, a)), boxed(prog, ['hook', 'claude'], JSON.stringify({ session_id: 'claude', hook_event_name: 'UserPromptSubmit', cwd: repo, prompt: 'Next step' }))];
  if (control.signal !== 'SIGKILL') notProven('Alone, it connects to no other computer', `the control did not work: ${control.status} ${control.stderr}`);
  else check('Alone, it connects to no other computer (macOS ends any program that tries; curl was ended)', all.every(r => r.status === 0), all.map(r => `${r.signal} ${r.status} ${r.stderr}`).join('\n'));
} else if (win && !here) {
  const on = quick('auditpol', '/set', '/subcategory:{0CCE9226-69AE-11D9-BED3-505054503030}', '/success:enable', '/failure:enable');
  const curl = path.join(tmp, 'control-curl.exe'); fs.copyFileSync(path.join(process.env.SystemRoot, 'System32/curl.exe'), curl);
  const from = new Date(Date.now() - 1000).toISOString();
  for (const a of alone()) run(a);
  hook('claude', 'UserPromptSubmit', { prompt: 'Next step' });
  quick(curl, '-sS', '-m', '20', 'https://example.com');
  const events = () => ps(`Get-WinEvent -FilterHashtable @{LogName='Security'; Id=5156,5157; StartTime=[datetime]'${from}'} -ErrorAction SilentlyContinue | Where-Object { $_.Message -match 'control-curl|lanewarden' } | ForEach-Object { ($_.Message -replace '\\s+',' ') }`).stdout;
  let seen = ''; for (let i = 0; i < 20 && !seen.includes('control-curl'); i++) { await sleep(1000); seen = events(); }
  if (!seen.includes('control-curl')) notProven('Alone, it connects to no other computer', `Windows did not record the control connection: ${on}`);
  else check('Alone, it connects to no other computer (Windows recorded curl, and nothing of LaneWarden)', !/lanewarden\.exe/i.test(seen), seen);
} else notProven('Alone, it connects to no other computer', 'this computer has no way to watch it here. The source has one place that connects, and a test guards it');

// ---- 7. the end of the day ----------------------------------------------------------------------------------------------------
const slow = []; for (let i = 0; i < 10; i++) { const t = performance.now(); claudeEdit('src/cart.ts'); slow.push(performance.now() - t); }
info('time for one question before an edit', `${Math.round(slow.sort((a, b) => a - b)[5])} ms`);
hook('claude', 'SessionEnd', { reason: 'other' });
check('The claim ends with the session', !codexEdit('src/cart.ts').permissionDecision);
hook('codex', 'SessionEnd', { reason: 'other' });

const off = run(['uninstall']);
check('uninstall works', off.code === 0, off.out);
check('After uninstall every file is the same as before, byte for byte', different(start, picture()).length === 0 && git('status', '--porcelain') === status, different(start, picture()));
check('After uninstall doctor says that nothing is connected', run(['doctor']).code === 1);
const again = run(['init']);
check('A second install works, and the history is still there', again.code === 0 && state().agents.length >= 2, again.out);
run(['uninstall']);
check('A second uninstall also gives back every byte', different(start, picture()).length === 0, different(start, picture()));

fs.rmSync(tmp, { recursive: true, force: true, maxRetries: 5, retryDelay: 500 });
console.log(`\n${passed} passed, ${failed} failed, ${unproven} not proven`);
process.exit(failed ? 1 : 0);
