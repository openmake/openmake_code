// 기다리고 누른다.
'use strict';

const LIMIT_MS = 20000;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function until(what, f, ms = LIMIT_MS) {
  const end = Date.now() + ms;
  for (;;) {
    const v = await f();
    if (v) return v;
    if (Date.now() > end) throw new Error(`기다리다 끝남: ${what}`);
    await sleep(50);
  }
}

let presses = 0;
/**
 * 단추를 한 번 누른다. `find` 는 단추를 찾는 식이고, `ask` 는 창에서 식을 돌려 그 JSON 글을 준다 — 창이 없으면 `none`, 묻지 못했으면
 * `failed`, 제때 답이 없으면 `silent` 다. 누르면 닫히는 창은 답하기 전에 사라질 수 있다. 그래서 답을 잃은 물음 뒤에 창이 없으면 누른
 * 것으로 본다(눌린 결과는 부른 쪽이 본다). 창이 남아 있으면 다시 물어도 두 번 누르지 않는다.
 */
function pressed(what, find, ask) {
  const id = ++presses;
  // 화면의 스크립트가 아직 없으면 `find` 가 던진다. 잃은 답과 섞이지 않게 `false` 로 답한다.
  const js = `(() => { try {
    if (window.__pressed === ${id}) return true;
    const b = ${find};
    if (!b || b.disabled || b.getAttribute("aria-disabled")) return false;
    window.__pressed = ${id};
    b.click();
    return true;
  } catch { return false; } })()`;
  let lost = false;
  return until(what, async () => {
    const r = await ask(js);
    if (r === 'none') return lost;
    lost ||= !['true', 'false', 'failed'].includes(r);
    return r === 'true';
  });
}

module.exports = { LIMIT_MS, pressed, sleep, until };
