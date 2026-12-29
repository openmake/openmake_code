"use strict";
// 세션 탭과 지난 세션 — 탭을 누르는 것만으로는 세션을 열지 않는다.
function tabStatus(id) {
  if (S.opening !== undefined && id === S.opening && S.liveId === S.openFrom) return openWaits() ? "wait" : "work";
  if (id === S.liveId) {
    if (S.liveState === "opening" && openWaits()) return "wait";
    if (S.liveState === "running" || S.liveState === "opening" || S.liveState === "stopping") return "work";
    if (S.liveState === "asking") return "wait";
  }
  return (S.viewing !== id && S.doneTabs.get(id)) || "";
}
/** 화면에 보일 탭. 새 탭은 null 이다. */
function tabIds() {
  if (S.liveId && S.hidden !== S.liveId && !openTabs().includes(S.liveId)) setTabs(openTabs().concat([S.liveId]));
  const ids = openTabs().map((x) => (x === "new" ? null : x));
  if (S.viewing === null && !ids.includes(null)) ids.push(null);
  return ids;
}
function newTab() {
  if (!openTabs().includes("new")) setTabs(openTabs().concat(["new"]));
  if (S.viewing === null) renderTabs(); else goTab(null);
  // 지난 세션을 보며 지우는 중이면 거기 둔다.
  const input = S.pastOpen ? null : $("input");
  if (input) input.focus();
}
/** 닫은 탭에 쓰던 글은 다시 열 때까지 둔다. 아무것도 시키지 않은 세션은 다시 열 수 없으므로 새 탭으로 옮긴다. */
function keepDraft(id) {
  const { draft } = keepOf(id);
  S.keep.delete(id || "new");
  if (!draft.trim()) return;
  const bare = id && id === S.liveId && !S.liveMore && !S.titles.has(id) && !S.liveBlocks.some((b) => b.kind === "question");
  const to = keepOf(bare ? null : id);
  to.draft = to.draft.trim() ? to.draft + "\n" + draft : draft;
}
function closeTab(id) {
  keepDraft(id);
  const ids = tabIds();
  const at = ids.indexOf(id);
  const rest = ids.filter((x) => x !== id);
  if (id && id === S.liveId) S.hidden = id;
  setTabs(rest.map((x) => x || "new"));
  if (S.viewing !== id) renderTabs();
  else if (rest.length) goTab(rest[Math.min(at, rest.length - 1)]);
  else if (id !== null) newTab();
  renderAll();
}
/** 키보드로 탭을 옮기거나 닫은 뒤 초점이 설 곳. */
function focusTab() {
  const now = document.querySelector('#tabs [role="tab"][aria-selected="true"]');
  if (now) now.focus();
}
/** 일하는 세션은 먼저 묻는다. */
function askCloseTab(id) {
  if (tabStatus(id) !== "work" && tabStatus(id) !== "wait") { closeTab(id); return; }
  S.closeAsk = S.closeAsk === id ? null : id;
  renderTabs();
  const no = document.querySelector("#tabs .askClose .no");
  if (no) no.focus();
}
function closeNode(id) {
  const ask = el("div", "askClose");
  ask.setAttribute("role", "alertdialog");
  ask.setAttribute("aria-label", sessionTitle(id) + " " + t("chat.ide.stopClose"));
  ask.appendChild(el("span", "", t("chat.ide.stopClose")));
  ask.appendChild(btn(t("chat.ide.stopCloseYes"), "", () => {
    stop();
    S.closeAsk = null;
    closeTab(id);
    if (document.activeElement !== $("input")) focusTab();
  }));
  ask.appendChild(btn(t("chat.ide.cancel"), "no", () => { S.closeAsk = null; renderTabs(); focusTab(); }));
  return ask;
}
function renderTabs() {
  const tabs = tabIds();
  const maxVisible = Math.max(1, Math.floor((window.innerWidth - 260) / 190));
  const key = JSON.stringify([tabs, S.viewing, S.liveId, S.liveState, S.opening === undefined ? "-" : S.opening, openWaits(), [...S.doneTabs], tabs.map(sessionTitle),
    S.pastOpen, S.overflowOpen, S.closeAsk, maxVisible]);
  if (key === S.lastTabsKey) return;
  S.lastTabsKey = key;
  keepFocus($("tabs"), () => paintTabs($("tabs"), tabs, maxVisible));
  $("main").setAttribute("aria-labelledby", tabNodeId(S.viewing));
}
function paintTabs(host, tabs, maxVisible) {
  // 지난 세션을 찾는 칸은 그대로 둔다. 다시 만들면 치던 글이 끊긴다.
  for (const c of [...host.children]) if (c !== S.popNode) c.remove();
  const put = (n) => host.insertBefore(n, S.popNode);
  let visible = tabs.slice(0, maxVisible);
  if (!visible.includes(S.viewing) && tabs.includes(S.viewing)) visible = visible.slice(0, maxVisible - 1).concat([S.viewing]);
  const hidden = tabs.filter((id) => !visible.includes(id));
  // 이 안에는 탭만 있다. 새 세션과 닫을지 묻는 칸은 밖에 둔다.
  const list = el("div");
  list.id = "tabList";
  list.setAttribute("role", "tablist");
  list.setAttribute("aria-label", t("chat.ide.sessions"));
  list.style.setProperty("--n", visible.length);
  for (const id of visible) list.appendChild(tabNode(id, tabs));
  put(list);
  if (S.closeAsk !== null && visible.includes(S.closeAsk)) {
    const ask = closeNode(S.closeAsk);
    put(ask);
    ask.style.setProperty("left", list.children[visible.indexOf(S.closeAsk)].offsetLeft + 1 + "px");
  }
  if (hidden.length) {
    const ov = btn("+" + hidden.length + " ⌄", "", () => { S.overflowOpen = !S.overflowOpen; if (S.pastOpen) togglePast(); renderTabs(); });
    ov.id = "overflowBtn";
    ov.title = t("chat.ide.openSessions");
    ov.setAttribute("aria-expanded", String(S.overflowOpen));
    put(ov);
    if (S.overflowOpen) {
      const pop = el("div", "tabPop");
      pop.appendChild(el("h3", "", t("chat.ide.openSessions")));
      for (const id of hidden) {
        const row = btn("", "pastRow", () => { S.overflowOpen = false; goTab(id); focusTab(); });
        const mark = tabMark(id);
        if (mark.textContent) row.appendChild(mark);
        row.appendChild(el("span", "pt", sessionTitle(id)));
        pop.appendChild(row);
      }
      put(pop);
    }
  }
  const plus = btn("+", "", newTab);
  plus.id = "newTab";
  plus.title = t("chat.ide.newSession");
  plus.setAttribute("aria-label", plus.title);
  put(plus);
  put(el("span", "sp"));
  const past = btn(t("chat.ide.pastSessions") + " ⌄", "", togglePast);
  past.id = "pastBtn";
  past.setAttribute("aria-expanded", String(S.pastOpen));
  put(past);
}
function tabMark(id) {
  const st = tabStatus(id);
  const mark = el("span", "st " + st, { work: "●", wait: "!", done: "✓", fail: "✗", stop: "■" }[st] || "");
  if (st) {
    mark.title = t({ work: "chat.state.running", wait: "chat.state.asking", done: "chat.say.done", fail: "chat.tool.failed", stop: "chat.ide.toolStopped" }[st]);
    mark.setAttribute("role", "img");
    mark.setAttribute("aria-label", mark.title);
  }
  return mark;
}
function tabNodeId(id) { return "tab-" + (id || "new"); }
function tabNode(id, tabs) {
  const tab = el("div", "tab" + (S.viewing === id ? " on" : ""));
  tab.setAttribute("role", "presentation");
  // 표와 닫기는 탭의 이름과 Delete 가 대신한다. 탭 줄 안에 탭이 아닌 것이 읽히지 않는다.
  const mark = tabMark(id);
  mark.setAttribute("aria-hidden", "true");
  tab.appendChild(mark);
  const title = btn(sessionTitle(id), "tt", () => goTab(id));
  title.title = sessionTitle(id);
  title.setAttribute("role", "tab");
  title.setAttribute("aria-selected", String(S.viewing === id));
  title.tabIndex = S.viewing === id ? 0 : -1;
  title.id = tabNodeId(id);
  title.setAttribute("aria-controls", "main");
  title.setAttribute("aria-label", [sessionTitle(id), mark.title].filter(Boolean).join(", "));
  title.setAttribute("aria-posinset", tabs.indexOf(id) + 1);
  title.setAttribute("aria-setsize", tabs.length);
  title.setAttribute("aria-keyshortcuts", "Delete");
  title.addEventListener("keydown", (e) => {
    // 맥 자판의 delete 는 Backspace 로 온다. 누르고 있어도 한 번에 하나만 닫는다.
    if (e.key === "Delete" || e.key === "Backspace") {
      e.preventDefault();
      if (e.repeat) return;
      askCloseTab(id);
      if (S.closeAsk === null && document.activeElement !== $("input")) focusTab();
      return;
    }
    if (e.key !== "ArrowRight" && e.key !== "ArrowLeft") return;
    e.preventDefault();
    goTab(tabs[(tabs.indexOf(id) + (e.key === "ArrowRight" ? 1 : -1) + tabs.length) % tabs.length]);
    focusTab();
  });
  tab.appendChild(title);
  const x = btn("×", "x", () => askCloseTab(id));
  x.tabIndex = -1;
  x.setAttribute("aria-hidden", "true");
  x.setAttribute("aria-label", sessionTitle(id) + " " + t("chat.side.close"));
  tab.appendChild(x);
  return tab;
}
function togglePast() {
  S.pastOpen = !S.pastOpen;
  S.pastWhy = null;
  if (S.pastOpen) {
    S.overflowOpen = false;
    S.popNode = pastPop();
    $("tabs").appendChild(S.popNode);
    S.lastPastKey = "";
    renderPast();
    findSessions();
    S.popNode.querySelector("input").focus();
  } else {
    const held = S.popNode && S.popNode.contains(document.activeElement);
    if (S.popNode) S.popNode.remove();
    S.popNode = null;
    // 찾던 말은 창을 닫으면 지운다. 다음에 열 때 모두 보인다.
    if (S.pastFind) { S.pastFind = ""; findSessions(); }
    if (held) $("pastBtn").focus();
  }
  renderTabs();
}
function pastPop() {
  const pop = el("div");
  pop.id = "pastPop";
  const find = el("input");
  find.type = "text";
  find.placeholder = t("chat.ide.findSession");
  find.setAttribute("aria-label", t("chat.ide.findSession"));
  let timer = null;
  const go = () => {
    clearTimeout(timer);
    timer = setTimeout(() => {
      if (S.pastFind === find.value) return;
      S.pastFind = find.value;
      findSessions();
    }, 300);
  };
  find.addEventListener("input", (e) => { if (!e.isComposing) go(); });
  find.addEventListener("compositionend", go);
  const said = el("div", "pastSaid");
  said.setAttribute("role", "status");
  pop.append(find, said, el("div", "pastRows"), el("div", "pastFoot"));
  return pop;
}
/** 엔진은 `1/5 00:43` 꼴로 준다(0 을 채우지 않는다). 새것부터 오므로 한 번 지난 날로 내려가면 다시 오늘로 올라오지 않는다. */
function dayOf(offset) {
  const d = new Date();
  d.setDate(d.getDate() - offset);
  return (d.getMonth() + 1) + "/" + d.getDate();
}
function renderPast() {
  const host = S.popNode && S.popNode.querySelector(".pastRows");
  if (!host) return;
  const pd = S.pastData || {};
  const key = JSON.stringify([pd, S.pastFind, dayOf(0), S.pastWhy]);
  if (key === S.lastPastKey) return;
  S.lastPastKey = key;
  const top = host.scrollTop;
  keepFocus(S.popNode, () => {
    paintDeleted(S.popNode.querySelector(".pastSaid"), pd);
    paintPast(host, pd);
    paintDeleteAll(S.popNode.querySelector(".pastFoot"), pd);
  });
  host.scrollTop = top;
}
function paintPast(host, pd) {
  host.textContent = "";
  const heads = ["chat.ide.today", "chat.ide.yesterday", "chat.ide.before"];
  let at = -1;
  for (const r of S.sessions) {
    const on = (r.when || "").split(" ")[0];
    const day = on === dayOf(0) ? 0 : on === dayOf(1) ? 1 : 2;
    if (day > at) { at = day; host.appendChild(el("h3", "", t(heads[day]))); }
    host.appendChild(pastLine(r, pd));
  }
  if (pd.error) host.appendChild(say(el("p", "note"), pd.error));
  else if (pd.loading) host.appendChild(el("p", "note", t("chat.past.loading")));
  else if (!S.sessions.length) host.appendChild(el("p", "note", t(S.pastFind ? "chat.past.noMatch" : "chat.ide.pastNone")));
  if (pd.skipped) host.appendChild(el("p", "note", t("chat.past.skipped", pd.skipped)));
  if (pd.more) host.appendChild(btn(t("chat.past.more"), "btn", () => invoke("chat_sessions_more").then(loadSessions).catch(quiet)));
}
/** 지우는 중인지와 지운 결과. 묻는 것은 확인 창이 한다. */
function paintDeleted(host, pd) {
  // 목록만 바뀌었으면 그대로 둔다. 다시 넣으면 화면 읽기가 같은 말을 다시 읽는다.
  const key = JSON.stringify([pd.deleting, pd.asking, pd.deleted]);
  if (host.dataset.key === key) return;
  host.dataset.key = key;
  host.textContent = "";
  if (pd.deleting) {
    host.appendChild(el("p", "note", t(pd.asking ? "chat.state.asking" : "chat.past.deleting")));
    if (pd.asking) host.appendChild(btn(t("chat.showDialog"), "btn", () => invoke("chat_show_dialog").catch(quiet)));
    return;
  }
  const d = pd.deleted;
  if (!d) return;
  const told = [["chat.past.deleted", d.gone], ["chat.past.wasGone", d.missing], ["chat.past.keptBusy", d.busy], ["chat.past.notDeleted", d.failed]].filter(([, n]) => n);
  for (const [key, n] of told) host.appendChild(el("p", "note", t(key, n)));
  if (!told.length) host.appendChild(el("p", "note", t("chat.past.nothing")));
  if (d.why) host.appendChild(say(el("p", "note"), { given: [{ from: t("said.from.why"), text: d.why }] }));
}
/** 모든 폴더의 세션이 보여도 지우는 것은 고른 폴더의 것이라 그 폴더를 함께 적는다. 찾는 중에는 찾은 것만 지운다고 읽히므로 두지 않는다. */
function paintDeleteAll(host, pd) {
  host.textContent = "";
  if (!pd.folder || pd.words || S.pastFind || !S.sessions.length) return;
  const all = btn(t("chat.past.deleteAll"), "btn", () => { S.pastWhy = null; invoke("chat_sessions_delete_all").then(loadSessions).catch(quiet); });
  all.disabled = !!pd.deleting;
  host.append(all, el("small", "", pd.folder));
}
function pastLine(r, pd) {
  const line = el("div", "pastLine");
  line.appendChild(pastRow(r));
  const why = r.state === "now" ? "chat.past.nowWhy" : r.state === "busy" ? "chat.past.busyWhy" : "";
  // 지울 수 없는 것도 누를 수 있게 두고, 누르면 까닭을 말한다.
  const del = btn(t("chat.delete.go"), "pastDel", () => {
    S.pastWhy = why && S.pastWhy !== r.id ? r.id : null;
    if (why) { renderPast(); $("liveNow").textContent = S.pastWhy ? t(why) : ""; } else invoke("chat_sessions_delete", { id: r.id }).then(loadSessions).catch(quiet);
  });
  del.setAttribute("aria-label", (r.title || t("chat.ide.untitled")) + " " + t("chat.delete.go"));
  if (why) { del.setAttribute("aria-disabled", "true"); del.title = t(why); }
  del.disabled = !!pd.deleting;
  line.appendChild(del);
  if (why && S.pastWhy === r.id) {
    line.appendChild(el("p", "note", t(why)));
  }
  return line;
}
function pastRow(r) {
  const row = btn("", "pastRow", () => {
    if (r.state === "broken") return;
    togglePast();
    goTab(r.id);
  });
  if (r.state === "broken") row.setAttribute("aria-disabled", "true");
  const line = el("span", "pl");
  line.appendChild(el("span", "pt", r.title || t("chat.ide.untitled")));
  if (r.folder) line.appendChild(el("small", "", r.folder.gone ? t("chat.ide.folderGone") : r.folder.name || ""));
  if (r.when) line.appendChild(el("small", "", r.when));
  if (r.state === "busy" || r.state === "broken") line.appendChild(el("small", "", t(r.state === "busy" ? "chat.past.busy" : "chat.past.broken")));
  row.appendChild(line);
  if (r.hit) {
    const hit = el("span", "hit note");
    hit.append(r.hit.before || "", el("mark", "", r.hit.word || ""), r.hit.after || "");
    row.appendChild(hit);
  }
  // 엔진의 글이라 이름을 달아 인용한다. 줄이 단추라 안에 초점이 설 칸을 두지 않는다 — `say` 를 쓰지 않는다.
  if (r.why) row.append(el("span", "from", t("said.from.why")), el("span", "given", r.why));
  return row;
}
