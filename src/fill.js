((origin, user, password, code, fresh) => {
  "use strict";
  // The page may have changed since the login was chosen for it.
  if (location.origin !== origin) return;
  const usable = (e) => {
    const box = e.getBoundingClientRect();
    const style = getComputedStyle(e);
    return !e.disabled && !e.readOnly && box.width > 8 && box.height > 8 &&
      style.visibility !== "hidden" && style.display !== "none" && Number(style.opacity) > 0.1;
  };
  const put = (e, text) => {
    e.focus();
    // Frameworks replace the setter on the field itself.
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(e, text);
    e.dispatchEvent(new Event("input", { bubbles: true }));
    e.dispatchEvent(new Event("change", { bubbles: true }));
  };
  const fields = [...document.querySelectorAll("input")].filter(usable);
  if (fresh) {
    // A new password goes where one is chosen, and is often asked for twice.
    const all = fields.filter((e) => e.type === "password");
    const chosen = all.filter((e) => e.autocomplete === "new-password");
    let targets = chosen.length ? chosen : all.filter((e) => !e.value);
    // Or over one that was typed before, as the page is still the same.
    if (!targets.length) targets = all.slice(-1);
    for (const e of targets) put(e, password);
    password = "";
  }
  if (code) {
    const boxes = fields.filter((e) => e.maxLength === 1);
    const asks = (e) => /one-time-code/i.test(e.autocomplete) ||
      /(^|[^a-z0-9])(t?otp|2fa|mfa|tfa)|one-?_?time|verification|two-?_?factor|auth-?_?code/i.test(`${e.name} ${e.id}`);
    const kinds = ["text", "tel", "number", "password", ""];
    const field = fields.find((e) => kinds.includes(e.type) && asks(e));
    // Some sites have a box for each digit.
    if (boxes.length === code.length) boxes.forEach((e, i) => put(e, code[i]));
    else if (field) put(field, code);
    // What asks for a code only asks for that.
    if ((field || boxes.length === code.length) && !fields.some((e) => e.type === "password" && e !== field && !boxes.includes(e))) return;
  }
  const secrets = fields.filter((e) => e.type === "password" && (fresh || e.autocomplete !== "new-password"));
  const now = document.activeElement;
  const secret = secrets.find((e) => e === now) ||
    secrets.find((e) => now && e.form && e.form === now.form) || secrets[0];
  const names = fields.filter((e) => ["text", "email", "tel", ""].includes(e.type) &&
    (!secret || (e.form === secret.form && e.compareDocumentPosition(secret) & Node.DOCUMENT_POSITION_FOLLOWING)));
  const likely = (e) => /user|email|login|account/i.test(`${e.autocomplete} ${e.name} ${e.id} ${e.type}`);
  // Without a password field it is only a first step, and a guess would be rude.
  const name = secret ? names.findLast(likely) || names.at(-1) : names.find((e) => e === now) || names.find(likely);
  if (name && user) put(name, user);
  if (secret && password) put(secret, password);
})
