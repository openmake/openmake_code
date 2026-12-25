// tools/ci-rerun.mjs 와 ci-rerun.yml 의 약속. 실행: node --test tools/
//
// ci-rerun.fixtures.json 은 2026-12-24 의 실제 ci 실행 응답(GitHub API)에서 판정에 쓰는 필드만 남긴 것이다
// (단계는 첫 단계와 성공하지 못한 단계만, 수동 취소 주석의 계정 이름은 @someone 으로 바꿨다).
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';

import { MAX_ATTEMPTS, collect, decide } from './ci-rerun.mjs';

const ROOT = path.resolve(import.meta.dirname, '..');
const FIXTURES = JSON.parse(fs.readFileSync(path.join(ROOT, 'tools/ci-rerun.fixtures.json'), 'utf8'));

// 그 실행이 막 끝났고 브랜치에 새 일이 없는 때의 입력.
function sample(name) {
  const { run, jobs, annotations } = structuredClone(FIXTURES[name]);
  return { attempt: run.run_attempt, run, jobs, annotations, branchHead: run.head_sha, recentRuns: [structuredClone(run)] };
}
// 미배정 표본에서 한 가지만 바꾼 입력 — 바꾼 그것 때문에 판정이 달라지는지 본다.
function changed(edit) {
  const input = sample('unacquiredPr');
  edit(input, input.jobs.jobs.find((j) => j.conclusion === 'cancelled'));
  return decide(input);
}
const swapJob = (input, job, from, pick) => {
  const other = FIXTURES[from].jobs.jobs.find(pick);
  input.jobs.jobs[input.jobs.jobs.indexOf(job)] = structuredClone(other);
  input.annotations[other.id] = structuredClone(FIXTURES[from].annotations[other.id]);
};
const waiting = (j) => j.conclusion === 'cancelled' && j.runner_id === 0;

test('러너 미배정으로만 취소된 실행은 다시 건다', () => {
  for (const name of ['unacquiredPush', 'unacquiredPr', 'unacquiredSecond']) {
    const r = decide(sample(name));
    assert.deepEqual([r.rerun, r.code], [true, 'rerun'], `${name}: ${r.reason}`);
  }
});

test('상한에 닿으면 걸지 않는다', () => {
  assert.equal(FIXTURES.unacquiredThird.run.run_attempt, MAX_ATTEMPTS);
  const r = decide(sample('unacquiredThird'));
  assert.deepEqual([r.rerun, r.code], [false, 'limit']);
});

test('교체·수동 취소와 단계 실패로 끝난 실제 실행은 걸지 않는다', () => {
  const expected = { replaced: 'run', replacedSlow: 'run', manualCancel: 'run', stepFailureMac: 'job', stepFailureWindows: 'job', noJobs: 'shape' };
  for (const [name, code] of Object.entries(expected)) {
    const r = decide(sample(name));
    assert.deepEqual([r.rerun, r.code], [false, code], `${name}: ${r.reason}`);
  }
});

test('모양이 같은 취소라도 주석이 교체·수동 취소면 걸지 않는다', () => {
  // 셋 다 cancelled · runner_id 0 · 단계 0개 — 미배정과 주석만 다르다.
  for (const from of ['replaced', 'replacedSlow', 'manualCancel']) {
    const r = changed((input, job) => swapJob(input, job, from, waiting));
    assert.deepEqual([r.rerun, r.code], [false, 'job'], from);
    assert.match(r.reason, /주석이 러너 미배정이 아니다/);
  }
});

test('미배정과 단계 실패가 섞이면 걸지 않는다', () => {
  const r = changed((input) => {
    const ok = input.jobs.jobs.find((j) => j.name.includes('Windows'));
    swapJob(input, ok, 'stepFailureWindows', (j) => j.conclusion === 'failure');
  });
  assert.deepEqual([r.rerun, r.code], [false, 'job']);
  assert.match(r.reason, /Windows.*결론이 cancelled 가 아니다\(failure\)/);
});

test('job 이 조건 하나라도 어기면 걸지 않는다', () => {
  const cases = [
    [/결론이/, (_, job) => { job.conclusion = 'timed_out'; }],
    [/결론이/, (_, job) => { job.conclusion = null; }],
    [/러너가 배정됐거나/, (_, job) => { job.runner_id = 1000024465; }],
    [/러너가 배정됐거나/, (_, job) => { delete job.runner_id; }],
    [/실행된 단계가/, (_, job) => { job.steps = [{ name: 'Set up job', conclusion: 'success' }]; }],
    [/실행된 단계가/, (_, job) => { delete job.steps; }],
    [/주석을 읽지 못했다/, (input, job) => { input.annotations[job.id] = null; }],
    [/주석을 읽지 못했다/, (input) => { delete input.annotations; }],
    [/취소된 까닭을 적은 주석이 없다/, (input, job) => { input.annotations[job.id] = input.annotations[job.id].filter((a) => a.annotation_level === 'notice'); }],
    [/주석이 러너 미배정이 아니다/, (input, job) => { input.annotations[job.id].push({ annotation_level: 'failure', message: 'The operation was canceled.' }); }],
    [/주석이 러너 미배정이 아니다/, (input, job) => { for (const a of input.annotations[job.id]) delete a.message; }],
  ];
  for (const [i, [reason, edit]] of cases.entries()) {
    const r = changed(edit);
    assert.deepEqual([r.rerun, r.code], [false, 'job'], `${i}`);
    assert.match(r.reason, reason, `${i}`);
  }
});

test('실행이나 job 목록의 모양을 알 수 없으면 걸지 않는다', () => {
  const edits = [
    (input) => { input.run = null; },
    (input) => { input.run.head_repository = null; }, // 포크가 지워진 PR
    (input) => { input.run.event = 'schedule'; },
    (input) => { delete input.run.run_number; },
    (input) => { delete input.run.run_attempt; },
    (input) => { input.jobs = null; },
    (input) => { input.jobs.total_count += 1; }, // 다 읽히지 않은 목록
    (input) => { input.jobs.jobs = input.jobs.jobs.filter((j) => j.conclusion === 'success'); input.jobs.total_count = input.jobs.jobs.length; },
    (input) => { delete input.recentRuns; },
  ];
  for (const [i, edit] of edits.entries()) assert.deepEqual([changed(edit).rerun, changed(edit).code], [false, 'shape'], `${i}`);
});

test('포크에서 온 실행은 걸지 않는다', () => {
  assert.equal(changed(({ run }) => { run.head_repository.full_name = 'someone/openmake_code'; }).code, 'fork');
});

test('끝나지 않았거나 이미 다시 걸린 실행은 걸지 않는다', () => {
  assert.equal(changed(({ run }) => { run.status = 'in_progress'; }).code, 'run');
  assert.equal(changed(({ run }) => { run.run_attempt = 2; }).code, 'moved');
});

test('새 push 나 더 새 실행이 있으면 옛 실행을 되살리지 않는다', () => {
  assert.equal(changed((input) => { input.branchHead = FIXTURES.unacquiredPush.run.head_sha; }).code, 'stale');
  assert.equal(changed((input) => { input.branchHead = null; }).code, 'stale'); // 지워진 브랜치

  // 같은 커밋으로 새 실행이 생기는 일도 있다(PR 을 닫았다 열기, 같은 브랜치를 다시 dispatch).
  const newer = (edit) => (input) => {
    const r = { ...structuredClone(input.run), run_number: input.run.run_number + 1 };
    edit(r, input);
    input.recentRuns.unshift(r);
  };
  assert.equal(changed(newer(() => {})).code, 'stale');
  // push 와 workflow_dispatch 는 refs/heads/<브랜치> 한 그룹이다.
  assert.equal(changed(newer((r, input) => { input.run.event = 'push'; r.event = 'workflow_dispatch'; })).code, 'stale');
  // 그룹이 다르면(PR 과 dispatch, 이름이 같은 포크 브랜치) 서로 취소하지 않는다.
  assert.equal(changed(newer((r) => { r.event = 'workflow_dispatch'; })).code, 'rerun');
  assert.equal(changed(newer((r) => { r.head_repository.full_name = 'someone/openmake_code'; })).code, 'rerun');
  assert.equal(changed(newer((r) => { r.run_number -= 2; })).code, 'rerun');
});

test('성공하지 못한 job 의 주석만 읽고, 포크의 브랜치는 찾아보지 않는다', () => {
  const repo = 'openmake/openmake_code';
  const { run, jobs, annotations } = structuredClone(FIXTURES.unacquiredPr);
  run.head_branch = 'feat/a b&c';
  const id = Object.keys(annotations)[0];
  const answers = {
    [`repos/${repo}/actions/runs/${run.id}`]: run,
    [`repos/${repo}/actions/runs/${run.id}/attempts/1/jobs?per_page=100`]: jobs,
    [`repos/${repo}/check-runs/${id}/annotations?per_page=100`]: annotations[id],
    [`repos/${repo}/actions/workflows/${run.workflow_id}/runs?branch=feat%2Fa%20b%26c&per_page=100`]: { workflow_runs: [run] },
    [`repos/${repo}/git/ref/heads/feat/a%20b%26c`]: { object: { sha: run.head_sha } },
  };
  const read = () => {
    const paths = [];
    const input = collect((p) => { paths.push(p); return answers[p] ?? null; }, repo, run.id, 1);
    return { paths, input };
  };
  const all = read();
  assert.deepEqual(all.paths.toSorted(), Object.keys(answers).toSorted());
  assert.equal(decide(all.input).code, 'rerun');

  delete answers[`repos/${repo}/git/ref/heads/feat/a%20b%26c`];
  assert.equal(decide(read().input).code, 'stale'); // 404 — 지워진 브랜치

  run.head_repository.full_name = 'someone/openmake_code';
  const fork = read();
  assert.equal(fork.paths.length, 3);
  assert.equal(decide(fork.input).code, 'fork');
});

// 가짜 gh 를 PATH 앞에 두고 스크립트를 그대로 돌린다. gh 는 /bin/sh 로 짠다 — Windows 러너에서는 이 시험을 돌리지 않는다(ci.yml 의 Tools tests 는 macOS).
function cli(t, name, args, { ghFails = false } = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'omk-ci-rerun-'));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const { run, jobs, annotations } = FIXTURES[name];
  const put = (file, v) => fs.writeFileSync(path.join(dir, file), JSON.stringify(v));
  put('run', run);
  put('jobs', jobs);
  put('annotations', Object.values(annotations)[0]);
  put('runs', { workflow_runs: [run] });
  put('ref', { object: { sha: run.head_sha } });
  const gh = ghFails
    ? 'echo "gh: Server Error (HTTP 502)" >&2; exit 1'
    : `case "$2" in */annotations*) f=annotations;; */jobs*) f=jobs;; */workflows/*) f=runs;; */git/ref/*) f=ref;; *) f=run;; esac; cat "${dir}/$f"`;
  fs.writeFileSync(path.join(dir, 'gh'), `#!/bin/sh\n${gh}\n`, { mode: 0o755 });
  const env = {
    ...process.env,
    PATH: `${dir}${path.delimiter}${process.env.PATH}`,
    GH_REPO: run.repository.full_name,
    GITHUB_OUTPUT: path.join(dir, 'output'),
    GITHUB_STEP_SUMMARY: path.join(dir, 'summary'),
  };
  const r = spawnSync(process.execPath, [path.join(ROOT, 'tools/ci-rerun.mjs'), ...args(run)], { env, encoding: 'utf8' });
  const read = (file) => (fs.existsSync(path.join(dir, file)) ? fs.readFileSync(path.join(dir, file), 'utf8') : '');
  return { status: r.status, stdout: r.stdout, stderr: r.stderr, output: read('output'), summary: read('summary') };
}
const ids = (run) => ['--run', String(run.id), '--attempt', String(run.run_attempt)];

test('판정을 GITHUB_OUTPUT 과 요약에 남기고, 상한은 경고로 낸다', { skip: process.platform === 'win32' }, (t) => {
  const go = cli(t, 'unacquiredPush', ids);
  assert.deepEqual([go.status, go.output], [0, 'rerun=true\n'], go.stderr);
  assert.match(go.summary, /다시 건다/);
  assert.doesNotMatch(go.stdout, /::warning/);

  const stop = cli(t, 'unacquiredThird', ids);
  assert.deepEqual([stop.status, stop.output], [0, 'rerun=false\n'], stop.stderr);
  assert.match(stop.stdout, /^::warning title=.*gh run rerun \d+ --failed$/m);
  assert.match(stop.summary, /안 건다/);

  const failed = cli(t, 'stepFailureMac', ids);
  assert.deepEqual([failed.status, failed.output], [0, 'rerun=false\n'], failed.stderr);
  assert.doesNotMatch(failed.stdout, /::warning/);
});

test('번호가 이상하거나 API 를 못 읽으면 판정을 내지 않고 실패한다', { skip: process.platform === 'win32' }, (t) => {
  const bad = [['--run', '1; id', '--attempt', '1'], ['--run', '--attempt', '1'], ['--run', '1'], ['--run', '1', '--attempt', '0'], ['--run', '0x10', '--attempt', '1'], ['--run', '1', '--attempt', '1', '--force', '1']];
  for (const args of bad) {
    const r = cli(t, 'unacquiredPush', () => args);
    assert.deepEqual([r.status, r.output], [2, ''], args.join(' '));
  }
  const r = cli(t, 'unacquiredPush', ids, { ghFails: true });
  assert.deepEqual([r.status, r.output], [2, '']);
  assert.match(r.stderr, /::error::.*502/);
});

test('워크플로는 최소 권한으로 돌고 PR 의 코드·글자를 쓰지 않는다', () => {
  const yml = fs.readFileSync(path.join(ROOT, '.github/workflows/ci-rerun.yml'), 'utf8').replace(/^\s*#.*\n/gm, '').replace(/ +#.*$/gm, '');
  assert.match(yml, /^permissions:\n {2}actions: write\n {2}checks: read\n {2}contents: read\n\n/m);
  assert.equal(yml.match(/permissions:/g).length, 1);
  // 이벤트에서 꺼내는 값은 이 셋뿐이다 — 브랜치 이름·제목·커밋 글은 남이 정한다.
  assert.deepEqual([...yml.matchAll(/github\.event[\w.]*/g)].map(([m]) => m).toSorted(), [
    'github.event.workflow_run.conclusion', 'github.event.workflow_run.id', 'github.event.workflow_run.run_attempt',
  ]);
  for (const [, run] of yml.matchAll(/^\s+run: (.*)$/gm)) assert.doesNotMatch(run, /\$\{\{/);
  assert.equal(yml.match(/actions\/checkout@/g).length, 1);
  assert.match(yml, /ref: main\n\s+persist-credentials: false\n/);
  for (const [, ref] of yml.matchAll(/uses: \S+@(\S+)/g)) assert.match(ref, /^[0-9a-f]{40}$/);
  // 이름으로 깨운다 — ci.yml 의 이름이 바뀌면 조용히 안 깨어난다.
  assert.match(yml, /workflows: \[ci\]/);
  assert.match(fs.readFileSync(path.join(ROOT, '.github/workflows/ci.yml'), 'utf8'), /^name: ci$/m);
});
