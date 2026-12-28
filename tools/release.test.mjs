// tools/release.mjs 와 release.yml 의 약속. 실행: node --test tools/
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createPrivateKey, createPublicKey, generateKeyPairSync, sign, verify } from 'node:crypto';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';

import { SMOKE_MARK, embeddedKeys, files, publicHex, signFiles, updateMessage, workspaceVersion } from './release.mjs';

const ROOT = path.resolve(import.meta.dirname, '..');
const read = (p) => fs.readFileSync(path.join(ROOT, p), 'utf8');
const version = workspaceVersion();
const names = Object.values(files(version)).flat().map(([, name]) => name);

function run(args, env = {}) {
  const base = { ...process.env, ...env };
  delete base.GITHUB_ACTIONS;
  if (!('OMK_UPDATE_SIGNING_KEY' in env)) delete base.OMK_UPDATE_SIGNING_KEY;
  if (!('GITHUB_REF_TYPE' in env)) delete base.GITHUB_REF_TYPE;
  return spawnSync(process.execPath, [path.join(ROOT, 'tools/release.mjs'), ...args], { env: base, encoding: 'utf8' });
}

function temp(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'omk-release-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

test('앱 파일 이름은 서버와 새 앱이 받는 꼴이다', () => {
  // openmake_llm apps/api/src/config/desktop-update.ts 의 MACOS_FILE_PATTERN·WINDOWS_FILE_PATTERN 글자 그대로.
  const server = [/^OpenMake-Code-[A-Za-z0-9.-]+\.dmg$/, /^OpenMake-Companion-Setup-[A-Za-z0-9.-]+\.exe$/];
  for (const p of server) assert.equal(names.filter((n) => p.test(n)).length, 1, String(p));
  // 게시 스크립트(publish-desktop.sh·publish-desktop-windows.sh)가 이름에서 판을 뽑는 식.
  assert.equal(names[0].replace(/^OpenMake-(Companion|Code)-([0-9.]+)-.*/, '$2'), version);
  assert.equal(names.find((n) => n.endsWith('.exe')).replace(/OpenMake-Companion-Setup-([0-9.]+)\.exe/, '$1'), version);
  const app = read('crates/omk-app-core/src/update.rs');
  assert.ok(app.includes('("macos", "OpenMake-Code-", ".dmg")') && app.includes('("windows", "OpenMake-Companion-Setup-", ".exe")'));
});

test('태그와 판이 다르면 멈춘다', () => {
  const at = (type, name) => run(['version'], { GITHUB_REF_TYPE: type, GITHUB_REF_NAME: name });
  assert.equal(at('tag', `v${version}`).stdout.trim(), version);
  assert.equal(at('branch', 'feat/x').stdout.trim(), version);
  for (const tag of ['v99.0.0', version, `v${version}-rc1`]) {
    const r = at('tag', tag);
    assert.equal(r.status, 1, tag);
    assert.equal(r.stdout, '');
  }
});

test('연기 시험 빌드와 C 런타임이 따로 있어야 하는 빌드는 내보내지 않는다', (t) => {
  const dir = temp(t);
  const exe = (name, text) => {
    fs.writeFileSync(path.join(dir, name), Buffer.concat([Buffer.from([0, 255]), Buffer.from(text)]));
    return path.join(dir, name);
  };
  const ok = exe('ok', 'KERNEL32.dll');
  assert.equal(run(['check', ok]).status, 0);
  assert.equal(run(['check', ok, exe('smoke', `x${SMOKE_MARK}\n`)]).status, 1);
  assert.equal(run(['check', exe('crt', 'VCRUNTIME140.dll')]).status, 1);
  assert.equal(run(['check']).status, 1);
  assert.ok(read('crates/omk-app/src/smoke.rs').includes(`println!("${SMOKE_MARK}")`));
});

test('Linux 실행 파일은 정적으로 링크한 것만 내보낸다', (t) => {
  const dir = temp(t);
  // 프로그램 헤더 둘만 있는 ELF64. 형식: https://refspecs.linuxfoundation.org/elf/gabi4+/ch5.pheader.html
  const elf = (name, ...types) => {
    const b = Buffer.alloc(64 + 56 * types.length);
    b.write('\x7fELF', 'latin1');
    b.writeBigUInt64LE(64n, 0x20);
    b.writeUInt16LE(56, 0x36);
    b.writeUInt16LE(types.length, 0x38);
    types.forEach((type, i) => b.writeUInt32LE(type, 64 + 56 * i));
    fs.writeFileSync(path.join(dir, name), b);
    return path.join(dir, name);
  };
  const [LOAD, DYNAMIC, INTERP] = [1, 2, 3];
  assert.equal(run(['check', elf('static-pie', LOAD, DYNAMIC)]).status, 0);
  const r = run(['check', elf('dynamic', LOAD, INTERP)]);
  assert.equal(r.status, 1);
  assert.match(r.stderr, /정적으로 링크하지 않은/);
});

test('세 OS 의 파일이 다 있을 때만 sha256 을 쓴다', (t) => {
  const dir = temp(t);
  for (const n of names.slice(1)) fs.writeFileSync(path.join(dir, n), 'abc');
  assert.equal(run(['sums', dir]).status, 1);
  assert.ok(!fs.existsSync(path.join(dir, 'SHA256SUMS')));
  fs.writeFileSync(path.join(dir, names[0]), 'abc');
  fs.writeFileSync(path.join(dir, 'extra'), '');
  assert.equal(run(['sums', dir]).status, 1);
  fs.rmSync(path.join(dir, 'extra'));
  assert.equal(run(['sums', dir]).status, 0);
  const lines = fs.readFileSync(path.join(dir, 'SHA256SUMS'), 'utf8').trimEnd().split('\n');
  assert.equal(lines.length, 11);
  assert.ok(lines.includes(`ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  ${names[0]}`));
  for (const n of ['THIRD_PARTY_NOTICES.md', 'THIRD_PARTY_LICENSES-macos-arm64.txt', 'THIRD_PARTY_LICENSES-windows-x64.txt', 'THIRD_PARTY_LICENSES-linux-x64.txt']) {
    assert.ok(lines.some((l) => l.endsWith(`  ${n}`)), n);
  }
});

test('릴리스 워크플로는 태그와 손 실행에만 돌고, 쓰는 권한은 릴리스 job 하나뿐이다', () => {
  const yml = read('.github/workflows/release.yml');
  const on = yml.slice(yml.indexOf('\non:'), yml.indexOf('\npermissions:'));
  assert.equal(on.trim(), "on:\n  push:\n    tags: ['v[0-9]+.[0-9]+.[0-9]+']\n  workflow_dispatch:");
  assert.equal(yml.match(/: write\b/g).length, 1);
  const release = yml.slice(yml.indexOf('\n  release:'));
  assert.ok(release.includes('contents: write'));
  assert.ok(release.includes("if: github.event_name == 'push' && github.ref_type == 'tag'"));
  assert.equal(yml.split('gh release create').length, 2);
  for (const [, ref] of yml.matchAll(/uses: \S+@(\S+)/g)) assert.match(ref, /^[0-9a-f]{40}$/);
});

// ── 업데이트 서명 ──

const pem = (key) => key.export({ type: 'pkcs8', format: 'pem' });

function released(t) {
  const dir = temp(t);
  for (const n of names) fs.writeFileSync(path.join(dir, n), `file ${n}`);
  return dir;
}

test('서명하는 바이트는 앱이 보는 것과 같다', () => {
  // crates/omk-app-core/src/signature.rs 의 시험이 같은 파일을 본다. 공개된 시험 키다.
  const v = JSON.parse(read('crates/omk-app-core/tests/update-signature.json'));
  const der = Buffer.concat([Buffer.from('302e020100300506032b657004220420', 'hex'), Buffer.from(v.seed, 'hex')]);
  const key = createPrivateKey({ key: der, format: 'der', type: 'pkcs8' });
  assert.equal(publicHex(key), v.publicKey);
  assert.deepEqual(v.cases.map((c) => c.os), ['macos', 'windows']);
  for (const c of v.cases) {
    assert.equal(updateMessage(c), c.message);
    assert.equal(sign(null, Buffer.from(c.message), key).toString('hex'), c.signature);
  }
});

test('키마다 OS 별 파일에 서명하고, 개인 키는 어디에도 남기지 않는다', (t) => {
  const dir = released(t);
  const keys = [generateKeyPairSync('ed25519').privateKey, generateKeyPairSync('ed25519').privateKey];
  const publicKeys = signFiles(dir, keys.map(pem).join(''), [publicHex(keys[1])]);
  assert.deepEqual(publicKeys, keys.map(publicHex));
  const text = fs.readFileSync(path.join(dir, 'SIGNATURES.json'), 'utf8');
  const all = JSON.parse(text);
  assert.deepEqual(Object.keys(all).sort(), [...names].sort());
  assert.equal(all[names[0]].os, 'macos');
  assert.equal(all[names.find((n) => n.endsWith('.exe'))].os, 'windows');
  assert.equal(all[names.find((n) => n.endsWith('-linux-x64'))].os, 'linux');
  for (const [file, e] of Object.entries(all)) {
    assert.equal(e.version, version);
    assert.equal(e.size, Buffer.byteLength(`file ${file}`));
    const message = Buffer.from(updateMessage({ ...e, file }));
    keys.forEach((k, i) => assert.ok(verify(null, message, createPublicKey(k), Buffer.from(e.signatures[i], 'hex'))));
  }
  for (const k of keys) assert.ok(!text.includes(pem(k).split('\n')[1]));
});

test('키가 없으면 건너뛰되, 앱에 공개 키를 묻었으면 멈춘다', (t) => {
  const dir = released(t);
  const none = path.join(dir, 'SIGNATURES.json');
  for (const secret of [undefined, '', '\n']) assert.equal(signFiles(dir, secret, []), null);
  assert.throws(() => signFiles(dir, undefined, ['ab']), /거절한다/);
  // 묻은 키와 다른 키로 서명하면 앱이 모두 거절한다.
  assert.throws(() => signFiles(dir, pem(generateKeyPairSync('ed25519').privateKey), ['ab']), /묻은 공개 키에 없다/);
  // 지금 앱에는 공개 키가 있다 — secret 이 사라지면 릴리스가 멈춘다.
  const r = run(['sign', dir]);
  assert.equal(r.status, 1);
  assert.match(r.stderr, /거절한다/);
  assert.ok(!fs.existsSync(none));
});

test('읽을 수 없는 키는 그 글을 찍지 않고 멈춘다', (t) => {
  const dir = released(t);
  const rsa = pem(generateKeyPairSync('rsa', { modulusLength: 2048 }).privateKey);
  const good = pem(generateKeyPairSync('ed25519').privateKey);
  const broken = good.replace('MC4C', 'AAAA');
  for (const secret of ['s3cret-text', rsa, broken, `${good}s3cret-text`]) {
    const r = run(['sign', dir], { OMK_UPDATE_SIGNING_KEY: secret });
    assert.equal(r.status, 1);
    assert.match(r.stderr, /여야 한다/);
    for (const part of ['s3cret-text', secret.split('\n')[1]]) if (part) assert.ok(!(r.stdout + r.stderr).includes(part));
  }
  assert.ok(!fs.existsSync(path.join(dir, 'SIGNATURES.json')));
});

test('앱에 묻은 공개 키를 읽는다', () => {
  assert.ok(embeddedKeys().every((k) => /^[0-9a-f]{64}$/.test(k)));
  // rustfmt 는 키가 하나면 = 뒤에서 줄을 바꾼다.
  const at = (list, gap = ' ') => embeddedKeys(`pub const UPDATE_PUBLIC_KEYS: &[&str] =${gap}&[${list}];`);
  assert.deepEqual(at('"AB"', '\n    '), ['ab']);
  assert.deepEqual(at(''), []);
  assert.deepEqual(at('\n    // 2027 "옛 키"\n    "AB",\n    "cd",\n'), ['ab', 'cd']);
  assert.throws(() => embeddedKeys('다른 글'));
});

test('키 발급은 공개 키만 찍고 있는 파일을 덮지 않는다', (t) => {
  const file = path.join(temp(t), 'key.pem');
  const r = run(['keygen', file]);
  assert.equal(r.status, 0);
  const text = fs.readFileSync(file, 'utf8');
  assert.equal(r.stdout, `${publicHex(createPrivateKey(text))}\n`);
  if (process.platform !== 'win32') assert.equal(fs.statSync(file).mode & 0o777, 0o600);
  assert.equal(run(['keygen', file]).status, 1);
  assert.equal(fs.readFileSync(file, 'utf8'), text);
  assert.equal(run(['keygen']).status, 1);
});

test('개인 키는 서명 단계의 환경에만 준다', () => {
  const yml = read('.github/workflows/release.yml');
  assert.equal(yml.match(/secrets\./g).length, 1);
  const step = yml.split('\n      - ').find((s) => s.includes('secrets.'));
  assert.ok(step.includes('OMK_UPDATE_SIGNING_KEY: ${{ secrets.OMK_UPDATE_SIGNING_KEY }}'));
  assert.ok(step.includes('run: node tools/release.mjs sign out'));
});

test('만든 릴리스를 최신으로 하지 않는다 — 서버 없이 쓰는 앱이 곧바로 받는다', () => {
  const made = read('.github/workflows/release.yml').split('\n').filter((l) => l.includes('gh release create'));
  assert.equal(made.length, 1);
  assert.match(made[0], / --latest=false /);
});
