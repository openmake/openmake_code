"use strict";
// 입력 칸과 고르는 목록(@ 파일, / 명령과 스킬) — 한글 조합 중 Enter 는 보내지 않는다.
let atFiles = null;
let atIndex = 0;
let atStart = -1;
/** 떠 있는 `/` 목록이 무엇으로 그린 것인가. 열리기 전이면 `null`, 떠 있지 않으면 `undefined`. */
let calledFrom;
/** 떠 있는 `@` 목록이 무엇으로 그린 것인가. 열리기 전이면 `null`, 떠 있지 않으면 `undefined`. */
let atFrom;
let atTurn = 0;
let composerEls = null;
/**
 * 엔진이 그 세션을 다 열 때까지 기다린다. 확인 창이 떠 있는 동안은 사람을 기다리는 것이라 시간을 세지 않는다.
 * 열기 전에 그만둔 것은 대화의 상태로 오지 않는다 — 지난 세션은 목록의 `error` 로 까닭이 오고, 새 세션은 다른 창(폴더·연결)이 뜬다.
 */
async function opened(target, k) {
  let quietFor = 0;
  // 이어서 몇 번이나 묻지도 열지도 않고 있었나.
  let nothing = 0;
  for (let left = 600; left > 0;) {
    await new Promise((r) => setTimeout(r, 100));
    // 저장하지 못하는 세션에는 번호가 없다. 여는 것을 보았거나 앞에 열린 것이 없었으면, 쉬는 상태가 열렸다는 말이다.
    const there = target !== null ? S.liveId === target : S.liveId ? S.liveId !== S.openFrom : S.openSeen || S.openWas === "none";
    if (there && S.liveState === "idle") return true;
    if (S.liveState === "none" && S.openSeen) return false;
    // 폴더를 믿는지, 서버를 켤지도 여는 동안 묻는다. 멈추기가 있어 갇히지 않는다.
    if (S.liveState === "opening" || S.liveState === "asking") { quietFor = 0; openAsks(false); continue; }
    if (++quietFor % 10 !== 3) { if (!S.openAsk) left--; continue; }
    if (target === null) { if (quietFor >= 30) return false; continue; }
    const v = await invoke("chat_sessions").catch(() => null);
    openAsks(!!(v && v.asking));
    if (!v) continue;
    // 다 묻고 막 열기 시작했으면 "여는 중"은 `chat_view` 로 따로 오고 있다. 그 사이를 그만둔 것으로 알지 않게 한 번은 더 본다.
    if (v.asking || v.opening) { nothing = 1; if (v.opening) left -= 10; continue; }
    if (!v.error && ++nothing < 3) continue;
    if (v.error) k.reject = v.error;
    return false;
  }
  return false;
}
function openAsks(yes) { if (yes) S.openQuit = true; if (S.openAsk !== yes) { S.openAsk = yes; renderAll(); } }
async function openFor(target, k) {
  S.openFrom = S.liveId;
  S.openSeen = false;
  S.openQuit = false;
  S.openWas = S.liveState;
  k.reject = "";
  S.opening = target;
  applyView();
  renderAll();
  try {
    const got = target === null ? await invoke("chat_new") : await invoke("chat_sessions_open", { id: target });
    if (got && got.accepted === false) { k.reject = got.text || t("chat.sendFailed"); return false; }
    draw();
    if (await opened(target, k)) return true;
    const err = [...S.liveBlocks].reverse().find((b) => b.kind === "error");
    // 까닭을 듣지 못했고 묻거나 멈춘 적이 있으면, 못 연 것이 아니라 사람이 그만둔 것이다.
    if (!k.reject) k.reject = S.openSeen && err ? { text: err.text, given: err.given } : t((target === null && lacks()) || (S.openQuit ? "chat.ide.notOpened" : "chat.ide.openTimeout"));
    return false;
  } finally {
    S.opening = undefined;
    S.openAsk = false;
    applyView();
  }
}
/** 보낸 글은 받아들여졌을 때만 칸에서 지운다. 기다리는 동안 탭을 옮겨도 이 세션으로만 간다. */
async function sendText(text) {
  if (S.sending || !text.trim()) return;
  const target = S.viewing;
  if (!isLive() && liveBusy()) { S.reject = curKeep().blocked = t("chat.ide.blocked", sessionTitle(S.liveId)); renderComposer(); return; }
  // 고르고 나서 저절로 보내지는 않는다. 글은 칸에 남는다.
  if (target === null && lacks()) { S.reject = t(lacks()); renderComposer(); return; }
  // 새 탭의 것은 세션이 열리면 그 번호로 옮겨 가므로 여기서 잡아 둔다.
  const k = keepOf(target);
  S.sending = true;
  S.sent = text;
  k.reject = "";
  renderComposer();
  let why = "";
  try {
    if (!isLive() || S.liveState === "none") {
      if (!(await openFor(target, k))) { why = k.reject; return; }
    }
    const to = S.liveId;
    const result = await invoke("chat_send", sessionOf(to, { text }));
    if (result && result.accepted) {
      if (k.draft === text) k.draft = "";
      k.answerOpen = false;
      k.follow = true;
      // 칸이 비며 대화의 자리가 커지면 끝이 보이는지 다시 잰다. 먼저 끝으로 옮겨야 그대로 따라간다.
      if (S.viewing === to) { S.follow = true; toEnd(); offerEnd(); }
    } else why = (result && result.text) || t("chat.sendFailed");
  } catch (e) {
    why = t("chat.sendFailed");
  } finally {
    S.sending = false;
    S.sent = null;
    k.reject = why;
    renderAll();
    draw();
  }
}
function initComposer() {
  const host = $("composer");
  host.textContent = "";
  const col = el("div", "col");
  host.appendChild(col);
  const note = el("div", "blocked"); note.hidden = true; col.appendChild(note);
  const rej = el("p"); rej.id = "reject"; rej.setAttribute("role", "status"); col.appendChild(rej);
  const box = el("div", "box");
  const ta = el("textarea");
  ta.id = "input"; ta.rows = 1;
  ta.addEventListener("input", () => {
    S.draft = ta.value;
    S.reject = "";
    renderComposer();
    fitInput(ta);
    if (isWriting() !== S.writing) draw();
    updateAt(ta, box);
  });
  ta.addEventListener("keydown", (e) => {
    if (e.isComposing || e.keyCode === 229) return;
    const list = box.querySelector(".atList");
    // 세션이 열리기를 기다리는 @ 목록도 Esc 로 닫아 둔다. 보이는 것이 없으므로 Esc 의 다른 일은 막지 않는다.
    if (e.key === "Escape" && atFrom === null) atFrom = undefined;
    if (list && !list.hidden) {
      if (e.key === "Escape") { e.preventDefault(); hideAt(box); return; }
      const last = list.querySelectorAll("button").length - 1;
      // 고를 것 없이 한 줄만 떠 있으면 여느 입력 칸이다. 첫 질문이 `/이름` 일 수 있다.
      if (last >= 0 && (e.key === "ArrowDown" || e.key === "ArrowUp")) {
        e.preventDefault();
        atIndex = Math.max(0, Math.min(last, atIndex + (e.key === "ArrowDown" ? 1 : -1)));
        paintAt(box); return;
      }
      if (last >= 0 && e.key === "Enter") { e.preventDefault(); pickAt(ta, box); return; }
    }
    if (e.key === "Enter" && !e.shiftKey) {
      e.preventDefault();
      if (!e.repeat && !composerEls.blocked) sendText(ta.value);
    }
  });
  const row = el("div", "row2");
  row.appendChild(ta);
  const sendBtn = btn("", "", () => {
    if (composerEls.working) stop();
    // 멈추려고 누르는 사이에 일이 끝나면 같은 자리가 보내기로 바뀐다. 그 누름으로 쓰던 글을 보내지 않는다.
    else if (!composerEls.blocked && Date.now() - composerEls.freed > 600) sendText(ta.value);
  });
  row.appendChild(sendBtn);
  box.appendChild(row);
  col.appendChild(box);
  composerEls = { note, rej, box, ta, sendBtn, blocked: false, working: false, freed: 0 };
}
function fitInput(ta) {
  keepPlace(() => {
    ta.style.setProperty("height", "auto");
    ta.style.setProperty("height", Math.min(ta.scrollHeight, 140) + "px");
  });
}
function renderComposer() {
  if (!composerEls) return;
  const { note, rej, ta, sendBtn } = composerEls;
  const opens = S.opening !== undefined && S.opening !== S.viewing;
  const blocked = opens || (!isLive() && !pending() && liveBusy());
  const asks = S.liveState === "asking" || (S.opening !== undefined || S.liveState === "opening") && openWaits();
  composerEls.blocked = blocked;
  // 엔진은 한 번에 한 세션만 연다. 다른 세션에 보내면 앞 세션이 닫히고 그 서버도 꺼진다.
  const stops = !blocked && !isLive() && !!S.draft.trim() && serversUp().length > 0;
  note.hidden = !blocked && !stops;
  if (stops) note.textContent = t("chat.ide.stopsServer", sessionTitle(S.liveId));
  if (blocked) {
    note.textContent = "";
    note.appendChild(el("span", "", t(asks ? "chat.ide.waitOther" : opens || S.liveState === "opening" ? "chat.ide.openingOther" : "chat.ide.blocked",
      sessionTitle(busyId()))));
    note.appendChild(btn(asks ? t("chat.showDialog") : t("chat.ide.viewSession"), "", () => {
      goTab(busyId());
      if (asks) invoke("chat_show_dialog").catch(quiet);
    }));
  }
  // 같은 글을 다시 넣으면 화면 읽기가 다시 읽는다.
  const why = JSON.stringify(S.reject);
  if (why !== composerEls.why) {
    composerEls.why = why;
    rej.textContent = "";
    if (S.reject) say(rej, asLine(S.reject));
  }
  ta.placeholder = t("chat.ide.inputPh");
  ta.setAttribute("aria-label", t("chat.ide.inputPh"));
  if (ta.value !== S.draft) { ta.value = S.draft; fitInput(ta); hideAt(composerEls.box); }
  // 이름을 치는 사이에 세션이 열리거나 닫히면 목록도 따라간다. 닫아 둔 목록은 다시 열지 않는다.
  if (calledFrom !== undefined && calledFrom !== calledNow()) updateAt(ta, composerEls.box);
  // 보내는 중인 글은 곧 비워진다. 받아들여지지 않아 남으면 그때 다시 본다.
  else if (atFrom !== undefined && !S.sending && atFrom !== atNow()) updateAt(ta, composerEls.box);
  const working = isLive() && liveBusy();
  if (composerEls.working && !working) composerEls.freed = Date.now();
  composerEls.working = working;
  sendBtn.textContent = working ? t("chat.stop") : t("chat.send");
  sendBtn.id = working ? "stop" : "send";
  sendBtn.disabled = blocked || curState() === "stopping" || (S.sending && !working);
}
/** 고르는 목록의 자리. 앞의 것은 비운다. */
function atHost(box, label) {
  let host = box.querySelector(".atList");
  if (!host) {
    host = el("div", "atList");
    host.id = "atList";
    host.setAttribute("role", "listbox");
    box.appendChild(host);
  }
  host.setAttribute("aria-label", label);
  host.textContent = "";
  host.hidden = false;
  return host;
}
/** `fill` 은 고르면 넣을 글이다. */
function atItem(host, b, i, fill) {
  b.dataset.fill = fill;
  b.setAttribute("role", "option");
  // 초점은 입력 칸에 있다. 목록이 바뀌면 번호도 바뀌어, 같은 자리의 다른 것을 새로 읽는다.
  b.tabIndex = -1;
  b.id = "at-" + atTurn + "-" + i;
  host.appendChild(b);
}
const CALLED_FROM = { mine: "chat.called.from.mine", bundle: "chat.called.from.bundle", folder: "chat.called.from.folder" };
const CALLED_MAX = 100;
/** 지금 부를 수 있는 이름들. 보는 세션이 열리기 전이면 `null`. */
function calledNow() { return isLive() && S.liveHead ? S.called : null; }
/** 지금 파일 이름을 물을 수 있는 세션. 열리기 전이면 `null`, 저장하지 못해 번호가 없는 세션이면 빈 글. */
function atNow() { return isLive() && S.liveHead ? S.liveId || "" : null; }
/** `/` 로 시작하는 첫 낱말을 쓰는 중이면 그 이름의 목록. 고르면 채우기만 하고, 무엇인지는 보낸 뒤에 엔진이 정한다. */
function updateCalled(ta, box, typed) {
  const q = typed.toLowerCase(), from = calledNow();
  const names = (from || []).filter((n) => n.name.includes(q));
  const list = [...names.filter((n) => n.name.startsWith(q)), ...names.filter((n) => !n.name.startsWith(q))].slice(0, CALLED_MAX);
  hideAt(box);
  calledFrom = from;
  const host = atHost(box, t("chat.called.list"));
  if (!list.length) {
    // 세션을 열기 전에는 폴더를 허락받지 않았다. 이름을 미리 읽지 않는다.
    const none = el("p", "none", t(from ? "chat.called.noMatch" : "chat.called.before"));
    none.setAttribute("role", "status");
    host.appendChild(none);
    return;
  }
  atStart = 0;
  atIndex = 0;
  atTurn++;
  list.forEach((n, i) => {
    const b = btn("", "called", () => { atIndex = i; pickAt(ta, box); });
    b.title = n.description;
    const tags = [["", n.kind === "skill" ? "chat.called.skill" : "chat.called.command"], ["", CALLED_FROM[n.from]]];
    if (n.readOnly) tags.push([" ro", "chat.called.readOnly"]);
    if (n.direct) tags.push([" direct", "chat.called.direct"]);
    b.append(el("span", "nm", "/" + n.name), " ", el("span", "ds", n.description));
    for (const [more, key] of tags) b.append(" ", el("span", "calledTag" + more, t(key)));
    atItem(host, b, i, "/" + n.name);
  });
  paintAt(box);
}
async function updateAt(ta, box) {
  const pos = ta.selectionStart;
  // 첫 낱말에 `/` 가 또 있으면 경로다.
  const word = ta.value.match(/^\/([^\s/]*)(?=\s|$)/);
  if (word && pos > 0 && pos <= word[0].length) { atFiles = null; updateCalled(ta, box, ta.value.slice(1, pos)); return; }
  const before = ta.value.slice(0, pos);
  // 메일 주소의 @ 는 파일이 아니다. 파일의 이름은 열린 세션의 폴더에서만 찾을 수 있다.
  const m = before.match(/(?:^|\s)@([^\s@]*)$/);
  if (!m) { hideAt(box); return; }
  // 세션이 열리는 사이에 친 @ 는 열리면 다시 그린다. Esc 로 닫은 것은 atFrom 이 undefined 라 다시 열지 않는다.
  const from = atNow();
  if (from === null) { hideAt(box); atFrom = null; return; }
  atFrom = from;
  const at = pos - m[1].length - 1;
  const where = S.viewing;
  if (at !== atStart) atFiles = null;
  atStart = at;
  if (!atFiles) {
    try {
      const got = await invoke("files_find", {});
      atFiles = got.accepted ? got.files || [] : [];
    } catch (e) { atFiles = []; }
    if (S.viewing !== where) { atFiles = null; hideAt(box); return; }
  }
  const q = m[1].toLowerCase();
  const list = atFiles.filter((f) => f.toLowerCase().includes(q)).slice(0, 12);
  const host = atHost(box, t("chat.ide.atFiles"));
  if (!list.length) { hideAt(box); atStart = at; return; }
  atIndex = 0;
  atTurn++;
  list.forEach((f, i) => atItem(host, btn(f, "", () => { atIndex = i; pickAt(ta, box); }), i, "@" + f));
  paintAt(box);
}
function paintAt(box) {
  const items = box.querySelectorAll(".atList button");
  items.forEach((b, i) => b.setAttribute("aria-selected", String(i === atIndex)));
  const ta = $("input"), on = items[atIndex];
  // 목록이 떠 있는 동안만 고르는 칸이다. 여느 때는 여러 줄을 쓰는 칸으로 읽힌다.
  for (const [k, v] of [["role", "combobox"], ["aria-expanded", "true"], ["aria-autocomplete", "list"], ["aria-controls", "atList"], ["aria-activedescendant", on.id]]) ta.setAttribute(k, v);
  on.scrollIntoView({ block: "nearest" });
}
function hideAt(box) {
  const host = box.querySelector(".atList");
  if (host) host.hidden = true;
  calledFrom = undefined;
  atFrom = undefined;
  const ta = $("input");
  if (ta) for (const k of ["role", "aria-expanded", "aria-autocomplete", "aria-controls", "aria-activedescendant"]) ta.removeAttribute(k);
  atStart = -1;
}
function pickAt(ta, box) {
  const items = box.querySelectorAll(".atList button");
  const chosen = items[atIndex];
  if (!chosen || atStart < 0) return;
  const fill = chosen.dataset.fill;
  // 이름은 낱말을 통째로 바꾼다. 뒤에 이미 있는 빈칸은 다시 넣지 않는다.
  const rest = fill[0] === "/" ? ta.value.replace(/^\S* ?/, "") : ta.value.slice(ta.selectionStart);
  const next = ta.value.slice(0, atStart) + fill + " " + rest;
  // 닫으면 자리를 잊는다.
  const caret = atStart + fill.length + 1;
  S.draft = next;
  ta.value = next;
  hideAt(box);
  ta.focus();
  ta.setSelectionRange(caret, caret);
}
