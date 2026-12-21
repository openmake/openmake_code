#!/usr/bin/env node
// ==============================================================
// 공용 계약 사본 동기화 — openmake_llm(원본)의 적합성 fixture·OpenAPI 를 contracts/ 로 당겨 온다.
// ==============================================================
// 사용: node tools/contracts-sync.mjs [--ref <브랜치|40자 SHA>] [--check] [--root <저장소 루트>]
//   --ref    원본의 브랜치 이름이나 40자 커밋 SHA (기본 main)
//   --check  바꾸지 않고 견주기만 한다 — 다르면 목록을 내고 exit 1
//   --root   이 저장소의 루트 (기본: 이 파일의 상위 폴더 — 시험이 임시 저장소를 줄 때 쓴다)
//
// 입력 contracts/SOURCE.json:
//   repo    원본 — "owner/name"(GitHub, 공개라 인증 없음) · git URL · 로컬 경로("/"·"./"·"../" 로 시작, 시험용)
//   commit  마지막으로 맞춘 원본 커밋 · syncedAt 그 시각(UTC) — 바뀐 것이 있을 때만 이 스크립트가 고친다
//   paths   { 원본 경로: 사본 경로 } — "/" 로 끝나면 폴더(거울: 원본에 없어진 파일은 사본에서도 지운다), 아니면 파일(덮어쓴다).
//           사본 경로는 contracts/ 안이어야 한다.
//   follow  [저장소 루트 기준 파일] — 원본과 같은 경로의 판 파일(.node-version 등). 판이 오를 때만 따르고 내려가면 경고만 낸다.
//
// 원본은 그 커밋만 얕게(--depth 1, blob:none) 받고 sparse-checkout 으로 필요한 경로만 꺼낸다. 임시 폴더는 끝날 때 지운다(실패 때도).
// 출력: 바뀐 것이 없으면 "변경 없음" 한 줄. 있으면 머리 한 줄 + 파일마다 "추가|변경|삭제 <경로>" 한 줄. 경고는 stderr.
// 종료 코드: 0 성공(변경 없음 포함) · 1 --check 에서 다름 · 2 오류(아무것도 쓰지 않는다).
// Node 내장 모듈만 쓴다.

import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const SOURCE_FILE = 'contracts/SOURCE.json';
const CONTRACTS_PREFIX = 'contracts/';
// 이 저장소의 것이라 동기화가 덮거나 지우면 안 되는 파일.
const LOCAL_FILES = ['contracts/SOURCE.json', 'contracts/README.md'];

class SyncError extends Error {}

function parseArgs(argv) {
  const opts = {
    ref: 'main',
    check: false,
    root: path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..'),
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === '--check') {
      opts.check = true;
    } else if (arg === '--ref' || arg === '--root') {
      const value = argv[i + 1];
      if (value === undefined || value.startsWith('-')) throw new SyncError(`${arg} 에 값이 없다`);
      i += 1;
      if (arg === '--root') opts.root = path.resolve(value);
      else opts.ref = value;
    } else {
      throw new SyncError(`모르는 인자: ${arg}`);
    }
  }
  if (!/^[A-Za-z0-9._/-]+$/.test(opts.ref) || opts.ref.startsWith('-')) {
    throw new SyncError(`--ref 값이 이상하다: ${opts.ref}`);
  }
  return opts;
}

// 상대 경로만, "."·".."·빈 마디·glob 문자 없이. 폴더는 끝에 "/" 하나.
function checkPath(p, what) {
  const bad = () => new SyncError(`SOURCE.json ${what} 경로가 이상하다: ${JSON.stringify(p)}`);
  if (typeof p !== 'string' || p === '' || p.startsWith('/') || /[\\*?[\]!#]/.test(p)) throw bad();
  const segments = (p.endsWith('/') ? p.slice(0, -1) : p).split('/');
  if (segments.some((s) => s === '' || s === '.' || s === '..')) throw bad();
  return p;
}

const isDirPath = (p) => p.endsWith('/');
// a 가 b 와 같거나, a 가 폴더이고 b 가 그 안에 있으면 참.
const covers = (a, b) => a === b || (isDirPath(a) && b.startsWith(a));

function readConfig(root) {
  const file = path.join(root, SOURCE_FILE);
  let raw;
  try {
    raw = fs.readFileSync(file, 'utf8');
  } catch (e) {
    throw new SyncError(`${SOURCE_FILE} 를 읽지 못함: ${e.message}`);
  }
  let cfg;
  try {
    cfg = JSON.parse(raw);
  } catch (e) {
    throw new SyncError(`${SOURCE_FILE} 가 JSON 이 아니다: ${e.message}`);
  }
  if (!cfg || typeof cfg !== 'object' || Array.isArray(cfg)) throw new SyncError(`${SOURCE_FILE} 는 객체여야 한다`);
  if (typeof cfg.repo !== 'string' || cfg.repo === '') throw new SyncError('SOURCE.json repo 가 없다');
  if (cfg.commit !== undefined && typeof cfg.commit !== 'string') throw new SyncError('SOURCE.json commit 은 문자열이어야 한다');
  if (!cfg.paths || typeof cfg.paths !== 'object' || Array.isArray(cfg.paths) || Object.keys(cfg.paths).length === 0) {
    throw new SyncError('SOURCE.json paths 가 비었다');
  }
  const follow = cfg.follow ?? [];
  if (!Array.isArray(follow)) throw new SyncError('SOURCE.json follow 는 배열이어야 한다');

  const mappings = Object.entries(cfg.paths).map(([src, dst]) => {
    checkPath(src, 'paths 원본');
    checkPath(dst, 'paths 사본');
    if (isDirPath(src) !== isDirPath(dst)) throw new SyncError(`폴더와 파일을 잇지 않는다: ${src} → ${dst}`);
    if (!dst.startsWith(CONTRACTS_PREFIX) || dst === CONTRACTS_PREFIX) {
      throw new SyncError(`사본 경로는 ${CONTRACTS_PREFIX} 안이어야 한다: ${dst}`);
    }
    return { src, dst };
  });
  for (const f of follow) {
    checkPath(f, 'follow');
    if (isDirPath(f) || f.startsWith(CONTRACTS_PREFIX)) throw new SyncError(`follow 는 contracts/ 밖의 파일이어야 한다: ${f}`);
  }
  // 대상끼리 겹치거나 이 저장소의 파일(SOURCE.json·README.md)을 덮으면 거울이 서로를 지운다.
  const targets = [...mappings.map((m) => m.dst), ...follow];
  targets.forEach((a, i) => {
    for (const local of LOCAL_FILES) {
      if (covers(a, local)) throw new SyncError(`동기화 대상이 ${local} 을 덮는다: ${a}`);
    }
    targets.forEach((b, j) => {
      if (i !== j && covers(a, b)) throw new SyncError(`동기화 대상이 겹친다: ${a} · ${b}`);
    });
  });
  return { file, cfg, mappings, follow };
}

function resolveRepoUrl(repo, root) {
  if (/^[A-Za-z][A-Za-z0-9+.-]*:\/\//.test(repo) || /^[\w.-]+@[\w.-]+:/.test(repo)) return repo;
  if (repo.startsWith('/') || repo.startsWith('./') || repo.startsWith('../')) return path.resolve(root, repo);
  if (/^[\w.-]+\/[\w.-]+$/.test(repo)) return `https://github.com/${repo}.git`;
  throw new SyncError(`SOURCE.json repo 를 알아볼 수 없다: ${repo}`);
}

function git(args, cwd) {
  try {
    return execFileSync('git', args, {
      cwd,
      encoding: 'utf8',
      stdio: ['ignore', 'pipe', 'pipe'],
      env: { ...process.env, GIT_TERMINAL_PROMPT: '0' },
    }).trim();
  } catch (e) {
    const detail = String(e.stderr ?? '').trim().split('\n').slice(-3).join(' / ');
    throw new SyncError(`git ${args[0]} 실패: ${detail || e.message}`);
  }
}

function resolveSha(url, ref, cwd) {
  if (/^([0-9a-f]{40}|[0-9a-f]{64})$/.test(ref)) return ref;
  const want = ref.startsWith('refs/') ? ref : `refs/heads/${ref}`;
  const line = git(['ls-remote', url, want], cwd)
    .split('\n')
    .find((l) => l.split('\t')[1] === want);
  if (!line) throw new SyncError(`원본에 ${want} 가 없다 (브랜치 이름이나 40자 SHA 를 준다)`);
  return line.split('\t')[0];
}

// 그 커밋 하나만 얕게, 필요한 경로의 blob 만 받는다.
function fetchSource(url, sha, sourcePaths, dir) {
  git(['init', '-q'], dir);
  git(['remote', 'add', 'origin', url], dir);
  git(['fetch', '-q', '--no-tags', '--depth', '1', '--filter=blob:none', 'origin', sha], dir);
  git(['sparse-checkout', 'set', '--no-cone', ...sourcePaths.map((p) => `/${p}`)], dir);
  git(['-c', 'advice.detachedHead=false', 'checkout', '-q', 'FETCH_HEAD'], dir);
  const head = git(['rev-parse', 'HEAD'], dir);
  if (head !== sha) throw new SyncError(`받은 커밋이 다르다: ${head} (기대 ${sha})`);
}

// 파일·폴더 여부. 심볼릭 링크는 다루지 않는다(사본에 원본 밖 내용이 섞이지 않게).
function kindOf(p) {
  let st;
  try {
    st = fs.lstatSync(p);
  } catch (e) {
    if (e.code === 'ENOENT') return 'none';
    throw e;
  }
  if (st.isSymbolicLink()) throw new SyncError(`심볼릭 링크는 다루지 않는다: ${p}`);
  if (st.isDirectory()) return 'dir';
  if (st.isFile()) return 'file';
  throw new SyncError(`파일도 폴더도 아니다: ${p}`);
}

function listFiles(dir) {
  const out = [];
  const walk = (rel) => {
    for (const ent of fs.readdirSync(path.join(dir, rel), { withFileTypes: true })) {
      const r = rel ? `${rel}/${ent.name}` : ent.name;
      const kind = kindOf(path.join(dir, r));
      if (kind === 'dir') walk(r);
      else out.push(r);
    }
  };
  walk('');
  return out.sort();
}

const sameBytes = (a, b) => fs.readFileSync(a).equals(fs.readFileSync(b));

function parseVersion(text) {
  const m = /^v?(\d+(?:\.\d+)*)$/.exec(text.trim());
  return m ? m[1].split('.').map(Number) : null;
}

function compareVersions(a, b) {
  for (let i = 0; i < Math.max(a.length, b.length); i += 1) {
    const d = (a[i] ?? 0) - (b[i] ?? 0);
    if (d !== 0) return Math.sign(d);
  }
  return 0;
}

// 원본(srcRoot)과 사본(root)을 견줘 할 일을 모은다. 여기서는 아무것도 쓰지 않는다.
function plan(srcRoot, root, mappings, follow, shortSha) {
  const changes = [];
  const warnings = [];
  const add = (kind, rel, src, note) => changes.push({ kind, rel, src, note });

  for (const { src, dst } of mappings) {
    const srcAbs = path.join(srcRoot, src);
    const dstAbs = path.join(root, dst);
    const srcKind = kindOf(srcAbs);
    const dstKind = kindOf(dstAbs);
    if (isDirPath(src)) {
      // 원본 폴더가 통째로 없으면 사본을 비우지 않고 멈춘다(경로가 옮겨졌을 수 있다 — SOURCE.json 을 사람이 고친다).
      if (srcKind !== 'dir') throw new SyncError(`원본 ${shortSha} 에 폴더 ${src} 가 없다`);
      if (dstKind === 'file') throw new SyncError(`사본 ${dst} 가 폴더가 아니다`);
      const srcFiles = new Set(listFiles(srcAbs));
      const dstFiles = new Set(dstKind === 'dir' ? listFiles(dstAbs) : []);
      for (const f of [...new Set([...srcFiles, ...dstFiles])].sort()) {
        if (!dstFiles.has(f)) add('추가', dst + f, path.join(srcAbs, f));
        else if (!srcFiles.has(f)) add('삭제', dst + f, null);
        else if (!sameBytes(path.join(srcAbs, f), path.join(dstAbs, f))) add('변경', dst + f, path.join(srcAbs, f));
      }
    } else {
      if (srcKind !== 'file') throw new SyncError(`원본 ${shortSha} 에 파일 ${src} 가 없다`);
      if (dstKind === 'dir') throw new SyncError(`사본 ${dst} 가 파일이 아니다`);
      if (dstKind === 'none') add('추가', dst, srcAbs);
      else if (!sameBytes(srcAbs, dstAbs)) add('변경', dst, srcAbs);
    }
  }

  // 판 파일은 오를 때만 따른다(node 는 늘 최신, 내리지 않는다).
  for (const f of follow) {
    const srcAbs = path.join(srcRoot, f);
    const dstAbs = path.join(root, f);
    if (kindOf(srcAbs) !== 'file') {
      warnings.push(`원본 ${shortSha} 에 ${f} 가 없다 — 따르지 않는다`);
      continue;
    }
    const dstKind = kindOf(dstAbs);
    if (dstKind === 'dir') throw new SyncError(`${f} 가 파일이 아니다`);
    if (dstKind === 'none') {
      add('추가', f, srcAbs);
      continue;
    }
    if (sameBytes(srcAbs, dstAbs)) continue;
    const ours = fs.readFileSync(dstAbs, 'utf8').trim();
    const theirs = fs.readFileSync(srcAbs, 'utf8').trim();
    const a = parseVersion(ours);
    const b = parseVersion(theirs);
    if (!a || !b) {
      warnings.push(`${f} 의 판을 읽지 못함(이 저장소 ${ours} · 원본 ${theirs}) — 따르지 않는다`);
    } else if (compareVersions(b, a) < 0) {
      warnings.push(`${f} 원본 판이 더 낮다(${ours} → ${theirs}) — 내리지 않는다`);
    } else {
      add('변경', f, srcAbs, `${ours} → ${theirs}`);
    }
  }
  return { changes, warnings };
}

// 지운 파일 위로 비게 된 폴더를 걷는다(거울 폴더 자체와 그 위는 남긴다).
function removeEmptyParents(root, rel, stopRel) {
  let dir = path.dirname(rel);
  while (dir.length > stopRel.length && dir.startsWith(stopRel)) {
    const abs = path.join(root, dir);
    if (fs.readdirSync(abs).length > 0) break;
    fs.rmdirSync(abs);
    dir = path.dirname(dir);
  }
}

// 지우기를 먼저 한다 — 원본에서 폴더가 같은 이름의 파일로 바뀌었어도 자리가 비어 있게.
function apply(root, changes, mappings) {
  for (const c of changes.filter((x) => x.kind === '삭제')) {
    fs.rmSync(path.join(root, c.rel));
    const mirror = mappings.find((m) => covers(m.dst, c.rel));
    removeEmptyParents(root, c.rel, mirror.dst.slice(0, -1));
  }
  for (const c of changes.filter((x) => x.kind !== '삭제')) {
    const dstAbs = path.join(root, c.rel);
    fs.mkdirSync(path.dirname(dstAbs), { recursive: true });
    fs.copyFileSync(c.src, dstAbs);
  }
}

function warn(message) {
  console.error(process.env.GITHUB_ACTIONS === 'true' ? `::warning::${message}` : `경고: ${message}`);
}

function main(argv) {
  let tmp;
  try {
    const opts = parseArgs(argv);
    const { file, cfg, mappings, follow } = readConfig(opts.root);
    const url = resolveRepoUrl(cfg.repo, opts.root);
    tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'contracts-sync-'));
    const sha = resolveSha(url, opts.ref, tmp);
    const shortSha = sha.slice(0, 12);
    const srcRoot = path.join(tmp, 'source');
    fs.mkdirSync(srcRoot);
    fetchSource(url, sha, [...mappings.map((m) => m.src), ...follow], srcRoot);

    const { changes, warnings } = plan(srcRoot, opts.root, mappings, follow, shortSha);
    warnings.forEach(warn);
    if (changes.length === 0) {
      console.log('변경 없음');
      return 0;
    }
    const before = cfg.commit ? cfg.commit.slice(0, 12) : '(없음)';
    console.log(`${cfg.repo} ${before} → ${shortSha} (${opts.ref}): ${changes.length}개`);
    for (const c of changes) console.log(`${c.kind} ${c.rel}${c.note ? ` (${c.note})` : ''}`);
    if (opts.check) return 1;

    apply(opts.root, changes, mappings);
    cfg.commit = sha;
    cfg.syncedAt = new Date().toISOString().replace(/\.\d{3}Z$/, 'Z');
    fs.writeFileSync(file, `${JSON.stringify(cfg, null, 2)}\n`);
    return 0;
  } catch (e) {
    console.error(`contracts-sync: ${e instanceof SyncError ? e.message : (e?.stack ?? e)}`);
    return 2;
  } finally {
    if (tmp) fs.rmSync(tmp, { recursive: true, force: true });
  }
}

// main 은 동기라 신호 처리는 main(과 finally 의 정리)이 끝난 뒤에 돈다 — Ctrl-C 로 git 이 죽어도 임시 폴더는 지워진다.
for (const signal of ['SIGINT', 'SIGTERM', 'SIGHUP']) {
  process.on(signal, () => process.exit(128 + os.constants.signals[signal]));
}
process.exitCode = main(process.argv.slice(2));
