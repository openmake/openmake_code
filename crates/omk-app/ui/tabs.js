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
  const input = $("input");
  if (input) input.focus();
}
function closeTab(id) {
  const ids = tabIds();
  const at = ids.indexOf(id);
  const rest = ids.filter((x) => x !== id);
  if (id && id === S.liveId) S.hidden = id;
  setTabs(rest.map((x) => x || "new"));
  if (S.viewing !== id) renderTabs();
  else if (rest.length) goTab(rest[Math.min(at, rest.length - 1)]);
  else if (id !== null) newTab();
  S.keep.delete(id || "new");
  renderAll();
}
function renderTabs() {
  const tabs = tabIds();
  const maxVisible = Math.max(1, Math.floor((window.innerWidth - 260) / 190));
  const key = JSON.stringify([tabs, S.viewing, S.liveId, S.liveState, S.opening === undefined ? "-" : S.opening, openWaits(), [...S.doneTabs], tabs.map(sessionTitle),
    S.pastOpen, S.overflowOpen, S.closeAsk, maxVisible]);
  if (key === S.lastTabsKey) return;
  S.lastTabsKey = key;
  keepFocus($("tabs"), () => paintTabs($("tabs"), tabs, maxVisible));
}
function paintTabs(host, tabs, maxVisible) {
  // 지난 세션을 찾는 칸은 그대로 둔다. 다시 만들면 치던 글이 끊긴다.
  for (const c of [...host.children]) if (c !== S.popNode) c.remove();
  const put = (n) => host.insertBefore(n, S.popNode);
  let visible = tabs.slice(0, maxVisible);
  if (!visible.includes(S.viewing) && tabs.includes(S.viewing)) visible = visible.slice(0, maxVisible - 1).concat([S.viewing]);
  const hidden = tabs.filter((id) => !visible.includes(id));
  for (const id of visible) put(tabNode(id, tabs));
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
        const row = btn("", "pastRow", () => { S.overflowOpen = false; goTab(id); });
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
function tabNode(id, tabs) {
  const tab = el("div", "tab");
  tab.appendChild(tabMark(id));
  const title = btn(sessionTitle(id), "tt", () => goTab(id));
  title.title = sessionTitle(id);
  title.setAttribute("role", "tab");
  title.setAttribute("aria-selected", String(S.viewing === id));
  title.tabIndex = S.viewing === id ? 0 : -1;
  tab.setAttribute("aria-selected", String(S.viewing === id));
  title.addEventListener("keydown", (e) => {
    if (e.key !== "ArrowRight" && e.key !== "ArrowLeft") return;
    e.preventDefault();
    goTab(tabs[(tabs.indexOf(id) + (e.key === "ArrowRight" ? 1 : -1) + tabs.length) % tabs.length]);
    const now = document.querySelector('#tabs [role="tab"][aria-selected="true"]');
    if (now) now.focus();
  });
  tab.appendChild(title);
  const x = btn("×", "x", () => {
    if (tabStatus(id) === "work" || tabStatus(id) === "wait") { S.closeAsk = S.closeAsk === id ? null : id; renderTabs(); }
    else closeTab(id);
  });
  x.setAttribute("aria-label", sessionTitle(id) + " " + t("chat.side.close"));
  tab.appendChild(x);
  if (S.closeAsk !== null && S.closeAsk === id) {
    const ask = el("div", "askClose");
    ask.appendChild(el("span", "", t("chat.ide.stopClose")));
    ask.appendChild(btn(t("chat.ide.stopCloseYes"), "", () => {
      stop();
      S.closeAsk = null;
      closeTab(id);
    }));
    ask.appendChild(btn(t("chat.ide.cancel"), "", () => { S.closeAsk = null; renderTabs(); }));
    tab.appendChild(ask);
  }
  return tab;
}
function togglePast() {
  S.pastOpen = !S.pastOpen;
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
  pop.append(find, el("div", "pastRows"));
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
  const key = JSON.stringify([pd, S.pastFind, dayOf(0)]);
  if (key === S.lastPastKey) return;
  S.lastPastKey = key;
  const top = host.scrollTop;
  keepFocus(host, () => paintPast(host, pd));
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
    host.appendChild(pastRow(r));
  }
  if (pd.error) host.appendChild(say(el("p", "note"), pd.error));
  else if (pd.loading) host.appendChild(el("p", "note", t("chat.past.loading")));
  else if (!S.sessions.length) host.appendChild(el("p", "note", t(S.pastFind ? "chat.past.noMatch" : "chat.ide.pastNone")));
  if (pd.skipped) host.appendChild(el("p", "note", t("chat.past.skipped", pd.skipped)));
  if (pd.more) host.appendChild(btn(t("chat.past.more"), "btn", () => invoke("chat_sessions_more").then(loadSessions).catch(quiet)));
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
