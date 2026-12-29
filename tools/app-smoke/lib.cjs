/** 앱 연기 시험(smoke.cjs·chat.cjs)과 업데이트 연기 시험(update.cjs)이 함께 쓰는 손과 눈 — 가짜 서버, 설정 넣기, 앱을 띄워 고르고 읽기. */
'use strict';
const { spawn, execFileSync } = require('node:child_process');
const fs = require('node:fs');
const http = require('node:http');
const path = require('node:path');
const readline = require('node:readline');
const { WebSocketServer } = require('../helper-harness/node_modules/ws');

const WIN = process.platform === 'win32';
const KEY = 'omk_live_smoke_key';
const LIMIT_MS = 20000;
/** 웹뷰의 첫 기동. 새 Windows 러너에서는 보통 6~12초지만 열에 하나쯤 18~34초가 걸렸다 — 창은 늦게라도 뜨고 물음은 그대로다. */
const FIRST_WINDOW_MS = 60000;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

const TASKS = [
  { id: 'smoke-task-1', status: 'running', goal: '<img src=x onerror=alert(1)> 목표', folder_rel: 'web', created_at: '2026-12-22T01:00:00.000Z', updated_at: '2026-12-22T01:02:03.000Z',
    isolation: { state: 'worktree', branch: 'omk/x' } },
  { id: 'smoke-task-2', status: 'completed', goal: '둘째', created_at: '2026-12-21T01:00:00.000Z', updated_at: '2026-12-21T01:02:03.000Z' },
];
const STEPS = [{ step_number: 1, step_type: 'tool_result', tool_name: 'exec', content: '<b>출력</b>', created_at: '2026-12-22T01:01:00.000Z' }];

/** 화면 글 하나를 앱이 아는 모든 언어로 — 앱은 이 PC 의 언어로 말한다. */
function l10n(key) {
  const root = path.resolve(__dirname, '../../crates/omk-app-core/l10n');
  const text = (l) => ['Localizable', 'Extra'].map((f) => fs.readFileSync(path.join(root, l, `${f}.strings`), 'utf8')).join('\n');
  return fs.readdirSync(root).map((l) => new RegExp(`^"${key.replaceAll('.', '\\.')}" = "(.+)";$`, 'm').exec(text(l))[1]);
}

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

/**
 * 가짜 공개 릴리스 — GitHub 처럼 두 번 돌려보내고, 마지막 주소에는 물음표 뒤의 값을 붙인다. 연기 시험의 앱은 `OMK_SMOKE_RELEASES` 로 여기를 본다.
 * `files` 는 판마다의 파일(`v1.2.3/이름` → 내용), `latest` 는 최신 판이다. `asked` 는 받은 처음 주소들이다.
 */
async function fakeReleases() {
  const s = { asked: [], files: {}, latest: null };
  const app = http.createServer((req, res) => {
    const to = (where) => { res.writeHead(302, { location: where }); res.end(); };
    const url = new URL(req.url, s.url);
    const [, kind, rest] = /^\/(releases\/latest\/download|releases\/download|asset)\/(.+)$/.exec(url.pathname) ?? [];
    if (kind?.startsWith('releases')) s.asked.push(url.pathname);
    if (kind === 'releases/latest/download' && s.latest) to(`${s.url}/releases/download/v${s.latest}/${rest}`);
    else if (kind === 'releases/download' && s.files[rest]) to(`/asset/${rest}?sig=a%2Fb&part=1`);
    else if (kind === 'asset' && url.search === '?sig=a%2Fb&part=1') res.end(s.files[rest]);
    else { res.writeHead(404); res.end(); }
  });
  await new Promise((r) => app.listen(0, '127.0.0.1', r));
  s.url = `http://127.0.0.1:${app.address().port}`;
  s.close = () => { app.closeAllConnections(); app.close(); };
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

const winSettings = (home) => path.join(home, 'AppData', 'Roaming', 'openmake-companion-desktop', 'settings.json');

/** 저장된 설정 대신 가짜 서버 주소와 폴더를 넣는다 — 앱이 읽는 자리에 미리 쓴다. */
function seed(home, url, folder) {
  if (WIN) {
    fs.mkdirSync(path.dirname(winSettings(home)), { recursive: true });
    fs.writeFileSync(winSettings(home), JSON.stringify({ server: url, folders: [folder], keep: 1 }));
  } else {
    const domain = path.join(home, 'Library', 'Preferences', 'cc.openmake.code.isolated');
    execFileSync('/usr/bin/defaults', ['write', domain, 'server', '-string', url]);
    execFileSync('/usr/bin/defaults', ['write', domain, 'lastFolders', '-array', '-string', folder]);
  }
}

/** 앱이 저장한 설정 하나. 적히지 않았거나 읽지 못했으면 `null` 이다. */
function saved(home, name) {
  try {
    if (WIN) return JSON.parse(fs.readFileSync(winSettings(home), 'utf8'))[name] ?? null;
    const domain = path.join(home, 'Library', 'Preferences', 'cc.openmake.code.isolated');
    return execFileSync('/usr/bin/defaults', ['read', domain, name], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }).trim();
  } catch {
    return null;
  }
}

/** 앞의 시험이 남긴 설정을 지운다. 홈이 시험마다 새것이 아닌 Windows 에만 남는다. */
function unseed(home) {
  if (WIN) fs.rmSync(winSettings(home), { force: true });
}

/** 앱 하나 — 표준 입력으로 메뉴를 고르고 화면을 읽는다. */
function launch(exe, home, env) {
  const child = spawn(exe, [], {
    env: { ...process.env, ...ownHome(home), OMK_COMPANION_ISOLATED_HOME: home, ...env },
    stdio: ['pipe', 'pipe', 'pipe'],
  });
  // blind: 창을 읽지 못한 까닭별 횟수 — none 창 없음, failed 물음을 못 보냄, silent 창은 있는데 제때 답이 없음.
  const a = { child, menu: '', out: '', log: [], blind: {}, code: undefined };
  const waiting = new Map();
  let seq = 0;
  const born = Date.now();
  const note = (l) => { a.out += `${l}\n`; if (!l.startsWith('eval ')) a.log.push(`+${((Date.now() - born) / 1000).toFixed(1)}s ${l.slice(0, 400)}`); };
  child.on('exit', (code, signal) => { a.code = code ?? signal; note(`앱이 끝남 ${a.code}`); });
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
  /** 대화할 폴더를 고른 셈 친다. */
  a.folder = (dir) => say(`folder ${dir}`);
  /** 창을 그 크기로 끌고, OS 의 밝기를 바꾼 셈 친다. */
  a.size = (label, w, h) => say(`size ${label} ${w} ${h}`);
  a.theme = (label, name) => say(`theme ${label} ${name}`);
  a.state = () => say('state');
  /** 창에서 식을 하나 돌린다. 창이 없으면 null. 페이지가 바뀌는 순간의 물음은 답이 사라지므로 되풀이해 묻는 쪽은 짧게 기다린다. */
  a.eval = async (label, js, ms = 5000) => {
    const id = ++seq;
    const got = new Promise((resolve) => { waiting.set(id, resolve); });
    say(`eval ${id} ${label} ${js.replace(/\s*\n\s*/g, ' ')}`); // 앱은 한 줄에 하나씩 읽는다. 그래서 `//` 주석은 넣지 않는다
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

module.exports = { FIRST_WINDOW_MS, KEY, WIN, fakeReleases, fakeServer, l10n, launch, saved, seed, sleep, unseed, until };
