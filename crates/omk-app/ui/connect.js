// 모델 연결 창 — 적은 것을 넘기고 받은 것을 그린다. 키는 붙어 볼 때 한 번만 보내고, 붙으면 칸을 비운다.
let v = null;
let last = 0;
let filled = 'null';
let stale = false;
let firstDraw = true;
let pendingName = null;
let lastFound = '';
let lastSaved = '';
let lastError = '';
let lastStatus = '';
let typo = null; // 보내기 전에 여기서 알 수 있는 잘못. 꼴은 v.error 와 같다

const BUSY = {
  finding: 'connect.busy.finding',
  asking: 'connect.busy.asking',
  testing: 'connect.busy.testing',
  saving: 'connect.busy.saving'
};
const HAS = {
  none: 'connect.has.none',
  stored: 'connect.has.stored',
  needed: 'connect.has.needed',
  unseen: 'connect.has.unseen'
};
// 쓰는 키가 어디 있는가. 보관함을 보지 않아 모르면 오지 않는다 — 그때는 있다고만 한다.
const FROM = {
  app: 'connect.has.app',
  file: 'connect.has.file'
};

const HELP = { address: 'addressHelp', key: 'keyHelp', context: 'contextHelp' };

function quiet() {}

function have() {
  const picked = document.querySelector('input[name="have"]:checked');
  return picked ? picked.value : 'local';
}

function fill(tested) {
  $('key').value = '';
  $('context').value = '';
  $('name').value = tested.name || '';
  const select = $('model');
  select.textContent = '';
  const models = tested.models || [];
  $('modelText').hidden = models.length !== 0;
  $('modelType').hidden = models.length !== 0;
  select.hidden = models.length === 0;
  if (models.length > 1) {
    const opt = el('option', '', t('connect.model.choose'));
    opt.value = '';
    select.appendChild(opt);
  }
  models.forEach(function (m) {
    const opt = el('option', '', m);
    opt.value = m;
    select.appendChild(opt);
  });
  if (models.length === 1) {
    select.value = models[0];
  }
  const tokens = tested.context ? tested.context.tokens : 0;
  const shown = Number(tokens).toLocaleString(document.documentElement.lang || 'ko');
  const known = !!(tested.context && tested.context.known);
  // 모델마다 크기가 달라도 `known` 이 거짓이다. 여럿이면 "알아내지 못했다"고 말하지 않는다 — 대화를 열 때 고른 모델의 값을 다시 알아본다.
  const unsure = !known && (tested.models || []).length > 1;
  $('contextHelp').textContent = known
    ? t('connect.context.known', shown)
    : unsure ? '' : t('connect.context.unknown', shown);
  $('more').open = !known && !unsure;
}

function modelValue() {
  if (v && v.tested && (v.tested.models || []).length === 0) {
    return $('modelText').value.trim();
  }
  return $('model').value;
}

/** 저장할 수 없는 까닭 — 단추 곁에서 다음에 할 일을 말한다. */
function saveWhy(mode, tested) {
  if (!tested) return t(mode === 'local' ? 'connect.save.pick' : 'connect.save.test');
  if (modelValue()) return '';
  return t((v.tested.models || []).length ? 'connect.model.choose' : 'connect.save.type');
}

function show() {
  if (!v) {
    return;
  }
  $('warning').hidden = !v.warning;
  $('warning').textContent = '';
  say($('warning'), v.warning || {});
  const began = firstDraw;
  if (firstDraw) {
    $('add').open = !v.saved || v.saved.length === 0;
    firstDraw = false;
  }
  const mode = have();
  $('local').hidden = mode !== 'local';
  $('addressBox').hidden = mode !== 'address';
  $('nothing').hidden = mode !== 'nothing';
  const foundKey = JSON.stringify(v.found);
  if (foundKey !== lastFound) {
    lastFound = foundKey;
    const box = $('found');
    box.textContent = '';
    (v.found || []).forEach(function (item) {
      const label = el('label', 'choice');
      const radio = el('input', '');
      radio.type = 'radio';
      radio.name = 'found';
      // `change` 는 이미 고른 것을 다시 누를 때 오지 않는다 — 실패한 뒤 다시 해 볼 길이 막힌다.
      radio.addEventListener('click', function () {
        test(item.base_url, '').catch(quiet);
      });
      label.appendChild(radio);
      const text = el('span', 'text');
      text.appendChild(el('strong', '', item.label || ''));
      text.appendChild(el('span', 'note', item.base_url || ''));
      if (!item.verified) {
        text.appendChild(el('span', 'warn', t('connect.unverified')));
      }
      label.appendChild(text);
      box.appendChild(label);
    });
  }
  $('found').hidden = !v.found || v.found.length === 0;
  $('foundNone').hidden = !(Array.isArray(v.found) && v.found.length === 0);
  const canSave = !!v.tested && !stale && (!v.busy || v.busy === 'saving') && mode !== 'nothing';
  const came = canSave && $('modelBox').hidden && !began;
  $('modelBox').hidden = !canSave;
  $('save').hidden = mode === 'nothing';
  $('save').disabled = !canSave || !modelValue() || !!v.busy;
  $('testBtn').disabled = $('address').value.trim() === '' || !!v.busy;
  $('find').disabled = !!v.busy;
  const error = typo || v.error;
  let status = {};
  let bad = false;
  if (v.busy && Object.hasOwn(BUSY, v.busy)) {
    status = { text: t(BUSY[v.busy]) };
  } else if (error && !['address', 'key', 'name', 'context'].includes(error.at)) {
    status = error;
    bad = true;
  } else if (v.note) {
    status = { text: v.note };
  } else if (!v.busy && mode !== 'nothing') {
    status = { text: saveWhy(mode, canSave) };
  }
  // 같은 말을 다시 넣지 않는다 — 글자를 칠 때마다 화면 읽기가 되풀이해 읽는다.
  const statusKey = JSON.stringify([status, bad]);
  if (statusKey !== lastStatus) {
    lastStatus = statusKey;
    $('status').textContent = '';
    say($('status'), status);
    $('status').className = bad ? 'bad' : 'note';
  }
  const errKey = JSON.stringify(error || null);
  const isNewError = errKey !== lastError;
  lastError = errKey;
  ['address', 'key', 'name', 'context'].forEach(function (at) {
    const box = $(at + 'Error');
    const input = $(at);
    const active = !!error && error.at === at;
    box.hidden = !active;
    box.textContent = active ? (error.text || '') : '';
    // 오류가 있어도 도움말을 잃지 않고, 오류가 가시면 돌아온다.
    const by = [active ? at + 'Error' : '', HELP[at] || ''].filter(Boolean).join(' ');
    if (by) {
      input.setAttribute('aria-describedby', by);
    } else {
      input.removeAttribute('aria-describedby');
    }
    if (active) {
      input.setAttribute('aria-invalid', 'true');
      if (at === 'name' || at === 'context') {
        $('more').open = true;
      }
      if (isNewError) {
        input.focus();
      }
    } else {
      input.removeAttribute('aria-invalid');
    }
  });
  const savedKey = JSON.stringify(v.saved || []);
  if (savedKey !== lastSaved) {
    lastSaved = savedKey;
    const box = $('saved');
    box.textContent = '';
    (v.saved || []).forEach(function (item) {
      const row = el('div', 'row');
      let keyText = '';
      if (item.key === 'env') {
        keyText = t('connect.has.env', item.env || '');
      } else if (Object.hasOwn(FROM, item.key_from)) {
        keyText = t(FROM[item.key_from]);
      } else if (Object.hasOwn(HAS, item.key)) {
        keyText = t(HAS[item.key]);
      }
      const text = el('div', 'text');
      text.appendChild(el('strong', '', item.name || ''));
      if (item.fault) {
        text.appendChild(say(el('span', 'warn'), item.fault));
      } else {
        text.appendChild(el('span', '', item.model || ''));
        text.appendChild(el('span', 'note', item.base_url || ''));
        text.appendChild(el('span', 'note', keyText));
      }
      row.appendChild(text);
      const acts = el('div', 'acts');
      row.appendChild(acts);
      if (item.current) {
        acts.appendChild(el('span', 'good', t('connect.current')));
      } else if (!item.fault) {
        const use = el('button', '', t('connect.use'));
        use.type = 'button';
        use.setAttribute('aria-label', t('connect.use') + ' ' + item.name);
        use.disabled = !!v.busy;
        use.addEventListener('click', function () {
          invoke('connect_use', { name: item.name }).catch(quiet);
        });
        acts.appendChild(use);
      }
      if (item.key === 'needed') {
        const enter = el('button', '', t('connect.enterKey'));
        enter.type = 'button';
        enter.setAttribute('aria-label', t('connect.enterKey') + ' ' + item.name);
        enter.disabled = !!v.busy;
        enter.addEventListener('click', function () {
          $('add').open = true;
          document.querySelector('input[name="have"][value="address"]').checked = true;
          $('address').value = item.base_url || '';
          $('key').value = '';
          pendingName = item.name;
          stale = true;
          show();
          $('key').focus();
        });
        acts.appendChild(enter);
      }
      const forget = el('button', '', t('connect.forget'));
      forget.type = 'button';
      forget.setAttribute('aria-label', t('connect.forget') + ' ' + item.name);
      forget.disabled = !!v.busy;
      forget.addEventListener('click', function () {
        invoke('connect_forget', { name: item.name }).catch(quiet);
      });
      acts.appendChild(forget);
      box.appendChild(row);
    });
  }
  // 줄은 그대로여도 막힘은 바뀐다.
  $('saved').querySelectorAll('button').forEach(function (b) {
    b.disabled = !!v.busy;
  });
  $('savedNone').hidden = !(!v.saved || v.saved.length === 0);
  // 붙어 본 뒤에 나온 칸은 아래에 가린다. 다 그린 뒤에 내려야 자리가 맞는다.
  if (came) {
    $('modelBox').scrollIntoView({ block: 'nearest' });
  }
}

async function draw() {
  const n = ++last;
  const got = await invoke('connect_view').catch(() => null);
  if (n !== last) return;
  if (!got) {
    setTimeout(draw, 1000); // 실패했다 — 다음 알림을 기다리지 않는다
    return;
  }
  v = got;
  const now = JSON.stringify(v.tested);
  if (now !== filled) {
    filled = now;
    if (v.tested) fill(v.tested);
  }
  show();
}

async function test(base_url, key, name) {
  stale = false;
  typo = null;
  await invoke('connect_test', name ? { base_url, key, name } : { base_url, key });
}

document.querySelectorAll('input[name="have"]').forEach(function (radio) {
  radio.addEventListener('change', function () {
    stale = true;
    pendingName = null;
    unpick();
    show();
  });
});
/** 붙어 본 것을 버리면 고른 표시도 지운다 — 고른 것처럼 보이는데 아무것도 없는 화면을 만들지 않는다. */
function unpick() {
  document.querySelectorAll('input[name="found"]').forEach(function (radio) {
    radio.checked = false;
  });
}
$('find').addEventListener('click', function () {
  stale = true;
  unpick();
  invoke('connect_find').catch(quiet);
});
$('guide').addEventListener('click', function () {
  invoke('connect_guide').catch(quiet);
});
$('address').addEventListener('input', function () {
  stale = true;
  pendingName = null;
  show();
});
$('key').addEventListener('input', function () {
  stale = true;
  show();
});
function runTest() {
  if ($('testBtn').disabled) {
    return; // 칸의 Enter 도 단추와 같이 막힌다
  }
  const address = $('address').value.trim();
  test(address, $('key').value, pendingName).catch(quiet);
}
$('testBtn').addEventListener('click', runTest);
[$('address'), $('key')].forEach(function (input) {
  input.addEventListener('keydown', function (e) {
    if (e.isComposing || e.keyCode === 229) {
      return;
    }
    if (e.key === 'Enter') {
      e.preventDefault();
      if (!e.repeat) {
        runTest();
      }
    }
  });
});
$('model').addEventListener('change', show);
$('modelText').addEventListener('input', show);
$('context').addEventListener('input', function () {
  typo = null;
  show();
});
$('save').addEventListener('click', function () {
  const args = { model: modelValue() };
  const name = $('name').value.trim();
  if (v && v.tested && name && name !== v.tested.name) {
    args.name = name;
  }
  const context = $('context').value.trim();
  if (context !== '') {
    if (!/^[0-9]+$/.test(context)) {
      typo = { at: 'context', text: t('connect.context.digits') };
      lastError = ''; // 같은 잘못이어도 다시 초점을 준다
      show();
      return;
    }
    args.context_tokens = Number(context);
  }
  $('save').disabled = true; // 알림이 오기 전에 두 번 눌리지 않는다
  invoke('connect_save', args).catch(show);
});

(async () => {
  await localize();
  addEventListener('redraw', draw);
  await draw();
})();
