"use strict";
// 바뀐 것 — chat_changed 목록, 펼 때 chat_diff.
/** 바뀐 파일의 비교는 버리지 않고 낡았다고만 적는다. 새것이 올 때까지 앞의 것을 보인다. */
function staleDiff(path) {
  for (const [k, e] of S.diffCache) if (k.endsWith(":" + path)) e.stale = true;
  S.diffTurn++;
}
async function loadChanged() {
  const turn = ++S.changedTurn;
  const none = { files: [], undo: false, redo: false };
  let got = none;
  if (isLive() || S.viewing) {
    const args = { all: S.scopeAll };
    if (!isLive()) args.session = S.viewing;
    try { got = await invoke("chat_changed", args); } catch (e) { got = none; }
    if (turn !== S.changedTurn) return;
    if (got.accepted === false) got = none;
  }
  const before = new Map((S.changed ? S.changed.files || [] : []).map((f) => [f.path, f]));
  for (const f of got.files || []) {
    const old = before.get(f.path);
    if (old && JSON.stringify(old) !== JSON.stringify(f)) staleDiff(f.path);
  }
  S.changed = got;
  renderCard();
  renderChanges();
  renderNarrow();
}
function aligned(rows) {
  const out = [];
  let i = 0;
  while (i < (rows || []).length) {
    const r = rows[i];
    if (r.t === "skip" || r.t === "note") { out.push({ l: r, r }); i++; continue; }
    if (r.t === "del" || r.t === "add") {
      const dels = [], adds = [];
      while (i < rows.length && rows[i].t === "del") dels.push(rows[i++]);
      while (i < rows.length && rows[i].t === "add") adds.push(rows[i++]);
      const n = Math.max(dels.length, adds.length);
      for (let k = 0; k < n; k++) out.push({ l: dels[k] || null, r: adds[k] || null });
      continue;
    }
    out.push({ l: r, r }); i++;
  }
  return out;
}
function splitDiff(rows) {
  const wrap = el("div", "split");
  const pairs = aligned(rows);
  for (const side of ["l", "r"]) {
    const pane = el("div");
    const tb = el("table", "code");
    const body = el("tbody");
    tb.appendChild(body);
    for (const pr of pairs) {
      const c = side === "l" ? pr.l : pr.r;
      const tr = el("tr");
      if (!c) {
        tr.className = "skip";
        tr.append(el("td", "ln", ""), el("td", "sign", ""), el("td", "", ""));
      } else if (c.t === "skip" || c.t === "note") {
        tr.className = "skip";
        const td = el("td", "", c.t === "skip" ? "⋯ " + t("chat.ide.skipLines", c.n || 0) : c.s || "");
        td.colSpan = 3;
        tr.appendChild(td);
      } else {
        tr.className = c.t === "add" ? "add" : c.t === "del" ? "del" : "";
        const no = side === "l" ? c.old : c.new;
        tr.append(el("td", "ln", no == null ? "" : String(no)),
          el("td", "sign", c.t === "add" ? "+" : c.t === "del" ? "−" : ""),
          codeCell(c));
      }
      body.appendChild(tr);
    }
    pane.appendChild(tb);
    wrap.appendChild(pane);
  }
  return wrap;
}
function paintDiff(got, host) {
  host.textContent = "";
  if (!got.accepted) { host.appendChild(el("p", "note", got.text || t("chat.ide.unread"))); return; }
  if (got.state === "norecord") host.appendChild(el("p", "note", t("chat.ide.noRecord")));
  if (got.state === "unread") host.appendChild(el("p", "note", t("chat.ide.unread")));
  if (got.rough) host.appendChild(el("div", "cut", t("chat.ide.rough")));
  if (got.cut) host.appendChild(el("div", "cut", t("chat.ide.cutDiff")));
  host.appendChild(S.diffMode === "split" ? splitDiff(got.rows) : diffRowsNode(got.rows));
}
function diffKey(f) { return (S.viewing || "") + ":" + S.scopeAll + ":" + f.path; }
/** `body` 에 그린 비교가 지금 것인가. 받아 오는 중인 것도 그대로 둔다. */
function diffStands(f, body) {
  const e = S.diffCache.get(diffKey(f));
  return body.asking === S.diffTurn || (!!e && !e.stale && body.drawn === e.got);
}
async function fileDiff(f, host) {
  const cacheKey = diffKey(f);
  const kept = S.diffCache.get(cacheKey);
  if (kept && host.drawn !== kept.got) { paintDiff(kept.got, host); host.drawn = kept.got; }
  if (kept && !kept.stale) return;
  const args = { path: f.path, all: S.scopeAll };
  if (!isLive() && S.viewing) args.session = S.viewing;
  const turn = S.diffTurn;
  let got;
  host.asking = turn;
  try { got = await invoke("chat_diff", args); } catch (e) { got = { accepted: false }; }
  // 늦게 온 앞의 답이 그 사이에 받은 나중 것을 덮지 않는다.
  const late = turn !== S.diffTurn, now = S.diffCache.get(cacheKey);
  if (got.accepted && !(late && now && !now.stale)) S.diffCache.set(cacheKey, { got, stale: late });
  if (host.asking !== turn) return;
  host.asking = null;
  if (host.isConnected) { paintDiff(got, host); host.drawn = got; }
}
/** 되돌린 뒤와 열두 번째 뒤의 파일은 처음에 접혀 있다. */
function fileClosed(f, i, undone) { return undone || i >= 12 ? !S.openFiles.has(f.path) : S.closedFiles.has(f.path); }
function renderChanges() {
  const host = $("right");
  const files = changedNow();
  const undone = undoneNow();
  // 되돌리면 바뀐 것에서 빠진다. 무엇을 되돌렸는지는 그대로 보인다.
  if (undone) for (const u of undone.files || []) if (!files.some((f) => f.path === u.path)) files.push({ path: u.path, gone: true });
  const key = JSON.stringify([S.viewing, S.scopeAll, S.diffMode, S.hlFile, [...S.closedFiles], [...S.openFiles], files, undone && undone.id, S.diffTurn, !S.changed]);
  if (key === S.lastRightKey) return;
  S.lastRightKey = key;
  const old = $("diffs");
  const scroll = old ? old.scrollTop : 0;
  keepFocus(host, () => paintChanges(host, files, undone));
  $("diffs").scrollTop = scroll;
}
function paintChanges(host, files, lastUndone) {
  const diffs = $("diffs") || el("div");
  diffs.id = "diffs";
  for (const c of [...host.children]) if (c !== diffs) c.remove();
  const head = el("div", "head");
  head.appendChild(el("h2", "", lastUndone ? t("chat.ide.undoHead") : t("chat.ide.changes", files.length)));
  const segScope = el("div", "seg");
  [[false, t("chat.ide.thisTask")], [true, t("chat.ide.wholeSession")]].forEach(([v, label]) => {
    const b = btn(label, "", () => { S.scopeAll = v; renderChanges(); loadChanged(); });
    b.setAttribute("aria-pressed", String(S.scopeAll === v));
    segScope.appendChild(b);
  });
  head.appendChild(segScope);
  const segMode = el("div", "seg");
  [["unified", t("chat.ide.unified")], ["split", t("chat.ide.split")]].forEach(([v, label]) => {
    const b = btn(label, "", () => { S.diffMode = v; renderChanges(); });
    b.setAttribute("aria-pressed", String(S.diffMode === v));
    segMode.appendChild(b);
  });
  head.appendChild(segMode);
  head.appendChild(el("span", "sp"));
  host.insertBefore(head, host.firstChild);
  const nodes = [];
  if (!files.length && S.changed) nodes.push(el("p", "noChanges", t("chat.ide.noChanges")));
  const were = S.fileNodes;
  S.fileNodes = new Map();
  files.forEach((f, i) => {
    // 비교의 줄은 많다. 바뀌지 않은 파일은 그려 둔 것을 그대로 쓴다.
    const undoneFile = lastUndone ? (lastUndone.files || []).find((x) => x.path === f.path) : null;
    const closed = fileClosed(f, i, lastUndone);
    const hash = JSON.stringify([S.viewing, S.scopeAll, S.diffMode, f, undoneFile, closed, !!lastUndone || i >= 12]);
    let had = were.get(f.path);
    if (!had || had.hash !== hash || (had.body && !diffStands(f, had.body))) {
      // 새 비교가 올 때까지 앞에 그린 것을 보인다.
      const look = [S.viewing, S.scopeAll, S.diffMode].join(":");
      had = { hash, look, ...fileNode(f, i, closed, undoneFile, lastUndone, had && had.look === look ? had.body : null) };
    }
    had.node.className = "file-diff" + (S.hlFile === f.path ? " hl" : "");
    S.fileNodes.set(f.path, had);
    nodes.push(had.node);
  });
  if (files.length && lastGroup(curBlocks()).some((b) => b.kind === "changed" && b.commands)) nodes.push(el("p", "noChanges", t("chat.changed.commands")));
  for (const c of [...diffs.children]) if (!nodes.includes(c)) c.remove();
  nodes.forEach((n, i) => { if (diffs.children[i] !== n) diffs.insertBefore(n, diffs.children[i] || null); });
  if (!diffs.parentNode) host.appendChild(diffs);
}
/** 파일 하나. `body` 는 비교를 그리는 칸이고, 접혀 있으면 없다. */
function fileNode(f, i, closed, undoneFile, lastUndone, was) {
  let body = null;
  const wrap = el("section", "file-diff");
  wrap.dataset.path = f.path;
  const fh = el("button", "fhead");
  fh.type = "button";
  fh.setAttribute("aria-expanded", String(!closed));
  fh.appendChild(el("span", "", closed ? "▸" : "▾"));
  const pathSpan = el("span", "path");
  const base = f.path.split("/").pop();
  pathSpan.appendChild(el("span", "dir", f.path.slice(0, f.path.length - base.length)));
  pathSpan.appendChild(document.createTextNode(base));
  fh.appendChild(pathSpan);
  if (undoneFile) fh.appendChild(el("span", "badge" + (undoneFile.state === "skipped" ? " keep" : ""),
    undoneFile.state === "skipped" ? t("chat.ide.keptChanged") : t("chat.ide.reverted")));
  else if (f.state === "new") fh.appendChild(el("span", "badge green", t("chat.file.new")));
  if (f.state === "deleted") fh.appendChild(el("span", "badge gray", t("chat.ide.deleted")));
  const n = el("span", "n");
  if (!f.gone) n.append(el("span", "plus", "+" + (f.added || 0)), " ", el("span", "minus", "−" + (f.removed || 0)));
  fh.appendChild(n);
  fh.addEventListener("click", () => {
    S.hlFile = f.path;
    const set = lastUndone || i >= 12 ? S.openFiles : S.closedFiles;
    if (set.has(f.path)) set.delete(f.path); else set.add(f.path);
    renderFlow();
    renderChanges();
    const tool = curBlocks().find((b) => b.kind === "tool" && b.change && b.change.path === f.path);
    const node = tool && document.querySelector('.row[data-id="' + tool.id + '"]');
    if (node) node.scrollIntoView({ block: "center" });
  });
  wrap.appendChild(fh);
  const fb = el("div", "fbody");
  fb.hidden = closed;
  if (undoneFile && undoneFile.why) fb.appendChild(el("div", "fileEasy", undoneFile.why));
  if (f.outside) fb.appendChild(el("div", "fileEasy", t("chat.ide.outside")));
  if (!closed && f.gone) fb.appendChild(el("p", "note", t("chat.ide.backAsWas")));
  else if (!closed) {
    body = was || el("div");
    if (!was) body.appendChild(el("p", "note", "…"));
    fb.appendChild(body);
    fileDiff(f, body);
  }
  wrap.appendChild(fb);
  return { node: wrap, body };
}
