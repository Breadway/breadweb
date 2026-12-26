// Catches passkey requests for the password add-on, which answers them from
// the vault through Chromium's virtual authenticator.
(() => {
  "use strict";
  if (window.top !== window) return;
  const send = window.breadwebPasskey;
  try { delete window.breadwebPasskey; } catch (e) {}
  if (window.breadwebPasskey === send) window.breadwebPasskey = undefined;
  if (!send) return;
  const TOKEN = "__BREADWEB_TOKEN__";
  // The WebAuthn classes are installed a little later, but the container is here.
  const credentials = window.navigator && window.navigator.credentials;
  const proto = credentials && Object.getPrototypeOf(credentials);
  if (!proto) return;
  const origCreate = proto.create;
  const origGet = proto.get;
  let next = 0;
  const waiting = new Map();
  const asBytes = (v) => {
    if (!v) return null;
    if (v instanceof ArrayBuffer) return new Uint8Array(v);
    return new Uint8Array(v.buffer, v.byteOffset, v.byteLength);
  };
  const b64 = (v) => {
    const u = asBytes(v);
    if (!u) return "";
    let s = "";
    for (let i = 0; i < u.length; i++) s += String.fromCharCode(u[i]);
    return btoa(s).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  };
  const ask = (kind, options) => new Promise((resolve, reject) => {
    const id = "p" + (++next);
    const pk = options.publicKey || {};
    const rp = pk.rp || {};
    const user = pk.user || {};
    const payload = {
      kind, id,
      rpId: rp.id || location.hostname,
      rpName: rp.name || rp.id || "",
      userName: user.name || "",
      userDisplayName: user.displayName || user.name || "",
      userHandle: b64(user.id),
      allow: Array.isArray(pk.allowCredentials)
        ? pk.allowCredentials.map((c) => ({ id: b64(c.id), type: c.type }))
        : [],
    };
    waiting.set(id, { kind, options, resolve, reject });
    try { send("request", JSON.stringify(payload)); }
    catch (e) { waiting.delete(id); reject(e); }
  });
  proto.create = function (options) {
    if (options && options.publicKey) return ask("create", options);
    return origCreate.call(this, options);
  };
  proto.get = function (options) {
    if (options && options.publicKey && (options.mediation || "optional") !== "conditional") {
      return ask("get", options);
    }
    return origGet.call(this, options);
  };
  const reply = (token, msg) => {
    if (token !== TOKEN) return;
    const p = waiting.get(msg.id);
    if (!p) return;
    if (msg.action === "go") {
      const call = p.kind === "create" ? origCreate : origGet;
      let result;
      try { result = call.call(navigator.credentials, p.options); }
      catch (e) {
        waiting.delete(msg.id);
        try { send("done", JSON.stringify({ id: msg.id, ok: false, error: (e && e.name) || "Error" })); } catch (_) {}
        p.reject(e);
        return;
      }
      Promise.resolve(result).then((credential) => {
        waiting.delete(msg.id);
        try { send("done", JSON.stringify({ id: msg.id, ok: true })); } catch (_) {}
        p.resolve(credential);
      }, (error) => {
        waiting.delete(msg.id);
        try { send("done", JSON.stringify({ id: msg.id, ok: false, error: (error && error.name) || "NotAllowedError" })); } catch (_) {}
        p.reject(error);
      });
    } else {
      waiting.delete(msg.id);
      p.reject(new DOMException(msg.message || "The passkey request was cancelled", msg.name || "NotAllowedError"));
    }
  };
  try {
    Object.defineProperty(window, "__breadwebPasskey", { configurable: true, value: reply });
  } catch (e) {
    window.__breadwebPasskey = reply;
  }
  const patchClass = () => {
    const cls = window.PublicKeyCredential;
    if (!cls) return false;
    try {
      Object.defineProperty(cls, "isUserVerifyingPlatformAuthenticatorAvailable", {
        configurable: true,
        value: () => Promise.resolve(true),
      });
      Object.defineProperty(cls, "isConditionalMediationAvailable", {
        configurable: true,
        value: () => Promise.resolve(false),
      });
    } catch (e) {}
    return true;
  };
  if (!patchClass()) {
    const timer = setInterval(() => { if (patchClass()) clearInterval(timer); }, 5);
    document.addEventListener("DOMContentLoaded", () => { patchClass(); clearInterval(timer); }, { once: true });
  }
  send("ready", JSON.stringify({ token: TOKEN }));
})();
