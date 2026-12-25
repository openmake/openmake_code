// tools/licenses.mjs 의 약속. 실행: node --test tools/ (rust-toolchain.toml 의 툴체인이 PATH 에 있어야 한다)
import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';

import { OUT, TARGETS, cParts, collect, linked, missing, notice, standardLibrary, texts, traces } from './licenses.mjs';

const ROOT = path.resolve(import.meta.dirname, '..');
const read = (p) => fs.readFileSync(path.join(ROOT, p), 'utf8');
const own = fs.readdirSync(path.join(ROOT, 'crates'));

function temp(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'omk-licenses-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

/** 고지 파일을 도로 읽는다 — { 크레이트: [글] }. */
function parse(text) {
  const [list, bodies] = text.split(/\n== 라이선스 글 \d+ ==\n/);
  const byNumber = new Map(bodies.split(`\n${'='.repeat(80)}\n`).slice(1).map((b) => {
    const [head, ...rest] = b.split(`\n${'-'.repeat(80)}\n`);
    return [/^\[(\d+)\]/.exec(head)[1], rest.join('').trim()];
  }));
  return new Map(list.split('\n').filter((l) => l.includes(' | ') && /\[\d+\]$/.test(l))
    .map((l) => [l.split(' | ')[0], [...l.split(' | ').at(-1).matchAll(/\[(\d+)\]/g)].map((m) => byNumber.get(m[1]))]));
}

for (const [os, target] of Object.entries(TARGETS)) {
  test(`링크되는 크레이트가 모두 글과 함께 들어 있다 — ${target}`, () => {
    const listed = parse(notice(target, collect(target), { version: '', own: '', crates: [], texts: [{ name: 'x', text: 'x' }] }));
    const external = [...linked(target).keys()].filter((id) => !own.includes(id.split(' ')[0]));
    assert.ok(external.length > (os === 'linux' ? 80 : 150), String(external.length));
    assert.deepEqual([...listed.keys()].sort(), external.sort());
    for (const [id, bodies] of listed) {
      assert.ok(bodies.every((b) => b) && bodies.some((b) => b.length > 500), id);
      assert.ok(bodies.some((b) => /permi|licen[sc]e|public domain/i.test(b)), id);
    }
    const crates = new Set([...listed.keys()].map((id) => id.split(' ')[0]));
    for (const c of ['ring', 'regress', 'tokio']) assert.ok(crates.has(c), c);
    // Linux 에는 앱이 없다.
    assert.equal(crates.has('tauri'), os !== 'linux');
    // 다른 OS 의 것, 빌드 전용, proc-macro 는 배포물에 들어가지 않는다.
    assert.equal(crates.has('objc2'), os === 'darwin');
    assert.equal(crates.has('webview2-com-sys'), os === 'win32');
    for (const c of ['cc', 'tauri-build', 'serde_derive']) assert.ok(!crates.has(c), c);
    // 실행 파일에 함께 들어가는 Microsoft 의 정적 라이브러리(WebView2LoaderStatic.lib).
    if (os === 'win32') assert.ok([...listed].some(([id, b]) => id.startsWith('webview2-com-sys ') && b.some((x) => x.includes('Microsoft Corporation'))));
  });
}

test('판이 다른 rustc 가 PATH 앞에 있으면 멈추고, 바로잡는 명령을 알린다', { skip: process.platform === 'win32' }, (t) => {
  const dir = temp(t);
  const before = process.env.PATH;
  t.after(() => { process.env.PATH = before; });
  fs.writeFileSync(path.join(dir, 'rustc'), '#!/bin/sh\necho "rustc 1.0.0 (0000000 2015-05-15)"\n', { mode: 0o755 });
  process.env.PATH = `${dir}:${before}`;
  assert.throws(() => standardLibrary(TARGETS[process.platform]), /^Error: PATH 의 rustc 가 1\.0\.0 이다[^]*export PATH="\$\(dirname "\$\(rustup which rustc\)"\):\$PATH"$/);
});

test('표준 라이브러리와 그 외부 크레이트의 글이 있다', () => {
  const target = TARGETS[process.platform];
  const std = standardLibrary(target);
  assert.ok(std.own.includes('The Rust Project Developers'));
  assert.ok(std.texts.some((t) => t.name === 'MIT.txt') && std.texts.some((t) => t.name === 'Apache-2.0.txt'));
  const listed = parse(notice(target, [], std));
  assert.deepEqual([...listed.keys()], std.crates.map((c) => c.id));
  for (const [id, bodies] of listed) assert.ok(/^\S+ \d+\.\d+\.\d+$/.test(id) && bodies.some((b) => b?.length > 500), id);
  for (const c of ['hashbrown', 'rustc-demangle', ...(process.platform === 'darwin' ? ['addr2line', 'object', 'libc'] : [])]) {
    assert.ok([...listed.keys()].some((id) => id.startsWith(`${c} `)), c);
  }
});

test('musl 판의 C 라이브러리도 글과 함께 싣고, 모르는 것이 있으면 멈춘다', (t) => {
  const dir = temp(t);
  const libc = (v) => fs.writeFileSync(path.join(dir, 'libc.a'), `!<arch>\n\0${v}\0`);
  libc('1.2.5');
  fs.writeFileSync(path.join(dir, 'libunwind.a'), '');
  const listed = parse(notice(TARGETS.linux, [], { version: '', own: '', crates: [], texts: [], c: cParts(dir) }));
  assert.deepEqual([...listed.keys()], ['musl 1.2.5', 'LLVM libunwind', 'LLVM compiler-rt']);
  assert.ok(listed.get('musl 1.2.5')[0].includes('Rich Felker'));
  for (const id of ['LLVM libunwind', 'LLVM compiler-rt']) assert.ok(listed.get(id)[0].includes('LLVM Exceptions to the Apache 2.0 License'), id);
  libc('1.2.6');
  assert.throws(() => cParts(dir), /musl 이 1\.2\.6 이다/);
  libc('1.2.5');
  fs.writeFileSync(path.join(dir, 'libgcc.a'), '');
  assert.throws(() => cParts(dir), /모르는 파일이 있다: libgcc\.a/);
});

test('라이선스 글이 없는 크레이트가 있으면 멈춘다', (t) => {
  const dir = temp(t);
  const pkg = (repository) => ({ name: 'x', version: '1.0.0', license: 'MIT', repository, manifest_path: path.join(dir, 'Cargo.toml') });
  fs.writeFileSync(path.join(dir, 'copying.rs'), 'fn main() {}');
  fs.writeFileSync(path.join(dir, 'LICENSE'), 'Licensed under the MIT license.\n');
  assert.throws(() => texts(pkg('https://github.com/a/b')), /x 1\.0\.0 .*tools\/licenses\/a\/b\//);
  assert.throws(() => texts(pkg(null)), /라이선스 글이 없다/);
  assert.ok(texts(pkg('https://github.com/madsmtm/objc2')).length >= 3);
  fs.mkdirSync(path.join(dir, 'third_party'));
  fs.writeFileSync(path.join(dir, 'third_party/LICENSE-MIT'), `${'MIT '.repeat(200)}\r\n`);
  assert.deepEqual(texts(pkg(null)).map((x) => [x.name, x.text.length]), [['LICENSE', 31], ['LICENSE-MIT', 799]]);
});

test('실행 파일에 흔적이 있는데 고지에 없는 크레이트를 찾는다', (t) => {
  const exe = path.join(temp(t), 'exe');
  fs.writeFileSync(exe, '\0/home/u/.cargo/registry/src/index.crates.io-1/idna-1.1.0/src/lib.rs\0C:\\u\\.cargo\\registry\\src\\index.crates.io-1\\muda-0.17.1\\src\\a.rs'
    + '\0/rust/deps/addr2line-0.27.1/src/lib.rs\0/rust/deps\\hashbrown-0.17.1\\src\\raw.rs\0');
  assert.deepEqual(traces(exe), ['addr2line 0.27.1', 'hashbrown 0.17.1', 'idna 1.1.0', 'muda 0.17.1']);
  const text = 'idna 1.1.0 | MIT | [1]\nmuda 0.17.0 | MIT | [1]\naddr2line 0.27.1 | MIT | [1]\n\n== 라이선스 글 1 ==\nhashbrown 0.17.1 | ';
  assert.deepEqual(missing(text, traces(exe)), ['hashbrown 0.17.1', 'muda 0.17.1']);
});

test('릴리스 묶음은 그 글을 담는다', () => {
  const [[from, to]] = Object.entries(JSON.parse(read('crates/omk-app/tauri.release.conf.json')).bundle.resources);
  assert.equal(path.resolve(ROOT, 'crates/omk-app', from), OUT);
  assert.equal(to, path.basename(OUT));
  const yml = read('.github/workflows/release.yml');
  assert.equal(yml.match(/tauri build .*--config tauri\.release\.conf\.json/g)?.length, yml.match(/tauri build /g).length);
  assert.equal(yml.match(/licenses\.mjs make/g)?.length, 3);
  assert.equal(yml.match(/licenses\.mjs check/g)?.length, 3);
});
