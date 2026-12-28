// 앱의 대화 창(crates/omk-app/ui/chat.js)이 받은 글과 앱이 주는 명령을 다르게 그리는가, 화면 읽기에 무엇을 놓는가.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';

const read = (f) => fs.readFileSync(new URL(`../crates/omk-app/ui/${f}`, import.meta.url), 'utf8');

class Element {
  constructor(tag) { Object.assign(this, { tag, children: [], dataset: {}, attrs: {}, scrollHeight: 0, clientHeight: 0, text: '' }); }
  set textContent(v) { this.text = v; this.children = []; }
  get textContent() { return this.text; }
  append(...c) { this.children.push(...c); }
  appendChild(c) { this.children.push(c); }
  setAttribute(k, v) { this.attrs[k] = v; }
  removeAttribute(k) { if (k === 'tabindex') delete this.tabIndex; }
  addEventListener(type, f) { this[`on${type}`] = f; }
}

const table = {
  'chat.say.asking': '물음', 'chat.say.done': '끝', 'chat.say.failed': '실패', 'chat.say.closed': '닫힘', 'chat.error': '오류',
  'connect.guide': '설명서', 'said.from.why': '까닭', 'chat.undone.undo': '되돌림', 'chat.undone.nothing': '되돌린 것 없음',
};

/** 창 하나. `show` 는 Rust 가 준 모습을 그리게 한다. */
async function chat() {
  const byId = {};
  const $ = (id) => (byId[id] ??= new Element(id));
  const called = [];
  let seen;
  const context = {
    window: { __TAURI__: { core: { invoke: async (c) => { called.push(c); return c === 'strings' ? { table, lang: 'ko' } : new Promise(() => {}); } }, event: { listen: async () => {} } } },
    document: {
      documentElement: {}, hidden: false, querySelectorAll: () => [], getElementById: $,
      createElement: (tag) => new Element(tag), addEventListener() {},
    },
    setTimeout() {}, clearTimeout() {}, addEventListener() {}, matchMedia: () => ({ matches: false, addEventListener() {} }),
    ResizeObserver: class { constructor(f) { seen ??= f; } observe() {} }, // 첫째가 common.js 의 것이다
  };
  vm.createContext(context);
  vm.runInContext(`${read('common.js')}\n${read('chat.js')}`, context);
  await new Promise((r) => setImmediate(r));
  let from = 1;
  const show = (state, blocks = [], lines = []) => {
    context.v = { state, from, blocks: blocks.map((b, i) => ({ id: from + i, ...b })), head: { lines } };
    from += blocks.length;
    vm.runInContext('show(v)', context);
    return $('say').textContent;
  };
  return { $, show, called, run: (code) => vm.runInContext(code, context), resized: (box) => seen([{ target: box }]) };
}

const server = { text: '요청을 받지 않았습니다.', given: [{ from: '서버의 답', text: 'openmake-code agent trust forget /' }] };

test('받은 글은 이름을 단 인용이고, 앱이 주는 명령만 명령의 칸이다', async () => {
  const c = await chat();
  const lines = [{ text: '밖으로', given: [{ text: 'https://m.example' }] }, { text: '실행하세요', given: [{ text: 'openmake-code agent', run: true }] }, { text: '따로 받는다', guide: true }];
  c.show('running', [{ kind: 'question', text: '질문' }, { kind: 'error', ...server }], lines);
  const error = c.$('blocks').children.at(-1);
  const drawn = (e) => e.children.map((x) => [x.tag, x.className ?? '', x.textContent]);
  assert.deepEqual(drawn(error).slice(-2), [['span', 'from', '서버의 답'], ['span', 'given', 'openmake-code agent trust forget /']]);
  const [leaves, order, need] = c.$('lines').children;
  assert.deepEqual(drawn(leaves).at(-1), ['span', 'given', 'https://m.example']);
  assert.deepEqual(drawn(order).at(-1), ['code', 'run', 'openmake-code agent']);
  need.children.at(-1).onclick();
  assert.equal(c.called.at(-1), 'chat_guide');
});

test('실패로 끝나면 끝났다고 하지 않고 까닭을 읽는다', async () => {
  const c = await chat();
  c.show('idle');
  c.show('running', [{ kind: 'question', text: '하나' }]);
  assert.equal(c.show('idle', [{ kind: 'error', ...server }]), '실패 요청을 받지 않았습니다. 서버의 답: openmake-code agent trust forget /');
  assert.equal(c.show('running', [{ kind: 'question', text: '둘' }]), '');
  assert.equal(c.show('idle', [{ kind: 'answer', parts: [] }]), '끝', '앞 질문의 실패를 다시 읽지 않는다');
  c.show('running', [{ kind: 'question', text: '셋' }]);
  const long = c.show('idle', [{ kind: 'error', text: 'ㄱ', given: [{ from: '서버의 답', text: 'x'.repeat(5000) }] }]);
  assert.ok(long.length < 250, '긴 답은 앞만 읽는다');
  assert.equal(c.show('none', [{ kind: 'question', text: '넷' }]), '닫힘');
});

test('되돌리기의 끝에 앞 질문의 실패를 다시 읽지 않는다', async () => {
  const c = await chat();
  c.show('idle');
  c.show('running', [{ kind: 'question', text: '하나' }]);
  c.show('idle', [{ kind: 'error', ...server }]);
  c.show('running');
  assert.equal(c.show('idle', [{ kind: 'undone', files: [{ path: 'a', state: 'undone' }] }]), '되돌림');
  c.show('running');
  assert.equal(c.show('idle', [{ kind: 'note', text: '되돌릴 것이 없습니다' }]), '끝');
  c.show('running');
  assert.match(c.show('idle', [{ kind: 'error', ...server }]), /^실패 /, '되돌리기의 실패는 읽는다');
});

test('연 뒤 첫 알림을 한 번 읽는다', async () => {
  const c = await chat();
  const lines = [{ text: '밖으로 나갑니다. 보내는 곳:', given: [{ text: 'https://m.example' }] }, { text: '둘째' }];
  assert.equal(c.show('opening'), '');
  assert.equal(c.show('idle', [], lines), '밖으로 나갑니다. 보내는 곳: https://m.example');
  assert.equal(c.$('lines').hidden, false);
  assert.equal(c.show('running', [{ kind: 'question', text: '하나' }], lines), '');
  assert.equal(c.show('idle', [], lines), '끝');
  c.show('opening');
  assert.equal(c.$('lines').hidden, true);
});

test('넘치는 칸에만 Tab 이 선다', async () => {
  const c = await chat();
  const box = new Element('span');
  Object.assign(box, { scrollHeight: 690, clientHeight: 106 });
  c.resized(box);
  assert.equal(box.tabIndex, 0);
  box.clientHeight = 690;
  c.resized(box);
  assert.equal(box.tabIndex, undefined);
});

test('지난 대화의 까닭은 앱의 말과 이름을 단 인용이다', async () => {
  const c = await chat();
  const drawn = (e) => e.children.map((x) => [x.className ?? '', x.textContent]);
  const say = (error) => c.run(`state = 'idle'; pastAt = ${JSON.stringify({ error })}; pastSay()`);
  const status = c.$('pastStatus');
  say({ text: '열지 못했습니다. 까닭:', given: [{ text: '첫 줄' }] });
  assert.deepEqual(drawn(status), [['', '열지 못했습니다. 까닭:'], ['given', '첫 줄']]);
  const before = status.children[0];
  say({ text: '열지 못했습니다. 까닭:', given: [{ text: '첫 줄' }] });
  assert.equal(status.children[0], before, '같은 글을 다시 넣어 다시 읽히게 하지 않는다');
  say(null);
  assert.equal(status.children.length, 0, '할 말이 없으면 비운다');
  const row = (r) => c.run(`pastRow(${JSON.stringify({ id: 'a', title: 't', when: '', turns: 1, hit: null, ...r })}, true)`).children[0].children;
  assert.deepEqual(row({ state: 'broken', why: 'openmake-code' }).slice(-2).map((x) => [x.className, x.textContent]), [['from', '까닭'], ['given', 'openmake-code']]);
});
