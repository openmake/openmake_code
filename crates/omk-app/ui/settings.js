// 설정 — 저장된 키는 화면에 오지 않는다(있는지만 안다). 입력을 비워 두면 키는 그대로다.
const key = $('key');
const server = $('server');
const clear = $('clear');
const browser = $('browser');
let checking = 0;

function show(v) {
  server.value = v.server;
  browser.checked = v.browserEnabled;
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
  p.textContent = p.hidden ? '' : t(state === 'invalid' ? 'settings.server.invalid' : 'settings.server.insecure');
}

/** 입력 중에는 평문 연결만 알린다 — 덜 쓴 주소를 틀렸다고 하지 않는다. */
async function typed() {
  const n = ++checking;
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
    form: { server: server.value, key: key.value, clearKey: clear.checked, browserEnabled: browser.checked },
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
$('api-access').addEventListener('click', () => invoke('settings_open_api_access', { typed: server.value }));
$('form').addEventListener('submit', save);

(async () => {
  await localize();
  show(await invoke('settings_get'));
  await typed();
  key.focus();
})();
