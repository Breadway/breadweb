((enabled, css) => {
  const MARK = "data-breadweb-seqta-dark";
  const STYLE_ID = "breadweb-seqta-dark";
  const root = document.documentElement;
  if (!root) return;
  const restore = () => {
    if (!root.hasAttribute(MARK)) return;
    const previous = window.__breadwebSeqtaOriginalTheme;
    if (previous == null) root.removeAttribute("data-theme");
    else root.setAttribute("data-theme", previous);
    root.removeAttribute(MARK);
    delete window.__breadwebSeqtaOriginalTheme;
    document.getElementById(STYLE_ID)?.remove();
  };
  if (!enabled) return restore();

  // Only SEQTA Learn or Engage, identified the same way its own BetterSEQTA+
  // add-on does: title plus the copyright comment in the document.
  const title = document.title || "";
  if (!title.includes("SEQTA Learn") && !title.includes("SEQTA Engage")) return restore();
  const hasCopyright = [...document.childNodes, ...root.childNodes, ...(document.head?.childNodes || [])]
    .some((node) => node.nodeType === Node.COMMENT_NODE && node.data.includes("Copyright (c) SEQTA Software"));
  if (!hasCopyright) return restore();

  if (!root.hasAttribute(MARK)) {
    window.__breadwebSeqtaOriginalTheme = root.getAttribute("data-theme");
    root.setAttribute(MARK, "");
  }
  root.setAttribute("data-theme", "dark");
  let style = document.getElementById(STYLE_ID);
  if (!style) {
    style = document.createElement("style");
    style.id = STYLE_ID;
    document.head.appendChild(style);
  }
  style.textContent = css;
})

