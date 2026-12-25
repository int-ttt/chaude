// chaude page: renders the transcript rows Rust sends (entry_push, entry_update, entry_cut) and posts the page's
// commands back. Plain script, no build step. The event and command shapes are core's (gui_bridge.rs).
(function () {
  "use strict";

  const chat = document.getElementById("chat");
  const column = document.getElementById("column");
  const input = document.getElementById("input");
  const sendBtn = document.getElementById("send");
  const stopBtn = document.getElementById("stop");
  const allowBtn = document.getElementById("allow");
  const denyBtn = document.getElementById("deny");
  const permission = document.getElementById("permission");
  const permissionText = document.getElementById("permission-text");
  const toast = document.getElementById("toast");
  const dock = document.getElementById("dock");
  const start = document.getElementById("start");
  const head = document.getElementById("head");
  const recent = document.getElementById("recent");
  const recentEmpty = document.getElementById("recent-empty");
  const chatList = document.getElementById("chats");
  const chatsEmpty = document.getElementById("chats-empty");
  const shell = document.getElementById("shell");
  const sidebarToggle = document.getElementById("sidebar-toggle");
  const startInput = document.getElementById("start-input");
  const startSend = document.getElementById("start-send");
  const headMode = document.getElementById("head-mode");
  const headFolder = document.getElementById("head-folder");
  const headModel = document.getElementById("head-model");
  const headContext = document.getElementById("head-context");
  const headRate = document.getElementById("head-rate");
  const usageBtn = document.getElementById("usage");
  const usageSession = document.getElementById("usage-session");
  const usageSessionBar = document.getElementById("usage-session-bar");
  const usageWeekLine = document.getElementById("usage-week-line");
  const usageWeek = document.getElementById("usage-week");
  const usageWeekTrack = document.getElementById("usage-week-track");
  const usageWeekBar = document.getElementById("usage-week-bar");
  const usageResets = document.getElementById("usage-resets");

  // One DOM node per transcript row, by index (the same index as Rust's transcript).
  const rows = [];

  const send = (command) => window.ipc.postMessage(JSON.stringify(command));

  const el = (tag, cls, text) => {
    const node = document.createElement(tag);
    if (cls) node.className = cls;
    if (text !== undefined && text !== null) node.textContent = text;
    return node;
  };

  const nearBottom = () => chat.scrollHeight - chat.scrollTop - chat.clientHeight < 120;

  // The jump button shows while the view is scrolled up from the newest output.
  const jumpBtn = document.getElementById("jump-bottom");
  function updateJump() {
    jumpBtn.hidden = nearBottom();
  }

  // Markdown as sanitized HTML. Images are dropped (no remote loads); links lose their href so a click cannot
  // navigate the webview away (the URL stays in the title).
  function renderMarkdown(target, text) {
    target.innerHTML = DOMPurify.sanitize(marked.parse(text, { gfm: true, breaks: true }), {
      FORBID_TAGS: ["img", "style", "form", "input", "iframe", "object", "embed"],
    });
    target.querySelectorAll("a[href]").forEach((a) => {
      a.title = a.getAttribute("href");
      a.removeAttribute("href");
    });
    target.querySelectorAll("pre").forEach(decorateCode);
  }

  // A code block: language label, highlighted code, and a copy button that asks Rust for the OS clipboard.
  function decorateCode(pre) {
    const code = pre.querySelector("code");
    if (!code) return;
    const lang = /language-(\S+)/.exec(code.className);
    if (window.hljs) hljs.highlightElement(code);
    const wrap = el("div", "codeblock");
    const bar = el("div", "codebar");
    bar.appendChild(el("span", "lang", lang ? lang[1] : "text"));
    const copy = el("button", "copy", "Copy");
    copy.type = "button";
    copy.addEventListener("click", () => send({ type: "copy", text: code.textContent }));
    bar.appendChild(copy);
    pre.replaceWith(wrap);
    wrap.append(bar, pre);
  }

  // The copy button under an assistant message: it copies the message's markdown source (the same Copy command as
  // the code blocks). The text lives on the row so a streaming update keeps the latest copy.
  function messageActions(row, text) {
    const bar = el("div", "msg-actions");
    const copy = el("button", "copy", "Copy");
    copy.type = "button";
    copy.addEventListener("click", () => send({ type: "copy", text: row.copyText }));
    bar.appendChild(copy);
    row.copyText = text;
    return bar;
  }

  // Builds the DOM for one transcript row (EntryView, serde tag "kind").
  function makeRow(e) {
    switch (e.kind) {
      case "user": {
        const row = el("div", "row user");
        row.appendChild(el("div", "bubble", e.text));
        return row;
      }
      case "text": {
        const row = el("div", "row assistant" + (e.done ? "" : " streaming"));
        row.dataset.kind = "text";
        if (e.agent) row.appendChild(el("div", "who", "Agent"));
        const md = el("div", "md");
        row.appendChild(md);
        renderMarkdown(md, e.text);
        row.appendChild(messageActions(row, e.text));
        return row;
      }
      case "tool": {
        const row = el("details", "row tool");
        const state = e.end ? (e.ok === false ? "fail" : "done") : "running";
        row.classList.add(state);
        const summary = el("summary");
        summary.appendChild(el("span", "name", e.name));
        if (e.summary) summary.append(" ", el("span", "arg", e.summary));
        const verdict = e.end ? (e.ok === false ? " failed" : "") : " running";
        const tail = (e.end ? e.end.secs + "s" : "") + verdict;
        if (tail.trim()) summary.append(" ", el("span", "verdict", tail.trim()));
        row.appendChild(summary);
        return row;
      }
      case "tool_result": {
        const row = el("details", "row result");
        row.appendChild(el("summary", "", "Result"));
        row.appendChild(el("pre", "", e.text));
        return row;
      }
      case "agent": {
        const row = el("div", "row agent-card");
        row.appendChild(el("div", "", e.description + (e.done ? " (done)" : " (running)")));
        if (e.summary) row.appendChild(el("div", "", e.summary));
        return row;
      }
      case "notice":
        return el("div", "row notice", e.text);
      case "status":
        return el("div", "row status", e.text);
      case "error":
        return el("div", "row error", e.text);
      case "blank":
        return el("div", "row blank");
      default:
        return el("div", "row notice", "(unknown row)");
    }
  }

  function insertRow(index, node) {
    const stick = nearBottom();
    if (index >= rows.length) {
      column.appendChild(node);
      rows.push(node);
    } else {
      column.insertBefore(node, rows[index]);
      rows.splice(index, 0, node);
    }
    if (stick) chat.scrollTop = chat.scrollHeight;
    updateJump();
  }

  // A streaming text row keeps its node and only re-renders its markdown; other rows are replaced in place (a
  // tool row keeps its open or closed state).
  function updateRow(index, e) {
    const old = rows[index];
    if (!old) {
      insertRow(index, makeRow(e));
      return;
    }
    const stick = nearBottom();
    if (e.kind === "text" && old.dataset.kind === "text") {
      old.classList.toggle("streaming", !e.done);
      if (e.agent && !old.querySelector(".who")) old.prepend(el("div", "who", "Agent"));
      renderMarkdown(old.querySelector(".md"), e.text);
      old.copyText = e.text;
    } else {
      const node = makeRow(e);
      if (old.tagName === "DETAILS" && node.tagName === "DETAILS") node.open = old.open;
      old.replaceWith(node);
      rows[index] = node;
    }
    if (stick) chat.scrollTop = chat.scrollHeight;
    updateJump();
  }

  function cutRows(len) {
    while (rows.length > len) rows.pop().remove();
    updateJump();
  }

  function showState(state) {
    stopBtn.hidden = !state.busy;
    const card = state.permission;
    permission.hidden = !card;
    if (card) {
      permissionText.textContent = card.tool + (card.summary ? ": " + card.summary : "");
    }
    headModel.textContent = state.model || "";
    headModel.hidden = !state.model;
    headContext.textContent = "context " + state.context_pct + "%";
    headRate.textContent = state.rate || "";
    headRate.hidden = !state.rate;
  }

  // The sidebar footer: session and week percentages with a bar each, and the session's reset time. No meter yet
  // shows dashes. The numbers are the /usage text's own (core usage_meter).
  function showUsage(meter) {
    if (!meter) {
      usageSession.textContent = "--";
      usageSessionBar.style.width = "0%";
      usageWeekLine.hidden = true;
      usageWeekTrack.hidden = true;
      usageResets.textContent = "";
      return;
    }
    const bar = (node, pct) => {
      node.style.width = Math.min(100, Math.max(0, pct)) + "%";
    };
    usageSession.textContent = meter.session_pct + "% used";
    bar(usageSessionBar, meter.session_pct);
    const hasWeek = meter.week_pct !== null && meter.week_pct !== undefined;
    usageWeekLine.hidden = !hasWeek;
    usageWeekTrack.hidden = !hasWeek;
    if (hasWeek) {
      usageWeek.textContent = meter.week_pct + "% used";
      bar(usageWeekBar, meter.week_pct);
    }
    const resets = [meter.session_resets, meter.week_resets].filter(Boolean);
    usageResets.textContent = resets.length ? "resets " + resets.join(" / ") : "";
    usageBtn.title = usageResets.textContent || "Usage";
  }

  // The start screen (mode null) or the chat with its header. The folder's last path part names it; a path that is
  // only a root keeps the whole path.
  function showSession(ev) {
    const onStart = !ev.mode;
    start.hidden = !onStart;
    chat.hidden = onStart;
    dock.hidden = onStart;
    head.hidden = onStart;
    renderSidebar(ev);
    if (onStart) {
      startInput.focus();
      return;
    }
    headMode.textContent = ev.mode === "code" ? "Code" : "Chat";
    const shown = ev.mode === "code" && ev.folder ? shortPath(ev.folder, ev.home) : "";
    headFolder.textContent = shown;
    headFolder.title = ev.folder;
    headFolder.dataset.path = ev.folder || "";
    headFolder.hidden = !shown;
  }

  // The last part of a path; a path that is only a root keeps the whole path.
  function folderLabel(path) {
    return path.replace(/[\\/]+$/, "").split(/[\\/]/).pop() || path;
  }

  // The path with the home folder shown as ~ (the full path stays the title). Other paths are unchanged.
  function shortPath(path, home) {
    if (!home || !path.startsWith(home)) return path;
    const rest = path.slice(home.length);
    return rest === "" || /^[\\/]/.test(rest) ? "~" + rest : path;
  }

  function formatTime(secs) {
    if (!secs) return "";
    return new Date(secs * 1000).toLocaleString([], { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
  }

  // The sidebar lists. A recent folder opens that folder (a code session) and shows its path; the open one is marked
  // active. A chat row opens its scratch dir and the newest session there (the open one is marked active).
  function renderSidebar(ev) {
    const folders = ev.recent || [];
    const chats = ev.chats || [];
    recent.replaceChildren();
    folders.forEach((row) => {
      const item = el("li");
      const active = ev.mode === "code" && row.path === ev.folder;
      const pick = sidebarButton(folderLabel(row.path), shortPath(row.path, ev.home), row.path);
      if (active) pick.classList.add("active");
      pick.addEventListener("click", () => send({ type: "start", mode: "code", folder: row.path }));
      item.appendChild(pick);
      recent.appendChild(item);
    });
    recentEmpty.hidden = folders.length > 0;
    chatList.replaceChildren();
    chats.forEach((row) => {
      const item = el("li");
      const pick = sidebarButton("Chat", formatTime(row.used), row.path);
      if (ev.mode === "chat" && row.path === ev.cwd) pick.classList.add("active");
      pick.addEventListener("click", () => send({ type: "open_session", mode: "chat", folder: row.path }));
      item.appendChild(pick);
      chatList.appendChild(item);
    });
    chatsEmpty.hidden = chats.length > 0;
  }

  // A sidebar row: a name line and a muted detail line; the title is the full path.
  function sidebarButton(name, detail, title) {
    const button = el("button", "sb-item");
    button.type = "button";
    button.title = title;
    button.appendChild(el("span", "sb-name", name));
    button.appendChild(el("span", "sb-path", detail));
    return button;
  }

  function submit() {
    const text = input.value.trim();
    if (!text) return;
    send({ type: "submit", text });
    input.value = "";
    fit(input);
  }

  // The start screen's composer: the first message starts a New chat and goes to it in the same command.
  function startChat() {
    const text = startInput.value.trim();
    if (!text) return;
    send({ type: "start", mode: "chat", text });
    startInput.value = "";
    fit(startInput);
  }

  function fit(box) {
    box.style.height = "auto";
    box.style.height = Math.min(box.scrollHeight, 200) + "px";
  }

  // Slash commands: a "/" typed alone at the start of a composer opens a menu of the core routes (names and
  // descriptions from core slash.rs SLASH_CMDS). Up/Down move, Enter or Tab fill the name in, Esc closes.
  const SLASH_CMDS = [
    ["/help", "show commands and keys"],
    ["/clear", "start a fresh session (handoff note carried over)"],
    ["/status", "model, context tokens, session"],
    ["/model", "show or switch model: /model <name>"],
    ["/settings", "session retention, resident coder slots, main model (saved on esc; applies on next session start)"],
    ["/lang", "show or set the reply and screen language: /lang [ko|en|auto]"],
    ["/resume", "list record topics, or show one: /resume [n|slug] (/resume claude [q]: Claude Code sessions, filtered by q)"],
    ["/import", "import a session: /import [id|latest]"],
    ["/view", "browse Claude Code sessions (up/down enter, left/right prompts, esc back): /view [id-prefix]"],
    ["/rotate", "hand off to a fresh session"],
    ["/usage", "plan usage and limits (from claude)"],
    ["/cost", "usage / cost (from claude)"],
    ["/context", "context usage by category (from claude)"],
    ["/compact", "compact the child's context (from claude)"],
    ["/config", "show/set config: /config key=value (from claude)"],
    ["/mcp", "list, add or remove MCP servers: /mcp [add NAME CMD... | remove NAME]"],
    ["/chrome", "toggle Chrome integration (restarts claude): /chrome [on | off]"],
    ["/agents", "subagents info (from claude)"],
    ["/init", "analyze repo, propose CLAUDE.md (runs a turn)"],
    ["/review", "review current changes (runs a turn)"],
    ["/doctor", "check installation, PATH, hooks, login and target size"],
    ["/notes-gc", "bundle old notes/runs files into notes/archive (--dry-run to preview)"],
    ["/mode", "permission mode: default|acceptEdits|plan|auto (shift+tab cycles)"],
    ["/mouse", "toggle mouse wheel scroll (off = select text)"],
    ["/version", "chaude and Claude Code versions"],
    ["/update", "check for a newer chaude and install it (restart chaude to use it)"],
    ["/exit", "exit"],
    ["/quit", "exit"],
  ];
  const slashMenu = el("ul", "slash-menu");
  slashMenu.hidden = true;
  slashMenu.setAttribute("role", "listbox");
  let slashBox = null; // the composer the menu serves
  let slashItems = []; // the filtered [name, description] rows
  let slashIndex = 0;

  const slashOpen = () => !slashMenu.hidden;

  function closeSlash() {
    slashMenu.hidden = true;
    slashBox = null;
  }

  function paintSlash() {
    slashMenu.replaceChildren();
    slashItems.forEach(([name, desc], i) => {
      const item = el("li", i === slashIndex ? "active" : "");
      item.setAttribute("role", "option");
      item.append(el("span", "slash-name", name), el("span", "slash-desc", desc));
      item.addEventListener("mousedown", (e) => {
        e.preventDefault(); // keeps the focus in the composer
        pickSlash(i);
      });
      slashMenu.appendChild(item);
      if (i === slashIndex) item.scrollIntoView({ block: "nearest" });
    });
  }

  // Shows the menu while the text is one word that starts with "/"; the menu sits in the composer that was typed in.
  function updateSlash(box) {
    const typed = /^\/\S*$/.exec(box.value);
    slashItems = typed ? SLASH_CMDS.filter(([name]) => name.startsWith(typed[0].toLowerCase())) : [];
    if (!slashItems.length) {
      closeSlash();
      return;
    }
    slashBox = box;
    slashIndex = 0;
    box.parentElement.appendChild(slashMenu);
    slashMenu.hidden = false;
    paintSlash();
  }

  // Fills the chosen name in with a trailing space (arguments may follow); Enter then sends as usual.
  function pickSlash(i) {
    const box = slashBox;
    const item = slashItems[i];
    if (!box || !item) return;
    closeSlash();
    box.value = item[0] + " ";
    fit(box);
    box.focus();
    box.setSelectionRange(box.value.length, box.value.length);
  }

  // While the menu is open: arrows move, Enter (not Shift+Enter) and Tab pick. True when the key was used.
  function slashKey(e) {
    if (!slashOpen() || e.isComposing) return false;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      const step = e.key === "ArrowDown" ? 1 : -1;
      slashIndex = (slashIndex + step + slashItems.length) % slashItems.length;
      paintSlash();
    } else if ((e.key === "Enter" && !e.shiftKey) || e.key === "Tab") {
      pickSlash(slashIndex);
    } else {
      return false;
    }
    e.preventDefault();
    return true;
  }
  [input, startInput].forEach((box) => {
    box.addEventListener("blur", () => {
      if (slashBox === box) closeSlash();
    });
  });

  // Theme: system (follows the OS), light, or dark. The choice is saved in localStorage; the page's data-theme
  // attribute is the resolved light or dark that style.css uses.
  const themeBtn = document.getElementById("theme-toggle");
  const themeName = { system: "System", light: "Light", dark: "Dark" };
  const themeOrder = ["system", "light", "dark"];
  const osDark = window.matchMedia("(prefers-color-scheme: dark)");
  let themePref = "system";
  try {
    const saved = localStorage.getItem("chaude-theme");
    if (themeOrder.includes(saved)) themePref = saved;
  } catch (_) {
    // Storage can be unavailable; the choice then lasts for this window only.
  }
  function applyTheme() {
    const resolved = themePref === "system" ? (osDark.matches ? "dark" : "light") : themePref;
    document.documentElement.dataset.theme = resolved;
    const label = "Theme: " + themeName[themePref];
    themeBtn.querySelector(".sb-text").textContent = label;
    themeBtn.title = label + " (click to change)";
  }
  themeBtn.addEventListener("click", () => {
    themePref = themeOrder[(themeOrder.indexOf(themePref) + 1) % themeOrder.length];
    try {
      localStorage.setItem("chaude-theme", themePref);
    } catch (_) {
      // Not saved; the choice still applies now.
    }
    applyTheme();
  });
  osDark.addEventListener("change", () => {
    if (themePref === "system") applyTheme();
  });
  applyTheme();

  // Shortcut help: Cmd on macOS, Ctrl elsewhere (the labels in the card follow the platform).
  const helpOverlay = document.getElementById("help");
  const mod = /Mac|iPhone|iPad/.test(navigator.platform) ? "Cmd" : "Ctrl";
  document.querySelectorAll("[data-mod]").forEach((node) => {
    node.textContent = mod;
  });
  const closeHelp = () => {
    helpOverlay.hidden = true;
  };
  const toggleHelp = () => {
    helpOverlay.hidden = !helpOverlay.hidden;
    if (!helpOverlay.hidden) document.getElementById("help-close").focus();
  };
  document.getElementById("help-close").addEventListener("click", closeHelp);
  helpOverlay.addEventListener("click", (e) => {
    if (e.target === helpOverlay) closeHelp();
  });
  // Cmd/Ctrl + N new chat, K focus the message box (the start screen's or the chat's), / shortcut help.
  // Only the platform's own modifier counts (Cmd on macOS, Ctrl elsewhere), so Ctrl+K stays kill-line in a Mac textarea.
  document.addEventListener("keydown", (e) => {
    if (!(mod === "Cmd" ? e.metaKey : e.ctrlKey) || e.altKey || e.isComposing) return;
    const key = e.key.toLowerCase();
    if (key === "n") {
      e.preventDefault();
      send({ type: "start", mode: "chat" });
    } else if (key === "k") {
      e.preventDefault();
      (start.hidden ? input : startInput).focus();
    } else if (key === "/") {
      e.preventDefault();
      toggleHelp();
    }
  });

  // Enter sends; Shift+Enter is a newline. While an IME composes text, Enter confirms the composition and must not
  // send (isComposing; keyCode 229 covers Safari's keydown right after composition ends).
  const enterSends = (e) => e.key === "Enter" && !e.shiftKey && !e.isComposing && e.keyCode !== 229;
  input.addEventListener("keydown", (e) => {
    if (slashKey(e)) return;
    if (!enterSends(e)) return;
    e.preventDefault();
    submit();
  });
  startInput.addEventListener("keydown", (e) => {
    if (slashKey(e)) return;
    if (!enterSends(e)) return;
    e.preventDefault();
    startChat();
  });
  input.addEventListener("input", () => {
    fit(input);
    updateSlash(input);
  });
  startInput.addEventListener("input", () => {
    fit(startInput);
    updateSlash(startInput);
  });
  sendBtn.addEventListener("click", submit);
  startSend.addEventListener("click", startChat);
  stopBtn.addEventListener("click", () => send({ type: "interrupt" }));
  chat.addEventListener("scroll", updateJump);
  jumpBtn.addEventListener("click", () => {
    chat.scrollTop = chat.scrollHeight;
  });
  // Esc (not while an IME composes) only goes back: it closes the slash menu, then the shortcut help. It never
  // answers a permission card or stops a turn; Stop is the button, and Ctrl+C is the key.
  document.addEventListener("keydown", (e) => {
    if (e.key !== "Escape" || e.isComposing) return;
    if (slashOpen()) {
      closeSlash();
    } else if (!helpOverlay.hidden) {
      closeHelp();
    }
  });
  // Ctrl+C on any OS stops a busy turn (the Stop button shows exactly while busy), but only with no text selected,
  // so Cmd+C copies on macOS and Ctrl+C still copies a selection elsewhere.
  document.addEventListener("keydown", (e) => {
    if (!e.ctrlKey || e.metaKey || e.altKey || e.isComposing || e.key.toLowerCase() !== "c") return;
    const field = document.activeElement;
    const inField = field && field.selectionStart !== undefined && field.selectionStart !== field.selectionEnd;
    if (stopBtn.hidden || inField || window.getSelection().toString() !== "") return;
    e.preventDefault();
    send({ type: "interrupt" });
  });
  allowBtn.addEventListener("click", () => send({ type: "permission_answer", allow: true, interrupt: false }));
  denyBtn.addEventListener("click", () => send({ type: "permission_answer", allow: false, interrupt: false }));
  document.getElementById("new-chat").addEventListener("click", () => send({ type: "start", mode: "chat" }));
  document.getElementById("open-folder").addEventListener("click", () => send({ type: "open_folder" }));
  usageBtn.addEventListener("click", () => send({ type: "usage" }));
  // The header's folder path copies the full path (the bridge copies it; the note shows the count).
  headFolder.addEventListener("click", () => {
    if (headFolder.dataset.path) send({ type: "copy", text: headFolder.dataset.path });
  });
  // Collapsed: a narrow rail with the icons; the lists are hidden (CSS). The toggle keeps its state in aria-expanded.
  sidebarToggle.addEventListener("click", () => {
    const collapsed = shell.classList.toggle("collapsed");
    const label = collapsed ? "Expand sidebar" : "Collapse sidebar";
    sidebarToggle.setAttribute("aria-expanded", String(!collapsed));
    sidebarToggle.setAttribute("aria-label", label);
    sidebarToggle.title = label;
  });

  // Rust calls onEvent for each event. An unknown type is ignored rather than thrown.
  const handlers = {
    pong() {},
    entry_push(ev) {
      insertRow(ev.index, makeRow(ev.entry));
    },
    entry_update(ev) {
      updateRow(ev.index, ev.entry);
    },
    entry_cut(ev) {
      cutRows(ev.len);
    },
    state(ev) {
      showState(ev.state);
    },
    session(ev) {
      showSession(ev);
    },
    usage(ev) {
      showUsage(ev.meter);
    },
    picker_open() {},
    picker_close() {},
    note(ev) {
      toast.textContent = ev.text;
      toast.hidden = !ev.text;
    },
  };

  window.chaude = {
    send,
    onEvent(ev) {
      const handle = handlers[ev.type];
      if (handle) handle(ev);
    },
  };

  // The first ping makes Rust send the whole transcript and state, so the page starts in step with the core.
  send({ type: "ping" });
  startInput.focus();
})();
