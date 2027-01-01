"use strict";
// 지금 상태 칸 — 늘 같은 자리에서 지금 어떤지와 다음에 누를 것을 말한다.
function answerParts(block, limit) {
  const wrap = el("div", "answerParts");
  const parts = block.parts || [];
  const shown = limit ? parts.slice(0, limit) : parts;
  for (const p of shown) {
    const n = partNode(p);
    if (n) wrap.appendChild(n);
  }
  return wrap;
}
/** 코드의 토막 하나. 모르는 종류에는 색이 없다. */
function tokNode(seg) {
  const k = ["com", "str", "num", "kw", "fn"].includes(seg.k) ? seg.k : "";
  return el("span", k ? "tok-" + k : "", seg.s || "");
}
/** 글의 토막들을 글자로 넣는다. */
function putRuns(n, runs) {
  for (const r of runs || []) {
    const node = el(r.bold ? "strong" : r.code ? "code" : "span", "", r.bold && r.code ? "" : r.s || "");
    if (r.bold && r.code) node.appendChild(el("code", "", r.s || ""));
    n.appendChild(node);
  }
  return n;
}
/** 표. 넓으면 제 칸 안에서 옆으로 민다. */
function tableNode(p) {
  const cell = (tag, runs, i) => {
    const a = (p.align || [])[i];
    return putRuns(el(tag, a === "center" || a === "right" ? a : ""), runs);
  };
  const table = el("table");
  const top = el("tr");
  (p.head || []).forEach((runs, i) => {
    const th = cell("th", runs, i);
    th.setAttribute("scope", "col");
    top.appendChild(th);
  });
  const head = el("thead"), body = el("tbody");
  head.appendChild(top);
  for (const r of p.rows || []) {
    const tr = el("tr");
    (r.cells || []).forEach((runs, i) => tr.appendChild(cell("td", runs, r.whole ? -1 : i)));
    if (r.whole && tr.children[0]) tr.children[0].colSpan = (p.head || []).length;
    body.appendChild(tr);
  }
  table.append(head, body);
  const wrap = el("div", "block tbl");
  wrap.appendChild(table);
  reach.observe(wrap);
  return wrap;
}
function partNode(p) {
  if (!p || typeof p.t !== "string") return null;
  if (p.t === "code") {
    const wrap = el("div", "block code");
    if (p.lang) wrap.appendChild(el("div", "note", p.lang));
    if (p.lines) {
      const pre = el("pre");
      for (const line of p.lines) {
        for (const seg of line) pre.appendChild(tokNode(seg));
        pre.appendChild(document.createTextNode("\n"));
      }
      wrap.appendChild(pre);
    } else wrap.appendChild(el("pre", "", p.text || ""));
    return wrap;
  }
  if (p.t === "rule") return el("hr");
  if (p.t === "table") return tableNode(p);
  const tag = p.t === "h" ? (p.level <= 2 ? "h2" : "h3") : p.t === "quote" ? "blockquote" : "p";
  const n = el(tag, "block" + (p.t === "li" ? " d" + Math.min(5, Math.max(0, p.depth || 0)) : ""));
  if (p.t === "li") n.appendChild(el("span", "", (p.mark || "") + " "));
  return putRuns(n, p.runs);
}
/** 에이전트의 글은 이름을 단 칸에 넣는다. 앱이 하는 말과 섞여 보이지 않는다. */
function answerBox(parts) {
  const box = el("div", "said");
  box.append(el("div", "who", t("chat.ide.agentSaid")), parts);
  return box;
}
/** 줄인 답을 글줄 사이에서 자른다. 자를 자리에 걸친 줄이 있으면 그 줄의 위로 올린다. */
function clipLines(wrap) {
  const top = wrap.getBoundingClientRect().top;
  // 글자만 잰다. 요소까지 재면 문단이나 코드가 통째로 한 줄이 된다.
  const texts = document.createTreeWalker(wrap, 4);
  const one = document.createRange();
  const lines = [];
  while (texts.nextNode()) {
    one.selectNodeContents(texts.currentNode);
    lines.push(...[...one.getClientRects()].filter((r) => r.width && r.height));
  }
  let cut = top + wrap.clientHeight;
  for (let r; (r = lines.find((x) => x.top < cut - 0.5 && x.bottom > cut + 0.5 && x.top > top + 1));) cut = r.top;
  wrap.style.setProperty("max-height", Math.floor(cut - top) + "px");
}
function lastAnswer(blocks) {
  const g = lastGroup(blocks);
  for (let i = g.length - 1; i >= 0; i--) if (g[i].kind === "answer") return g[i];
  return null;
}
function fillInput(text) {
  S.draft = text;
  renderComposer();
  const input = $("input");
  if (input) { input.focus(); input.setSelectionRange(text.length, text.length); }
}
/** 마지막 차례의 오류. */
const lastError = (blocks) => [...lastGroup(blocks)].reverse().find((b) => b.kind === "error");
/** 답을 못 받은 것이 아니라 엔진이 스스로 멈췄나 — 상한이면 "limit", 되풀이면 "loop". */
function halted(blocks) {
  const err = lastError(blocks);
  return err ? { resume: "limit", retry: "loop" }[err.action] : null;
}
function renderCard() {
  const host = $("statusCard");
  const blocks = curBlocks();
  const c = counts(blocks);
  const state = curState();
  const last = blocks[blocks.length - 1];
  const undone = undoneNow();
  let k = null;
  if (state === "running" || state === "stopping") k = "work";
  else if (state === "opening") k = "open";
  else if (state === "asking" || (!isLive() && S.liveState === "asking")) k = "wait";
  else if (!blocks.length) k = null;
  else if (undone) k = "undone";
  else if (S.ended === "stopped") k = "stopped";
  else if (S.ended === "failed") k = S.head && (S.head.link === "down" || S.head.link === "refused") ? "offline" : halted(blocks) || "error";
  // 다시 연 세션에는 오류의 글이 없고 까닭만 있다.
  else if (S.ended === "limit" || S.ended === "loop") k = S.ended;
  else if (S.ended === "done") k = c.denied ? "denied" : "done";
  else if (lastAnswer(blocks)) k = "past";
  const key = JSON.stringify([S.viewing, k, ((S.view && S.view.running) || []).map((r) => r.id),
    blocks.length, last ? last.id : 0, S.answerOpen, S.todos, curKeep().todosOpen, c, S.liveState, S.changed && [S.changed.undo, S.changed.redo], openWaits(), S.head && S.head.link]);
  if (key === S.lastCardKey) return;
  S.lastCardKey = key;
  S.cardAns = -1;
  keepPlace(() => keepFocus(host, () => paintCard(host, k, blocks, c)));
}
/** 도는 도구의 `name` 은 도구의 이름(`exec`)이다. 무엇에 쓰는지는 그 조각이 안다. */
function nameOf(r) {
  const b = S.liveBlocks.find((x) => x.id === r.id) || r;
  return whatOf(b);
}
function paintCard(host, k, blocks, c) {
  const last = undoneNow();
  host.textContent = "";
  if (!k) { host.hidden = true; tellState("", ""); return; }
  host.hidden = false;
  host.dataset.st = k;
  const headText = t({ work: S.liveState === "stopping" ? "chat.state.stopping" : "chat.ide.stWork", open: "chat.state.opening", past: "chat.ide.stPast", wait: "chat.ide.stWait", done: "chat.ide.stDone",
    denied: "chat.ide.stDone", stopped: "chat.ide.stStop", limit: "chat.ide.stStop", loop: "chat.ide.stStop", error: "chat.ide.stErr",
    offline: "chat.ide.stOff", undone: "chat.ide.stUndo" }[k]);
  const top = el("div", "top1");
  top.appendChild(el("h2", "", headText));
  host.appendChild(top);
  const body = (txt, cls) => host.appendChild(el("p", cls || "sub", txt));
  const acts = el("div", "acts");
  const undoBtn = () => {
    if (S.changed && S.changed.undo && c.files) {
      acts.appendChild(btn(t("chat.ide.undoFiles", c.files), "btn", () => act("chat_undo", { redo: false })));
    }
  };
  const why = () => {
    const err = lastError(blocks);
    if (err) { S.cardAns = err.id; const box = el("p", "sub"); say(box, err); host.appendChild(box); }
    return err;
  };
  if (k === "work") {
    if (S.todos && S.todos.length) {
      const done = S.todos.filter((x) => x.state === "done").length;
      const open = curKeep().todosOpen;
      const td = btn((open ? "▾ " : "▸ ") + t("chat.todos", done, S.todos.length), "todoBtn", () => {
        curKeep().todosOpen = !curKeep().todosOpen; S.lastCardKey = ""; renderCard();
      });
      td.setAttribute("aria-expanded", String(open));
      top.append(el("span", "sp"), td);
    }
    if (!S.running.length) body(t("chat.ide.thinking"));
    for (const r of S.running) {
      const line = el("div", "line");
      line.appendChild(el("span", "pulse"));
      line.appendChild(opTag(r));
      line.appendChild(el("span", "nm", (r.op === "cmd" || r.op === "server" ? "$ " : "") + nameOf(r)));
      const secs = el("span", "secs", t("chat.ide.sec", Math.max(0, Math.round((Date.now() - (r.since || Date.now())) / 1000))));
      secs.dataset.since = String(r.since || Date.now());
      secs.setAttribute("aria-hidden", "true");
      line.appendChild(secs);
      host.appendChild(line);
    }
    if (S.todos && S.todos.length && curKeep().todosOpen) {
      const box = el("div", "todoBox");
      for (const x of S.todos) {
        const row = el("div", "todoRow " + (x.state || ""));
        row.append(el("span", "ic", x.state === "done" ? "✓" : x.state === "doing" ? "▶" : "○"),
          el("span", "", x.text || ""));
        box.appendChild(row);
      }
      host.appendChild(box);
    }
  } else if (k === "open") {
    if (openWaits()) {
      body(t("chat.ide.openAsks"));
      acts.appendChild(btn(t("chat.showDialog"), "btn primary", () => invoke("chat_show_dialog").catch(quiet)));
    }
  } else if (k === "wait") {
    const r = asked();
    if (r) {
      if (r.op === "cmd") body(t("chat.ide.waitWhat"));
      host.appendChild(el("div", "cmd1", nameOf(r)));
    }
    else if (!isLive()) body(t("chat.ide.waitOther", sessionTitle(S.liveId)));
    acts.appendChild(btn(t("chat.showDialog"), "btn primary", () => invoke("chat_show_dialog").catch(quiet)));
  } else if (k === "done" || k === "denied" || k === "past") {
    const ans = lastAnswer(blocks);
    if (ans) {
      const wrap = answerParts(ans, 0);
      if (!S.answerOpen) wrap.classList.add("ansClip");
      const box = answerBox(wrap);
      host.appendChild(box);
      S.cardAns = ans.id;
      if (!S.answerOpen && wrap.scrollHeight > wrap.clientHeight + 4) {
        // 펴는 것은 펴질 글의 이름 줄에 둔다 — 아래의 단추 줄이 두 줄이 되지 않는다.
        box.children[0].appendChild(btn(t("chat.ide.answerAll"), "btn", () => { S.answerOpen = true; S.lastCardKey = ""; renderCard(); }));
        clipLines(wrap);
      }
    }
    body([c.files && c.cmds ? t("chat.ide.sumBoth", c.files, c.cmds) : c.files ? t("chat.ide.sumFiles", c.files) : c.cmds ? t("chat.ide.sumCmds", c.cmds) : t("chat.ide.sumNone"),
      c.fixed ? t("chat.ide.sumFixed", c.fixed) : "", c.fails ? t("chat.ide.sumFail", c.fails) : "", c.denied ? t("chat.ide.deniedCount", c.denied) + "." : ""].filter(Boolean).join(" "));
    acts.appendChild(btn(t("chat.ide.runSee"), "btn", () => fillInput(t("chat.ide.runSeeText"))));
    acts.appendChild(btn(t("chat.ide.moreFix"), "btn", () => fillInput(t("chat.ide.moreFixText"))));
    undoBtn();
  } else if (k === "stopped" || k === "limit") {
    if (k === "limit" && !why()) body(t("chat.stepLimit"));
    if (k !== "limit" || c.files) body(t("chat.ide.keptSoFar", c.files));
    acts.appendChild(btn(t("chat.ide.resume"), "btn primary", () => sendText(t("chat.ide.resumeText"))));
    undoBtn();
  } else if (k === "error" || k === "offline" || k === "loop") {
    const err = why();
    const over = !!err && err.action === "new";
    if (!over || S.viewing) body(t(k !== "offline" ? "chat.ide.errWhy" : S.head.link === "refused" ? "chat.ide.refusedWhy" : "chat.ide.offWhy"));
    if (k === "offline") acts.appendChild(btn(t("chat.ide.checkConn"), "btn primary", () => invoke("chat_open_connect").catch(quiet)));
    // 이어 갈 세션이 없는 새 탭에서 "다시 해 줘"만 새 세션으로 보내지 않는다.
    else if (!over || S.viewing) {
      acts.appendChild(btn(t("chat.ide.retry"), "btn primary", () => sendText(t("chat.ide.retryText"))));
      if (k !== "loop") acts.appendChild(btn(t("chat.ide.openConn"), "btn", () => invoke("chat_open_connect").catch(quiet)));
    }
    if (over) acts.appendChild(btn(t("chat.ide.newSession"), "btn", () => newTab()));
  } else if (k === "undone") {
    const files = last.files || [];
    const kept = files.filter((f) => f.state === "skipped").length;
    body(t("chat.ide.undoneSum", files.length - kept) + (kept ? " " + t("chat.ide.undoneKept", kept) : ""));
    if (S.changed && S.changed.redo) {
      acts.appendChild(btn(t("chat.side.redo"), "btn primary", () => act("chat_undo", { redo: true })));
    }
  }
  if (acts.children.length) host.appendChild(acts);
  tellState(k, headText);
}
/**
 * 상태가 바뀌면 화면 읽기에 한 번 말한다. 카드를 다시 그려도, 답이 흐르는 동안에도 같은 말은 되풀이하지 않는다.
 * 사람을 기다리는 것만 하던 말을 끊고 말한다. 같은 말이어도 새 물음이면 다시 말한다.
 */
function tellState(k, headText) {
  const line = (b) => [b.text, ...(b.given || []).flatMap((g) => [g.from, g.text])].filter(Boolean).join(" ").slice(0, 300);
  const [live, now] = [$("live"), $("liveNow")];
  const waits = k === "wait" || (k === "open" && openWaits());
  const last = S.view && (S.view.running || []).slice(-1)[0];
  const what = !waits ? "" : k === "open" ? t("chat.ide.openAsks") : last ? nameOf(last).slice(0, 300) : "";
  const asks = waits ? k + (last ? last.id : "") : "";
  if (S.told !== asks) {
    S.told = asks;
    now.textContent = waits ? [headText, what].filter(Boolean).join(": ") : "";
  }
  const err = ["error", "offline", "limit", "loop", "work"].includes(k) && lastError(curBlocks());
  // 앱이 거절한 질문은 카드가 없다. 까닭은 안내 줄에 있으므로 그것을 말한다.
  const no = !k && S.ended === "refused" && [...lastGroup(curBlocks())].reverse().find((b) => b.kind === "note");
  const said = waits ? "" : [headText, err ? line(err) : no ? line(no) : ""].filter(Boolean).join(" ");
  if (live.textContent !== said) live.textContent = said;
}
setInterval(() => {
  document.querySelectorAll("#statusCard .secs").forEach((s) => {
    s.textContent = t("chat.ide.sec", Math.max(0, Math.round((Date.now() - Number(s.dataset.since)) / 1000)));
  });
}, 500);
