// Tells breadweb what was typed into a login form when it is sent. `report`
// is only ever held here, so the page cannot call it.
(() => {
  "use strict";
  const report = window.breadwebReport;
  try { delete window.breadwebReport; } catch (e) {}
  if (window.breadwebReport === report) window.breadwebReport = undefined;
  const listen = window.addEventListener.bind(window);
  let last = "";
  const look = () => {
    const all = [...document.querySelectorAll("input")];
    const secrets = all.filter((e) => e.type === "password" && e.value && e.getClientRects().length);
    if (!secrets.length) return;
    // Where a password is changed, the new one comes last.
    const secret = secrets.find((e) => e.autocomplete === "new-password") || secrets[secrets.length - 1];
    const before = all.filter((e) => ["text", "email", "tel"].includes(e.type) && e.value &&
      e.form === secret.form && e.compareDocumentPosition(secret) & Node.DOCUMENT_POSITION_FOLLOWING);
    const likely = before.filter((e) => /user|email|login|account/i.test(`${e.autocomplete} ${e.name} ${e.id} ${e.type}`));
    const name = (likely.pop() || before.pop())?.value || "";
    const now = `${name}\n${secret.value}`;
    if (now === last) return;
    last = now;
    report(name, secret.value);
  };
  listen("submit", (e) => e.isTrusted && look(), true);
  listen("keydown", (e) => e.isTrusted && e.key === "Enter" && e.target instanceof HTMLInputElement && look(), true);
  listen("click", (e) => e.isTrusted && e.target instanceof Element &&
    e.target.closest("button, input[type=submit], input[type=button], [role=button]") && look(), true);
})();
