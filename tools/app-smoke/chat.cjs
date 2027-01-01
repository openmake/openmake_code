/**
 * 이 PC 의 대화 연기 시험 — OpenMake 서버 없이, 가짜 모델 서버에 진짜 앱을 붙여 "처음 화면 → 연결 → 폴더 → 질문 → 허락 → 답"을 돈다.
 *
 *   cargo build -p omk-app --features smoke
 *   node tools/app-smoke/chat.cjs <omk-app 실행 파일>
 *
 * 격리는 smoke.cjs 와 같다. OS 의 폴더 고르기 창과 알림은 보지 않는다 — 폴더는 표준 입력으로 넣고, 알림은 앱이 내라고 한 것까지만 안다.
 * 화면의 것은 자리(id·class)가 아니라 역할과 보이는 이름으로 찾는다. 이름은 그 창의 `t()` 로 만들어 어느 언어에서나 같다.
 */
'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const http = require('node:http');
const os = require('node:os');
const path = require('node:path');
const { FIRST_WINDOW_MS, WIN, fakeReleases, launch, saved, sleep, until } = require('./lib.cjs');

const EXE = process.argv[2];
const MODEL = 'smoke-model';
/** 글로만 보여야 하는 것 — HTML 로 읽히면 `__hit` 이 선다. */
const BAD = '<img src=x onerror="window.__hit=1">';

/** 가짜 모델 서버 — 정해 둔 답을 차례로 준다. `hold` 면 `release` 까지 답을 끝내지 않는다. `opens` 가 있으면 그것이 끝나야 모델의 목록을 준다. */
async function fakeModel() {
  const s = { asked: [], replies: [], auth: new Set(), held: 0, release: () => {}, opens: null };
  const app = http.createServer((req, res) => {
    let body = '';
    req.on('data', (d) => { body += d; });
    req.on('end', async () => {
      s.auth.add(req.headers.authorization ?? null);
      if (req.method === 'GET' && req.url === '/v1/models') {
        await s.opens;
        res.writeHead(200, { 'content-type': 'application/json' });
        res.end(JSON.stringify({ data: [{ id: MODEL, context_length: 32768 }] }));
        return;
      }
      const reply = req.url === '/v1/chat/completions' && s.replies.shift();
      if (!reply) { res.writeHead(404); res.end(); return; }
      s.asked.push(JSON.parse(body));
      res.writeHead(200, { 'content-type': 'text/event-stream' });
      const send = (delta, finish_reason = null) => res.write(`data: ${JSON.stringify({ choices: [{ index: 0, delta, finish_reason }] })}\n\n`);
      if (reply.call) {
        const [name, args] = reply.call;
        send({ role: 'assistant', tool_calls: [{ index: 0, id: 'c1', type: 'function', function: { name, arguments: JSON.stringify(args) } }] });
        send({}, 'tool_calls');
      } else {
        send({ role: 'assistant', content: reply.text });
        if (reply.hold) {
          s.held += 1;
          await new Promise((r) => { s.release = r; res.on('close', r); });
        }
        send({}, 'stop');
      }
      res.end('data: [DONE]\n\n');
    });
  });
  await new Promise((r) => app.listen(0, '127.0.0.1', r));
  s.url = `http://127.0.0.1:${app.address().port}/v1`;
  s.close = () => { app.closeAllConnections(); app.close(); };
  return s;
}

/** 창 안에서 도는 눈 — 보이는 것만, 화면 읽기가 읽는 이름으로 찾는다. 펴고 접는 표시는 이름이 아니다. */
const EYES = `
  const seen = (e) => e.checkVisibility();
  const name = (e) => (e.getAttribute("aria-label") || e.textContent).trim().replace(/\\s*[⌄▾▸]$/, "");
  const all = (what) => [...document.querySelectorAll(what)].filter(seen);
  const button = (words) => all("button, label, summary").find((e) => e.getAttribute("role") !== "tab" && name(e) === words);
  const field = (words) => all("input, textarea, select").find((e) => [e.getAttribute("aria-label"), ...[...(e.labels || [])].map((l) => l.textContent.trim())].includes(words));
  const tabs = () => all("[role=tab]");
`;
/** 창에서 식 하나를 `EYES` 와 함께 돌린다. */
const see = (app, label, js) => app.eval(label, `(() => { ${EYES} return ${js}; })()`, 1000);
/** 화면의 글 하나 — `[키, 인자…]` 를 그 창의 언어로. */
const words = (w) => `t(${[].concat(w).map((x) => JSON.stringify(x)).join(', ')})`;
const type = (app, label, w, text) => until(`${label} 의 칸 ${w}`, () => see(app, label, `(() => { const i = field(${words(w)}); if (!i) return false; i.value = ${JSON.stringify(text)}; i.dispatchEvent(new Event("input")); return true; })()`));
/**
 * 사람이 누를 수 있게 되면 누른다 — 보이고, 막히지 않았을 때다. 화면의 스크립트는 `defer` 라 단추보다 늦게 온다. 접힌 칸 안의
 * 단추를 그 전에 누르면 받을 곳이 없어 사라진다.
 */
const pressIt = (app, label, what, js) => until(`${label} 의 ${what}`, () => see(app, label, `(() => { const b = ${js}; if (!b || b.disabled || b.getAttribute("aria-disabled")) return false; b.click(); return true; })()`));
const press = (app, label, w) => pressIt(app, label, `단추 ${w}`, `button(${words(w)})`);
/** 그 창에 이 글이 보이는가. 답하지 못한 창은 `null` 이다. */
const has = (app, label, w) => see(app, label, `document.body.innerText.includes(${words(w)})`);

const passed = [];
/** 뒤 단계는 앞의 것이 있어야 한다 — 하나가 실패하면 멈춘다. */
async function step(name, f) {
  const t = Date.now();
  await f().catch((e) => { console.log(`실패 ${name}`); throw e; });
  passed.push(name);
  console.log(`ok ${name} (${Date.now() - t}ms)`);
}

(async () => {
  const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), 'omk-app-chat-')));
  const home = path.join(root, 'home');
  const work = path.join(root, 'work');
  fs.mkdirSync(home);
  fs.mkdirSync(work);
  const model = await fakeModel();
  const releases = await fakeReleases();
  let app = launch(EXE, home, { OMK_SMOKE_RELEASES: releases.url });
  const ask = async (text) => {
    await type(app, 'chat', 'chat.ide.inputPh', text);
    // 멈추기에서 바뀐 바로 뒤(0.6초)의 누름은 화면이 버린다.
    await sleep(700);
    await press(app, 'chat', 'chat.send');
  };
  const running = () => app.menu.includes('ChatStop');
  const ended = () => app.out.split('\n').filter((l) => l === 'notify chat-end').length;
  /** 확인 창에서 허용한다. 보인 지 0.5초가 안 된 답은 버려지므로 될 때까지 누른다. */
  const allow = (what, done) => until(what, async () => {
    await app.eval('dialog', 'document.querySelector("footer button")?.click()', 1000);
    return done();
  });
  /** 바뀐 것을 보이는 옆 칸의 글. */
  const right = () => see(app, 'chat', 'document.querySelector("aside").innerText');
  const UNDO = ['chat.ide.undoFiles', 1];
  const REDO = 'chat.side.redo';
  /** 받은 글이 요소가 되지 않았다 — 우리 화면에는 그림 파일도, 스스로 도는 속성도 없다. */
  const plain = async (label) => assert.equal(await see(app, label, 'document.querySelectorAll("img, iframe, [onerror]").length + (window.__hit ? 100 : 0)'), 0, `${label}: HTML 로 해석됐다`);
  let ok = false;
  try {
    await step('연결도 폴더도 없으면 처음 화면이 모델부터 고르게 한다', async () => {
      await until('메뉴', () => app.menu.includes('Chat'), FIRST_WINDOW_MS);
      app.pick('Chat');
      await until('모델 고르기', () => has(app, 'chat', 'chat.ide.setupModel'), FIRST_WINDOW_MS);
      assert.equal(await see(app, 'chat', `!!button(${words('chat.pickFolder')})`), false, '모델보다 폴더를 먼저 고르게 했다');
      await press(app, 'chat', 'chat.ide.findLocal');
      await until('연결 창', () => see(app, 'connect', `!!button(${words('connect.have.address')})`), FIRST_WINDOW_MS);
    });
    await step('주소를 넣어 보고 저장하면 그다음은 폴더를 고르게 한다', async () => {
      await press(app, 'connect', 'connect.have.address');
      await type(app, 'connect', 'connect.address', model.url);
      await press(app, 'connect', 'connect.test');
      await until('모델', () => see(app, 'connect', `[...(field(${words('connect.model')})?.options ?? [])].some((o) => o.value === ${JSON.stringify(MODEL)})`));
      await press(app, 'connect', 'connect.save');
      await app.sees('chat', `✓ ${MODEL}`, FIRST_WINDOW_MS);
      await until('폴더 고르기', () => see(app, 'chat', `!!button(${words('chat.pickFolder')})`));
      assert.deepEqual([...model.auth], [null], '키를 넣지 않았는데 보냈다');
    });
    await step('폴더를 고르면 로고와 입력 칸이 나온다', async () => {
      app.folder(work);
      await until('로고와 입력 칸', () => see(app, 'chat', `all("[role=img]").some((e) => /openmake/i.test(name(e))) && !!field(${words('chat.ide.inputPh')}) && !!button(${words('chat.send')})`), FIRST_WINDOW_MS);
      assert.equal(await has(app, 'chat', 'chat.ide.setupTitle'), false, '다 골랐는데 처음 시작하기가 남았다');
      const text = await app.sees('chat', path.basename(work));
      assert.ok(text.includes(MODEL), text);
      assert.equal(model.asked.length, 0, '시키지 않았는데 물었다');
    });
    // 첫 답 앞에 정해 둔다 — 그러지 않으면 답이 끝난 뒤에 앱이 묻는 창이 확인 창과 섞인다.
    await step('서버 없이 쓰면 설정에서 허락한 뒤에만 새 판을 묻는다', async () => {
      assert.deepEqual(releases.asked, [], '허락하기 전에 물었다');
      app.pick('Settings');
      await until('확인하지 않는다는 설정', () => app.eval('settings', 'document.querySelector("#updates")?.checked === false && document.querySelector("#server").value !== ""', 1000), FIRST_WINDOW_MS);
      await app.eval('settings', 'document.querySelector("#updates").click()');
      await pressIt(app, 'settings', '저장', 'document.querySelector("button[type=submit]")');
      // 묻지 않았으면 어디서 끊겼는지를 함께 말한다 — 앱이 끝났나, 저장되지 않았나, 저장하고도 묻지 않았나.
      await until('새 판을 물음', () => releases.asked.length > 0).catch(async (e) => {
        const at = {
          ended: app.code ?? null,
          updateCheck: saved(home, 'updateCheck'),
          updateAskedAt: saved(home, 'updateAskedAt'),
          window: app.code === undefined ? await app.eval('settings', 'JSON.stringify({ checked: updates.checked, picked, said: document.querySelector("#saved").textContent })') : null,
        };
        throw new Error(`${e.message} ${JSON.stringify(at)}`, { cause: e });
      });
      assert.deepEqual(releases.asked, ['/releases/latest/download/SIGNATURES.json']);
      assert.equal(await app.eval('settings', 'document.querySelector("#updates").checked'), true);
      app.close('settings');
    });
    await step('파일을 바꾸기 전에 묻고, 허용하면 바꾸고 답한다', async () => {
      model.replies.push({ call: ['write', { path: 'made.txt', content: '하나\n둘\n' }] }, { text: `만들었습니다 ${BAD} 끝` });
      await ask(`파일을 만들어 줘 ${BAD}`);
      await app.sees('dialog', 'made.txt', FIRST_WINDOW_MS);
      assert.ok(!fs.existsSync(path.join(work, 'made.txt')), '묻기 전에 만들었다');
      await allow('허용', () => fs.existsSync(path.join(work, 'made.txt')));
      await until('끝', () => has(app, 'chat', 'chat.ide.stDone'));
      const text = await app.sees('chat', `만들었습니다 ${BAD} 끝`);
      assert.ok(text.includes('made.txt') && text.includes('+2'), text);
      await until('시킨 말', () => see(app, 'chat', `tabs().some((e) => name(e).startsWith("파일을 만들어 줘 <img"))`));
      await plain('chat');
      assert.equal(fs.readFileSync(path.join(work, 'made.txt'), 'utf8'), '하나\n둘\n');
      await until('쉼', () => !running());
    });
    await step('바뀐 파일을 보고, 되돌리고, 다시 한다', async () => {
      const made = path.join(work, 'made.txt');
      await until('바뀐 줄', async () => /\+\s*하나/.test(await right()));
      await press(app, 'chat', UNDO);
      await app.sees('dialog', 'made.txt', FIRST_WINDOW_MS);
      assert.ok(fs.existsSync(made), '묻기 전에 되돌렸다');
      await allow('되돌림', () => !fs.existsSync(made));
      await until('되돌렸다는 말', () => has(app, 'chat', 'chat.ide.stUndo'));
      await press(app, 'chat', REDO);
      await app.sees('dialog', 'made.txt');
      await allow('다시 함', () => fs.existsSync(made));
      assert.equal(fs.readFileSync(made, 'utf8'), '하나\n둘\n');
      await until('쉼', () => !running());
    });
    await step('CRLF 파일은 줄 끝까지 되돌아오고, 다시 해도 같다', async () => {
      const file = path.join(work, 'win.txt');
      const [was, now] = ['하나\r\n둘\r\n셋\r\n', '하나\r\n바꿈\r\n셋\r\n'];
      // 바꿔 끼우는 사이에는 Windows 에서 읽지 못할 수 있다.
      const read = () => { try { return fs.readFileSync(file, 'utf8'); } catch { return null; } };
      fs.writeFileSync(file, was);
      model.replies.push({ call: ['edit', { path: 'win.txt', old: '둘', new: '바꿈' }] }, { text: '고쳤습니다' });
      await ask('둘을 바꿔 줘');
      await app.sees('dialog', 'win.txt', FIRST_WINDOW_MS);
      await allow('줄 끝을 지킨 고침', () => read() === now);
      await app.sees('chat', '고쳤습니다');
      await until('쉼', () => !running());
      await until('이번 질문의 파일만', async () => {
        const text = await right();
        return text.includes('win.txt') && !text.includes('made.txt') && text.includes('바꿈');
      });
      const text = await right();
      assert.ok(/−\s*둘/.test(text) && /\+\s*바꿈/.test(text), text);
      assert.equal(text.split('CRLF').length, 2, `줄 끝은 한 번만 말한다: ${text}`);
      await press(app, 'chat', UNDO);
      await app.sees('dialog', 'win.txt', FIRST_WINDOW_MS);
      assert.equal(read(), now, '묻기 전에 되돌렸다');
      await allow('줄 끝까지 되돌림', () => read() === was);
      assert.ok(fs.existsSync(path.join(work, 'made.txt')), '앞의 질문이 만든 것까지 되돌렸다');
      await press(app, 'chat', REDO);
      await app.sees('dialog', 'win.txt');
      await allow('줄 끝까지 다시 함', () => read() === now);
      await until('쉼', () => !running());
    });
    await step('붙일 파일을 답을 기다리는 동안과 묻는 동안에도 찾고, 창에 열지 않은 읽기는 거절한다', async () => {
      const look = async () => {
        const found = await app.invoke('chat', 'files_find', {});
        assert.ok(found.ok?.accepted, JSON.stringify(found));
        // `.env` 는 이름도 나오지 않는다.
        assert.deepEqual([...found.ok.files].sort(), ['made.txt', 'src/a.rs', 'win.txt']);
        for (const [command, args] of [['files_list', { folder: '' }], ['files_read', { path: 'src/a.rs', from: 1 }], ['files_read', { path: '.env', from: 1 }]]) {
          const got = await app.invoke('chat', command, args);
          assert.ok(!('ok' in got) && !JSON.stringify(got).includes('smoke-secret'), `${command}: ${JSON.stringify(got)}`);
        }
      };
      fs.mkdirSync(path.join(work, 'src'));
      fs.writeFileSync(path.join(work, 'src', 'a.rs'), '// 하나\nfn main() {}\n');
      fs.writeFileSync(path.join(work, '.env'), 'KEY=smoke-secret\n');
      await look();
      model.replies.push({ text: '읽는 동안의 답', hold: true });
      await ask('기다려 줘');
      await app.sees('chat', '읽는 동안의 답');
      await look();
      assert.ok(running(), '읽기가 질문을 끝냈다');
      model.release();
      await until('쉼', () => !running());
      model.replies.push({ call: ['write', { path: 'asked.txt', content: `${BAD}\n` }] }, { text: '물은 뒤의 답' });
      await ask('하나 더 만들어 줘');
      await app.sees('dialog', 'asked.txt', FIRST_WINDOW_MS);
      await app.sees('dialog', BAD);
      await plain('dialog');
      await look();
      await allow('물은 것을 만듦', () => fs.existsSync(path.join(work, 'asked.txt')));
      await app.sees('chat', '물은 뒤의 답');
      await until('비교에 보인 글', async () => (await right())?.includes(BAD));
      await plain('chat');
      await until('쉼', () => !running());
    });
    await step('"맨 아래로"는 어느 폭에서도 줄의 이름과 결과를 가리지 않고, 누르면 끝으로 간다', async () => {
      // 같은 것만 되풀이해 읽으면 멈춘다 — 줄마다 다른 파일이다.
      const long = Array.from({ length: 12 }, (_, i) => `src/an_unusually_long_file_name_that_reaches_the_middle_of_the_row_${i}.rs`);
      long.forEach((f, i) => fs.writeFileSync(path.join(work, f), `// ${i}\n`));
      model.replies.push(...long.map((f) => ({ call: ['read', { path: f }] })), { text: '여러 번 읽었습니다' });
      await ask('여러 번 읽어 줘');
      await app.sees('chat', '여러 번 읽었습니다');
      await until('쉼', () => !running());
      const seen = () => app.eval('chat', `(() => {
        const box = (e) => { const r = e.getBoundingClientRect(); return [r.left, r.top, r.right, r.bottom]; };
        const over = (a, b) => a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3];
        const [flow, b, ask] = ["flow", "toBottom", "composer"].map((id) => document.getElementById(id));
        const [f, me] = [box(flow), box(b)];
        const cut = (e) => { const r = box(e); return [r[0], Math.max(r[1], f[1]), r[2], Math.min(r[3], f[3])]; };
        const rows = [...flow.querySelectorAll(".row .hd > *")].filter((e) => over(cut(e), f));
        return { wide: innerWidth, shown: !b.hidden && me[3] > me[1], rows: rows.length, over: rows.filter((e) => over(cut(e), me)).map((e) => e.textContent),
          apart: !over(me, f) && !over(me, box(ask)), off: Math.abs((me[0] + me[2]) / 2 - (f[0] + f[2]) / 2), end: flow.scrollHeight - flow.scrollTop - flow.clientHeight, max: flow.scrollHeight - flow.clientHeight };
      })()`);
      // 창은 900×600 보다 작아지지 않는다. 그보다 작은 크기를 코드로 달라고 하면 macOS 27 은 주고 26 은 주지 않는다.
      for (const [w, h] of [[1280, 600], [900, 600]]) {
        app.size('chat', w, h);
        await until(`폭 ${w}`, async () => (await seen())?.wide === w);
        // 줄이 단추의 자리를 지나가게 조금씩 굴린다. 끝에서 시작해야 첫 자리에서도 굴린 것이 된다.
        // 단추도 한 줄을 차지해, 보일 때와 숨을 때 끝의 자리가 다르다. 끝에 서서 단추가 숨은 뒤에 잰다.
        let rows = 0;
        const { max } = await until('끝에 섬', async () => {
          await app.eval('chat', 'document.getElementById("flow").scrollTop = 1e6');
          const x = await seen();
          return x && !x.shown && x.end < 2 && x;
        });
        assert.ok(max > 100, `폭 ${w}: 굴릴 것이 없다`);
        for (let at = max - 60; at > 0; at -= Math.max(30, max / 12)) {
          await app.eval('chat', `document.getElementById("flow").scrollTop = ${at}`);
          const v = await until('맨 아래로', async () => { const x = await seen(); return x?.shown && x; });
          assert.deepEqual(v.over, [], `폭 ${w}, 자리 ${at}`);
          assert.ok(v.apart && v.off < 1, JSON.stringify(v));
          rows += v.rows;
        }
        assert.ok(rows > 0, `폭 ${w}: 본 줄이 없다`);
        await app.eval('chat', 'document.getElementById("toBottom").click()');
        await until('끝', async () => { const x = await seen(); return !x.shown && x.end < 2; });
      }
      app.size('chat', 1280, 800);
      await until('처음 크기', async () => (await seen())?.wide === 1280);
    });
    await step('창의 높이를 줄이면 쉬는 중에는 "맨 아래로"가 보이고, 일하는 중에는 끝에 남는다', async () => {
      const seen = () => app.eval('chat', `(() => { const f = document.getElementById("flow"); return { tall: innerHeight, shown: !document.getElementById("toBottom").hidden,
        at: f.scrollTop, end: f.scrollHeight - f.scrollTop - f.clientHeight, max: f.scrollHeight - f.clientHeight, flips: window.flips }; })()`);
      // 기다리다 끝나면 마지막으로 본 값을 함께 말한다.
      const sees = async (what, ok) => {
        let last;
        return until(what, async () => { last = await seen(); return last && (await ok(last)) && last; }).catch((e) => { throw new Error(`${e.message} ${JSON.stringify(last)}`, { cause: e }); });
      };
      const frames = async (n) => {
        await app.eval('chat', `window.drawn = 0; (function next() { if (++window.drawn < ${n}) requestAnimationFrame(next); })()`);
        await until(`${n}번 그림`, () => app.eval('chat', `window.drawn >= ${n}`));
      };
      // 화면의 높이는 제목 줄만큼 작을 수 있어, 달라진 것만 본다. 창이 바뀌면 카드도 다시 그려지므로 다 그린 뒤에 잰다.
      const size = async (h) => { const was = (await seen()).tall; app.size('chat', 1280, h); await sees(`높이 ${h}`, (x) => x.tall !== was); await frames(5); };
      await frames(5);
      const bottom = await sees('끝에 섬', async (x) => {
        if (!x.shown && x.end < 2) return true;
        await app.eval('chat', 'document.getElementById("flow").scrollTop = 1e6');
        return false;
      });
      assert.ok(bottom.max > 100, `굴릴 것이 없다 ${JSON.stringify(bottom)}`);
      await frames(5);
      // 단추가 한 줄을 차지해 대화의 칸이 다시 작아진다. 그래도 한 번만 바뀐다.
      await app.eval('chat', `window.flips = 0; new MutationObserver((l) => { window.flips += l.length; }).observe(document.getElementById("toBottom"), { attributeFilter: ["hidden"] });`);
      const { at } = await seen();
      await size(600);
      await sees('줄인 뒤의 단추', (x) => x.shown && x.end >= 24);
      await frames(20);
      const small = await seen();
      assert.deepEqual([small.shown, small.at, small.flips], [true, at, 1], JSON.stringify(small));
      await size(800);
      const back = await seen();
      assert.ok(!back.shown && back.end < 24, JSON.stringify(back));
      model.replies.push({ text: '창을 줄이는 동안의 답', hold: true });
      await ask('창을 줄여 볼게');
      await app.sees('chat', '창을 줄이는 동안의 답');
      for (const h of [600, 800, 600]) {
        await size(h);
        const x = await seen();
        assert.ok(!x.shown && x.end < 2, `높이 ${h} ${JSON.stringify(x)}`);
      }
      // 키웠다가 그려지기 전에 도로 줄인다.
      const { tall } = await seen();
      app.size('chat', 1280, 800);
      await sees('커짐', (x) => x.tall > tall);
      await size(600);
      const quick = await seen();
      assert.ok(!quick.shown && quick.end < 2, JSON.stringify(quick));
      // 여러 줄을 쓰면 글자마다 입력 칸의 높이를 다시 잰다.
      for (const text of ['하나\\n둘\\n셋\\n넷', '하나\\n둘\\n셋\\n넷다']) {
        await app.eval('chat', `{ const i = document.getElementById("input"); i.value = "${text}"; i.dispatchEvent(new Event("input", { bubbles: true })); }`);
        await frames(5);
        const x = await seen();
        assert.ok(!x.shown && x.end < 2, JSON.stringify(x));
      }
      await app.eval('chat', '{ const i = document.getElementById("input"); i.value = ""; i.dispatchEvent(new Event("input", { bubbles: true })); }');
      // 위로 굴려 읽는 동안에는 새 소식이 와도 그 자리다.
      await app.eval('chat', 'document.getElementById("flow").scrollTop = 40; dispatchEvent(new Event("redraw"))');
      assert.equal((await sees('굴린 뒤의 단추', (x) => x.shown)).at, 40);
      model.release();
      await until('쉼', () => !running());
      assert.equal((await seen()).at, 40);
      await size(800);
    });
    await step('창을 닫아도 돌고, 메뉴에서 멈춘다', async () => {
      const before = ended();
      model.replies.push({ text: '오래 걸리는 답', hold: true });
      await ask('오래 해 줘');
      await app.sees('chat', '오래 걸리는 답');
      app.close('chat');
      await sleep(500);
      assert.ok(running(), app.menu);
      app.pick('ChatStop');
      await until('멈춤', () => !running());
      assert.equal(ended(), before, '스스로 멈춘 것을 알렸다');
    });
    await step('창을 닫은 채 끝나면 알리고, 다시 열면 그대로 보인다', async () => {
      const before = ended();
      app.pick('Chat');
      model.replies.push({ text: '다 됐습니다', hold: true });
      await ask('이어서 해 줘');
      await app.sees('chat', '다 됐습니다');
      app.close('chat');
      await sleep(500);
      model.release();
      await until('알림', () => ended() === before + 1);
      app.pick('Chat');
      const text = await app.sees('chat', '다 됐습니다');
      assert.ok(text.includes('파일을 만들어 줘') && text.includes('오래 해 줘'), text);
    });
    // 대화 파일은 두 OS 모두 홈의 `.openmake/sessions/<폴더>/<id>.jsonl` 이다. 되돌리기의 기록은 그 옆의 `<id>.undo` 폴더에 있다.
    const elsewhere = '11111111-2222-4333-8444-555555555555';
    const sessions = path.join(home, '.openmake', 'sessions');
    const files = () => fs.readdirSync(sessions).flatMap((d) => fs.readdirSync(path.join(sessions, d)).filter((f) => f.endsWith('.jsonl')).map((f) => path.join(sessions, d, f)));
    const shows = (text) => see(app, 'chat', `document.body.innerText.includes(${JSON.stringify(text)})`);
    /** 엔진이 열어 둔 세션. 보는 탭과 다를 수 있다. */
    const live = async () => (await app.invoke('chat', 'chat_view', { since: 0 })).ok?.live?.id;
    /** 탭의 이름들과, 고른 탭의 이름. */
    const tabs = () => see(app, 'chat', 'JSON.stringify(tabs().map(name))');
    const at = () => see(app, 'chat', 'name(tabs().find((e) => e.getAttribute("aria-selected") === "true"))');
    const goTab = (title) => pressIt(app, 'chat', `탭 ${title}`, `tabs().find((e) => name(e).startsWith(${JSON.stringify(title)}))`);
    /** 지난 세션의 줄 — 단추이고, 제목으로 시작한다. */
    const row = (title) => `all("button").find((e) => e.getAttribute("role") !== "tab" && !e.hasAttribute("aria-label") && e.textContent.trim().startsWith(${JSON.stringify(title)}))`;
    const openPast = async (title) => {
      await press(app, 'chat', 'chat.ide.pastSessions');
      await pressIt(app, 'chat', `목록의 ${title}`, row(title));
    };
    const FIRST = '파일을 만들어 줘';
    const SECOND = '새로 해 줘';
    const MOVED = '다른 곳에서 시킨 일';
    const [first, ...more] = files();
    assert.ok(first && more.length === 0, `대화 파일이 하나가 아니다: ${files()}`);
    const firstId = path.basename(first, '.jsonl');
    await step('새 탭에서 보내면 새 세션이 열리고, 앞의 것은 열지 않고 읽다가 보낼 때 이어진다', async () => {
      await press(app, 'chat', 'chat.ide.newSession');
      await until('빈 탭', async () => await shows('다 됐습니다') === false);
      assert.equal(await live(), firstId, '탭을 여는 것만으로 앞의 세션을 닫았다');
      model.replies.push({ text: '새 세션의 답' });
      await ask(SECOND);
      await app.sees('chat', '새 세션의 답');
      await until('쉼', () => !running());
      assert.ok(!JSON.stringify(model.asked.at(-1)).includes(FIRST), '앞 세션의 글을 실었다');
      const second = await live();
      assert.notEqual(second, firstId);
      await until('탭 둘', async () => { const got = await tabs(); return got?.length === 2 && got[0].startsWith(FIRST) && got[1].startsWith(SECOND); });
      assert.ok((await at()).startsWith(SECOND));

      await press(app, 'chat', 'chat.ide.pastSessions');
      await until('지난 세션에 둘 다', () => see(app, 'chat', `!!${row(FIRST)} && !!${row(SECOND)}`));
      await plain('chat');
      await press(app, 'chat', 'chat.ide.pastSessions');

      await goTab(FIRST);
      await until('앞의 글', () => shows('다 됐습니다'));
      assert.equal(await live(), second, '보기만 했는데 열었다');
      model.replies.push({ text: '돌아와 답합니다' });
      await ask('돌아왔다');
      await app.sees('chat', '돌아와 답합니다');
      await until('쉼', () => !running());
      assert.equal(await live(), firstId);
      assert.ok(JSON.stringify(model.asked.at(-1)).includes(FIRST), '앞의 글이 실리지 않았다');

      // 같은 대화를 다른 연결에서 나눈 것으로 옮겨 적는다. 글도 하나 바꿔 어느 것이 열렸는지 안다.
      const was = fs.readFileSync(first, 'utf8');
      const moved = was.replaceAll(firstId, elsewhere).replaceAll(model.url, 'https://old.example.com/v1').replaceAll('돌아와 답합니다', '다른 곳의 답').replaceAll(FIRST, MOVED);
      assert.ok(moved.includes('old.example.com') && moved.includes('다른 곳의 답') && moved.includes(MOVED), '옮겨 적지 못했다');
      fs.writeFileSync(path.join(path.dirname(first), `${elsewhere}.jsonl`), moved, { mode: 0o600 });
    });
    await step('탭을 닫은 세션도 지난 세션에서 이어 열린다', async () => {
      const second = path.basename(files().find((f) => ![firstId, elsewhere].includes(path.basename(f, '.jsonl'))), '.jsonl');
      await pressIt(app, 'chat', `탭 ${SECOND} 의 닫기`, `all("button").find((e) => name(e) === ${JSON.stringify(SECOND)} + " " + ${words('chat.side.close')})`);
      await until('탭 하나', async () => (await tabs())?.length === 1);
      await openPast(SECOND);
      await until('앞의 글', () => shows('새 세션의 답'));
      model.replies.push({ text: '닫았던 세션의 답' });
      await ask('다시 왔다');
      await app.sees('chat', '닫았던 세션의 답');
      await until('쉼', () => !running());
      assert.equal(await live(), second);
      const sent = JSON.stringify(model.asked.at(-1));
      assert.ok(sent.includes(SECOND) && !sent.includes(FIRST), '그 세션의 글만 실리지 않았다');
    });
    await step('다른 곳과 나눈 대화는 보내기 전에 묻고, 허락하면 앞의 글과 함께 이어진다', async () => {
      const asked = model.asked.length;
      await openPast(MOVED);
      await until('앞의 글', () => shows('다른 곳의 답'));
      model.replies.push({ text: '이어서 답합니다' });
      await ask('이어서');
      const what = await app.sees('dialog', 'https://old.example.com/v1', FIRST_WINDOW_MS);
      assert.ok(what.includes(model.url), what);
      assert.equal(model.asked.length, asked, '묻기 전에 보냈다');
      // 묻는 창이 뒤에 가려져도 대화 창에서 부를 수 있다. 묻는 동안 그대로 있다.
      const offered = () => app.eval('chat', `[...document.querySelectorAll("#statusCard button")].some((b) => b.textContent === ${words('chat.showDialog')})`);
      await until('확인 창 보기', offered);
      await sleep(3000);
      assert.ok(await offered(), '묻는 동안 확인 창 보기가 사라졌다');
      await allow('이어 열림', () => model.asked.length > asked);
      await app.sees('chat', '이어서 답합니다');
      const sent = JSON.stringify(model.asked.at(-1));
      assert.ok(sent.includes(MOVED) && sent.includes('다른 곳의 답'), '앞의 글이 실리지 않았다');
      await until('쉼', () => !running());
    });
    await step('띄운 서버를 상태 줄이 말하고, 새 세션을 열면 껐다고 말하면서도 처음 화면이 보인다', async () => {
      const command = WIN ? 'ping -n 600 127.0.0.1' : 'sleep 600';
      model.replies.push({ call: ['server', { action: 'start', name: 'web', command }] }, { text: '서버를 띄웠습니다' });
      await ask('서버를 띄워 줘');
      await app.sees('dialog', command, FIRST_WINDOW_MS);
      const up = (want) => until(`서버 ${want}`, async () => (await see(app, 'chat', 'document.querySelector("#whereServers").textContent')).includes(want));
      await allow('띄움', () => shows('서버를 띄웠습니다'));
      await up('web');
      await until('쉼', () => !running());
      await app.invoke('chat', 'chat_new', {});
      await until('새 세션', () => shows('web'));
      await until('처음 화면', () => see(app, 'chat', '!!document.querySelector("#flow .brand") && document.querySelector("#flow").innerText.includes("web") && !document.querySelector("#whereServers").textContent'));
    });
    await step('도는 중에 종료해도 0 으로 끝난다', async () => {
      const held = model.held;
      model.replies.push({ text: '끝나지 않는 답', hold: true });
      await ask('하나 더');
      await until('도는 중', () => model.held > held && running());
      app.pick('Quit');
      assert.equal(await app.exited(20000), 0);
      assert.ok(!app.out.includes('panic'), app.out);
    });
    await step('다시 켜도 탭과 지난 세션이 남아 있고, 이어서 시킬 수 있다', async () => {
      app = launch(EXE, home, { OMK_SMOKE_RELEASES: releases.url });
      await until('메뉴', () => app.menu.includes('Chat'), FIRST_WINDOW_MS);
      app.pick('Chat');
      await until('남은 탭', async () => { const got = await tabs(); return [FIRST, SECOND, MOVED].every((x) => got?.some((y) => y.startsWith(x))); }, FIRST_WINDOW_MS);
      const asked = model.asked.length;
      await goTab(FIRST);
      await until('앞의 글', () => shows('돌아와 답합니다'));
      model.replies.push({ text: '다시 켠 뒤의 답' });
      await ask('다시 켰다');
      await app.sees('chat', '다시 켠 뒤의 답');
      assert.equal(model.asked.length, asked + 1);
      assert.ok(JSON.stringify(model.asked.at(-1)).includes(FIRST), '앞의 글이 실리지 않았다');
      assert.equal(await live(), firstId);
      await until('쉼', () => !running());
    });
    await step('지난 세션을 하나 지운다 — 확인 창이 묻고, 탭도 닫힌다. 열린 것은 까닭을 말한다', async () => {
      const before = files().length;
      await press(app, 'chat', 'chat.ide.pastSessions');
      const del = (title) => `all("#pastPop .pastDel").find((e) => name(e).startsWith(${JSON.stringify(title)}))`;
      await until('열린 세션의 까닭', () => see(app, 'chat', `(() => { const b = ${del(FIRST)}; if (!b) return false; if (!document.querySelector("#pastPop .pastLine>.note")) b.click(); return document.querySelector("#pastPop .pastLine>.note")?.textContent === ${words('chat.past.nowWhy')}; })()`));
      await pressIt(app, 'chat', '지우기', del(MOVED));
      const what = await app.sees('dialog', MOVED, FIRST_WINDOW_MS);
      assert.ok(what.includes(await see(app, 'chat', words('chat.delete.one'))), what);
      assert.equal(files().length, before, '묻기 전에 지웠다');
      await allow('지움', () => files().length === before - 1);
      assert.ok(!files().some((f) => f.includes(elsewhere)));
      await until('탭도 닫힘', async () => { const got = await tabs(); return got && !got.some((x) => x.startsWith(MOVED)) && got.some((x) => x.startsWith(FIRST)); });
      await until('지웠다는 말', () => see(app, 'chat', `document.querySelector("#pastPop .pastSaid")?.textContent.includes(${words(['chat.past.deleted', 1])})`));
      assert.equal(releases.asked.length, 1, '하루에 한 번보다 자주 물었다');
      app.pick('Quit');
      assert.equal(await app.exited(20000), 0);
    });
    await step('`/` 로 고르면 채우기만 하고, 보내면 채운 글을 접어 보이며, 바로 끝난 답 뒤에도 날마다의 확인을 묻는다', async () => {
      // 날마다의 확인은 아직 답하지 않은 사람에게만 묻는다. 그래서 집도 앱도 새것이다.
      const fresh = path.join(root, 'fresh');
      const commands = path.join(fresh, '.openmake', 'commands');
      fs.mkdirSync(commands, { recursive: true });
      fs.writeFileSync(path.join(commands, 'look.md'), `---\ndescription: 본다 ${BAD}\nagent: plan\n---\n${BAD} $1 을 살펴봐\n`);
      app = launch(EXE, fresh, { OMK_SMOKE_RELEASES: releases.url });
      await until('메뉴', () => app.menu.includes('Chat'), FIRST_WINDOW_MS);
      app.pick('Chat');
      await press(app, 'chat', 'chat.ide.findLocal');
      await press(app, 'connect', 'connect.have.address');
      await type(app, 'connect', 'connect.address', model.url);
      await press(app, 'connect', 'connect.test');
      await until('모델', () => see(app, 'connect', `[...(field(${words('connect.model')})?.options ?? [])].some((o) => o.value === ${JSON.stringify(MODEL)})`));
      await press(app, 'connect', 'connect.save');
      await app.sees('chat', `✓ ${MODEL}`, FIRST_WINDOW_MS);
      // 폴더를 고르면 세션이 열린다. 모델의 목록을 기다리게 해, 여는 사이에 이름을 친다.
      let letOpen;
      model.opens = new Promise((r) => { letOpen = r; });
      app.folder(work);
      const input = `field(${words('chat.ide.inputPh')})`;
      await until('입력 칸', () => see(app, 'chat', `!!${input}`), FIRST_WINDOW_MS);
      const asked = model.asked.length;
      const typed = () => see(app, 'chat', `${input}.value`);

      await type(app, 'chat', 'chat.ide.inputPh', '/lo');
      await until('여는 사이의 한 줄', () => has(app, 'chat', 'chat.called.before'));
      letOpen();
      await until('이름 하나', () => see(app, 'chat', `all("[role=option]").length === 1 && name(all("[role=option]")[0]).includes("/look")`));
      await plain('chat');
      await see(app, 'chat', `(${input}.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true })), true)`);
      await until('채움', async () => await typed() === '/look ');
      await sleep(300);
      assert.equal(model.asked.length, asked, '골랐는데 보냈다');

      model.replies.push({ text: '살펴봤습니다' });
      await ask('/look 대문');
      await app.sees('chat', '살펴봤습니다');
      assert.equal(model.asked.length, asked + 1);
      const sent = model.asked.at(-1);
      assert.ok(sent.messages.at(-1).content.includes(`${BAD} 대문 을 살펴봐`), JSON.stringify(sent.messages.at(-1)));
      assert.ok(!sent.tools.some((x) => x.function.name === 'edit'), '읽기만 하는 명령에 고치는 도구를 주었다');
      // 답이 화면이 칸을 비우는 것보다 먼저 끝난다. 그래도 첫 답 뒤에 묻는다.
      await until('날마다의 확인', () => has(app, 'dialog', 'update.daily.title'), FIRST_WINDOW_MS);
      await app.esc();

      const filled = `${BAD} 대문 을 살펴봐`;
      const shown = () => see(app, 'chat', `document.body.innerText.includes(${JSON.stringify(filled)})`);
      assert.equal(await shown(), false, '채운 글이 펴져 있다');
      await pressIt(app, 'chat', '채운 글 펴기', `all("button").find((e) => name(e).endsWith(${words('chat.called.unfold')}))`);
      await until('채운 글', shown);
      await plain('chat');
      await pressIt(app, 'chat', '채운 글 접기', `all("button").find((e) => name(e).endsWith(${words('chat.called.fold')}))`);
      await until('접힘', async () => await shown() === false);

      // 새 탭은 세션이 열리기 전이라 이름을 읽지 않는다. 그래도 첫 질문으로 부를 수 있고, 모르는 이름은 모델에 가지 않는다.
      await press(app, 'chat', 'chat.ide.newSession');
      await type(app, 'chat', 'chat.ide.inputPh', '/lo');
      await until('열기 전의 한 줄', () => has(app, 'chat', 'chat.called.before'));
      assert.equal(await see(app, 'chat', 'all("[role=option]").length'), 0, '앞 세션의 이름을 보였다');
      await ask('/없는이름');
      await until('모르는 이름', () => has(app, 'chat', ['chat.called.unknown', '/없는이름']));
      await until('쉼', () => !running());
      assert.equal(model.asked.length, asked + 1, '모르는 이름을 모델에 물었다');
    });
    await step('세션을 여는 사이에 친 `@` 는 열리면 파일 목록을 보인다', async () => {
      await press(app, 'chat', 'chat.ide.newSession');
      let letOpen;
      model.opens = new Promise((r) => { letOpen = r; });
      app.folder(work);
      const options = () => see(app, 'chat', 'all("[role=option]").length');
      await type(app, 'chat', 'chat.ide.inputPh', '@a.rs');
      await sleep(500);
      assert.equal(await options(), 0, '열리기 전에 목록을 보였다');
      letOpen();
      await until('파일 하나', () => see(app, 'chat', 'all("[role=option]").some((e) => name(e).includes("a.rs"))'));
    });
    ok = true;
  } finally {
    if (!ok) console.log(`--- 앱 출력 끝부분\n${app.log.slice(-40).join('\n')}\n창을 못 읽은 수 ${JSON.stringify(app.blind)}`);
    if (app.code === undefined) app.child.kill('SIGKILL');
    model.close();
    releases.close();
    await until('앱이 사라짐', () => app.code !== undefined, 5000).catch(() => {});
    // 웹뷰 도우미는 앱보다 늦게 끝나며 임시 홈에 더 쓸 수 있다.
    try {
      fs.rmSync(root, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
    } catch (e) {
      console.log(`임시 홈을 치우지 못했다(시험의 결과와 무관) — ${root}: ${e.code ?? e}`);
    }
  }
  console.log(`통과 ${passed.length}`);
  process.exit(0);
})().catch((e) => { console.error(e); process.exit(1); });
