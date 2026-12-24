// 작업 — 읽기만 한다. 값과 문구는 Rust 가 정하고, 여기서는 날짜만 이 언어로 바꿔 그린다.
function date(iso) {
  if (!iso) return null;
  const d = new Date(iso);
  return Number.isNaN(d.getTime()) ? iso : d.toLocaleString(lang, { dateStyle: 'medium', timeStyle: 'short' });
}

const badge = (r) => el('span', `badge ${r.tone}`, r.status);

function message(text, button) {
  const box = el('div', 'message');
  box.append(el('p', '', text));
  if (button) box.append(button);
  return box;
}

function button(label, command) {
  const b = el('button', '', label);
  b.type = 'button';
  b.addEventListener('click', () => invoke(command));
  return b;
}

function row(r, selected) {
  const b = el('button', 'task');
  b.type = 'button';
  b.setAttribute('aria-current', String(selected));
  const top = el('span', 'line');
  top.append(badge(r), el('span', 'note', date(r.updated)));
  const bottom = el('span', 'line note');
  bottom.append(el('span', 'cut', r.folder));
  if (r.branch) bottom.append(el('span', 'cut', `⎇ ${r.branch}`));
  b.append(top, el('span', 'goal cut', r.goal), bottom);
  b.addEventListener('click', () => invoke('tasks_select', { id: r.id }));
  return b;
}

function step(s) {
  const box = el('li');
  const head = el('p', 'line');
  head.append(el('strong', '', `${s.number}. ${s.kind}${s.tool ? ` · ${s.tool}` : ''}`), el('span', 'note', date(s.at)));
  box.append(head);
  if (s.content) box.append(el('pre', '', s.content));
  if (s.clipped) box.append(el('p', 'note', t('tasks.steps.clipped')));
  return box;
}

function detail(d) {
  const box = el('article');
  const head = el('p', 'line');
  head.append(badge(d.row), button(t('tasks.openInWeb'), 'tasks_open_web'));
  box.append(head, el('h1', '', d.row.goal), el('p', 'note', d.folder));
  if (d.isolation) box.append(el('p', 'note', d.isolation));
  const times = [d.created && t('tasks.created', date(d.created)), d.row.updated && t('tasks.updated', date(d.row.updated))];
  box.append(el('p', 'note', times.filter(Boolean).join('   ')));
  if (d.error) box.append(el('h2', '', t('tasks.errorLabel')), el('pre', 'bad', d.error));
  box.append(el('h2', '', d.stepsTitle));
  if (d.steps.length === 0) box.append(el('p', 'note', t('tasks.steps.empty')));
  const list = el('ol');
  list.append(...d.steps.map(step));
  box.append(list);
  return box;
}

let drawn = null;
let last = 0;

async function draw() {
  const n = ++last;
  const v = await invoke('tasks_view');
  if (n !== last) return;
  $('refresh').disabled = v.noKey;
  $('refreshed').textContent = v.refreshed
    ? t('tasks.lastRefreshed', new Date(v.refreshed).toLocaleTimeString(lang)) : '';
  const list = $('list');
  const top = list.scrollTop;
  const focused = list.contains(document.activeElement);
  list.replaceChildren(...(v.message === null
    ? v.rows.map((r) => row(r, r.id === v.selected))
    : [message(v.message, v.noKey ? button(t('tasks.openSettings'), 'tasks_open_settings') : null)]));
  list.scrollTop = top;
  if (focused) list.querySelector('[aria-current=true]')?.focus();
  // 상세는 바뀌었을 때만 다시 그린다 — 읽던 자리와 고른 글자를 지킨다.
  const now = JSON.stringify([v.detail, v.detailMessage, v.selected]);
  if (now === drawn) return;
  const same = drawn !== null && JSON.parse(drawn)[2] === v.selected;
  drawn = now;
  const pane = $('detail');
  const at = same ? pane.scrollTop : 0;
  pane.replaceChildren(v.detail
    ? detail(v.detail)
    : message(v.detailMessage, v.openWeb ? button(t('tasks.openInWeb'), 'tasks_open_web') : null));
  pane.scrollTop = at;
}

$('refresh').addEventListener('click', () => invoke('tasks_refresh'));
document.addEventListener('keydown', (e) => {
  if (e.key === 'F5' || (e.key === 'r' && (e.metaKey || e.ctrlKey))) {
    e.preventDefault();
    invoke('tasks_refresh');
  }
});

(async () => {
  await localize();
  addEventListener('redraw', draw);
  await draw();
})();
