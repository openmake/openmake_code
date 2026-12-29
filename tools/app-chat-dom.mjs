// 화면 시험이 쓰는 작은 DOM — 앱의 화면(crates/omk-app/ui)이 부르는 것만 있다. 그리지 않으므로 크기는 모두 0 이다.
// HTML 로 읽는 길(innerHTML)은 일부러 두지 않는다. 쓰면 시험이 멈춘다.
const VOID = new Set(['meta', 'link', 'input', 'br', 'hr']);
const kebab = (k) => k.replace(/[A-Z]/g, (c) => `-${c.toLowerCase()}`);

class Node {
  constructor(doc) { Object.assign(this, { ownerDocument: doc, parentNode: null, childNodes: [] }); }
  get isConnected() { return this === this.ownerDocument.documentElement || Boolean(this.parentNode?.isConnected); }
  get nextSibling() { const all = this.parentNode?.childNodes ?? []; return all[all.indexOf(this) + 1] ?? null; }
  contains(n) { for (; n; n = n.parentNode) if (n === this) return true; return false; }
  remove() {
    if (!this.parentNode) return;
    const doc = this.ownerDocument;
    if (this.contains(doc.activeElement)) doc.activeElement = doc.body; // 떼면 초점을 잃는다
    this.parentNode.childNodes.splice(this.parentNode.childNodes.indexOf(this), 1);
    this.parentNode = null;
  }
}

class Text extends Node {
  constructor(doc, data) { super(doc); this.data = String(data); }
  get textContent() { return this.data; }
}

export class Element extends Node {
  constructor(doc, tag) {
    super(doc);
    Object.assign(this, { tagName: tag, attrs: new Map(), on: {}, scrollTop: 0, scrollHeight: 0, clientHeight: 0, offsetWidth: 0, offsetHeight: 0, selectionStart: 0 });
    this.dataset = new Proxy({}, {
      get: (_, k) => this.attrs.get(`data-${kebab(String(k))}`),
      set: (_, k, v) => { this.attrs.set(`data-${kebab(k)}`, String(v)); return true; },
    });
    this.style = { set: new Map(), setProperty(k, v) { this.set.set(k, String(v)); }, removeProperty(k) { this.set.delete(k); } };
    if (tag === 'textarea' || tag === 'input') this.value = '';
  }
  get children() { return this.childNodes.filter((c) => c instanceof Element); }
  get textContent() { return this.childNodes.map((c) => c.textContent).join(''); }
  set textContent(v) { for (const c of [...this.childNodes]) c.remove(); if (String(v)) this.append(String(v)); }
  get classList() {
    const list = () => this.className.split(/\s+/).filter(Boolean);
    return { contains: (c) => list().includes(c), add: (c) => { if (!list().includes(c)) this.className = [...list(), c].join(' '); } };
  }
  insertBefore(n, at) {
    n.remove();
    n.parentNode = this;
    this.childNodes.splice(at ? this.childNodes.indexOf(at) : this.childNodes.length, 0, n);
    return n;
  }
  appendChild(n) { return this.insertBefore(n, null); }
  append(...all) { for (const n of all) this.appendChild(n instanceof Node ? n : new Text(this.ownerDocument, n)); }
  setAttribute(k, v) { this.attrs.set(k, String(v)); }
  getAttribute(k) { return this.attrs.get(k) ?? null; }
  removeAttribute(k) { this.attrs.delete(k); }
  matches(selector) { return selector.split(',').some((s) => fits(this, s.trim().split(/\s+/))); }
  closest(selector) { for (let e = this; e instanceof Element; e = e.parentNode) if (e.matches(selector)) return e; return null; }
  querySelectorAll(selector) { return this.children.flatMap((c) => [...(c.matches(selector) ? [c] : []), ...c.querySelectorAll(selector)]); }
  querySelector(selector) { return this.querySelectorAll(selector)[0] ?? null; }
  addEventListener(type, f) { (this.on[type] ??= []).push(f); }
  /** 일어난 일을 위로 올린다. 막았으면 거짓. */
  fire(type, more = {}) {
    const e = { type, target: this, defaultPrevented: false, preventDefault() { this.defaultPrevented = true; }, ...more };
    for (let n = this; n; n = n.parentNode) for (const f of n.on?.[type] ?? []) f(e);
    for (const f of this.ownerDocument.on[type] ?? []) f(e);
    return !e.defaultPrevented;
  }
  click() { if (!this.disabled) this.fire('click'); }
  focus() { if (!this.disabled) this.ownerDocument.activeElement = this; }
  /** 접힌 칸(`.pop`)은 `.on` 이 붙어야 보인다. 모양은 모르므로 이것만 안다. */
  checkVisibility() { const pop = this.closest('.pop'); return !this.closest('[hidden]') && (!pop || pop.classList.contains('on')); }
  setSelectionRange(at) { this.selectionStart = at; }
  scrollIntoView() {}
  getBoundingClientRect() { return { top: 0 }; }
}
for (const [prop, attr] of [['id', 'id'], ['className', 'class'], ['title', 'title'], ['type', 'type']]) {
  Object.defineProperty(Element.prototype, prop, { get() { return this.attrs.get(attr) ?? ''; }, set(v) { this.attrs.set(attr, String(v)); } });
}
for (const prop of ['hidden', 'disabled']) {
  Object.defineProperty(Element.prototype, prop, { get() { return this.attrs.has(prop); }, set(v) { if (v) this.attrs.set(prop, ''); else this.attrs.delete(prop); } });
}
Object.defineProperty(Element.prototype, 'tabIndex', { get() { return Number(this.attrs.get('tabindex') ?? -1); }, set(v) { this.attrs.set('tabindex', String(v)); } });

/** `태그#번호.갈래[이름="값"]` 을 빈칸으로 이은 것. 빈칸은 "그 안의" 다. */
function fits(e, path) {
  const one = path.at(-1);
  for (const [, tag, id, cls, name, value] of one.matchAll(/([a-z][\w-]*)|#([\w-]+)|\.([\w-]+)|\[([\w-]+)(?:="((?:[^"\\]|\\.)*)")?\]/g)) {
    if (tag && e.tagName !== tag) return false;
    if (id && e.id !== id) return false;
    if (cls && !e.classList.contains(cls)) return false;
    if (name && (!e.attrs.has(name) || (value !== undefined && e.attrs.get(name) !== value.replace(/\\(.)/g, '$1')))) return false;
  }
  if (path.length === 1) return true;
  for (let up = e.parentNode; up instanceof Element; up = up.parentNode) if (fits(up, path.slice(0, -1))) return true;
  return false;
}

export function documentOf(html) {
  const doc = { on: {}, addEventListener(type, f) { (this.on[type] ??= []).push(f); } };
  const root = new Element(doc, 'html');
  Object.assign(doc, {
    documentElement: root,
    createElement: (tag) => new Element(doc, tag),
    createElementNS: (_, tag) => new Element(doc, tag),
    createTextNode: (data) => new Text(doc, data),
    querySelector: (s) => root.querySelector(s),
    querySelectorAll: (s) => root.querySelectorAll(s),
    getElementById: (id) => root.querySelector(`#${id}`),
  });
  let at = root;
  for (const [, end, tag, attrs, text] of html.matchAll(/<(\/?)([a-z]+)([^>]*)>|([^<]+)/g)) {
    if (text !== undefined) { if (text.trim()) at.append(text); continue; }
    if (tag === 'html') continue;
    if (end) { at = at.parentNode; continue; }
    const e = new Element(doc, tag);
    for (const [, k, v] of attrs.matchAll(/([\w-]+)(?:="([^"]*)")?/g)) e.setAttribute(k, v ?? '');
    at.append(e);
    if (!VOID.has(tag)) at = e;
  }
  doc.body = root.querySelector('body');
  doc.activeElement = doc.body;
  return doc;
}
