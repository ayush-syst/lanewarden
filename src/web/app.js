// The dashboard. Everything that comes from agents or people is put on the page as text, never as HTML.
'use strict';
const $ = id => document.getElementById(id);
const el = (tag, props = {}, ...children) => {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) k === 'data' ? Object.assign(e.dataset, v) : k.startsWith('on') ? e.addEventListener(k.slice(2), v) : (e[k] = v);
  e.append(...children.flat(9).filter(c => c != null && c !== false));
  return e;
};
const name = document.body.dataset.name;
/** Tells other scripts on the page that something changed. */
const tell = (what, detail) => document.dispatchEvent(new CustomEvent(what, { detail }));
let home = null, state = null, skew = 0, shown = {}, busy = false;

async function post(path, body = {}) {
  const res = await fetch(path, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
  const out = await res.json().catch(() => ({}));
  if (!res.ok) throw Object.assign(new Error(out.error || 'The server did not answer properly.'), { status: res.status });
  return out;
}
const project = () => home.projects.find(p => p.id === $('project').value) ?? home.projects[0];
const rpc = (op, more = {}) => post('/v1/rpc', { v: 1, project: project(), req: { op, ...more } });

// ---- words -----------------------------------------------------------------------------------------------------
const STATUS = {
  working: ['work', '●', 'Working'], quiet: ['rest', '○', 'Quiet'], needs_approval: ['warn', '▲', 'Needs approval'], waiting: ['rest', '○', 'Waiting for its person'],
  blocked: ['bad', '■', 'Blocked'], done: ['good', '✓', 'Finished'], handed_over: ['rest', '→', 'Handed over'],
};
const TOOLS = { claude: 'Claude Code', codex: 'Codex' };
const KINDS = {
  start: () => 'started', prompt: e => `was told: ${e.text}`, claim: e => `claimed ${e.text}`, release: e => `${e.text} was released`, edit: e => `edited ${e.text}`,
  test: e => `${{ true: 'passed', false: 'failed' }[e.data?.ok] ?? 'ran'}: ${e.text}`, command: e => `ran ${e.text}${e.data?.ok === false ? ' (failed)' : ''}`, turn: e => `reported: ${e.text || 'turn finished'}`, end: () => 'closed the session',
  plan: e => `saved a plan: ${e.text}`, note: e => `noted: ${e.text}`, collision: e => `was stopped: ${e.text}`, overlap: e => `was warned: ${e.text}`, blocked: e => `is blocked: ${e.text}`,
  approval_asked: e => `asks to: ${e.text}`, approved: e => `was allowed to: ${e.text}`, rejected: e => `was not allowed to: ${e.text}`, handoff: () => 'offered its work to others', takeover: e => `took over the work of ${e.text}`,
};
const now = () => Date.now() + skew;
const ago = at => { const s = Math.max(0, (now() - at) / 1000); return s < 60 ? 'just now' : s < 3600 ? `${Math.floor(s / 60)} min ago` : s < 86400 ? `${Math.floor(s / 3600)} h ago` : new Date(at).toLocaleDateString(); };
const left = at => { const m = Math.ceil((at - now()) / 60000); return m <= 0 ? 'now' : m < 90 ? `${m} min` : `${Math.round(m / 60)} h`; };
const short = (s, n) => (s.length > n ? s.slice(0, n - 1) + '…' : s);
const money = c => (c > 0 && c < 0.01 ? 'under $0.01' : `$${c.toFixed(2)}`);
const cost = a => (!(a.tokens_in + a.tokens_out) ? '–' : a.cost_usd == null ? 'unknown' : money(a.cost_usd));
const statusOf = a => STATUS[a.status === 'working' && now() - a.seen_at > 15 * 60000 ? 'quiet' : a.status] ?? ['rest', '○', a.status];
const badge = a => { const [c, icon, word] = statusOf(a); return el('span', { className: `status ${c}` }, el('i', { ariaHidden: 'true' }, icon), word); };
const time = at => el('time', { title: new Date(at).toLocaleString(), data: { ago: at } }, ago(at));
const canEdit = () => ['editor', 'owner'].includes(home?.you.role);
const cell = (label, ...kids) => el('td', { data: { label } }, ...kids);

// ---- drawing ---------------------------------------------------------------------------------------------------
/** Redraws a part only when its data changed, so buttons and text do not jump while someone is using them. */
function part(key, data, draw) {
  const now = JSON.stringify(data);
  if (shown[key] === now) return;
  shown[key] = now;
  draw();
}

function render() {
  const { agents, claims, approvals, events } = state;
  document.title = approvals.length ? `(${approvals.length}) Approval needed – ${name}` : name;

  part('approvals', [approvals, home.you.role], () => {
    $('waiting').hidden = !approvals.length;
    $('waiting').querySelector('h1').textContent = approvals.length === 1 ? 'One agent is waiting for your answer' : `${approvals.length} requests are waiting for your answer`;
    $('requests').replaceChildren(...approvals.map(p => {
      const a = agents.find(a => a.id === p.agent);
      return el('article', { className: 'request' },
        el('div', {}, el('p', {}, el('b', {}, a ? `${TOOLS[a.vendor] ?? a.vendor}, run by ${a.person}` : p.agent), ' wants to run this ', time(p.created_at)), el('pre', {}, p.detail), el('p', {}, p.why), a?.title && el('p', { className: 'soft' }, `Working on: ${a.title}`)),
        canEdit() && el('div', { className: 'buttons' }, el('button', { className: 'main', onclick: e => decide(e.target, p, true) }, 'Allow once'), el('button', { onclick: () => reject(p) }, 'Reject')));
    }));
  });

  const live = agents.filter(a => !a.ended_at && !a.taken_by);
  const known = agents.reduce((s, a) => s + (a.cost_usd ?? 0), 0), unknown = agents.some(a => a.cost_usd == null && a.tokens_in);
  const figures = [['Agents working now', live.filter(a => statusOf(a)[2] === 'Working').length], ['Files and tasks claimed', claims.length], ['Collisions stopped in 24 hours', state.collisions_stopped], ['Estimated cost, agents below', money(known) + (unknown ? ' +' : '')]];
  part('figures', figures, () => $('figures').replaceChildren(...figures.map(([k, v]) => el('div', {}, el('dt', {}, k), el('dd', {}, String(v))))));

  const rows = agents.filter(a => $('finished').checked || (!a.ended_at && !a.taken_by));
  part('agents', [rows, claims.map(c => c.holder), rows.map(a => statusOf(a)[2])], () => {
    $('no-agents').hidden = agents.length > 0;
    $('agents').hidden = !rows.length;
    $('agents').tBodies[0].replaceChildren(...rows.map(a => el('tr', {},
      cell('Status', badge(a), a.note && el('small', {}, short(a.note, 140))),
      cell('Task', el('button', { className: 'link', onclick: () => details(a.id) }, a.title || 'No task yet')),
      cell('Agent', TOOLS[a.vendor] ?? a.vendor, el('small', {}, [a.id, a.model].filter(Boolean).join(' · '))),
      cell('Person', a.person), cell('Branch', a.branch),
      Object.assign(cell('Claims', String(claims.filter(c => c.holder === a.id).length)), { className: 'number' }),
      Object.assign(cell('Est. cost', cost(a)), { className: 'number', title: `${a.tokens_in.toLocaleString()} tokens read, ${a.tokens_out.toLocaleString()} written` }),
      cell('Last seen', time(a.seen_at)))));
  });

  part('claims', [claims, home.you.role], () => {
    $('no-claims').hidden = claims.length > 0;
    $('claims').hidden = !claims.length;
    $('claims').tBodies[0].replaceChildren(...claims.map(c => el('tr', {},
      cell(c.kind === 'task' ? 'Task' : 'File', el('code', {}, c.pattern), c.reason && el('small', {}, c.reason)), cell('Held by', short(c.label, 160)),
      cell('Free in', el('span', { data: { left: c.expires_at } }, left(c.expires_at))),
      cell('', canEdit() && el('button', { className: 'small', onclick: () => release(c) }, 'Release')))));
  });

  const people = [...new Set([...agents.map(a => a.id), ...agents.map(a => a.person)])];
  part('filter', people, () => {
    const old = $('filter').value;
    $('filter').replaceChildren(el('option', { value: '' }, 'Everyone'), ...people.map(p => el('option', { value: p }, p)));
    $('filter').value = people.includes(old) ? old : '';
  });
  const pick = $('filter').value, list = events.filter(e => !pick || e.agent === pick || e.person === pick).slice(-60).reverse();
  part('activity', list.map(e => [e.seq, e.data?.ok]), () => {
    $('no-activity').hidden = list.length > 0;
    $('activity').replaceChildren(...list.map(line));
  });
}
const line = e => el('li', {}, time(e.at), el('span', {}, el('b', {}, e.agent ? `${e.agent} ` : `${e.person} `), short((KINDS[e.kind] ?? (x => `${x.kind} ${x.text}`))(e), 260)));

function tick() {
  for (const t of document.querySelectorAll('[data-ago]')) t.textContent = ago(+t.dataset.ago);
  for (const t of document.querySelectorAll('[data-left]')) t.textContent = left(+t.dataset.left);
}

// ---- actions ---------------------------------------------------------------------------------------------------
function dialog(...content) { $('dialog-body').replaceChildren(el('div', {}, content)); if (!$('dialog').open) $('dialog').showModal(); }
const problem = e => dialog(el('h2', {}, 'That did not work'), el('p', {}, e.message));
async function act(button, f) { button && (button.disabled = true); try { return await f(); } catch (e) { problem(e); } finally { button && (button.disabled = false); await refresh(); } }

const decide = (button, p, approve, note = '') => act(button, () => rpc('decide', { id: p.id, approve, note }));
function reject(p) {
  const note = el('textarea', { id: 'reason', maxLength: 1000 });
  dialog(el('h2', {}, 'Reject this request'), el('pre', {}, p.detail), el('label', { htmlFor: 'reason' }, 'Tell the agent why, or what to do instead (optional)'), note,
    el('div', { className: 'row' }, el('button', { className: 'main', onclick: async e => { $('dialog').close(); await decide(e.target, p, false, note.value); } }, 'Reject')));
  note.focus();
}
function release(c) {
  dialog(el('h2', {}, `Release ${c.pattern}?`), el('p', {}, `It is held by ${c.label}. Others will be able to change it at once, which can cause a merge conflict if that agent is still working on it.`),
    el('div', { className: 'row' }, el('button', { className: 'main', onclick: async e => { $('dialog').close(); await act(e.target, () => rpc('release', { what: [c.pattern], agent: c.holder, force: true })); } }, 'Release')));
}

async function details(id) {
  let d;
  try { d = await rpc('agent', { id }); } catch (e) { return problem(e); }
  const a = d.agent, block = (title, text) => text && [el('h3', {}, title), el('p', {}, text)];
  const files = [...new Set(d.events.filter(e => e.kind === 'edit').flatMap(e => e.data?.paths ?? []))];
  dialog(el('h2', {}, a.title || a.id), el('p', { className: 'soft' }, [a.id, TOOLS[a.vendor] ?? a.vendor, a.model, `run by ${a.person}`, a.host && `on ${a.host}`, `branch ${a.branch}`].filter(Boolean).join(' · ')),
    el('p', {}, badge(a), a.taken_by && ` by ${a.taken_by}`, a.took_from && ` · continues ${a.took_from}`),
    canEdit() && !a.taken_by && el('div', { className: 'row' }, el('button', { onclick: e => handoff(e.target, a) }, 'Hand off this work')),
    el('p', {}, `${a.tokens_in.toLocaleString()} tokens read (${a.tokens_cached.toLocaleString()} from cache), ${a.tokens_out.toLocaleString()} written. Estimated cost: ${cost(a)}.`),
    block('Plan', a.plan), block('Last report', a.summary), files.length > 0 && [el('h3', {}, 'Files edited'), el('p', {}, files.join('\n'))],
    el('h3', {}, 'History'), el('ol', { className: 'events' }, d.events.slice(-200).reverse().map(line)));
}
async function handoff(button, a) {
  const done = await act(button, () => rpc('handoff', { agent: a.id, note: {}, git: {}, patch: '' }));
  if (done) dialog(el('h2', {}, 'Ready to hand off'), el('p', {}, 'Anyone on this board can now continue this work. In the project folder, run one of these:'), el('pre', {}, `lanewarden takeover ${a.id} --with claude\nlanewarden takeover ${a.id} --with codex`),
    el('p', { className: 'soft' }, 'The new agent gets the task, the plan, the history and the claims. To include code that is not committed, run “lanewarden handoff ' + a.id + '” on the computer that has it.'));
}

$('finished').onchange = $('filter').onchange = render;
$('project').onchange = () => { localStorage.setItem('project', $('project').value); shown = {}; refresh(); };

// ---- start -----------------------------------------------------------------------------------------------------
async function refresh() {
  if (!home || busy) return;
  busy = true;
  try {
    if (!home.projects.length) home = await post('/v1/home');
    if (home.projects.length) { state = await rpc('state'); skew = state.now - Date.now(); home.you.role = state.you.role; drawFrame(); render(); }
    $('live').textContent = home.projects.length ? 'Live' : 'Waiting for the first project'; $('live').className = '';
  } catch (e) {
    if (e.status === 401) return signIn('out', 'You are signed out. Run “lanewarden dashboard” again.');
    $('live').textContent = 'Not connected. Trying again.'; $('live').className = 'off';
  } finally { busy = false; }
}
function drawFrame() {
  part('projects', home.projects, () => {
    $('project').replaceChildren(...home.projects.map(p => el('option', { value: p.id }, p.name)));
    const last = localStorage.getItem('project');
    if (home.projects.some(p => p.id === last)) $('project').value = last;
  });
  $('project-box').hidden = $('project-view').hidden = !home.projects.length;
  $('first').hidden = home.projects.length > 0;
  tell('frame');
}
/** `why` is "new", "out" or "error". */
function signIn(why, message, code) {
  home = null;
  $('board').hidden = $('project-box').hidden = true;
  $('live').textContent = '';
  $('sign-in').hidden = false;
  $('sign-in-text').textContent = message;
  tell('signin', { why, message, code });
}
async function redeem(code, who) {
  await post('/v1/redeem', { code, name: who, device: 'web browser', web: true });
  await open();
}
async function open() {
  home = await post('/v1/home');
  $('sign-in').hidden = true;
  $('board').hidden = false;
  shown = {};
  drawFrame();
  await refresh();
}
async function begin() {
  const code = location.hash.match(/^#join=(\w+)$/)?.[1];
  if (!code) return open().catch(e => (e.status === 401 ? signIn('new', 'Run “lanewarden dashboard” in your project folder. It opens this page with a fresh link.') : signIn('error', e.message)));
  history.replaceState(null, '', '/'); // the code must not stay in the address bar or history
  await redeem(code, '').catch(e => signIn('error', e.message, code));
}
setInterval(() => { if (!document.hidden) { refresh(); tick(); } }, 2000);
document.addEventListener('visibilitychange', () => { if (!document.hidden) refresh(); });
addEventListener('hashchange', () => { if (location.hash.startsWith('#join=')) begin(); });
document.addEventListener('DOMContentLoaded', begin);
