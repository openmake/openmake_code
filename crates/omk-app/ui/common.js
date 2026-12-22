// 세 화면이 함께 쓰는 것 — Rust 명령 부르기, 문구, 요소 만들기. 받은 값은 언제나 글자로만 넣는다(textContent). innerHTML 을 쓰지 않는다.
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

let table = {};
let lang = 'ko';

/** 문구. 인자는 `%@`·`%ld` 자리에 차례로 들어간다. */
function t(key, ...args) {
  let i = 0;
  return (table[key] ?? key).replace(/%@|%ld/g, () => args[i++] ?? '');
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
