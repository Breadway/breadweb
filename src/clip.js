// Copies the selection, or cuts it, and tells breadweb through `send`.
// `insert` puts text into whatever field has the keyboard.
(() => {
  "use strict";
  const send = window.breadwebClip;
  try { delete window.breadwebClip; } catch (e) {}
  if (window.breadwebClip === send) window.breadwebClip = undefined;

  const field = (e) => e && (e.tagName === "INPUT" || e.tagName === "TEXTAREA") &&
    !e.disabled && !e.readOnly &&
    !["checkbox", "radio", "button", "submit", "reset", "file", "hidden", "image"].includes(e.type);

  const selection = () => {
    const e = document.activeElement;
    if (field(e)) {
      if (e.type === "password") return "";
      try { return e.value.slice(e.selectionStart ?? 0, e.selectionEnd ?? 0); } catch (err) { return ""; }
    }
    const s = window.getSelection();
    return s ? s.toString() : "";
  };

  const remove = (e) => {
    if (field(e)) {
      if (e.type === "password") return;
      const start = e.selectionStart ?? 0;
      const end = e.selectionEnd ?? start;
      if (start === end) return;
      const proto = e.tagName === "INPUT" ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype;
      Object.getOwnPropertyDescriptor(proto, "value").set.call(e, e.value.slice(0, start) + e.value.slice(end));
      e.setSelectionRange(start, start);
      e.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "deleteByCut" }));
    } else if (e && e.isContentEditable) {
      const s = window.getSelection();
      if (!s || s.isCollapsed) return;
      s.deleteFromDocument();
      e.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "deleteByCut" }));
    }
  };

  Object.defineProperty(window, "__breadwebClip", {
    configurable: true,
    value: (cut) => {
      const text = selection();
      send(cut ? "cut" : "copy", text);
      if (cut) remove(document.activeElement);
    },
  });

  Object.defineProperty(window, "__breadwebInsert", {
    configurable: true,
    value: (text) => {
      const e = document.activeElement;
      if (!text || !(field(e) || (e && e.isContentEditable))) return;
      e.focus();
      const multiline = e.tagName === "TEXTAREA" || e.isContentEditable;
      const value = multiline ? text : text.replace(/\r?\n/g, " ");
      try {
        if (document.execCommand("insertText", false, value)) return;
      } catch (err) {}
      if (!field(e)) return;
      const start = e.selectionStart ?? e.value.length;
      const end = e.selectionEnd ?? start;
      const proto = e.tagName === "INPUT" ? HTMLInputElement.prototype : HTMLTextAreaElement.prototype;
      Object.getOwnPropertyDescriptor(proto, "value").set.call(e, e.value.slice(0, start) + value + e.value.slice(end));
      e.setSelectionRange(start + value.length, start + value.length);
      e.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "insertText", data: value }));
    },
  });
})();
