// 앱의 대화상자(crates/omk-app/ui/dialog.js)가 초점을 어디에 두는가 — 창이 뜰 때 다른 데 치던 엔터·스페이스가 답이 되면 안 된다.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';

const read = (f) => fs.readFileSync(new URL(`../crates/omk-app/ui/${f}`, import.meta.url), 'utf8');

class Element {
  constructor(tag) { Object.assign(this, { tag, children: [], disabled: false }); }
  append(...c) { this.children.push(...c); }
  replaceChildren(...c) { this.children = c; }
  addEventListener() {}
  focus() { this.focused = true; }
}

/** 창이 `view` 를 받아 단추를 연 뒤의 단추들. */
async function buttons(view) {
  const byId = { content: new Element('main'), buttons: new Element('footer') };
  const invoke = async (c) => ({ strings: { table: {}, lang: 'ko' }, dialog_current: view })[c];
  const timers = [];
  vm.runInNewContext(`${read('common.js')}\n${read('dialog.js')}`, {
    window: { __TAURI__: { core: { invoke }, event: { listen: async () => {} } } },
    document: {
      documentElement: {}, querySelectorAll: () => [], getElementById: (id) => byId[id],
      createElement: (tag) => new Element(tag), addEventListener() {},
    },
    setTimeout: (f) => timers.push(f), clearTimeout() {}, addEventListener() {},
  });
  await new Promise((r) => setImmediate(r));
  assert.equal(timers.length, 1);
  assert.ok(byId.buttons.children.every((b) => b.disabled && !b.focused), '여는 시간 전에는 누를 수 없다');
  timers[0]();
  assert.ok(byId.buttons.children.every((b) => !b.disabled));
  return byId.buttons.children;
}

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
