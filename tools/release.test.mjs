// tools/release.mjs 와 release.yml 의 약속. 실행: node --test tools/
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';

import { SMOKE_MARK, files, workspaceVersion } from './release.mjs';

const ROOT = path.resolve(import.meta.dirname, '..');
const read = (p) => fs.readFileSync(path.join(ROOT, p), 'utf8');
const version = workspaceVersion();
const names = Object.values(files(version)).flat().map(([, name]) => name);

function run(args, env = {}) {
  const base = { ...process.env, ...env };
  delete base.GITHUB_ACTIONS;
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

test('두 OS 의 파일이 다 있을 때만 sha256 을 쓴다', (t) => {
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
  assert.equal(lines.length, 9);
  assert.ok(lines.includes(`ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  ${names[0]}`));
  for (const n of ['THIRD_PARTY_NOTICES.md', 'THIRD_PARTY_LICENSES-macos-arm64.txt', 'THIRD_PARTY_LICENSES-windows-x64.txt']) {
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
