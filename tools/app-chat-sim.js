"use strict";
// 화면 시험(app-chat.test.mjs)의 엔진 — 앱에 싣지 않는다. 진짜처럼 한 번에 한 세션만 열고, 부르면 바로 돌아오고, 바뀐 조각만 준다.
// 값의 꼴은 crates/omk-app-core 가 정한다. `location.search` 로 모습을 고른다.
(() => {
  const q = new URLSearchParams(location.search);
  const calls = [];
  const past = new Map();
  const HEAD = { folder: "/w/todo-web", name: "todo-web", short: "~/work/todo-web", branch: "fix/login", provider: "local", host: "local", link: "ok",
    model: "qwen3-coder-30b", context: 100000, sandbox: q.get("box") || "on", tools: q.get("tools") === "none" ? null : { on: 2, bad: 1 }, lines: [] };
  const TOOL = { cmd: "exec", make: "write", find: "code_nav" }; // 도는 도구의 `name` 은 도구의 이름이다. 무엇에 쓰는지는 조각의 `shown` 에 있다.
  const E = { seq: 1, state: "none", id: null, head: null, blocks: [], sent: 0, next: 1, running: [], todos: [], ended: null, used: 0, n: 0,
    setup: q.get("setup") === "none" ? { model: null, name: null } : q.get("setup") === "model" ? { model: "qwen3-coder-30b", name: null } : { model: "qwen3-coder-30b", name: "todo-web", short: "~/work/todo-web" } };
  // 부를 수 있는 이름. 세션이 열린 뒤 처음 볼 때만 준다.
  const NAMES = q.get("names") === "none" ? [] : [
    { name: "review", description: "바뀐 코드를 본다 <b>굵게</b>", from: "mine", kind: "command", readOnly: true, direct: false },
    { name: "git:commit", description: "커밋 글을 쓴다", from: "folder", kind: "command", readOnly: false, direct: false },
    { name: "deep", description: "깊이 찾는다", from: "bundle", kind: "skill", readOnly: false, direct: true }];
  /** 부른 것이면 질문 조각에 붙는 것. */
  const filling = (text) => {
    const n = NAMES.find((x) => x.name === (text.match(/^\/([^\s/]+)(?=\s|$)/) || [])[1]);
    return !n ? {} : n.kind === "skill" ? { filled: text + "\n\n[Skill " + n.name + " from bundle files.]\n본문", skill: n.name } : { filled: "<img src=x onerror=\"window.__hit=1\"> 을 살펴봐" };
  };
  const dirty = new Map();
  const files = new Map();
  let undo = false, redo = false;
  const bump = () => { E.seq++; dispatchEvent(new Event("redraw")); };
  const add = (b) => { b.id = E.next++; E.blocks.push(b); dirty.set(b.id, E.seq + 1); bump(); return b; };
  const touch = (b) => { dirty.set(b.id, E.seq + 1); bump(); };
  const wait = (ms) => new Promise((r) => setTimeout(r, ms));
  const p = (s) => ({ t: "p", runs: [{ s }] });
  const slow = Number(q.get("slow") || 1);
  function close() {
    if (E.id) past.set(E.id, { blocks: E.blocks.slice(), ended: E.ended, title: (E.blocks.find((b) => b.kind === "question") || {}).text });
    Object.assign(E, { id: null, head: null, blocks: [], running: [], todos: [], ended: null, used: 0 }); // 번호는 이어 센다
    dirty.clear(); files.clear(); undo = redo = false; E.cleared = E.seq + 1;
  }
  async function open(id) {
    close(); E.state = "opening"; bump();
    // 폴더를 믿는지 같은 물음은 여는 동안에 온다. 상태는 `opening` 그대로다.
    if (q.get("waits")) { E.waits = true; bump(); const yes = await new Promise((r) => { E.answer = r; }); E.waits = false; if (!yes) { E.state = "none"; bump(); return; } bump(); }
    await wait(400 * slow);
    if (E.state !== "opening") return;
    if (q.get("openfail")) { E.state = "none"; add({ kind: "error", text: "모델 서버가 답하지 않습니다.", action: "connect" }); return; }
    E.id = id || "s" + (++E.n); E.head = Object.assign({}, HEAD, { id: E.id }); E.state = "idle"; E.opened = E.seq + 1;
    const old = past.get(E.id);
    if (old) { E.blocks = old.blocks.map((b) => ({ ...b, id: E.next++ })); for (const b of E.blocks) dirty.set(b.id, E.seq + 1); E.ended = old.ended; past.delete(E.id); }
    bump();
  }
  // 폴더나 연결이 없으면 새 세션은 열리지 않고 고르는 창만 뜬다. 둘 다 고르면 저절로 열린다.
  const chosen = () => E.setup.model && E.setup.name;
  function picked() { if (chosen() && (E.state === "none" || E.state === "idle")) open(null); else bump(); }
  /** 엔진이 저절로 끝났다. 조각과 까닭은 남고 열린 세션은 없다. */
  function die() {
    const id = E.id;
    add({ kind: "error", text: "세션이 끝났습니다.", action: "new" });
    past.set(id, { blocks: E.blocks.slice(0, -1), ended: null, title: E.blocks[0].text });
    Object.assign(E, { id: null, head: null, running: [], state: "none", ended: "failed" }); bump();
  }
  function setFile(path, added, removed, state) { files.set(path, { path, state: state || "edited", added, removed }); undo = true; redo = false; }
  async function work(text) {
    const id = E.id;
    const on = () => E.id === id && E.state !== "stopping" && E.state !== "none";
    E.state = "running"; E.ended = null; E.used = 38000; files.clear(); undo = redo = false;
    const asked = add({ kind: "question", text });
    if (/^\/[^\s/]*(\s|$)/.test(text)) {
      if (!filling(text).filled) { bump(); await wait(80); add({ kind: "note", text: "모르는 이름입니다: " + text }); E.ended = "refused"; E.state = "idle"; bump(); return; }
      Object.assign(asked, filling(text)); touch(asked);
    }
    E.todos = [{ text: "흐름 읽기", state: "done" }, { text: "고치기", state: "doing" }, { text: "시험 돌리기", state: "pending" }]; E.listed = E.seq + 1; bump();
    const run = async (op, name, ms, end, extra) => {
      const b = add(Object.assign({ kind: "tool", op, name, shown: name, state: "running", depth: 0, detail: true }, extra && extra.now));
      E.running = [{ id: b.id, op, name: TOOL[op] || op, since: Date.now(), mcp: b.mcp }]; bump();
      for (let i = 0; i < ms * slow / 50 && on(); i++) await wait(50);
      E.running = [];
      Object.assign(b, on() ? end : { state: "stopped" }); touch(b);
      return on();
    };
    const finish = (ended) => { E.running = []; E.ended = ended; E.state = "idle"; bump(); };
    const stopped = () => { if (E.id === id) finish("stopped"); };
    if (!(await run("mcp", "get_issue", 300, { state: "done", result: "이슈 #42" }, { now: { mcp: { server: "github", tool: "get_issue" } } }))) return stopped();
    if (!(await run("read", "src/auth/session.ts", 200, { state: "done", count: { of: "lines", n: 212 } }))) return stopped();
    if (text.includes("찾기")) for (const [op, name, shown, count] of [["todo", "todo", ""], ["skill", "skill", "review"], ["list", "list", "", { of: "items", n: 1 }], ["find", "code_nav", "afterLogin", { of: "places", n: 3 }], ["check", "test_detect", ""], ["read", "read", "a b.ts"]])
      if (!(await run(op, name, 20, { state: "done", result: "", count }, { now: { shown } }))) return stopped();
    if (!(await run("edit", "src/auth/session.ts", 300, { state: "done", change: { path: "src/auth/session.ts", added: 14, removed: 6 } }))) return stopped();
    setFile("src/auth/session.ts", 14, 6); bump();
    if (!(await run("make", "src/auth/redirect.ts", 200, { state: "done", change: { path: "src/auth/redirect.ts", added: 38, removed: 0 } }))) return stopped();
    setFile("src/auth/redirect.ts", 38, 0, "new"); bump();
    for (const [word, why, action] of [["상한", "모델을 여러 번 불렀지만 끝나지 않아 멈췄습니다.", "resume"], ["되풀이", "같은 결과만 잇달아 나와 멈췄습니다.", "retry"]]) {
      if (text.includes(word)) { add({ kind: "error", text: why, action }); return finish("failed"); }
    }
    if (text.includes("오류")) { E.head = Object.assign({}, E.head, { link: text.includes("끊김") ? "down" : "ok" }); add({ kind: "error", text: "모델 서버가 500 을 답했습니다.", action: "connect" }); return finish("failed"); }
    if (text.includes("허락")) {
      const b = add({ kind: "tool", op: "cmd", name: "npm install zod", shown: "npm install zod", state: "running", depth: 0, detail: false });
      E.running = [{ id: b.id, op: "cmd", name: "exec", since: Date.now() }]; E.state = "asking"; bump();
      const yes = await new Promise((r) => { E.answer = r; });
      E.running = []; if (E.state === "asking") E.state = "running";
      Object.assign(b, yes === null ? { state: "stopped" } : yes ? { state: "done", code: 0, result: "끝남" } : { state: "denied" }); touch(b);
      if (!on()) return stopped();
    }
    if (!(await run("cmd", "npm run typecheck", 500, { state: "failed", code: 2 }))) return stopped();
    if (!(await run("edit", "src/auth/session.ts", 200, { state: "done", change: { path: "src/auth/session.ts", added: 2, removed: 1 } }))) return stopped();
    setFile("src/auth/session.ts", 16, 7); bump();
    if (!(await run("cmd", "npm run typecheck", 300, { state: "done", code: 0, result: "끝남" }))) return stopped();
    const a = add({ kind: "answer", parts: [p("")] });
    const say = text.includes("짧게") ? "고쳤습니다." : "로그인한 뒤 원래 보던 페이지로 돌아갑니다. 바깥 주소는 버리고 홈으로 갑니다. ".repeat(text.includes("길게") ? 60 : 6);
    for (let i = 4; i <= say.length + 3 && on(); i += 4) { a.parts = [p(say.slice(0, i))]; touch(a); await wait(12 * slow); }
    if (!text.includes("짧게")) {
      a.parts = [{ t: "h", level: 2, runs: [{ s: "무엇이 바뀌었나" }] }, p(say), { t: "li", mark: "1.", depth: 0, runs: [{ s: "돌아갈 주소를 " }, { s: "next", code: true }, { s: " 로 넘깁니다." }] },
        { t: "code", lang: "ts", text: "x", lines: [[{ s: "const", k: "kw" }, { s: " next = " }, { s: "\"/\"", k: "str" }], [{ s: "// 바깥 주소는 버린다", k: "com" }]] }];
      touch(a);
    }
    if (!on()) return stopped();
    add({ kind: "changed", files: [...files.values()].map((f) => ({ path: f.path, added: f.added, removed: f.removed, new: f.state === "new" })), commands: true });
    E.todos = E.todos.map((x) => ({ text: x.text, state: "done" })); E.listed = E.seq + 1;
    finish("done");
  }
  const mmdd = (off) => { const d = new Date(); d.setDate(d.getDate() - off); return (d.getMonth() + 1) + "/" + d.getDate(); };
  const oldBlocks = (n) => { const o = [{ id: 1, kind: "question", text: "할 일 목록 정렬이 풀려요" }]; for (let i = 2; i < n; i++) o.push({ id: i, kind: "tool", op: "read", name: "src/f" + i + ".ts", shown: "src/f" + i + ".ts", state: i % 9 ? "done" : "unknown", detail: true, depth: 0 }); o.push({ id: n, kind: "answer", parts: [p("정렬 기준을 고정했습니다.")] }); return o; };
  past.set("sort", { blocks: oldBlocks(40), ended: null, title: "할 일 목록 정렬이 풀려요", when: mmdd(1) + " 18:20" });
  past.set("long", { blocks: oldBlocks(400), ended: "done", title: "긴 세션", when: mmdd(9) + " 10:00" });
  past.set("gone", { blocks: [], ended: null, title: "폴더가 없어진 세션", when: mmdd(12) + " 09:00", state: "broken" });
  let find = "", listed = [];
  const rowsNow = () => [...(E.id && E.blocks.length ? [[E.id, { title: (E.blocks.find((b) => b.kind === "question") || {}).text, when: mmdd(0) + " 07:20" }]] : []), ...[...past].sort((a, b) => !!a[1].when - !!b[1].when)]
      .filter(([, v]) => !find || (v.title || "").includes(find)).map(([id, v]) => ({ id, title: v.title || "", when: v.when || mmdd(0) + " 07:10", turns: 1, state: id === E.id ? "now" : v.busy ? "busy" : v.state || "ok", why: v.state ? "openmake-code" : null, folder: { name: v.state ? "old" : "todo-web", short: "~/work/todo-web", gone: !!v.state }, hit: find ? { who: "user", before: "…", word: find, after: "…" } : undefined }));
  // 답은 확인 창(`answer`)이 하고, 지우고 나면 목록을 다시 읽는다. 결과는 새로 찾을 때까지 남는다.
  const doom = (ids, busy) => {
    E.deleted = null; E.deleting = "asked"; bump();
    E.answer = async (yes) => {
      E.deleting = yes ? "working" : null; bump();
      if (!yes) return;
      await wait(40);
      ids.forEach((id) => past.delete(id));
      E.deleting = null; E.gone = ids; E.deleted = { folder: "~/work/todo-web", gone: ids.length, missing: 0, busy, failed: 0, why: null }; bump();
      await wait(40); listed = rowsNow(); bump();
    };
  };
  const api = {
    strings: () => ({ table: window.TABLE || {}, lang: "ko", version: "0.0.0" }),
    chat_view: ({ since }) => {
      const all = since === 0 || since < (E.cleared || 0);
      const win = E.blocks.slice(-200);
      const fresh = all ? win : win.filter((b) => (dirty.get(b.id) || 0) > since);
      const from = all ? 1 : fresh.length ? fresh[0].id : E.next;
      return { seq: E.seq, state: E.state, waits: E.waits || undefined, head: E.head, setup: E.head ? undefined : E.setup, from, blocks: win.filter((b) => b.id >= from || all), used: E.used,
        running: E.running, servers: E.servers && E.servers.length ? E.servers : undefined, update: E.update, todos: all || (E.listed || 0) > since ? E.todos : null, called: E.head && since < E.opened ? NAMES : undefined, ended: E.ended, live: E.id && !q.get("noid") && E.state !== "none" ? { id: E.id, state: E.state } : undefined };
    },
    chat_more: ({ before }) => E.blocks.filter((b) => b.id < before).slice(-100),
    chat_send: ({ text, session }) => { if (E.state !== "idle" || (session != null && (q.get("noid") || session !== E.id))) return { accepted: false, text: "지금은 보낼 수 없습니다." }; work(text); return { accepted: true }; },
    chat_new: () => { if (chosen() && (E.state === "none" || E.state === "idle")) open(null); return null; },
    chat_stop: ({ session }) => { if ((session == null || session === E.id) && ["running", "asking", "opening"].includes(E.state)) { const was = E.state; E.state = was === "opening" ? "none" : "stopping"; if (E.answer) { E.answer(null); E.answer = null; } bump(); } return null; },
    // 목록은 부를 때(`chat_sessions_find`)만 다시 읽는다.
    chat_sessions: () => ({ rows: listed, folder: "todo-web", words: find, opened: 0, more: false, loading: false, skipped: q.get("skipped") ? 2 : 0, asking: !!E.asking || E.deleting === "asked", deleting: !!E.deleting, deleted: E.deleted || null, gone: E.gone || [], error: E.why || null }),
    chat_sessions_find: ({ text }) => { find = text; E.why = null; E.deleted = null; listed = rowsNow(); bump(); return null; },
    chat_sessions_more: () => null,
    chat_sessions_delete: ({ id }) => { doom([id], 0); return null; },
    // 고른 폴더의 것만 센다. 쓰는 중인 것은 남긴다.
    chat_sessions_delete_all: () => { if (!find) { const all = [...past].filter(([id, v]) => id !== E.id && !v.state); const busy = all.filter(([, v]) => v.busy); doom(all.filter(([, v]) => !v.busy).map(([id]) => id), busy.length); } return null; },
    chat_update: () => null,
    // 열기 전에 그만두면 대화의 상태는 그대로고 까닭은 목록으로 온다. `refuse` 는 폴더가 없어진 세션이다.
    chat_sessions_open: ({ id }) => {
      E.why = null;
      if (E.state !== "idle" && E.state !== "none") E.why = { text: "일하는 중에는 열 수 없습니다." };
      else if (q.get("refuse")) E.why = { text: "열지 못했습니다. 까닭:", given: [{ text: "폴더가 없습니다" }] };
      // 다른 연결로 이어 갈지 같은 물음은 열기 전에 온다. 그동안 앞 세션이 그대로 열려 있다.
      else if (q.get("ask")) { E.asking = true; E.answer = (yes) => { E.asking = false; if (yes) open(id); else bump(); }; }
      else open(id);
      bump();
      return null;
    },
    chat_session_look: async ({ id, before }) => { await wait(120); const v = past.get(id); if (!v || v.state) return { accepted: false, id, blocks: [], more: false, todos: [], error: { text: "세션 파일을 읽지 못했습니다. 까닭:", given: [{ text: "<b>깨진 줄</b>" }] } }; const B = 2 ** 40; const b = v.blocks.filter((x) => !before || x.id + B < before).slice(-200).map((x) => ({ ...x, id: x.id + B })); return { accepted: true, id, head: HEAD, blocks: b, more: b[0].id > B + 1, todos: [], ended: v.ended }; },
    chat_tool: async ({ id }) => { await wait(80); const b = E.blocks.find((x) => x.id === id); if (b && b.change) return { accepted: true, rough: !!q.get("rough"), cut: !!q.get("rough"), rows: [{ t: "del", old: 3, s: "location.href = '/'" }, { t: "add", new: 3, s: "go(next)", code: [{ s: "go", k: "fn" }, { s: "(next)", k: "" }] }] }; return { accepted: true, output: b && b.op === "cmd" ? "src/a.ts(3,1): error TS2322\n" : "내용 " + id }; },
    chat_tools: () => ({ accepted: true, builtin: ["chat.ide.op.read", "chat.ide.op.edit", "chat.ide.op.cmd"], mcp: q.get("tools") === "none" ? [] : [{ name: "github", state: "on", tools: ["get_issue", "create_pr"], more: false }, { name: "db", state: "failed", tools: [], more: false, why: { text: "시작하지 못했습니다.", given: [{ text: "exit 1", from: "까닭" }], guide: true } }], skills: [{ name: "deep", direct: true }, { name: "release-note" }], more: false }),
    chat_changed: async ({ session }) => { await wait(40); return session ? { accepted: true, files: [{ path: "src/sort.ts", state: "edited", added: 3, removed: 1, outside: true }], undo: false, redo: false } : { accepted: true, files: [...files.values()].map((f) => ({ ...f })), undo, redo }; },
    chat_diff: async ({ path }) => { await wait(120); const f = files.get(path) || { added: 3, removed: 1 }; return { accepted: true, path, state: "edited", added: f.added, removed: f.removed, rough: !!q.get("rough"), cut: !!q.get("rough"), rows: [{ t: "skip", n: 17 }, { t: "same", old: 18, new: 18, s: "function back(next) {" }, { t: "del", old: 19, s: "  location.href = \"/\";", code: [{ s: "  location.href = ", k: "" }, { s: "\"/\"", k: "str" }, { s: ";", k: "" }] }, { t: "add", new: 19, s: "  go(next); // +" + f.added }, { t: "same", old: 20, new: 20, s: "}" }] }; },
    chat_undo: ({ redo: r, session }) => {
      if (session != null && session !== E.id) return { accepted: false, text: "다른 세션이 열려 있습니다." };
      if (r) { redo = false; undo = true; for (const [k, v] of E.back || []) files.set(k, v); } else { E.back = [...files]; files.clear(); undo = false; redo = true; }
      add({ kind: "undone", redo: !!r, files: (E.back || []).map(([k], i) => ({ path: k, state: i ? "removed" : "done" })) }); return null;
    },
    files_find: () => ({ accepted: true, files: ["src/auth/session.ts", "src/auth/redirect.ts", "README.md"], more: false }),
    chat_pick_folder: () => { E.setup.name = "todo-web"; E.setup.short = "~/work/todo-web"; picked(); return null; },
    chat_open_connect: () => { E.setup.model = "qwen3-coder-30b"; picked(); return null; },
    chat_show_dialog: () => null, chat_guide: () => null
  };
  window.SIM = { api, E, calls, open, die, answer: (y) => { const a = E.answer; E.answer = null; if (a) a(y); }, start: () => open(null), past };
  window.__TAURI__ = { core: { invoke: async (c, a) => { calls.push([c, a]); if (!api[c]) throw new Error("허락하지 않은 명령 " + c); return JSON.parse(JSON.stringify((await api[c](a || {})) ?? null)); } } };
  if (q.get("start")) open(null);
})();
