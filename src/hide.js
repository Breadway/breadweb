// Asks which parts of the page are ads, by their classes and ids, so that the
// boxes they leave behind can be hidden.
(() => {
  "use strict";
  const send = window.breadwebHide;
  try { delete window.breadwebHide; } catch (e) {}
  if (!send || !/^https?:$/.test(location.protocol)) return;
  const seen = new Set();
  let fresh = [];
  let first = true;
  let waiting = false;
  const note = (name) => {
    if (seen.size < 20000 && !seen.has(name)) {
      seen.add(name);
      fresh.push(name);
    }
  };
  const look = (element) => {
    if (element.id) note("#" + element.id);
    for (const name of element.classList || []) note("." + name);
  };
  const tell = () => {
    waiting = false;
    if (!first && !fresh.length) return;
    const names = fresh.splice(0, 2000);
    try { send(first ? "first" : "more", JSON.stringify(names)); } catch (e) {}
    first = false;
    if (fresh.length) soon();
  };
  const soon = () => {
    if (waiting) return;
    waiting = true;
    setTimeout(tell, 100);
  };
  const start = () => {
    document.querySelectorAll("[id],[class]").forEach(look);
    tell();
    new MutationObserver((changes) => {
      for (const change of changes) {
        if (change.type === "attributes") look(change.target);
        for (const node of change.addedNodes) {
          if (node.nodeType !== 1) continue;
          look(node);
          node.querySelectorAll("[id],[class]").forEach(look);
        }
      }
      if (fresh.length) soon();
    }).observe(document, {
      subtree: true, childList: true, attributes: true, attributeFilter: ["class", "id"],
    });
  };
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", start, { once: true });
  } else {
    start();
  }
})();
