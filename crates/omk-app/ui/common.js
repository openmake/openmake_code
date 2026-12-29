// 세 화면이 함께 쓰는 것 — Rust 명령 부르기, 문구, 요소 만들기. 받은 값은 언제나 글자로만 넣는다(textContent). innerHTML 을 쓰지 않는다.
const { invoke } = window.__TAURI__.core;

let table = {};
let lang = 'ko';

/** 문구. 인자는 `%@`·`%ld` 자리에 차례로 들어간다. */
function t(key, ...args) {
  let i = 0;
  return (table[key] ?? key).replace(/%@|%ld/g, () => args[i++] ?? '');
}

/** 넘쳐서 굴러가는 칸에만 Tab 이 선다. 창의 폭이 바뀌면 다시 잰다. */
const reach = new ResizeObserver(function (seen) {
  for (const s of seen) tabStop(s.target);
});
function tabStop(box) {
  if (box.scrollHeight > box.clientHeight || box.scrollWidth > box.clientWidth) box.tabIndex = 0;
  else box.removeAttribute('tabindex');
}

/**
 * 말 하나. 우리가 하는 말 뒤에 받은 글과 명령을 제 칸으로 붙인다 — 받은 글이 문장의 이어지는 말로 읽히지 않는다.
 * 받은 글의 칸은 이름을 달고, 명령의 모양은 앱이 주는 명령에만 쓴다.
 */
function say(parent, line) {
  parent.append(el('span', '', line.text || ''));
  for (const g of line.given || []) {
    if (g.from) parent.append(el('span', 'from', g.from));
    const box = g.run ? el('code', 'run', g.text) : el('span', 'given', g.text);
    parent.append(box);
    reach.observe(box);
  }
  return parent;
}

/** 표를 받아 `data-t`(글)·`data-t-label`(aria-label·title)·`data-t-placeholder` 를 채운다. */
async function localize() {
  const s = await invoke('strings');
  table = s.table;
  lang = s.lang;
  document.documentElement.lang = lang;
  for (const e of document.querySelectorAll('[data-t]')) e.textContent = t(e.dataset.t);
  for (const e of document.querySelectorAll('[data-t-placeholder]')) e.placeholder = t(e.dataset.tPlaceholder);
  for (const e of document.querySelectorAll('[data-t-label]')) {
    e.title = t(e.dataset.tLabel);
    e.setAttribute('aria-label', e.title);
  }
}

function el(tag, className, text) {
  const e = document.createElement(tag);
  if (className) e.className = className;
  if (text !== undefined && text !== null) e.textContent = text;
  return e;
}

const $ = (id) => document.getElementById(id);

/**
 * 줄마다 하나로 나눠 그린다. 폭에 맞춰 접힌 줄은 들여 쓰여 새 줄로 보이지 않는다. 번호가 붙은 줄은 번호의 자리보다 더 들어간다.
 * 그대로인 줄의 표(`· `)는 눈으로만 가리는 것이라 화면 읽기가 읽지 않는다.
 */
function rows(mark, text, numbered) {
  const box = el('div', mark);
  for (const l of text.split('\n')) {
    const row = el('div', numbered ? 'row numbered' : 'row', mark === 'same' ? '' : l);
    if (mark === 'same') {
      const sign = el('span', 'sign', l.slice(0, 2));
      sign.ariaHidden = 'true';
      row.append(sign, l.slice(2));
    }
    box.append(row);
  }
  return box;
}
