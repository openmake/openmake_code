/**
 * 이 PC 의 대화 연기 시험 — OpenMake 서버 없이, 가짜 모델 서버에 진짜 앱을 붙여 "폴더 → 연결 → 질문 → 허락 → 답"을 돈다.
 *
 *   cargo build -p omk-app --features smoke
 *   node tools/app-smoke/chat.cjs <omk-app 실행 파일>
 *
 * 격리는 smoke.cjs 와 같다. OS 의 폴더 고르기 창과 알림은 보지 않는다 — 폴더는 표준 입력으로 넣고, 알림은 앱이 내라고 한 것까지만 안다.
 */
'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const http = require('node:http');
const os = require('node:os');
const path = require('node:path');
const { FIRST_WINDOW_MS, launch, sleep, until } = require('./lib.cjs');

const EXE = process.argv[2];
const MODEL = 'smoke-model';

/** 가짜 모델 서버 — 정해 둔 답을 차례로 준다. `hold` 면 `release` 까지 답을 끝내지 않는다. */
async function fakeModel() {
  const s = { asked: [], replies: [], auth: new Set(), held: 0, release: () => {} };
  const app = http.createServer((req, res) => {
    let body = '';
    req.on('data', (d) => { body += d; });
    req.on('end', async () => {
      s.auth.add(req.headers.authorization ?? null);
      if (req.method === 'GET' && req.url === '/v1/models') {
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

const type = (app, label, id, text) => app.eval(label, `(() => { const i = document.getElementById(${JSON.stringify(id)}); i.value = ${JSON.stringify(text)}; i.dispatchEvent(new Event("input")); return true; })()`);
/**
 * 사람이 누를 수 있게 되면 누른다 — 보이고, 막히지 않았을 때다. 화면의 스크립트는 `defer` 라 단추보다 늦게 온다. 접힌 칸 안의
 * 단추를 그 전에 누르면 받을 곳이 없어 사라진다.
 */
const press = (app, label, selector) => until(`${label} 의 ${selector}`, () => app.eval(label, `(() => { const b = document.querySelector(${JSON.stringify(selector)}); if (!b || b.disabled || !b.checkVisibility()) return false; b.click(); return true; })()`, 1000));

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
  const app = launch(EXE, home, {});
  const ask = async (text) => {
    await type(app, 'chat', 'input', text);
    await press(app, 'chat', '#send');
  };
  const running = () => app.menu.includes('ChatStop');
  const ended = () => app.out.split('\n').filter((l) => l === 'notify chat-end').length;
  /** 확인 창에서 허용한다. 보인 지 0.5초가 안 된 답은 버려지므로 될 때까지 누른다. */
  const allow = (what, done) => until(what, async () => {
    await app.eval('dialog', 'document.querySelector("footer button")?.click()', 1000);
    return done();
  });
  const side = () => app.eval('chat', 'document.getElementById("side").innerText');
  let ok = false;
  try {
    await step('연결이 없으면 폴더를 고른 뒤 연결 창이 뜬다', async () => {
      await until('메뉴', () => app.menu.includes('Chat'), FIRST_WINDOW_MS);
      app.folder(work);
      await until('연결 창', () => app.eval('connect', '!!document.querySelector("#testBtn")', 1000), FIRST_WINDOW_MS);
    });
    await step('주소를 넣어 보고 저장하면 그 폴더의 대화가 열린다', async () => {
      await press(app, 'connect', 'input[name="have"][value="address"]');
      await type(app, 'connect', 'address', model.url);
      await press(app, 'connect', '#testBtn');
      await until('모델', () => app.eval('connect', `[...document.querySelectorAll("#model option")].some((o) => o.value === ${JSON.stringify(MODEL)})`, 1000));
      await press(app, 'connect', '#save');
      await app.sees('chat', MODEL, FIRST_WINDOW_MS);
      assert.deepEqual([...model.auth], [null], '키를 넣지 않았는데 보냈다');
    });
    await step('파일을 바꾸기 전에 묻고, 허용하면 바꾸고 답한다', async () => {
      model.replies.push({ call: ['write', { path: 'made.txt', content: '하나\n둘\n' }] }, { text: '만들었습니다 <img src=x> 끝' });
      await ask('파일을 만들어 줘');
      await app.sees('dialog', 'made.txt', FIRST_WINDOW_MS);
      assert.ok(!fs.existsSync(path.join(work, 'made.txt')), '묻기 전에 만들었다');
      await allow('허용', () => fs.existsSync(path.join(work, 'made.txt')));
      const text = await app.sees('chat', '만들었습니다 <img src=x> 끝');
      assert.ok(text.includes('made.txt') && text.includes('+2'), text);
      assert.equal(await app.eval('chat', 'document.querySelectorAll("#blocks img").length'), 0, 'HTML 로 해석됐다');
      assert.equal(fs.readFileSync(path.join(work, 'made.txt'), 'utf8'), '하나\n둘\n');
      await until('쉼', () => !running());
    });
    await step('바뀐 파일을 보고, 되돌리고, 다시 한다', async () => {
      const made = path.join(work, 'made.txt');
      await press(app, 'chat', '#sideOpen');
      await press(app, 'chat', '#sideFiles button');
      assert.ok((await side()).includes('+ 하나'), await side());
      await press(app, 'chat', '#sideUndo');
      await app.sees('dialog', 'made.txt', FIRST_WINDOW_MS);
      assert.ok(fs.existsSync(made), '묻기 전에 되돌렸다');
      await allow('되돌림', () => !fs.existsSync(made));
      await press(app, 'chat', '#sideRedo');
      await app.sees('dialog', 'made.txt');
      await allow('다시 함', () => fs.existsSync(made));
      assert.equal(fs.readFileSync(made, 'utf8'), '하나\n둘\n');
      await until('다시 읽음', () => app.eval('chat', '!document.getElementById("sideUndo").disabled && document.querySelectorAll("#sideFiles > *").length === 1', 1000));
      await press(app, 'chat', '#sideClose');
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
      await press(app, 'chat', '#sideOpen');
      await until('이번 질문의 파일만', async () => {
        const text = await side();
        return text.includes('win.txt') && !text.includes('made.txt');
      });
      await press(app, 'chat', '#sideFiles button');
      const text = await side();
      assert.ok(text.includes('- 둘') && text.includes('+ 바꿈'), text);
      assert.equal(text.split('CRLF').length, 2, `줄 끝은 한 번만 말한다: ${text}`);
      await press(app, 'chat', '#sideUndo');
      await app.sees('dialog', 'win.txt', FIRST_WINDOW_MS);
      assert.equal(read(), now, '묻기 전에 되돌렸다');
      await allow('줄 끝까지 되돌림', () => read() === was);
      assert.ok(fs.existsSync(path.join(work, 'made.txt')), '앞의 질문이 만든 것까지 되돌렸다');
      await press(app, 'chat', '#sideRedo');
      await app.sees('dialog', 'win.txt');
      await allow('줄 끝까지 다시 함', () => read() === now);
      await press(app, 'chat', '#sideClose');
      await until('쉼', () => !running());
    });
    await step('폴더를 읽고, 답을 기다리는 동안과 묻는 동안에도 읽는다', async () => {
      const read = async (command, args) => {
        const got = await app.invoke('chat', command, args);
        assert.ok(got.ok?.accepted, `${command}: ${JSON.stringify(got)}`);
        return got.ok;
      };
      const look = async () => {
        const tree = await read('files_list', { folder: '' });
        assert.deepEqual(tree.entries, [{ name: 'src', dir: true }, { name: 'made.txt', dir: false }, { name: 'win.txt', dir: false }]);
        assert.equal(tree.hidden, 1, '`.env` 를 말하지 않았다');
        const page = await read('files_read', { path: 'src/a.rs', from: 2 });
        assert.deepEqual([page.state, page.total, page.from, page.more], ['text', 2, 2, false]);
        assert.ok(JSON.stringify(page.lines).includes('main'), JSON.stringify(page.lines));
        const found = await read('files_find', {});
        assert.deepEqual([...found.files].sort(), ['made.txt', 'src/a.rs', 'win.txt']);
        const closed = await app.invoke('chat', 'files_read', { path: '.env', from: 1 });
        assert.ok(closed.ok?.accepted === false && !JSON.stringify(closed).includes('smoke-secret'), JSON.stringify(closed));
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
      model.replies.push({ call: ['write', { path: 'asked.txt', content: 'x' }] }, { text: '물은 뒤의 답' });
      await ask('하나 더 만들어 줘');
      await app.sees('dialog', 'asked.txt', FIRST_WINDOW_MS);
      await look();
      await allow('물은 것을 만듦', () => fs.existsSync(path.join(work, 'asked.txt')));
      await app.sees('chat', '물은 뒤의 답');
      await until('쉼', () => !running());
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
      assert.ok(text.includes('파일을 만들어 줘') && text.includes('오래 걸리는 답'), text);
    });
    // 대화 파일은 두 OS 모두 홈의 `.openmake/sessions/<폴더>/<id>.jsonl` 이다. 되돌리기의 기록은 그 옆의 `<id>.undo` 폴더에 있다.
    const elsewhere = '11111111-2222-4333-8444-555555555555';
    const sessions = path.join(home, '.openmake', 'sessions');
    const files = () => fs.readdirSync(sessions).flatMap((d) => fs.readdirSync(path.join(sessions, d)).filter((f) => f.endsWith('.jsonl')).map((f) => path.join(sessions, d, f)));
    /** 쉬는 창에 그 글이 있는가(`not` 이면 없는가). 답하지 못한 창은 `null` 이라 어느 쪽도 아니다. */
    const shows = (text, not = '') => app.eval('chat', `!document.getElementById("input").disabled && ${not}document.getElementById("blocks").innerText.includes(${JSON.stringify(text)})`, 1000);
    /** 목록을 열어 그 대화를 누른다. 누를 수 없는 줄은 `disabled` 가 아니라 `aria-disabled` 다. */
    const openPast = async (id) => {
      await press(app, 'chat', '#pastOpen');
      await press(app, 'chat', `#pastRows [data-id="${id}"]:not([aria-disabled])`);
    };
    await step('새 대화를 열었다가 목록에서 앞의 것으로 돌아온다', async () => {
      const [file, ...more] = files();
      assert.ok(file && more.length === 0, `대화 파일이 하나가 아니다: ${files()}`);
      await press(app, 'chat', '#new');
      await until('빈 대화', () => shows('다 됐습니다', '!'));
      await openPast(path.basename(file, '.jsonl'));
      await until('앞의 글', () => shows('다 됐습니다'));
      // 묻기 전에도 앞의 글이 쓴 만큼 보인다. 문구는 앱의 언어를 따르므로 수만 본다.
      await until('쓴 양', () => app.eval('chat', '/[1-9][0-9]*%/.test(document.getElementById("head").innerText)', 1000));

      // 같은 대화를 다른 연결에서 나눈 것으로 옮겨 적는다. 글도 하나 바꿔 어느 것이 열렸는지 안다.
      const was = fs.readFileSync(file, 'utf8');
      const moved = was.replaceAll(path.basename(file, '.jsonl'), elsewhere).replaceAll(model.url, 'https://old.example.com/v1').replaceAll('다 됐습니다', '다른 곳의 답');
      assert.ok(moved.includes('old.example.com') && moved.includes('다른 곳의 답'), '옮겨 적지 못했다');
      fs.writeFileSync(path.join(path.dirname(file), `${elsewhere}.jsonl`), moved, { mode: 0o600 });
    });
    await step('다른 곳과 나눈 대화는 묻고, 허락하면 앞의 글과 함께 이어진다', async () => {
      const asked = model.asked.length;
      await openPast(elsewhere);
      const what = await app.sees('dialog', 'https://old.example.com/v1', FIRST_WINDOW_MS);
      assert.ok(what.includes(model.url), what);
      assert.notEqual(await shows('다른 곳의 답'), true, '묻기 전에 열었다');
      await allow('이어 열림', () => shows('다른 곳의 답'));
      assert.equal(model.asked.length, asked, '묻지 않았는데 보냈다');
      model.replies.push({ text: '이어서 답합니다' });
      await ask('이어서');
      await app.sees('chat', '이어서 답합니다');
      const sent = JSON.stringify(model.asked.at(-1));
      assert.ok(sent.includes('파일을 만들어 줘') && sent.includes('다른 곳의 답'), '앞의 글이 실리지 않았다');
      await until('쉼', () => !running());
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
    ok = true;
  } finally {
    if (!ok) console.log(`--- 앱 출력 끝부분\n${app.log.slice(-40).join('\n')}\n창을 못 읽은 수 ${JSON.stringify(app.blind)}`);
    if (app.code === undefined) app.child.kill('SIGKILL');
    model.close();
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
