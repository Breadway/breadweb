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

  const active = () => {
    let e = document.activeElement;
    while (e && e.shadowRoot && e.shadowRoot.activeElement) e = e.shadowRoot.activeElement;
    return e;
  };

  const selection = () => {
    const e = active();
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
      if (cut) remove(active());
    },
  });

  // The Clipboard API, routed through breadweb because CEF's own does not
  // reach the desktop clipboard.
  let nextCall = 0;
  const calls = new Map();
  const call = (op, extra) => new Promise((resolve, reject) => {
    if (navigator.userActivation && !navigator.userActivation.isActive) {
      reject(new DOMException("Clipboard access needs a click or key press", "NotAllowedError"));
      return;
    }
    const id = "clip" + (++nextCall);
    calls.set(id, { resolve, reject });
    try {
      send("api", JSON.stringify(Object.assign({ op, id }, extra)));
    } catch (err) {
      calls.delete(id);
      reject(err);
    }
  });
  Object.defineProperty(window, "__breadwebClipReply", {
    configurable: true,
    value: (id, ok, text) => {
      const pending = calls.get(id);
      if (!pending) return;
      calls.delete(id);
      if (ok) pending.resolve(text || "");
      else pending.reject(new DOMException("Clipboard access was denied", "NotAllowedError"));
    },
  });
  const clip = navigator.clipboard;
  if (clip) {
    try { clip.writeText = (text) => call("write", { text: String(text) }); } catch (err) {}
    try { clip.readText = () => call("read", {}); } catch (err) {}
    try {
      clip.write = async (items) => {
        for (const item of items || []) {
          const types = item.types || [];
          if (types.includes("text/plain")) {
            const blob = await item.getType("text/plain");
            return call("write", { text: await blob.text() });
          }
          const image = types.find((type) => type.indexOf("image/") === 0);
          if (image) {
            const blob = await item.getType(image);
            const encoded = await new Promise((resolve, reject) => {
              const reader = new FileReader();
              reader.onload = () => resolve(String(reader.result).split(",")[1] || "");
              reader.onerror = () => reject(reader.error);
              reader.readAsDataURL(blob);
            });
            return call("write_image", { mime: image, encoded });
          }
        }
        throw new DOMException("Nothing to copy", "DataError");
      };
    } catch (err) {}
  }
  const realExec = Document.prototype.execCommand;
  Document.prototype.execCommand = function (command, ...rest) {
    if ((command === "copy" || command === "cut") &&
        (!navigator.userActivation || navigator.userActivation.isActive)) {
      const text = selection();
      if (text) {
        try { send("api", JSON.stringify({ op: "write", id: "", text })); } catch (err) {}
      }
      if (command === "cut") remove(active());
      return true;
    }
    return realExec.call(this, command, ...rest);
  };

  const fileFor = (mime) => {
    const ext = mime == "image/png" ? "png" : mime == "image/jpeg" ? "jpg" : mime.split("/")[1] || "png";
    return "pasted-image." + ext;
  };

  Object.defineProperty(window, "__breadwebPasteImage", {
    configurable: true,
    value: (mime, encoded) => {
      const binary = atob(encoded);
      const bytes = new Uint8Array(binary.length);
      for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
      const file = new File([bytes], fileFor(mime), { type: mime });
      const transfer = new DataTransfer();
      transfer.items.add(file);
      const target = active() || document.body || document.documentElement;
      if (!target) return;
      const event = new ClipboardEvent("paste", { clipboardData: transfer, bubbles: true, cancelable: true, composed: true });
      target.dispatchEvent(event);
      // Plain editors do not act on a paste event themselves.
      if (!event.defaultPrevented && target && target.isContentEditable) {
        const image = document.createElement("img");
        image.src = URL.createObjectURL(file);
        const range = window.getSelection && window.getSelection().rangeCount ? window.getSelection().getRangeAt(0) : null;
        if (range) {
          range.deleteContents();
          range.insertNode(image);
          range.setStartAfter(image);
          range.collapse(true);
        } else {
          target.appendChild(image);
        }
        target.dispatchEvent(new InputEvent("input", { bubbles: true, inputType: "insertFromPaste" }));
      }
    },
  });

  Object.defineProperty(window, "__breadwebInsert", {
    configurable: true,
    value: (text) => {
      const e = active();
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
