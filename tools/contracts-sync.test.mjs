// tools/contracts-sync.mjs 시험 — 로컬 임시 git 저장소를 원본으로 삼는다(네트워크 없음).
// 실행: node --test tools/
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';

const SCRIPT = fileURLToPath(new URL('./contracts-sync.mjs', import.meta.url));

// 사용자·장비의 git 설정(서명·기본 브랜치 등)이 시험에 끼지 않게 한다.
const ENV = { ...process.env, GIT_CONFIG_GLOBAL: os.devNull, GIT_CONFIG_NOSYSTEM: '1' };
delete ENV.GITHUB_ACTIONS;

const PATHS = {
  'packages/core/conformance/': 'contracts/conformance/',
  'packages/api/openapi.v1.json': 'contracts/openapi.v1.json',
};
const FOLLOW = ['.node-version', '.npm-version'];

// 원본 저장소의 첫 상태. other.json·README.md·rust-toolchain.toml 은 동기화 대상이 아니다.
const UPSTREAM = {
  'packages/core/conformance/a.json': '{"a":1}\n',
  'packages/core/conformance/README.md': '# conformance\n',
  'packages/core/conformance/sub/b.json': '{"b":1}\n',
  'packages/api/openapi.v1.json': '{"openapi":"3.1.0"}\n',
  'packages/api/other.json': '{"other":1}\n',
  'README.md': '# upstream\n',
  'rust-toolchain.toml': '[toolchain]\nchannel = "1.0.0"\n',
  '.node-version': '26.15.1\n',
  '.npm-version': '12.2.3\n',
};

// 사본 저장소에만 있는 파일(동기화가 건드리면 안 된다).
const LOCAL = {
  'contracts/README.md': '# contracts\n',
  'README.md': '# copy\n',
  'rust-toolchain.toml': '[toolchain]\nchannel = "1.101.0"\n',
  'crates/x/src/lib.rs': 'pub fn x() {}\n',
};

function writeTree(root, files) {
  for (const [rel, body] of Object.entries(files)) {
    fs.mkdirSync(path.dirname(path.join(root, rel)), { recursive: true });
    fs.writeFileSync(path.join(root, rel), body);
  }
}

function gitIn(cwd, ...args) {
  return execFileSync('git', args, { cwd, env: ENV, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }).trim();
}

function commitAll(cwd, message) {
  gitIn(cwd, 'add', '-A');
  gitIn(cwd, '-c', 'user.name=test', '-c', 'user.email=test@example.com', 'commit', '-q', '-m', message);
  return gitIn(cwd, 'rev-parse', 'HEAD');
}

// 원본(upstream, git) · 사본(copy, git 아님) · 스크립트의 TMPDIR(tmp) 를 만든다. 처음엔 둘이 같다.
function setup(t) {
  const base = fs.mkdtempSync(path.join(os.tmpdir(), 'contracts-sync-test-'));
  t.after(() => fs.rmSync(base, { recursive: true, force: true }));
  const upstream = path.join(base, 'upstream');
  const copy = path.join(base, 'copy');
  const tmp = path.join(base, 'tmp');
  fs.mkdirSync(upstream);
  fs.mkdirSync(tmp);
  writeTree(upstream, UPSTREAM);
  gitIn(upstream, 'init', '-q', '-b', 'main');
  const first = commitAll(upstream, 'first');

  const copied = {};
  for (const [src, dst] of Object.entries(PATHS)) {
    for (const [rel, body] of Object.entries(UPSTREAM)) {
      if (src.endsWith('/') ? rel.startsWith(src) : rel === src) copied[dst + rel.slice(src.length)] = body;
    }
  }
  for (const f of FOLLOW) copied[f] = UPSTREAM[f];
  writeTree(copy, { ...LOCAL, ...copied });
  const source = { repo: upstream, commit: first, syncedAt: '2026-01-01T00:00:00Z', paths: PATHS, follow: FOLLOW };
  writeTree(copy, { 'contracts/SOURCE.json': `${JSON.stringify(source, null, 2)}\n` });

  const change = (files, removed = []) => {
    writeTree(upstream, files);
    for (const rel of removed) fs.rmSync(path.join(upstream, rel), { recursive: true });
    return commitAll(upstream, 'change');
  };
  const run = (...args) => {
    const r = spawnSync(process.execPath, [SCRIPT, '--root', copy, ...args], {
      env: { ...ENV, TMPDIR: tmp },
      encoding: 'utf8',
    });
    // 성공이든 실패든 임시 폴더를 남기지 않는다.
    assert.deepEqual(fs.readdirSync(tmp), [], '임시 폴더가 남았다');
    return { code: r.status, stdout: r.stdout, stderr: r.stderr, lines: r.stdout.trim().split('\n') };
  };
  return { upstream, copy, first, change, run };
}

// 경로 → 내용. 폴더 전체를 견줄 때 쓴다.
function snapshot(root) {
  const out = {};
  const walk = (rel) => {
    for (const ent of fs.readdirSync(path.join(root, rel), { withFileTypes: true })) {
      const r = rel ? `${rel}/${ent.name}` : ent.name;
      if (ent.isDirectory()) walk(r);
      else out[r] = fs.readFileSync(path.join(root, r), 'utf8');
    }
  };
  walk('');
  return out;
}

const outside = (snap, keep = () => false) =>
  Object.fromEntries(Object.entries(snap).filter(([rel]) => !rel.startsWith('contracts/') || keep(rel)));
const readSource = (copy) => JSON.parse(fs.readFileSync(path.join(copy, 'contracts/SOURCE.json'), 'utf8'));
const read = (copy, rel) => fs.readFileSync(path.join(copy, rel), 'utf8');

test('① 변경 없음 — 한 줄만 내고 아무것도 쓰지 않는다', (t) => {
  const { copy, run } = setup(t);
  const before = snapshot(copy);
  const r = run();
  assert.equal(r.code, 0, r.stderr);
  assert.equal(r.stdout, '변경 없음\n');
  assert.deepEqual(snapshot(copy), before);
});

test('② 파일 변경 — 사본을 덮어쓰고 SOURCE.json 의 commit·syncedAt 을 고친다', (t) => {
  const { copy, change, run } = setup(t);
  const second = change({
    'packages/api/openapi.v1.json': '{"openapi":"3.1.1"}\n',
    'packages/core/conformance/a.json': '{"a":2}\n',
  });
  const r = run();
  assert.equal(r.code, 0, r.stderr);
  assert.match(r.lines[0], new RegExp(` → ${second.slice(0, 12)} \\(main\\): 2개$`));
  assert.deepEqual(r.lines.slice(1), ['변경 contracts/conformance/a.json', '변경 contracts/openapi.v1.json']);
  assert.equal(read(copy, 'contracts/openapi.v1.json'), '{"openapi":"3.1.1"}\n');
  assert.equal(read(copy, 'contracts/conformance/a.json'), '{"a":2}\n');
  const source = readSource(copy);
  assert.equal(source.commit, second);
  assert.match(source.syncedAt, /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/);
  assert.notEqual(source.syncedAt, '2026-01-01T00:00:00Z');
  assert.deepEqual(source.paths, PATHS);
  assert.deepEqual(source.follow, FOLLOW);
  // 한 번 더 돌리면 맞춰진 상태다.
  assert.equal(run().stdout, '변경 없음\n');
});

test('③ 폴더는 거울 — 원본에서 지운 파일은 사본에서도 지우고 새 파일은 들인다', (t) => {
  const { copy, change, run } = setup(t);
  change({ 'packages/core/conformance/c.json': '{"c":1}\n' }, ['packages/core/conformance/sub']);
  const r = run();
  assert.equal(r.code, 0, r.stderr);
  assert.deepEqual(r.lines.slice(1), ['추가 contracts/conformance/c.json', '삭제 contracts/conformance/sub/b.json']);
  assert.equal(fs.existsSync(path.join(copy, 'contracts/conformance/sub')), false, '빈 폴더가 남았다');
  assert.equal(read(copy, 'contracts/conformance/c.json'), '{"c":1}\n');
  assert.deepEqual(fs.readdirSync(path.join(copy, 'contracts/conformance')).sort(), ['README.md', 'a.json', 'c.json']);
});

test('④ --check — 다르면 목록을 내고 exit 1, 아무것도 쓰지 않는다', (t) => {
  const { copy, change, run } = setup(t);
  const same = run('--check');
  assert.equal(same.code, 0, same.stderr);
  assert.equal(same.stdout, '변경 없음\n');

  change({ 'packages/api/openapi.v1.json': '{"openapi":"3.2.0"}\n' }, ['packages/core/conformance/a.json']);
  const before = snapshot(copy);
  const r = run('--check');
  assert.equal(r.code, 1, r.stderr);
  assert.deepEqual(r.lines.slice(1), ['삭제 contracts/conformance/a.json', '변경 contracts/openapi.v1.json']);
  assert.deepEqual(snapshot(copy), before);
});

test('⑤ contracts/ 밖은 만지지 않는다 — 원본의 다른 파일이 바뀌어도', (t) => {
  const { copy, change, run } = setup(t);
  change(
    {
      'packages/api/other.json': '{"other":2}\n',
      'README.md': '# upstream 2\n',
      'rust-toolchain.toml': '[toolchain]\nchannel = "2.0.0"\n',
      'packages/core/conformance/a.json': '{"a":3}\n',
      'packages/core/conformance/new/d.json': '{"d":1}\n',
    },
    ['packages/core/conformance/README.md'],
  );
  const before = snapshot(copy);
  const r = run();
  assert.equal(r.code, 0, r.stderr);
  const after = snapshot(copy);
  // contracts/ 밖(이 저장소의 README·rust-toolchain·crates, 판 파일)과 contracts/README.md 는 그대로다.
  const keepLocal = (rel) => rel === 'contracts/README.md';
  assert.deepEqual(outside(after, keepLocal), outside(before, keepLocal));
  assert.deepEqual(Object.keys(after).filter((rel) => !(rel in before)), ['contracts/conformance/new/d.json']);
  assert.deepEqual(Object.keys(before).filter((rel) => !(rel in after)), ['contracts/conformance/README.md']);
  assert.equal(fs.existsSync(path.join(copy, 'contracts/other.json')), false);
});

test('follow — 판이 오르면 따르고, 내려가면 경고만 내고 그대로 둔다', (t) => {
  const { copy, change, run } = setup(t);
  change({ '.node-version': '26.16.0\n', '.npm-version': '12.1.9\n' });
  const before = snapshot(copy);
  const r = run();
  assert.equal(r.code, 0, r.stderr);
  assert.deepEqual(r.lines.slice(1), ['변경 .node-version (26.15.1 → 26.16.0)']);
  assert.match(r.stderr, /^경고: \.npm-version 원본 판이 더 낮다\(12\.2\.3 → 12\.1\.9\) — 내리지 않는다$/m);
  assert.equal(read(copy, '.node-version'), '26.16.0\n');
  assert.equal(read(copy, '.npm-version'), '12.2.3\n');
  const changed = Object.keys(before).filter((rel) => snapshot(copy)[rel] !== before[rel]);
  assert.deepEqual(changed.sort(), ['.node-version', 'contracts/SOURCE.json']);

  // 판만 내려간 원본 커밋은 바뀐 것이 없다 — SOURCE.json 도 그대로.
  change({ '.node-version': '26.0.0\n' });
  const again = snapshot(copy);
  const down = run();
  assert.equal(down.code, 0, down.stderr);
  assert.equal(down.stdout, '변경 없음\n');
  assert.match(down.stderr, /\.node-version 원본 판이 더 낮다/);
  assert.deepEqual(snapshot(copy), again);
});

test('--ref — 40자 SHA 를 주면 그 커밋으로 맞춘다(fixture 는 옛 것으로도 돌아간다)', (t) => {
  const { copy, first, change, run } = setup(t);
  change({ 'packages/api/openapi.v1.json': '{"openapi":"9.9.9"}\n' });
  assert.equal(run().code, 0);
  const r = run('--ref', first);
  assert.equal(r.code, 0, r.stderr);
  assert.deepEqual(r.lines.slice(1), ['변경 contracts/openapi.v1.json']);
  assert.equal(read(copy, 'contracts/openapi.v1.json'), UPSTREAM['packages/api/openapi.v1.json']);
  assert.equal(readSource(copy).commit, first);

  const missing = run('--ref', 'no-such-branch');
  assert.equal(missing.code, 2);
  assert.match(missing.stderr, /refs\/heads\/no-such-branch 가 없다/);
});

test('원본에 폴더가 통째로 없으면 사본을 비우지 않고 실패한다', (t) => {
  const { copy, change, run } = setup(t);
  change({}, ['packages/core/conformance']);
  const before = snapshot(copy);
  const r = run();
  assert.equal(r.code, 2);
  assert.match(r.stderr, /폴더 packages\/core\/conformance\/ 가 없다/);
  assert.deepEqual(snapshot(copy), before);
});

test('SOURCE.json 이 contracts/ 밖이나 이 저장소의 파일을 가리키면 거절한다', (t) => {
  const { copy, run } = setup(t);
  const source = readSource(copy);
  const cases = [
    [{ ...source, paths: { 'README.md': 'README.md' } }, /contracts\/ 안이어야 한다/],
    [{ ...source, paths: { 'packages/core/conformance/': 'contracts/' } }, /contracts\/ 안이어야 한다/],
    [{ ...source, paths: { 'README.md': 'contracts/README.md' } }, /contracts\/README\.md 을 덮는다/],
    [{ ...source, paths: { 'packages/api/openapi.v1.json': 'contracts/../x.json' } }, /경로가 이상하다/],
    [{ ...source, follow: ['contracts/x'] }, /follow 는 contracts\/ 밖/],
  ];
  for (const [bad, message] of cases) {
    writeTree(copy, { 'contracts/SOURCE.json': JSON.stringify(bad) });
    const before = snapshot(copy);
    const r = run();
    assert.equal(r.code, 2, JSON.stringify(bad.paths));
    assert.match(r.stderr, message);
    assert.deepEqual(snapshot(copy), before);
  }
});
