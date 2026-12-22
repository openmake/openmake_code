// (임시) 옛 앱의 자료로 새 앱이 붙는지, 새 앱 위에 업데이트 방식으로 다시 까는 것이 되는지. 다음 커밋에서 뺀다.
const { spawn, spawnSync, execFileSync } = require('node:child_process');
const crypto = require('node:crypto'), fs = require('node:fs'), http = require('node:http'), path = require('node:path'), readline = require('node:readline');
const { WebSocketServer } = require('./helper-harness/node_modules/ws');
const L = process.env.LOCALAPPDATA, R = process.env.APPDATA, mode = process.argv[2];
const one = (d) => path.resolve(d, fs.readdirSync(d).find((f) => /Setup.*\.exe$/.test(f)));
const NEW = one('new'), newExe = `${L}\\OpenMake Code\\OpenMake Code.exe`, oldExe = `${L}\\Programs\\OpenMake Companion\\OpenMake Companion.exe`;
const real = `${R}\\openmake-companion-desktop`, named = `${R}\\OpenMake Companion`;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let bad = 0;
const t0 = Date.now();
const say = (s) => console.log(`${((Date.now() - t0) / 1000).toFixed(1)}s ${s}`);
const must = (what, v) => { say(`${v ? 'ok  ' : '실패'} ${what}`); if (!v) bad++; };
async function until(f, ms = 40000) { const end = Date.now() + ms; for (;;) { const v = await f(); if (v) return v; if (Date.now() > end) return null; await sleep(200); } }
const ps = (c) => spawnSync('powershell', ['-NoProfile', '-Command', c], { encoding: 'utf8' }).stdout.trim();
const running = (exe) => ps(`Get-Process | Where-Object Path -eq '${exe}' | ForEach-Object Id`).split(/\s+/).filter(Boolean);
const kill = (exe) => ps(`Get-Process | Where-Object Path -eq '${exe}' | Stop-Process -Force`);
async function server(label) {
  const s = { hellos: [], hits: 0, latest: null, body: null };
  const web = http.createServer((q, r) => {
    s.hits++;
    if (s.body && q.url.startsWith('/api/desktop/download/')) return r.end(s.body);
    const data = q.url.startsWith('/api/desktop/latest') ? s.latest : q.url.startsWith('/api/desktop/config') ? {} : null;
    r.writeHead(data ? 200 : 404, { 'content-type': 'application/json' }); r.end(JSON.stringify(data ? { success: true, data } : { success: false }));
  });
  new WebSocketServer({ server: web }).on('connection', (ws) => ws.on('message', (d) => {
    const f = JSON.parse(d); if (f.type !== 'bridge_hello') return;
    s.hellos.push(f); say(`     [${label}] hello folder=${f.folderName} deviceId=${f.deviceId} client=${f.clientVersion ?? f.version ?? '?'}`);
    ws.send(JSON.stringify({ type: 'bridge_ready', deviceId: f.deviceId }));
  }));
  await new Promise((r) => web.listen(0, '127.0.0.1', r)); s.url = `http://127.0.0.1:${web.address().port}`; return s;
}
function plant(dir, url, folder, id) {
  fs.mkdirSync(dir, { recursive: true }); fs.mkdirSync(folder, { recursive: true });
  fs.writeFileSync(`${dir}\\settings.json`, JSON.stringify({ server: url, folders: [folder], browserEnabled: false })); fs.writeFileSync(`${dir}\\device-id`, id);
}
const show = (dir) => ['settings.json', 'device-id'].map((f) => { try { return `${f}=${fs.readFileSync(`${dir}\\${f}`, 'utf8').replace(/\s+/g, '')}`; } catch { return `${f} 없음`; } }).join(' ');
async function setup(exe, args, ms = 90000) {
  const t = Date.now(); const c = spawn(exe, args, { stdio: 'ignore' });
  const code = await Promise.race([new Promise((r) => c.on('exit', r)), sleep(ms).then(() => '멈춤')]);
  must(`${path.basename(exe)} ${args.join(' ')} → ${code} (${((Date.now() - t) / 1000).toFixed(1)}s)`, code === 0);
}
const start = (exe) => spawn(exe, [], { detached: true, stdio: 'ignore' }).unref();
const next = (s, n) => until(() => s.hellos.length > n);

(async () => {
  Object.assign(process.env, { OMK_DESKTOP_API_KEY: 'omk_live_check', OMK_COMPANION_API_KEY: 'omk_live_check' });
  execFileSync('setx', ['OMK_COMPANION_API_KEY', 'omk_live_check'], { stdio: 'ignore' });
  const a = await server('옛 앱의 폴더'), b = await server('OpenMake Companion 폴더');
  const id = crypto.randomUUID(); plant(real, a.url, 'C:\\work-real', id);
  if (mode === 'old') {
    const OLD = one('old'); plant(named, b.url, 'C:\\work-named', crypto.randomUUID());
    const keep = show(named), first = show(real); say(`심은 것: ${first}`);
    const same = (h) => h && h.folderName === 'work-real' && h.deviceId.startsWith(`${id}-r-`);
    await setup(OLD, ['/S', '/currentuser']); start(oldExe); await next(a, 0); must('옛 앱이 심은 주소·폴더·기기 id 로 붙는다', same(a.hellos.at(-1)));
    const wire = a.hellos.at(-1).deviceId; const before = show(real); say(`옛 앱이 돈 뒤(설치 전): ${before}`);
    let n = a.hellos.length; await setup(NEW, ['/S']); must('옛 앱이 지워졌다', !fs.existsSync(oldExe)); must('설치가 두 폴더의 자료를 바꾸지 않았다', show(real) === before && show(named) === keep);
    n = a.hellos.length; start(newExe); await next(a, n); must('새 앱이 같은 주소·폴더·기기 id 로 붙는다', a.hellos.length > n && same(a.hellos.at(-1)) && a.hellos.at(-1).deviceId === wire);
    must('OpenMake Companion 폴더의 주소에는 아무도 붙지 않는다', b.hits === 0 && !b.hellos.length);
    say(`새 앱이 돈 뒤: ${show(real)}`); kill(newExe);
    await setup(`${L}\\OpenMake Code\\uninstall.exe`, ['/S']); await until(() => !fs.existsSync(newExe), 20000);
    must('새 앱을 지워도 두 폴더가 남는다', fs.existsSync(`${real}\\settings.json`) && fs.readFileSync(`${real}\\device-id`, 'utf8') === id && show(named) === keep);
    n = a.hellos.length; await setup(OLD, ['/S', '/currentuser']); start(oldExe); await next(a, n); must('되돌린 옛 앱도 같은 것으로 붙는다', a.hellos.length > n && a.hellos.at(-1).deviceId === wire);
  } else {
    await setup(NEW, ['/S']); must('라이선스 글이 설치본에 있다', fs.existsSync(`${L}\\OpenMake Code\\THIRD_PARTY_LICENSES.txt`));
    const desk = path.join(ps("[Environment]::GetFolderPath('Desktop')"), 'OpenMake Code.lnk'); say(`바탕 화면 바로 가기: ${fs.existsSync(desk)}`); fs.rmSync(desk, { force: true });
    const again = async (what, n, before) => {
      const pids = await until(() => { const r = running(newExe).filter((p) => !before.includes(p)); return r.length ? r : null; });
      must(`${what}: 앱이 다시 떴다 (전 ${before} → 뒤 ${pids})`, !!pids); await next(a, n); must(`${what}: 같은 설정으로 다시 붙는다`, a.hellos.length > n && a.hellos.at(-1).deviceId.startsWith(`${id}-r-`));
      must(`${what}: 앱이 하나만 돈다`, running(newExe).length === 1); must(`${what}: 지운 바탕 화면 바로 가기가 되살아나지 않는다`, !fs.existsSync(desk));
      say(`     제거 항목: ${ps("(Get-ItemProperty 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*' | Where-Object DisplayName -like 'OpenMake*' | ForEach-Object { $_.DisplayName + ' ' + $_.DisplayVersion }) -join ', '")}`);
    };
    if (mode === 'update') {
      start(newExe); await next(a, 0); must('0.8.0 이 붙었다', a.hellos.length > 0);
      let n = a.hellos.length, before = running(newExe); await setup(NEW, ['/P', '/R', '/UPDATE']); await again('켜 둔 채', n, before);
      kill(newExe); await sleep(1500); n = a.hellos.length; before = []; await setup(NEW, ['/P', '/R', '/UPDATE']); await again('끈 뒤', n, before);
    } else {
      // 연기 시험 빌드(격리된 홈)가 새 판을 받아 이 설치 파일을 스스로 띄운다 — 앱의 업데이트 코드 그대로.
      const c = await server('격리된 홈'), home = path.resolve('home'), body = fs.readFileSync(NEW), file = 'OpenMake-Companion-Setup-9.0.0.exe';
      plant(`${home}\\AppData\\Roaming\\openmake-companion-desktop`, c.url, 'C:\\work-smoke', crypto.randomUUID());
      c.body = body; c.latest = { windows: { version: '9.0.0', file, sha256: crypto.createHash('sha256').update(body).digest('hex') } };
      const app = spawn(path.resolve('smoke/omk-app.exe'), [], { env: { ...process.env, OMK_COMPANION_ISOLATED_HOME: home }, stdio: ['pipe', 'pipe', 'inherit'] });
      let code; app.on('exit', (x) => { code = x; say(`     연기 시험 앱 끝: ${x}`); });
      const wait = new Map(); let seq = 0;
      readline.createInterface({ input: app.stdout }).on('line', (l) => { const m = /^eval (\d+) (.*)$/.exec(l); if (m) { wait.get(+m[1])?.(m[2]); wait.delete(+m[1]); } });
      const ev = (js) => { const i = ++seq; const p = new Promise((r) => wait.set(i, r)); app.stdin.write(`eval ${i} dialog ${js}\n`); return Promise.race([p, sleep(1000).then(() => 'null')]); };
      await next(c, 0); app.stdin.write('pick "CheckUpdates"\n');
      must('새 판을 묻는다', await until(async () => (await ev('document.body ? document.body.innerText : ""')).includes('v9.0.0')));
      const n = a.hellos.length; await sleep(1000); await ev('document.querySelector("footer button").click()');
      const line = await until(() => ps("Get-CimInstance Win32_Process | Where-Object { $_.Name -like '*Setup*' } | ForEach-Object CommandLine"));
      say(`     설치 파일의 명령줄: ${line}`); must('앱이 /P /R /UPDATE 로 띄웠다', /\/P \/R \/UPDATE\s*$/.test(line ?? ''));
      await until(() => code !== undefined); must('앱이 0 으로 끝났다', code === 0); await again('앱이 띄운 설치', n, []);
    }
  }
  kill(newExe); kill(oldExe); say(`실패 ${bad}`); process.exit(bad ? 1 : 0);
})().catch((e) => { console.error(e); process.exit(1); });
