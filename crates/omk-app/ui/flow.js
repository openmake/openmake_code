"use strict";
// 한 일 — 도구를 한 번 쓸 때마다 한 줄, 묶거나 숨기지 않는다.
/** 비교의 한 칸. 토막은 이으면 `s` 와 같다. */
function codeCell(r) {
  if (!r.code) return el("td", "", r.s || "");
  const td = el("td");
  td.append(...r.code.map(tokNode));
  return td;
}
function diffRowsNode(rows) {
  const tb = el("table", "code");
  const body = el("tbody");
  tb.appendChild(body);
  for (const r of rows || []) {
    const tr = el("tr");
    if (r.t === "skip") {
      tr.className = "skip";
      const td = el("td", "", "⋯ " + t("chat.ide.skipLines", r.n || 0));
      td.colSpan = 4;
      tr.appendChild(td);
    } else if (r.t === "note") {
      tr.className = "skip";
      const td = el("td", "", r.s || "");
      td.colSpan = 4;
      tr.appendChild(td);
    } else {
      tr.className = r.t === "add" ? "add" : r.t === "del" ? "del" : "";
      tr.append(el("td", "ln", r.old == null ? "" : String(r.old)),
        el("td", "ln", r.new == null ? "" : String(r.new)),
        el("td", "sign", r.t === "add" ? "+" : r.t === "del" ? "−" : ""),
        codeCell(r));
    }
    body.appendChild(tr);
  }
  return tb;
}
async function toolDetail(b, host) {
  const cacheKey = (S.viewing || "") + ":" + b.id;
  let got = S.toolCache.get(cacheKey);
  if (!got) {
    const args = { id: b.id };
    if (!isLive()) args.session = S.viewing;
    try { got = await invoke("chat_tool", args); } catch (e) { got = { accepted: false }; }
    // 도는 중에 받은 것은 아직 다가 아니다.
    if (got.accepted && b.state !== "running") S.toolCache.set(cacheKey, got);
  }
  host.textContent = "";
  if (!got.accepted) { host.appendChild(el("p", "note", got.text || t("chat.ide.toolGone"))); return; }
  if (got.rough) host.appendChild(el("div", "cut", t("chat.ide.rough")));
  if (got.cut) host.appendChild(el("div", "cut", t(got.rows ? "chat.ide.cutDiff" : "chat.ide.cut")));
  if (got.rows) host.appendChild(diffRowsNode(got.rows));
  else host.appendChild(el("div", "out", got.output || t("chat.ide.noOutput")));
  if (b.op === "cmd" || b.op === "server") host.appendChild(el("p", "note", t("chat.changed.commands")));
}
/** 실패한 명령을 뒤에 다시 돌려 성공했는가. */
function fixedLater(b) {
  return b.op === "cmd" && curBlocks().some((x) => x.id > b.id && x.kind === "tool" && x.op === "cmd" && x.shown === b.shown && x.state === "done");
}
function toolRow(b, num) {
  const wrap = el("div", "row" + (b.depth === 1 ? " depth1" : "") +
    (b.state === "failed" ? " failLeft" : "") + (S.hlFile && b.change && b.change.path === S.hlFile ? " hl" : ""));
  wrap.dataset.id = String(b.id);
  const hd = el("button", "hd");
  hd.type = "button";
  const open = S.openRows.has(b.id);
  hd.setAttribute("aria-expanded", String(open));
  hd.appendChild(el("span", "ln", String(num)));
  hd.appendChild(opTag(b));
  const whatWrap = el("span", "whatWrap");
  const what = el("span", "what");
  const target = whatOf(b);
  const path = b.change && b.change.path ? b.change.path : ["read", "edit", "make", "delete"].includes(b.op) && b.shown && !/\s/.test(b.shown) ? b.shown : "";
  if (path) {
    const cut = path.lastIndexOf("/") + 1;
    what.append(el("span", "dir", path.slice(0, cut)), path.slice(cut));
  } else what.textContent = (b.op === "cmd" || b.op === "server" ? "$ " : "") + target;
  whatWrap.appendChild(what);
  what.title = rawOf(b);
  const ez = easyOf(b);
  if (ez) whatWrap.appendChild(el("span", "easy", ez));
  hd.appendChild(whatWrap);
  const res = el("span", "res" + (b.state === "failed" ? " fail" : b.state === "done" && b.op === "cmd" ? " ok" : b.state === "denied" || b.state === "stopped" ? " wait" : ""));
  if (b.state === "denied") res.textContent = t("chat.ide.denied");
  else if (b.state === "stopped") res.textContent = t("chat.ide.toolStopped");
  else if (b.state === "failed") res.textContent = fixedLater(b) ? t("chat.ide.failLater") : t("chat.tool.failed") + (b.code != null ? " " + b.code : "");
  else if (b.state === "running") res.textContent = t(asksFor(b) ? "chat.ide.stWait" : "chat.tool.running");
  else if (b.change) res.append(el("span", "plus", "+" + (b.change.added || 0)), " ", el("span", "minus", "−" + (b.change.removed || 0)));
  else if (b.state === "done") res.textContent = b.result || countOf(b.count) || t("chat.tool.done");
  // `unknown`(옛 기록)은 성공이라고도 실패라고도 하지 않는다.
  hd.appendChild(res);
  if (b.detail) hd.appendChild(el("span", "chev", open ? "▾" : "▸"));
  hd.addEventListener("click", () => {
    if (S.openRows.has(b.id)) S.openRows.delete(b.id); else unfold(b.id);
    if (b.change && b.change.path) S.hlFile = b.change.path;
    refold();
    if (b.change && b.change.path) {
      renderChanges();
      const target2 = document.querySelector('.file-diff[data-path="' + CSS.escape(b.change.path) + '"]');
      if (target2) target2.scrollIntoView({ block: "start" });
    }
  });
  wrap.appendChild(hd);
  if (open && b.detail) {
    const body = el("div", "body");
    body.appendChild(el("p", "note", "…"));
    wrap.appendChild(body);
    // 내용은 늦게 온다. 사람이 편 줄이면 그때 끝이 보이는지 다시 잰다. 저절로 다시 그린 줄에서 재면 흐르는 답을 놓친다.
    toolDetail(b, body).then(() => { if (S.rowNodes.get(b.id) === wrap && S.unfolded.delete(b.id)) seeEnd(); });
  }
  return wrap;
}
function blockRow(b, num) {
  if (b.kind === "tool") return toolRow(b, num);
  const wrap = el("div", "row" + (b.depth === 1 ? " depth1" : ""));
  wrap.dataset.id = String(b.id);
  if (b.kind === "question") {
    const asked = el("div", "asked");
    asked.appendChild(el("b", "", t("chat.ide.asked")));
    asked.appendChild(document.createTextNode(b.text || ""));
    if (b.skill) asked.appendChild(el("div", "calledSkill", "◆ " + t("chat.called.skillCalled", b.skill)));
    if (b.filled) {
      const open = S.openRows.has(b.id);
      const fold = btn((open ? "▾ " : "▸ ") + t(open ? "chat.called.fold" : "chat.called.unfold"), "calledFold", () => {
        if (!S.openRows.delete(b.id)) S.openRows.add(b.id);
        refold();
      });
      fold.setAttribute("aria-expanded", String(open));
      asked.appendChild(fold);
      if (open) asked.appendChild(el("div", "calledFilled", b.filled));
    }
    wrap.appendChild(asked);
  } else if (b.kind === "answer") {
    wrap.appendChild(answerBox(answerParts(b, 0)));
  } else if (b.kind === "changed") {
    return null; // 오른쪽 "바뀐 것"이 같은 것을 보인다.
  } else if (b.kind === "undone") {
    const did = (b.files || []).some((f) => f.state !== "skipped");
    wrap.appendChild(el("div", "title", t(!did ? "chat.undone.nothing" : b.redo ? "chat.undone.redo" : "chat.undone.undo")));
    for (const f of b.files || []) {
      const row = el("div", "file");
      row.appendChild(el("span", "path", f.path || ""));
      row.appendChild(el("span", "badge gray", f.state === "skipped" ? t("chat.ide.keptChanged") : t("chat.ide.reverted")));
      wrap.appendChild(row);
      if (f.why) wrap.appendChild(el("div", "why warn", f.why));
      for (const line of f.kept || []) wrap.appendChild(el("div", "why note", line));
    }
    if (b.text) wrap.appendChild(el("div", "note", b.text));
  } else if (b.kind === "note") {
    wrap.appendChild(say(el("div", "note"), b));
  } else if (b.kind === "error") {
    const box = el("div", "errorBox");
    // 새로 난 것은 `tellState` 가 말한다. 지난 세션의 것을 열 때마다 알리지 않는다.
    box.appendChild(el("strong", "bad", t("chat.error") + " "));
    say(box, b);
    if (b.action === "connect") box.appendChild(btn(t("chat.connect"), "btn", () => invoke("chat_open_connect").catch(quiet)));
    if (b.action === "new") box.appendChild(btn(t("chat.ide.newSession"), "btn", () => newTab()));
    wrap.appendChild(box);
  } else return null;
  return wrap;
}
function renderFlow() {
  const host = $("flow");
  const blocks = curBlocks();
  const sessionKey = S.viewing || "new";
  if (S.flowSession !== sessionKey) {
    S.flowSession = sessionKey;
    host.textContent = "";
    S.rowNodes.clear(); S.rowHash.clear();
    const fresh = el("div", "col"); fresh.id = "flowCol"; host.appendChild(fresh);
  }
  const col = $("flowCol");
  const waiting = curState() === "opening" || unread();
  // 앞 세션의 서버를 껐다는 한 줄은 아무것도 시키지 않은 세션에도 온다. 처음 화면은 그대로 두고 아래에 적는다.
  const setup = !waiting && blocks.every((b) => b.kind === "note");
  document.body.dataset.first = setup ? String(setupStep()) : "";
  if (setup) {
    const key = setupKey() + JSON.stringify(blocks);
    if (S.rowHash.get("setup") === key) return;
    S.rowNodes.clear(); S.rowHash.clear();
    S.rowHash.set("setup", key);
    keepFocus(col, () => { col.textContent = ""; renderSetup(col); for (const b of blocks) col.appendChild(blockRow(b, 0)); });
    return;
  }
  if (S.rowHash.has("setup")) { col.textContent = ""; S.rowNodes.clear(); S.rowHash.clear(); }
  const hideId = S.cardAns;
  const groups = [];
  let cur = null;
  for (const b of blocks) {
    if (b.kind === "question" || !cur) { cur = { q: b.kind === "question" ? b : null, items: [] }; groups.push(cur); }
    cur.items.push(b);
  }
  const wanted = [];
  if (hasEarlier()) wanted.push(nodeFor("early", "early", () => btn(t("chat.ide.moreBefore"), "earlier", loadMore)));
  if (S.head && S.head.lines && S.head.lines.length) {
    wanted.push(nodeFor("lines", JSON.stringify(S.head.lines), () => {
      const box = el("div");
      for (const line of S.head.lines) {
        const w = say(el("div", "warn"), line);
        if (line.guide) w.appendChild(btn(t("connect.guide"), "btn", () => invoke("chat_guide").catch(quiet)));
        box.appendChild(w);
      }
      return box;
    }));
  }
  const task = lastGroup(blocks);
  const failed = task.filter((b) => b.kind === "tool" && b.state === "failed");
  const left = failed.filter((b) => !fixedLater(b));
  const fail = left[0] || failed[0];
  const toolCount = task.filter((b) => b.kind === "tool").length;
  const headRow = () => nodeFor("head", "head:" + toolCount + ":" + (fail ? fail.id : 0) + ":" + failed.length + ":" + left.length, () => {
    const fh = el("div", "flow-head");
    fh.appendChild(el("span", "", t("chat.ide.did", toolCount)));
    if (fail) fh.appendChild(btn(left.length ? t("chat.ide.failLeft", left.length) : t("chat.ide.failResolved", failed.length), "failJump", () => {
      const node = S.rowNodes.get(fail.id);
      if (node) node.scrollIntoView({ block: "center" });
    }));
    fh.appendChild(el("span", "sp"));
    fh.appendChild(btn(t("chat.ide.expandAll"), "", () => {
      for (const b of curBlocks()) {
        if (b.kind === "question") S.openGroups.add(b.id);
        if (b.kind === "tool" && b.detail && !S.openRows.has(b.id)) unfold(b.id);
      }
      refold();
    }));
    fh.appendChild(btn(t("chat.ide.collapseAll"), "", () => { S.openRows.clear(); S.openGroups.clear(); refold(); }));
    return fh;
  });
  groups.forEach((g, gi) => {
    const last = gi === groups.length - 1;
    const gid = g.q ? g.q.id : 0;
    // 첫 일보다 먼저 온 알림은 시킨 일이 아니다. 접으면 이름 없는 줄만 남는다.
    const folds = !last && (g.q || g.items.some((b) => b.kind !== "note"));
    if (folds && !S.openGroups.has(gid)) {
      const c = counts(g.items);
      wanted.push(nodeFor("g" + gid, "g:" + c.files + ":" + c.cmds, () => {
        const head = btn("", "groupHead", () => { S.openGroups.add(gid); refold(); });
        head.setAttribute("aria-expanded", "false");
        head.append(el("span", "chev", "▸"), el("span", "gq", g.q ? (g.q.text || "").split("\n")[0].slice(0, 80) : ""),
          el("span", "gs", t("chat.ide.groupSummary", c.files, c.cmds)));
        return head;
      }));
      return;
    }
    if (folds) wanted.push(nodeFor("f" + gid, "f", () => {
      const fold = btn("", "groupHead", () => { S.openGroups.delete(gid); refold(); });
      fold.setAttribute("aria-expanded", "true");
      fold.append(el("span", "chev", "▾"), el("span", "gq", t("chat.ide.foldTask")));
      return fold;
    }));
    let num = 0;
    for (const b of g.items) {
      if (b.kind === "tool") num++;
      if (last && b === g.items[0] && b.kind !== "question") wanted.push(headRow());
      if (b.id === hideId) continue;
      const n = num;
      const hash = JSON.stringify(b) + n + S.openRows.has(b.id) + (b.change && b.change.path === S.hlFile) + (b.state === "failed" && fixedLater(b)) + asksFor(b);
      wanted.push(nodeFor(b.id, hash, () => blockRow(b, n)));
      if (last && b === g.items[0] && b.kind === "question") wanted.push(headRow());
    }
  });
  // 원하는 차례대로 붙인다. 이미 있는 노드는 옮겨질 뿐 새로 만들지 않는다.
  const nodes = wanted.filter(Boolean);
  const keep = new Set(nodes);
  keepFocus(col, () => {
    for (const child of [...col.children]) if (!keep.has(child)) child.remove();
    nodes.forEach((node, i) => { if (col.children[i] !== node) col.insertBefore(node, col.children[i] || null); });
    for (const [node, at] of S.slid.splice(0)) [...node.querySelectorAll(".tbl")].forEach((b, i) => { if (at[i]) b.scrollLeft = at[i]; });
  });
}
/** 줄을 펴거나 접었다. 내용의 길이만 달라져 아무 알림도 없으니, 끝이 보이는지 여기서 다시 잰다. */
function refold() { renderFlow(); seeEnd(); }
function unfold(id) { S.openRows.add(id); S.unfolded.add(id); }
function nodeFor(id, hash, make) {
  if (S.rowHash.get(id) === hash && S.rowNodes.has(id)) return S.rowNodes.get(id);
  const node = make();
  const old = S.rowNodes.get(id);
  // 흐르는 답은 줄을 새로 만든다. 옆으로 밀어 둔 표는 그 자리에 둔다.
  if (old && node) S.slid.push([node, [...old.querySelectorAll(".tbl")].map((b) => b.scrollLeft)]);
  S.rowHash.set(id, hash);
  if (node) S.rowNodes.set(id, node); else S.rowNodes.delete(id);
  return node;
}
/** 열린 세션이 없을 때는 엔진이 고른 연결과 폴더를 `setup` 으로 준다. */
function ready() { return S.liveHead || (S.view && S.view.setup) || S.head || S.lastHead || {}; }
function setupStep() {
  const r = ready();
  return !r.model ? 0 : !r.name ? 1 : 3;
}
function setupKey() {
  const r = ready();
  return JSON.stringify([r.model, r.name, r.short, S.viewing]);
}
async function loadMore() {
  const id = S.viewing, live = isLive(), blocks = curBlocks();
  if (!blocks.length) return;
  const before = blocks[0].id;
  let older, more = false;
  try {
    if (live) older = await invoke("chat_more", { before });
    else {
      const v = await invoke("chat_session_look", { id, before });
      older = v.blocks;
      more = !!v.more;
    }
  } catch (e) { return; }
  if (!older || S.viewing !== id || isLive() !== live || curBlocks()[0].id !== before) return;
  const host = $("flow");
  const oldHeight = host.scrollHeight, oldTop = host.scrollTop;
  S.follow = false;
  if (live) { S.liveBlocks = older.concat(S.liveBlocks); S.liveMore = older.length >= MORE; }
  else Object.assign(S.looked.get(id), { blocks: older.concat(blocks), more });
  applyView();
  renderFlow();
  host.scrollTop = oldTop + host.scrollHeight - oldHeight;
}
function svgEl(tag, attrs, ...kids) {
  const node = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [k, v] of Object.entries(attrs)) node.setAttribute(k, v);
  node.append(...kids);
  return node;
}
/** 줄마다 적은 그림에서 ch 인 칸을 점으로 찍는다. */
function dots(lines, ch, x, y) {
  let d = "";
  lines.forEach((line, row) => {
    [...line].forEach((c, col) => { if (c === ch) d += "M" + (x + col) + " " + (y + row) + "h.84v.84h-.84z"; });
  });
  return d;
}
/** OpenMake 마크: 톱니(b), 고리(k), 초록 눈(g), 열쇠구멍(w). */
const MARK = [
  ".....bbb.....", ".bb..bbb..bb.", ".bbbbbbbbbbb.", "..bbkkkkkbb..", "..bkkgggkkb..",
  "bbbkggwggkbbb", "bbbkggwggkbbb", "bbbkgwwwgkbbb", "..bkkgggkkb..", "..bbkkkkkbb..",
  ".bbbbbbbbbbb.", ".bb..bbb..bb.", ".....bbb.....",
];
/** 빈 새 세션에 보이는 이름. 글꼴에 기대지 않게 도트로 그린다(아래로 내려오는 획까지 9줄). 첫 글자 O 는 마크다. */
const GLYPHS = {
  p: "- - ####. #...# #...# #...# ####. #.... #....",
  e: "- - .###. #...# ##### #.... .###.", n: "- - ####. #...# #...# #...# #...#",
  M: "#...# ##.## #.#.# #.#.# #...# #...# #...#", a: "- - .###. ....# .#### #...# .####",
  k: "#... #... #..# #.#. ##.. #.#. #..#", _: "- - - - - - - #####",
  C: ".###. #...# #.... #.... #.... #...# .###.", o: "- - .###. #...# #...# #...# .###.",
  d: "....# ....# .#### #...# #...# #...# .####",
};
function brand() {
  const name = "OpenMake_Code", top = -3;
  const svg = svgEl("svg", { class: "brand", role: "img", "aria-label": name });
  for (const c of "bkgw") svg.appendChild(svgEl("path", { d: dots(MARK, c, 0, top), class: "mark-" + c }));
  let x = MARK.length + 1;
  [...name].slice(1).forEach((ch, i) => {
    const lines = GLYPHS[ch].split(" ");
    svg.appendChild(svgEl("path", { d: dots(lines, "#", x, 0), class: i + 1 >= name.indexOf("_") ? "tail" : "" }));
    x += Math.max(...lines.map((l) => l.length)) + 1;
  });
  svg.setAttribute("viewBox", "0 " + top + " " + (x - 1) + " " + MARK.length);
  return svg;
}
function renderSetup(col) {
  const step = setupStep();
  if (step >= 3) { col.appendChild(brand()); return; }
  const wrap = el("div", "setup");
  wrap.appendChild(el("h2", "", t("chat.ide.setupTitle")));
  const s1 = el("div", "step" + (step === 0 ? " on" : ""));
  s1.appendChild(el("h3", "", t("chat.ide.setupModel")));
  if (step === 0) {
    s1.appendChild(el("p", "", t("chat.ide.setupWhy")));
    s1.appendChild(btn(t("chat.ide.findLocal"), "btn primary", () => invoke("chat_open_connect").catch(quiet)));
    s1.appendChild(btn(t("chat.ide.useKey"), "btn", () => invoke("chat_open_connect").catch(quiet)));
    s1.appendChild(btn(t("chat.ide.noModelYet"), "btn", () => invoke("chat_open_connect").catch(quiet)));
  } else s1.appendChild(el("p", "ok", "✓ " + ready().model));
  wrap.appendChild(s1);
  const s2 = el("div", "step" + (step === 1 ? " on" : step === 0 ? " later" : ""));
  s2.appendChild(el("h3", "", t("chat.ide.setupFolder")));
  if (step === 0) s2.appendChild(el("p", "", t("chat.ide.afterModel")));
  else if (step === 1) {
    s2.appendChild(el("p", "", t("chat.ide.folderWhy")));
    s2.appendChild(btn(t("chat.pickFolder"), "btn primary", () => invoke("chat_pick_folder").catch(quiet)));
  } else s2.appendChild(el("p", "ok", "✓ " + (ready().short || ready().name)));
  wrap.appendChild(s2);
  col.appendChild(wrap);
}
