// 실행 확인·안내 — 한 번에 하나. 답은 Rust 가 판정한다: 여기서 단추를 막는 것은 보이는 모양일 뿐이고, 이른 답·다른 번호의 답은 거기서 버린다.
let shown = null;
let timer = 0;

/**
 * 줄마다 하나로 나눠 그린다. 폭에 맞춰 접힌 줄은 들여 쓰여 새 줄로 보이지 않는다. 번호가 붙은 줄은 번호의 자리보다 더 들어간다.
 * 그대로인 줄의 표(`· `)는 눈으로만 가리는 것이라 화면 읽기가 읽지 않는다.
 */
function rows(mark, text, numbered) {
  const box = el('div', mark);
  for (const l of text.split('\n')) {
    const row = el('div', numbered ? 'row numbered' : 'row', mark === 'same' ? '' : l);
    if (mark === 'same') {
      const sign = el('span', 'sign', l.slice(0, 2));
      sign.ariaHidden = 'true';
      row.append(sign, l.slice(2));
    }
    box.append(row);
  }
  return box;
}

function command(c) {
  const box = el('section');
  for (const n of c.notes) box.append(el('p', 'warn', n));
  const pre = el('pre', 'command');
  pre.append(rows('', c.text, c.text.includes('\n')));
  pre.tabIndex = 0;
  box.append(pre, el('p', 'note where', c.folder), el('p', c.sandbox ? 'note' : 'warn', c.sandboxNote));
  if (c.allHint) box.append(el('p', 'note', c.allHint));
  return box;
}

/** 파일 변경·MCP 호출. 줄의 `+`·`-`·`·` 는 글에 들어 있다. */
function detail(d) {
  const box = el('section');
  for (const n of d.notes) box.append(el('p', 'warn', n));
  for (const l of d.lines) box.append(el('p', 'where', l));
  if (d.blocks.length) {
    const pre = el('pre', 'command');
    pre.tabIndex = 0;
    for (const b of d.blocks) pre.append(rows(b.mark, b.text, b.mark === 'call'));
    box.append(pre);
  }
  if (d.allHint) box.append(el('p', 'note', d.allHint));
  return box;
}

async function answer(id, button) {
  // 받지 않은 답이면 창은 그대로다.
  await invoke('dialog_answer', { id, button });
}

async function draw() {
  const v = await invoke('dialog_current');
  if (!v) return; // 곧 닫힌다
  if (shown === v.id) return;
  shown = v.id;
  clearTimeout(timer);
  const content = $('content');
  content.replaceChildren(el('h1', '', v.title));
  if (v.body) content.append(el('p', 'body', v.body));
  if (v.command) content.append(command(v.command));
  if (v.detail) content.append(detail(v.detail));
  const buttons = v.buttons.map((b) => {
    const e = el('button', b.arms ? '' : 'primary', b.label);
    e.type = 'button';
    e.disabled = v.armMs > 0;
    e.addEventListener('click', () => answer(v.id, b.id));
    return e;
  });
  $('buttons').replaceChildren(...buttons);
  // 막는 시간은 Rust 가 잰다. 그보다 조금 늦게 푼다.
  timer = setTimeout(() => {
    for (const b of buttons) b.disabled = false;
    // 고를 것이 있는 창은 어느 단추에도 초점을 두지 않는다 — 다른 데 치던 스페이스·엔터가 답이 되지 않는다(닫기는 Esc). 단추가 하나면 닫기다.
    if (buttons.length === 1) buttons[0].focus();
  }, v.armMs + 30);
}

document.addEventListener('keydown', (e) => {
  // 누른 채 있는 키는 한 번만 센다 — 앞 창에 답한 손이 줄에 선 다음 물음까지 답하지 않는다.
  if (e.repeat && (e.key === 'Escape' || e.key === 'Enter')) {
    e.preventDefault();
    return;
  }
  if (e.key === 'Escape' && shown !== null) answer(shown, 'close');
});

(async () => {
  await localize();
  addEventListener('redraw', draw);
  await draw();
})();
