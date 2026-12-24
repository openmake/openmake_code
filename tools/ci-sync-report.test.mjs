// ci.yml 의 report-to-sync-pr — 봇이 부른 CI 의 결과를 동기화 PR 에 커밋 상태로 붙이는 job 의 약속. 실행: node --test tools/
// 워크플로에 적힌 셸을 가짜 gh 로 실제로 돌린다(네트워크 없음).
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';

const yml = fs.readFileSync(path.resolve(import.meta.dirname, '../.github/workflows/ci.yml'), 'utf8');
const [head, body] = yml.split('\njobs:\n');
const jobs = Object.fromEntries(
  body.split(/\n(?= {2}[\w-]+:\n)/).map((text) => [text.match(/^ {2}([\w-]+):\n/)[1], text]),
);
const ID = 'report-to-sync-pr';
const field = (text, key) => text.match(new RegExp(`^ {4}${key}: (.+)$`, 'm'))[1];
const checks = Object.keys(jobs).filter((id) => id !== ID);
// 필수 검사의 이름은 main 보호에 적혀 있다.
const REQUIRED = 'Rust core (fmt → clippy → test → helper harness → deny)';

/** 적힌 셸을 돌려 gh 가 받은 요청을 돌려준다. */
function report(results, ghExit = 0) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'ci-sync-report-'));
  try {
    const log = path.join(dir, 'log');
    fs.writeFileSync(log, '');
    fs.writeFileSync(path.join(dir, 'gh'), `#!/bin/bash\nprintf '%s\\0' "$@" >> "$LOG"\nprintf '\\n' >> "$LOG"\nexit ${ghExit}\n`, { mode: 0o755 });
    const script = jobs[ID].split('        run: |\n')[1].replace(/^ {10}/gm, '');
    const [MACOS, WINDOWS, LINUX] = results;
    const r = spawnSync('bash', ['--noprofile', '--norc', '-eo', 'pipefail', '-c', script], {
      encoding: 'utf8',
      env: { PATH: `${dir}:${process.env.PATH}`, LOG: log, GITHUB_REPOSITORY: 'owner/name', SHA: 'abc123', RUN_URL: 'https://example.com/run', MACOS, WINDOWS, LINUX },
    });
    const calls = fs.readFileSync(log, 'utf8').split('\n').filter(Boolean).map((l) => l.split('\0').slice(0, -1));
    return { status: r.status, calls };
  } finally {
    fs.rmSync(dir, { recursive: true });
  }
}
const value = (call, key) => call.find((a) => a.startsWith(`${key}=`))?.slice(key.length + 1);

test('검사마다 같은 이름의 상태를 그 커밋에 붙인다', () => {
  const { status, calls } = report(['success', 'success', 'success']);
  assert.equal(status, 0);
  assert.deepEqual(calls.map((c) => value(c, 'context')), checks.map((id) => field(jobs[id], 'name')));
  assert.ok(calls.some((c) => value(c, 'context') === REQUIRED));
  for (const c of calls) {
    assert.ok(c.includes('repos/owner/name/statuses/abc123'));
    assert.equal(value(c, 'state'), 'success');
    assert.equal(value(c, 'target_url'), 'https://example.com/run');
  }
});

test('통과가 아닌 것은 통과로 적지 않는다', () => {
  for (const [result, state] of [['failure', 'failure'], ['cancelled', 'error'], ['skipped', 'error'], ['', 'error'], ['Success', 'error']]) {
    const { calls } = report([result, 'success', result]);
    assert.deepEqual(calls.map((c) => value(c, 'state')), [state, 'success', state], result);
  }
  // 붙이지 못하면 job 이 실패한다.
  assert.notEqual(report(['success', 'success', 'success'], 1).status, 0);
});

test('모든 검사를 기다리고, 봇이 동기화 브랜치에서 부른 실행만 옮긴다', () => {
  assert.equal(field(jobs[ID], 'needs'), `[${checks.join(', ')}]`);
  // 식의 문법이 JS 와 같아 그대로 셈해 본다.
  const when = new Function('always', 'startsWith', 'github', `return ${field(jobs[ID], 'if')}`);
  let always = false;
  const runs = (over) =>
    when(() => (always = true), (s, p) => s.startsWith(p), { event_name: 'workflow_dispatch', actor: 'github-actions[bot]', ref: 'refs/heads/contracts-sync/0123456789ab', ...over });
  assert.equal(runs({}), true);
  // 없으면 검사가 실패했을 때 이 job 을 건너뛴다.
  assert.ok(always);
  // 사람이 부른 실행과 다른 브랜치는 Contracts copy guard 를 비켜 간다.
  for (const over of [{ actor: 'someone' }, { ref: 'refs/heads/feat/x' }, { ref: 'refs/heads/feat/contracts-sync/x' }, { event_name: 'pull_request' }, { event_name: 'push' }]) {
    assert.equal(runs(over), false, JSON.stringify(over));
  }
});

test('쓰기 권한은 이 job 에만 있고 저장소의 코드를 돌리지 않는다', () => {
  assert.match(jobs[ID], /\n {4}permissions:\n {6}statuses: write\n {4}steps:/);
  assert.equal(yml.match(/: write/g).length, 1);
  assert.match(head, /\npermissions:\n {2}contents: read\n/);
  assert.doesNotMatch(jobs[ID], /^ +(- )?uses:/m);
});
