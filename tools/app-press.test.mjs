// 창 시험의 누르기(tools/app-smoke/press.cjs) — 창이 답을 잃어도 단추는 꼭 한 번 눌린다.
import assert from 'node:assert/strict';
import test from 'node:test';
import vm from 'node:vm';
import press from './app-smoke/press.cjs';

/** 단추 하나가 있는 창. `lose` 는 그 차례의 물음을 돌리고도 답을 잃는다. `closes` 면 누를 때 창이 닫힌다. */
function page({ closes = false, lose = () => false, ready = () => true } = {}) {
  const w = { clicks: 0, asked: 0, open: true };
  const button = { getAttribute: () => null, click: () => { w.clicks += 1; if (closes) w.open = false; } };
  const window = {};
  w.ask = async (js) => {
    w.asked += 1;
    if (!w.open) return 'none';
    const scope = ready(w.asked) ? { window, button } : { window };
    const r = JSON.stringify(vm.runInNewContext(js, scope));
    return lose(w.asked) ? 'silent' : r;
  };
  return w;
}

test('누르면 닫히는 창이 답을 잃어도 누른 것이다', async () => {
  const w = page({ closes: true, lose: () => true });
  await press.pressed('저장', 'button', w.ask);
  assert.deepEqual([w.clicks, w.asked], [1, 2]);
});

test('창이 남아 있으면 답을 잃은 뒤에 다시 물어도 두 번 누르지 않는다', async () => {
  const w = page({ lose: (n) => n < 3 });
  await press.pressed('펴기', 'button', w.ask);
  assert.deepEqual([w.clicks, w.asked], [1, 3]);
});

test('다음 누르기는 같은 창의 같은 단추도 다시 누른다', async () => {
  const w = page();
  await press.pressed('펴기', 'button', w.ask);
  await press.pressed('접기', 'button', w.ask);
  assert.equal(w.clicks, 2);
});

test('아직 없는 창과 화면의 스크립트가 아직 없는 창은 누른 것이 아니다', async () => {
  const w = page({ ready: (n) => n > 4 });
  w.open = false;
  const done = press.pressed('저장', 'button', async (js) => {
    if (w.asked === 2) w.open = true;
    return w.ask(js);
  });
  await done;
  assert.deepEqual([w.clicks, w.asked], [1, 5]);
});

test('답이 온 뒤에 사라진 창은 누른 것이 아니다', async (t) => {
  t.mock.timers.enable({ apis: ['Date'] });
  const w = page({ ready: () => false });
  await assert.rejects(press.pressed('저장', 'button', async (js) => {
    const r = await w.ask(js);
    w.open = false;
    if (w.asked === 3) t.mock.timers.tick(press.LIMIT_MS + 1);
    return r;
  }), /기다리다 끝남: 저장/);
  assert.equal(w.clicks, 0);
});
