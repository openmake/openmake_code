// 앱의 대화 창(crates/omk-app/ui)을 시험용 엔진(app-chat-sim.js)에 붙여 눌러 본다. 모양은 보지 않는다 — 그것은 연기 시험과 사람의 눈이 본다.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import test from 'node:test';
import vm from 'node:vm';

import { documentOf } from './app-chat-dom.mjs';

const read = (f) => fs.readFileSync(new URL(f, import.meta.url), 'utf8');
const UI = '../crates/omk-app/ui/';
const HTML = read(`${UI}chat.html`);
const SCRIPTS = [...HTML.matchAll(/<script src="([\w.]+)"/g)].map((m) => m[1]);
const TABLE = Object.fromEntries(['Localizable', 'Extra'].flatMap((f) => [...read(`../crates/omk-app-core/l10n/ko.lproj/${f}.strings`)
  .matchAll(/^"([^"]+)" = "((?:[^"\\]|\\.)*)";$/gm)].map((m) => [m[1], m[2].replace(/\\(.)/g, '$1')])));

async function until(what, f, ms = 5000) {
  for (const end = Date.now() + ms; Date.now() < end; await new Promise((r) => setTimeout(r, 5))) {
    const v = f();
    if (v) return v;
  }
  throw new Error(`기다리다 끝남: ${what}`);
}

/** 창 하나. `how` 는 시험용 엔진의 모습(`location.search`), `kept` 는 앞의 창이 남긴 것, `now` 는 지금 때. */
async function open(t, how = '', kept = {}, now = 0) {
  const document = documentOf(HTML);
  const on = {};
  const timers = [];
  const seen = [];
  // 날짜를 보는 시험만 시계를 옮긴다.
  const ahead = now ? now - Date.now() : 0;
  const Clock = class extends Date { constructor(...a) { if (a.length) super(...a); else super(Date.now() + ahead); } };
  const context = {
    Date: Clock,
    document, URLSearchParams, Event, TABLE, console,
    location: { search: `?${how}&slow=0.02&start=1` },
    innerWidth: 1280, innerHeight: 800,
    setTimeout, clearTimeout,
    setInterval: (f, ms) => { const id = setInterval(f, ms); timers.push(id); return id; },
    clearInterval,
    addEventListener: (type, f) => { (on[type] ??= []).push(f); },
    dispatchEvent: (e) => (on[e.type] ?? []).forEach((f) => f(e)),
    localStorage: { getItem: (k) => kept[k] ?? null, setItem: (k, v) => { kept[k] = v; } },
    ResizeObserver: class { constructor(f) { seen.push(f); } observe() {} },
    getComputedStyle: () => ({ marginTop: '20px', marginBottom: '15px' }),
    CSS: { escape: (s) => s.replace(/["\\]/g, '\\$&') },
  };
  context.window = context;
  vm.createContext(context);
  // 여는 것은 끝없이 기다리므로, 시험이 끝나면 그만두게 한다.
  t.after(() => { timers.forEach(clearInterval); vm.runInContext('S.liveState = "none"; S.openSeen = true;', context); });
  vm.runInContext(read('app-chat-sim.js'), context);
  for (const f of SCRIPTS) vm.runInContext(read(UI + f), context, { filename: f });
  document.on.DOMContentLoaded.forEach((f) => f());
  const $ = (s) => document.querySelector(s);
  const c = {
    $, document, kept,
    all: (s) => document.querySelectorAll(s),
    E: context.SIM.E,
    SIM: context.SIM,
    text: (s) => $(s)?.textContent ?? '',
    run: (code) => vm.runInContext(code, context),
    resized: (box) => seen.forEach((f) => f([{ target: box }])),
    /** 그 뒤로 부른 명령. */
    called: (name) => context.SIM.calls.filter(([n]) => n === name).map(([, a]) => a ?? {}),
    type: (text) => { const i = $('#input'); i.value = text; i.selectionStart = text.length; i.fire('input'); },
    key: (key, more = {}) => (more.on ?? document.activeElement ?? $('#input')).fire('keydown', { key, keyCode: 0, ...more }),
    button: (label, under = 'body') => $(under).querySelectorAll('button').find((b) => b.textContent === label),
    // 단추는 멈추기에서 바뀐 바로 뒤의 누름을 버리므로 Enter 로 보낸다.
    ask: (text) => { c.type(text); c.key('Enter', { on: $('#input') }); },
    ended: (how) => until(`${how} 로 끝남`, () => c.E.state === 'idle' && c.E.ended === how && $('#statusCard').dataset.st),
    past: async (title) => {
      $('#pastBtn').click();
      (await until(title, () => c.all('#pastPop .pastRow').find((r) => r.textContent.includes(title)))).click();
    },
  };
  await until('첫 화면', () => $('#send') && (!how.includes('start=') ? c.E.state === 'idle' && c.run('S.liveState') === 'idle' : true));
  return c;
}

test('새 탭에서 보내면 새 세션이 다 열린 다음에만, 그 세션으로 보낸다', async (t) => {
  const c = await open(t);
  c.ask('하나 짧게');
  await c.ended('done');
  const first = c.E.id;
  $new(c).click();
  assert.equal(c.called('chat_new').length, 0, '탭을 여는 것만으로 앞의 세션을 닫았다');
  c.ask('둘 짧게');
  await until('새 세션', () => c.called('chat_new').length === 1);
  assert.equal(c.called('chat_send').length, 1, '열리기 전에 보냈다');
  assert.equal(c.$('#input').value, '둘 짧게', '보내기 전에 글을 지웠다');
  await until('보냄', () => c.called('chat_send').length === 2);
  assert.notEqual(c.E.id, first);
  assert.equal(c.E.blocks[0].text, '둘 짧게');
  await until('칸이 빔', () => c.$('#input').value === '');
  await c.ended('done');
  assert.equal(c.all('#tabs .tab').length, 2);
});

test('다른 세션이 일하면 막고, 쓴 글을 남긴다', async (t) => {
  const c = await open(t);
  c.ask('허락 하나');
  await until('묻는 중', () => c.E.state === 'asking');
  $new(c).click();
  c.type('다음에 할 일');
  c.key('Enter', { on: c.$('#input') });
  c.$('#send').click();
  assert.equal(c.called('chat_send').length, 1);
  assert.equal(c.called('chat_new').length, 0);
  assert.equal(c.$('.blocked').hidden, false);
  assert.ok(c.$('#send').disabled);
  assert.equal(c.$('#input').value, '다음에 할 일');
  // 카드의 단추로 보내면 막힌 까닭을 한 번 더 말한다.
  c.run('sendText(S.draft)');
  assert.notEqual(c.text('#reject'), '');
  assert.equal(c.called('chat_send').length, 1);
  c.SIM.answer(true);
  await until('끝남', () => c.E.state === 'idle');
  await until('풀림', () => c.$('.blocked').hidden && !c.$('#send').disabled);
  await until('막혔다는 말이 사라짐', () => c.text('#reject') === '');
  assert.equal(c.$('#input').value, '다음에 할 일');
});

test('여는 데 실패하면 까닭을 말하고 글이 남는다', async (t) => {
  const c = await open(t, 'openfail=1&start=');
  c.ask('만들어 줘');
  await until('까닭', () => c.text('#reject').includes('모델 서버가 답하지 않습니다.'));
  assert.equal(c.$('#input').value, '만들어 줘');
  assert.equal(c.called('chat_send').length, 0);
});

test('지난 세션을 이어 열지 못하면 기다리지 않고 받은 까닭을 인용한다', async (t) => {
  const c = await open(t, 'refuse=1');
  await c.past('할 일 목록 정렬');
  await until('읽음', () => c.text('#statusCard').includes('정렬 기준을 고정했습니다.'));
  c.ask('이어서');
  const given = await until('까닭', () => c.$('#reject .given'), 4000);
  assert.equal(given.textContent, '폴더가 없습니다');
  assert.equal(c.$('#input').value, '이어서');
  assert.equal(c.called('chat_send').length, 0);
});

test('이어 여는 것을 묻는 동안 앞 세션의 것이 그 탭에 보이지 않는다', async (t) => {
  const c = await open(t, 'ask=1');
  c.ask('앞의 일 짧게');
  await c.ended('done');
  const first = c.E.id;
  await c.past('할 일 목록 정렬');
  await until('읽음', () => c.text('#statusCard').includes('정렬 기준을 고정했습니다.'));
  c.ask('이어서 짧게');
  await until('묻는 중', () => c.button(TABLE['chat.showDialog'], '#statusCard'));
  assert.equal(c.E.id, first);
  assert.ok(c.text('#statusCard').includes(TABLE['chat.state.opening']));
  assert.ok(!c.text('#flow').includes('앞의 일 짧게') && c.text('#flow').includes('할 일 목록 정렬'));
  c.button(TABLE['chat.ide.wholeSession'], '#right').click();
  await until('제 것', () => c.called('chat_changed').at(-1).session === 'sort');
  assert.ok(!c.button(TABLE['chat.ide.undoFiles'].replace('%ld', 2)), '앞 세션의 되돌리기가 보인다');
  // 다른 탭에서는 왜 보낼 수 없는지 말한다.
  c.all('#tabs .tab .tt')[0].click();
  await until('까닭', () => !c.$('.blocked').hidden && c.text('.blocked').includes('할 일 목록 정렬'));
  assert.ok(c.$('#send').disabled && c.button(TABLE['chat.showDialog'], '.blocked'));
  c.SIM.answer(true);
  await until('보냄', () => c.called('chat_send').length === 2);
  assert.equal(c.called('chat_send')[1].session, 'sort');
  await until('쉼', () => c.E.state === 'idle');
});

test('폴더를 고르기 전에 쓴 글은 세션이 열린 뒤에도 칸에 남고, 저절로 보내지 않는다', async (t) => {
  const c = await open(t, 'setup=none&start=');
  c.type('로그인 고쳐 줘');
  c.key('Enter', { on: c.$('#input') });
  await until('모델', () => c.text('#reject') === TABLE['chat.ide.needModel']);
  c.run('invoke("chat_open_connect")');
  await until('둘째', () => c.$('body').dataset.first === '1');
  c.key('Enter', { on: c.$('#input') });
  await until('폴더', () => c.text('#reject') === TABLE['chat.ide.needFolder']);
  assert.equal(c.called('chat_new').length, 0);
  c.run('invoke("chat_pick_folder")');
  await until('열림', () => c.E.id && c.run('S.viewing') === c.E.id);
  assert.equal(c.$('#input').value, '로그인 고쳐 줘');
  assert.equal(c.called('chat_send').length, 0);
  assert.equal(c.all('#tabs .tab').length, 1);
});

test('여는 동안 묻는 창이 오래 떠 있어도 기다렸다가 보낸다', async (t) => {
  const c = await open(t, 'waits=1&start=');
  // 여는 동안의 기다림(0.1초씩)을 짧게 하여 1분을 넘긴다.
  c.run('{ const slow = setTimeout; setTimeout = (f, ms) => slow(f, ms === 100 ? 1 : ms); }');
  c.ask('만들어 줘 짧게');
  await until('묻는 중', () => c.button(TABLE['chat.showDialog'], '#statusCard'));
  await new Promise((r) => setTimeout(r, 1500));
  assert.equal(c.text('#reject'), '');
  assert.ok(c.$('#stop'), '여는 것을 멈출 수 없다');
  c.SIM.answer(true);
  await until('보냄', () => c.called('chat_send').length === 1);
  await until('칸이 빔', () => c.$('#input').value === '');
  await c.ended('done');
});

test('에이전트의 글은 이름을 단 칸에 있고, 앱의 제목은 그 밖에 하나뿐이다', async (t) => {
  const c = await open(t);
  c.ask('길게 해 줘');
  await c.ended('done');
  const said = c.$('#statusCard .said');
  assert.equal(said.children[0].textContent, TABLE['chat.ide.agentSaid']);
  assert.ok(said.querySelector('h2'), '답에 제목이 없다');
  assert.equal(c.all('#statusCard h2').filter((h) => !h.closest('.said')).length, 1);
  c.ask('다음 짧게');
  await until('다음', () => c.E.blocks.filter((b) => b.kind === 'question').length === 2);
  await c.ended('done');
  c.$('#flow .groupHead').click();
  await until('앞 일', () => c.$('#flow .said .who'));
  const css = read(UI + 'chat.css');
  assert.ok(!/#statusCard(\[[^\]]*\])? h[1-6]/.test(css), '앱의 제목 꾸밈이 답에도 걸린다');
});

test('명령 전체가 정해 둔 꼴일 때만 쉬운 말을 붙인다', async (t) => {
  const c = await open(t);
  const easy = (shown) => c.run(`easyOf(${JSON.stringify({ op: 'cmd', state: 'done', shown })})`);
  for (const s of ['npm test', 'npm run typecheck', 'npm run build', 'cargo test', 'cargo clippy', 'cargo fmt', 'pytest', 'go test ./...', 'git status', 'git diff']) assert.ok(easy(s), s);
  for (const s of ['rm -rf test', 'echo build', 'true # lint', 'npm test && rm -rf x', 'npm test; ls', 'npm test\nrm x', 'npm test | sh', 'npm run build --prefix ../x', 'git diff > x', ' npm test', 'NPM TEST', 'go test xxxxx']) assert.equal(easy(s), '', s);
});

test('멈추려고 누르는 사이에 일이 끝나도 쓰던 글을 보내지 않는다', async (t) => {
  const c = await open(t);
  c.ask('하나 짧게');
  await until('도는 중', () => c.$('#stop'));
  c.type('쓰다 만 글');
  await until('끝남', () => c.$('#send'), 8000);
  c.$('#send').click();
  assert.equal(c.called('chat_send').length, 1);
  assert.equal(c.$('#input').value, '쓰다 만 글');
  await new Promise((r) => setTimeout(r, 700));
  c.$('#send').click();
  await until('보냄', () => c.called('chat_send').length === 2);
  await c.ended('done');
});

test('저절로 끝난 세션은 그 탭에 남고, 다시 시도는 그 세션을 이어서 연다', async (t) => {
  const c = await open(t);
  c.ask('첫째 짧게');
  await c.ended('done');
  const id = c.E.id;
  c.SIM.die();
  await until('까닭', () => c.text('#statusCard').includes('세션이 끝났습니다.'));
  assert.equal(c.run('S.viewing'), id);
  c.button(TABLE['chat.ide.newSession'], '#statusCard').click();
  await until('새 탭', () => c.run('S.viewing') === null);
  assert.ok(!c.text('#statusCard').includes('세션이 끝났습니다.') && !c.text('#flow').includes('첫째 짧게'));
  c.all('#tabs .tab .tt')[0].click();
  await until('다시', () => c.button(TABLE['chat.ide.retry'], '#statusCard'));
  c.button(TABLE['chat.ide.retry'], '#statusCard').click();
  await until('보냄', () => c.called('chat_send').length === 2);
  assert.equal(c.called('chat_new').length, 0);
  assert.equal(c.called('chat_send')[1].session, id);
  await c.ended('done');
  assert.ok(!c.text('#statusCard').includes('세션이 끝났습니다.'));
});

test('거절은 그 세션의 탭에만 있고, 다른 탭의 실패와 멈춤에 표가 붙는다', async (t) => {
  const c = await open(t);
  c.ask('첫째 오류');
  $new(c).click();
  await until('실패', () => c.E.ended === 'failed');
  await until('표', () => c.$('#tabs .tab .st.fail'));
  c.run('S.reject = "까닭"; renderComposer()');
  c.all('#tabs .tab .tt')[0].click();
  assert.equal(c.text('#reject'), '');
  assert.ok(!c.$('#tabs .tab .st.fail'));
  c.all('#tabs .tab .tt')[1].click();
  assert.equal(c.text('#reject'), '까닭');
  c.all('#tabs .tab .tt')[0].click();
  c.ask('둘째 길게');
  await until('도는 중', () => c.E.state === 'running');
  await until('막힘', () => c.$('#whereFolder .pop').querySelector('button').disabled && c.text('#whereFolder').includes(TABLE['chat.ide.folderBusy']));
  c.all('#tabs .tab .tt')[1].click();
  c.run('stop()');
  await until('멈춤', () => c.$('#tabs .tab .st.stop'));
  // 앱이 거절한 질문은 끝난 답도 실패도 아니므로 표가 없다.
  c.all('#tabs .tab .tt')[0].click();
  c.ask('/없음');
  await until('도는 중', () => c.run('S.liveState') === 'running');
  c.all('#tabs .tab .tt')[1].click();
  await until('거절', () => c.run('S.liveEnded') === 'refused' && c.run('S.liveState') === 'idle');
  assert.equal(c.text('#tabs .tab .st'), '');
});

test('파일의 @ 는 글의 처음이나 빈칸 뒤에서, 열린 세션을 볼 때만 뜬다', async (t) => {
  const c = await open(t);
  await until('열림', () => c.E.id && c.run('S.viewing') === c.E.id);
  const shown = () => !!c.$('.atList') && !c.$('.atList').hidden;
  c.type('메일은 name@sess');
  await new Promise((r) => setTimeout(r, 60));
  assert.ok(!shown());
  c.type('고쳐 줘 @sess');
  await until('목록', shown);
  c.key('Enter', { on: c.$('#input') });
  assert.equal(c.$('#input').value, '고쳐 줘 @src/auth/session.ts ');
  assert.equal(c.$('#input').selectionStart, c.$('#input').value.length, '고른 뒤 커서가 글의 끝이 아니다');
  $new(c).click();
  c.type('@sess');
  await new Promise((r) => setTimeout(r, 60));
  assert.ok(!shown());
});

/** 고르는 목록에 보이는 이름들. 목록이 없으면 `null`. */
const names = (c) => (c.$('.atList') && !c.$('.atList').hidden ? c.all('.atList .called .nm').map((e) => e.textContent) : null);
/** 고를 것 없이 뜬 한 줄. */
const none = (c) => (c.$('.atList')?.hidden === false && c.$('.atList .none')?.textContent) || '';

test('첫 글자로 / 를 치면 이름을 고르고, 골라도 보내지 않는다', async (t) => {
  const c = await open(t);
  const input = c.$('#input');
  c.type('/');
  assert.deepEqual(names(c), ['/review', '/git:commit', '/deep']);
  const rows = c.all('.atList .called');
  const said = (key) => TABLE[`chat.called.${key}`];
  assert.equal(rows[0].textContent, `/review 바뀐 코드를 본다 <b>굵게</b> ${said('command')} ${said('from.mine')} ${said('readOnly')}`);
  assert.equal(rows[1].textContent, `/git:commit 커밋 글을 쓴다 ${said('command')} ${said('from.folder')}`);
  assert.equal(rows[2].textContent, `/deep 깊이 찾는다 ${said('skill')} ${said('from.bundle')} ${said('direct')}`);
  assert.deepEqual(['role', 'aria-expanded', 'aria-controls'].map((k) => input.getAttribute(k)), ['combobox', 'true', 'atList']);
  c.key('ArrowDown', { on: input }); c.key('ArrowDown', { on: input }); c.key('ArrowDown', { on: input });
  assert.equal(input.getAttribute('aria-activedescendant'), rows[2].id);
  // 앞이 맞는 것이 먼저다. 크기는 가리지 않는다.
  c.type('/E');
  assert.deepEqual(names(c), ['/review', '/deep']);
  c.type('/de');
  assert.deepEqual(names(c), ['/deep']);
  // 조합 중의 Enter 는 고르는 것이 아니다.
  c.key('Enter', { on: input, isComposing: true });
  assert.equal(input.value, '/de');
  c.key('Enter', { on: input });
  assert.equal(input.value, '/deep ');
  assert.equal(input.selectionStart, 6);
  assert.equal(names(c), null);
  assert.equal(input.getAttribute('role'), null);
  // 낱말의 가운데에서 골라도 낱말을 통째로 바꾸고 뒤의 글은 둔다.
  input.value = '/rev 대문'; input.selectionStart = 2; input.fire('input');
  c.all('.atList .called')[0].click();
  assert.equal(input.value, '/review 대문');
  assert.equal(c.called('chat_send').length, 0, '골랐는데 보냈다');
  c.key('Enter', { on: input });
  await until('보냄', () => c.called('chat_send').length === 1);
  assert.equal(c.called('chat_send')[0].text, '/review 대문');
  await c.ended('done');
});

test('/ 목록은 경로와 글의 가운데에서는 뜨지 않고, Esc 로 닫는다', async (t) => {
  const c = await open(t);
  for (const text of ['/etc/hosts', '/tmp/', '고쳐 /re', '/review 대문', ' /re']) {
    c.type(text);
    assert.equal(names(c), null, text);
  }
  // 경로의 첫 낱말에 커서가 있어도 같다.
  const input = c.$('#input');
  input.value = '/re/hosts'; input.selectionStart = 3; input.fire('input');
  assert.equal(names(c), null);
  c.type('/re');
  assert.deepEqual(names(c), ['/review']);
  c.key('Escape', { on: c.$('#input') });
  assert.equal(names(c), null);
  // 닫은 뒤의 Enter 는 보내기다. 맞는 이름이 없을 때도 같다.
  c.type('/없음');
  assert.equal(none(c), TABLE['chat.called.noMatch']);
  assert.equal(c.$('#input').getAttribute('role'), null, '고를 것이 없는데 고르는 칸이라고 했다');
  c.key('ArrowDown', { on: c.$('#input') });
  c.key('Enter', { on: c.$('#input') });
  await until('보냄', () => c.called('chat_send').length === 1);
  await until('거절', () => c.E.state === 'idle' && c.E.ended === 'refused' && c.$('#live').textContent.includes('모르는 이름입니다: /없음'));
  assert.equal(none(c), '');
  assert.ok(c.$('#statusCard').hidden, '거절을 끝난 답이나 오류로 보였다');
  assert.equal(c.$('#flow .errorBox'), null);
  assert.match(c.$('#flow .note').textContent, /모르는 이름입니다/);
});

test('세션이 열리기 전에는 이름을 보이지 않고 한 줄로 말하며, 첫 질문으로 부를 수 있다', async (t) => {
  const c = await open(t);
  c.type('/');
  assert.equal(names(c).length, 3);
  c.type('');
  $new(c).click();
  c.type('/re');
  assert.deepEqual([names(c), none(c)], [[], TABLE['chat.called.before']], '앞 세션의 이름을 보였다');
  c.type('/review 대문');
  c.key('Enter', { on: c.$('#input') });
  await until('보냄', () => c.called('chat_send').length === 1);
  await c.ended('done');
  c.type('/re');
  assert.deepEqual(names(c), ['/review']);
});

test('이름을 치는 사이에 세션이 열리면 목록이 따라 뜬다', async (t) => {
  const c = await open(t, 'start=');
  const typed = (text) => { c.type(text); assert.deepEqual([names(c), none(c)], [[], TABLE['chat.called.before']]); };
  typed('/re');
  c.SIM.start();
  await until('이름', () => names(c)?.length);
  assert.deepEqual([names(c), none(c), c.$('#input').value], [['/review'], '', '/re']);
  c.key('Enter', { on: c.$('#input') });
  assert.equal(c.$('#input').value, '/review ');
  assert.equal(c.called('chat_send').length, 0);

  // 닫아 둔 목록은 세션이 열려도 다시 뜨지 않는다.
  const d = await open(t, 'start=');
  d.type('/re');
  d.key('Escape', { on: d.$('#input') });
  d.SIM.start();
  await until('열림', () => d.run('!!S.liveHead'));
  assert.equal(names(d), null);
});

test('@ 를 치는 사이에 세션이 열리면 파일 목록이 따라 뜬다', async (t) => {
  const shown = (c) => !!c.$('.atList') && !c.$('.atList').hidden;
  const settle = () => new Promise((r) => setTimeout(r, 60));
  const opened = async (text, before = () => {}) => {
    const c = await open(t, 'start=');
    c.type(text);
    await settle();
    assert.equal(shown(c), false, '열리기 전에 목록이 떴다');
    before(c);
    c.SIM.start();
    await until('열림', () => c.run('!!S.liveHead'));
    await settle();
    return c;
  };
  const c = await opened('고쳐 줘 @sess');
  assert.equal(shown(c), true);
  assert.equal(c.$('#input').value, '고쳐 줘 @sess');
  c.key('Enter', { on: c.$('#input') });
  assert.equal(c.$('#input').value, '고쳐 줘 @src/auth/session.ts ');
  assert.equal(c.called('chat_send').length, 0);

  // 메일 주소의 @ 는 파일이 아니다. 닫아 둔 목록과 지운 글의 목록은 세션이 열려도 뜨지 않는다.
  for (const [text, before] of [
    ['메일은 name@example.com'],
    ['고쳐 줘 @sess', (e) => e.key('Escape', { on: e.$('#input') })],
    ['고쳐 줘 @sess', (e) => e.type('고쳐 줘')],
  ]) {
    const d = await opened(text, before);
    assert.equal(shown(d), false, text);
    assert.equal(d.called('files_find').length, 0, text);
  }
});

test('저장하지 못하는 세션에서도 @ 목록은 한 번만 뜨고, 고르던 자리를 지킨다', async (t) => {
  const c = await open(t, 'noid=1&start=');
  c.type('고쳐 줘 @src');
  c.SIM.start();
  await until('목록', () => c.all('.atList button').length === 2);
  c.key('ArrowDown', { on: c.$('#input') });
  const at = () => c.all('.atList button').findIndex((b) => b.getAttribute('aria-selected') === 'true');
  assert.equal(at(), 1);
  // 화면은 세션의 머리말을 받을 때마다 새로 만든다.
  c.run('S.liveHead = { ...S.liveHead }; renderComposer()');
  await new Promise((r) => setTimeout(r, 60));
  assert.equal(at(), 1);
  assert.equal(c.called('files_find').length, 1);
});

test('첫 질문의 끝이 @글 이어도, 보내며 세션이 열릴 때 빈 칸에 목록이 뜨지 않는다', async (t) => {
  const c = await open(t, 'start=');
  c.type('고쳐 줘 @sess');
  c.key('Enter', { on: c.$('#input') });
  await until('보냄', () => c.called('chat_send').length === 1);
  await until('비움', () => c.$('#input').value === '');
  await new Promise((r) => setTimeout(r, 60));
  assert.ok(!c.$('.atList') || c.$('.atList').hidden);
  assert.equal(c.called('files_find').length, 0);
  await c.ended('done');
});

test('채운 글은 접혀 있고, 펴면 글자 그대로 보인다', async (t) => {
  const c = await open(t);
  c.ask('/review 대문');
  await c.ended('done');
  const fold = () => c.$('#flow .calledFold');
  assert.ok(c.text('#flow .asked').includes('/review 대문'));
  assert.equal(fold().getAttribute('aria-expanded'), 'false');
  assert.ok(!c.$('#flow .calledFilled'));
  fold().focus();
  fold().click();
  assert.equal(c.text('#flow .calledFilled'), '<img src=x onerror="window.__hit=1"> 을 살펴봐');
  assert.equal(c.all('#flow img').length, 0);
  assert.equal(fold().getAttribute('aria-expanded'), 'true');
  assert.ok(c.document.activeElement === fold(), '펴고 나니 초점이 사라졌다');
  // 다시 그려도 편 채로 있다.
  c.run('renderAll()');
  assert.ok(c.$('#flow .calledFilled'));
  fold().click();
  assert.ok(!c.$('#flow .calledFilled'));
  assert.ok(!c.$('#flow .calledSkill'));

  c.ask('/deep 자료');
  await until('스킬', () => c.$('#flow .calledSkill'));
  assert.ok(c.text('#flow .calledSkill').endsWith(TABLE['chat.called.skillCalled'].replace('%@', 'deep')));
  await c.ended('done');
  // 보통 질문에는 아무것도 붙지 않는다.
  c.ask('그냥 짧게');
  await c.ended('done');
  assert.equal(c.all('#flow .calledFold').length, 0);
});

test('도구 창은 직접 부를 때만 되는 스킬도 그렇다고 적어 보인다', async (t) => {
  const c = await open(t);
  c.$('#whereTools button').click();
  const pop = await until('도구 창', () => c.$('.toolsPop'));
  assert.ok(pop.textContent.includes(`deep ${TABLE['chat.called.direct']} · release-note`), pop.textContent);
});

test('보내는 중인 글은 쓰는 중으로 알리지 않는다', async (t) => {
  const c = await open(t);
  const told = () => c.called('chat_view').at(-1).writing;
  c.type('하나 짧게');
  await until('쓰는 중', told);
  // 답이 화면이 칸을 비우는 것보다 먼저 온다.
  const { api } = c.SIM;
  const send = api.chat_send;
  let go;
  api.chat_send = async (a) => { const got = send(a); await new Promise((r) => { go = r; }); return got; };
  c.key('Enter', { on: c.$('#input') });
  await until('보냄', () => go);
  const before = c.called('chat_view').length;
  await until('다시 봄', () => c.called('chat_view').length > before + 1);
  assert.equal(c.$('#input').value, '하나 짧게', '받아들이기 전에 지웠다');
  assert.equal(told(), false, '보낸 글을 쓰는 중이라고 했다');
  // 그사이 고쳐 쓴 글은 쓰는 중이다.
  c.type('하나 짧게 더');
  await until('더 씀', told);
  go();
  await c.ended('done');
  await until('보낸 뒤', () => !c.run('S.sending'));
  assert.equal(c.$('#input').value, '하나 짧게 더');
  assert.ok(await until('여전히 쓰는 중', told));
  // 같은 글을 다시 쳐도 쓰는 중이다.
  c.type('');
  await until('비움', () => told() === false);
  c.type('하나 짧게');
  await until('같은 글', told);
});

test('띄워 둔 서버가 있으면 다른 세션에 보내기 전에 꺼진다고 말하고, 막지는 않는다', async (t) => {
  const c = await open(t);
  c.ask('첫째 짧게');
  await c.ended('done');
  const up = async (names) => {
    c.E.servers = names;
    c.run('dispatchEvent(new Event("redraw"))');
    await until('서버', () => c.run('serversUp().length') === names.length);
    c.type('둘째 짧게');
  };
  $new(c).click();
  await up(['web']);
  assert.equal(c.text('.blocked'), TABLE['chat.ide.stopsServer'].replace('%@', '첫째 짧게'));
  await up([]);
  assert.ok(c.$('.blocked').hidden);
  await up(['web']);
  c.key('Enter', { on: c.$('#input') });
  await until('보냄', () => c.called('chat_send').length === 2);
  await c.ended('done');
});

test('카드의 단추를 누른 뒤 초점이 사라지지 않는다', async (t) => {
  const c = await open(t);
  c.ask('하나 오류');
  await c.ended('failed');
  const retry = c.button(TABLE['chat.ide.retry'], '#statusCard');
  retry.focus(); retry.click();
  await until('도는 중', () => c.E.state === 'running');
  await until('새 카드', () => c.$('#statusCard').dataset.st === 'work');
  const at = c.document.activeElement;
  assert.ok(at && (at === c.$('#input') || c.$('#statusCard').contains(at)));
  // 카드에 누를 것이 없으면 입력 칸으로 간다.
  c.run('keepFocus($("statusCard"), () => { $("statusCard").textContent = ""; })');
  assert.ok(c.document.activeElement === c.$('#input'));
  c.run('S.lastCardKey = ""; renderCard()');
  await until('쉼', () => c.E.state === 'idle');
});

test('탭을 고르는 것은 읽기만 하고, 보낼 때 그 세션을 열어 거기로 보낸다', async (t) => {
  const c = await open(t);
  await c.past('할 일 목록 정렬');
  await until('읽음', () => c.text('#statusCard').includes('정렬 기준을 고정했습니다.'));
  assert.equal(c.called('chat_sessions_open').length, 0);
  // 조각의 번호는 세션끼리 겹치므로 열지 않은 것은 언제나 세션을 함께 말한다.
  await until('바뀐 것', () => c.called('chat_changed').some((a) => a.session === 'sort'));
  c.$('#flow .row .hd').click();
  await until('펴 봄', () => c.called('chat_tool').length);
  assert.equal(c.called('chat_tool')[0].session, 'sort');
  assert.ok(c.called('chat_diff').every((a) => a.session === 'sort'));
  c.ask('이어서 짧게');
  await until('보냄', () => c.called('chat_send').length);
  assert.equal(c.called('chat_sessions_open').map((a) => a.id).join(), 'sort');
  assert.equal(c.E.id, 'sort');
  await c.ended('done');
});

test('줄마다 견주지 못했거나 일부만인 비교와 밖에서 바뀐 파일을 그렇다고 말한다', async (t) => {
  const c = await open(t, 'rough=1');
  const says = (where, key) => c.text(where).includes(TABLE[key]);
  await c.past('할 일 목록 정렬');
  await until('읽음', () => c.text('#statusCard').includes('정렬 기준을 고정했습니다.'));
  c.button(TABLE['chat.ide.wholeSession'], '#right').click();
  await until('비교', () => says('#right', 'chat.ide.rough'));
  // 비교는 앞부분이나 둘레만 남는다 — 가운데가 잘렸다는 말은 명령의 출력에만 맞다.
  assert.ok(says('#right', 'chat.ide.cutDiff') && !says('#right', 'chat.ide.cut') && says('#right', 'chat.ide.outside'));
  c.run(`(async () => { const host = el('div'); $('flow').appendChild(host); S.toolCache.set((S.viewing || '') + ':0', { accepted: true, rough: true, cut: true, rows: [] }); await toolDetail({ id: 0, op: 'edit', state: 'ok' }, host); })()`);
  await until('편 줄', () => says('#flow', 'chat.ide.rough'));
  assert.ok(says('#flow', 'chat.ide.cutDiff') && !says('#flow', 'chat.ide.cut'));
});

test('답이 흐르는 동안 줄·입력 칸·비교의 요소가 그대로다', async (t) => {
  const c = await open(t, 'slow=0.3');
  c.ask('길게 고쳐 줘');
  await until('답이 흐름', () => c.E.blocks.at(-1)?.kind === 'answer' && c.$('#flow .answerParts'));
  // 막 바뀐 파일의 표는 새 비교가 오면 한 번 다시 그린다. 그것까지 온 뒤부터 본다.
  await until('비교', () => c.all('#right table').length === 2 && c.run('S.diffCache.size === 2 && [...S.diffCache.values()].every((e) => !e.stale)'));
  const held = [...c.all('#flow .row').slice(0, -1), c.$('#input'), ...c.all('#right table')];
  const length = c.text('#flow .answerParts').length;
  c.type('치던 글');
  c.$('#input').focus();
  await until('더 흐름', () => c.text('#flow .answerParts').length > length + 40);
  assert.ok(!c.E.ended, '답이 끝난 뒤에 보았다');
  assert.ok(held.every((e) => e.isConnected), '다시 만든 것이 있다');
  assert.ok(c.document.activeElement === c.$('#input') && c.$('#input').value === '치던 글');
  await c.ended('done');
});

test('조합하는 중의 Enter 와 누른 채 있는 Enter 는 보내지 않는다', async (t) => {
  const c = await open(t);
  c.type('안녕');
  const on = c.$('#input');
  c.key('Enter', { on, isComposing: true });
  c.key('Enter', { on, keyCode: 229 });
  c.key('Enter', { on, repeat: true });
  c.key('Enter', { on, shiftKey: true });
  assert.equal(c.called('chat_send').length, 0);
  c.key('Enter', { on });
  await until('보냄', () => c.called('chat_send').length === 1);
  await until('끝남', () => c.E.ended);
});

test('Esc 는 열린 것을 먼저 닫고, 닫을 것이 없을 때만 멈춘다', async (t) => {
  const c = await open(t);
  c.ask('허락 하나');
  await until('묻는 중', () => c.E.state === 'asking' && c.$('#stop'));
  c.$('#whereFolder button').click();
  assert.ok(c.$('#whereFolder .pop.on'));
  c.key('Escape');
  assert.ok(!c.$('#whereFolder .pop.on'));
  c.$('#pastBtn').click();
  c.key('Escape');
  assert.ok(!c.$('#pastPop'));
  assert.equal(c.called('chat_stop').length, 0);
  c.key('Escape', { isComposing: true });
  assert.equal(c.called('chat_stop').length, 0);
  c.key('Escape');
  assert.equal(c.called('chat_stop').length, 1);
  await c.ended('stopped');
  await until('쉼', () => c.run('S.liveState') === 'idle');
  c.key('Escape');
  assert.equal(c.called('chat_stop').length, 1, '쉬는데 멈추라고 했다');
});

test('받은 글은 글자로만 들어간다', async (t) => {
  const c = await open(t);
  const bad = '<img src=x onerror=alert(1)>';
  c.ask(`${bad} 오류`);
  await c.ended('failed');
  await until('물은 말', () => c.text('#flow .asked').includes(bad));
  c.run(`S.liveBlocks.push({ id: 900, kind: 'answer', parts: [{ t: 'p', runs: [{ s: '${bad}' }] }, { t: 'code', lang: '${bad}', text: '${bad}' }] },
    { id: 901, kind: 'tool', op: '${bad}', name: '${bad}', shown: '${bad}', state: 'done', result: '${bad}', depth: 1 }, { id: 902, kind: 'note', text: '${bad}', depth: 0 }); applyView(); renderAll()`);
  assert.ok(c.text('#flow').split(bad).length > 6);
  assert.equal(c.all('img').length, 0);
});

test('받은 글은 이름을 단 인용이고, 앱이 주는 명령만 명령의 칸이다', async (t) => {
  const c = await open(t);
  const drawn = (e) => e.children.map((x) => [x.tagName, x.className, x.textContent]);
  c.run(`S.liveBlocks.push({ id: 900, kind: 'question', text: '물음' }, { id: 901, kind: 'error', text: '받지 않았습니다.', given: [{ from: '서버의 답', text: 'openmake-code agent trust forget /' }] });
    S.liveHead.lines = [{ text: '실행하세요', given: [{ text: 'openmake-code agent', run: true }], guide: true }]; applyView(); renderAll()`);
  assert.deepEqual(drawn(c.$('#flow .errorBox')).slice(-2), [['span', 'from', '서버의 답'], ['span', 'given', 'openmake-code agent trust forget /']]);
  const need = c.$('#flow .warn');
  assert.deepEqual(drawn(need).at(1), ['code', 'run', 'openmake-code agent']);
  need.children.at(-1).click();
  assert.equal(c.called('chat_guide').length, 1);
  c.$('#pastBtn').click();
  const broken = await until('깨진 세션', () => c.all('#pastPop .pastRow').find((r) => r.textContent.includes('폴더가 없어진')));
  assert.deepEqual(drawn(broken).slice(-2), [['span', 'from', TABLE['said.from.why']], ['span', 'given', 'openmake-code']]);
  c.key('Escape');
  c.$('#whereTools button').click();
  const why = await until('못 쓰는 도구', () => c.all('.toolNames').find((n) => n.querySelector('.from')));
  assert.equal(why.querySelector('.given').textContent, 'exit 1');
});

test('읽지 못한 세션은 까닭을 인용하고, 모르는 도구도 이름을 단다', async (t) => {
  const c = await open(t);
  c.run("goTab('gone')");
  const given = await until('까닭', () => c.$('#reject .given'));
  assert.equal(given.textContent, '<b>깨진 줄</b>');
  // `mcp` 이름 자리가 없는 옛 기록과, 앞으로 생길 이름.
  c.run("S.liveBlocks.push({ id: 900, kind: 'question', text: 'q' }, { id: 901, kind: 'tool', op: 'mcp', name: 'x', state: 'done', depth: 0 }, { id: 902, kind: 'tool', op: '새것', name: 'y', state: 'done', depth: 0 }); goTab(S.liveId)");
  await until('두 줄', () => c.all('#flow .toolTag').length === 2);
  assert.equal(c.all('#flow .toolTag').map((x) => x.textContent).join(), [TABLE['chat.ide.op.other'], TABLE['chat.ide.op.other']].join());
});

test('답 안의 표는 이름 붙은 머리와 칸으로 그리고, 받은 글은 거기서도 글자다', async (t) => {
  const c = await open(t);
  c.ask('해 줘');
  await c.ended('done');
  const bad = '<img src=x onerror=alert(1)>';
  const table = {
    t: 'table', align: ['right', 'none', 'center'], head: [[{ s: '파일' }], [{ s: '줄' }], [{ s: bad }]],
    rows: [{ cells: [[{ s: 'a.js', code: true }], [{ s: '9', bold: true }], []] }, { cells: [[{ s: `|1|2|3|${bad}|` }]], whole: true }],
  };
  const show = (parts) => c.run(`{ const b = S.liveBlocks.find((x) => x.id === 900); const parts = ${JSON.stringify(parts)}; if (b) b.parts = parts; else S.liveBlocks.push({ id: 900, kind: 'answer', parts }, { id: 901, kind: 'answer', parts: [] }); applyView(); renderAll(); }`);
  show([table]);
  const box = c.$('#flow .tbl');
  const cells = (tag) => box.querySelectorAll(tag);
  assert.deepEqual(cells('th').map((e) => [e.getAttribute('scope'), e.className, e.textContent]), [['col', 'right', '파일'], ['col', '', '줄'], ['col', 'center', bad]]);
  assert.deepEqual(cells('td').map((e) => [e.className, e.colSpan, e.textContent]),
    [['right', undefined, 'a.js'], ['', undefined, '9'], ['center', undefined, ''], ['', 3, `|1|2|3|${bad}|`]]);
  assert.ok(cells('code').length === 1 && cells('strong').length === 1 && !c.all('img').length);
  // 답이 더 와서 줄을 새로 그려도 옆으로 밀어 둔 자리에 있다.
  box.scrollLeft = 120;
  show([table, { t: 'p', runs: [{ s: '뒤' }] }]);
  assert.ok(!box.isConnected && c.$('#flow .tbl').scrollLeft === 120);
});

test('파일 하나가 바뀌면 그 파일의 비교만 새로 그린다', async (t) => {
  const c = await open(t);
  c.ask('해 줘');
  await c.ended('done');
  await until('비교', () => c.all('#right table').length === 2 && c.run('[...S.diffCache.values()].every((e) => !e.stale)'));
  const paths = c.all('#right .file-diff').map((e) => e.dataset.path);
  const tables = () => c.all('#right .fbody table');
  const before = tables();
  c.run(`{ const f = S.changed.files.find((x) => x.path === '${paths[0]}'); f.added += 1; staleDiff(f.path); renderChanges(); }`);
  // 새것이 올 때까지는 앞의 것이 그대로 있다.
  assert.ok(tables().every((e, i) => e === before[i]));
  await until('새 비교', () => !before[0].isConnected && tables().length === 2);
  assert.ok(tables()[1] === before[1]);
  // 보는 꼴을 바꾸면 모두 새로 그리고, 닫은 파일의 것은 들고 있지 않는다.
  c.button(TABLE['chat.ide.split'], '#right').click();
  assert.ok(!before[1].isConnected && c.all('#right .split').length === 2);
  c.all('#right .fhead')[1].click();
  assert.equal(c.run('[...S.fileNodes.values()].filter((h) => h.body).length'), 1);
});

test('먼저 물은 비교가 늦게 와도 나중 것을 덮지 않는다', async (t) => {
  const c = await open(t);
  c.ask('해 줘');
  await c.ended('done');
  await until('비교', () => c.all('#right table').length === 2 && c.run('[...S.diffCache.values()].every((e) => !e.stale)'));
  const path = c.$('#right .file-diff').dataset.path;
  const waits = [];
  c.SIM.api.chat_diff = () => new Promise((r) => waits.push((s) => r({ accepted: true, path, state: 'edited', rows: [{ t: 'add', new: 1, s }] })));
  const change = () => c.run(`{ S.changed.files.find((f) => f.path === '${path}').added += 1; staleDiff('${path}'); renderChanges(); }`);
  change();
  change();
  await until('두 번 물음', () => waits.length === 2);
  waits[1]('나중 것');
  await until('나중 것', () => c.text('#right .fbody').includes('나중 것'));
  waits[0]('먼저 것');
  await new Promise((r) => setTimeout(r, 30));
  assert.ok(c.text('#right .fbody').includes('나중 것') && !c.text('#right .fbody').includes('먼저 것'));
  // 받아 둔 것도 덮지 않는다: 다시 그려도 나중 것이다.
  c.run('S.diffMode = "split"; renderChanges()');
  assert.ok(c.text('#right .fbody').includes('나중 것') && !c.text('#right .fbody').includes('먼저 것'));
});

test('넘치는 칸에만 Tab 이 선다', async (t) => {
  const c = await open(t);
  const box = c.document.createElement('span');
  Object.assign(box, { scrollHeight: 690, clientHeight: 106 });
  c.resized(box);
  assert.equal(box.tabIndex, 0);
  box.clientHeight = 690;
  c.resized(box);
  assert.equal(box.getAttribute('tabindex'), null);
  // 옆으로만 넘치는 표도 같다.
  Object.assign(box, { scrollWidth: 900, clientWidth: 600 });
  c.resized(box);
  assert.equal(box.tabIndex, 0);
});

test('끝을 보고 있지 않으면 끝으로 가는 단추를 두되, 대화가 거의 안 남는 작은 창에는 두지 않는다', async (t) => {
  const c = await open(t);
  const [flow, down] = [c.$('#flow'), c.$('#toBottom')];
  const scroll = (top) => { flow.scrollTop = top; flow.fire('scroll'); };
  Object.assign(flow, { scrollHeight: 900, clientHeight: 300 });
  c.resized(flow);
  scroll(100);
  assert.equal(down.hidden, false);
  // 카드가 커져 자리가 없어지면 거두고, 다시 생기면 둔다.
  flow.clientHeight = 60;
  c.resized(flow);
  assert.equal(down.hidden, true);
  flow.clientHeight = 300;
  c.resized(flow);
  assert.equal(down.hidden, false);
  down.click();
  assert.equal(down.hidden, true);
  assert.equal(flow.scrollTop, 900);
  // 보내면 끝을 따라가므로 단추도 거둔다.
  scroll(100);
  assert.equal(down.hidden, false);
  c.ask('짧게');
  await until('보냄', () => c.called('chat_send').length === 1 && c.$('#input').value === '');
  assert.equal(down.hidden, true);
});

test('모든 창이 막대의 밝기와 코드의 글꼴, 안내 글의 색을 브라우저에 맡기지 않는다', () => {
  for (const f of ['chat.css', 'windows.css']) {
    const root = /^:root\{[^}]*/m.exec(read(UI + f))[0];
    assert.match(root, /color-scheme:light dark/, f);
    assert.match(root, /--mono:[^;]*"Apple SD Gothic Neo","Malgun Gothic",monospace/, f);
    assert.match(read(UI + f), /^code\{font-family:var\(--mono\)/m, f);
    assert.match(read(UI + f), /^::placeholder\{color:var\(--tx3\);opacity:1\}/m, f);
  }
});

test('허락은 이 창에서 하지 않는다 — 확인 창을 앞으로 부르기만 한다', async (t) => {
  const c = await open(t);
  c.ask('허락 하나');
  await until('기다림', () => c.$('#statusCard').dataset.st === 'wait');
  assert.deepEqual(c.all('#statusCard .acts button').map((b) => b.textContent), [TABLE['chat.showDialog']]);
  c.$('#statusCard .acts button').click();
  assert.equal(c.called('chat_show_dialog').length, 1);
  assert.equal(c.E.state, 'asking');
  c.SIM.answer(false);
  await c.ended('done');
  await until('거부함', () => c.$('#statusCard').dataset.st === 'denied');
});

test('허락을 기다릴 때 도구의 이름이 아니라 무엇을 하려는지 보인다', async (t) => {
  const c = await open(t);
  c.ask('허락 하나');
  await until('기다림', () => c.$('#statusCard').dataset.st === 'wait');
  assert.equal(c.text('#statusCard .cmd1'), 'npm install zod');
  // 아직 돌지 않은 것을 도는 중이라고 하지 않는다.
  assert.equal(c.all('#flow .row .res').at(-1).textContent, TABLE['chat.ide.stWait']);
  c.SIM.answer(true);
  await c.ended('done');
});

test('한 쪽을 다 채우지 않은 세션에는 앞의 것이 더 있다고 하지 않는다', async (t) => {
  const c = await open(t);
  c.ask('하나 짧게');
  await c.ended('done');
  $new(c).click();
  c.ask('둘 짧게'); // 번호는 앞 세션에 이어 센다
  await until('둘째', () => c.E.blocks[0]?.text === '둘 짧게');
  await c.ended('done');
  assert.ok(c.E.blocks[0].id > 1);
  assert.ok(!c.$('.earlier'));
  await c.past('긴 세션');
  await until('긴 것', () => c.text('#statusCard').includes('정렬 기준을 고정했습니다.'));
  c.ask('이어서 짧게');
  await until('이어 열림', () => c.E.id === 'long' && c.run('isLive()') && c.$('.earlier'));
  await c.ended('done');
  for (let i = 0; i < 9 && c.$('.earlier'); i++) {
    const n = c.run('S.liveBlocks.length');
    c.$('.earlier').click();
    await until('더 가져옴', () => c.run('S.liveBlocks.length') > n || !c.$('.earlier'));
  }
  assert.ok(!c.$('.earlier'), '다 가져왔는데 더 있다고 한다');
  assert.equal(c.run('S.liveBlocks.length'), c.E.blocks.length);
});

test('새로 나눈 세션이 지난 세션과 탭의 이름에 나온다', async (t) => {
  const c = await open(t);
  c.ask('첫째 일 짧게');
  await c.ended('done');
  $new(c).click();
  c.ask('둘째 일 짧게');
  await until('둘째', () => c.E.blocks[0]?.text === '둘째 일 짧게');
  await c.ended('done');
  await until('두 이름', () => c.all('#tabs .tab').map((x) => x.textContent).join().match(/첫째 일.*둘째 일/s));
  c.$('#pastBtn').click();
  await until('목록', () => c.all('#pastPop .pastRow').some((x) => x.textContent.includes('첫째 일')));
});

test('아무것도 시키지 않은 세션의 탭은 다른 세션으로 넘어가면 거두고, 시켰거나 쓰다 둔 글이 있으면 둔다', async (t) => {
  const c = await open(t);
  // 앱의 메뉴나 연결 창에서 새 세션을 연다.
  const next = async () => {
    const was = c.run('S.liveId');
    c.run('invoke("chat_new")');
    await until('새 세션', () => c.run('S.liveId !== ' + JSON.stringify(was) + ' && S.liveHead && S.liveState === "idle"'));
    return [was, c.run('openTabs().join()').split(',')];
  };
  const [bare, one] = await next();
  assert.ok(bare && !one.includes(bare), one.join());
  c.ask('첫째 일 짧게');
  await c.ended('done');
  const [asked, two] = await next();
  assert.ok(two.includes(asked), two.join());
  c.type('쓰다 둔 글');
  const [written, three] = await next();
  assert.ok(three.includes(written) && three.includes(asked), three.join());
  assert.equal(new Set(three).size, three.length);
});
test('지난 세션을 오늘·어제·그 앞으로 나눈다 — 엔진의 날짜는 0 을 채우지 않는다', async (t) => {
  const c = await open(t, '', {}, new Date(2027, 0, 12, 9).getTime());
  c.ask('오늘 일 짧게');
  await c.ended('done');
  c.$('#pastBtn').click();
  const rows = await until('목록', () => { const all = c.$('#pastPop .pastRows').children; return all.length > 5 && all; });
  // 1/12 에서 1/11(어제)과 1/3 은 다른 날이다.
  assert.deepEqual(rows.map((r) => (r.tagName === 'h3' ? r.textContent : r.querySelectorAll('small').map((s) => s.textContent).find((s) => /^\d+\/\d+ /.test(s))?.split(' ')[0])),
    [TABLE['chat.ide.today'], '1/12', TABLE['chat.ide.yesterday'], '1/11', TABLE['chat.ide.before'], '1/3', '12/31']);
});

test('거부한 명령은 돌렸다고 하지 않고, 바꾸지 않은 일에 앞 일의 파일을 보이지 않는다', async (t) => {
  const c = await open(t);
  c.ask('고쳐 짧게');
  await c.ended('done');
  const shown = () => c.all('#right .file-diff').length;
  const n = await until('바뀐 파일', shown);
  // 엔진은 마지막으로 파일이 바뀐 일의 것을 준다.
  c.run(`S.liveBlocks.push({ id: 900, kind: 'question', text: '설치해 줘' }, { id: 901, kind: 'tool', op: 'cmd', name: 'npm i', shown: 'npm i', state: 'denied', depth: 0 }, { id: 902, kind: 'answer', parts: [] }); applyView(); renderAll()`);
  assert.equal(shown(), 0);
  assert.ok(c.text('#statusCard').includes(TABLE['chat.ide.sumNone']), c.text('#statusCard'));
  c.all('#right .seg button')[1].click();
  assert.equal(shown(), n, '세션 전체에는 그대로 있다');
});

test('실패와 멈춤을 끝났다고 하지 않는다', async (t) => {
  const c = await open(t);
  c.ask('오류');
  await c.ended('failed');
  await until('실패', () => c.text('#live') === `${TABLE['chat.ide.stErr']} 모델 서버가 500 을 답했습니다.`);
  assert.ok(c.text('#statusCard').includes('모델 서버가 500 을 답했습니다.'));
  c.ask('허락 하나');
  await until('묻는 중', () => c.E.state === 'asking' && c.$('#stop'));
  c.$('#stop').click();
  await c.ended('stopped');
  await until('멈춤', () => c.text('#live') === TABLE['chat.ide.stStop']);
});

test('스스로 멈춘 일은 모델 탓으로 말하지 않는다', async (t) => {
  const c = await open(t);
  const acts = () => c.all('#statusCard .acts .btn').map((x) => x.textContent);
  for (const [word, why, first, sent] of [
    ['상한', '모델을 여러 번 불렀지만 끝나지 않아 멈췄습니다.', 'chat.ide.resume', 'chat.ide.resumeText'],
    ['되풀이', '같은 결과만 잇달아 나와 멈췄습니다.', 'chat.ide.retry', 'chat.ide.retryText'],
  ]) {
    c.ask(word);
    await c.ended('failed');
    await until(word, () => c.text('#live') === `${TABLE['chat.ide.stStop']} ${why}`);
    assert.equal(c.text('#statusCard h2'), TABLE['chat.ide.stStop']);
    assert.ok(c.text('#statusCard').includes(why));
    assert.equal(acts()[0], TABLE[first]);
    assert.ok(!acts().includes(TABLE['chat.ide.openConn']), acts().join(' / '));
    c.button(TABLE[first], '#statusCard').click();
    await until('보냄', () => c.text('#flow').includes(TABLE[sent]));
    await c.ended('done');
  }
});

test('다시 연 세션도 스스로 멈춘 것이면 그렇다고 한다', async (t) => {
  const c = await open(t);
  await c.past('할 일 목록 정렬');
  await until('읽음', () => c.text('#statusCard').includes('정렬 기준'));
  for (const [ended, why, first] of [['limit', 'chat.stepLimit', 'chat.ide.resume'], ['loop', 'chat.ide.errWhy', 'chat.ide.retry']]) {
    c.run(`S.ended = ${JSON.stringify(ended)}; S.lastCardKey = ''; renderCard();`);
    assert.equal(c.text('#statusCard h2'), TABLE['chat.ide.stStop']);
    assert.ok(c.text('#statusCard').includes(TABLE[why]), c.text('#statusCard'));
    const acts = c.all('#statusCard .acts .btn').map((x) => x.textContent);
    assert.equal(acts[0], TABLE[first]);
    assert.ok(!acts.includes(TABLE['chat.ide.openConn']), acts.join(' / '));
  }
});

test('창을 다시 열어도 탭이 남고, 남기는 것은 세션의 번호뿐이다', async (t) => {
  const c = await open(t);
  await c.past('할 일 목록 정렬');
  await until('읽음', () => c.text('#statusCard').includes('정렬 기준'));
  const kept = JSON.parse(c.kept['omk.tabs']);
  assert.deepEqual(kept, [c.E.id, 'sort']);
  assert.deepEqual(Object.keys(c.kept), ['omk.tabs']);
  const again = await open(t, '', { 'omk.tabs': JSON.stringify(['sort', '<b>', 7, null]) });
  await until('남은 탭', () => again.all('#tabs .tab').length === 2);
  assert.ok(again.text('#tabs').includes('할 일 목록 정렬이 풀려요'));
  // 그사이 지워진 세션의 탭만 거둔다.
  const third = await open(t, '', { 'omk.tabs': JSON.stringify(['sort', 'deleted']) });
  await until('거둠', () => !third.kept['omk.tabs'].includes('deleted') && third.kept['omk.tabs'].includes('sort'));
});

function $new(c) { return c.$('#newTab'); }

test('비교의 줄에 답의 코드와 같은 색을 입히고, 글은 그대로다', async (t) => {
  const c = await open(t);
  c.ask('고쳐 줘 짧게');
  await c.ended('done');
  const cells = () => c.all('#right .file-diff .tok-str');
  await until('색', () => cells().length);
  const same = () => {
    assert.ok(cells().every((x) => x.textContent === '"/"'));
    assert.ok(c.all('#right .file-diff tr.del td').some((x) => x.textContent === '  location.href = "/";'));
  };
  same();
  c.button(TABLE['chat.ide.split'], '#right').click();
  await until('두 단', () => c.$('#right .split') && cells().length);
  same();
  // 도구의 줄을 펴도 같다. 모르는 종류에는 색이 없다.
  c.all('#flow .row').find((r) => r.textContent.includes('redirect.ts')).querySelector('.hd').click();
  await until('편 줄', () => c.$('#flow .body .tok-fn'));
  assert.ok(c.all('#flow .body tr.add td').some((x) => x.textContent === 'go(next)'));
  assert.equal(c.run('tokNode({ s: "x", k: "on\\" evil" }).className'), '');
});

test('읽고 찾은 수를 말하고, 기본 도구는 사람이 읽는 말로 보인다', async (t) => {
  const c = await open(t);
  c.ask('찾기 짧게');
  await c.ended('done');
  const rows = c.all('#flow .row').filter((r) => r.querySelector('.toolTag')).map((r) => ({
    tag: r.querySelector('.toolTag').textContent, what: r.querySelector('.what').textContent,
    title: r.querySelector('.what').title, res: r.querySelector('.res').textContent,
  }));
  const of = (title) => rows.find((r) => r.title === title);
  const T = (k) => TABLE[`chat.ide.${k}`];
  assert.deepEqual(rows.find((r) => r.res === '212줄')?.tag, T('op.read'));
  assert.deepEqual(of('todo'), { tag: T('op.todo'), what: T('todoDone'), title: 'todo', res: TABLE['chat.tool.done'] });
  assert.deepEqual(of('skill review'), { tag: T('op.skill'), what: 'review', title: 'skill review', res: TABLE['chat.tool.done'] });
  assert.deepEqual(of('list'), { tag: T('op.list'), what: T('wholeFolder'), title: 'list', res: '1개' });
  assert.deepEqual(of('code_nav afterLogin'), { tag: T('op.find'), what: 'afterLogin', title: 'code_nav afterLogin', res: '3곳' });
  assert.deepEqual(of('test_detect'), { tag: T('op.check'), what: T('findTests'), title: 'test_detect', res: TABLE['chat.tool.done'] });
  // 찾는 말이 `.` 하나인 것은 폴더가 아니다.
  assert.equal(c.run('whatOf({ op: "find", name: "code_nav", shown: "." })'), '.');
  // 끝나지 않은 것은 고쳤다고 하지 않는다. 서버의 이름은 그대로 이름표다.
  assert.equal(c.run('whatOf({ op: "todo", name: "todo", state: "failed" })'), T('todoList'));
  // 이름표의 종류는 class 로도 쓰인다. 다른 것의 꾸밈이 이름표에 걸리지 않는다.
  const css = read(UI + 'chat.css');
  for (const op of c.run('Object.keys(OPS).join(" ")').split(' ')) assert.ok(!new RegExp(`(?<![\\w.\\])-])\\.${op}(?![\\w-])`).test(css), `.${op}`);
  assert.ok(rows.some((r) => r.tag === 'github'));
  // 영어는 하나와 여럿의 말이 다르다.
  c.run('table["chat.ide.countLines"] = "%ld lines"; table["chat.ide.countLinesOne"] = "%ld line"');
  assert.deepEqual([1, 0, 2].map((n) => c.run(`countOf({ of: "lines", n: ${n} })`)), ['1 line', '0 lines', '2 lines']);
});

test('거절의 글은 풀리면 사라진다', async (t) => {
  const c = await open(t, 'setup=model&start=');
  c.type('로그인 고쳐 줘');
  c.key('Enter', { on: c.$('#input') });
  await until('폴더', () => c.text('#reject') === TABLE['chat.ide.needFolder']);
  c.run('invoke("chat_pick_folder")');
  await until('열림', () => c.E.id && c.run('S.viewing') === c.E.id);
  assert.equal(c.text('#reject'), '');
  assert.equal(c.$('#input').value, '로그인 고쳐 줘');
  // 거절된 되돌리기를 다시 해서 되면 앞의 까닭도 지난 일이다.
  c.run('S.reject = "되돌리지 못했습니다"; renderComposer()');
  assert.equal(c.text('#reject'), '되돌리지 못했습니다');
  c.run('window.INVOKED = act("chat_changed", { all: false })');
  await until('비움', () => c.text('#reject') === '');
});

test('사람이 그만둔 것을 열지 못했다고 하지 않는다', async (t) => {
  for (const [how, quit] of [
    ['waits=1&start=', (c) => c.SIM.answer(false)],
    ['waits=1&start=', (c) => c.run('stop()')],
  ]) {
    const c = await open(t, how);
    c.ask('만들어 줘');
    await until('묻는 중', () => c.button(TABLE['chat.showDialog'], '#statusCard'));
    quit(c);
    await until('까닭', () => c.text('#reject') === TABLE['chat.ide.notOpened']);
    assert.equal(c.$('#input').value, '만들어 줘');
    assert.equal(c.called('chat_send').length, 0);
  }
  // 묻는 것이 없는 동안에 멈춘 것도 그렇다.
  const slow = await open(t, 'slow=2&start=');
  slow.ask('만들어 줘');
  await until('여는 중', () => slow.run('S.liveState') === 'opening');
  slow.run('stop()');
  await until('까닭', () => slow.text('#reject') === TABLE['chat.ide.notOpened']);
  const c = await open(t, 'ask=1');
  await c.past('할 일 목록 정렬');
  await until('읽음', () => c.text('#statusCard').includes('정렬 기준을 고정했습니다.'));
  c.ask('이어서');
  await until('묻는 중', () => c.button(TABLE['chat.showDialog'], '#statusCard'));
  c.SIM.answer(false);
  await until('까닭', () => c.text('#reject') === TABLE['chat.ide.notOpened']);
});

/** 다른 연결로 이어 가도 되는지 묻는 데까지. */
async function askedToMove(t) {
  const c = await open(t, 'ask=1');
  await c.past('할 일 목록 정렬');
  await until('읽음', () => c.text('#statusCard').includes('정렬 기준을 고정했습니다.'));
  c.ask('이어서 짧게');
  await until('묻는 중', () => c.button(TABLE['chat.showDialog'], '#statusCard'));
  return c;
}
/** 목록이 "묻지 않는다"고 먼저 답하고, 대화의 상태는 그보다 늦게 온다. `before` 는 목록이 그렇게 답하기 바로 앞에 부른다. */
function lateState(c, before) {
  const { chat_view: view, chat_sessions: list } = c.SIM.api;
  c.SIM.api.chat_view = async (a) => { const v = view(a); await new Promise((r) => setTimeout(r, 60)); return v; };
  c.SIM.api.chat_sessions = () => { before(); return list(); };
}

test('한참 묻다가 허락해도 보낸 글이 간다 — "여는 중"이 목록의 답보다 늦게 와도', async (t) => {
  const c = await askedToMove(t);
  await new Promise((r) => setTimeout(r, 2500));
  let once = false;
  lateState(c, () => { if (!once) { once = true; c.SIM.answer(true); } });
  await until('보냄', () => c.called('chat_send').length === 1);
  assert.deepEqual({ ...c.called('chat_send')[0] }, { text: '이어서 짧게', session: 'sort' });
  await c.ended('done');
  assert.equal(c.text('#reject'), '');
  assert.equal(c.$('#input').value, '');
});

test('여는 준비가 길어도 보낸 글이 간다', async (t) => {
  const c = await askedToMove(t);
  const list = c.SIM.api.chat_sessions;
  // 진짜 엔진은 허락한 뒤에 한 번 더 보고 연다. 그동안 목록은 `opening` 이라고 한다.
  c.SIM.api.chat_sessions = () => ({ ...list(), asking: false, opening: 'sort' });
  await new Promise((r) => setTimeout(r, 2500));
  c.SIM.api.chat_sessions = list;
  let once = false;
  lateState(c, () => { if (!once) { once = true; c.SIM.answer(true); } });
  await until('보냄', () => c.called('chat_send').length === 1);
  await c.ended('done');
});

test('묻는 동안은 시간을 세지 않는다', async (t) => {
  // 0.1초씩 자는 것만 100배로 빨리 돌린다 — 2분이 1초 남짓이다.
  const c = await open(t, 'ask=1');
  c.run('{ const real = setTimeout; setTimeout = (f, ms) => real(f, ms === 100 ? 1 : ms); }');
  await c.past('할 일 목록 정렬');
  await until('읽음', () => c.text('#statusCard').includes('정렬 기준을 고정했습니다.'));
  c.ask('이어서 짧게');
  await until('묻는 중', () => c.button(TABLE['chat.showDialog'], '#statusCard'));
  const asked = c.called('chat_sessions').length;
  // 목록은 열 번에 한 번 묻는다 — 120번이면 2분이다.
  await until('2분', () => c.called('chat_sessions').length > asked + 120, 20000);
  assert.ok(c.button(TABLE['chat.showDialog'], '#statusCard'), '묻는 동안 확인 창 보기가 사라졌다');
  assert.equal(c.text('#reject'), '');
  c.SIM.answer(true);
  await until('보냄', () => c.called('chat_send').length === 1);
  await c.ended('done');
});

test('저장하지 못해 번호가 없는 세션에서도 첫 글이 간다', async (t) => {
  const c = await open(t, 'noid=1&start=');
  c.ask('만들어 줘 짧게');
  await until('보냄', () => c.called('chat_send').length === 1);
  assert.deepEqual({ ...c.called('chat_send')[0] }, { text: '만들어 줘 짧게' });
  await c.ended('done');
  assert.equal(c.text('#reject'), '');
  assert.equal(c.$('#input').value, '');
});

test('지난 세션을 하나 지운다 — 묻는 것은 확인 창이고, 지우면 탭과 그려 둔 기록도 거둔다', async (t) => {
  const c = await open(t, 'start=');
  await c.past('할 일 목록');
  await until('읽음', () => c.run('S.looked.has("sort")') && c.all('#flow .row').length > 5);
  c.type('쓰다 둔 글');
  c.$('#pastBtn').click();
  const line = (title) => c.all('#pastPop .pastLine').find((r) => r.textContent.includes(title));
  const del = (title) => line(title).querySelector('.pastDel');
  await until('목록', () => line('할 일 목록'));
  assert.equal(del('할 일 목록').getAttribute('aria-label'), `할 일 목록 정렬이 풀려요 ${TABLE['chat.delete.go']}`);
  del('할 일 목록').click();
  await until('물음', () => c.E.deleting === 'asked' && c.text('.pastSaid').includes(TABLE['chat.state.asking']));
  assert.ok(del('긴 세션').disabled, '묻는 동안 다른 것을 지울 수 있다');
  c.button(TABLE['chat.showDialog'], '.pastSaid').click();
  assert.equal(c.called('chat_show_dialog').length, 1);
  // 거절하면 그대로다.
  c.SIM.answer(false);
  await until('거절', () => !del('긴 세션').disabled);
  assert.equal(c.text('.pastSaid'), '');
  assert.ok(c.run('openTabs().includes("sort")'));
  del('할 일 목록').click();
  await until('물음', () => c.E.deleting === 'asked');
  c.SIM.answer(true);
  await until('지움', () => c.text('.pastSaid') === TABLE['chat.past.deleted'].replace('%ld', '1'));
  assert.equal([...c.called('chat_sessions_delete')].map((a) => a.id).join(), 'sort,sort');
  assert.ok(!line('할 일 목록'));
  assert.ok(!c.run('openTabs().includes("sort") || S.viewing === "sort" || S.looked.has("sort") || S.titles.has("sort") || S.keep.has("sort")'));
  assert.ok(![...c.run('[...S.toolCache.keys(), ...S.diffCache.keys()].join()').split(',')].some((k) => k.startsWith('sort:')));
  assert.ok(!Object.values(c.kept).join().includes('sort'), '탭의 목록에 남았다');
  assert.ok(c.run('S.pastOpen'), '목록이 닫혔다');
});

test('목록을 닫은 사이 지워져도 탭을 거둔다', async (t) => {
  const c = await open(t, 'start=');
  await c.past('할 일 목록');
  c.$('#pastBtn').click();
  const line = () => c.all('#pastPop .pastLine').find((r) => r.textContent.includes('할 일 목록'));
  (await until('목록', line)).querySelector('.pastDel').click();
  await until('물음', () => c.run('!!S.pastData.deleting'));
  c.$('#pastBtn').click();
  c.SIM.answer(true);
  await until('탭을 거둠', () => !c.run('openTabs().includes("sort")'));
  assert.notEqual(c.run('S.viewing'), 'sort');
});

test('지운 결과를 읽기 전에 새로 찾아도 탭을 거둔다', async (t) => {
  const c = await open(t, 'start=');
  await c.past('할 일 목록');
  await until('읽음', () => c.run('S.looked.has("sort")'));
  c.run('invoke("chat_sessions_delete", { id: "sort" }).then(loadSessions)');
  await until('물음', () => c.run('!!S.pastData.deleting'));
  // 다 지웠는데 화면은 아직 모른다. 그사이 새로 찾아 엔진은 결과를 버렸고, 지운 번호만 남아 있다.
  Object.assign(c.E, { deleting: null, deleted: null, gone: ['sort'] });
  c.run('loadSessions()');
  await until('탭을 거둠', () => !c.run('openTabs().includes("sort")'));
  assert.ok(!c.run('S.sessions.some((r) => r.id === "sort")'));
});

test('쓰는 중인지는 엔진에 알리되, 쓰던 글은 보낼 때까지 보내지 않는다', async (t) => {
  const c = await open(t);
  await until('쉼', () => !c.run('S.busy'));
  const last = () => c.called('chat_view').at(-1).writing;
  assert.equal(last(), false);
  // 답이 흐르지 않아 다시 그릴 일이 없을 때도 곧 알린다.
  c.type('비밀 이야기');
  await until('쓰는 중', () => last() === true);
  await until('쉼', () => !c.run('S.busy'));
  const n = c.called('chat_view').length;
  c.type('비밀 이야기 더');
  assert.equal(c.called('chat_view').length, n, '글자마다 다시 읽는다');
  c.type('  ');
  await until('다 지움', () => last() === false);
  c.type('비밀 이야기');
  await until('쓰는 중', () => last() === true);
  assert.ok(!JSON.stringify(c.SIM.calls).includes('비밀'), '쓰던 글을 보냈다');
  c.key('Enter', { on: c.$('#input') });
  await c.ended('done');
  await until('보내고 빔', () => last() === false);
});

test('열려 있거나 다른 창이 쓰는 세션은 지우지 않고 까닭을 말한다', async (t) => {
  const c = await open(t);
  c.ask('지금 세션 짧게');
  await c.ended('done');
  c.SIM.past.get('long').busy = true;
  c.$('#pastBtn').click();
  const line = (title) => c.all('#pastPop .pastLine').find((r) => r.textContent.includes(title));
  for (const [title, key] of [['지금 세션', 'chat.past.nowWhy'], ['긴 세션', 'chat.past.busyWhy']]) {
    const del = await until(title, () => line(title)?.querySelector('.pastDel[aria-disabled="true"]'));
    del.click();
    assert.equal(line(title).querySelector('p').textContent, TABLE[key]);
    assert.equal(c.all('#pastPop .pastLine p').length, 1, '앞의 까닭이 남았다');
  }
  // 깨진 세션은 열 수 없어도 지울 수 있다.
  assert.equal(line('폴더가 없어진').querySelector('.pastDel').getAttribute('aria-disabled'), null);
  assert.equal(c.called('chat_sessions_delete').length, 0);
});

test('모두 지우기는 고른 폴더를 함께 말하고, 찾는 중에는 없다', async (t) => {
  const c = await open(t, 'start=');
  c.SIM.past.get('long').busy = true;
  c.$('#pastBtn').click();
  const all = () => c.button(TABLE['chat.past.deleteAll'], '#pastPop');
  await until('단추', all);
  assert.ok(c.text('.pastFoot').includes('todo-web'));
  const find = c.$('#pastPop input');
  find.value = '긴'; find.fire('input');
  await until('찾음', () => c.all('#pastPop .pastLine').length === 1);
  assert.ok(!all());
  find.value = ''; find.fire('input');
  (await until('다시', all)).click();
  await until('물음', () => c.E.deleting === 'asked');
  c.SIM.answer(true);
  const said = [['chat.past.deleted', 1], ['chat.past.keptBusy', 1]].map(([k, n]) => TABLE[k].replace('%ld', n)).join('');
  await until('지움', () => c.text('.pastSaid') === said);
});

test('새 판은 상태 줄의 끝에서 말하고, 일하는 중에는 누를 수 없다', async (t) => {
  const c = await open(t);
  assert.equal(c.text('#whereUpdate'), '');
  c.E.update = { version: '0.16.0', fetching: false };
  c.run('dispatchEvent(new Event("redraw"))');
  const top = () => c.$('#whereUpdate').querySelector('button');
  await until('알림', () => top()?.textContent === TABLE['chat.ide.update'].replace('%@', '0.16.0'));
  assert.equal(c.called('chat_update').length, 0);
  top().click();
  const now = () => c.button(TABLE['chat.ide.updateNow'], '#whereUpdate');
  now().click();
  assert.equal(c.called('chat_update').length, 1);
  assert.equal(c.run('S.whereOpen'), null);
  c.ask('허락 하나');
  await until('묻는 중', () => c.E.state === 'asking' && now().disabled);
  assert.ok(c.text('#whereUpdate').includes(TABLE['chat.notNow']));
  c.SIM.answer(true);
  await c.ended('done');
  await until('다시', () => !now().disabled);
  c.E.update = { version: '0.16.0', fetching: true };
  c.run('dispatchEvent(new Event("redraw"))');
  await until('받는 중', () => top().textContent === TABLE['menu.fetchingUpdate'].replace('%@', '0.16.0'));
  assert.ok(!now());
});

test('떠 있는 서버의 수와 이름을 도구 곁에 보인다', async (t) => {
  const c = await open(t);
  const say = (names) => { c.E.servers = names; c.run('dispatchEvent(new Event("redraw"))'); };
  assert.equal(c.text('#whereServers'), '');
  say(['web', 'api']);
  await until('보임', () => c.$('#whereServers').querySelector('button')?.textContent === `${TABLE['chat.ide.servers']}2web, api`);
  assert.equal(c.$('#whereServers').previousElementSibling?.id ?? 'whereTools', 'whereTools');
  // 다른 탭의 세션은 서버를 띄우지 않았다.
  $new(c).click();
  assert.equal(c.text('#whereServers'), '');
  c.run('goTab(S.liveId)');
  say([]);
  await until('사라짐', () => c.text('#whereServers') === '');
});

test('앞 세션의 서버를 껐다는 한 줄이 있어도 처음 화면이 보인다', async (t) => {
  const c = await open(t);
  assert.ok(c.$('#flow .brand'));
  c.E.blocks.push({ id: c.E.next++, kind: 'note', depth: 0, text: '앞 세션이 띄운 서버를 껐습니다: web' });
  c.run('S.seq = 0; draw()');
  await until('한 줄', () => c.text('#flow').includes('껐습니다: web'));
  assert.ok(c.$('#flow .brand'), '이름이 사라졌다');
  assert.equal(c.document.body.dataset.first, '3');
  c.ask('하나 짧게');
  await c.ended('done');
  assert.ok(!c.$('#flow .brand'));
  // 일을 시켜도 그 줄은 이름 없는 앞 일로 접히지 않고 그대로 남는다.
  assert.equal(c.all('#flow .groupHead').length, 0);
  assert.ok(c.text('#flow').includes('껐습니다: web'));
});

test('파일 하나가 바뀌면 그 파일만 다시 그린다', async (t) => {
  const c = await open(t);
  c.ask('하나 짧게');
  await c.ended('done');
  const file = (path) => c.all('#diffs .file-diff').find((x) => x.dataset.path === path);
  const drawn = (path) => file(path)?.querySelector('table');
  const [a, b] = ['src/auth/session.ts', 'src/auth/redirect.ts'];
  await until('비교', () => drawn(a) && drawn(b) && !c.run('[...S.diffCache.values()].some((e) => e.stale)'));
  await c.run('loadChanged()');
  const [wasA, wasB] = [file(a), file(b)];
  const [tableA, tableB] = [drawn(a), drawn(b)];
  const asked = c.called('chat_diff').length;
  c.run(`staleDiff(${JSON.stringify(a)}); renderChanges();`);
  assert.ok(file(b) === wasB && drawn(b) === tableB, '바뀌지 않은 파일을 다시 그렸다');
  assert.ok(file(a) !== wasA, '바뀐 파일을 그대로 두었다');
  await until('새 비교', () => drawn(a) !== tableA && c.called('chat_diff').length === asked + 1);
  assert.deepEqual(c.called('chat_diff').at(-1).path, a);
  // 접는 것도 그 파일뿐이고, 나란히 보기는 모두 바꾼다.
  await until('다 받음', () => !c.run('[...S.diffCache.values()].some((e) => e.stale)'));
  c.run('renderChanges()');
  file(a).querySelector('.fhead').click();
  assert.ok(file(b) === wasB);
  assert.ok(file(a).querySelector('.fbody').hidden);
  c.button(TABLE['chat.ide.split'], '#right').click();
  await until('나란히', () => file(b).querySelector('.split'));
  assert.deepEqual(c.all('#diffs .file-diff').map((x) => x.dataset.path), [a, b]);
});

test('모델이 답하지 못한 카드에서 연결 창을 연다', async (t) => {
  const c = await open(t);
  c.ask('오류');
  await c.ended('failed');
  const b = await until('단추', () => c.button(TABLE['chat.ide.openConn'], '#statusCard'));
  assert.equal(c.called('chat_open_connect').length, 0);
  b.click();
  assert.equal(c.called('chat_open_connect').length, 1);
  assert.equal(c.all('#statusCard .acts .btn')[0].textContent, TABLE['chat.ide.retry'], '먼저 누를 것은 다시 시도다');
});

test('줄인 답은 글줄 사이에서 자르고, 펴는 단추는 답의 이름 줄에 있다', async (t) => {
  const c = await open(t);
  // 20 높이의 줄이 25 마다 있고, 칸은 88 까지 보인다 — 넷째 줄(75~95)이 걸친다.
  const line = (top) => ({ top, bottom: top + 20, width: 50, height: 20 });
  const cut = (rects, clientHeight) => {
    let at = -1;
    c.document.createTreeWalker = (_, what) => ({ nextNode: () => what === 4 && ++at < rects.length, get currentNode() { return rects[at]; } });
    c.document.createRange = () => ({ selectNodeContents(n) { this.n = n; }, getClientRects() { return [this.n]; } });
    const wrap = { style: { setProperty(k, v) { this[k] = v; } }, clientHeight, getBoundingClientRect: () => ({ top: 0 }) };
    c.run('clipLines')(wrap);
    return wrap.style['max-height'];
  };
  assert.equal(cut([0, 25, 50, 75, 100].map(line), 88), '75px');
  assert.equal(cut([0, 25, 50, 75].map(line), 97), '97px', '걸친 줄이 없으면 그대로다');
  // 한 줄 안에서 높이가 다른 조각: 큰 것의 위로 올리면 작은 것도 함께 가린다.
  assert.equal(cut([line(0), line(25), { ...line(50), top: 48 }, line(50)], 60), '48px');
  assert.equal(cut([{ ...line(0), bottom: 200 }], 88), '88px', '첫 줄까지 가리지는 않는다');

  c.ask('하나');
  await c.ended('done');
  assert.ok(!c.button(TABLE['chat.ide.answerAll'], '#statusCard'), '다 보이는데 펴는 단추가 있다');
  const make = c.document.createElement;
  c.document.createElement = (tag) => { const e = make(tag); if (tag === 'div') Object.assign(e, { scrollHeight: 300, clientHeight: 88 }); return e; };
  c.run('S.lastCardKey = ""; renderCard()');
  const before = c.$('#statusCard .ansClip');
  c.run('dispatchEvent({ type: "resize" })');
  assert.notEqual(c.$('#statusCard .ansClip'), before, '폭이 바뀌었는데 자른 자리를 다시 재지 않는다');
  c.button(TABLE['chat.ide.answerAll'], '#statusCard .who').click();
  assert.ok(!c.$('#statusCard .ansClip'), '펴지지 않았다');
});

/** 일하는 중인 세션 하나. 대화의 높이는 `flow.scrollHeight`, 보이는 높이는 `flow.clientHeight` 로 정하고, 자리는 진짜 창처럼 끝을 넘지 않는다. */
async function working(t) {
  const c = await open(t);
  c.ask('허락 하나');
  await until('묻는 중', () => c.run('S.liveState') === 'asking' && !c.run('S.busy'));
  const flow = c.$('#flow');
  let top = 0;
  const within = (v) => Math.max(0, Math.min(v, flow.scrollHeight - flow.clientHeight));
  Object.defineProperty(flow, 'scrollTop', { get: () => (top = within(top)), set: (v) => { top = within(v); } });
  Object.assign(flow, { scrollHeight: 1000, clientHeight: 300 });
  c.run('toEnd()');
  const again = async () => { c.E.seq++; await c.run('draw()'); };
  return { c, flow, down: c.$('#toBottom'), again, scroll: (v) => { flow.scrollTop = v; flow.fire('scroll'); } };
}

test('창을 줄이면 일하는 중에는 끝에 남고, 쉬는 중에는 끝으로 가는 단추를 둔다', async (t) => {
  const { c, flow, down, scroll } = await working(t);
  flow.clientHeight = 200;
  c.resized(flow);
  assert.deepEqual([flow.scrollTop, down.hidden], [800, true]);
  // 칸이 커지면 브라우저가 자리를 옮긴다. 그 알림은 늦게 와서, 다시 작아진 뒤에 올 수도 있다.
  flow.clientHeight = 400;
  c.resized(flow);
  flow.clientHeight = 200;
  flow.fire('scroll');
  c.resized(flow);
  assert.deepEqual([flow.scrollTop, down.hidden], [800, true]);
  // 커졌다가 그려지기 전에 도로 작아지면 칸의 크기는 달라지지 않고, 옮긴 자리의 알림만 온다.
  flow.clientHeight = 400;
  assert.equal(flow.scrollTop, 600);
  flow.clientHeight = 200;
  c.run('dispatchEvent(new Event("resize"))');
  flow.fire('scroll');
  assert.deepEqual([flow.scrollTop, down.hidden], [800, true]);
  // 입력 칸의 높이를 다시 재는 동안에도 칸이 잠깐 커진다.
  const box = c.$('#input');
  Object.defineProperty(box, 'scrollHeight', { get: () => { flow.clientHeight = 260; return flow.scrollTop && 80; } });
  const set = box.style.setProperty;
  box.style.setProperty = function (k, v) { set.call(this, k, v); if (v !== 'auto') flow.clientHeight = 200; };
  c.type('여러\n줄');
  flow.fire('scroll');
  assert.deepEqual([flow.scrollTop, down.hidden], [800, true]);
  // 카드를 다시 그리는 동안에도 그렇다.
  c.document.midway = () => { flow.clientHeight = 260; assert.equal(flow.scrollTop, 740); flow.clientHeight = 200; };
  c.run('{ const paint = paintCard; paintCard = (...a) => { document.midway(); paint(...a); }; S.lastCardKey = ""; renderCard(); paintCard = paint; }');
  flow.fire('scroll');
  assert.deepEqual([flow.scrollTop, down.hidden], [800, true]);
  // 위를 읽고 있으면 옮기지 않는다.
  scroll(300);
  flow.clientHeight = 150;
  c.resized(flow);
  assert.deepEqual([flow.scrollTop, down.hidden], [300, false]);
  c.SIM.answer(true);
  await until('쉼', () => c.run('S.liveState') === 'idle' && !c.run('S.busy'));
  scroll(850);
  assert.equal(down.hidden, true);
  flow.clientHeight = 100;
  c.resized(flow);
  assert.deepEqual([flow.scrollTop, down.hidden], [850, false]);
});

test('끝으로 가는 단추가 한 줄을 차지해도 생겼다 없어졌다 하지 않는다', async (t) => {
  const { c, flow, down } = await working(t);
  c.SIM.answer(true);
  await until('쉼', () => c.run('S.liveState') === 'idle' && !c.run('S.busy'));
  let room = 300;
  down.offsetHeight = 30;
  Object.defineProperty(flow, 'clientHeight', { get: () => room - (down.hidden ? 0 : 65) });
  for (const [size, at] of [[300, 0], [300, 660], [300, 700], [260, 700], [110, 700], [320, 700], [320, 650]]) {
    room = size;
    flow.scrollTop = at;
    flow.fire('scroll');
    const seen = [];
    // 칸의 크기가 달라질 때마다 알림이 온다. 더 달라지지 않을 때까지 돌린다.
    for (let was = -1; was !== flow.clientHeight && seen.length < 9;) { was = flow.clientHeight; c.resized(flow); seen.push(down.hidden); }
    assert.ok(seen.length <= 3, `크기 ${size}, 자리 ${at}: ${seen}`);
  }
  // 줄였다가 도로 키우면 단추도 도로 없어진다.
  room = 300;
  flow.scrollTop = 1000;
  flow.fire('scroll');
  c.resized(flow);
  c.resized(flow);
  for (const [size, hidden] of [[200, false], [300, true]]) {
    room = size;
    c.resized(flow);
    assert.deepEqual([flow.scrollTop, down.hidden], [700, hidden], `크기 ${size}`);
  }
});

test('브라우저가 앞의 자리를 되살린 것은 굴린 것이 아니다', async (t) => {
  // Chromium 은 칸이 커지며 밀려난 자리를 기억했다가, 도로 작아지면 되돌린다. 크기의 알림보다 새 소식이나 스크롤의 알림이 먼저 올 수 있다.
  for (const first of ['새 소식', '스크롤']) {
    const { c, flow, down, again } = await working(t);
    for (const h of [200, 400]) { flow.clientHeight = h; c.resized(flow); }
    flow.scrollHeight = 1100;
    await again();
    assert.equal(flow.scrollTop, 700);
    flow.clientHeight = 200;
    flow.scrollTop = 800;
    if (first === '스크롤') flow.fire('scroll'); else await again();
    c.resized(flow);
    assert.deepEqual([flow.scrollTop, down.hidden], [900, true], first);
    // 창을 키웠다가 도로 줄이는 사이에 위로 밀린 것도 굴린 것이 아니다.
    flow.clientHeight = 500;
    assert.equal(flow.scrollTop, 600);
    flow.clientHeight = 250;
    c.run('innerHeight = 850');
    if (first === '스크롤') flow.fire('scroll'); else await again();
    c.resized(flow);
    assert.deepEqual([flow.scrollTop, down.hidden], [850, true], first);
    c.SIM.answer(true);
  }
});

test('위로 굴린 때와 칸의 크기가 바뀐 때가 겹쳐도 끝으로 되돌리지 않는다', async (t) => {
  // 입력 칸이 비며 대화의 칸이 커지거나, 카드가 자라 작아진 바로 그때다.
  for (const h of [360, 240]) for (const first of ['새 소식', '스크롤']) {
    const { c, flow, down, again } = await working(t);
    flow.clientHeight = h;
    flow.scrollTop = 400;
    if (first === '스크롤') flow.fire('scroll'); else await again();
    c.resized(flow);
    await again();
    assert.deepEqual([flow.scrollTop, down.hidden], [400, false], `${h} ${first}`);
    c.SIM.answer(true);
  }
});

test('쉬는 중에 창을 줄였다 키우면 브라우저가 옮긴 자리가 아니라 보던 자리에 있다', async (t) => {
  const { c, flow, down } = await working(t);
  c.SIM.answer(true);
  await until('쉼', () => c.run('S.liveState') === 'idle' && !c.run('S.busy'));
  flow.scrollTop = 700;
  flow.fire('scroll');
  flow.clientHeight = 200;
  flow.scrollTop = 747;
  c.resized(flow);
  assert.deepEqual([flow.scrollTop, down.hidden], [700, false]);
  // 카드는 창이 커진 뒤에 자란다. 그 앞에 대화의 칸이 더 커져 자리가 밀린다.
  assert.ok(c.$('#statusCard .ansClip'));
  c.document.midway = () => { flow.clientHeight = 300; };
  c.run('{ const paint = paintCard; paintCard = (...a) => { document.midway(); paint(...a); }; }');
  flow.clientHeight = 380;
  assert.equal(flow.scrollTop, 620);
  c.run('dispatchEvent(new Event("resize"))');
  assert.deepEqual([flow.scrollTop, down.hidden], [700, true]);
  // 크기가 바뀐 알림보다 사람이 굴린 것이 먼저면 굴린 자리에 둔다.
  flow.scrollTop = 640;
  c.run('dispatchEvent(new Event("resize"))');
  c.resized(flow);
  assert.deepEqual([flow.scrollTop, down.hidden], [640, false]);
});

test('줄을 펴서 끝이 밀려나면 글을 치거나 새 소식이 와도 그 자리에 있고, 접으면 다시 끝을 따라간다', async (t) => {
  const { c, flow, down, again } = await working(t);
  let more = 0;
  Object.defineProperty(flow, 'scrollHeight', { get: () => 1000 + more + 10 * c.all('#flow .row .body').length + 400 * c.all('#flow .row .body').some((b) => b.textContent !== '…') });
  const all = (key) => c.button(TABLE[key], '#flow').click();
  const row = () => c.all('#flow .row .hd').find((h) => h.querySelector('.chev')).click();
  for (const [open, fold] of [[row, row], [() => all('chat.ide.expandAll'), () => all('chat.ide.collapseAll')]]) {
    // 내용은 늦게 온다. 그때까지는 거의 길어지지 않는다.
    open();
    await until('내용', () => flow.scrollHeight > 1400 && !down.hidden);
    assert.equal(flow.scrollTop, 700);
    c.type('다음');
    await until('쓰는 중', () => c.run('S.writing && !S.busy'));
    await again();
    assert.equal(flow.scrollTop, 700);
    c.type('');
    await until('빔', () => c.run('!S.writing && !S.busy'));
    fold();
    assert.deepEqual([flow.scrollTop, down.hidden], [700, true]);
  }
  more = 100;
  await again();
  assert.equal(flow.scrollTop, 800);
  // 펴 둔 줄이 저절로 다시 그려진 것은 편 것이 아니다. 따라가던 끝을 놓치지 않는다.
  row();
  await until('내용', () => !down.hidden);
  down.click();
  c.run('S.toolCache.clear(); S.rowHash.clear(); renderFlow()');
  more = 200;
  await until('다시 읽음', () => flow.scrollHeight > 1600);
  await new Promise((r) => setTimeout(r, 20));
  assert.ok(down.hidden && c.run('S.follow'));
  c.SIM.answer(true);
});

test('쓰는 중인지만 알릴 때는 자리를 옮기지 않는다', async (t) => {
  const { c, flow, again } = await working(t);
  // 펴 둔 줄의 내용은 늦게 와서, 아무 알림 없이 길어진다.
  flow.scrollHeight = 1400;
  c.type('다음');
  await until('쓰는 중', () => c.run('S.writing && !S.busy'));
  assert.equal(flow.scrollTop, 700);
  await again();
  assert.equal(flow.scrollTop, 1100);
  c.SIM.answer(true);
});

test('굴린 알림보다 새 소식이 먼저 와도 끝으로 되돌리지 않고, 굴리지 않았으면 끝을 따라간다', async (t) => {
  const { flow, down, again, c } = await working(t);
  flow.scrollHeight = 1400;
  await again();
  assert.equal(flow.scrollTop, 1100, '끝을 따라가지 않는다');
  // 칸이 커지거나 내용이 줄어 브라우저가 자리를 옮긴 것은 굴린 것이 아니다.
  flow.clientHeight = 500;
  assert.equal(flow.scrollTop, 900);
  await again();
  flow.scrollHeight = 1200;
  await again();
  flow.scrollHeight = 1500;
  await again();
  assert.deepEqual([flow.scrollTop, down.hidden], [1000, true]);
  // 스크롤의 알림은 아직 오지 않았다.
  flow.scrollTop = 400;
  flow.scrollHeight = 1800;
  await again();
  assert.deepEqual([flow.scrollTop, down.hidden], [400, false]);
  down.click();
  flow.scrollHeight = 2000;
  await again();
  assert.equal(flow.scrollTop, 1500);
  c.SIM.answer(true);
});

test('탭을 바꾸거나 대화를 가려도 굴려 둔 자리를 잃지 않는다', async (t) => {
  const { c, flow, again, scroll } = await working(t);
  const live = c.E.id;
  scroll(300);
  // 좁은 창에서 "바뀐 파일"을 보면 대화의 칸은 크기가 없다. 다시 보이면 브라우저가 앞의 자리로 돌려놓는다.
  Object.assign(flow, { clientHeight: 0, scrollHeight: 0 });
  c.resized(flow);
  await again();
  Object.assign(flow, { clientHeight: 300, scrollHeight: 1000, scrollTop: 300 });
  c.resized(flow);
  await again();
  assert.equal(flow.scrollTop, 300);
  // 아직 읽지 않은 세션은 비어 있다. 그동안 온 알림이 자리를 덮어쓰지 않는다.
  c.run('Object.assign(keepOf("sort"), { scroll: 200, follow: false })');
  const look = c.SIM.api.chat_session_look;
  let go;
  c.SIM.api.chat_session_look = async (a) => { await new Promise((r) => { go = r; }); return look(a); };
  c.run('goTab("sort")');
  flow.scrollHeight = 300;
  flow.fire('scroll');
  c.resized(flow);
  await again();
  await until('읽는 중', () => go);
  flow.scrollHeight = 1000;
  go();
  await until('읽음', () => c.run('S.looked.has("sort")'));
  assert.equal(flow.scrollTop, 200);
  assert.equal(c.run(`keepOf("${live}").scroll`), 300);
  c.run(`goTab("${live}")`);
  assert.equal(flow.scrollTop, 300);
  c.SIM.answer(true);
});

test('대화를 가린 채 탭을 바꾸거나 일이 끝나도, 다시 보이면 제자리에 있다', async (t) => {
  const { c, flow, again, scroll } = await working(t);
  const live = c.E.id;
  // 가려지면 크기도 자리도 없다. 다시 보이면 브라우저는 가리기 앞의 자리로 돌려놓는다 — 그사이 탭을 바꿨으면 남의 자리다.
  let was;
  const hide = () => { was = flow.scrollTop; Object.assign(flow, { clientHeight: 0, scrollHeight: 0 }); c.resized(flow); };
  const show = async (news) => { Object.assign(flow, { clientHeight: 300, scrollHeight: 1000 }); flow.scrollTop = was; if (news) await again(); c.resized(flow); };
  scroll(120);
  c.run('goTab("sort")');
  await until('읽음', () => c.run('S.looked.has("sort")'));
  scroll(300);
  for (const news of [false, true]) {
    hide();
    c.run(`goTab("${live}")`);
    await show(news);
    assert.equal(flow.scrollTop, 120);
    c.run('goTab("sort")');
    assert.equal(flow.scrollTop, 300);
  }
  c.run(`goTab("${live}")`);
  assert.equal(flow.scrollTop, 120);
  // 가린 동안 끝난 일은 다시 보일 때 시킨 말로 간다. 그 줄은 보이는 자리보다 200 위에 있다.
  scroll(700);
  hide();
  c.SIM.answer(true);
  await until('쉼', () => c.run('S.liveState') === 'idle' && !c.run('S.busy'));
  const q = c.run('S.rowNodes.get(curBlocks().find((b) => b.kind === "question").id)');
  q.getBoundingClientRect = () => ({ top: -200 });
  await show(false);
  assert.equal(flow.scrollTop, 492);
  // 끝을 보다가 가리기만 했으면 끝에 있다.
  scroll(700);
  hide();
  await show(false);
  assert.equal(flow.scrollTop, 700);
});

test('다른 탭을 보는 사이에 끝난 세션으로 돌아와 글을 쳐도 보던 자리에 있다', async (t) => {
  const { c, flow, down, again } = await working(t);
  const live = c.E.id;
  c.run('newTab()');
  c.SIM.answer(true);
  await until('쉼', () => c.run('S.liveState') === 'idle' && !c.run('S.busy'));
  flow.scrollTop = 0;
  // 시킨 말이 맨 위라 옮길 것이 없고, 그래서 스크롤의 알림도 오지 않는다.
  c.run(`goTab("${live}")`);
  assert.deepEqual([flow.scrollTop, down.hidden], [0, false]);
  c.type('다음 일');
  await again();
  assert.equal(flow.scrollTop, 0);
});

test('보낸 뒤 칸이 비며 대화의 자리가 커져도 새 답을 따라간다', async (t) => {
  const c = await open(t);
  c.ask('하나 짧게');
  await c.ended('done');
  const flow = c.$('#flow');
  Object.assign(flow, { scrollHeight: 1000, clientHeight: 300, scrollTop: 100 });
  flow.fire('scroll');
  const view = c.SIM.api.chat_view;
  let held = [];
  c.ask('허락 둘');
  c.SIM.api.chat_view = async (a) => { await new Promise((r) => held.push(r)); return view(a); };
  await until('칸이 빔', () => c.$('#input').value === '');
  flow.clientHeight = 340;
  c.resized(flow);
  c.SIM.api.chat_view = view;
  held.forEach((f) => f());
  flow.scrollHeight = 1200;
  await until('묻는 중', () => c.run('S.liveState') === 'asking' && !c.run('S.busy'));
  assert.ok(flow.scrollTop >= 860, String(flow.scrollTop));
  assert.ok(c.run('S.follow') && c.$('#toBottom').hidden);
  c.SIM.answer(true);
});

test('끝난 일은 시킨 말부터 보이고, 바로 다시 그려도 그 자리에 있다', async (t) => {
  const c = await open(t);
  const make = c.document.createElement;
  // 줄은 모두 보이는 자리보다 500 위에 있다.
  c.document.createElement = (tag) => { const e = make(tag); e.getBoundingClientRect = () => ({ top: -500 }); return e; };
  const flow = c.$('#flow');
  Object.assign(flow, { scrollHeight: 1000, clientHeight: 100 });
  c.ask('하나');
  await c.ended('done');
  await until('올라감', () => flow.scrollTop === 492);
  // 스크롤의 알림은 아직 오지 않았다.
  c.E.seq++;
  await c.run('draw()');
  assert.equal(flow.scrollTop, 492);
  assert.ok(!c.$('#toBottom').hidden);
});

/** 같은 요소인가. `assert.equal` 에 요소를 주면 틀렸을 때 화면 전체를 글로 펴느라 끝나지 않는다. */
function same(a, b) {
  const name = (e) => (e ? `${e.tagName}#${e.id} ${e.textContent.slice(0, 40)}` : String(e));
  assert.ok(a === b, `${name(a)} ≠ ${name(b)}`);
}

/** 한 요소의 글이 바뀐 차례. 화면 읽기가 듣는 것이다. */
function heard(c, id) {
  const box = c.$(id), said = [];
  const own = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(box), 'textContent');
  Object.defineProperty(box, 'textContent', { get() { return own.get.call(this); }, set(v) { own.set.call(this, v); if (v) said.push(v); } });
  return said;
}

test('파일 목록에서 고르는 것이 읽히고, 닫으면 여느 입력 칸이다', async (t) => {
  const c = await open(t);
  await until('열림', () => c.E.id && c.run('S.viewing') === c.E.id);
  const input = c.$('#input'), list = () => c.$('#atList');
  const attrs = ['role', 'aria-expanded', 'aria-controls', 'aria-activedescendant'];
  const plain = () => attrs.every((k) => input.getAttribute(k) === null);
  assert.ok(plain());
  c.type('고쳐 줘 @s');
  await until('목록', () => list() && !list().hidden);
  assert.equal(list().getAttribute('role'), 'listbox');
  assert.equal(list().getAttribute('aria-label'), TABLE['chat.ide.atFiles']);
  assert.deepEqual(attrs.slice(0, 3).map((k) => input.getAttribute(k)), ['combobox', 'true', 'atList']);
  const now = () => c.document.getElementById(input.getAttribute('aria-activedescendant'));
  const rows = list().children;
  assert.ok(rows.length > 1 && rows.every((r) => r.getAttribute('role') === 'option' && r.getAttribute('tabindex') === '-1'));
  same(now(), rows[0]);
  c.key('ArrowDown', { on: input });
  same(now(), rows[1]);
  assert.deepEqual(rows.map((r) => r.getAttribute('aria-selected')).slice(0, 2), ['false', 'true']);
  // 조합하는 중의 Enter 는 고르지 않는다.
  c.key('Enter', { on: input, isComposing: true });
  c.key('Enter', { on: input, keyCode: 229 });
  assert.equal(input.value, '고쳐 줘 @s');
  // 줄어든 목록의 첫째는 새로 읽힌다.
  c.key('ArrowUp', { on: input });
  same(now(), rows[0]);
  const old = input.getAttribute('aria-activedescendant');
  c.type('고쳐 줘 @sess');
  await until('줄어듦', () => list().children.length < rows.length);
  same(now(), list().children[0]);
  assert.notEqual(input.getAttribute('aria-activedescendant'), old);
  c.type('고쳐 줘 @없는파일');
  await until('없음', () => list().hidden && plain());
  c.type('고쳐 줘 @sess');
  await until('다시', () => !list().hidden);
  c.key('Escape', { on: input });
  assert.ok(list().hidden && plain());
  c.type('고쳐 줘 @sess');
  await until('또', () => !list().hidden);
  c.key('Enter', { on: input });
  assert.ok(input.value.endsWith('@src/auth/session.ts ') && plain());
});

test('탭 줄에는 탭만 있고, 화살표로 옮기고 Delete 로 닫는다', async (t) => {
  const c = await open(t, '', { 'omk.tabs': JSON.stringify(['sort']) });
  await until('두 탭', () => c.all('#tabList .tab').length === 2 && c.E.id);
  const list = c.$('[role="tablist"]');
  const tabs = () => c.all('#tabList [role="tab"]');
  const on = () => c.$('#tabList [role="tab"][aria-selected="true"]');
  assert.equal(list.getAttribute('aria-label'), TABLE['chat.ide.sessions']);
  // 읽히는 것 가운데 탭이 아닌 것이 없고, Tab 으로는 고른 탭 하나에만 선다.
  const read = c.all('[role="tablist"] button, [role="tablist"] [role="img"]').filter((e) => e.getAttribute('role') !== 'tab' && e.getAttribute('aria-hidden') !== 'true');
  assert.equal(read.length, 0);
  assert.ok(!c.$('[role="tablist"]').contains($new(c)));
  assert.equal(c.all('#tabList button').filter((b) => b.getAttribute('tabindex') !== '-1').map((b) => b.id).join(), on().id);
  assert.equal(c.$('#main').getAttribute('aria-labelledby'), on().id);
  assert.equal(on().getAttribute('aria-setsize'), '2');
  on().focus();
  const first = on().id;
  c.key('ArrowRight');
  assert.notEqual(on().id, first);
  same(c.document.activeElement, on());
  assert.equal(c.$('#main').getAttribute('aria-labelledby'), on().id);
  c.key('ArrowLeft');
  assert.equal(on().id, first);
  // 누르고 있어도 더 닫지 않는다. 맥 자판의 delete 는 Backspace 다.
  c.key('ArrowRight');
  c.key('Delete', { repeat: true });
  assert.equal(tabs().length, 2);
  $new(c).click();
  assert.equal(tabs().length, 3);
  on().focus();
  c.key('Backspace');
  assert.equal(tabs().length, 2);
  same(c.document.activeElement, on());
  c.key('Delete');
  assert.equal(tabs().length, 1);
  same(c.document.activeElement, on());
});

test('탭을 닫아도 쓰던 글은 다시 열면 돌아온다', async (t) => {
  const c = await open(t);
  const on = () => c.$('#tabList [role="tab"][aria-selected="true"]');
  const input = () => c.$('#input').value;
  // 지우는 키로 닫든 × 로 닫든 같다.
  for (const close of [() => { on().focus(); c.key('Backspace'); }, () => on().parentNode.querySelector('.x').click()]) {
    await c.past('할 일 목록 정렬');
    await until('지난 세션', () => c.run('S.viewing') === 'sort');
    c.type('쓰던 글');
    close();
    assert.ok(!c.run('openTabs().includes("sort")'), '닫히지 않았다');
    assert.notEqual(input(), '쓰던 글', '다른 탭에 나왔다');
    await c.past('할 일 목록 정렬');
    assert.equal(input(), '쓰던 글');
    c.type('');
    close();
    assert.ok(!c.run('S.keep.has("sort")'), '쓴 것이 없으면 남길 것도 없다');
  }
  // 새 탭도 같다.
  $new(c).click();
  c.type('새 글');
  on().focus();
  c.key('Backspace');
  assert.notEqual(input(), '새 글');
  $new(c).click();
  assert.equal(input(), '새 글');
});

test('아무것도 시키지 않은 세션을 닫으면 쓰던 글은 새 탭에 남는다', async (t) => {
  const c = await open(t);
  const live = c.run('S.liveId');
  assert.ok(live && !c.run('S.liveBlocks.some((b) => b.kind === "question") || S.titles.has(S.liveId)'), '시험의 앞이 다르다');
  $new(c).click();
  c.type('앞의 글');
  c.run(`goTab(${JSON.stringify(live)})`);
  c.type('뒤의 글');
  c.run(`closeTab(${JSON.stringify(live)})`);
  if (c.run('S.viewing') !== null) $new(c).click();
  assert.equal(c.$('#input').value, '앞의 글\n뒤의 글');
});

test('일하는 세션을 Delete 로 닫으면 먼저 묻고, 그만두면 탭으로 돌아온다', async (t) => {
  const c = await open(t);
  c.ask('허락 하나');
  await until('묻는 중', () => c.E.state === 'asking' && c.run('S.liveState') === 'asking');
  const on = () => c.$('#tabList [role="tab"][aria-selected="true"]');
  assert.ok(on().getAttribute('aria-label').endsWith(`, ${TABLE['chat.state.asking']}`));
  assert.equal(c.$('#tabList .st.wait').getAttribute('aria-hidden'), 'true');
  const ask = () => c.$('#tabs [role="alertdialog"]');
  for (const leave of [() => c.key('Escape'), () => c.document.activeElement.click()]) {
    on().focus();
    c.key('Delete');
    assert.ok(ask() && !c.$('[role="tablist"]').contains(ask()));
    // 이어서 누른 Enter 로 멈추지 않게, 초점은 그만두기에 선다.
    assert.equal(c.document.activeElement.textContent, TABLE['chat.ide.cancel']);
    leave();
    assert.ok(!ask());
    same(c.document.activeElement, on());
  }
  assert.equal(c.called('chat_stop').length, 0);
  on().focus();
  c.key('Delete');
  c.button(TABLE['chat.ide.stopCloseYes'], '#tabs').click();
  assert.equal(c.called('chat_stop').length, 1);
  assert.ok(!ask());
});

test('두 칸의 폭을 키보드로도 바꾸고, 지금의 폭을 말한다', async (t) => {
  const c = await open(t);
  const grip = c.$('#gripR');
  const now = () => Number(grip.getAttribute('aria-valuenow'));
  const css = () => c.$('#main').style.set.get('--right');
  assert.deepEqual(['role', 'tabindex', 'aria-controls', 'aria-valuemin', 'aria-valuemax'].map((k) => grip.getAttribute(k)), ['separator', '0', 'right', '25', '75']);
  c.$('#center').offsetWidth = 600;
  c.$('#right').offsetWidth = 400;
  c.resized(c.$('#right'));
  assert.equal(now(), 40);
  // 막대가 왼쪽으로 가면 오른쪽 칸이 넓어진다.
  for (const [key, to] of [['ArrowLeft', 45], ['ArrowRight', 40], ['Home', 25], ['ArrowRight', 25], ['End', 75], ['ArrowLeft', 75]]) {
    assert.equal(c.key(key, { on: grip }), false, key);
    assert.deepEqual([now(), css()], [to, String(to)], key);
  }
  assert.equal(c.key('Tab', { on: grip }), true);
  assert.equal(c.key('ArrowRight', { on: grip, metaKey: true }), true);
  assert.equal(now(), 75);
  grip.fire('dblclick');
  assert.equal(css(), undefined);
  assert.equal(now(), 40);
});

test('상태가 바뀌면 한 번만 말하고, 흐르는 답과 도구는 읽지 않는다', async (t) => {
  const c = await open(t);
  await until('열림', () => c.E.id && c.run('S.viewing') === c.E.id);
  const [soft, now] = [heard(c, '#live'), heard(c, '#liveNow')];
  c.ask('짧게');
  await c.ended('done');
  await until('끝', () => soft.at(-1) === TABLE['chat.ide.stDone']);
  assert.deepEqual(soft.filter((x) => x === TABLE['chat.ide.stWork']).length, 1, soft.join());
  assert.equal(soft.filter((x) => x === TABLE['chat.ide.stDone']).length, 1);
  assert.deepEqual(now, []);
  for (const e of c.all('#flow, #flow [aria-live], #flow [role="alert"], #flow [role="status"], #flow [role="log"], #statusCard [role="alert"]')) assert.equal(e.id, 'flow');
  assert.equal(c.$('#flow').getAttribute('role'), 'region');
  assert.equal(c.$('#live').getAttribute('role'), 'status');
  assert.equal(c.$('#liveNow').getAttribute('role'), 'alert');
});

test('허락이 필요하면 무엇인지와 함께 곧바로 한 번 말한다', async (t) => {
  const c = await open(t);
  await until('열림', () => c.E.id && c.run('S.viewing') === c.E.id);
  const [soft, now] = [heard(c, '#live'), heard(c, '#liveNow')];
  c.ask('허락 하나');
  await until('묻는 중', () => c.run('S.liveState') === 'asking' && now.length);
  assert.equal(now.length, 1);
  assert.ok(now[0].startsWith(`${TABLE['chat.ide.stWait']}: `) && now[0].includes(c.text('#statusCard .cmd1')), now[0]);
  assert.ok(!soft.includes(TABLE['chat.ide.stWait']));
  // 다시 그리거나 다른 탭을 보아도 되풀이하지 않는다.
  c.run('S.lastCardKey = ""; renderCard();');
  $new(c).click();
  c.all('#tabList [role="tab"]')[0].click();
  assert.equal(now.length, 1);
  // 쉬지 않고 이어진 물음은 새 물음이다.
  c.run('S.view.running = [{ id: 9001, op: "cmd", name: "exec", shown: "둘째 명령" }]; applyView(); renderCard();');
  assert.equal(now.length, 2);
  assert.ok(now[1].endsWith('둘째 명령'));
  // 다른 탭을 보는 동안 온 새 물음도 말한다.
  $new(c).click();
  c.run('S.view.running = [{ id: 9002, op: "cmd", name: "exec", shown: "셋째 명령" }]; applyView(); renderCard();');
  assert.equal(now.length, 3);
});

test('실패의 까닭은 카드를 다시 그려도 한 번만 말한다', async (t) => {
  const c = await open(t);
  await until('열림', () => c.E.id && c.run('S.viewing') === c.E.id);
  const soft = heard(c, '#live');
  c.ask('오류');
  await c.ended('failed');
  await until('실패', () => soft.some((x) => x.includes('500')));
  c.run('S.lastCardKey = ""; renderCard(); S.lastCardKey = ""; renderCard();');
  assert.equal(soft.filter((x) => x.startsWith(TABLE['chat.ide.stErr'])).length, 1, soft.join(' / '));
  assert.equal(c.all('#statusCard [role="alert"], #flow [role="alert"]').length, 0);
});

test('초점의 테는 바탕과 3 이상 차이 난다 — 강조색 단추에서도', () => {
  const css = read(`${UI}chat.css`), other = read(`${UI}windows.css`);
  const lum = (hex) => {
    const h = hex.length === 4 ? [...hex.slice(1)].map((x) => x + x) : hex.slice(1).match(/../g);
    const [r, g, b] = h.map((x) => parseInt(x, 16) / 255).map((v) => (v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4));
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  const far = (a, b) => { const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p); return (x + 0.05) / (y + 0.05); };
  // 색을 적은 줄마다 본다. 어두움과 밝음이 한 줄씩이다.
  const sets = [css, other].map((s) => [...s.matchAll(/--bg:#[^}]*--acc:[^}]*/g)].map((m) => Object.fromEntries([...m[0].matchAll(/--([\w-]+):(#[0-9a-f]{3,6})\b/g)].map((x) => [x[1], x[2]]))));
  assert.ok(sets[0].length >= 4 && sets[1].length === 2);
  for (const v of sets.flat()) {
    for (const on of ['bg', 'panel', 'panel2', 'panel3', 'sel', 'acc-soft', 'code', 'add-bg', 'del-bg']) assert.ok(far(v.acc, v[on]) >= 3, `${on} ${far(v.acc, v[on]).toFixed(2)}`);
    assert.ok(far(v['acc-tx'], v.acc) >= 3, 'acc');
  }
  // 입력 칸의 테는 바깥 상자가 그린다. 새 모양의 여느 테가 덮지 않는다.
  assert.ok(css.includes('html[data-look="dev"] #composer .box:focus-within{border-color:var(--acc)}'));
  // 안쪽에 두르는 창에서는 강조색으로 채운 단추의 테가 글자의 색이다.
  assert.match(css, /\.btn\.primary:focus-visible,#send:focus-visible\{outline-color:var\(--acc-tx\)\}/);
});

test('다시 그려도 초점이 같은 단추에 남고, 막히거나 없어지면 그 곁에 선다', async (t) => {
  const c = await open(t, 'start=');
  const at = () => c.document.activeElement;
  const line = (title) => c.all('#pastPop .pastLine').find((r) => r.textContent.includes(title));
  c.$('#pastBtn').click();
  await until('목록', () => line('할 일 목록') && line('긴 세션'));
  const said = heard(c, '.pastSaid');
  line('할 일 목록').querySelector('.pastDel').focus();
  at().click();
  // 막힌 동안에는 그 줄에 있고, 위에 생긴 단추로 밀리지 않는다.
  await until('물음', () => c.E.deleting === 'asked' && c.text('.pastSaid').includes(TABLE['chat.state.asking']));
  same(at(), line('할 일 목록').querySelector('.pastRow'));
  c.SIM.answer(true);
  await until('지움', () => c.text('.pastSaid') === TABLE['chat.past.deleted'].replace('%ld', '1'));
  assert.ok(line('긴 세션').contains(at()), at().textContent);
  // 목록만 바뀌면 지운 결과를 다시 말하지 않는다.
  const kept = c.$('.pastSaid').children[0];
  c.run('S.pastData = { ...S.pastData, skipped: 3 }; renderPast();');
  same(c.$('.pastSaid').children[0], kept);
  assert.equal(said.length, 0);
  c.key('Escape');
  same(at(), c.$('#pastBtn'));
});

test('상태 줄의 창을 닫거나 앞의 것이 사라져도 초점이 사라지지 않는다', async (t) => {
  const c = await open(t);
  await until('열림', () => c.E.id && c.run('S.viewing') === c.E.id);
  Object.assign(c.E, { update: { version: '0.16.0' }, servers: ['web'] });
  c.run('dispatchEvent(new Event("redraw"))');
  await until('새 버전', () => c.$('#whereUpdate button') && c.$('#whereServers button'));
  const at = () => c.document.activeElement;
  c.$('#whereUpdate button').focus();
  at().click();
  c.$('#whereUpdate .pop button').focus();
  c.key('Escape');
  same(at(), c.$('#whereUpdate button'));
  c.$('#whereBox button').focus();
  c.E.servers = [];
  c.run('dispatchEvent(new Event("redraw"))');
  await until('사라짐', () => !c.$('#whereServers button'));
  same(at(), c.$('#whereBox button'));
});

test('넘친 탭의 목록을 닫으면 여는 단추로, 고르면 그 탭으로 간다', async (t) => {
  const c = await open(t);
  await until('열림', () => c.E.id && c.run('S.viewing') === c.E.id && c.run('S.restored === null'));
  c.run('window.innerWidth = 500; setTabs([S.liveId, "z1", "z2"]); S.lastTabsKey = ""; renderTabs();');
  const at = () => c.document.activeElement;
  for (const [end, there] of [[() => c.key('Escape'), () => c.$('#overflowBtn')], [() => at().click(), () => c.$('#tab-z1')]]) {
    c.$('#overflowBtn').focus();
    at().click();
    c.all('.tabPop button')[0].focus();
    end();
    assert.ok(!c.$('.tabPop'));
    same(at(), there());
  }
});

test('지울 수 없는 까닭은 누를 때 곧바로 말한다', async (t) => {
  const c = await open(t);
  await until('열림', () => c.E.id && c.run('S.viewing') === c.E.id);
  c.$('#pastBtn').click();
  await until('목록', () => c.all('.pastDel').length);
  c.run('S.sessions[0].state = "busy"; S.lastPastKey = ""; renderPast();');
  const now = heard(c, '#liveNow');
  c.all('.pastDel')[0].click();
  assert.deepEqual(now, [TABLE['chat.past.busyWhy']]);
  c.all('.pastDel')[0].click();
  assert.equal(c.text('#liveNow'), '');
  assert.equal(c.called('chat_sessions_delete').length, 0);
});
