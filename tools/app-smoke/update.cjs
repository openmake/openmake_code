/**
 * 업데이트 연기 시험 — 깔린 옛 판이 서버의 새 판을 받아 스스로 바뀌고 다시 켜지는 데까지 진짜 설치 파일로 본다. Windows CI 가 돌린다.
 *
 *   node tools/app-smoke/update.cjs key <폴더>       임시 서명 키와 옛 판의 설정(old.json)을 만들고, 앱 소스의 공개 키를 그 키로 바꾼다.
 *                                                    소스를 고치므로 러너 밖에서는 끝에 --patch-source 를 붙여야 한다
 *   (옛 판을 묶는다 — tauri build --debug --features smoke --config <폴더>/old.json — 그리고 git checkout 으로 소스를 되돌린다)
 *   node tools/app-smoke/update.cjs run <옛 판> <새 판> <폴더> [--releases]
 *                                                    --releases 는 서버 없이 쓰는 앱이 (가짜) 공개 릴리스에서 받는 길을 본다
 *
 * 릴리스 키는 쓰지 않는다. 앱에는 키를 갈아 끼우는 길이 없다 — 그런 길은 배포본에서도 열린다. 그래서 소스의 한 줄을 바꿔 묶는다.
 * 새 판은 평소대로 묶은 것이라 연기 시험의 손이 없다. 다시 켜진 뒤에는 밖에서 본다(실행 파일의 판, 도는 프로세스, 서버가 받은 물음).
 *
 * Windows 는 옛 판을 정말로 깔고 이 계정의 설정에 쓴다 — 버리는 PC(GitHub 러너)에서만 돈다. 인자는 두 설치 파일(.exe)이다.
 * macOS 는 임시 폴더와 격리 홈에서 돈다(손 확인). 인자는 옛 앱(.app)과 새 dmg 다.
 */
'use strict';
const assert = require('node:assert/strict');
const { execFileSync } = require('node:child_process');
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { embeddedKeys, publicHex, updateMessage, workspaceVersion } = require('../release.mjs');

const SOURCE = 'crates/omk-app-core/src/identity.rs';
const IDENTITY = path.resolve(__dirname, '../..', SOURCE);
const RESTORE = `git checkout -- ${SOURCE}`;

function key(dir, agreed) {
  // 되돌리는 것을 잊으면 임시 키가 든 소스가 커밋될 수 있다 — 그 키로 묶은 앱은 진짜 업데이트를 받지 못한다.
  assert(agreed || process.env.GITHUB_ACTIONS === 'true', `이 작업 트리의 ${SOURCE} 를 고친다. 끝에 --patch-source 를 붙이고, 묶은 뒤 되돌린다: ${RESTORE}`);
  const { privateKey, publicKey } = crypto.generateKeyPairSync('ed25519');
  const [source, hex] = [fs.readFileSync(IDENTITY, 'utf8'), publicHex(publicKey)];
  const patched = embeddedKeys(source).reduce((s, k) => s.replace(`"${k}"`, `"${hex}"`), source);
  assert.deepEqual([...new Set(embeddedKeys(patched))], [hex]);
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, 'key.pem'), privateKey.export({ type: 'pkcs8', format: 'pem' }), { mode: 0o600 });
  fs.writeFileSync(path.join(dir, 'old.json'), JSON.stringify({ version: '0.0.1' }));
  fs.writeFileSync(IDENTITY, patched);
  console.log(`임시 공개 키 ${hex.slice(0, 16)}… 를 넣었다. 묶은 뒤 되돌린다: ${RESTORE}`);
}

const powershell = (script) => execFileSync('powershell', ['-NoProfile', '-Command', script], { encoding: 'utf8', timeout: 60000 }).trim();
const quote = (s) => `'${s.replaceAll("'", "''")}'`;
const ids = (text) => text.split(/\s+/).filter(Boolean).map(Number);

/** 두 OS 가 다른 것 — 옛 판을 까는 법, 깔린 앱의 판과 프로세스, 서버가 말하는 이름. */
const PLACES = {
  win32: () => {
    assert.equal(process.env.GITHUB_ACTIONS, 'true', '깔린 앱과 설정을 바꾼다 — 버리는 PC 에서만 돌린다');
    const exe = path.join(process.env.LOCALAPPDATA, 'OpenMake Code', 'OpenMake Code.exe');
    return {
      os: 'windows',
      file: (v) => `OpenMake-Companion-Setup-${v}.exe`,
      // 설치 프로그램이 다시 켠 앱은 환경 변수를 물려받지 못할 수 있다 — 격리 홈을 진짜 홈으로 두어 어느 쪽이든 같은 설정을 읽게 한다.
      home: os.homedir(),
      exe,
      install(setup) {
        // 관리자 계정의 설치 프로그램은 바탕 화면(explorer)의 권한으로 앱을 다시 켠다. 바탕 화면이 없으면 켜지 못한다.
        const desktops = Number(powershell('@(Get-Process explorer -ErrorAction SilentlyContinue).Count'));
        console.log(`explorer ${desktops}개${desktops ? '' : ' — 켠다'}`);
        if (!desktops) powershell('Start-Process explorer');
        execFileSync(setup, ['/S'], { timeout: 180000 });
      },
      version: () => powershell(`(Get-Item -LiteralPath ${quote(exe)}).VersionInfo.ProductVersion`),
      pids: () => ids(powershell(`Get-CimInstance Win32_Process | Where-Object ExecutablePath -eq ${quote(exe)} | ForEach-Object ProcessId`)),
      /** Windows 의 "설치된 앱" 에 적힌 판들 — 옛 것이 함께 남으면 둘이다. */
      listed: () => powershell("Get-ItemProperty 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*' | Where-Object DisplayName -eq 'OpenMake Code' | ForEach-Object DisplayVersion"),
    };
  },
  darwin: (root) => {
    const app = path.join(root, 'apps', 'OpenMake Code.app');
    const exe = path.join(app, 'Contents', 'MacOS', 'OpenMake Code');
    const home = path.join(root, 'home');
    fs.mkdirSync(home);
    return {
      os: 'macos',
      file: (v) => `OpenMake-Code-${v}-arm64.dmg`,
      home,
      exe,
      install: (old) => execFileSync('/usr/bin/ditto', [old, app]),
      version: () => execFileSync('/usr/bin/plutil', ['-extract', 'CFBundleShortVersionString', 'raw', path.join(app, 'Contents', 'Info.plist')], { encoding: 'utf8' }).trim(),
      pids: () => execFileSync('/bin/ps', ['-axo', 'pid=,comm='], { encoding: 'utf8' }).split('\n')
        .map((l) => /^\s*(\d+) (.*)$/.exec(l)).filter((m) => m?.[2] === exe).map((m) => Number(m[1])),
      listed: null,
    };
  },
};

async function run(old, next, dir, serverless) {
  const { FIRST_WINDOW_MS, KEY, fakeReleases, fakeServer, l10n, launch, seed, sleep, unseed, until } = require('./lib.cjs');
  const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'omk-app-update-')));
  const place = PLACES[process.platform](root);
  const version = workspaceVersion();
  const started = Date.now();
  const say = (t) => console.log(`+${((Date.now() - started) / 1000).toFixed(1)}s ${t}`);
  const folder = path.join(root, 'work');
  fs.mkdirSync(folder);

  place.install(path.resolve(old));
  const before = place.version();
  assert.notEqual(before, version, '옛 판과 새 판이 같다');
  say(`옛 판 ${before} 을 깔았다`);

  const server = await fakeServer();
  const releases = await fakeReleases();
  // Windows 는 앞의 시험과 설정을 함께 쓴다 — 거기 남은 서버 주소를 읽으면 공개 릴리스가 아니라 꺼진 서버에 묻는다.
  if (serverless) unseed(place.home);
  else seed(place.home, server.url, folder);
  const app = launch(place.exe, place.home, { OMK_SMOKE_RELEASES: releases.url, ...(serverless ? {} : { OMK_COMPANION_API_KEY: KEY }) });
  let ok = false;
  try {
    if (serverless) await until('메뉴', () => app.menu.includes('CheckUpdates'), FIRST_WINDOW_MS);
    else await until('옛 앱의 연결', () => server.hellos[0], FIRST_WINDOW_MS);
    const body = fs.readFileSync(next);
    const block = { version, file: place.file(version), sha256: crypto.createHash('sha256').update(body).digest('hex'), size: body.length };
    const message = Buffer.from(updateMessage({ ...block, os: place.os }));
    const signature = crypto.sign(null, message, fs.readFileSync(path.join(dir, 'key.pem'))).toString('hex');
    if (serverless) {
      const { file, ...entry } = { ...block, os: place.os, signatures: [signature] };
      releases.latest = version;
      releases.files[`v${version}/SIGNATURES.json`] = JSON.stringify({ [file]: entry, 'openmake-code-9.9.9-linux-x64': { ...entry, os: 'linux' } });
    } else server.latest = { [place.os]: { ...block, signatures: [signature] } };
    const serve = (bytes) => {
      if (serverless) releases.files[`v${version}/${block.file}`] = bytes;
      else server.download = { name: block.file, body: bytes };
    };
    const downloads = () => (serverless
      ? releases.asked.filter((p) => p === `/releases/download/v${version}/${block.file}`)
      : server.calls.filter((c) => c.path.startsWith('/api/desktop/download/'))).length;
    /** 메뉴로 묻고, 권하는 창에서 설치를 고른다. */
    const accept = async () => {
      const n = downloads();
      app.pick('CheckUpdates');
      const offer = await app.sees('dialog', `v${version}`, FIRST_WINDOW_MS);
      assert.ok(offer.includes(`v${before}`), offer);
      assert.equal(downloads(), n, '묻기 전에 받았다');
      // 보인 지 0.5초가 안 된 답은 버려진다 — 받으러 올 때까지 누른다.
      await until('받으러 옴', async () => {
        await app.eval('dialog', `[...document.querySelectorAll("button")].find((b) => !b.disabled && ${JSON.stringify(l10n('update.install'))}.includes(b.textContent))?.click()`);
        return downloads() > n;
      });
    };

    // 서명은 맞는데 파일이 다르다 — 설치 프로그램을 띄우지 않는다.
    const broken = Buffer.from(body);
    broken[broken.length >> 1] ^= 1;
    serve(broken);
    await accept();
    await app.sees('dialog', 'sha256', FIRST_WINDOW_MS);
    await app.esc();
    assert.deepEqual([app.code, place.version()], [undefined, before], '다른 파일로 바뀌었다');
    say('서명한 것과 다른 파일은 버리고 그대로 돈다');

    serve(body);
    await accept();
    assert.equal(await app.exited(120000), 0, '옛 앱이 스스로 끝나지 않았다');
    const n = server.calls.length;
    say('옛 앱이 새 판을 받고 스스로 끝났다');
    const [pid] = await until('새 앱이 켜짐', () => {
      const now = place.pids().filter((p) => p !== app.child.pid);
      return now.length > 0 && place.version() === version ? now : null;
    }, 180000);
    say(`그 자리의 앱이 ${version} 이고 다시 켜졌다(pid ${pid})`);
    if (serverless) {
      assert.deepEqual(server.calls, [], '서버를 쓰지 않는데 서버에 물었다');
    } else {
      await until('새 앱이 같은 서버에 물음', () => server.calls.slice(n).some((c) => c.path === '/api/desktop/latest'), 90000);
      say('새 앱이 저장된 서버 주소를 그대로 쓴다');
      assert.deepEqual(releases.asked, [], '서버를 쓰는데 공개 릴리스에 물었다');
    }
    await sleep(2000);
    assert.deepEqual(place.pids(), [pid], '새 앱이 계속 돌지 않거나 둘이다');
    if (place.listed) assert.equal(place.listed(), version, '설치된 앱 목록의 판이 다르다');
    ok = true;
    say('통과');
  } finally {
    if (!ok) {
      console.log(`--- 옛 앱 ${app.code === undefined ? '살아 있음' : `끝남(${app.code})`} · 읽지 못한 까닭 ${JSON.stringify(app.blind)}\n${app.log.slice(-25).join('\n')}`);
      try { console.log(`--- 물음 창: ${await app.eval('dialog', 'document.body ? document.body.innerText : ""', 1000)}`); } catch (e) { console.log(`--- 물음 창: ${e.message}`); }
      console.log(`--- 서버가 받은 물음: ${[...server.calls.map((c) => c.path), ...releases.asked].slice(-12).join(' | ')}`);
      for (const [what, f] of [['판', place.version], ['프로세스', place.pids], ['설치된 앱 목록', place.listed], ['폴더', () => fs.readdirSync(path.dirname(place.exe))]]) {
        try { console.log(`--- ${what}: ${f?.()}`); } catch (e) { console.log(`--- ${what}: ${e.message}`); }
      }
    }
    try { for (const p of place.pids()) process.kill(p, 'SIGKILL'); } catch (e) { console.log(`끝내지 못했다: ${e.message}`); }
    server.close();
    releases.close();
    try { fs.rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 500 }); } catch (e) { console.log(`치우지 못했다: ${e.message}`); }
  }
}

const [what, ...args] = process.argv.slice(2);
(async () => {
  if (what === 'key' && (args.length === 1 || (args.length === 2 && args[1] === '--patch-source'))) key(args[0], args.length === 2);
  else if (what === 'run' && (args.length === 3 || (args.length === 4 && args[3] === '--releases'))) await run(...args.slice(0, 3), args.length === 4);
  else throw new Error('key <폴더> [--patch-source] | run <옛 판> <새 판> <폴더> [--releases]');
})().catch((e) => { console.error(e.stack ?? e); process.exitCode = 1; });
