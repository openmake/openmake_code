// 대화 창 — Rust 가 준 조각을 그리기만 한다. 받은 글은 el() 로 글자로만 넣는다.
let seq = 0;
let blocks = [];
let busy = false;
let again = false;
let state = 'none';
let sending = false;
let firstDraw = true;
let follow = true;
let told = 0; // 되돌린 결과를 읽어 준 마지막 조각
let heard = 0; // 여기까지의 오류는 읽어 주었다
let pastAt = null; // 지난 대화의 마지막 값
let pastDrawn = '';
let pastOpened = null; // 판을 연 뒤 처음 받은 `opened` — 늘면 이 판에서 연 것이다
let pastWords = null; // 마지막으로 찾은 말. 실패했으면 비워 다시 찾을 수 있게 한다
let pastFolder = null;
let pastFail = ''; // 부름의 실패 — 사람이 다시 부를 때 지운다
let pastTold = ''; // 판에 적어 둔 말
let pastLost = false; // 목록을 읽지 못했다 — 다시 읽히면 지운다
let pastTimer = null;
let pastTurn = 0; // 판을 열 때마다 는다 — 그 앞의 부름의 답은 버린다
let pastBusy = false;
let pastAgain = false;
let sideBy = null;
let sideTurn = 0; // 범위나 대화가 바뀌면 는다 — 그 앞의 부름의 답은 버린다
let sideBusy = false;
let sideAgain = false;
let sideAsking = false;
let sideCan = { undo: false, redo: false };
const sideExpanded = new Set();
let shownLines = '[]';
let unsaid = ''; // 아직 읽어 주지 않은 여는 알림

const STATE = {
  opening: 'chat.state.opening',
  running: 'chat.state.running',
  asking: 'chat.state.asking',
  stopping: 'chat.state.stopping'
};
const TOOL = {
  running: 'chat.tool.running',
  done: 'chat.tool.done',
  failed: 'chat.tool.failed'
};
const MARK = { running: '…', done: '✓', failed: '✗' };
const LOOK = { question: 'ask', tool: 'tool', changed: 'changed', undone: 'changed', error: 'error' };
const TODO = {
  pending: 'chat.todo.pending',
  doing: 'chat.todo.doing',
  done: 'chat.todo.done'
};
const TODO_MARK = { pending: '○', doing: '▶', done: '✓' };
const SIDE_MARK = ['add', 'remove', 'same', 'skip'];
const NARROW = matchMedia('(max-width: 859px)'); // style.css 의 것과 같은 너비

/** 실패는 앱이 끝나는 중일 때뿐이다. 결과는 다음 `redraw` 로 보이므로 여기서 할 일이 없다. */
function quiet() {}

function button(label, go) {
  const b = el('button', '', label);
  b.type = 'button';
  b.addEventListener('click', go);
  return b;
}

function runs(parent, list) {
  (list || []).forEach(function (r) {
    const node = el(r.bold ? 'strong' : r.code ? 'code' : 'span', '', r.bold && r.code ? '' : r.s || '');
    if (r.bold && r.code) {
      node.appendChild(el('code', '', r.s || ''));
    }
    parent.appendChild(node);
  });
}

function partNode(p) {
  if (!p || typeof p.t !== 'string') {
    return null;
  }
  if (p.t === 'p') {
    const n = el('p', 'block');
    runs(n, p.runs);
    return n;
  }
  if (p.t === 'h') {
    const n = el(p.level <= 2 ? 'h2' : 'h3', 'block');
    runs(n, p.runs);
    return n;
  }
  if (p.t === 'li') {
    const n = el('p', 'block d' + Math.min(5, Math.max(0, p.depth || 0)));
    n.appendChild(el('span', '', (p.mark || '') + ' '));
    runs(n, p.runs);
    return n;
  }
  if (p.t === 'quote') {
    const n = el('blockquote', 'block');
    runs(n, p.runs);
    return n;
  }
  if (p.t === 'code') {
    const wrap = el('div', 'block code');
    if (p.lang) {
      wrap.appendChild(el('div', 'note', p.lang));
    }
    wrap.appendChild(el('pre', '', p.text || ''));
    return wrap;
  }
  if (p.t === 'rule') {
    return el('hr', '');
  }
  return null;
}

function blockNode(b) {
  const look = Object.hasOwn(LOOK, b.kind) ? ' ' + LOOK[b.kind] : '';
  const wrap = el('div', 'block' + look + (b.depth === 1 ? ' depth1' : ''));
  wrap.dataset.id = String(b.id);
  if (b.depth === 1) {
    wrap.setAttribute('role', 'group');
    wrap.setAttribute('aria-label', t('chat.subagent'));
  }
  if (b.kind === 'question') {
    wrap.appendChild(el('div', 'who', t('chat.me')));
    wrap.appendChild(el('div', 'say', b.text || ''));
  } else if (b.kind === 'answer') {
    wrap.appendChild(el('div', 'who', t('chat.answer')));
    (b.parts || []).forEach(function (p) {
      const n = partNode(p);
      if (n) {
        wrap.appendChild(n);
      }
    });
  } else if (b.kind === 'tool') {
    const failed = b.state === 'failed';
    let text = '';
    if (b.result) {
      text = b.result + (failed ? ' ' + t('chat.tool.failed') : '');
    } else if (failed) {
      text = t('chat.tool.unfinished');
    } else if (Object.hasOwn(TOOL, b.state)) {
      text = t(TOOL[b.state]);
    }
    // 상태 글자는 눈에만 보인다. 같은 뜻이 끝의 글에 있다.
    const mark = el('span', 'mark' + (failed ? ' bad' : ''), Object.hasOwn(MARK, b.state) ? MARK[b.state] : '');
    mark.setAttribute('aria-hidden', 'true');
    wrap.appendChild(mark);
    wrap.appendChild(el('span', 'name', b.name || ''));
    wrap.appendChild(el('span', 'target', b.shown || ''));
    wrap.appendChild(el('span', 'result' + (failed ? ' bad' : ''), text));
  } else if (b.kind === 'changed') {
    wrap.appendChild(el('div', 'title', t('chat.changed', (b.files || []).length)));
    (b.files || []).forEach(function (f) {
      const row = el('div', 'file');
      row.appendChild(el('span', 'path', f.path || ''));
      if (f.new) {
        row.appendChild(el('span', 'badge green', t('chat.file.new')));
      }
      if (f.deleted) {
        row.appendChild(el('span', 'badge gray', t('chat.file.deleted')));
      } else {
        row.appendChild(el('span', 'good', '+' + (f.added || 0)));
        row.appendChild(el('span', 'bad', '−' + (f.removed || 0)));
      }
      wrap.appendChild(row);
    });
    const tips = el('div', 'tips');
    if (b.commands) {
      tips.appendChild(el('div', 'note', t('chat.changed.commands')));
    }
    const view = button(t('chat.side.view'), function () { sideView(b.id, view); });
    tips.appendChild(view);
    wrap.appendChild(tips);
  } else if (b.kind === 'undone') {
    undoneFill(wrap, b);
  } else if (b.kind === 'note') {
    wrap.appendChild(say(el('div', 'note'), b));
  } else if (b.kind === 'error') {
    wrap.appendChild(el('strong', 'bad', t('chat.error') + ' '));
    say(wrap, b);
    if (b.action === 'connect') {
      wrap.appendChild(button(t('chat.connect'), function () { invoke('chat_open_connect').catch(quiet); }));
    } else if (b.action === 'new') {
      const btn = button(t('chat.new'), function () { invoke('chat_new').catch(quiet); });
      btn.dataset.act = 'new';
      wrap.appendChild(btn);
    }
  } else {
    return null;
  }
  return wrap;
}

// ── 옆 판: 바뀐 파일 ──
/** 비교 하나를 편 것. 길 수 있어 펼 때 만든다. */
function sideDetail(f) {
  const box = el('div', 'detail');
  if ((f.blocks || []).length > 0) {
    const pre = el('pre', '');
    pre.tabIndex = 0; // 옆으로 미는 것을 글쇠로도
    f.blocks.forEach(function (b) {
      pre.appendChild(rows(SIDE_MARK.includes(b.mark) ? b.mark : 'same', b.text || ''));
    });
    box.appendChild(pre);
  }
  if (f.cut) {
    box.appendChild(el('div', 'note', t('chat.side.cut')));
  }
  return box;
}

function sideFile(f) {
  const item = el('div', 'item');
  item.dataset.path = f.path || '';
  const none = f.state === 'norecord' || f.state === 'unread';
  const opens = !none && ((f.blocks || []).length > 0 || f.cut);
  const row = el(opens ? 'button' : 'div', 'file');
  const mark = el('span', 'mark', opens ? '▸' : '');
  mark.setAttribute('aria-hidden', 'true');
  row.appendChild(mark);
  row.appendChild(el('span', 'path', f.path || ''));
  if (f.state === 'new') {
    row.appendChild(el('span', 'badge green', t('chat.file.new')));
  } else if (f.state === 'deleted') {
    row.appendChild(el('span', 'badge gray', t('chat.file.deleted')));
  }
  if (!none) {
    row.appendChild(el('span', 'good', '+' + (f.added || 0)));
    row.appendChild(el('span', 'bad', '−' + (f.removed || 0)));
  }
  item.appendChild(row);
  // 비교가 없는 까닭은 눌러 보지 않아도 보인다.
  if (f.state === 'norecord') {
    item.appendChild(el('div', 'why note', t('chat.side.noRecord')));
  } else if (f.state === 'unread') {
    item.appendChild(el('div', 'why warn', f.why || ''));
  }
  if (opens) {
    row.type = 'button';
    let detail = null;
    const put = function (open) {
      row.setAttribute('aria-expanded', String(open));
      if (open && !detail) {
        detail = sideDetail(f);
        item.appendChild(detail);
      } else if (detail) {
        detail.hidden = !open;
      }
    };
    put(sideExpanded.has(f.path));
    row.addEventListener('click', function () {
      const open = !sideExpanded.has(f.path);
      if (open) {
        sideExpanded.add(f.path);
      } else {
        sideExpanded.delete(f.path);
      }
      put(open);
    });
  }
  return item;
}

function sideFill(got) {
  if (!got.accepted) {
    $('sideStatus').textContent = got.text || ''; // 앞의 목록은 그대로 둔다
    return;
  }
  const box = $('sideFiles');
  const held = box.contains(document.activeElement) ? document.activeElement.closest('[data-path]').dataset.path : null;
  const files = got.files || [];
  sideCan = { undo: !!got.undo, redo: !!got.redo };
  $('sideStatus').textContent = '';
  $('sideNone').hidden = files.length !== 0;
  box.replaceChildren(...files.map(sideFile));
  sideButtons();
  if (held !== null) {
    const item = Array.from(box.children).find(function (e) { return e.dataset.path === held; });
    const row = item && item.querySelector('button');
    (row || $('side')).focus();
  }
}

/** 쉬는 동안에만 읽는다. 한 번에 하나만 부르고, 그 사이 또 필요해지면 한 번 더 읽는다. */
async function sideLoad() {
  if ($('side').hidden) {
    return;
  }
  if (state !== 'idle') {
    // 앞의 목록은 그대로 두되, 지금 것이 아니라고 적는다.
    $('sideStatus').textContent = t(state === 'none' ? 'chat.say.closed' : 'chat.side.later');
    return;
  }
  if (sideBusy) {
    sideAgain = true;
    return;
  }
  sideBusy = true;
  try {
    do {
      sideAgain = false;
      const turn = sideTurn;
      const got = await invoke('chat_changes', { all: $('sideAll').checked });
      if (turn !== sideTurn) {
        sideAgain = true; // 그 사이 범위나 대화가 바뀌었다 — 옛 답이다
      } else if (got) {
        sideFill(got);
      }
    } while (sideAgain && !$('side').hidden && state === 'idle');
  } catch {
    $('sideStatus').textContent = t('chat.side.failed');
  } finally {
    sideBusy = false;
  }
}

function sideButtons() {
  const ready = state === 'idle' && !sideAsking;
  $('sideUndo').disabled = !(ready && sideCan.undo);
  $('sideRedo').disabled = !(ready && sideCan.redo);
}

/** 새 대화다. 앞 대화의 것을 보이지 않고, 도는 중인 부름의 답도 버린다. */
function sideReset() {
  sideTurn++;
  sideCan = { undo: false, redo: false };
  sideExpanded.clear();
  $('sideFiles').textContent = '';
  $('sideStatus').textContent = '';
  $('sideNone').hidden = true;
}

/** 좁은 창에서는 판이 대화를 덮는다. 덮인 것에 초점이 가지 않게 한다. */
function sideCover() {
  $('main').inert = !($('side').hidden && $('past').hidden) && NARROW.matches;
}

const PAST_BADGE = new Map([
  ['now', ['badge accent', 'chat.past.now']],
  ['busy', ['badge gray', 'chat.past.busy']],
  ['broken', ['badge gray', 'chat.past.broken']],
]);
const PAST_WHO = new Map([['user', 'chat.me'], ['model', 'chat.past.model']]);

function pastReady() {
  return !pastAt.opening && (state === 'idle' || state === 'none');
}

function pastRow(r, ready) {
  const line = el('button');
  line.type = 'button';
  line.dataset.id = r.id;
  line.tabIndex = -1;
  // `disabled` 면 초점이 가지 않아 까닭이 읽히지 않는다.
  if (r.state !== 'ok' || !ready) {
    line.setAttribute('aria-disabled', 'true');
  }
  line.appendChild(el('span', r.title ? 'what' : 'what note', r.title || t('chat.past.untitled')));
  const meta = el('span', 'meta note');
  const badge = PAST_BADGE.get(r.state);
  if (badge) {
    meta.appendChild(el('span', badge[0], t(badge[1])));
  }
  if (r.state !== 'broken') {
    meta.append(el('span', '', r.when), el('span', '', t('chat.past.turns', r.turns)));
  }
  line.appendChild(meta);
  if (r.hit) {
    const hit = el('span', 'hit note');
    if (PAST_WHO.has(r.hit.who)) {
      hit.append(el('span', '', t(PAST_WHO.get(r.hit.who))), ' · ');
    }
    hit.append(r.hit.before, el('mark', '', r.hit.word), r.hit.after);
    line.appendChild(hit);
  }
  if (r.state === 'busy') {
    line.appendChild(el('span', 'why note', t('chat.past.busyWhy')));
  } else if (r.why) {
    // 엔진의 글이다. 줄이 단추라 안에 초점이 설 칸을 두지 않는다 — `say` 를 쓰지 않는다.
    line.append(el('span', 'from', t('said.from.why')), el('span', 'given', r.why));
  }
  line.addEventListener('click', function () { pastPick(r); });
  const item = el('li');
  item.appendChild(line);
  return item;
}

function pastLines() {
  return Array.from($('pastRows').querySelectorAll('button'));
}

/** Tab 으로 닿는 줄은 하나다 — 초점이 갔던 줄, 없으면 첫 줄. */
function pastReach(line) {
  const lines = pastLines();
  const to = lines.includes(line) ? line : lines[0];
  lines.forEach(function (l) { l.tabIndex = l === to ? 0 : -1; });
}

/** 답이 흐르는 동안에도 불린다 — 보일 것이 그대로면 줄을 다시 만들지 않는다. */
function pastDraw() {
  const v = pastAt;
  const ready = pastReady();
  const looks = JSON.stringify([v.rows, ready]);
  if (looks !== pastDrawn) {
    pastDrawn = looks;
    const top = $('pastList').scrollTop;
    const held = $('pastRows').contains(document.activeElement) ? document.activeElement.dataset.id : null;
    const reach = pastLines().find(function (l) { return l.tabIndex === 0; });
    $('pastRows').replaceChildren(...v.rows.map(function (r) { return pastRow(r, ready); }));
    const same = function (id) { return pastLines().find(function (l) { return l.dataset.id === id; }); };
    pastReach(reach && same(reach.dataset.id));
    $('pastList').scrollTop = top;
    if (held !== null) {
      (same(held) || $('pastFind')).focus({ preventScroll: true });
    }
  }
  let none = '';
  if (!v.folder) {
    none = t('chat.past.noFolder');
  } else if (v.rows.length === 0 && v.loading) {
    none = t('chat.past.loading');
  } else if (v.rows.length === 0 && !v.error) {
    none = t(v.words ? 'chat.past.noMatch' : 'chat.past.none');
  }
  $('pastNone').textContent = none;
  $('pastNone').hidden = !none;
  $('pastLoading').hidden = !(v.rows.length && v.loading);
  $('pastSkipped').textContent = v.skipped ? t('chat.past.skipped', v.skipped) : '';
  $('pastSkipped').hidden = !v.skipped;
  pastButton();
  pastSay();
}

/** 막힌 단추에 초점을 두면 잃는다 — 읽는 동안에는 막힌 것으로만 읽히고, 더 없으면 마지막 줄로 간다. */
function pastButton() {
  const more = $('pastMore');
  if (pastAt.loading) {
    more.setAttribute('aria-disabled', 'true');
    return;
  }
  more.removeAttribute('aria-disabled');
  if (!pastAt.more && document.activeElement === more) {
    (pastLines().pop() || $('pastFind')).focus();
  }
  more.hidden = !pastAt.more;
}

function pastSay() {
  const v = pastAt;
  let text = pastFail || (pastLost ? t('chat.past.failed') : '');
  if (!text && v && v.asking) {
    text = t('chat.past.asking');
  } else if (!text && v && v.opening) {
    text = t('chat.past.opening');
  } else if (!text && v && v.error) {
    text = v.error;
  } else if (!text && state !== 'idle' && state !== 'none') {
    text = t('chat.past.wait');
  }
  const line = typeof text === 'string' ? { text } : text;
  const now = JSON.stringify(line);
  if (pastTold !== now) { // 같은 글을 다시 넣으면 다시 읽힌다
    pastTold = now;
    const box = $('pastStatus');
    box.textContent = '';
    if (line.text) {
      say(box, line);
    }
  }
}

async function pastLoad() {
  if ($('past').hidden) {
    return;
  }
  if (pastBusy) {
    pastAgain = true;
    return;
  }
  pastBusy = true;
  try {
    do {
      pastAgain = false;
      const turn = pastTurn;
      const got = await invoke('chat_sessions');
      if (turn !== pastTurn) {
        pastAgain = true; // 그 사이 닫았다 열었다
        continue;
      }
      pastLost = false;
      pastTake(got);
    } while (pastAgain && !$('past').hidden);
  } catch (e) {
    pastLost = true;
    pastSay();
  } finally {
    pastBusy = false;
  }
}

function pastTake(got) {
  if (pastOpened !== null && got.opened > pastOpened) {
    pastPut(false);
    $('input').focus();
    return;
  }
  pastOpened = got.opened;
  if (pastFolder !== null && pastFolder !== got.folder) {
    clearTimeout(pastTimer);
    $('pastFind').value = got.words;
    pastWords = got.words;
  }
  pastFolder = got.folder;
  pastAt = got;
  pastDraw();
}

/** 결과는 값으로만 온다. 부르지 못했으면 그 글을 다음에 사람이 부를 때까지 둔다. */
async function pastCall(command, args, fail) {
  pastFail = '';
  try {
    await invoke(command, args);
  } catch (e) {
    pastFail = fail;
    pastSay();
    return false;
  }
  pastLoad();
  return true;
}

async function pastSearch() {
  clearTimeout(pastTimer);
  const text = $('pastFind').value;
  if (text === pastWords) {
    return;
  }
  pastWords = text;
  if (!(await pastCall('chat_sessions_find', { text }, t('chat.past.failed'))) && pastWords === text) {
    pastWords = null;
  }
}

function pastNext() {
  if (!$('pastMore').hasAttribute('aria-disabled')) {
    $('pastMore').setAttribute('aria-disabled', 'true');
    pastCall('chat_sessions_more', {}, t('chat.past.failed')).then(function (ok) {
      if (!ok) {
        $('pastMore').removeAttribute('aria-disabled');
      }
    });
  }
}

async function pastPick(r) {
  if (r.state !== 'ok' || !pastReady()) {
    return;
  }
  pastAt = { ...pastAt, opening: r.id, error: null }; // 두 번 누르지 못하게 답을 기다리지 않고 막는다
  pastFail = '';
  pastDraw();
  if (!(await pastCall('chat_sessions_open', { id: r.id }, t('chat.past.openFailed')))) {
    pastAt = { ...pastAt, opening: null };
    pastDraw();
  }
}

function pastKey(e) {
  if (e.isComposing || e.keyCode === 229) {
    return;
  }
  // 판 안의 Esc 는 판만 닫는다. 대화를 멈추지 않는다.
  if (e.key === 'Escape') {
    e.preventDefault();
    e.stopPropagation();
    hidePast();
    return;
  }
  const lines = pastLines();
  const i = lines.indexOf(e.target);
  let to = null;
  if (e.target === $('pastFind')) {
    if (e.key === 'Enter') {
      e.preventDefault();
      pastSearch();
    }
    to = e.key === 'ArrowDown' ? lines[0] : null;
  } else if (i >= 0) {
    to = {
      ArrowDown: lines[i + 1],
      ArrowUp: lines[i - 1] || $('pastFind'),
      Home: lines[0],
      End: lines[lines.length - 1],
    }[e.key];
  }
  if (to) {
    e.preventDefault();
    to.focus();
  }
}

function pastPut(open) {
  clearTimeout(pastTimer);
  $('past').hidden = !open;
  $('pastOpen').setAttribute('aria-expanded', String(open));
  sideCover();
}

function showPast() {
  $('side').hidden = true;
  $('sideOpen').setAttribute('aria-expanded', 'false');
  pastTurn++;
  pastOpened = null;
  pastPut(true);
  $('pastFind').focus();
  pastWords = null;
  pastSearch();
}

function hidePast() {
  pastPut(false);
  $('pastOpen').focus();
}

function showSide(by) {
  sideBy = by;
  pastPut(false);
  $('side').hidden = false;
  $('sideOpen').setAttribute('aria-expanded', 'true');
  sideCover();
  $('side').focus();
  sideLoad();
}

function hideSide() {
  $('side').hidden = true;
  $('sideOpen').setAttribute('aria-expanded', 'false');
  sideCover();
  // 연 단추는 그 사이 다시 그려져 없어졌을 수 있다.
  (sideBy && sideBy.isConnected ? sideBy : $('sideOpen')).focus();
}

/** 조각의 [변경 보기]. 마지막 것이 아니면 '이번 질문'에는 다른 질문의 것이 보이므로 대화 전체로 연다. */
function sideView(id, by) {
  const last = blocks.findLast(function (b) { return b.kind === 'changed'; });
  $(last && last.id === id ? 'sideLast' : 'sideAll').checked = true;
  sideTurn++;
  showSide(by);
}

/** 묻는 것은 앱의 확인 창이 한다. 결과는 나중에 `undone` 조각으로 온다. */
async function runUndo(redo) {
  sideAsking = true;
  $('side').focus(); // 막힌 단추에 초점을 두면 잃는다
  sideButtons();
  try {
    const got = await invoke('chat_undo', { redo: redo });
    if (got) {
      $('sideStatus').textContent = got.accepted ? '' : got.text || '';
    }
  } catch {
    $('sideStatus').textContent = t('chat.side.undoFailed');
  } finally {
    sideAsking = false;
    sideButtons();
  }
}

function undoneTitle(b) {
  const did = (b.files || []).some(function (f) { return f.state !== 'skipped'; });
  return t(!did ? 'chat.undone.nothing' : b.redo ? 'chat.undone.redo' : 'chat.undone.undo');
}

function undoneFill(wrap, b) {
  wrap.appendChild(el('div', 'title', undoneTitle(b)));
  (b.files || []).forEach(function (f) {
    const row = el('div', 'file');
    row.appendChild(el('span', 'path', f.path || ''));
    if (f.state === 'removed') {
      row.appendChild(el('span', 'badge gray', t('chat.file.deleted')));
    }
    wrap.appendChild(row);
    if (f.state === 'skipped') {
      wrap.appendChild(el('div', 'why warn', t('chat.undone.skipped', f.why || '')));
    }
    (f.kept || []).forEach(function (line) {
      wrap.appendChild(el('div', 'why note kept', line));
    });
  });
  if (b.text) {
    const tips = el('div', 'tips');
    tips.appendChild(el('div', 'note', b.text));
    wrap.appendChild(tips);
  }
}

/** 할 일. `null` 은 그대로라는 뜻이다. 펴고 접은 것은 건드리지 않는다. */
function todosShow(todos) {
  if (!todos) {
    return;
  }
  $('todos').hidden = todos.length === 0;
  const done = todos.filter(function (x) { return x.state === 'done'; }).length;
  const doing = todos.find(function (x) { return x.state === 'doing'; });
  $('todosSummary').textContent = t('chat.todos', done, todos.length) + (doing ? ' — ' + doing.text : '');
  $('todosList').replaceChildren(...todos.map(function (x) {
    const known = Object.hasOwn(TODO, x.state) ? x.state : 'pending';
    const item = el('li', known);
    const mark = el('span', 'mark', TODO_MARK[known]);
    mark.setAttribute('aria-hidden', 'true');
    item.appendChild(mark);
    item.appendChild(el('span', 'sr', t(TODO[known]) + ' '));
    item.appendChild(el('span', '', x.text || ''));
    return item;
  }));
}

/** 빈 대화의 안내. 같은 것을 다시 만들지 않는다 — 단추에 둔 초점을 잃지 않게. */
function showEmpty(kind) {
  const empty = $('empty');
  if (empty.dataset.kind === kind) {
    return;
  }
  empty.dataset.kind = kind;
  empty.textContent = '';
  if (kind === 'none') {
    empty.appendChild(el('p', '', t('chat.noFolder')));
    const btn = button(t('chat.pickFolder'), function () { invoke('chat_pick_folder').catch(quiet); });
    btn.dataset.act = 'new';
    empty.appendChild(btn);
  } else if (kind === 'ready') {
    empty.appendChild(el('p', '', t('chat.empty')));
    [t('chat.example.explain'), t('chat.example.test'), t('chat.example.docs')].forEach(function (text) {
      const btn = button(text, function () { fill(text); });
      btn.className = 'example';
      empty.appendChild(btn);
    });
  }
}

/** 예를 입력 칸에 넣기만 한다. 보내지 않고, 이미 적은 글이 있으면 지우지 않고 뒤에 잇는다. */
function fill(text) {
  const input = $('input');
  input.value = input.value.trim() === '' ? text : input.value + '\n' + text;
  $('reject').textContent = '';
  input.focus();
}

function setDisabled() {
  $('send').disabled = state !== 'idle';
  $('stop').disabled = !(state === 'opening' || state === 'running' || state === 'asking');
  const noNew = state === 'opening' || state === 'running' || state === 'asking' || state === 'stopping';
  $('new').disabled = noNew;
  $('pick').disabled = noNew;
  document.querySelectorAll('[data-act="new"]').forEach(function (b) { b.disabled = noNew; });
  $('dialog').hidden = state !== 'asking';
}

/** 폴더를 한 줄로. 길면 앞쪽을 자르고 마지막 이름은 남긴다. 다 적힌 글은 올려 두면 보인다. */
function folderName(folder) {
  const at = Math.max(folder.lastIndexOf('/'), folder.lastIndexOf('\\'), 0);
  const box = el('strong', '');
  box.title = folder;
  box.appendChild(el('span', 'cut', folder.slice(0, at)));
  box.appendChild(el('span', 'cut last', folder.slice(at)));
  return box;
}

/** 여는 알림. 바뀐 때만 다시 그린다 — 답이 흐르는 동안에도 적힌 명령을 골라 복사할 수 있게. */
function showLines(list) {
  const now = JSON.stringify(list);
  if (now === shownLines) return;
  shownLines = now;
  const lines = $('lines');
  lines.textContent = '';
  lines.scrollTop = 0;
  list.forEach(function (line) {
    const box = say(el('div', 'warn'), line);
    if (line.guide) {
      box.appendChild(button(t('connect.guide'), function () { invoke('chat_guide').catch(quiet); }));
    }
    lines.appendChild(box);
  });
  lines.hidden = list.length === 0;
  tabStop(lines); // 높이가 그대로인 채 글만 늘 수 있다
  unsaid = list.length ? spoken(list[0]) : ''; // 자료가 나간다는 알림이 맨 앞이다
}

/** 읽어 줄 글. 받은 글은 길 수 있어 앞만 읽는다 — 나머지는 화면에 있다. */
function spoken(line) {
  const given = (line.given || []).filter(function (g) { return !g.run; }).map(function (g) {
    return (g.from ? g.from + ': ' : '') + Array.from(g.text).slice(0, 200).join('');
  });
  return [line.text || ''].concat(given).join(' ');
}

/** 마지막 질문이 실패로 끝났으면 그 오류. 이미 읽은 것은 아니다 — 되돌리기는 새 질문 없이 끝난다. */
function failure() {
  for (let i = blocks.length - 1; i >= 0 && blocks[i].kind !== 'question'; i -= 1) {
    if (blocks[i].kind === 'error') return blocks[i].id > heard ? blocks[i] : null;
  }
  return null;
}

/** 상태가 바뀔 때 읽어 줄 글. 눈에 보이는 것은 바뀌지 않는다. */
function announce(oldState) {
  const changed = state !== oldState;
  let words = [];
  if (changed && state === 'asking') {
    words.push(t('chat.say.asking'));
  } else if (changed && !firstDraw && (state === 'none' || (state === 'idle' && oldState !== 'opening' && oldState !== 'none'))) {
    const why = failure();
    if (why) {
      words.push(state === 'idle' ? t('chat.say.failed') : t('chat.error'), spoken(why));
    } else {
      words.push(t(state === 'idle' ? 'chat.say.done' : 'chat.say.closed'));
    }
  }
  if (state === 'idle' && unsaid) {
    words.push(unsaid);
    unsaid = '';
  }
  const end = blocks[blocks.length - 1];
  if (state === 'idle' && end && end.kind === 'undone' && end.id !== told) {
    told = end.id;
    if (!firstDraw) words = [undoneTitle(end)];
  }
  if (end && (state === 'idle' || state === 'none')) heard = end.id;
  // 같은 글이 다시 와도 읽히게, 바뀌었는데 할 말이 없으면 비워 둔다.
  if (changed || words.length) $('say').textContent = words.join(' ');
}

reach.observe($('lines'));

function show(v) {
  const main = $('main');
  const nearBottom = main.scrollHeight - main.scrollTop - main.clientHeight < 24;
  const oldState = state;
  state = v.state || 'none';
  const head = $('head');
  head.textContent = '';
  if (v.head) {
    let text = (v.head.provider || '') + ' / ' + (v.head.model || '');
    if (v.head.context > 0) {
      text += ' · ' + t('chat.used', Math.round(100 * (v.used || 0) / v.head.context) + '%');
    }
    head.appendChild(folderName(v.head.folder || ''));
    head.appendChild(el('span', 'note', text));
  }
  showLines((v.head && v.head.lines) || []);
  // 가진 것이 하나도 이어지지 않으면 새 대화다. `from` 이 1 인 것만으로는 모른다 — 많이 뒤처졌을 때도 1 이다.
  const last = blocks.length ? blocks[blocks.length - 1].id : 0;
  const got = v.blocks || [];
  const fresh = !v.head || (v.from === 1 && last > 0 && !got.some(function (b) { return b.id <= last; }));
  const files = got.some(function (b) { return b.id > last && (b.kind === 'changed' || b.kind === 'undone'); });
  blocks = blocks.filter(function (b) { return b.id < v.from; });
  const box = $('blocks');
  Array.from(box.children).forEach(function (child) {
    if (Number(child.dataset.id) >= v.from) {
      child.remove();
    }
  });
  (v.blocks || []).forEach(function (b) {
    blocks.push(b);
    const node = blockNode(b);
    if (node) {
      box.appendChild(node);
    }
  });
  let trimmed = false;
  if (follow && blocks.length > 400) {
    blocks = blocks.slice(blocks.length - 200);
    trimmed = true;
    const keep = {};
    blocks.forEach(function (b) { keep[b.id] = true; });
    Array.from(box.children).forEach(function (child) {
      if (!keep[child.dataset.id]) {
        child.remove();
      }
    });
  }
  if (trimmed || (v.blocks || []).length >= 200) {
    $('more').hidden = false;
  } else if (v.from === 1) {
    $('more').hidden = true; // 다 버렸다 — 앞의 것도 없다
  }
  showEmpty(blocks.length > 0 ? '' : v.head ? 'ready' : 'none');
  $('status').textContent = Object.hasOwn(STATE, state) ? t(STATE[state]) : '';
  setDisabled();
  $('sideOpen').hidden = !v.head;
  todosShow(v.todos);
  if (fresh) {
    sideReset();
    heard = 0;
  }
  sideButtons();
  // 되돌리기는 화면이 도는 상태를 보기 전에 끝날 수 있다 — 새 조각으로도 안다.
  if (state !== oldState || fresh || files) {
    sideLoad();
  }
  announce(oldState);
  pastLoad();
  firstDraw = false;
  if (nearBottom || follow) {
    main.scrollTop = main.scrollHeight;
    $('bottom').hidden = true;
  } else {
    $('bottom').hidden = false;
  }
}

async function draw() {
  if (busy) {
    again = true;
    return;
  }
  busy = true;
  try {
    do {
      again = false;
      const v = await invoke('chat_view', { since: seq });
      seq = v.seq;
      show(v);
    } while (again);
  } catch {
    // 실패한 사이에 온 알림이 마지막이었을 수 있다 — 다음 알림을 기다리지 않는다.
    setTimeout(draw, 1000);
  } finally {
    busy = false;
  }
}

async function send() {
  const input = $('input');
  const text = input.value;
  if (sending || state !== 'idle' || text.trim() === '') {
    return;
  }
  sending = true;
  try {
    const result = await invoke('chat_send', { text: text });
    if (result && result.accepted) {
      if (input.value === text) {
        input.value = '';
      }
      $('reject').textContent = '';
      follow = true;
      const main = $('main');
      main.scrollTop = main.scrollHeight;
    } else {
      $('reject').textContent = result && result.text ? result.text : '';
    }
  } catch {
    $('reject').textContent = t('chat.sendFailed');
  } finally {
    sending = false;
    input.focus();
  }
}

$('send').addEventListener('click', send);
$('stop').addEventListener('click', function () { invoke('chat_stop').catch(quiet); });
$('new').addEventListener('click', function () { invoke('chat_new').catch(quiet); });
$('pick').addEventListener('click', function () { invoke('chat_pick_folder').catch(quiet); });
$('connect').addEventListener('click', function () { invoke('chat_open_connect').catch(quiet); });
$('dialog').addEventListener('click', function () { invoke('chat_show_dialog').catch(quiet); });
$('bottom').addEventListener('click', function () {
  const main = $('main');
  main.scrollTop = main.scrollHeight;
  follow = true;
  $('bottom').hidden = true;
});
$('more').addEventListener('click', async function () {
  if (blocks.length === 0) {
    return;
  }
  const before = blocks[0].id;
  const older = await invoke('chat_more', { before: before }).catch(quiet);
  if (!older) {
    return;
  }
  if (!blocks.length || blocks[0].id !== before) {
    return;
  }
  if (older.length === 0) {
    $('more').hidden = true;
    return;
  }
  const main = $('main');
  const oldHeight = main.scrollHeight;
  const box = $('blocks');
  const first = box.firstChild;
  older.forEach(function (b) {
    const node = blockNode(b);
    if (node) {
      box.insertBefore(node, first);
    }
  });
  blocks = older.concat(blocks);
  setDisabled();
  main.scrollTop += main.scrollHeight - oldHeight;
});
$('sideOpen').addEventListener('click', function () {
  if ($('side').hidden) {
    showSide($('sideOpen'));
  } else {
    hideSide();
  }
});
$('sideClose').addEventListener('click', hideSide);
$('pastOpen').addEventListener('click', function () {
  if ($('past').hidden) {
    showPast();
  } else {
    hidePast();
  }
});
$('pastClose').addEventListener('click', hidePast);
$('pastMore').addEventListener('click', pastNext);
$('pastFind').addEventListener('input', function (e) {
  clearTimeout(pastTimer);
  if (!e.isComposing) {
    pastTimer = setTimeout(pastSearch, 300);
  }
});
$('pastFind').addEventListener('compositionend', function () {
  clearTimeout(pastTimer);
  pastTimer = setTimeout(pastSearch, 300);
});
$('past').addEventListener('keydown', pastKey);
$('pastRows').addEventListener('focusin', function (e) {
  pastReach(e.target);
});
$('sideUndo').addEventListener('click', function () { runUndo(false); });
$('sideRedo').addEventListener('click', function () { runUndo(true); });
document.querySelectorAll('input[name="sideScope"]').forEach(function (radio) {
  radio.addEventListener('change', function () {
    sideTurn++;
    sideLoad();
  });
});
// 판 안의 Esc 는 판만 닫는다. 대화를 멈추지 않는다.
$('side').addEventListener('keydown', function (e) {
  if (e.key === 'Escape') {
    e.preventDefault();
    e.stopPropagation();
    hideSide();
  }
});
NARROW.addEventListener('change', sideCover);
// 판·할 일·창 크기로 대화의 자리가 바뀌어도 맨 아래를 따라간다.
new ResizeObserver(function () {
  if (follow) {
    $('main').scrollTop = $('main').scrollHeight;
  }
}).observe($('main'));
$('input').addEventListener('input', function () {
  $('reject').textContent = '';
});
// Esc 는 초점이 어디에 있든 멈춘다. 누른 채 있는 Enter 는 막기만 한다 — 비운 칸에 빈 줄이 차지 않는다.
document.addEventListener('keydown', function (e) {
  if (e.isComposing || e.keyCode === 229) {
    return;
  }
  if (e.key === 'Enter' && !e.shiftKey && e.target === $('input')) {
    e.preventDefault();
    if (!e.repeat) {
      send();
    }
  } else if (e.key === 'Escape' && !e.repeat && !$('stop').disabled) {
    invoke('chat_stop').catch(quiet);
  }
});
$('main').addEventListener('scroll', function () {
  const main = $('main');
  follow = main.scrollHeight - main.scrollTop - main.clientHeight < 24;
  $('bottom').hidden = follow;
});

(async () => {
  await localize();
  addEventListener('redraw', draw);
  await draw();
})();
