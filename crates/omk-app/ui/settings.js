// 설정 — 저장된 키는 화면에 오지 않는다(있는지만 안다). 입력을 비워 두면 키는 그대로다.
const key = $('key');
const server = $('server');
const clear = $('clear');
const browser = $('browser');
const insecure = $('insecure');
const updates = $('updates');
let checking = 0;
/** 이 창에서 업데이트 확인을 골랐다 — 고르지 않았으면 보내지 않는다. 묻는 창에서 그사이 답했을 수 있다. */
let picked = false;
/** 암호화 없는 연결을 허용한 주소 — 글자가 하나라도 바뀌면 다시 허용해야 한다. */
let agreed = '';

function show(v) {
  server.value = v.server;
  browser.checked = v.browserEnabled;
  insecure.checked = v.insecureAllowed;
  updates.checked = v.updateCheck;
  picked = false;
  agreed = v.server;
  $('stored').hidden = !v.hasKey;
  $('clear-row').hidden = !v.hasKey;
  clear.checked = false;
  key.value = '';
  key.disabled = false;
}

function serverState(state) {
  const p = $('server-state');
  p.hidden = state === 'ok';
  p.className = state === 'invalid' ? 'bad' : 'warn';
  $('insecure-row').hidden = state !== 'insecure';
  if (p.hidden) p.textContent = '';
  else if (state === 'invalid') p.textContent = t('settings.server.invalid');
  else p.textContent = t(insecure.checked ? 'settings.insecure.on' : 'settings.server.insecure');
}

/** 입력 중에는 평문 연결만 알린다 — 덜 쓴 주소를 틀렸다고 하지 않는다. */
async function typed() {
  const n = ++checking;
  if (server.value !== agreed) insecure.checked = false;
  const state = await invoke('settings_check_server', { typed: server.value });
  if (n === checking) serverState(state === 'invalid' ? 'ok' : state);
}

function said(text, className) {
  const s = $('saved');
  s.textContent = text;
  s.className = className;
  clearTimeout(said.timer);
  if (className === 'good') said.timer = setTimeout(() => { s.textContent = ''; }, 2000);
}

async function save(e) {
  e.preventDefault();
  checking++;
  const r = await invoke('settings_save', {
    form: {
      server: server.value,
      key: key.value,
      clearKey: clear.checked,
      browserEnabled: browser.checked,
      allowInsecure: insecure.checked,
      updateCheck: picked ? updates.checked : null,
    },
  });
  if (r.result === 'invalidServer') {
    serverState('invalid');
    server.focus();
    return;
  }
  show(r.view);
  serverState(await invoke('settings_check_server', { typed: server.value }));
  if (r.keyStored) said(t('settings.saved'), 'good');
  else said(t('settings.apiKey.saveFailed'), 'bad');
}

clear.addEventListener('change', () => {
  key.disabled = clear.checked;
  if (clear.checked) key.value = '';
});
server.addEventListener('input', typed);
insecure.addEventListener('change', () => {
  agreed = server.value;
  serverState('insecure');
});
updates.addEventListener('change', () => { picked = true; });
$('api-access').addEventListener('click', () => invoke('settings_open_api_access', { typed: server.value }));
$('form').addEventListener('submit', save);

(async () => {
  await localize();
  show(await invoke('settings_get'));
  await typed();
  key.focus();
  // 적던 것은 두고, 창 밖에서 답할 수 있는 것만 다시 읽는다.
  addEventListener('redraw', async () => {
    const v = await invoke('settings_get');
    if (!picked) updates.checked = v.updateCheck;
  });
})();
