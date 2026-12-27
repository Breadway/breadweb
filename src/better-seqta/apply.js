((enabled, css) => {
  const id = "breadweb-better-seqta";
  const root = document.documentElement;
  if (!enabled) {
    document.getElementById(id)?.remove();
    root?.removeAttribute(id);
    return;
  }

  // BetterSEQTA+ identifies the app by its title and copyright comment.
  if (!root || !document.head || !document.title.includes("SEQTA Learn")) return;
  const hasCopyright = (node) => node.nodeType === Node.COMMENT_NODE &&
    node.data.includes("Copyright (c) SEQTA Software");
  if (![...document.childNodes, ...root.childNodes, ...document.head.childNodes].some(hasCopyright)) return;
  if (document.getElementById(id)) return;

  const style = document.createElement("style");
  style.id = id;
  style.textContent = css;
  document.head.appendChild(style);
  root.setAttribute(id, "");
})
