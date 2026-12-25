/**
 * 상주 앱 연기 시험 — 가짜 서버에 진짜 앱(트레이·웹뷰·호스트)을 붙여 한 바퀴 돈다. macOS·Windows CI 와 손 확인이 함께 쓴다.
 *
 *   cargo build -p omk-app --features smoke
 *   node tools/app-smoke/smoke.cjs <omk-app 실행 파일> [--shots <폴더>]
 *
 * 임시 홈(OMK_COMPANION_ISOLATED_HOME)으로 격리한다 — 깔려 있는 앱의 지원 폴더·설정·보관함을 읽지도 쓰지도 않는다. 설정과 키는 앱이 임시 홈
 * 안의 파일에 둔다. 앱은 XDG_*·TMPDIR 을 읽지 않아 옮길 것이 없다.
 * macOS 에서는 HOME 도 옮긴다 — 앱의 격리가 깨져도 로그인 키체인이 보이지 않게 하는 덧문이다. 그래서 이 시험은 그 격리가 깨진 것을
 * 알아채지 못한다(omk-app-core 의 login_keychain_tests 가 본다).
 * ws 는 helper-harness 의 것을 쓴다(npm ci 는 거기서 한 번).
 */
'use strict';
const assert = require('node:assert/strict');
const { spawn, execFileSync } = require('node:child_process');
const crypto = require('node:crypto');
const fs = require('node:fs');
const http = require('node:http');
const os = require('node:os');
const path = require('node:path');
const readline = require('node:readline');
const { WebSocketServer } = require('../helper-harness/node_modules/ws');
const { SMOKE_MARK, updateMessage, workspaceVersion } = require('../release.mjs');

const WIN = process.platform === 'win32';
const EXE = process.argv[2];
const shotsAt = process.argv.indexOf('--shots');
const SHOTS = shotsAt > 0 ? process.argv[shotsAt + 1] : null;
const KEY = 'omk_live_smoke_key';
const RLO = String.fromCodePoint(0x202e);
const LIMIT_MS = 20000;
/** 웹뷰의 첫 기동. 새 Windows 러너에서는 보통 6~12초지만 열에 하나쯤 18~34초가 걸렸다 — 창은 늦게라도 뜨고 물음은 그대로다. */
const FIRST_WINDOW_MS = 60000;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
// 릴리스 검사가 이 글로 연기 시험 빌드를 가려낸다 — 켠 빌드에 없으면 그 검사가 헛것이다.
assert.ok(fs.readFileSync(EXE).includes(SMOKE_MARK), 'smoke 기능을 켜고 빌드한다');

const TASKS = [
  { id: 'smoke-task-1', status: 'running', goal: '<img src=x onerror=alert(1)> 목표', folder_rel: 'web', created_at: '2026-12-22T01:00:00.000Z', updated_at: '2026-12-22T01:02:03.000Z',
    isolation: { state: 'worktree', branch: 'omk/x' } },
  { id: 'smoke-task-2', status: 'completed', goal: '둘째', created_at: '2026-12-21T01:00:00.000Z', updated_at: '2026-12-21T01:02:03.000Z' },
];
/** 서명이 없거나 틀리다는 안내 — 앱은 이 PC 의 언어로 말한다. */
const L10N = path.resolve(__dirname, '../../crates/omk-app-core/l10n');
const UNSIGNED = fs.readdirSync(L10N).map((l) => /^"update\.signature" = "(.+)";$/m.exec(fs.readFileSync(path.join(L10N, l, 'Extra.strings'), 'utf8'))[1]);
const STEPS = [{ step_number: 1, step_type: 'tool_result', tool_name: 'exec', content: '<b>출력</b>', created_at: '2026-12-22T01:01:00.000Z' }];

/** 가짜 서버 — 주소 안내·작업 목록·상세·업데이트 안내와 브리지 소켓. */
async function fakeServer() {
  const s = { hellos: [], frames: [], calls: [], sockets: new Map(), latest: null, download: null };
  const app = http.createServer((req, res) => {
    const url = new URL(req.url, 'http://x');
    s.calls.push({ path: url.pathname, auth: req.headers.authorization ?? req.headers['x-api-key'] ?? null });
    const json = (status, body) => {
      res.writeHead(status, { 'content-type': 'application/json' });
      res.end(JSON.stringify(body));
    };
    const ok = (data) => json(200, { success: true, data });
    const task = TASKS.find((t) => url.pathname === `/api/agent-tasks/${t.id}`);
    if (url.pathname === '/api/desktop/config') ok({});
    else if (url.pathname === '/api/agent-tasks') ok({ tasks: TASKS, total: TASKS.length });
    else if (task) ok({ task, steps: STEPS });
    else if (url.pathname === '/api/desktop/latest' && s.latest) ok(s.latest);
    else if (s.download && url.pathname === `/api/desktop/download/${s.download.name}`) res.end(s.download.body);
    else json(404, { success: false, error: { code: 'NOT_FOUND', message: 'x' } });
  });
  const wss = new WebSocketServer({ server: app });
  wss.on('connection', (ws, req) => {
    ws.on('message', (d) => {
      const f = JSON.parse(d.toString());
      if (f.type === 'bridge_hello') {
        s.hellos.push({ ...f, auth: req.headers.authorization, origin: req.headers.origin });
        s.sockets.set(f.folderName, ws);
        ws.on('close', () => { if (s.sockets.get(f.folderName) === ws) s.sockets.delete(f.folderName); });
        ws.send(JSON.stringify({ type: 'bridge_ready', deviceId: f.deviceId }));
      }
      s.frames.push(f);
      if (f.type === 'bridge_result') s.onResult?.();
    });
  });
  await new Promise((r) => app.listen(0, '127.0.0.1', r));
  s.url = `http://127.0.0.1:${app.address().port}`;
  let seq = 0;
  /** 서버가 기기에 시키는 일 하나 — 결과를 기다린다. */
  s.exec = (folder, m) => {
    const reqId = `s-${++seq}`;
    s.sockets.get(folder).send(JSON.stringify({ type: 'bridge_exec', reqId, ...m }));
    // 화면을 기다리는 쪽이 먼저 실패하게 더 길게 기다린다.
    const done = until(`결과 ${reqId}`, () => s.frames.find((f) => f.type === 'bridge_result' && f.reqId === reqId), FIRST_WINDOW_MS + 2 * LIMIT_MS).then((f) => f.result);
    // 앞 단계가 먼저 실패하면 아무도 기다리지 않는다 — 돌려주는 바로 그 약속에 달아야 시험이 여기서 죽지 않고 앱 출력을 찍는다.
    done.catch(() => {});
    return done;
  };
  s.notice = (folder, m) => s.sockets.get(folder).send(JSON.stringify({ type: 'bridge_notice', ...m }));
  s.close = () => { for (const ws of wss.clients) ws.terminate(); app.close(); };
  return s;
}

async function until(what, f, ms = LIMIT_MS) {
  const end = Date.now() + ms;
  for (;;) {
    const v = await f();
    if (v) return v;
    if (Date.now() > end) throw new Error(`기다리다 끝남: ${what}`);
    await sleep(50);
  }
}

/** 로그인 키체인이 보이지 않게 하는 환경(macOS). */
const ownHome = (home) => (WIN ? {} : { HOME: home, CFFIXED_USER_HOME: home });

/** 앱 하나 — 표준 입력으로 메뉴를 고르고 화면을 읽는다. */
function launch(home, env) {
  const child = spawn(EXE, [], {
    env: { ...process.env, ...ownHome(home), OMK_COMPANION_ISOLATED_HOME: home, ...env },
    stdio: ['pipe', 'pipe', 'pipe'],
  });
  // blind: 창을 읽지 못한 까닭별 횟수 — none 창 없음, failed 물음을 못 보냄, silent 창은 있는데 제때 답이 없음.
  const a = { child, menu: '', out: '', log: [], blind: {}, code: undefined };
  const waiting = new Map();
  let seq = 0;
  const born = Date.now();
  const note = (l) => { a.out += `${l}\n`; if (!l.startsWith('eval ')) a.log.push(`+${((Date.now() - born) / 1000).toFixed(1)}s ${l.slice(0, 400)}`); };
  child.on('exit', (code, signal) => { a.code = code ?? signal; });
  readline.createInterface({ input: child.stderr }).on('line', (l) => note(`[stderr] ${l}`));
  readline.createInterface({ input: child.stdout }).on('line', (l) => {
    note(l);
    if (l.startsWith('menu ')) a.menu = l;
    const m = /^eval (\d+) (.*)$/.exec(l);
    if (m) { waiting.get(Number(m[1]))?.(m[2]); waiting.delete(Number(m[1])); }
  });
  const say = (l) => child.stdin.write(`${l}\n`);
  a.pick = (p) => say(`pick ${JSON.stringify(p)}`);
  a.close = (label) => say(`close ${label}`);
  a.state = () => say('state');
  /** 창에서 식을 하나 돌린다. 창이 없으면 null. 페이지가 바뀌는 순간의 물음은 답이 사라지므로 되풀이해 묻는 쪽은 짧게 기다린다. */
  a.eval = async (label, js, ms = 5000) => {
    const id = ++seq;
    const got = new Promise((resolve) => { waiting.set(id, resolve); });
    say(`eval ${id} ${label} ${js}`);
    const r = await Promise.race([got, sleep(ms).then(() => 'silent')]);
    if (['none', 'failed', 'silent'].includes(r)) {
      a.blind[r] = (a.blind[r] ?? 0) + 1;
      return null;
    }
    const v = r === '' ? null : JSON.parse(r);
    return typeof v === 'string' && /^[[{"]/.test(v) ? JSON.parse(v) : v;
  };
  /** 창이 그 글을 보일 때까지. */
  a.sees = (label, text, ms) => until(`${label} 창의 "${text}"`, async () => {
    const t = await a.eval(label, 'document.body ? document.body.innerText : ""', 1000);
    return typeof t === 'string' && t.includes(text) ? t : null;
  }, ms);
  /** Esc 로 그 물음을 닫는다. 보인 지 0.5초가 안 된 답은 버려지므로 그 글이 사라질 때까지 누른다('' 이면 창이 없어질 때까지). */
  a.esc = (text = '') => until(`"${text}" 닫힘`, async () => {
    await a.eval('dialog', 'document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }))', 1000);
    const t = await a.eval('dialog', 'document.body ? document.body.innerText : ""', 1000);
    return typeof t !== 'string' || !t.includes(text);
  });
  a.click = (label, text) => a.eval(label, `(() => { const b = [...document.querySelectorAll("button")].find((b) => b.textContent === ${JSON.stringify(text)}); if (!b || b.disabled) return false; b.click(); return true; })()`);
  /** 그 창에서 명령을 직접 부른다 — 화면을 거치지 않은 부름. */
  a.invoke = async (label, command, args = {}) => {
    const slot = `__r${Math.random().toString(36).slice(2)}`;
    await a.eval(label, `(window.${slot} = null, window.__TAURI__.core.invoke(${JSON.stringify(command)}, ${JSON.stringify(args)}).then((v) => { window.${slot} = { ok: v ?? null }; }, (e) => { window.${slot} = { err: String(e) }; }), 1)`);
    return until(`${command} 의 답`, () => a.eval(label, `JSON.stringify(window.${slot})`).then((v) => (v === 'null' ? null : v)));
  };
  a.exited = (ms) => until('앱 종료', () => a.code !== undefined, ms).then(() => a.code);
  return a;
}

/** 손 확인용 — 이 앱의 창만 찍는다(macOS). */
async function shot(app, name) {
  if (!SHOTS) return;
  await sleep(500);
  const swift = `import CoreGraphics
for w in CGWindowListCopyWindowInfo([.optionOnScreenOnly], 0) as! [[String: Any]] where w["kCGWindowOwnerPID"] as! Int == ${app.child.pid} && (w["kCGWindowLayer"] as! Int) < 20 { print(w["kCGWindowNumber"]!) }`;
  const src = path.join(SHOTS, 'win.swift');
  fs.writeFileSync(src, swift);
  const ids = execFileSync('swift', [src], { encoding: 'utf8' }).trim().split('\n').filter(Boolean);
  ids.forEach((id, i) => execFileSync('screencapture', ['-x', '-o', '-l', id, path.join(SHOTS, `${name}${i || ''}.png`)]));
}

const passed = [];
let onFirstFail = null;
const failed = [];
/** 실패해도 다음 단계로 간다 — 한 번 돌려 다 본다(뒤 단계는 앞의 실패에 딸려 실패할 수 있다). */
async function step(name, f) {
  const t = Date.now();
  try {
    await f();
    passed.push(name);
    console.log(`ok ${name} (${Date.now() - t}ms)`);
  } catch (e) {
    failed.push(name);
    console.log(`실패 ${name} (${Date.now() - t}ms)\n${e.stack ?? e}`);
    if (failed.length === 1) await onFirstFail?.();
  }
}

/** 실패한 자리의 모습 — 요청이 앱에 갔는지, 창이 떴는지, 떴는데 못 읽는지, 주 스레드가 도는지. */
async function diagnose(app, server) {
  app.state();
  await sleep(1500);
  console.log(`--- 진단: 앱 ${app.code === undefined ? '살아 있음' : `끝남(${app.code})`} · 읽지 못한 까닭 ${JSON.stringify(app.blind)}`);
  console.log(`서버가 받은 것: ${server.frames.slice(-8).map((f) => [f.type, f.reqId, f.kind].filter(Boolean).join(' ')).join(' | ')}`);
  console.log(app.log.slice(-25).join('\n'));
  if (!WIN) return;
  const list = 'Get-CimInstance Win32_Process -Filter "Name=\'omk-app.exe\' or Name=\'msedgewebview2.exe\'" | ForEach-Object { "$($_.ProcessId) <- $($_.ParentProcessId) $($_.Name) $(if ($_.CommandLine -match \'--type=(\\S+)\') { $Matches[1] })" }';
  try { console.log(execFileSync('powershell', ['-NoProfile', '-Command', list], { encoding: 'utf8', timeout: 20000 })); } catch (e) { console.log(`프로세스 목록 실패: ${e.message}`); }
}

const alive = (pid) => { try { process.kill(pid, 0); return true; } catch { return false; } };

(async () => {
  assert.ok(EXE && fs.existsSync(EXE), '앱 실행 파일을 첫 인자로 준다');
  const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'omk-app-smoke-')));
  const home = path.join(root, 'home');
  const work = path.join(root, 'work & <b>');
  fs.mkdirSync(home);
  fs.mkdirSync(WIN ? path.join(root, 'work & b') : work);
  const folder = WIN ? path.join(root, 'work & b') : work;
  const name = path.basename(folder);
  const server = await fakeServer();
  // 저장된 설정 대신 가짜 서버 주소를 넣는다 — 앱이 읽는 자리에 미리 쓴다.
  if (WIN) {
    const dir = path.join(home, 'AppData', 'Roaming', 'openmake-companion-desktop');
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(dir, 'settings.json'), JSON.stringify({ server: server.url, folders: [folder], keep: 1 }));
  } else {
    const domain = path.join(home, 'Library', 'Preferences', 'cc.openmake.code.isolated');
    execFileSync('/usr/bin/defaults', ['write', domain, 'server', '-string', server.url]);
    execFileSync('/usr/bin/defaults', ['write', domain, 'lastFolders', '-array', '-string', folder]);
  }
  const app = launch(home, { OMK_COMPANION_API_KEY: KEY });
  onFirstFail = () => diagnose(app, server);
  let ok = false;
  try {
    await step('저장된 주소·폴더로 연결하고 메뉴에 보인다', async () => {
      const hello = await until('hello', () => server.hellos[0]);
      assert.equal(hello.auth, `Bearer ${KEY}`);
      assert.equal(hello.folderName, name);
      await until('메뉴의 폴더', () => app.menu.includes('Disconnect(') && app.menu.includes('connected: true'));
      assert.ok(!app.menu.includes('BrowserStop') && !app.menu.includes('ClearAutoApprove'), app.menu);
    });

    const hidden = `echo ${RLO}smoke-out`;
    let run;
    await step('명령 확인 창 — 숨은 글자를 보이고, 너무 이른 허용과 남의 번호를 받지 않는다', async () => {
      run = server.exec(name, { kind: 'exec', command: hidden, taskId: 'smoke-task-000001' });
      const text = await app.sees('dialog', 'smoke-out', FIRST_WINDOW_MS);
      assert.ok(!text.includes(RLO), '방향 바꿈 문자가 그대로 보인다');
      assert.equal(await app.eval('dialog', 'document.querySelectorAll("b, img").length'), 0, 'HTML 로 해석됐다');
      assert.equal(await app.eval('dialog', 'document.activeElement.tagName'), 'BODY', '초점이 단추에 있다');
      await shot(app, 'confirm');
      assert.deepEqual(await app.invoke('dialog', 'dialog_answer', { id: 999, button: 'run' }), { ok: false });
      assert.deepEqual(await app.invoke('dialog', 'dialog_answer', { id: 1, button: 'constructor' }), { ok: false });
    });
    await step('허용하면 실행되고 창이 닫힌다', async () => {
      // 창이 아직 없으면 null 이다 — 그 글로 단추를 찾으면 창이 떠도 끝까지 못 찾는다.
      const label = await until('단추의 글', () => app.eval('dialog', 'document.querySelector("footer button")?.textContent', 1000));
      await until('허용 단추', () => app.click('dialog', label));
      const r = await run;
      assert.equal(r.exitCode, 0);
      assert.ok(r.stdout.includes('smoke-out'), r.stdout);
      await until('창 닫힘', async () => (await app.eval('dialog', '1', 1000)) === null);
    });
    await step('Esc 는 거부다', async () => {
      const denied = server.exec(name, { kind: 'exec', command: 'echo no' });
      await app.sees('dialog', 'echo no');
      await app.esc('echo no');
      assert.notEqual((await denied).exitCode, 0);
      await until('창 닫힘', async () => (await app.eval('dialog', '1', 1000)) === null);
    });

    await step('작업이 끝나면 그 작업의 확인만 스스로 닫히고, 서버는 답을 바로 받는다', async () => {
      const gone = server.exec(name, { kind: 'exec', command: 'echo gone', taskId: 'smoke-task-gone' });
      await app.sees('dialog', 'echo gone');
      const stays = server.exec(name, { kind: 'exec', command: 'echo stays', taskId: 'smoke-task-stays' });
      await server.exec(name, { kind: 'task_end', taskId: 'smoke-task-gone' });
      const text = await app.sees('dialog', 'echo stays');
      assert.ok(!text.includes('echo gone'), text);
      assert.equal((await gone).rejected, 'expired');
      await app.esc('echo stays');
      assert.notEqual((await stays).exitCode, 0);
      await until('창 닫힘', async () => (await app.eval('dialog', '1', 1000)) === null);
    });

    await step('새로 뜬 확인은 다른 데 치던 손이 거부하지 않는다', async () => {
      // 그려진 그 순간에 Esc 와 거부 단추를 누른다. 러너가 멈칫해 0.5초를 넘겨 봤으면('late') 새 확인으로 다시 한다.
      const press = [
        '(() => { const b = [...document.querySelectorAll("footer button")].at(-1);',
        'if (!b || !document.body.innerText.includes("echo fresh")) return false;',
        'if (!b.disabled) return "late";',
        'document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); b.click(); return "early"; })()',
      ].join(' ');
      let when;
      for (let i = 0; i < 5 && when !== 'early'; i++) {
        let answered = false;
        const asked = server.exec(name, { kind: 'exec', command: `echo fresh-${i}` }).then((r) => { answered = true; return r; });
        // 화면이 읽히는 중의 물음은 답이 사라진다 — 짧게 기다려 그 순간을 놓치지 않는다.
        when = await until('확인이 그려짐', () => app.eval('dialog', press, 100));
        await sleep(1000);
        assert.equal(answered, false, '사람의 답 없이 끝났다');
        assert.equal(await app.eval('dialog', 'document.activeElement.tagName'), 'BODY', '초점이 단추에 있다');
        const deny = await app.eval('dialog', '[...document.querySelectorAll("footer button")].at(-1).textContent');
        assert.equal(await app.click('dialog', deny), true);
        assert.notEqual((await asked).exitCode, 0);
        await until('창 닫힘', async () => (await app.eval('dialog', '1', 1000)) === null);
      }
      assert.equal(when, 'early', '거부가 처음부터 열려 있다');
    });

    await step('앞 확인에 답한 손이 줄에 선 다음 확인까지 거부하지 않는다', async () => {
      const esc = (repeat) => `document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", repeat: ${repeat} }))`;
      const again = {
        // 다음 물음이 그려지자마자 한 번 더 — 느린 러너에서도 0.5초 안에 들도록 화면 안에서 누른다.
        'Esc 두 번': (next) => app.eval('dialog', `(() => { ${esc(false)}; const t = setInterval(() => { if (document.body.innerText.includes("${next}")) { clearInterval(t); ${esc(false)}; } }, 2); })()`),
        '닫기 두 번': () => { app.close('dialog'); app.close('dialog'); },
        '누른 채 있는 Esc': () => app.eval('dialog', `(() => { ${esc(false)}; const t = setInterval(() => ${esc(true)}, 40); setTimeout(() => clearInterval(t), 1000); })()`),
      };
      for (const [i, [how, press]] of Object.entries(again).entries()) {
        const first = server.exec(name, { kind: 'exec', command: `echo front-${i}` });
        await app.sees('dialog', `front-${i}`);
        let answered = false;
        const second = server.exec(name, { kind: 'exec', command: `echo queued-${i}` }).then((r) => { answered = true; return r; });
        await sleep(700); // 첫째가 답을 받고 둘째가 줄에 설 때까지
        await press(`queued-${i}`);
        assert.notEqual((await first).exitCode, 0, how);
        await app.sees('dialog', `queued-${i}`);
        await sleep(1200);
        assert.equal(answered, false, `${how}: 둘째가 사람의 답 없이 끝났다`);
        const label = await app.eval('dialog', 'document.querySelector("footer button").textContent');
        await until('허용 단추', () => app.click('dialog', label));
        assert.equal((await second).exitCode, 0, how);
        await until('창 닫힘', async () => (await app.eval('dialog', '1', 1000)) === null);
      }
    });

    await step('창이 닫히는 순간에 온 다음 물음도 보인다', async () => {
      for (let i = 0; i < 3; i++) {
        // 거부의 답을 받는 그 자리에서 다음 일을 보낸다 — 앞 창은 아직 없어지는 중이다.
        const next = new Promise((resolve) => {
          server.onResult = () => { server.onResult = null; resolve(server.exec(name, { kind: 'exec', command: `echo next-${i}` })); };
        });
        server.exec(name, { kind: 'exec', command: `echo first-${i}` });
        await app.sees('dialog', `first-${i}`);
        await app.esc(`first-${i}`);
        await app.sees('dialog', `next-${i}`);
        await app.esc(`next-${i}`);
        assert.notEqual((await next).exitCode, 0);
        await until('창 닫힘', async () => (await app.eval('dialog', '1', 1000)) === null);
      }
    });

    if (!WIN) {
      await step('일괄 승인 — 다시 묻지 않고, 메뉴에서 끈다', async () => {
        const task = 'smoke-task-000002';
        const first = server.exec(name, { kind: 'exec', command: 'echo a1', taskId: task });
        await app.sees('dialog', 'echo a1');
        const labels = await app.eval('dialog', 'JSON.stringify([...document.querySelectorAll("footer button")].map((b) => b.textContent))');
        assert.equal(labels.length, 3, labels);
        await until('모두 허용', () => app.click('dialog', labels[1]));
        await first;
        assert.equal((await server.exec(name, { kind: 'exec', command: 'echo a2', taskId: task })).exitCode, 0);
        await until('메뉴 항목', () => app.menu.includes('ClearAutoApprove'));
        app.pick('ClearAutoApprove');
        await until('메뉴 항목이 사라짐', () => !app.menu.includes('ClearAutoApprove'));
        const again = server.exec(name, { kind: 'exec', command: 'echo a3', taskId: task });
        await app.sees('dialog', 'echo a3');
        await app.esc('echo a3');
        await again;
      });
    } else {
      await step('Windows 는 일괄 승인을 내놓지 않는다', async () => {
        const p = server.exec(name, { kind: 'exec', command: 'echo a1', taskId: 'smoke-task-000002' });
        await app.sees('dialog', 'echo a1');
        assert.equal(await app.eval('dialog', 'document.querySelectorAll("footer button").length'), 2);
        await app.esc('echo a1');
        await p;
      });
    }

    await step('작업 창 — 목록과 상세를 글자로만 그린다', async () => {
      app.pick('Tasks');
      await app.sees('tasks', '<img src=x onerror=alert(1)> 목표');
      await app.eval('tasks', 'document.querySelector(".task").click()');
      await app.sees('tasks', '<b>출력</b>');
      assert.equal(await app.eval('tasks', 'document.querySelectorAll("img, b").length'), 0);
      assert.ok(server.calls.filter((c) => c.path.startsWith('/api/agent-tasks')).every((c) => c.auth?.endsWith(KEY)));
      await shot(app, 'tasks');
      const before = server.calls.filter((c) => c.path === '/api/agent-tasks').length;
      server.notice(name, { notice: 'approval_pending', taskId: 'smoke-task-000009', toolName: 'ask_human', question: 'ask', questionExcerpt: '배포할까요?' });
      await until('알림 뒤 다시 읽기', () => server.calls.filter((c) => c.path === '/api/agent-tasks').length > before);
    });

    await step('설정 창 — 키는 오지 않고, 창마다 제 명령만 부른다', async () => {
      app.pick('Settings');
      await until('설정 값', () => app.eval('settings', `document.querySelector("#server")?.value === ${JSON.stringify(server.url)}`, 1000));
      const got = await app.invoke('settings', 'settings_get');
      assert.deepEqual(got.ok, { server: server.url, browserEnabled: false, hasKey: true, insecureAllowed: false });
      assert.ok(!(await app.eval('settings', 'document.documentElement.outerHTML')).includes(KEY));
      await shot(app, 'settings');
      for (const [label, command, args] of [
        ['settings', 'dialog_answer', { id: 1, button: 'run' }],
        ['settings', 'tasks_view', {}],
        ['tasks', 'settings_get', {}],
        ['tasks', 'plugin:event|emit', { event: 'dialog' }],
        ['settings', 'plugin:webview|create_webview_window', { options: { label: 'x', url: 'https://example.com' } }],
      ]) {
        assert.ok((await app.invoke(label, command, args)).err, `${label} 창이 ${command} 를 불렀다`);
      }
    });
    await step('설정 창 — 암호화 없는 원격 주소는 그 주소에만 허용한다', async () => {
      const type = (v) => app.eval('settings', `((e) => { e.value = ${JSON.stringify(v)}; e.dispatchEvent(new Event('input')); return 1; })(document.querySelector("#server"))`);
      const row = () => app.eval('settings', '[document.querySelector("#insecure-row").hidden, document.querySelector("#insecure").checked].join()');
      assert.equal(await row(), 'true,false');
      await type('http://omk.example:3010');
      await until('허용 칸', async () => (await row()) === 'false,false');
      const refused = await app.eval('settings', 'document.querySelector("#server-state").textContent');
      await app.eval('settings', '(document.querySelector("#insecure").click(), 1)');
      assert.equal(await row(), 'false,true');
      assert.notEqual(await app.eval('settings', 'document.querySelector("#server-state").textContent'), refused);
      await shot(app, 'settings-insecure');
      await type('http://omk.example:3011');
      await until('주소를 바꾸면 풀린다', async () => (await row()) === 'false,false');
      await type(server.url);
      await until('이 PC 는 묻지 않는다', async () => (await row()) === 'true,false');
    });
    await step('화면은 밖으로 나가지 못한다', async () => {
      for (const js of ['fetch("URL/smoke-fetch").catch(() => 0)', 'window.open("URL/smoke-open")', 'location.href = "URL/smoke-nav"']) {
        await app.eval('settings', `(${js.replace('URL', server.url)}, 1)`);
        await sleep(400);
      }
      assert.ok(await app.eval('settings', 'document.querySelector("#server") !== null'), '설정 화면이 바뀌었다');
      assert.deepEqual(server.calls.map((c) => c.path).filter((p) => p.startsWith('/smoke-')), [], '화면이 서버에 직접 붙었다');
    });
    await step('브라우저를 켜면 다시 붙고, 제어권 항목이 생긴다', async () => {
      const n = server.hellos.length;
      await app.eval('settings', '(document.querySelector("#browser").click(), document.querySelector("form").requestSubmit(), 1)');
      await until('다시 붙음', () => server.hellos.length > n);
      await until('메뉴의 제어권', () => app.menu.includes('BrowserControl(true)') && app.menu.includes('BrowserStop'));
      app.pick({ BrowserControl: true });
      await until('넘겨받음', () => server.frames.some((f) => f.type === 'bridge_event' && f.kind === 'browser_control' && f.user === true));
      await until('메뉴가 바뀜', () => app.menu.includes('BrowserControl(false)'));
      app.pick({ BrowserControl: false });
      await until('돌려줌', () => server.frames.some((f) => f.type === 'bridge_event' && f.kind === 'browser_control' && f.user === false));
    });
    await step('자식은 앱의 것을 물려받지 않는다', async () => {
      const command = WIN ? 'set' : 'ls /dev/fd; env';
      const p = server.exec(name, { kind: 'exec', command });
      await app.sees('dialog', WIN ? 'set' : '/dev/fd');
      const label = await app.eval('dialog', 'document.querySelector("footer button").textContent');
      await until('허용 단추', () => app.click('dialog', label));
      const r = await p;
      assert.ok(!r.stdout.includes(KEY), '자식 환경에 키가 있다');
      if (!WIN) {
        const fds = (out) => out.split('\n').filter((l) => /^\d+$/.test(l)).join(' ');
        // 앱 밖에서 같은 명령이 보는 것(표준 셋과 ls 가 연 폴더)과 같아야 한다.
        const plain = execFileSync('/bin/sh', ['-c', command], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'], env: {} });
        console.log(`   자식의 fd: ${fds(r.stdout)}`);
        assert.equal(fds(r.stdout), fds(plain));
      }
    });
    await step('업데이트 — 서명이 없거나 다른 키로 서명한 새 판은 권하지도 받지도 않는다', async () => {
      app.pick('CheckUpdates');
      // 앱이 말하는 판은 워크스페이스 판이다.
      await app.sees('dialog', `v${workspaceVersion()}`);
      await app.esc();
      const body = Buffer.from('not an installer');
      const file = WIN ? 'OpenMake-Companion-Setup-9.0.0.exe' : 'OpenMake-Code-9.0.0-arm64.dmg';
      server.download = { name: file, body };
      const osName = WIN ? 'windows' : 'macos';
      const block = { version: '9.0.0', file, sha256: crypto.createHash('sha256').update(body).digest('hex'), size: body.length };
      const { privateKey } = crypto.generateKeyPairSync('ed25519');
      const signatures = [crypto.sign(null, Buffer.from(updateMessage({ ...block, os: osName })), privateKey).toString('hex')];
      for (const b of [block, { ...block, signatures }]) {
        server.latest = { [osName]: b };
        await until('창 닫힘', async () => (await app.eval('dialog', '1', 1000)) === null);
        app.pick('CheckUpdates');
        await until('서명 안내', async () => {
          const t = await app.eval('dialog', 'document.body ? document.body.innerText : ""', 1000);
          return typeof t === 'string' && UNSIGNED.some((u) => t.includes(u));
        });
        assert.equal(await app.eval('dialog', 'document.querySelectorAll("footer button").length'), 1);
        await app.esc();
      }
      assert.ok(!server.calls.some((c) => c.path.startsWith('/api/desktop/download/')), '서명을 보기 전에 받았다');
      assert.equal(app.code, undefined);
    });
    await step('폴더를 끊으면 연결이 끝나고 목록에서 빠진다', async () => {
      const path1 = /Disconnect\("((?:[^"\\]|\\.)*)"\)/.exec(app.menu)[1];
      app.pick({ Disconnect: JSON.parse(`"${path1}"`) });
      await until('연결 끊김', () => !server.sockets.has(name));
      await until('메뉴', () => app.menu.includes('connected: false'));
      if (WIN) {
        const saved = JSON.parse(fs.readFileSync(path.join(home, 'AppData', 'Roaming', 'openmake-companion-desktop', 'settings.json'), 'utf8'));
        assert.deepEqual([saved.folders, saved.keep], [[], 1]);
      }
    });
    await step('종료 — 정리하고 0 으로 끝난다', async () => {
      app.pick('Quit');
      assert.equal(await app.exited(20000), 0);
      assert.ok(!app.out.includes(KEY), '출력에 키가 있다');
      assert.ok(!app.out.includes('panic'), app.out);
    });
    ok = failed.length === 0;
  } finally {
    if (!ok) console.log(`--- 앱 출력 끝부분\n${app.log.slice(-40).join('\n')}`);
    if (app.code === undefined) app.child.kill('SIGKILL');
    server.close();
    await until('앱이 사라짐', () => !alive(app.child.pid), 5000).catch(() => {});
    // 웹뷰 도우미는 앱보다 늦게 끝나며 임시 홈에 더 쓸 수 있다. 치우지 못한 것이 시험의 결과를 바꾸지는 않는다.
    try {
      fs.rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
    } catch (e) {
      console.log(`임시 홈을 치우지 못했다(시험의 결과와 무관) — ${root}: ${e.code ?? e}`);
    }
  }
  console.log(`통과 ${passed.length} · 실패 ${failed.length}`);
  process.exit(ok ? 0 : 1);
})().catch((e) => { console.error(e); process.exit(1); });
