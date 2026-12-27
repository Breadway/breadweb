((enabled, css) => {
  const STYLE_ID = "breadweb-better-seqta";
  const STATE_KEY = "__breadwebBetterSeqta";
  const RUBRIC = "[class*='AssessableCriterion__rubric___'][class*='Rubric__Rubric___'], [class*='Rubric__Rubric___'][class*='AssessableCriterion__rubric___']";
  const root = document.documentElement;
  const old = window[STATE_KEY];
  if (old && typeof old.stop === "function") old.stop();
  try { delete window[STATE_KEY]; } catch (_) {}

  if (!enabled) {
    document.getElementById(STYLE_ID)?.remove();
    document.getElementById(STYLE_ID + "-tools")?.remove();
    root?.removeAttribute(STYLE_ID);
    return;
  }

  // BetterSEQTA+ identifies the app by its title and copyright comment.
  if (!root || !document.head || !document.title.includes("SEQTA Learn")) return;
  const hasCopyright = (node) => node.nodeType === Node.COMMENT_NODE &&
    node.data.includes("Copyright (c) SEQTA Software");
  if (![...document.childNodes, ...root.childNodes, ...document.head.childNodes].some(hasCopyright)) return;

  const style = document.createElement("style");
  style.id = STYLE_ID;
  style.textContent = css;
  document.head.appendChild(style);
  root.setAttribute(STYLE_ID, "");

  let stopped = false;
  let scanning = false;
  const timers = new Set();
  const observer = new MutationObserver(() => schedule());

  function schedule() {
    if (stopped || scanning) return;
    scanning = true;
    queueMicrotask(() => {
      scanning = false;
      if (!stopped) enhance();
    });
  }

  function cellText(element) {
    return element?.textContent?.replace(/\s+/g, " ").trim() ?? "";
  }

  function rubricTable(rubric) {
    const lines = rubric.querySelectorAll("[class*='Rubric__line___']");
    const rows = [];
    lines.forEach((line) => {
      const meta = line.querySelector("[class*='Rubric__meta___']");
      const row = [
        { text: cellText(meta?.querySelector("[class*='Rubric__label___']")), selected: false },
        { text: cellText(meta?.querySelector("[class*='Rubric__description___']")), selected: false },
      ];
      line.querySelectorAll("[class*='Rubric__descriptor___']").forEach((descriptor) => {
        row.push({
          text: cellText(descriptor.querySelector("[class*='Rubric__description___']")),
          selected: [...descriptor.classList].some((name) => name.startsWith("Rubric__selected___")),
        });
      });
      if (row.some((cell) => cell.text)) rows.push(row);
    });
    if (!rows.length) return null;
    const width = Math.max(...rows.map((row) => row.length));
    rows.forEach((row) => { while (row.length < width) row.push({ text: "", selected: false }); });
    const header = ["Category", "Criterion", ...Array.from({ length: Math.max(0, width - 2) }, (_, i) => `Band ${i + 1}`)];
    return { header, rows };
  }

  function rubricText(table) {
    const cell = (value) => value.selected && value.text ? `${value.text} (selected)` : value.text;
    return [table.header.join("\t"), ...table.rows.map((row) => row.map(cell).join("\t"))].join("\n");
  }

  function enhanceRubric(rubric) {
    if (rubric.hasAttribute("data-breadweb-rubric")) return;
    const host = document.createElement("div");
    host.className = "bsplus-rubric-copy-host";
    rubric.parentElement?.insertBefore(host, rubric);
    host.appendChild(rubric);

    const button = document.createElement("button");
    button.type = "button";
    button.className = "bsplus-rubric-copy";
    button.setAttribute("aria-label", "Copy rubric");
    button.textContent = "Copy rubric";
    button.addEventListener("click", (event) => {
      event.preventDefault();
      event.stopPropagation();
      const table = rubricTable(rubric);
      if (!table) return;
      const text = rubricText(table);
      const mark = () => {
        button.textContent = "Copied!";
        const timer = setTimeout(() => {
          timers.delete(timer);
          button.textContent = "Copy rubric";
        }, 1800);
        timers.add(timer);
      };
      if (navigator.clipboard?.writeText) navigator.clipboard.writeText(text).then(mark, () => {});
      else {
        const area = document.createElement("textarea");
        area.value = text;
        area.style.position = "fixed";
        area.style.opacity = "0";
        document.body.appendChild(area);
        area.select();
        try { if (document.execCommand("copy")) mark(); } finally { area.remove(); }
      }
    });
    host.appendChild(button);
    rubric.setAttribute("data-breadweb-rubric", "1");
  }

  function timetableTools() {
    const page = document.querySelector(".timetablepage");
    let tools = document.querySelector(".bsplus-timetable-tools");
    if (!page) {
      tools?.remove();
      root.classList.remove("bsplus-dim-entries");
      return;
    }
    if (tools) return;
    tools = document.createElement("div");
    tools.className = "bsplus-timetable-tools";
    tools.setAttribute("role", "group");
    tools.setAttribute("aria-label", "Timetable tools");
    const make = (name, label, text, run) => {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "bsplus-timetable-control";
      button.setAttribute("aria-label", label);
      button.title = label;
      button.textContent = text;
      button.addEventListener("click", (event) => {
        event.preventDefault();
        event.stopPropagation();
        run(button);
      });
      tools.appendChild(button);
    };
    make("out", "Zoom out", "−", () => document.querySelector(".uiButton.zoom.out")?.click());
    make("in", "Zoom in", "+", () => document.querySelector(".uiButton.zoom.in")?.click());
    make("dim", "Dim everything that is not an assessment", "Dim", (button) => {
      const on = !root.classList.contains("bsplus-dim-entries");
      root.classList.toggle("bsplus-dim-entries", on);
      button.setAttribute("aria-pressed", String(on));
      button.textContent = on ? "Show all" : "Dim";
    });
    const toolbar = document.getElementById("toolbar") || page;
    toolbar.appendChild(tools);
  }

  function enhance() {
    timetableTools();
    document.querySelectorAll(RUBRIC).forEach(enhanceRubric);
  }

  function stop() {
    stopped = true;
    observer.disconnect();
    timers.forEach(clearTimeout);
    timers.clear();
    root.classList.remove("bsplus-dim-entries");
    root.removeAttribute(STYLE_ID);
    document.getElementById(STYLE_ID)?.remove();
    document.querySelectorAll(".bsplus-timetable-tools").forEach((node) => node.remove());
    document.querySelectorAll(".bsplus-rubric-copy-host").forEach((host) => {
      const rubric = host.querySelector("[class*='Rubric__Rubric___']");
      if (rubric) host.parentElement?.insertBefore(rubric, host);
      rubric?.removeAttribute("data-breadweb-rubric");
      host.remove();
    });
  }

  observer.observe(root, { childList: true, subtree: true });
  window[STATE_KEY] = { stop };
  enhance();
})
