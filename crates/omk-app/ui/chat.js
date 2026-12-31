"use strict";
// 대화 창 — 엔진이 준 값을 그리기만 한다. 받은 글은 textContent 로만 넣는다.
// 보는 탭(viewing)과 엔진이 열어 둔 세션(liveId)은 다를 수 있다. 엔진은 한 번에 하나만 연다.
const S = {
  seq: 0, view: null, viewing: undefined, liveId: null, liveState: "none",
  restored: null, liveBlocks: [], liveMore: false, liveHead: null, liveEnded: null, liveTodos: null, lastHead: null,
  opening: undefined, openFrom: null, openSeen: false, openAsk: false, openQuit: false, openWas: "none", dead: null, deadTo: 0, titles: new Map(), hidden: null, looked: new Map(), lookTurn: 0,
  blocks: [], head: null, ended: null, running: [], todos: null, busy: false, again: false,
  follow: true, scopeAll: false, diffMode: "unified", sending: false, sent: null, called: [], cardAns: -1,
  sessions: [], pastData: null, pastOpen: false, pastFind: "", overflowOpen: false, closeAsk: null, popNode: null,
  narrowPane: "flow", whereOpen: null, toolsData: null, doneTabs: new Map(),
  changed: null, changedTurn: 0, toolCache: new Map(), diffCache: new Map(), diffTurn: 0, slid: [],
  at: undefined, tall: undefined, frame: "", due: false, unfolded: new Set(), writing: false, rowNodes: new Map(), rowHash: new Map(), flowSession: undefined,
  told: "", lastCardKey: "", lastTabsKey: "", lastTopKey: "", lastRightKey: "", lastPastKey: "", pastWhy: null, fileNodes: new Map(), keep: new Map()
};
// 줄의 종류와 그 이름. `mcp` 의 이름은 서버가 준다.
const OPS = {
  read: "chat.ide.op.read", list: "chat.ide.op.list", find: "chat.ide.op.find", edit: "chat.ide.op.edit",
  make: "chat.ide.op.make", delete: "chat.ide.op.delete", cmd: "chat.ide.op.cmd", server: "chat.ide.op.server",
  check: "chat.ide.op.check", agent: "chat.ide.op.agent", todo: "chat.ide.op.todo", skill: "chat.ide.op.skill",
  mcp: "chat.ide.op.other", other: "chat.ide.op.other"
};
/** 엔진이 한 번에 주는 조각의 수(`chat::model`) — 처음과, 앞의 것을 더 부를 때. */
const WINDOW = 200, MORE = 100;
const BUSY = ["opening", "running", "asking", "stopping"];
function quiet() {}
function btn(label, cls, fn) {
  const b = el("button", cls || "", label);
  b.type = "button";
  if (fn) b.addEventListener("click", fn);
  return b;
}
function curBlocks() { return S.blocks; }
// 세션마다 따로 남는 것 — 쓰던 글, 펴 둔 줄, 굴린 자리.
function keepOf(id) {
  const key = id || "new";
  if (!S.keep.has(key)) S.keep.set(key, { draft: "", reject: "", lookBad: false, openRows: new Set(), openGroups: new Set(), closedFiles: new Set(), openFiles: new Set(),
    hlFile: null, scroll: 0, follow: true, answerOpen: false, todosOpen: false });
  return S.keep.get(key);
}
function curKeep() { return keepOf(S.viewing); }
for (const name of ["draft", "reject", "openRows", "openGroups", "closedFiles", "openFiles", "hlFile", "answerOpen"]) {
  Object.defineProperty(S, name, { get() { return curKeep()[name]; }, set(v) { curKeep()[name] = v; } });
}
/** 이 탭을 여는 중인데 엔진은 아직 앞 세션을 열어 두었다(여는 것을 먼저 묻는 동안이 그렇다). 앞 세션의 것을 이 탭에 보이지 않는다. */
function pending() { return S.opening !== undefined && S.opening === S.viewing && S.liveId === S.openFrom && S.liveState !== "opening"; }
/** 보는 탭이 엔진이 연 세션인가. 새 탭(null)은 열린 세션이 없을 때만 그렇다. */
function isLive() { return !pending() && ((S.opening !== undefined && S.opening === S.viewing) || S.viewing === S.liveId); }
/** 보는 탭의 기록을 아직 읽지 않았다. */
function unread() { return !!S.viewing && !isLive() && !S.looked.has(S.viewing); }
function curState() { return pending() ? "opening" : isLive() ? S.liveState : "idle"; }
/** 지금 열리거나 일하는 세션. 여는 동안에는 엔진이 아직 이름을 주지 않는다. */
function busyId() { return S.opening !== undefined ? S.opening : S.liveId; }
/** 여는 동안 확인 창이 떠 있다. 폴더와 서버는 `waits` 로, 이어 여는 것은 목록의 `asking` 으로 온다. */
function openWaits() { return S.openAsk || !!(S.view && S.view.waits); }
/** 열린 세션이 없고 고르지 않은 것이 있으면 그 말. */
function lacks() {
  const s = !S.liveId && S.view && S.view.setup;
  return !s ? "" : !s.model ? "chat.ide.needModel" : !s.name ? "chat.ide.needFolder" : "";
}
/** 저장하지 못한 세션에는 번호가 없다. 그때 번호를 주면 엔진이 거절하므로 뺀다. */
function sessionOf(id, args) { return S.liveId ? Object.assign({ session: id }, args) : args; }
/** 열린 세션이 띄워 지금 떠 있는 서버의 이름. */
function serversUp() { return (S.liveId && S.view && S.view.servers) || []; }
/** 보고 있는 세션의 일이다. 그사이 다른 세션이 열렸으면 엔진이 번호를 보고 거절한다. */
function act(name, args) {
  const k = curKeep();
  return invoke(name, sessionOf(S.viewing, args)).then((got) => {
    // 받아들여졌으면 앞의 거절은 지난 일이다.
    const why = got && got.accepted === false ? got.text || t("chat.sendFailed") : "";
    if (k.reject !== why) { k.reject = why; renderComposer(); }
  }).catch(quiet);
}
function stop() {
  if (S.opening !== undefined) S.openQuit = true;
  return invoke("chat_stop", S.liveState === "opening" ? {} : sessionOf(S.liveId, {})).catch(quiet);
}
function liveBusy() { return BUSY.includes(S.liveState); }
function lastGroup(blocks) {
  for (let i = blocks.length - 1; i >= 0; i--) if (blocks[i].kind === "question") return blocks.slice(i);
  return blocks;
}
/** 마지막으로 시킨 일이 되돌려져 있으면 그 조각. 다시 했으면 없다. */
function undoneNow() {
  const u = [...lastGroup(curBlocks())].reverse().find((b) => b.kind === "undone");
  return u && !u.redo && (u.files || []).some((f) => f.state !== "skipped") ? u : null;
}
/** 엔진의 "이번 일"은 마지막으로 파일이 바뀐 일이다. 아무것도 바꾸지 않은 일에 앞 일의 파일을 보이지 않게, 이번 일이 파일에 손댔는지 본다. */
function touchedNow() {
  return lastGroup(curBlocks()).some((b) => b.kind === "changed" ||
    (b.kind === "tool" && b.state !== "denied" && ["edit", "make", "delete", "agent"].includes(b.op)));
}
/** 지금 고른 범위의 바뀐 파일. */
function changedNow() { return S.changed && (S.scopeAll || touchedNow()) ? (S.changed.files || []).slice() : []; }
function counts(blocks) {
  const files = new Set();
  let cmds = 0, fails = 0, fixed = 0, denied = 0;
  for (const b of lastGroup(blocks)) {
    if (b.kind === "tool") {
      if (b.change && b.change.path && b.state !== "failed" && b.state !== "denied") files.add(b.change.path);
      if ((b.op === "cmd" || b.op === "server") && b.state !== "denied") cmds++;
      if (b.state === "failed") { if (fixedLater(b)) fixed++; else fails++; }
      if (b.state === "denied") denied++;
    }
    if (b.kind === "changed") for (const f of b.files || []) files.add(f.path);
  }
  return { files: files.size, cmds, fails, fixed, denied };
}
// 명령의 쉬운 풀이. 낱말만 보면 `rm -rf test` 도 시험이 되므로, 명령 전체가 이 가운데 하나일 때만 말한다.
const EASY = [
  [/^((npm|pnpm|yarn) run |pnpm |yarn )typecheck$|^(npx )?tsc( --noEmit)?$|^cargo check$/, "chat.ide.easyTypecheck"],
  [/^(npm|pnpm|yarn)( run)? test$|^cargo test$|^(python3? -m )?pytest$|^go test \.\/\.\.\.$/, "chat.ide.easyTest"],
  [/^((npm|pnpm|yarn) run |pnpm |yarn )build$|^cargo build( --release)?$|^go build \.\/\.\.\.$/, "chat.ide.easyBuild"],
  [/^npm (install|ci)$|^(pnpm|yarn) install$/, "chat.ide.easyInstall"],
  [/^((npm|pnpm|yarn) run |pnpm |yarn )lint$|^cargo clippy$/, "chat.ide.easyLint"],
  [/^cargo fmt$/, "chat.ide.easyFormat"],
  [/^git (status|diff)$/, "chat.ide.easyGit"]
];
function easyOf(b) {
  if (b.op !== "cmd" || b.state !== "done") return "";
  const hit = EASY.find(([is]) => is.test(b.shown || ""));
  return hit ? t(hit[1]) : "";
}
/** 엔진이 부른 그대로 — 도구의 이름과 인자. 줄에는 사람이 읽는 말이 있으므로 여기서만 보인다. */
function rawOf(b) { return [b.name, b.shown].filter((x, i, all) => x && all.indexOf(x) === i).join(" "); }
/** 이 줄이 무엇에 한 일인가. 기본 도구의 이름은 모델의 말이라 그대로 보이지 않는다. */
function whatOf(b) {
  if (b.op === "todo") return t(b.state === "done" ? "chat.ide.todoDone" : "chat.ide.todoList");
  if (b.name === "test_detect") return t("chat.ide.findTests");
  if ((b.op === "find" && !b.shown) || (b.op === "list" && (!b.shown || b.shown === "."))) return t("chat.ide.wholeFolder");
  return b.shown || (b.mcp && b.mcp.tool) || b.name || "";
}
/** 읽은 줄이나 찾은 곳의 수. 엔진이 셀 수 있을 때만 준다. */
function countOf(c) {
  const [one, many] = (c && {
    lines: ["chat.ide.countLinesOne", "chat.ide.countLines"],
    places: ["chat.ide.countPlacesOne", "chat.ide.countPlaces"],
    items: ["chat.ide.countItemsOne", "chat.ide.countItems"],
  }[c.of]) || [];
  return many ? t(c.n === 1 ? one : many, c.n) : "";
}
function opTag(b) {
  return el("span", "toolTag " + (OPS[b.op] ? b.op : "other"), b.mcp && b.mcp.server ? b.mcp.server : t(OPS[b.op] || OPS.other));
}
/** 확인 창이 묻는 도구. 하위 에이전트가 물으면 그 줄도 도는 중이라, 가장 늦게 시작한 것이 묻는 것이다. */
function asked() { return S.running[S.running.length - 1]; }
function asksFor(b) { return S.liveState === "asking" && !!asked() && asked().id === b.id; }
/** 까닭은 글이거나 엔진의 말(`{text, given}`)이다. */
function asLine(why) { return typeof why === "string" ? { text: why } : why; }
/**
 * 칸을 다시 그려도 초점은 같은 것에 남는다. 그것이 없어졌으면 그 자리에 온 것에 선다.
 * 막히거나 숨었으면 앞의 것으로 간다 — 접힌 칸 안에 있었으면 그 칸을 여는 단추다.
 */
function keepFocus(host, paint) {
  const list = () => [...host.querySelectorAll("button,input,[tabindex]")];
  const name = (e) => e.id || e.getAttribute("aria-label") || e.textContent || e.placeholder;
  const held = document.activeElement, at = host.contains(held) ? list().indexOf(held) : -1;
  const was = at < 0 ? "" : name(held);
  paint();
  if (at < 0 || host.contains(document.activeElement)) return;
  const next = list(), can = (e) => !e.disabled && e.checkVisibility();
  const same = !next[at] || name(next[at]) !== was ? next.findIndex((e) => name(e) === was) : at;
  const from = same < 0 ? Math.min(at, next.length - 1) : same;
  const to = next.slice(0, from + 1).reverse().find(can) || next.slice(from + 1).find(can) || $("input");
  if (to) to.focus({ preventScroll: true });
}
function renderAll() {
  renderTabs();
  renderTop();
  renderCard();
  renderNarrow();
  renderFlow();
  renderComposer();
  renderChanges();
}
/** 보내는 중인 글은 받아들여질 때까지 칸에 남아 있을 뿐 쓰는 중이 아니다. */
function isWriting() { const text = $("input").value; return text.trim() !== "" && text !== S.sent; }
async function draw() {
  if (S.busy) { S.again = true; return; }
  S.busy = true;
  try {
    do {
      S.again = false;
      // 쓰는 중인지만 알린다. 쓰던 글은 보낼 때까지 이 창에만 있다.
      S.writing = isWriting();
      const v = await invoke("chat_view", { since: S.seq, writing: S.writing });
      const same = v.seq === S.seq;
      S.seq = v.seq;
      acceptView(v, same);
    } while (S.again);
  } catch (e) {
    setTimeout(draw, 1000);
  } finally { S.busy = false; }
}
/** `same` 이면 새로 온 것이 없다 — 쓰는 중인지만 알리고 받은 답이다. */
function acceptView(v, same) {
  // 굴렸는데 스크롤의 알림이 아직 오지 않았으면, 다시 그리기 전에 적는다. 적지 않으면 끝으로 되돌린다.
  if (S.at !== undefined) flowMoved();
  const oldLive = S.liveId, oldState = S.liveState, wasLive = isLive(), first = S.view === null;
  S.view = v;
  S.liveState = v.state || "none";
  S.liveId = v.live ? v.live.id : null;
  if (S.opening !== undefined && S.liveState === "opening") S.openSeen = true;
  if (S.opening !== undefined && openWaits()) S.openQuit = true;
  // 막던 일이 끝났으면 막혔다는 말도 지난 일이다.
  if (!liveBusy() || S.liveId !== oldLive) for (const k of S.keep.values()) {
    if (k.blocked && k.reject === k.blocked) k.reject = "";
    k.blocked = "";
  }
  const got = v.blocks || [];
  // 아무것도 시키지 않은 세션은 디스크에 남지 않는다. 다른 세션으로 넘어가면 그 탭도 거두되, 쓰다 둔 글이 있으면 둔다.
  const bare = oldLive && oldLive !== S.liveId && oldState !== "opening" && S.liveHead && !S.liveMore &&
    !S.liveBlocks.some((b) => b.kind === "question") && !S.titles.has(oldLive) &&
    !((S.keep.get(oldLive) || {}).draft || "").trim();
  // `from` 앞의 것은 그대로고 뒤는 새로 받은 것이다. 1 이면 모두 바뀐다.
  S.liveBlocks = S.liveBlocks.filter((b) => b.id < v.from).concat(got);
  // 번호는 앱이 켜진 동안 이어 센다. 새 세션도 1 에서 시작하지 않으므로, 한 쪽을 다 채워 왔을 때만 앞의 것이 있을 수 있다.
  if (S.liveBlocks.length === got.length) S.liveMore = got.length >= WINDOW;
  if (S.follow && isLive() && S.liveBlocks.length > 600) { S.liveBlocks = S.liveBlocks.slice(-400); S.liveMore = true; }
  S.liveHead = v.head || null;
  if (v.head) S.lastHead = v.head;
  S.liveEnded = v.ended || null;
  if (v.todos !== null && v.todos !== undefined) S.liveTodos = v.todos;
  // 세션이 열린 뒤 한 번만 온다.
  if (v.called) S.called = v.called;
  if (oldLive !== S.liveId) {
    S.toolCache.clear();
    S.diffCache.clear();
    if (oldLive) S.looked.delete(oldLive);
    S.hidden = null;
  }
  if (S.dead && S.dead.id === S.liveId) S.dead = null;
  // 저절로 끝난 세션은 디스크에 남아 있다. 보던 탭을 그대로 두고 까닭만 덧붙여, 거기서 이어서 열 수 있게 한다.
  const died = S.opening === undefined && !!oldLive && !S.liveId && S.liveState === "none" && S.liveBlocks.some((b) => b.kind === "question");
  if (died) {
    S.dead = { id: oldLive, why: [...S.liveBlocks].reverse().find((b) => b.kind === "error") || null };
    S.deadTo = S.liveBlocks[S.liveBlocks.length - 1].id;
    if (S.viewing !== oldLive) S.doneTabs.set(oldLive, "fail");
  }
  const landed = S.opening === null && S.liveId && S.liveId !== S.openFrom;
  // 새 탭을 보는 동안 폴더나 연결을 골라 열린 세션도 그 탭의 것이다.
  const named = S.opening === undefined && S.viewing === null && S.liveId && S.liveId !== oldLive;
  if (landed || named) {
    // 새 탭이 제 이름을 얻었다. 쓰던 글도 함께 옮긴다.
    setTabs(openTabs().map((x) => (x === "new" ? S.liveId : x)));
    S.keep.set(S.liveId, keepOf(null));
    // 고르라던 것을 골라 열린 것이다.
    keepOf(S.liveId).reject = "";
    S.keep.delete("new");
    if (S.viewing === null) S.viewing = S.liveId;
    if (landed) S.opening = S.liveId;
  }
  if (S.viewing === undefined) S.viewing = S.liveId;
  // 메뉴나 연결 창에서 열린 세션이 바뀌면, 그것을 보고 있던 화면도 따라간다. 다른 탭을 보고 있었으면 그대로 둔다.
  else if (S.opening === undefined && wasLive && !died && oldLive !== S.liveId) S.viewing = S.liveId;
  if (bare && S.viewing !== oldLive) setTabs(openTabs().filter((x) => x !== oldLive));
  if (S.liveId && S.viewing !== S.liveId && oldLive === S.liveId && oldState !== "idle" && oldState !== "opening" &&
      S.liveState === "idle" && S.liveEnded !== "refused") S.doneTabs.set(S.liveId, S.liveEnded === "failed" ? "fail" : S.liveEnded === "stopped" ? "stop" : "done");
  let touched = false;
  for (const b of got) {
    if (b.kind === "tool" && b.change && b.change.path) { touched = true; staleDiff(b.change.path); }
    if (b.kind === "changed" || b.kind === "undone") { touched = true; for (const f of b.files || []) staleDiff(f.path); }
  }
  applyView();
  renderAll();
  if (isLive() && (first || touched || oldLive !== S.liveId || (oldState !== "idle" && S.liveState === "idle"))) loadChanged();
  if (S.whereOpen === "tools" && wasLive && JSON.stringify(S.toolsFor) !== JSON.stringify(v.head && v.head.tools)) loadTools();
  if (first) S.restored = new Set(openTabs().filter((x) => x !== "new"));
  const newer = first || oldLive !== S.liveId || (oldState !== S.liveState && S.liveState === "idle");
  // 펴 놓고 보는 중이면 더 본 줄이 접히니 다시 찾지 않는다.
  if (newer && !(S.pastOpen && S.pastData)) findSessions();
  else if (newer || S.pastOpen || (S.pastData && (S.pastData.loading || S.pastData.deleting))) loadSessions();
  if (unread()) look(S.viewing);
  if (S.follow && isLive()) { if (oldState !== "idle" && oldState !== "opening" && S.liveState === "idle") { toTask(); seeEnd(); } else if (!same || oldState !== S.liveState) toEnd(); }
}
/** 앞의 것이 더 있는가. 열지 않은 세션의 조각 번호는 1 부터가 아니라 엔진이 주는 `more` 로만 안다. */
function hasEarlier() {
  if (!isLive()) return !!(S.looked.get(S.viewing) || {}).more;
  return S.liveMore;
}
/** 보는 탭의 값을 고른다. */
function applyView() {
  const seen = S.looked.get(S.viewing);
  S.running = [];
  S.todos = null;
  if (isLive()) {
    S.blocks = S.viewing === null && S.deadTo ? S.liveBlocks.filter((b) => b.id > S.deadTo) : S.liveBlocks; S.head = S.liveHead; S.ended = S.liveEnded;
    S.running = (S.view && S.view.running) || [];
    S.todos = S.liveTodos;
  } else if (S.viewing === null) { S.blocks = []; S.head = S.liveHead || S.lastHead; S.ended = null; }
  else { S.blocks = seen ? seen.blocks : []; S.head = seen ? seen.head : null; S.ended = seen ? seen.ended : null; }
}
/** 열지 않고 읽기만 한다. */
async function look(id) {
  const turn = ++S.lookTurn;
  let v;
  try { v = await invoke("chat_session_look", { id }); } catch (e) { v = { accepted: false }; }
  if (turn !== S.lookTurn) return;
  if (v.accepted && S.dead && S.dead.id === id) {
    if (S.dead.why) v.blocks = (v.blocks || []).concat([Object.assign({}, S.dead.why, { id: 2 ** 52 })]);
    v.ended = "failed";
  }
  if (v.accepted) S.looked.set(id, { blocks: v.blocks || [], head: v.head || null, ended: v.ended || null, more: !!v.more });
  if (S.viewing !== id || isLive()) return;
  if (!v.accepted) { S.reject = v.error || v.text || t("chat.ide.unread"); curKeep().lookBad = true; renderComposer(); return; }
  if (curKeep().lookBad) { S.reject = ""; curKeep().lookBad = false; }
  applyView();
  renderAll();
  toKept();
  loadChanged();
}
function frame() { return innerWidth + "x" + innerHeight; }
/** 지금 자리와, 그 자리를 잰 칸의 높이와 창의 크기를 적는다. */
function mark() { const f = $("flow"); S.at = f.scrollTop; S.tall = f.clientHeight; S.frame = frame(); }
function toEnd() { const f = $("flow"); f.scrollTop = f.scrollHeight; mark(); }
/** 끝난 일은 시킨 말부터 보인다. */
function toTask() {
  const q = [...curBlocks()].reverse().find((b) => b.kind === "question");
  const node = q && S.rowNodes.get(q.id);
  const f = $("flow");
  if (node) f.scrollTop += node.getBoundingClientRect().top - f.getBoundingClientRect().top - 8;
  mark();
  // 가려진 동안에는 옮겨지지 않는다. 다시 보일 때 옮긴다.
  S.due = !S.tall;
}
/** 끝을 보고 있는지 다시 잰다. 자리를 옮긴 뒤 바로 부른다 — 스크롤의 알림은 늦게 와서, 그 사이에 다시 그리면 끝으로 되돌아간다. */
function seeEnd() {
  const f = $("flow");
  // 좁은 창에서 "바뀐 파일"을 보는 동안에는 대화의 자리가 없고, 아직 읽지 않은 세션은 비어 있다. 그 자리를 이 탭의 자리로 적지 않는다.
  if (!f.clientHeight) S.tall = 0;
  if (!f.clientHeight || unread()) { offerEnd(); return; }
  // 단추가 차지한 줄(위아래 여백까지)은 빼고 잰다. 단추가 가린 만큼을 끝이 아닌 것으로 세면, 창을 도로 키워도 단추가 남는다.
  const b = $("toBottom"), gap = b.hidden ? null : getComputedStyle(b);
  const own = gap ? b.offsetHeight + parseFloat(gap.marginTop) + parseFloat(gap.marginBottom) : 0;
  S.follow = f.scrollHeight - f.scrollTop - f.clientHeight - own < 24;
  mark();
  Object.assign(curKeep(), { scroll: f.scrollTop, follow: S.follow });
  offerEnd();
}
function toKept() {
  const k = curKeep();
  S.follow = k.follow;
  if (!k.follow) $("flow").scrollTop = k.scroll;
  else if (curState() === "idle") { toTask(); seeEnd(); }
  else toEnd();
  mark();
  offerEnd();
}
/** 카드나 입력 칸을 다시 그리는 사이에 그것이 잠깐 작아지면, 대화의 칸이 커져 브라우저가 자리를 위로 옮긴다. 다 그린 뒤 앞의 자리로 돌려놓는다. */
function keepPlace(paint) {
  const f = $("flow"), top = f.scrollTop;
  paint();
  if (f.scrollTop !== top) f.scrollTop = top;
}
/** 대화의 칸이 가려졌다가 다시 보인다. */
function shown() { return S.tall === 0 && $("flow").clientHeight > 0; }
/**
 * 적어 둔 자리와 다를 때만 굴린 것이다. 칸이 커져 브라우저가 옮긴 자리의 알림은 늦게 와서, 그때 다시 재면 그사이 작아진 칸에서 끝을 놓친다.
 * 끝을 보던 칸의 높이까지 달라졌으면 그것도 굴린 것이 아니다 — Chromium 은 칸이 도로 작아지면 앞서 작았을 때의 자리로 스스로 옮긴다.
 * 그 사이에 사람이 위로 굴렸을 수도 있다. 창의 크기가 그대로면 브라우저는 적어 둔 자리나 끝보다 위로 옮기지 않으므로, 더 위에 있으면 굴린 것이다.
 */
function flowMoved() {
  const f = $("flow"), at = f.scrollTop;
  if (shown()) { flowSized(); return; }
  if (at === S.at) return;
  const up = S.frame === frame() && at < Math.min(S.at, f.scrollHeight - f.clientHeight) - 1;
  if (S.follow && f.clientHeight !== S.tall && !up) flowSized(); else seeEnd();
}
/** 쉬는 중에 브라우저가 옮긴 자리인가 — 적어 둔 자리보다 아래로 갔거나, 커진 칸의 끝까지 밀렸다. 그 밖에 위로 간 것은 사람이 굴린 것이다. */
function pushed() {
  const f = $("flow"), at = f.scrollTop;
  return at > S.at || (at < S.at && at >= f.scrollHeight - f.clientHeight - 1);
}
/** 대화의 칸이 커지거나 작아졌다. 일하는 중에 끝을 보고 있었으면 끝에 남고, 아니면 끝이 보이는지 다시 잰다. `was` 는 카드를 다시 그리기 앞에 본 [`pushed`] 다. */
function flowSized(was) {
  // 가려진 동안 탭을 바꾸거나 일이 끝났으면 자리를 옮기지 못했다. 지금 자리는 앞 탭의 것일 수 있다. 끝을 보다가 가리기만 했으면 끝에 둔다.
  if (shown()) { if (S.follow && !S.due) { toEnd(); offerEnd(); } else toKept(); return; }
  if (S.follow && isLive() && curState() !== "idle") { toEnd(); offerEnd(); return; }
  // 쉬는 중에는 내용이 그대로다. 브라우저가 옮긴 것은 적어 둔 자리로 돌려놓고 잰다.
  if (curState() === "idle" && (was || pushed()) && !unread()) $("flow").scrollTop = S.at;
  seeEnd();
}
/** 끝을 보고 있지 않으면 끝으로 가는 단추를 둔다. 단추의 줄 때문에 대화가 거의 안 남는 작은 창에는 두지 않는다. */
function offerEnd() {
  const b = $("toBottom");
  b.hidden = S.follow;
  if (!b.hidden && $("flow").clientHeight < 80) b.hidden = true;
}
function goTab(id) {
  if (S.viewing === id) return;
  S.viewing = id;
  S.doneTabs.delete(id);
  S.closeAsk = null;
  S.changed = null;
  S.changedTurn++;
  if (id && id === S.hidden) S.hidden = null;
  if (id && !openTabs().includes(id)) setTabs(openTabs().concat([id]));
  applyView();
  renderAll();
  toKept();
  if (!isLive() && id && !S.looked.has(id)) look(id); else loadChanged();
}
// 세션의 번호만 이 PC 에 남는다. 제목이나 나눈 글은 남기지 않는다.
let tabsCache = null;
function openTabs() {
  if (!tabsCache) {
    try { tabsCache = JSON.parse(localStorage.getItem("omk.tabs") || "[]").filter((x) => typeof x === "string" && /^[\w-]{1,64}$/.test(x)); }
    catch (e) { tabsCache = []; }
  }
  return tabsCache;
}
function setTabs(list) {
  tabsCache = [...new Set(list)];
  try { localStorage.setItem("omk.tabs", JSON.stringify(tabsCache.filter((x) => x !== "new"))); } catch (e) { quiet(); }
}
/** 엔진은 찾으라고 할 때만 디스크를 다시 읽고, 다 읽으면 redraw 로 알린다. 탭은 다른 폴더의 세션일 수 있어 모든 폴더에서 찾는다. */
async function findSessions() {
  // 새로 찾으면 엔진이 지운 결과를 버린다. 지운 세션의 탭을 닫으려면 먼저 읽는다.
  if (S.pastData && S.pastData.deleting) await loadSessions();
  try { await invoke("chat_sessions_find", { text: S.pastFind, all: true }); } catch (e) { return; }
  loadSessions();
}
async function loadSessions() {
  try {
    const v = await invoke("chat_sessions");
    // 지운 뒤 목록을 다시 읽을 때까지는 지운 세션이 남아 온다.
    const gone = v.gone || [];
    S.sessions = (v.rows || []).filter((r) => !gone.includes(r.id));
    gone.forEach(forget);
    // 찾는 동안에는 맞는 세션만 온다. 탭의 이름은 앞서 안 것을 쓴다.
    for (const r of S.sessions) if (r.title) S.titles.set(r.id, r.title);
    S.pastData = v;
    // 지난번에 열어 둔 탭 가운데 그사이 지워진 세션만 거둔다. 이번에 연 탭은 목록에 없어도 건드리지 않는다.
    if (S.restored && !v.more && !v.loading && !v.error && !S.pastFind) {
      const ids = new Set(S.sessions.map((r) => r.id));
      const left = openTabs().filter((x) => !S.restored.has(x) || ids.has(x) || x === S.liveId || x === S.viewing);
      S.restored = null;
      if (left.length !== openTabs().length) setTabs(left);
    }
  } catch (e) { return; }
  renderTabs();
  if (S.pastOpen) renderPast();
}
/** 지운 세션의 것을 이 창에도 남기지 않는다 — 탭, 그려 둔 기록, 쓰던 글, 펴 본 내용. */
function forget(id) {
  if (id === S.liveId) return;
  if (openTabs().includes(id) || S.viewing === id) closeTab(id);
  for (const m of [S.looked, S.titles, S.doneTabs, S.keep]) m.delete(id);
  for (const m of [S.toolCache, S.diffCache]) for (const k of [...m.keys()]) if (k.startsWith(id + ":")) m.delete(k);
  if (S.dead && S.dead.id === id) S.dead = null;
}
function sessionTitle(id) {
  if (!id) return t("chat.ide.newSession");
  if (S.titles.has(id)) return S.titles.get(id);
  const from = id === S.liveId ? S.liveBlocks : (S.looked.get(id) || { blocks: [] }).blocks;
  const q = from.find((b) => b.kind === "question");
  if (q) return (q.text || "").split("\n")[0].slice(0, 60);
  return id === S.liveId ? t("chat.ide.newSession") : t("chat.ide.untitled");
}
/** 열린 것을 닫는다. 닫을 것이 있었으면 참. */
function closePops() {
  if (!S.whereOpen && !S.pastOpen && !S.overflowOpen && S.closeAsk === null) return false;
  const asked = document.querySelector("#tabs .askClose");
  const held = !!asked && asked.contains(document.activeElement);
  const inList = !!document.activeElement.closest("#tabs .tabPop");
  S.whereOpen = null; S.overflowOpen = false; S.closeAsk = null;
  if (S.pastOpen) togglePast();
  renderTop();
  renderTabs();
  if (held) focusTab();
  if (inList) $("overflowBtn").focus();
  return true;
}
// 상태 줄
function wherePop(host, key, label, name, sub, dotCls, rows, actLabel, actFn, note) {
  host.textContent = "";
  const b = el("button");
  b.type = "button";
  b.setAttribute("aria-expanded", String(S.whereOpen === key));
  if (label) b.appendChild(el("span", "lb", label));
  if (dotCls) b.appendChild(el("span", "st " + dotCls));
  b.appendChild(el("span", "", name || ""));
  if (sub) b.appendChild(el("small", "", sub));
  b.addEventListener("click", () => { S.whereOpen = S.whereOpen === key ? null : key; if (key === "tools" && S.whereOpen) { S.toolsData = null; loadTools(); } S.lastTopKey = ""; renderTop(); });
  host.appendChild(b);
  const pop = el("div", "pop" + (S.whereOpen === key ? " on" : ""));
  if (rows && rows.length) {
    const dl = el("dl");
    for (const [k, val] of rows) { dl.appendChild(el("dt", "", k)); dl.appendChild(el("dd", "", val)); }
    pop.appendChild(dl);
  }
  if (note) pop.appendChild(el("p", "", note));
  if (actLabel) pop.appendChild(btn(actLabel, "", actFn));
  host.appendChild(pop);
}
function renderTop() {
  const h = S.head;
  const used = isLive() && S.view ? S.view.used || 0 : 0;
  const key = JSON.stringify([h, S.whereOpen, S.viewing, S.toolsData, used, liveBusy(), isLive() && serversUp(), S.view && S.view.update]);
  if (key === S.lastTopKey) return;
  S.lastTopKey = key;
  keepFocus($("top"), () => paintTop(h, used));
}
function paintTop(h, usedNow) {
  const folder = $("whereFolder"), model = $("whereModel"), tools = $("whereTools"),
        ctx = $("whereCtx"), box = $("whereBox"), servers = $("whereServers");
  paintUpdate($("whereUpdate"));
  if (!h) { [folder, model, tools, servers, ctx, box].forEach((x) => { x.textContent = ""; }); return; }
  wherePop(folder, "folder", t("chat.ide.folder"), h.name || "", (h.short || "") + (h.branch ? " · " + h.branch : ""),
    "", [[t("chat.ide.folder"), h.short || ""], [t("chat.ide.branch"), h.branch || ""]],
    t("chat.ide.otherFolder"), () => invoke("chat_pick_folder").catch(quiet), t(liveBusy() ? "chat.ide.folderBusy" : "chat.ide.branchNote"));
  // 일하는 중에 고르면 엔진이 듣지 않는다.
  if (liveBusy()) { const other = folder.querySelector(".pop .btn, .pop button"); if (other) other.disabled = true; }
  const link = h.link || "unknown";
  const dot = link === "ok" ? "ok" : link === "unknown" ? "unknown" : "down";
  const place = h.host === "local" ? t("chat.ide.thisPc") : h.host || "";
  wherePop(model, "model", t("chat.ide.model"), h.model || "", place, dot,
    [[t("chat.ide.model"), h.model || ""], [t("chat.ide.place"), place],
     [t("chat.ide.linkState"), link === "ok" ? t("connect.tested") : link === "unknown" ? t("chat.ide.linkUnknown") : t("chat.ide.linkDown")]],
    t("chat.ide.changeModel"), () => invoke("chat_open_connect").catch(quiet), "");
  if (h.tools) {
    // 바깥 도구가 하나도 없어도 자리를 비우지 않는다. 열지 않은 세션은 무엇을 쓰는지 모르므로 `tools` 가 오지 않는다.
    const n = h.tools;
    wherePop(tools, "tools", t("chat.ide.tools"), n.on || n.bad ? t("chat.ide.toolsOn", n.on || 0, n.bad || 0) : t("chat.ide.toolsBase"), "", "", [], null, null, "");
    if (S.whereOpen === "tools" && S.toolsData) fillToolsPop(tools);
  } else tools.textContent = "";
  const up = isLive() ? serversUp() : [];
  if (up.length) {
    wherePop(servers, "servers", t("chat.ide.servers"), String(up.length), up.join(", "), "",
      up.map((name, i) => [i ? "" : t("chat.ide.servers"), name]), null, null, t("chat.ide.serversNote"));
  } else servers.textContent = "";
  if (h.context > 0 && isLive()) {
    const used = Math.round(100 * usedNow / h.context) + "%";
    wherePop(ctx, "ctx", t("chat.ide.context"), used, "", "", [], null, null, t("chat.ide.contextNote", used));
  } else ctx.textContent = "";
  if (h.sandbox) {
    const note = h.sandbox === "on" ? t("chat.ide.sandboxOn") : h.sandbox === "off" ? t("chat.ide.sandboxOff") : t("chat.ide.sandboxNone");
    wherePop(box, "box", t("chat.ide.sandbox"), t(h.sandbox === "on" ? "chat.ide.boxOn" : h.sandbox === "off" ? "chat.ide.boxOff" : "chat.ide.boxNone"), "", h.sandbox === "on" ? "ok" : "mid", [], null, null, note);
  } else box.textContent = "";
}
/** 새 판은 창으로 끼어들지 않고 상태 줄의 끝에서 말한다. 받기 전의 물음은 확인 창이 한다. */
function paintUpdate(host) {
  const u = S.view && S.view.update;
  if (!u) { host.textContent = ""; return; }
  if (u.fetching) { wherePop(host, "update", "", t("menu.fetchingUpdate", u.version), "", "", [], null, null, t("chat.ide.updateNote")); return; }
  const busy = liveBusy();
  wherePop(host, "update", "", t("chat.ide.update", u.version), "", "", [],
    t("chat.ide.updateNow"), () => { closePops(); invoke("chat_update").catch(quiet); }, t(busy ? "chat.notNow" : "chat.ide.updateNote"));
  if (busy) host.querySelector(".pop button").disabled = true;
}
async function loadTools() {
  S.toolsFor = S.liveHead && S.liveHead.tools;
  try { S.toolsData = await invoke("chat_tools", {}); S.lastTopKey = ""; renderTop(); }
  catch (e) { quiet(); }
}
function fillToolsPop(host) {
  const pop = host.querySelector(".pop");
  if (!pop || pop.dataset.filled) return;
  pop.dataset.filled = "1";
  pop.classList.add("toolsPop");
  const d = S.toolsData;
  if (d.accepted === false) { pop.appendChild(el("p", "", d.text || t("chat.ide.unread"))); return; }
  pop.appendChild(el("h3", "", t("chat.ide.basicTools")));
  pop.appendChild(el("p", "", (d.builtin || []).map((k) => t(k)).join(" · ")));
  pop.appendChild(el("h3", "", t("chat.ide.connectedTools")));
  pop.appendChild(el("p", "", t("chat.ide.mcpNote")));
  if (!(d.mcp || []).length) pop.appendChild(el("p", "", t("chat.ide.noMcp")));
  for (const m of d.mcp || []) {
    const line = btn("", "toolLine", () => {
      const names = line.nextSibling;
      if (names && names.classList.contains("toolNames")) names.hidden = !names.hidden;
    });
    line.appendChild(el("span", m.state === "on" ? "dotOn" : "dotOff", m.state === "on" ? "●" : "○"));
    line.appendChild(el("span", "", m.name || ""));
    line.appendChild(el("span", "", (m.tools || []).length + ""));
    pop.appendChild(line);
    const names = el("div", "toolNames", (m.tools || []).join(" · ") + (m.more ? " …" : ""));
    names.hidden = true;
    pop.appendChild(names);
    if (m.why) {
      const why = say(el("div", "toolNames"), m.why);
      if (m.why.guide) why.appendChild(btn(t("connect.guide"), "btn", () => invoke("chat_guide").catch(quiet)));
      pop.appendChild(why);
    }
  }
  pop.appendChild(el("h3", "", t("chat.ide.skills")));
  pop.appendChild(el("p", "", t("chat.ide.skillNote")));
  const skills = el("p");
  (d.skills || []).forEach((x, i) => {
    skills.append((i ? " · " : "") + x.name);
    if (x.direct) skills.append(" ", el("span", "calledTag direct", t("chat.called.direct")));
  });
  pop.appendChild(skills);
}
function renderNarrow() {
  document.body.dataset.pane = S.narrowPane;
  keepFocus($("narrowToggle"), () => paintNarrow($("narrowToggle")));
}
function paintNarrow(host) {
  host.textContent = "";
  [["flow", t("chat.ide.did", lastGroup(curBlocks()).filter((b) => b.kind === "tool").length)],
   ["changes", t("chat.ide.changes", changedNow().length)]].forEach(([v, label]) => {
    const b = btn(label, "", () => { S.narrowPane = v; renderNarrow(); });
    b.setAttribute("aria-pressed", String(S.narrowPane === v));
    host.appendChild(b);
  });
}
document.addEventListener("DOMContentLoaded", async () => {
  await localize();
  addEventListener("redraw", draw);
  $("flow").addEventListener("scroll", flowMoved);
  // 카드가 커지거나 창이 작아지면 남는 자리가 달라진다.
  new ResizeObserver(() => flowSized()).observe($("flow"));
  $("toBottom").addEventListener("click", () => {
    toEnd(); S.follow = true; $("toBottom").hidden = true; curKeep().follow = true;
  });
  const grip = $("gripR");
  // 값은 오른쪽 칸의 폭(%)이다. 끌거나 창이 바뀌어도 맞춘다.
  const gripAt = () => {
    const [left, right] = [$("center").offsetWidth, $("right").offsetWidth];
    if (left && right) grip.setAttribute("aria-valuenow", Math.round(100 * right / (left + right)));
  };
  const gripTo = (pct) => {
    const now = Math.max(25, Math.min(75, pct));
    $("main").style.setProperty("--right", String(now));
    grip.setAttribute("aria-valuenow", Math.round(now));
  };
  new ResizeObserver(gripAt).observe($("right"));
  grip.addEventListener("dblclick", () => { $("main").style.removeProperty("--right"); gripAt(); });
  grip.addEventListener("keydown", (e) => {
    const now = Number(grip.getAttribute("aria-valuenow"));
    const to = { ArrowLeft: now + 5, ArrowRight: now - 5, Home: 25, End: 75 }[e.key];
    if (to === undefined || e.metaKey || e.ctrlKey || e.altKey) return;
    e.preventDefault();
    gripTo(to);
  });
  grip.addEventListener("pointerdown", (e) => {
    e.preventDefault(); grip.setPointerCapture(e.pointerId);
    const startX = e.clientX, size = $("right").offsetWidth;
    const move = (ev) => {
      gripTo((size - (ev.clientX - startX)) / ($("center").offsetWidth + $("right").offsetWidth) * 100);
    };
    const up = () => { grip.removeEventListener("pointermove", move); grip.removeEventListener("pointerup", up); };
    grip.addEventListener("pointermove", move); grip.addEventListener("pointerup", up);
  });
  document.addEventListener("keydown", (e) => {
    if (e.isComposing || e.keyCode === 229) return;
    if ((e.metaKey || e.ctrlKey) && /^[1-9]$/.test(e.key)) {
      const id = tabIds()[Number(e.key) - 1];
      if (id !== undefined) { e.preventDefault(); goTab(id); }
      return;
    }
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "n") { e.preventDefault(); newTab(); return; }
    if ((e.metaKey || e.ctrlKey) && e.shiftKey && e.key.toLowerCase() === "o") {
      e.preventDefault(); togglePast(); return;
    }
    if (e.key === "Escape" && !e.defaultPrevented) {
      if (closePops()) return;
      if (isLive() && ["running", "asking", "opening"].includes(curState()) && !e.repeat) stop();
    }
  });
  document.addEventListener("pointerdown", (e) => {
    if (!e.target.closest("#pastPop,#pastBtn,#overflowBtn,.where,.askClose,.tab .x")) closePops();
  });
  addEventListener("resize", renderTabs);
  // 폭이 바뀌면 글줄이 다시 접힌다. 자른 자리도 다시 잰다.
  // 창이 커졌다 바로 작아지면 대화의 칸은 그대로라 크기의 알림이 없고, 그사이 브라우저가 옮긴 자리의 알림만 온다. 이것은 그보다 먼저 온다.
  // 커진 창에서 카드가 아직 작으면 대화의 칸이 더 커져 자리가 밀린다. 밀렸는지는 카드를 그리기 앞에, 끝이 보이는지는 그린 뒤에 본다.
  addEventListener("resize", () => {
    const was = pushed();
    if (document.querySelector("#statusCard .ansClip")) { S.lastCardKey = ""; renderCard(); }
    flowSized(was);
  });
  initComposer();
  await draw();
});
