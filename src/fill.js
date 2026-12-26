((origin, user, password) => {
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
  const secrets = fields.filter((e) => e.type === "password" && e.autocomplete !== "new-password");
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
