// 임시 — 줄에 선 둘째 확인이 첫째의 답 뒤에도 남는지 진짜 앱으로 본다. node probe.cjs <omk-app> <이름>
'use strict';
const fsx = require('node:fs'), px = require('node:path'), osx = require('node:os'), cp = require('node:child_process');
const [EXE_, TAG] = process.argv.slice(2);
// smoke.cjs 의 가짜 서버·앱 띄우기를 그대로 쓴다(본문은 뺀다).
const smoke = px.join(__dirname, '..', 'smoke.cjs');
let head = fsx.readFileSync(smoke, 'utf8');
head = head.slice(0, head.indexOf('(async () => {\n  assert.ok(EXE'));
const M = require('node:module'); const m = new M(smoke, null); m.filename = smoke; m.paths = M._nodeModulePaths(px.dirname(smoke));
m._compile(`${head}\nmodule.exports = { fakeServer, launch, until, sleep, KEY, WIN };`, smoke);
const { fakeServer, launch, until, sleep, KEY, WIN } = m.exports;
setTimeout(() => { console.log(`[${TAG}] 상한 150초`); process.exit(2); }, 150000).unref();
const only = process.env.ONLY ? new RegExp(process.env.ONLY) : /./;

function hand(pid) {
  const c = WIN
    ? cp.spawn('powershell', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', px.join(__dirname, 'hand.ps1'), String(pid)], { stdio: ['pipe', 'pipe', 'inherit'] })
    : cp.spawn(process.env.HAND, [String(pid)], { stdio: ['pipe', 'pipe', 'inherit'] });
  const wait = [];
  require('node:readline').createInterface({ input: c.stdout }).on('line', (l) => wait.shift()?.(l));
  const say = (l) => new Promise((r) => { wait.push(r); c.stdin.write(`${l}\n`); });
  say.end = () => c.kill();
  return say;
}

(async () => {
  const root = fsx.realpathSync(fsx.mkdtempSync(px.join(osx.tmpdir(), 'omk-probe-')));
  const home = px.join(root, 'home'), folder = px.join(root, 'work');
  fsx.mkdirSync(home); fsx.mkdirSync(folder);
  const server = await fakeServer();
  if (WIN) {
    const dir = px.join(home, 'AppData', 'Roaming', 'openmake-companion-desktop');
    fsx.mkdirSync(dir, { recursive: true });
    fsx.writeFileSync(px.join(dir, 'settings.json'), JSON.stringify({ server: server.url, folders: [folder] }));
  } else {
    cp.execFileSync('/usr/bin/defaults', ['write', 'cc.openmake.code.isolated', 'server', '-string', server.url]);
    cp.execFileSync('/usr/bin/defaults', ['write', 'cc.openmake.code.isolated', 'lastFolders', '-array', '-string', folder]);
  }
  const app = launch(home, { OMK_COMPANION_API_KEY: KEY });
  const say = WIN ? hand(app.child.pid) : Object.assign(async () => '-', { end() {} });
  await until('hello', () => server.hellos[0]);
  const text = () => app.eval('dialog', 'document.body ? document.body.innerText : ""', 1000);
  const focus = () => app.eval('dialog', 'document.activeElement.tagName + ":" + (document.activeElement.textContent || "").slice(0, 8)');
  const key = WIN ? (c) => say(`key 0 ${c[1]} 1`) : async (c) => { cp.execFileSync(process.env.AX, [String(app.child.pid), 'key', String(c[0]), '0']); };
  const SPACE = [49, 32], ENTER = [36, 13], ESC = [53, 27], TAB = [48, 9], A = [0, 65];
  let n = 0;
  const run = async (name, act) => {
    if (!only.test(name)) return;
    const k = ++n;
    try {
      const front = WIN ? await say('front') : '-';
      let got = null; const asked = server.exec('work', { kind: 'exec', command: `echo new-${k}` }).then((v) => { got = v; return v; });
      const end = Date.now() + 60000;
      while (!String(await app.eval('dialog', 'document.body ? document.body.innerText : ""', 100)).includes(`new-${k}`)) { if (Date.now() > end) throw new Error('창이 안 뜸'); await sleep(10); }
      const who = WIN ? await say('who') : '-';
      const how = await act(() => got);
      await sleep(700);
      console.log(`[${TAG}] ${name} | ${got ? `끝남: ${got.error ?? got.exitCode}` : '남음'} | 치던 창=${front} 뜬 뒤 앞=${who} ${how ?? ''}`);
      for (let i = 0; i < 40 && !got; i++) { await app.eval('dialog', 'document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }))', 500); await sleep(100); }
      await asked; await until('창 닫힘', async () => (await app.eval('dialog', '1', 1000)) === null);
    } catch (e) { console.log(`[${TAG}] ${name} | 시험 실패: ${e.message}`); }
  };
  const typing = (c) => async (got) => { const t = Date.now(); let i = 0; while (Date.now() - t < 1500 && !got()) { await key(i++ % 3 === 2 ? c : A); await sleep(30); } return `키 ${i}개 ${Date.now() - t}ms`; };
  await run('새 창에 글을 1.5초 침(스페이스)', typing(SPACE));
  await run('새 창에 글을 1.5초 침(엔터)', typing(ENTER));
  await run('뜨자마자 Esc', () => key(ESC));
  await run('1초 뒤 Esc', async () => { await sleep(1000); const f = await focus(); await key(ESC); return `초점=${f}`; });
  await run('Tab 으로 거부에 가서 엔터', async () => {
    await sleep(700); const seen = [];
    for (let i = 0; i < 6; i++) { await key(TAB); await sleep(80); const f = await focus(); seen.push(f); if (/거부|Deny/.test(f)) break; }
    await key(ENTER); return seen.join(' ');
  });
  console.log(`[${TAG}] dialog 오류 줄: ${JSON.stringify(app.out.split('\n').filter((l) => /^dialog:|panic/.test(l)))}`);
  app.pick('Quit');
  await app.exited(20000).catch(() => app.child.kill('SIGKILL'));
  say.end(); server.close();
  if (!WIN) try { cp.execFileSync('/usr/bin/defaults', ['delete', 'cc.openmake.code.isolated']); } catch { /* */ }
  process.exit(0);
})().catch((e) => { console.error(e); process.exit(1); });
