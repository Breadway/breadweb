// Tells breadweb where the page's icon is.
(() => {
  "use strict";
  const send = window.breadwebIcons;
  try { delete window.breadwebIcons; } catch (e) {}
  if (window.breadwebIcons === send) window.breadwebIcons = undefined;
  if (!send) return;
  const reported = new Set();
  const report = () => {
    const urls = [];
    for (const link of document.querySelectorAll(
      'link[rel~="icon" i], link[rel="apple-touch-icon"], link[rel="apple-touch-icon-precomposed"]'
    )) {
      if (!link.href) continue;
      try { urls.push(new URL(link.href, location.href).href); } catch (e) {}
    }
    try { urls.push(new URL("/favicon.ico", location.href).href); } catch (e) {}
    const fresh = urls.filter((url) => {
      if (reported.has(url)) return false;
      reported.add(url);
      return true;
    });
    if (fresh.length) {
      try { send("icons", JSON.stringify({ urls: fresh })); } catch (e) {}
    }
  };
  report();
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", report, { once: true });
  }
  window.addEventListener("load", report, { once: true });
})();
