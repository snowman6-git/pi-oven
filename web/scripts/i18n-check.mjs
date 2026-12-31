#!/usr/bin/env node
// Checks the language files in src/locales against ko.json (the source):
//   - keys missing from a language (they fall back to English, then Korean) and keys ko.json does not have
//   - {placeholders} that differ from ko.json (a missing one loses information, an unknown one shows up literally)
//   - Hangul/CJK characters accidentally left in en.json
//   - keys the code asks for that ko.json does not have (including single/double quotes, ternaries, lookup maps)
//   - unused keys in ko.json (excluding dynamic template prefixes)
// usage: npm run i18n            (report; fails on broken placeholders, Hangul in en.json, or unknown keys in code)
//        npm run i18n -- --strict (also fails on missing/extra/unused keys)
import { readFileSync, readdirSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = join(dirname(fileURLToPath(import.meta.url)), '..', 'src');
const dir = join(root, 'locales');
const strict = process.argv.includes('--strict');

const FORMS = new Set(['zero', 'one', 'two', 'few', 'many', 'other']);
const HANGUL_RE = /[\u1100-\u11FF\u3130-\u318F\uAC00-\uD7A3]/;
const KEY_RE = /^[A-Za-z_][\w]*(?:\.[A-Za-z0-9_]+)+$/;

const isLeaf = (v) => typeof v === 'string' || (v && typeof v === 'object' && 'other' in v && Object.keys(v).every((k) => FORMS.has(k)));
const valuesOf = (v) => (typeof v === 'string' ? [v] : Object.values(v));

// an object with an "other" key and anything else is a group that the plural rule would swallow
function badGroups(o, p = '', out = []) {
  for (const [k, v] of Object.entries(o)) {
    if (!v || typeof v !== 'object') continue;
    if ('other' in v && !Object.keys(v).every((x) => FORMS.has(x))) out.push(p + k);
    badGroups(v, `${p}${k}.`, out);
  }
  return out;
}

function flat(o, p = '', out = new Map()) {
  for (const [k, v] of Object.entries(o)) {
    if (!p && k === '_meta') continue;
    if (isLeaf(v)) out.set(p + k, v);
    else if (v && typeof v === 'object') flat(v, `${p}${k}.`, out);
  }
  return out;
}

const holes = (v) => new Set(valuesOf(v).flatMap((s) => [...s.matchAll(/\{(\w+)\}/g)].map((m) => m[1])));

const koJson = JSON.parse(readFileSync(join(dir, 'ko.json'), 'utf8'));
const source = flat(koJson);
let bad = 0;
for (const g of badGroups(koJson)) {
  console.log(`ko.json: "${g}" has a key named "other" next to other keys; rename it (it reads as a plural)`);
  bad++;
}

for (const file of readdirSync(dir).filter((f) => f.endsWith('.json') && f !== 'ko.json').sort()) {
  const json = JSON.parse(readFileSync(join(dir, file), 'utf8'));
  for (const g of badGroups(json)) {
    console.log(`${file}: "${g}" has a key named "other" next to other keys`);
    bad++;
  }
  const lang = flat(json);
  const missing = [...source.keys()].filter((k) => !lang.has(k));
  const extra = [...lang.keys()].filter((k) => !source.has(k));
  const holesOff = [...lang].filter(([k]) => source.has(k)).flatMap(([k, v]) => {
    const want = [...holes(source.get(k))].sort().join(',');
    const got = [...holes(v)].sort().join(',');
    return want === got ? [] : [`${k}: {${got}} but ko.json has {${want}}`];
  });
  const hangul = file === 'en.json'
    ? [...lang].filter(([, v]) => valuesOf(v).some((s) => HANGUL_RE.test(s))).map(([k]) => k)
    : [];
  console.log(`${file}  ${json._meta?.name ?? '(no _meta.name)'}  ${lang.size - extra.length}/${source.size} keys`);
  for (const k of missing) console.log(`  missing     ${k}`);
  for (const k of extra) console.log(`  unknown     ${k}`);
  for (const m of holesOff) console.log(`  placeholder ${m}`);
  for (const k of hangul) console.log(`  hangul      ${k}`);
  if (!json._meta?.name) { console.log('  _meta.name is missing (the name shown in the language list)'); bad++; }
  bad += holesOff.length + hangul.length + (strict ? missing.length + extra.length : 0);
}

/** Extract the first argument slice of each `t(...)` / `tr(...)` call using balanced delimiters. */
function firstArgExprs(text) {
  const out = [];
  const callRe = /\b(?:t|tr)\(/g;
  let m;
  while ((m = callRe.exec(text))) {
    // Skip function declarations like `export function t(` or property definitions like `t(`
    const before = text.slice(Math.max(0, m.index - 20), m.index);
    if (/(?:function\s+|\.\s*)$/.test(before)) continue;
    let i = m.index + m[0].length;
    let depth = 1;
    let quote = '';
    let start = i;
    while (i < text.length && depth > 0) {
      const ch = text[i];
      if (quote) {
        if (ch === '\\') { i += 2; continue; }
        if (ch === quote) quote = '';
      } else {
        if (ch === "'" || ch === '"' || ch === '`') quote = ch;
        else if (ch === '(' || ch === '[' || ch === '{') depth++;
        else if (ch === ')' || ch === ']' || ch === '}') depth--;
        else if (ch === ',' && depth === 1) break;
      }
      i++;
    }
    const end = depth === 0 ? i - 1 : i;
    out.push(text.slice(start, end));
  }
  return out;
}

const used = new Set();
const dynPrefixes = new Set();

const walk = (d) => {
  for (const e of readdirSync(d, { withFileTypes: true })) {
    const p = join(d, e.name);
    if (e.isDirectory()) { if (e.name !== 'locales') walk(p); continue; }
    if (!/\.(ts|svelte)$/.test(e.name) || e.name === 'strings.ts') continue;
    const text = readFileSync(p, 'utf8');
    for (const expr of firstArgExprs(text)) {
      for (const sm of expr.matchAll(/(['"])([^'"\\]+)\1/g)) {
        if (KEY_RE.test(sm[2])) used.add(sm[2]);
      }
      for (const tm of expr.matchAll(/`([A-Za-z_][\w.]*\.)\$\{/g)) {
        dynPrefixes.add(tm[1]);
      }
    }
    // Dynamic key templates assigned to helpers before passing to t()/tr()
    for (const tm of text.matchAll(/`([A-Za-z_][\w.]*\.)\$\{/g)) {
      if (source.has(tm[1].slice(0, -1)) || [...source.keys()].some((k) => k.startsWith(tm[1]))) {
        dynPrefixes.add(tm[1]);
      }
    }
    // Direct S.<name> references map to common.<name>
    for (const m of text.matchAll(/\bS\.(\w+)/g)) used.add(`common.${m[1]}`);
  }
};
walk(root);

const unknown = [...used].filter((k) => !source.has(k)).sort();
for (const k of unknown) console.log(`code asks for ${k}, which ko.json does not have`);
bad += unknown.length;

const unused = [...source.keys()]
  .filter((k) => !used.has(k) && ![...dynPrefixes].some((p) => k.startsWith(p)))
  .sort();
for (const k of unused) console.log(`unused key in ko.json: ${k}`);
if (strict) bad += unused.length;

process.exit(bad ? 1 : 0);
