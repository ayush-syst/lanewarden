// Checks that every package in the program has a licence we may use, and writes their texts to THIRD-PARTY.txt.
//   node scripts/licences.mjs
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const root = path.resolve(import.meta.dirname, '..');
const allowed = new Set(['MIT', 'MIT-0', 'Apache-2.0', 'ISC', 'BSD-2-Clause', 'BSD-3-Clause', '0BSD', 'Zlib', 'Unlicense', 'CC0-1.0', 'Unicode-3.0', 'CDLA-Permissive-2.0']);
/** "A OR B" needs one allowed licence. "A AND B" needs both. */
const ok = text => {
  const parts = text.replace(/ WITH [\w.-]+/g, '').replaceAll('/', ' OR ').match(/[()]|[\w.-]+/g) ?? [];
  const js = parts.map(t => ({ AND: '&&', OR: '||', '(': '(', ')': ')' })[t] ?? allowed.has(t)).join(' ');
  return js !== '' && new Function(`return ${js}`)();
};

const meta = JSON.parse(execFileSync('cargo', ['metadata', '--format-version', '1'], { cwd: root, maxBuffer: 1 << 28, encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'] }));
const packages = meta.packages.filter(p => p.source).sort((a, b) => a.name.localeCompare(b.name));
const bad = packages.filter(p => !ok(p.license ?? ''));
for (const p of bad) console.error(`Not allowed: ${p.name} ${p.version}: ${p.license ?? 'no licence named'}`);
if (bad.length) process.exit(1);

const texts = new Map();
for (const p of packages) {
  const dir = path.dirname(p.manifest_path);
  const files = fs.readdirSync(dir).filter(f => /^(licen[cs]e|copying|notice|unlicense)/i.test(f) && fs.statSync(path.join(dir, f)).isFile());
  const text = files.map(f => fs.readFileSync(path.join(dir, f), 'utf8').trim()).join('\n\n') || `The package has no licence file. It names this licence: ${p.license}. See ${p.repository ?? 'https://crates.io/crates/' + p.name}`;
  texts.set(text, [...(texts.get(text) ?? []), `${p.name} ${p.version} (${p.license})`]);
}
const line = '='.repeat(80);
fs.writeFileSync(path.join(root, 'THIRD-PARTY.txt'), `LaneWarden uses these packages. Each keeps its own licence.\nSQLite is also inside. It is in the public domain.\n\n${[...texts].map(([t, who]) => `${line}\n${who.join('\n')}\n${line}\n\n${t}\n`).join('\n')}`);
console.log(`${packages.length} packages, all with an allowed licence. Texts written to THIRD-PARTY.txt`);
