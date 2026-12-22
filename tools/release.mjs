/**
 * 릴리스 파일 — .github/workflows/release.yml 과 손 확인이 함께 쓴다.
 *
 *   node tools/release.mjs version              워크스페이스 판을 찍는다. 태그에서 돌면(GITHUB_REF_*) 태그와 같은지 본다.
 *   node tools/release.mjs collect <폴더>       이 OS 에서 만든 묶음과 CLI, 라이선스 글(tools/licenses.mjs)을 릴리스 이름으로 모은다.
 *   node tools/release.mjs check <실행 파일>…   배포해도 되는 실행 파일인지 본다.
 *   node tools/release.mjs sums <폴더>          두 OS 의 파일이 다 있는지 보고 고지와 SHA256SUMS 를 더한다.
 *
 * 앱 두 파일의 이름은 서버(openmake_llm `apps/api/src/config/desktop-update.ts`)와 옛 앱·새 앱의 업데이터가 받는 꼴이다. 바꾸지 않는다.
 */
import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..');
const NOTICES = ['LICENSE', 'NOTICE', 'THIRD_PARTY_NOTICES.md'];
const SUMS = 'SHA256SUMS';

/** `smoke` 기능을 켠 앱만 찍는 글(crates/omk-app/src/smoke.rs). 연기 시험이 켠 빌드에는 있음을 본다. */
export const SMOKE_MARK = 'omk-app smoke build';

const read = (p) => fs.readFileSync(path.join(ROOT, p), 'utf8');
const sha256 = (file) => createHash('sha256').update(fs.readFileSync(file)).digest('hex');

export function workspaceVersion() {
  const v = /^\[workspace\.package\][^[]*?^version = "([^"]+)"/m.exec(read('Cargo.toml'))?.[1];
  if (!/^\d+\.\d+\.\d+$/.test(v ?? '')) throw new Error(`워크스페이스 판을 읽을 수 없다: ${v}`);
  return v;
}

/** OS 마다 [만들어진 자리(target/release 아래), 릴리스 이름]. */
export function files(version) {
  const app = JSON.parse(read('crates/omk-app/tauri.conf.json')).productName;
  return {
    darwin: [
      [`bundle/dmg/${app}_${version}_aarch64.dmg`, `OpenMake-Code-${version}-arm64.dmg`],
      ['openmake-code', `openmake-code-${version}-macos-arm64`],
      ['../licenses/THIRD_PARTY_LICENSES.txt', 'THIRD_PARTY_LICENSES-macos-arm64.txt'],
    ],
    win32: [
      [`bundle/nsis/${app}_${version}_x64-setup.exe`, `OpenMake-Companion-Setup-${version}.exe`],
      ['openmake-code.exe', `openmake-code-${version}-windows-x64.exe`],
      ['../licenses/THIRD_PARTY_LICENSES.txt', 'THIRD_PARTY_LICENSES-windows-x64.txt'],
    ],
  };
}

function version() {
  const v = workspaceVersion();
  const { GITHUB_REF_TYPE: type, GITHUB_REF_NAME: tag } = process.env;
  if (type === 'tag' && tag !== `v${v}`) throw new Error(`태그 ${tag} 와 워크스페이스 판 ${v} 이 다르다`);
  console.log(v);
}

function collect(out) {
  const made = files(workspaceVersion())[process.platform];
  if (!made) throw new Error(`릴리스를 만들지 않는 OS: ${process.platform}`);
  fs.mkdirSync(out, { recursive: true });
  for (const [from, name] of made) {
    const to = path.join(out, name);
    fs.copyFileSync(path.join(ROOT, 'target/release', from), to);
    console.log(`${sha256(to)}  ${name}  ${fs.statSync(to).size}`);
  }
}

function check(...exes) {
  if (!exes.length) throw new Error('볼 실행 파일이 없다');
  for (const exe of exes) {
    const bytes = fs.readFileSync(exe);
    if (bytes.includes(SMOKE_MARK)) throw new Error(`연기 시험 기능이 켜진 빌드다: ${exe}`);
    // 이 DLL 은 Windows 에 들어 있지 않다 — 없는 PC 에서는 실행 파일이 뜨지 않는다.
    if (bytes.includes('VCRUNTIME140')) throw new Error(`Visual C++ 재배포 패키지가 있어야 도는 빌드다: ${exe}`);
    console.log(`통과: ${exe}`);
  }
}

function sums(dir) {
  const want = Object.values(files(workspaceVersion())).flat().map(([, name]) => name).sort();
  const got = fs.readdirSync(dir).sort();
  if (got.join('\n') !== want.join('\n')) throw new Error(`릴리스 파일이 다르다\n있어야 할 것: ${want.join(', ')}\n있는 것: ${got.join(', ')}`);
  for (const n of NOTICES) fs.copyFileSync(path.join(ROOT, n), path.join(dir, n));
  const lines = [...want, ...NOTICES].map((n) => `${sha256(path.join(dir, n))}  ${n}\n`).join('');
  fs.writeFileSync(path.join(dir, SUMS), lines);
  process.stdout.write(lines);
}

if (import.meta.main) {
  const [name, ...args] = process.argv.slice(2);
  const run = { version, collect, check, sums }[name];
  try {
    if (!run) throw new Error('쓰는 법: node tools/release.mjs version | collect <폴더> | check <실행 파일>… | sums <폴더>');
    run(...args);
  } catch (e) {
    console.error(process.env.GITHUB_ACTIONS ? `::error::${e.message.replaceAll('\n', '%0A')}` : e.message);
    process.exitCode = 1;
  }
}
