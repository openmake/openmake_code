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
/** 비교를 담은 칸. 앞에 그린 것과 같으면 그 칸을 그대로 옮겨 쓴다. */
function fileDiff(f, was) {
  const cacheKey = (S.viewing || "") + ":" + S.scopeAll + ":" + f.path;
  const kept = S.diffCache.get(cacheKey);
  let drawn = was.get(cacheKey);
  if (!drawn || !kept || drawn.got !== kept.got || drawn.mode !== S.diffMode) {
    drawn = { host: el("div"), got: kept && kept.got, mode: S.diffMode, asked: 0 };
    if (kept) paintDiff(kept.got, drawn.host);
    else drawn.host.appendChild(el("p", "note", "…"));
  }
  S.diffDrawn.set(cacheKey, drawn);
  if (!kept || kept.stale) askDiff(f, cacheKey, drawn);
  return drawn.host;
}
async function askDiff(f, cacheKey, drawn) {
  const mine = ++drawn.asked;
  const args = { path: f.path, all: S.scopeAll };
  if (!isLive() && S.viewing) args.session = S.viewing;
  const turn = S.diffTurn;
  let got;
  try { got = await invoke("chat_diff", args); } catch (e) { got = { accepted: false }; }
  if (got.accepted) S.diffCache.set(cacheKey, { got, stale: turn !== S.diffTurn });
  // 그 사이에 다시 물었으면 그 답이 그린다.
  if (mine !== drawn.asked || !drawn.host.isConnected) return;
  drawn.got = got;
  paintDiff(got, drawn.host);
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
  host.textContent = "";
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
  host.appendChild(head);
  const diffs = el("div");
  diffs.id = "diffs";
  const was = S.diffDrawn;
  S.diffDrawn = new Map();
  if (!files.length && S.changed) diffs.appendChild(el("p", "noChanges", t("chat.ide.noChanges")));
  files.forEach((f, i) => {
    const wrap = el("section", "file-diff" + (S.hlFile === f.path ? " hl" : ""));
    wrap.dataset.path = f.path;
    const fh = el("button", "fhead");
    fh.type = "button";
    const closed = fileClosed(f, i, lastUndone);
    fh.setAttribute("aria-expanded", String(!closed));
    fh.appendChild(el("span", "", closed ? "▸" : "▾"));
    const pathSpan = el("span", "path");
    const base = f.path.split("/").pop();
    pathSpan.appendChild(el("span", "dir", f.path.slice(0, f.path.length - base.length)));
    pathSpan.appendChild(document.createTextNode(base));
    fh.appendChild(pathSpan);
    const undoneFile = lastUndone ? (lastUndone.files || []).find((x) => x.path === f.path) : null;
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
    else if (!closed) fb.appendChild(fileDiff(f, was));
    wrap.appendChild(fb);
    diffs.appendChild(wrap);
  });
  if (files.length && lastGroup(curBlocks()).some((b) => b.kind === "changed" && b.commands)) diffs.appendChild(el("p", "noChanges", t("chat.changed.commands")));
  host.appendChild(diffs);
}
