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
  const say = hand(app.child.pid);
  console.log(`[${TAG}] 손: ${await say('trusted')}`);
  await until('hello', () => server.hellos[0]);
  const btn = (i) => app.eval('dialog', `(() => { const b=[...document.querySelectorAll("footer button")].at(${i}); b.click(); return b.textContent; })()`);
  const label = (i) => app.eval('dialog', `[...document.querySelectorAll("footer button")].at(${i}).textContent`);
  let n = 0;
  const run = async (name, { expired = false, act }) => {
    if (!only.test(name)) return;
    const k = ++n;
    try {
      const ask = (c, extra) => server.exec('work', { kind: 'exec', command: `echo ${c}-${k}`, taskId: `probe-${k}`, ...extra });
      const first = ask('first', expired ? { expiresAt: Date.now() - 118500 } : {});
      // WebView2 의 첫 기동은 느릴 수 있다.
      const end = Date.now() + 60000;
      while (!String(await app.eval('dialog', 'document.body ? document.body.innerText : ""', 1000)).includes(`first-${k}`)) { if (Date.now() > end) throw new Error('첫 창이 안 뜸'); await sleep(50); }
      let two = null; const second = ask('second').then((v) => { two = v; return v; });
      await sleep(expired ? 1900 : 900);
      const how = await act();
      const f = await Promise.race([first, sleep(3000).then(() => ({ error: '답 없음' }))]);
      await sleep(1200);
      const died = two && (two.error ?? two.exitCode);
      let after = '';
      if (!two) { await btn(0); const v = await Promise.race([second, sleep(5000).then(() => ({ error: '답 없음' }))]); after = ` → 실행을 누름: ${v.error ?? v.exitCode}`; }
      console.log(`[${TAG}] ${name} | 첫째: ${f.error ?? f.exitCode} | 둘째: ${died === null ? '남음' : `저절로 "${died}"`}${after} | ${how ?? ''}`);
      await until('창 닫힘', async () => (await app.eval('dialog', '1', 1000)) === null);
    } catch (e) { console.log(`[${TAG}] ${name} | 시험 실패: ${e.message}`); }
  };
  for (const expired of [false, true]) {
    const x = expired ? '만료' : '유효';
    await run(`허용 ${x}`, { expired, act: () => btn(0) });
    await run(`거부 ${x}`, { expired, act: () => btn(-1) });
  }
  await run('접근성으로 허용', { act: async () => say(`press ${await label(0)}`) });
  for (const [what, mac, win] of [['스페이스', 49, 32], ['엔터', 36, 13]]) {
    await run(`다른 앱에 치는 중 ${what} 하나`, { act: async () => {
      const text = await label(0); const a = await say('front');
      const p = await say(`press ${text}`); if (p !== 'ok') await btn(0);
      await sleep(150); const who = await say('who');
      await say(`key ${mac} ${win} 1`); await sleep(200);
      return `앞=${a} 누름=${p} 답한 뒤 앞=${who} 친 글=${JSON.stringify(await say('text'))}`;
    } });
  }
  // 단추를 화면 안에서 누르면 누르기 자체는 초점을 옮기지 않는다 — 앱이 스스로 가져오는지만 남는다.
  for (const [what, mac, win] of [['스페이스', 49, 32], ['엔터', 36, 13]]) await run(`다른 앱에 치는 중 ${what} 하나(화면 안에서 답함)`, { act: async () => {
    const a = await say('front'); await btn(0); await sleep(150); const who = await say('who');
    await say(`key ${mac} ${win} 1`); await sleep(200);
    return `앞=${a} 답한 뒤 앞=${who} 친 글=${JSON.stringify(await say('text'))}`;
  } });
  await run('닫기 두 번(60ms)', { act: () => say('close 2 60') });
  await run('닫기 두 번(5ms)', { act: () => say('close 2 5') });
  await run('거부 두 번(150ms)', { act: async () => { await btn(-1); await sleep(150); await btn(-1); } });
  await run('누른 채 엔터 1초', { act: () => say('key 36 13 15') });
  await run('누른 채 Esc 1초', { act: () => say('key 53 27 15') });
  console.log(`[${TAG}] dialog 오류 줄: ${JSON.stringify(app.out.split('\n').filter((l) => /^dialog:|panic/.test(l)))}`);
  app.pick('Quit');
  await app.exited(20000).catch(() => app.child.kill('SIGKILL'));
  say.end(); server.close();
  if (!WIN) try { cp.execFileSync('/usr/bin/defaults', ['delete', 'cc.openmake.code.isolated']); } catch { /* */ }
  process.exit(0);
})().catch((e) => { console.error(e); process.exit(1); });
