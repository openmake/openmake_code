/**
 * 배포물(앱·CLI)에 링크되는 외부 크레이트와 Rust 표준 라이브러리(musl 판은 그 C 라이브러리도)의 라이선스 글을 한 파일로 모은다. 릴리스마다 새로 만들고 커밋하지 않는다.
 *
 *   node tools/licenses.mjs make                 이 OS 의 것을 target/licenses/THIRD_PARTY_LICENSES.txt 로 만든다.
 *   node tools/licenses.mjs check <실행 파일>…    실행 파일에 소스 경로가 남은 크레이트가 그 파일에 모두 있는지 본다.
 *
 * 링크되는 것은 `cargo tree -e normal,no-proc-macro` 로 정한다(빌드 전용·proc-macro 제외). 글은 패키지에 든 파일을 글자 그대로 옮기고,
 * 패키지에 없으면 tools/licenses/ 의 것을 쓴다. 둘 다 없으면 멈춘다. MPL 크레이트의 소스 안내는 THIRD_PARTY_NOTICES.md 다.
 */
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const ROOT = path.resolve(import.meta.dirname, '..');
export const OUT = path.join(ROOT, 'target/licenses/THIRD_PARTY_LICENSES.txt');
export const TARGETS = { darwin: 'aarch64-apple-darwin', win32: 'x86_64-pc-windows-msvc', linux: 'x86_64-unknown-linux-musl' };
const BINARIES = { 'omk-app': '앱', 'omk-cli': 'CLI' };
/** 이 대상으로 내보내는 것 — Linux 에는 앱이 없다. */
const shipped = (target) => Object.keys(BINARIES).filter((pkg) => pkg !== 'omk-app' || !target.includes('-linux-'));
const LICENSE_FILE = /^(licen[sc]e|copying|copyright|notice|unlicense|patents)([-._].*)?$/i;

const run = (cmd, args) => execFileSync(cmd, args, { cwd: ROOT, encoding: 'utf8', maxBuffer: 1 << 28, stdio: ['ignore', 'pipe', 'inherit'] });
const clean = (s) => s.replace(/^\uFEFF/, '').replace(/\r\n?/g, '\n').replace(/[ \t]+$/gm, '').replace(/^\n+|\n+$/g, '');

/** `이름 판` → 그것이 들어가는 실행 파일들. 이 저장소의 크레이트도 들어 있다. */
export function linked(target) {
  const found = new Map();
  for (const pkg of shipped(target)) {
    const tree = run('cargo', ['tree', '--locked', '-p', pkg, '-e', 'normal,no-proc-macro', '--target', target, '--prefix', 'none', '--format', '{p}']);
    for (const line of tree.split('\n').filter(Boolean)) {
      const m = /^(\S+) v(\S+)/.exec(line);
      if (!m) throw new Error(`cargo tree 의 줄을 읽을 수 없다: ${line}`);
      const id = `${m[1]} ${m[2]}`;
      found.set(id, (found.get(id) ?? new Set()).add(pkg));
    }
  }
  return found;
}

function licenseFiles(dir) {
  return fs.readdirSync(dir, { withFileTypes: true, recursive: true })
    .filter((e) => e.isFile() && LICENSE_FILE.test(e.name) && !e.name.endsWith('.rs'))
    .map((e) => path.join(e.parentPath, e.name))
    .sort();
}

/** 크레이트 하나의 라이선스 글 — [{ name, text }]. `pkg` 는 `cargo metadata` 의 패키지. */
export function texts(pkg) {
  const found = licenseFiles(path.dirname(pkg.manifest_path));
  const repo = /^https:\/\/github\.com\/([^/]+\/[^/.]+)/.exec(pkg.repository ?? '')?.[1];
  const kept = repo && path.join(ROOT, 'tools/licenses', repo);
  if (kept && fs.existsSync(kept)) found.push(...fs.readdirSync(kept).sort().map((f) => path.join(kept, f)));
  const out = found.map((f) => ({ name: path.basename(f), text: clean(fs.readFileSync(f, 'utf8')) })).filter((t) => t.text);
  // 가장 짧은 라이선스(0BSD)도 600 자가 넘는다. 그보다 짧은 것만 있으면 "MIT 로 배포한다" 같은 안내뿐이다.
  if (!out.some((t) => t.text.length > 500)) {
    throw new Error(`${pkg.name} ${pkg.version} (${pkg.license}): 패키지에 라이선스 글이 없다 — ${pkg.repository} 의 것을 tools/licenses/${repo ?? '<소유자>/<저장소>'}/ 에 글자 그대로 둔다`);
  }
  return out;
}

const plain = (html) => clean(html.replace(/<[^>]+>/g, '')
  .replace(/&#(\d+);/g, (_, n) => String.fromCodePoint(Number(n)))
  .replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&quot;/g, '"').replace(/&amp;/g, '&'));

/** 툴체인의 고지 한 파일(`COPYRIGHT*.html`)에 든 크레이트들. */
function toolchainNotices(html) {
  return html.split('<h3>').slice(1).map((b) => {
    const name = /([A-Za-z0-9_-]+?)-(\d+\.\d+\.\d+\S*)<\/h3>/.exec(b);
    const license = /<b>License:<\/b>([^<]+)</.exec(b)?.[1].trim();
    if (!name || !license) throw new Error(`툴체인 고지의 꼴이 다르다: ${b.slice(0, 120)}`);
    const files = [...b.matchAll(/<summary><code>([^<]+)<\/code><\/summary>\s*<pre>([\s\S]*?)<\/pre>/g)];
    if (files.length !== b.split('<pre>').length - 1) throw new Error(`툴체인 고지의 글을 다 읽지 못했다: ${name[0]}`);
    return { name: name[1], version: name[2], license, texts: files.map((f) => ({ name: plain(f[1]), text: plain(f[2]) })) };
  }).filter((c) => c.texts.length);
}

// 표준 라이브러리의 저장소 안에 있는 크레이트. 이것들의 고지는 아래 `own` 이다.
const IN_TREE = new Set(['alloc', 'compiler_builtins', 'core', 'panic_abort', 'panic_unwind', 'proc_macro', 'profiler_builtins', 'rustc_std_workspace_alloc',
  'rustc_std_workspace_core', 'rustc_std_workspace_std', 'std', 'std_detect', 'sysroot', 'test', 'unwind', 'windows_link']);

/**
 * Rust 표준 라이브러리와 그것이 데리고 오는 외부 크레이트. 무엇이 드는지는 이 대상의 `.rlib` 로 정하고(툴체인의 목록에는 빠진 것이 있다),
 * 글은 툴체인에 든 `COPYRIGHT-library.html`, 거기 없으면 컴파일러까지 담은 `COPYRIGHT.html` 의 같은 이름에서 가져온다.
 */
export function standardLibrary(target) {
  const pinned = /^channel = "([^"]+)"/m.exec(fs.readFileSync(path.join(ROOT, 'rust-toolchain.toml'), 'utf8'))?.[1];
  const version = run('rustc', ['--version']).split(' ')[1];
  if (version !== pinned) {
    // `rustup run` 은 그 아래의 프로그램이 부르는 rustc 를 바꾸지 못한다 — PATH 앞에 둔다.
    throw new Error(`PATH 의 rustc 가 ${version} 이다 — 배포물을 만드는 ${pinned}(rust-toolchain.toml)으로 돌린다.\n`
      + 'rustup 이 있으면 이 저장소에서 다음을 친 뒤 같은 셸에서 묶는 데까지 한다: export PATH="$(dirname "$(rustup which rustc)"):$PATH"');
  }
  const sysroot = run('rustc', ['--print', 'sysroot']).trim();
  const doc = path.join(sysroot, 'share/doc/rust');
  const html = fs.readFileSync(path.join(doc, 'COPYRIGHT-library.html'), 'utf8');
  const start = html.indexOf('The following licenses cover');
  const end = html.indexOf('Out-of-tree dependencies', start);
  if (start < 0 || end < 0) throw new Error('COPYRIGHT-library.html 의 꼴이 다르다');
  const own = plain(html.slice(start, html.lastIndexOf('<', end))).replace(/^[ \t]+/gm, '').replace(/\n{2,}/g, '\n');
  const notices = [...toolchainNotices(html), ...toolchainNotices(fs.readFileSync(path.join(doc, 'COPYRIGHT.html'), 'utf8')).reverse()];

  const lib = path.join(sysroot, 'lib/rustlib', target, 'lib');
  const rlibs = fs.readdirSync(lib).filter((f) => f.endsWith('.rlib')).sort();
  const names = rlibs.map((f) => /^lib(.+)-[0-9a-f]+\.rlib$/.exec(f)[1]).filter((n) => !IN_TREE.has(n));
  const bytes = rlibs.map((f) => fs.readFileSync(path.join(lib, f), 'latin1'));
  const crates = names.map((name) => {
    const same = notices.filter((c) => c.name.replaceAll('-', '_') === name);
    if (!same.length) throw new Error(`표준 라이브러리의 ${name}: 툴체인의 고지에 없다`);
    const trace = new RegExp(`[/\\\\]${name.replaceAll('_', '[-_]')}-(\\d+\\.\\d+\\.\\d+)[/\\\\]`);
    const built = bytes.map((b) => trace.exec(b)?.[1]).find(Boolean);
    const from = same.find((c) => c.version === built) ?? same[0];
    return { id: `${from.name} ${built ?? from.version}`, license: from.license, texts: from.texts };
  });
  const used = fs.readdirSync(path.join(doc, 'licenses')).filter((f) => own.includes(f.replace(/\.txt$/, ''))).sort();
  const c = target.endsWith('-musl') ? cParts(path.join(lib, 'self-contained')) : [];
  return { version, own, crates, c, texts: used.map((name) => ({ name, text: clean(fs.readFileSync(path.join(doc, 'licenses', name), 'utf8')) })) };
}

/** Rust 툴체인이 musl 실행 파일에 넣는 C 쪽(`self-contained` 폴더). 글은 툴체인에 없어 tools/licenses/ 의 것을 쓴다. */
const C_PARTS = [
  { id: 'musl 1.2.5', files: ['libc.a', 'crt1.o', 'Scrt1.o', 'rcrt1.o', 'crti.o', 'crtn.o'], license: 'MIT', repository: 'https://musl.libc.org', text: 'musl/COPYRIGHT' },
  { id: 'LLVM libunwind', files: ['libunwind.a'], license: 'Apache-2.0 WITH LLVM-exception', repository: 'https://github.com/llvm/llvm-project', text: 'llvm/llvm-project/libunwind-LICENSE.TXT' },
  { id: 'LLVM compiler-rt', files: ['crtbegin.o', 'crtbeginS.o', 'crtend.o', 'crtendS.o'], license: 'Apache-2.0 WITH LLVM-exception', repository: 'https://github.com/llvm/llvm-project', text: 'llvm/llvm-project/compiler-rt-LICENSE.TXT' },
];

/** `dir`(이 대상의 `self-contained`)에 든 C 쪽 — 모르는 파일이 있거나 musl 의 판이 다르면 멈춘다. 툴체인을 올릴 때 글을 다시 맞추게 된다. */
export function cParts(dir) {
  const known = new Set(C_PARTS.flatMap((c) => c.files));
  const strange = fs.readdirSync(dir).filter((f) => !known.has(f));
  if (strange.length) throw new Error(`툴체인의 self-contained 에 모르는 파일이 있다: ${strange.join(', ')} — 라이선스를 찾아 tools/licenses/ 에 둔다`);
  const musl = /\0(\d+\.\d+\.\d+)\0/.exec(fs.readFileSync(path.join(dir, 'libc.a'), 'latin1'))?.[1];
  if (`musl ${musl}` !== C_PARTS[0].id) throw new Error(`툴체인의 musl 이 ${musl} 이다 — tools/licenses/musl/COPYRIGHT 는 ${C_PARTS[0].id} 의 것이다`);
  return C_PARTS.map(({ text, ...c }) => ({ ...c, texts: [{ name: path.basename(text), text: clean(fs.readFileSync(path.join(ROOT, 'tools/licenses', text), 'utf8')) }] }));
}

/** 이 대상에 링크되는 외부 크레이트 — [{ id, license, repository, binaries, texts }]. */
export function collect(target) {
  const meta = JSON.parse(run('cargo', ['metadata', '--format-version', '1', '--locked', '--filter-platform', target]));
  const own = new Set(meta.workspace_members);
  const byId = new Map(meta.packages.map((p) => [`${p.name} ${p.version}`, p]));
  const crates = [];
  for (const [id, pkgs] of [...linked(target)].sort(([a], [b]) => (a < b ? -1 : 1))) {
    const p = byId.get(id);
    if (!p) throw new Error(`cargo metadata 에 없다: ${id}`);
    if (own.has(p.id)) continue;
    crates.push({ id, license: p.license ?? p.license_file, repository: p.repository ?? '', binaries: [...pkgs], texts: texts(p) });
  }
  return crates;
}

/** 고지 파일의 글. */
export function notice(target, crates, std) {
  // 같은 글은 한 번만 싣는다(줄바꿈·빈칸만 다른 것도 같은 글로 본다).
  const all = new Map();
  const number = (id, list) => list.map(({ name, text }) => {
    const key = text.replace(/\s+/g, ' ');
    const t = all.get(key) ?? { n: all.size + 1, text, users: [] };
    all.set(key, t);
    t.users.push(`${id} (${name})`);
    return t.n;
  });
  const refs = (id, list) => [...new Set(number(id, list))].map((n) => `[${n}]`).join(' ');
  const lines = [
    'OpenMake Code — third-party licenses',
    `대상: ${target}. ${shipped(target).includes('omk-app') ? '앱(OpenMake Code)과 ' : ''}터미널 CLI(openmake-code)에 링크되는 외부 소프트웨어다. tools/licenses.mjs 가 만들었다.`,
    '줄마다: 이름 판 | 라이선스 | 들어가는 곳 | 저장소 | 아래 글의 번호', '',
    `== 크레이트 ${crates.length} ==`, '',
    ...crates.map((c) => `${c.id} | ${c.license} | ${c.binaries.map((b) => BINARIES[b]).join('·')} | ${c.repository} | ${refs(c.id, c.texts)}`), '',
    `== Rust ${std.version} 표준 라이브러리 — 외부 크레이트 ${std.crates.length} ==`, '',
    std.own, '', `글: ${refs('Rust 표준 라이브러리', std.texts)}`, '',
    ...std.crates.map((c) => `${c.id} | ${c.license} | ${refs(c.id, c.texts)}`), '',
    ...(std.c?.length ? [`== C 라이브러리 ${std.c.length} ==`, '', ...std.c.map((c) => `${c.id} | ${c.license} | ${c.repository} | ${refs(c.id, c.texts)}`), ''] : []),
    `== 라이선스 글 ${all.size} ==`,
  ];
  for (const t of all.values()) lines.push('', '='.repeat(80), `[${t.n}] ${t.users.join(', ')}`, '-'.repeat(80), t.text);
  return `${lines.join('\n')}\n`;
}

/** 실행 파일에 소스 경로(패닉 위치)가 남은 크레이트 — `cargo tree` 와 따로 아는 길이다. */
export function traces(file) {
  const found = [...fs.readFileSync(file, 'latin1').matchAll(/(?:[/\\]registry[/\\]src[/\\][^/\\]+|[/\\]rust[/\\]deps)[/\\]([A-Za-z0-9_-]+?)-(\d+\.\d+\.\d+[A-Za-z0-9.+-]*)[/\\]/g)];
  return [...new Set(found.map((m) => `${m[1]} ${m[2]}`))].sort();
}

/** 고지에 없는 크레이트. */
export function missing(text, ids) {
  const listed = new Set(text.split('\n== 라이선스 글 ')[0].split('\n').map((l) => l.split(' | ')[0]));
  return ids.filter((id) => !listed.has(id));
}

function make() {
  const target = TARGETS[process.platform];
  if (!target) throw new Error(`릴리스를 만들지 않는 OS: ${process.platform}`);
  const crates = collect(target);
  const std = standardLibrary(target);
  const text = notice(target, crates, std);
  fs.mkdirSync(path.dirname(OUT), { recursive: true });
  fs.writeFileSync(OUT, text);
  console.log(`${path.relative(ROOT, OUT)}: 크레이트 ${crates.length}, 표준 라이브러리의 외부 크레이트 ${std.crates.length}, C 라이브러리 ${std.c.length}, ${Buffer.byteLength(text)} 바이트`);
}

function check(...exes) {
  if (!exes.length) throw new Error('실행 파일을 준다');
  const text = fs.readFileSync(OUT, 'utf8');
  for (const exe of exes) {
    const ids = traces(exe);
    if (!ids.length) throw new Error(`크레이트의 흔적이 없다: ${exe}`);
    const lost = missing(text, ids);
    if (lost.length) throw new Error(`고지에 없는 크레이트가 들어 있다: ${exe} — ${lost.join(', ')}`);
    console.log(`통과: ${exe} — 흔적이 남은 크레이트 ${ids.length}개가 모두 고지에 있다`);
  }
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) {
  const [name, ...args] = process.argv.slice(2);
  try {
    const f = { make, check }[name];
    if (!f) throw new Error('make | check <실행 파일>…');
    f(...args);
  } catch (e) {
    console.error(e.message);
    process.exitCode = 1;
  }
}
