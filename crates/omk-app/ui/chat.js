// 대화 창 — Rust 가 준 조각을 그리기만 한다. 받은 글은 el() 로 글자로만 넣는다.
let seq = 0;
let blocks = [];
let busy = false;
let again = false;
let state = 'none';
let sending = false;
let firstDraw = true;
let follow = true;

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
const LOOK = { question: 'ask', tool: 'tool', changed: 'changed', error: 'error' };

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
    tips.appendChild(el('div', 'note', t('chat.changed.noUndo')));
    wrap.appendChild(tips);
  } else if (b.kind === 'note') {
    wrap.appendChild(el('span', 'note', b.text || ''));
  } else if (b.kind === 'error') {
    wrap.appendChild(el('strong', 'bad', t('chat.error') + ' '));
    wrap.appendChild(el('span', '', b.text || ''));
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
    head.appendChild(el('strong', '', v.head.folder || ''));
    head.appendChild(el('span', 'note', text));
  }
  const lines = $('lines');
  lines.textContent = '';
  if (v.head) {
    (v.head.lines || []).forEach(function (line) {
      lines.appendChild(el('div', 'warn', line));
    });
  }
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
  if (state !== oldState) {
    if (state === 'asking') {
      $('say').textContent = t('chat.say.asking');
    } else if (!firstDraw && state === 'idle' && (oldState === 'running' || oldState === 'asking' || oldState === 'stopping')) {
      $('say').textContent = t('chat.say.done');
    } else if (!firstDraw && state === 'none') {
      $('say').textContent = t('chat.say.closed');
    } else {
      $('say').textContent = ''; // 같은 글이 다시 와도 읽히게 비워 둔다
    }
  }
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
