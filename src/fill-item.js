((origin, kind, parts) => {
  "use strict";
  if (location.origin !== origin) return;
  const names = kind === "card" ? {
    holder: ["cc-name", /card.?holder|name.?on.?card|cc.?name|card.?name/],
    number: ["cc-number", /card.?num|cc.?num|card.?no\b|pan\b/],
    month: ["cc-exp-month", /exp\w*.?(month|mm)|cc.?month|card.?month/],
    year: ["cc-exp-year", /exp\w*.?(year|yy)|cc.?year|card.?year/],
    cvv: ["cc-csc", /cvv|cvc|csc|security.?code/],
    expiry: ["cc-exp", /expir|exp.?date|cc.?exp|mm.?\/.?yy/],
  } : {
    first: ["given-name", /first.?name|given.?name|fname/],
    middle: ["additional-name", /middle.?name/],
    last: ["family-name", /last.?name|family.?name|surname|lname/],
    full: ["name", /full.?name|your.?name|^name\b/],
    email: ["email", /e.?mail/],
    phone: ["tel", /phone|mobile|\btel\b/],
    address1: ["address-line1", /address.?(line)?.?1|street|^address\b/],
    address2: ["address-line2", /address.?(line)?.?2|apartment|suite/],
    address3: ["address-line3", /address.?(line)?.?3/],
    city: ["address-level2", /city|town|suburb/],
    state: ["address-level1", /state|province|region/],
    postcode: ["postal-code", /post.?code|postal|zip/],
    country: ["country", /country/],
  };
  if (kind === "card") {
    const month = (parts.month || "").padStart(2, "0");
    if (parts.month && parts.year) parts.expiry = `${month}/${parts.year.slice(-2)}`;
  } else {
    parts.full = [parts.first, parts.middle, parts.last].filter(Boolean).join(" ");
  }
  const usable = (e) => {
    const box = e.getBoundingClientRect();
    const style = getComputedStyle(e);
    return !e.disabled && !e.readOnly && box.width > 8 && box.height > 8 &&
      style.visibility !== "hidden" && style.display !== "none" && Number(style.opacity) > 0.1;
  };
  const put = (e, text) => {
    if (e.tagName === "SELECT") {
      const same = (a) => a.trim().toLowerCase().replace(/^0+/, "") === text.toLowerCase().replace(/^0+/, "");
      const short = /^\d{4}$/.test(text) ? text.slice(-2) : null;
      const option = [...e.options].find((o) => same(o.value) || same(o.text) || (short && o.value === short));
      if (!option) return;
      e.value = option.value;
    } else {
      e.focus();
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(e, text);
    }
    e.dispatchEvent(new Event("input", { bubbles: true }));
    e.dispatchEvent(new Event("change", { bubbles: true }));
  };
  const kinds = ["text", "email", "tel", "number", "password", "month", ""];
  const left = new Set([...document.querySelectorAll("input,select")]
    .filter((e) => usable(e) && (e.tagName === "SELECT" || kinds.includes(e.getAttribute("type") || ""))));
  const complete = (e) => (e.autocomplete || "").toLowerCase().split(/\s+/).pop();
  const words = (e) => `${e.name} ${e.id} ${e.placeholder || ""} ${e.getAttribute("aria-label") || ""} ${[...(e.labels || [])].map((l) => l.textContent).join(" ")}`.trim().toLowerCase();
  // What the site says itself goes before what its names look like.
  for (const guess of [false, true]) {
    for (const [part, [said, like]] of Object.entries(names)) {
      if (!parts[part]) continue;
      const known = Object.values(names).map((n) => n[0]);
      const field = [...left].find((e) => guess ? !known.includes(complete(e)) && like.test(words(e)) : complete(e) === said);
      if (!field) continue;
      left.delete(field);
      let text = parts[part];
      if (part === "number") text = text.replace(/\D/g, "");
      if (part === "year" && field.maxLength === 2) text = text.slice(-2);
      if (part === "month") text = text.padStart(2, "0");
      put(field, text);
    }
  }
})
