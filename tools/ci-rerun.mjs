#!/usr/bin/env node
// ==============================================================
// 러너를 배정받지 못해 취소된 CI 실행만 골라 "다시 건다/안 건다"를 정한다(.github/workflows/ci-rerun.yml 이 부른다).
// ==============================================================
// 사용: GH_REPO=<owner/name> node tools/ci-rerun.mjs --run <실행 번호> --attempt <시도 번호>
//
// 읽기만 한다 — 실제로 다시 거는 것(gh run rerun)은 워크플로의 다음 단계다. gh CLI 로 읽으므로 로컬에서도 돌려 볼 수 있다.
//
// 다시 거는 조건(모두 맞아야 한다. 모르는 모양이면 걸지 않는다):
//   1. 이 저장소의 브랜치에서 온 실행이고(포크 PR 제외) 실패로 끝났다
//   2. 성공하지 못한 job 이 모두 러너 미배정 취소다 — 취소 + 배정된 러너 없음 + 실행된 단계 없음 + 실패 주석이 모두 "not acquired by Runner".
//      새 push 로 교체된 취소·사람이 누른 취소도 러너와 단계가 비어 있을 수 있어 주석으로 가른다. 걸린 시간으로는 못 가른다
//      (미배정은 900~1251초, 교체 취소도 989초인 것이 있었다). 용량 안내(notice)는 두 경우에 다 붙어 근거가 못 된다.
//   3. 아직 그 브랜치의 최신이다 — 브랜치 머리가 그대로이고 같은 concurrency 그룹에 더 새 실행이 없다.
//      ci.yml 은 cancel-in-progress 라, 옛 실행을 되살리면 새 실행을 취소시킬 수 있다.
//   4. 시도가 MAX_ATTEMPTS 보다 적다 — 다시 건 실행이 끝나면 워크플로가 또 깨어나므로 이 상한이 되풀이를 끊는다.
//
// 출력: 판정 한 줄. GITHUB_OUTPUT 에 rerun=true|false, GITHUB_STEP_SUMMARY 에 이유. 상한에 닿으면 ::warning:: 도 낸다.
// 종료 코드: 0 판정함(안 건다 포함) · 2 오류(인자가 이상하거나 API 를 읽지 못함 — 출력이 없으니 걸리지 않는다).
// Node 내장 모듈만 쓴다.

import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import { fileURLToPath } from 'node:url';

// 첫 시도까지 셈한다 — 자동으로 다시 거는 것은 두 번까지.
export const MAX_ATTEMPTS = 3;

const UNACQUIRED = 'The job was not acquired by Runner of type hosted';
const PASSED = ['success', 'skipped', 'neutral'];
// ci.yml 을 깨우는 이벤트. 값은 concurrency 그룹(ci-${{ github.ref }})의 갈래 — PR 은 refs/pull/N/merge, 나머지는 refs/heads/<브랜치>.
const REF_KIND = { pull_request: 'pull', push: 'heads', workflow_dispatch: 'heads' };

const isText = (v) => typeof v === 'string' && v !== '';
const passed = (job) => PASSED.includes(job?.conclusion);

// job 이 러너 미배정 취소가 아니면 그 까닭, 맞으면 null.
function whyNotUnacquired(job, annotations) {
  if (job?.conclusion !== 'cancelled') return `결론이 cancelled 가 아니다(${job?.conclusion})`;
  if (job.runner_id !== 0) return '러너가 배정됐거나 배정 여부를 알 수 없다';
  if (!Array.isArray(job.steps) || job.steps.length > 0) return '실행된 단계가 있거나 단계 목록을 알 수 없다';
  if (!Array.isArray(annotations)) return '주석을 읽지 못했다';
  const failures = annotations.filter((a) => a?.annotation_level === 'failure');
  if (failures.length === 0) return '취소된 까닭을 적은 주석이 없다';
  if (!failures.every((a) => isText(a.message) && a.message.startsWith(UNACQUIRED))) return '주석이 러너 미배정이 아니다(교체·수동 취소 등)';
  return null;
}

/**
 * @param attempt     워크플로를 깨운 시도 번호
 * @param run         GET actions/runs/{id} — 지금의 모습
 * @param jobs        GET actions/runs/{id}/attempts/{attempt}/jobs
 * @param annotations { job id: GET check-runs/{id}/annotations } — 성공하지 못한 job 만
 * @param branchHead  지금 그 브랜치의 머리 커밋(브랜치가 없으면 null)
 * @param recentRuns  같은 워크플로의 같은 이름 브랜치 실행 목록(최신순)
 * @returns {{ rerun: boolean, code: string, reason: string }}
 */
export function decide({ attempt, run, jobs, annotations, branchHead, recentRuns }) {
  const no = (code, reason) => ({ rerun: false, code, reason });

  const repo = run?.repository?.full_name;
  const known =
    isText(repo) && isText(run.head_repository?.full_name) && isText(run.head_branch) && isText(run.head_sha) &&
    Object.hasOwn(REF_KIND, run.event) && Number.isInteger(run.run_number) && Number.isInteger(run.run_attempt);
  if (!known) return no('shape', '실행의 모양을 알 수 없다');
  if (run.head_repository.full_name !== repo) return no('fork', '포크에서 온 실행이다');
  if (run.status !== 'completed' || run.conclusion !== 'failure') return no('run', `실패로 끝난 실행이 아니다(${run.status}/${run.conclusion})`);
  if (run.run_attempt !== attempt) return no('moved', `이미 다시 걸렸다(지금 시도 ${run.run_attempt})`);

  const list = jobs?.jobs;
  if (!Array.isArray(list) || list.length !== jobs.total_count) return no('shape', 'job 목록이 다 읽히지 않았다');
  const bad = list.filter((job) => !passed(job));
  // job 이 하나도 없이 실패로 끝나는 실행도 있다(GITHUB_TOKEN 으로 연 동기화 PR).
  if (bad.length === 0) return no('shape', '실패로 끝났는데 성공하지 못한 job 이 없다');
  for (const job of bad) {
    const why = whyNotUnacquired(job, annotations?.[job?.id]);
    // job 이름은 PR 이 정할 수 있다 — 따옴표로 감싸 줄바꿈이 로그 명령(::…::)이 되지 않게 한다.
    if (why) return no('job', `${JSON.stringify(job?.name)}: ${why}`);
  }

  if (branchHead !== run.head_sha) return no('stale', '그 뒤로 브랜치가 바뀌었거나 지워졌다');
  if (!Array.isArray(recentRuns)) return no('shape', '더 새 실행이 있는지 알 수 없다');
  const newer = recentRuns.some(
    (r) => r?.head_repository?.full_name === repo && REF_KIND[r.event] === REF_KIND[run.event] && r.run_number > run.run_number,
  );
  if (newer) return no('stale', '같은 concurrency 그룹에 더 새 실행이 있다');

  if (attempt >= MAX_ATTEMPTS) return no('limit', `러너를 ${attempt}번째 시도까지 배정받지 못했다 — 더는 자동으로 걸지 않는다`);
  return { rerun: true, code: 'rerun', reason: `러너를 배정받지 못한 취소뿐이다(시도 ${attempt}/${MAX_ATTEMPTS})` };
}

/** 판정에 쓸 것을 읽는다. api(경로) 는 JSON 을 돌려주고, 없는 자원(404)이면 null 을 돌려준다. */
export function collect(api, repo, runId, attempt) {
  const base = `repos/${repo}/actions`;
  const run = api(`${base}/runs/${runId}`);
  const jobs = api(`${base}/runs/${runId}/attempts/${attempt}/jobs?per_page=100`);
  const annotations = {};
  for (const job of jobs?.jobs ?? []) {
    if (!passed(job)) annotations[job.id] = api(`repos/${repo}/check-runs/${job.id}/annotations?per_page=100`);
  }
  // 포크의 브랜치 이름은 남이 정한 값이고 이 저장소의 브랜치도 아니다 — 찾아보지 않는다.
  if (!isText(run?.head_branch) || run.head_repository?.full_name !== repo) return { attempt, run, jobs, annotations };
  const branch = encodeURIComponent(run.head_branch);
  return {
    attempt,
    run,
    jobs,
    annotations,
    recentRuns: api(`${base}/workflows/${run.workflow_id}/runs?branch=${branch}&per_page=100`)?.workflow_runs,
    // 새 push 를 놓치는 틈을 줄이려고 마지막에 읽는다.
    branchHead: api(`repos/${repo}/git/ref/heads/${branch.replaceAll('%2F', '/')}`)?.object?.sha ?? null,
  };
}

function ghApi(path) {
  try {
    return JSON.parse(execFileSync('gh', ['api', path], { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024, stdio: ['ignore', 'pipe', 'pipe'] }));
  } catch (e) {
    if (String(e.stderr).includes('(HTTP 404)')) return null;
    throw new Error(`gh api ${path} 실패: ${String(e.stderr || e.message).trim()}`);
  }
}

function parseArgs(argv, env) {
  const opts = {};
  for (let i = 0; i < argv.length; i += 2) {
    const key = { '--run': 'runId', '--attempt': 'attempt' }[argv[i]];
    if (!key) throw new Error(`모르는 인자: ${argv[i]}`);
    if (!/^[1-9][0-9]{0,15}$/.test(argv[i + 1] ?? '')) throw new Error(`${argv[i]} 는 양의 정수여야 한다`);
    opts[key] = Number(argv[i + 1]);
  }
  if (!opts.runId || !opts.attempt) throw new Error('--run 과 --attempt 가 있어야 한다');
  if (!/^[A-Za-z0-9._-]+\/[A-Za-z0-9._-]+$/.test(env.GH_REPO ?? '')) throw new Error('GH_REPO=<owner/name> 이 있어야 한다');
  return { ...opts, repo: env.GH_REPO };
}

function main() {
  const { repo, runId, attempt } = parseArgs(process.argv.slice(2), process.env);
  const { rerun, code, reason } = decide(collect(ghApi, repo, runId, attempt));
  const line = `실행 ${runId} 시도 ${attempt}: ${rerun ? '다시 건다' : '안 건다'} [${code}] ${reason}`;
  console.log(line);
  if (code === 'limit') console.log(`::warning title=CI 러너 미배정::실행 ${runId}: ${reason}. 손으로 다시 건다: gh run rerun ${runId} --failed`);
  if (process.env.GITHUB_STEP_SUMMARY) {
    fs.appendFileSync(process.env.GITHUB_STEP_SUMMARY, `${line}\n\nhttps://github.com/${repo}/actions/runs/${runId}/attempts/${attempt}\n`);
  }
  if (process.env.GITHUB_OUTPUT) fs.appendFileSync(process.env.GITHUB_OUTPUT, `rerun=${rerun}\n`);
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  try {
    main();
  } catch (e) {
    console.error(`::error::${e.message}`);
    process.exit(2);
  }
}
