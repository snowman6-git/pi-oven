import DOMPurify from 'dompurify';
import hljs from 'highlight.js/lib/core';
import bash from 'highlight.js/lib/languages/bash';
import c from 'highlight.js/lib/languages/c';
import cpp from 'highlight.js/lib/languages/cpp';
import css from 'highlight.js/lib/languages/css';
import diff from 'highlight.js/lib/languages/diff';
import go from 'highlight.js/lib/languages/go';
import ini from 'highlight.js/lib/languages/ini';
import java from 'highlight.js/lib/languages/java';
import javascript from 'highlight.js/lib/languages/javascript';
import json from 'highlight.js/lib/languages/json';
import markdown from 'highlight.js/lib/languages/markdown';
import python from 'highlight.js/lib/languages/python';
import rust from 'highlight.js/lib/languages/rust';
import sql from 'highlight.js/lib/languages/sql';
import typescript from 'highlight.js/lib/languages/typescript';
import xml from 'highlight.js/lib/languages/xml';
import yaml from 'highlight.js/lib/languages/yaml';
import { Marked, type Token, type Tokens, type TokensList } from 'marked';
import { currentLang } from './i18n';
import { S } from './strings';

const langs: Record<string, any> = {
  bash, c, cpp, css, diff, go, ini, java, javascript, json, markdown, python, rust, sql, typescript, xml, yaml,
};
for (const [name, def] of Object.entries(langs)) hljs.registerLanguage(name, def);
const aliases: Record<string, string> = {
  sh: 'bash', shell: 'bash', zsh: 'bash', js: 'javascript', jsx: 'javascript', ts: 'typescript', tsx: 'typescript',
  py: 'python', rs: 'rust', html: 'xml', svelte: 'xml', vue: 'xml', toml: 'ini', yml: 'yaml', md: 'markdown', 'c++': 'cpp',
};

const esc = (s: string) => s.replace(/[&<>"]/g, (ch) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[ch]!);

export function highlight(code: string, lang?: string): string {
  const name = lang ? (aliases[lang.toLowerCase()] ?? lang.toLowerCase()) : '';
  if (name && hljs.getLanguage(name)) return hljs.highlight(code, { language: name, ignoreIllegals: true }).value;
  return esc(code);
}

const md = new Marked({
  gfm: true,
  tokenizer: {
    // Strikethrough only with two tildes. marked also takes one, but a single `~` in Korean (and much other) text
    // means "about" or a range (`~80만`, `11만~17만`), and two of those in a line struck out everything between.
    del(src) {
      const m = /^~~(?=[^\s~])([^\n]{0,2000}?[^\s~\\])~~(?!~)/.exec(src);
      if (m) return { type: 'del', raw: m[0], text: m[1], tokens: this.lexer.inlineTokens(m[1]) };
      const run = /^~+/.exec(src)?.[0];
      // a plain text token in the place of the del one: the tilde stays as it is
      return run ? ({ type: 'text', raw: run, text: run } as unknown as Tokens.Del) : false;
    },
  },
  renderer: {
    code({ text, lang }) {
      const label = (lang ?? '').split(/\s/)[0];
      return (
        `<div class="code"><div class="code-bar"><span>${esc(label)}</span>` +
        `<button type="button" class="copy" data-copy>${S.copy}</button></div>` +
        `<pre><code class="hljs">${highlight(text, label)}</code></pre></div>`
      );
    },
  },
});

// A picture from another server in the model's text would be fetched the moment it is drawn, and its address can
// carry anything the model was talked into putting there (a file it read can tell it to). Only pictures carried
// in the text itself (data:) are shown; one from the web becomes a link to open on purpose.
DOMPurify.addHook('afterSanitizeAttributes', (node) => {
  if (node.tagName === 'IMG') {
    node.removeAttribute('srcset');
    const src = (node.getAttribute('src') ?? '').trim();
    if (!/^data:image\//i.test(src)) {
      const alt = node.getAttribute('alt') || src;
      if (/^https?:\/\//i.test(src)) {
        const a = node.ownerDocument.createElement('a');
        a.setAttribute('href', src);
        a.setAttribute('target', '_blank');
        a.setAttribute('rel', 'noopener noreferrer');
        a.className = 'remote-img';
        a.textContent = `🖼 ${alt}`;
        node.replaceWith(a);
      } else {
        const span = node.ownerDocument.createElement('span');
        span.className = 'remote-img';
        span.textContent = alt ? `🖼 ${alt}` : '';
        node.replaceWith(span);
      }
    }
    return;
  }
  if (node.tagName === 'BUTTON') {
    if (!(node.classList.contains('copy') && node.parentElement?.classList.contains('code-bar'))) {
      node.remove();
    }
    return;
  }
  if (node.tagName === 'A') {
    node.setAttribute('target', '_blank');
    node.setAttribute('rel', 'noopener noreferrer');
  }
});

// Messages that are finished are drawn again whenever their session is shown or the window is resized into another
// layout; parsing, highlighting and sanitising the same text each time is wasted work. Streaming text changes every
// frame and is never worth keeping, so the caller says which it is.
const memo = new Map<string, string>();
const MEMO_ENTRIES = 300;
const MEMO_MAX_CHARS = 40_000;

const clean = (html: string) =>
  DOMPurify.sanitize(html, {
    ADD_TAGS: ['button'],
    ADD_ATTR: ['data-copy'],
    FORBID_TAGS: ['audio', 'video', 'source', 'picture', 'image'],
    FORBID_ATTR: ['srcset', 'poster', 'style', 'background'],
  });

function render(src: string): string {
  return clean(md.parse(src, { async: false }) as string);
}

// While an answer streams, only its last block is still changing: the blocks before it are drawn once and kept,
// so a long answer costs the same per frame at the end as at the start (instead of parsing everything every frame).
const blocks = new Map<string, string>();
const BLOCK_ENTRIES = 400;

function renderBlock(t: Token, links: TokensList['links'], keep: boolean): string {
  const key = keep ? `${currentLang()}\0${t.raw}` : '';
  if (keep) {
    const hit = blocks.get(key);
    if (hit !== undefined) return hit;
  }
  const one = Object.assign([t], { links }) as TokensList;
  const out = clean(md.parser(one));
  if (keep) {
    blocks.set(key, out);
    if (blocks.size > BLOCK_ENTRIES) blocks.delete(blocks.keys().next().value as string);
  }
  return out;
}

function renderStreaming(src: string): string {
  const tokens = md.lexer(src);
  if (tokens.length < 2) return render(src);
  let out = '';
  for (let i = 0; i < tokens.length; i++) out += renderBlock(tokens[i], tokens.links, i < tokens.length - 1);
  return out;
}

export function renderMarkdown(src: string, finished = false): string {
  if (!finished) return renderStreaming(src);
  if (src.length > MEMO_MAX_CHARS) return render(src);
  const key = `${currentLang()}\0${src}`;
  const hit = memo.get(key);
  if (hit !== undefined) {
    memo.delete(key); // most recently used goes last
    memo.set(key, hit);
    return hit;
  }
  const out = render(src);
  memo.set(key, out);
  if (memo.size > MEMO_ENTRIES) memo.delete(memo.keys().next().value as string);
  return out;
}
