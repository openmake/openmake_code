// 앱의 대화상자(crates/omk-app/ui/dialog.js)가 초점을 어디에 두는가 — 창이 뜰 때 다른 데 치던 엔터·스페이스가 답이 되면 안 된다.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';

const read = (f) => fs.readFileSync(new URL(`../crates/omk-app/ui/${f}`, import.meta.url), 'utf8');

class Element {
  constructor(tag) { Object.assign(this, { tag, children: [], disabled: false, on: {} }); }
  append(...c) { this.children.push(...c); }
  replaceChildren(...c) { this.children = c; }
  addEventListener(type, f) { this.on[type] = f; }
  focus() { this.focused = true; }
}

/** 창이 `view` 를 받아 단추를 연 뒤의 단추들, 키를 누르는 함수, Rust 로 보낸 답들. */
async function dialog(view) {
  const byId = { content: new Element('main'), buttons: new Element('footer') };
  const said = [];
  const invoke = async (c, args) => {
    if (c === 'dialog_answer') said.push([args.id, args.button]);
    return { strings: { table: {}, lang: 'ko' }, dialog_current: view }[c];
  };
  const timers = [];
  const keys = [];
  vm.runInNewContext(`${read('common.js')}\n${read('dialog.js')}`, {
    window: { __TAURI__: { core: { invoke }, event: { listen: async () => {} } } },
    document: {
      documentElement: {}, querySelectorAll: () => [], getElementById: (id) => byId[id],
      createElement: (tag) => new Element(tag), addEventListener: (type, f) => { if (type === 'keydown') keys.push(f); },
    },
    setTimeout: (f) => timers.push(f), clearTimeout() {}, addEventListener() {},
    ResizeObserver: class { observe() {} },
  });
  await new Promise((r) => setImmediate(r));
  assert.equal(timers.length, 1);
  assert.ok(byId.buttons.children.every((b) => b.disabled && !b.focused), '여는 시간 전에는 누를 수 없다');
  timers[0]();
  assert.ok(byId.buttons.children.every((b) => !b.disabled));
  const key = (name, repeat = false) => keys.forEach((f) => f({ key: name, repeat, preventDefault() {} }));
  return { buttons: byId.buttons.children, content: byId.content, key, said };
}

const buttons = async (view) => (await dialog(view)).buttons;

const view = (labels, command = null) => ({
  id: 1, title: 't', body: 'b', command, armMs: 500, buttons: labels.map((label, i) => ({ id: String(i), label, arms: i === 0 && labels.length > 1 })),
});

test('고를 것이 있는 창은 어느 단추에도 초점을 두지 않는다', async () => {
  const command = { notes: [], text: 'ls', folder: 'f', sandbox: true, sandboxNote: 's', allHint: null };
  for (const v of [view(['업데이트', '나중에']), view(['실행', '거부'], command)]) {
    assert.deepEqual((await buttons(v)).map((b) => Boolean(b.focused)), [false, false]);
  }
});

test('단추가 하나인 안내는 그 단추에 초점을 둔다', async () => {
  assert.deepEqual((await buttons(view(['확인']))).map((b) => Boolean(b.focused)), [true]);
});

test('설정으로 이끄는 안내는 Esc 로 닫고 단추는 제 번호로 답한다', async () => {
  const d = await dialog(view(['설정…', '확인']));
  d.key('Escape', true); // 누른 채 있는 키는 답이 아니다
  d.key('Enter');
  assert.deepEqual(d.said, []);
  d.key('Escape');
  d.buttons[1].on.click();
  d.buttons[0].on.click();
  assert.deepEqual(d.said, [[1, 'close'], [1, '1'], [1, '0']]);
});

test('준비하는 동안의 물음은 받은 글을 제 칸에 그린다', async () => {
  const facts = [{ text: '어디로', warn: true, given: ['https://m.example', '둘째 줄'] }, { text: '말뿐', warn: false, given: [] }];
  const d = await dialog({ ...view(['계속', '거부']), body: '', facts });
  const box = d.content.children.at(-1);
  assert.deepEqual(box.children.map((e) => [e.tag, e.className ?? '', e.textContent ?? '']), [['p', 'warn', '어디로'], ['pre', 'command', ''], ['p', '', '말뿐']]);
  assert.deepEqual(box.children[1].children.map((e) => e.children.map((r) => [r.className, r.textContent])), [[['row', 'https://m.example']], [['row', '둘째 줄']]]);
});
