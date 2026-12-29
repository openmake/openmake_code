// 앱의 연결 창(crates/omk-app/ui/connect.js)이 다음에 할 일을 말하는가, 그리고 앱의 그림.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';
import zlib from 'node:zlib';

import { documentOf } from './app-chat-dom.mjs';

const at = (f) => new URL(`../crates/omk-app/${f}`, import.meta.url);
const read = (f) => fs.readFileSync(at(f), 'utf8');

/** 연결 창 하나. `mode` 는 고른 갈래. 문구는 이름 그대로 나온다. */
async function connect(mode) {
  const document = documentOf(read('ui/connect.html'));
  const find = document.querySelector;
  document.querySelector = (s) => (s === 'input[name="have"]:checked' ? { value: mode } : find(s));
  const down = [];
  const box = document.getElementById('modelBox');
  box.scrollIntoView = (how) => down.push(how.block);
  let view = { saved: [], found: null, tested: null, busy: null, error: null, note: null, warning: null };
  let redraw;
  const context = {
    document, setTimeout, console,
    ResizeObserver: class { observe() {} },
    addEventListener: (type, f) => { if (type === 'redraw') redraw = f; },
  };
  context.window = { __TAURI__: { core: { invoke: async (c) => structuredClone({ strings: { table: {}, lang: 'ko' }, connect_view: view }[c] ?? null) } } };
  vm.runInNewContext(`${read('ui/common.js')}\n${read('ui/connect.js')}`, context);
  await new Promise((r) => setImmediate(r));
  const $ = (id) => document.getElementById(id);
  return { $, down, status: () => $('status').textContent, set: async (more) => { view = { ...view, ...more }; await redraw(); } };
}
const TESTED = { name: 'local', models: ['a', 'b'], context: { tokens: 1000, known: true } };

test('저장할 수 없는 까닭을 단추 곁에서 말한다', async () => {
  const c = await connect('address');
  assert.equal(c.status(), 'connect.save.test');
  await c.set({ busy: 'testing' });
  assert.equal(c.status(), 'connect.busy.testing', '하는 일이 먼저다');
  await c.set({ busy: null, error: { at: 'other', text: '까닭' } });
  assert.equal(c.status(), '까닭', '잘못이 먼저다');
  await c.set({ error: null, tested: TESTED });
  c.$('model').value = '';
  c.$('model').fire('change');
  assert.equal(c.status(), 'connect.model.choose');
  assert.ok(c.$('save').disabled);
  c.$('model').value = 'b';
  c.$('model').fire('change');
  assert.equal(c.status(), '');
  assert.ok(!c.$('save').disabled);
  await c.set({ tested: { ...TESTED, models: [] } });
  assert.equal(c.status(), 'connect.save.type');
  assert.equal((await connect('local')).status(), 'connect.save.pick');
  assert.equal((await connect('nothing')).status(), '');
});

test('쓰지 못하는 연결은 까닭을 말하고, 지우기만 할 수 있다', async () => {
  const c = await connect('address');
  await c.set({ saved: [
    { name: 'good', model: 'm', base_url: 'http://127.0.0.1:1/v1', key: 'none', current: false, fault: null },
    { name: 'odd', model: null, base_url: '', key: 'unseen', current: false, fault: { text: '쓸 수 없습니다.', given: [{ text: '<b>까닭</b>' }] } },
  ] });
  const [good, odd] = c.$('saved').children;
  assert.deepEqual(good.querySelectorAll('button').map((b) => b.textContent), ['connect.use', 'connect.forget']);
  assert.deepEqual(odd.querySelectorAll('button').map((b) => b.textContent), ['connect.forget']);
  assert.ok(odd.textContent.includes('odd') && odd.textContent.includes('쓸 수 없습니다.<b>까닭</b>'), odd.textContent);
  assert.ok(!odd.textContent.includes('connect.has.unseen'));
});

test('같은 말은 다시 넣지 않는다', async () => {
  const c = await connect('address');
  const kept = c.$('status').children[0];
  c.$('address').value = 'http';
  c.$('address').fire('input');
  assert.equal(c.$('status').children[0], kept);
});

test('붙어 본 뒤에 나온 모델 칸으로 한 번 내려 준다', async () => {
  const c = await connect('address');
  assert.deepEqual(c.down, []);
  await c.set({ tested: TESTED });
  assert.deepEqual(c.down, ['nearest']);
  c.$('model').fire('change');
  assert.deepEqual(c.down, ['nearest'], '고를 때 화면이 움직인다');
});

test('앱의 그림은 바탕이 투명하다', () => {
  const corner = (png) => {
    const parts = [];
    let head;
    for (let i = 8; i < png.length; i += 12 + png.readUInt32BE(i)) {
      const body = png.subarray(i + 8, i + 8 + png.readUInt32BE(i));
      const kind = png.toString('latin1', i + 4, i + 8);
      if (kind === 'IHDR') head = body;
      if (kind === 'IDAT') parts.push(body);
    }
    assert.deepEqual([head[8], head[9]], [8, 6], '색마다 8비트인 RGBA 다');
    // 첫 줄의 첫 점은 어느 거르개로도 값 그대로다.
    return zlib.inflateSync(Buffer.concat(parts))[4];
  };
  assert.equal(corner(fs.readFileSync(at('icons/32x32.png'))), 0);
  const ico = fs.readFileSync(at('icons/icon.ico'));
  const sizes = Array.from({ length: ico.readUInt16LE(4) }, (_, i) => 6 + 16 * i).map((e) => {
    assert.equal(corner(ico.subarray(ico.readUInt32LE(e + 12), ico.readUInt32LE(e + 12) + ico.readUInt32LE(e + 8))), 0, `${ico[e]} 그림`);
    return ico[e] || 256;
  });
  assert.deepEqual(sizes, [16, 24, 32, 48, 64, 256]);
});

test('macOS 의 앱 그림은 둘레가 비어 있다', () => {
  // 그림이 가장자리까지 차면 시스템이 두르는 네모 안에서 다른 앱보다 크게 보인다.
  const rows = (png) => {
    const parts = [];
    let wide;
    for (let i = 8; i < png.length; i += 12 + png.readUInt32BE(i)) {
      const kind = png.toString('latin1', i + 4, i + 8);
      if (kind === 'IHDR') wide = png.readUInt32BE(i + 8);
      if (kind === 'IDAT') parts.push(png.subarray(i + 8, i + 8 + png.readUInt32BE(i)));
    }
    const raw = zlib.inflateSync(Buffer.concat(parts)), line = wide * 4 + 1;
    const out = [];
    for (let y = 0; y * line < raw.length; y++) {
      const now = Buffer.from(raw.subarray(y * line + 1, (y + 1) * line)), up = out[y - 1] ?? Buffer.alloc(line - 1);
      for (let x = 0; x < now.length; x++) {
        const a = now[x - 4] ?? 0, b = up[x], c = x < 4 ? 0 : up[x - 4], p = a + b - c;
        const near = [a, b, c].reduce((m, v) => (Math.abs(p - v) < Math.abs(p - m) ? v : m));
        now[x] += [0, a, b, (a + b) >> 1, near][raw[y * line]];
      }
      out.push(now);
    }
    return out;
  };
  const icns = fs.readFileSync(at('icons/icon.icns'));
  const sizes = [];
  for (let i = 8; i < icns.length; i += icns.readUInt32BE(i + 4)) {
    const body = icns.subarray(i + 8, i + icns.readUInt32BE(i + 4));
    if (body.toString('latin1', 1, 4) !== 'PNG') continue;
    const all = rows(body), n = all.length, edge = Math.floor(n * 0.05);
    const seen = (x, y) => all[y][x * 4 + 3];
    for (let k = 0; k < n; k++) for (const [x, y] of [[k, edge], [k, n - 1 - edge], [edge, k], [n - 1 - edge, k]]) assert.equal(seen(x, y), 0, `${n} 그림의 ${x},${y}`);
    assert.equal(seen(n / 2, n / 2), 255);
    sizes.push(n);
  }
  assert.ok(sizes.includes(128) && sizes.includes(1024), `${sizes}`);
});
