/**
 * 릴리스 파일 — .github/workflows/release.yml 과 손 확인이 함께 쓴다.
 *
 *   node tools/release.mjs version              워크스페이스 판을 찍는다. 태그에서 돌면(GITHUB_REF_*) 태그와 같은지 본다.
 *   node tools/release.mjs collect <폴더>       이 OS 에서 만든 묶음(Linux 는 없다)과 CLI, 라이선스 글(tools/licenses.mjs)을 릴리스 이름으로 모은다.
 *   node tools/release.mjs check <실행 파일>…   배포해도 되는 실행 파일인지 본다.
 *   node tools/release.mjs sums <폴더>          세 OS 의 파일이 다 있는지 보고 고지와 SHA256SUMS 를 더한다.
 *   node tools/release.mjs sign <폴더>          OMK_UPDATE_SIGNING_KEY 의 개인 키로 OS 별 파일에 서명해 SIGNATURES.json 을 더한다. 키가 없으면 건너뛰되, 앱에 공개 키가 있으면 멈춘다.
 *   node tools/release.mjs keygen <파일>        서명 키를 새로 만들어 개인 키를 파일에 쓰고 공개 키를 찍는다. 배포하는 사람이 제 PC 에서 돌린다.
 *
 * 앱 두 파일의 이름은 서버(openmake_llm `apps/api/src/config/desktop-update.ts`)와 옛 앱·새 앱의 업데이터가 받는 꼴이다. 바꾸지 않는다.
 */
import { createHash, createPrivateKey, createPublicKey, generateKeyPairSync, sign as signBytes } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..');
const NOTICES = ['LICENSE', 'NOTICE', 'THIRD_PARTY_NOTICES.md'];
const SUMS = 'SHA256SUMS';
const SIGNATURES = 'SIGNATURES.json';
/** 개인 키(PKCS#8 PEM)를 받는 환경 변수. 키를 바꾸는 동안에는 PEM 을 여러 개 잇는다 — 키마다 서명한다. */
const KEY_ENV = 'OMK_UPDATE_SIGNING_KEY';
/** 매니페스트·서명에 쓰는 OS 이름. */
const OS_NAMES = { darwin: 'macos', win32: 'windows', linux: 'linux' };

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
    // 앱은 없다. musl 에 정적으로 링크해 배포판과 glibc 의 판을 가리지 않는다.
    linux: [
      ['../x86_64-unknown-linux-musl/release/openmake-code', `openmake-code-${version}-linux-x64`],
      ['../licenses/THIRD_PARTY_LICENSES.txt', 'THIRD_PARTY_LICENSES-linux-x64.txt'],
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

/** ELF 가 동적 링커를 부르는가(`PT_INTERP`) — 그러면 그 배포판의 C 라이브러리가 있어야 돈다. */
function needsLoader(elf) {
  const [at, size, count] = [Number(elf.readBigUInt64LE(0x20)), elf.readUInt16LE(0x36), elf.readUInt16LE(0x38)];
  return Array.from({ length: count }, (_, i) => elf.readUInt32LE(at + i * size)).includes(3);
}

function check(...exes) {
  if (!exes.length) throw new Error('볼 실행 파일이 없다');
  for (const exe of exes) {
    const bytes = fs.readFileSync(exe);
    if (bytes.includes(SMOKE_MARK)) throw new Error(`연기 시험 기능이 켜진 빌드다: ${exe}`);
    // 이 DLL 은 Windows 에 들어 있지 않다 — 없는 PC 에서는 실행 파일이 뜨지 않는다.
    if (bytes.includes('VCRUNTIME140')) throw new Error(`Visual C++ 재배포 패키지가 있어야 도는 빌드다: ${exe}`);
    if (bytes.subarray(0, 4).equals(Buffer.from('\x7fELF', 'latin1')) && needsLoader(bytes)) throw new Error(`정적으로 링크하지 않은 빌드다: ${exe}`);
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

/** 서명하는 바이트 — crates/omk-app-core/src/signature.rs 의 규칙과 같다. */
export function updateMessage({ version: v, os, file, sha256: hash, size }) {
  return ['openmake-code-update-v1', v, os, file, hash, size].map((x) => `${x}\n`).join('');
}

/** 앱에 묻은 공개 키(crates/omk-app-core/src/identity.rs). */
export function embeddedKeys(source = read('crates/omk-app-core/src/identity.rs')) {
  const list = /^pub const UPDATE_PUBLIC_KEYS: &\[&str\] =\s+&\[([^\]]*)\];/m.exec(source)?.[1];
  if (list === undefined) throw new Error('identity.rs 에서 UPDATE_PUBLIC_KEYS 를 찾을 수 없다');
  return [...list.replace(/\/\/.*/g, '').matchAll(/"([^"]*)"/g)].map(([, k]) => k.toLowerCase());
}

/** 공개 키의 16진 — identity.rs 에 넣는 꼴. */
export const publicHex = (key) => Buffer.from((key.type === 'public' ? key : createPublicKey(key)).export({ format: 'jwk' }).x, 'base64url').toString('hex');

/** 오류에 받은 글을 싣지 않는다 — 개인 키다. */
function privateKeys(text) {
  const pem = /-----BEGIN PRIVATE KEY-----[A-Za-z0-9+/=\s]+-----END PRIVATE KEY-----/g;
  const bad = () => new Error(`${KEY_ENV} 는 Ed25519 개인 키(PKCS#8 PEM)여야 한다`);
  const found = text.match(pem);
  if (!found || text.replace(pem, '').trim()) throw bad();
  return found.map((p) => {
    let key;
    try {
      key = createPrivateKey(p);
    } catch {
      throw bad();
    }
    if (key.asymmetricKeyType !== 'ed25519') throw bad();
    return key;
  });
}

/** `embedded`(앱에 묻은 공개 키)가 있는데 그것으로 볼 서명을 만들 수 없으면 멈춘다 — 그대로 내보내면 그 앱들이 업데이트를 모두 거절한다. */
export function signFiles(dir, secret, embedded) {
  if (!secret?.trim()) {
    if (embedded.length) throw new Error(`앱에 공개 키가 있는데 ${KEY_ENV} 가 없다 — 서명 없는 업데이트는 앱이 거절한다`);
    return null;
  }
  const keys = privateKeys(secret);
  const publicKeys = keys.map(publicHex);
  if (embedded.length && !publicKeys.some((k) => embedded.includes(k))) {
    throw new Error(`${KEY_ENV} 의 공개 키(${publicKeys.join(', ')})가 앱에 묻은 공개 키에 없다`);
  }
  const v = workspaceVersion();
  const signed = {};
  for (const [platform, made] of Object.entries(files(v))) {
    for (const [, file] of made) {
      const at = path.join(dir, file);
      const entry = { version: v, os: OS_NAMES[platform], sha256: sha256(at), size: fs.statSync(at).size };
      const message = Buffer.from(updateMessage({ ...entry, file }));
      signed[file] = { ...entry, signatures: keys.map((k) => signBytes(null, message, k).toString('hex')) };
    }
  }
  fs.writeFileSync(path.join(dir, SIGNATURES), `${JSON.stringify(signed, null, 2)}\n`);
  return publicKeys;
}

function sign(dir) {
  const publicKeys = signFiles(dir, process.env[KEY_ENV], embeddedKeys());
  if (publicKeys) console.log(`${SIGNATURES} — 공개 키 ${publicKeys.join(', ')}`);
  else console.log(`${process.env.GITHUB_ACTIONS ? '::notice::' : ''}${KEY_ENV} 가 없어 서명하지 않는다(${SIGNATURES} 없음)`);
}

function keygen(file) {
  if (!file) throw new Error('개인 키를 쓸 파일을 준다');
  const { privateKey, publicKey } = generateKeyPairSync('ed25519');
  // 이미 있는 파일은 덮지 않는다 — 잃어버린 키는 되살릴 수 없다.
  fs.writeFileSync(file, privateKey.export({ type: 'pkcs8', format: 'pem' }), { mode: 0o600, flag: 'wx' });
  console.log(publicHex(publicKey));
}

if (import.meta.main) {
  const [name, ...args] = process.argv.slice(2);
  const run = { version, collect, check, sums, sign, keygen }[name];
  try {
    if (!run) throw new Error('쓰는 법: node tools/release.mjs version | collect <폴더> | check <실행 파일>… | sums <폴더> | sign <폴더> | keygen <파일>');
    run(...args);
  } catch (e) {
    console.error(process.env.GITHUB_ACTIONS ? `::error::${e.message.replaceAll('\n', '%0A')}` : e.message);
    process.exitCode = 1;
  }
}
