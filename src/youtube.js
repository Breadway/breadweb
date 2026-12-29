//! YouTube ad skipping and SponsorBlock, running inside the page's main frame.
(function () {
  var host = location.hostname;
  if (!/(^|\.)youtube(-nocookie)?\.com$/.test(host)) {
    return;
  }

  var BLOCK_ADS = __BREADWEB_ADS__;
  var sponsorEnabled = __BREADWEB_SPONSOR__;

  // The player is told which ads to show along with the video. Taking them out
  // before it reads that means there is nothing to skip.
  var AD_KEYS = ["adPlacements", "adSlots", "playerAds", "adBreakHeartbeatParams"];
  function prune(value) {
    if (!value || typeof value !== "object") return value;
    var all = Array.isArray(value) ? value : [value];
    all.forEach(function (one) {
      if (!one || typeof one !== "object") return;
      [one, one.playerResponse].forEach(function (told) {
        if (!told || typeof told !== "object") return;
        AD_KEYS.forEach(function (key) {
          if (key in told) delete told[key];
        });
      });
    });
    return value;
  }
  if (BLOCK_ADS) {
    ["ytInitialPlayerResponse", "playerResponse"].forEach(function (name) {
      var held;
      try {
        Object.defineProperty(window, name, {
          configurable: true,
          get: function () { return held; },
          set: function (value) { held = prune(value); }
        });
      } catch (e) {}
    });
    var parse = JSON.parse;
    JSON.parse = function () { return prune(parse.apply(this, arguments)); };
    var json = Response.prototype.json;
    Response.prototype.json = function () { return json.apply(this, arguments).then(prune); };
  }

  var LABELS = {
    sponsor: "Skipped sponsor",
    selfpromo: "Skipped self-promotion",
    interaction: "Skipped interaction reminder",
    intro: "Skipped intro",
    outro: "Skipped outro",
    music_offtopic: "Skipped non-music section",
    preview: "Skipped preview",
    filler: "Skipped filler",
    poi_highlight: "Highlight"
  };

  // Hide advertising slots and overlays once the document exists. This runs
  // before the page has a document element, so it has to wait.
  var style = null;
  function installStyle() {
    if (!BLOCK_ADS || style || !document.documentElement) return;
    var root = document.head || document.documentElement;
    if (!root) return;
    style = document.createElement("style");
    style.id = "breadweb-yt-clean";
    style.textContent = [
      ".video-ads .ytp-ad-module, .ytp-ad-overlay-container, .ytp-ad-image-overlay,",
      ".ytp-ad-player-overlay-layout, #player-ads, #masthead-ad,",
      "ytd-ad-slot-renderer, ytd-in-feed-ad-layout-renderer, ytd-banner-promo-renderer,",
      "ytd-statement-banner-renderer, ytd-companion-slot-renderer,",
      "ytd-action-companion-ad-renderer, ytd-promoted-sparkles-web-renderer,",
      "ytd-promoted-video-renderer, ytd-display-ad-renderer, ytd-merch-shelf-renderer,",
      "ytd-rich-item-renderer:has(.badge-style-type-ad),",
      "ytd-rich-item-renderer:has(ytd-ad-slot-renderer),",
      "ytd-rich-item-renderer:has(ytd-in-feed-ad-layout-renderer),",
      "ytd-video-renderer:has(.badge-style-type-ad),",
      "ytd-compact-video-renderer:has(.badge-style-type-ad),",
      "ytd-comment-thread-renderer:has(.badge-style-type-ad) {",
      "  display: none !important;",
      "}"
    ].join("\n");
    try { root.appendChild(style); } catch (e) {}
  }

  function isVisible(e) {
    if (!e) return false;
    var r = e.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  }

  function clickThis(b) {
    if (!b) return false;
    if (b.disabled || b.getAttribute("aria-disabled") === "true") return false;
    try { b.click(); return true; } catch (e) { return false; }
  }
  function clickAdButton() {
    if (!document.documentElement) return;
    var selectors = [
      ".ytp-ad-skip-button",
      ".ytp-ad-skip-button-modern",
      ".ytp-ad-skip-button-slot button",
      ".ytp-skip-ad-button",
      ".ytp-ad-survey-submit-button",
      ".ytp-ad-overlay-close-button",
      ".ytp-ad-overlay-close-container button"
    ];
    var any = false;
    for (var i = 0; i < selectors.length; i++) {
      var nodes = document.querySelectorAll(selectors[i]);
      for (var j = 0; j < nodes.length; j++) {
        var b = nodes[j];
        if (isVisible(b)) { clickThis(b); any = true; }
      }
    }
    if (any) return;
    // YouTube changes the classes of its Skip button. Match anything in the
    // player that is visibly labelled Skip.
    var player = document.querySelector("#movie_player") || document;
    var buttons = player.querySelectorAll('button, [role="button"]');
    for (var k = 0; k < buttons.length; k++) {
      var el = buttons[k];
      var label = ((el.getAttribute("aria-label") || "") + " " + (el.textContent || "")).trim().toLowerCase();
      if (label.length < 32 && /(^|\s)skip(\s|$)/.test(label) && isVisible(el)) {
        clickThis(el);
      }
    }
  }

  var adWasShowing = false;
  var savedRate = null;
  function restorePlayer() {
    var videos = document.querySelectorAll("#movie_player video, video.html5-main-video");
    for (var i = 0; i < videos.length; i++) {
      var v = videos[i];
      if (savedRate !== null) { try { v.playbackRate = savedRate; } catch (e) {} }
    }
    savedRate = null;
  }
  function adShowing() {
    if (document.querySelector(".ad-showing, .ytp-ad-player-overlay, .ytp-ad-player-overlay-layout, .ytp-ad-skip-button, .ytp-ad-skip-button-modern, .ytp-skip-ad-button, .ytp-ad-skip-button-slot, .ytp-ad-preview-container, .ytp-ad-duration-remaining, .ytp-ad-simple-ad-badge")) {
      return true;
    }
    var player = document.querySelector("#movie_player");
    if (!player) return false;
    if (player.classList.contains("ad-showing") || player.classList.contains("ad-interrupting")) {
      return true;
    }
    try {
      if (typeof player.getAdState === "function" && player.getAdState() > 0) return true;
    } catch (e) {}
    return false;
  }
  function skipAds() {
    if (!document.documentElement) return;
    var showing = adShowing();
    if (!showing) {
      if (adWasShowing) restorePlayer();
      adWasShowing = false;
      return;
    }
    if (!adWasShowing) {
      adWasShowing = true;
    }
    clickAdButton();
    var player = document.querySelector("#movie_player") || document;
    var videos = player.querySelectorAll("video");
    for (var i = 0; i < videos.length; i++) {
      var v = videos[i];
      if (savedRate === null) savedRate = v.playbackRate;
      try { v.playbackRate = 16; } catch (e) {}
      if (!isFinite(v.duration) || v.duration <= 0) continue;
      // Ads can be unskippable. Jump near the end and let 16x finish it so
      // YouTube sees a natural ending instead of sticking on the last frame.
      try {
        if (v.currentTime < v.duration - 0.3) {
          v.currentTime = Math.max(0, v.duration - 0.3);
        } else if (v.currentTime >= v.duration - 0.05) {
          v.currentTime = Math.max(0, v.duration - 0.3);
        }
      } catch (e) {}
      try { v.play(); } catch (e) {}
    }
  }

  var segments = new Map();
  var asked = new Set();
  var lastVideo = null;
  var lastSkip = { key: "", at: 0 };
  var lastNav = 0;

  function videoId() {
    var u = location;
    var path = u.pathname || "";
    var m = path.match(/^\/(?:shorts|embed|live)\/([A-Za-z0-9_-]{11})/);
    if (m) return m[1];
    var p = new URLSearchParams(u.search || "");
    var v = p.get("v");
    if (v && /^[A-Za-z0-9_-]{11}$/.test(v)) return v;
    return null;
  }

  function toast(text) {
    var old = document.getElementById("breadweb-sponsor-toast");
    if (old) old.remove();
    var el = document.createElement("div");
    el.id = "breadweb-sponsor-toast";
    el.textContent = text;
    el.style.cssText = [
      "position:fixed", "right:20px", "bottom:20px", "z-index:2147483647",
      "background:rgba(20,20,20,.92)", "color:#f2f2f2", "font:13px/1.4 sans-serif",
      "padding:9px 13px", "border-radius:9px", "box-shadow:0 4px 16px rgba(0,0,0,.35)",
      "pointer-events:none", "transition:opacity .3s"
    ].join(";");
    document.documentElement.appendChild(el);
    setTimeout(function () { el.style.opacity = "0"; }, 1600);
    setTimeout(function () { el.remove(); }, 2000);
  }

  var attempts = new Map();
  var mutedBySegment = false;
  var savedMuted = false;
  var lastMuteKey = "";

  function playerVideo() {
    return document.querySelector("video.html5-main-video") || document.querySelector("video");
  }

  function restoreSegmentMute(video) {
    if (!mutedBySegment) return;
    if (video) {
      try { video.muted = savedMuted; } catch (e) {}
    }
    mutedBySegment = false;
  }

  function activeSegments(id) {
    if (!id || !sponsorEnabled) return [];
    if (!segments.has(id)) {
      if (!asked.has(id) && (attempts.get(id) || 0) < 3 && typeof window.breadwebSponsorRequest === "function") {
        asked.add(id);
        attempts.set(id, (attempts.get(id) || 0) + 1);
        try { window.breadwebSponsorRequest(id); } catch (e) {}
        // A failed lookup gets no reply, so let a later tick try again.
        setTimeout(function () { asked.delete(id); }, 15000);
      }
      return [];
    }
    return segments.get(id) || [];
  }

  window.__breadwebSponsor = function (id, list) {
    if (!id) return;
    segments.set(id, Array.isArray(list) ? list : []);
    checkSegments();
  };

  window.__breadwebSponsorEnabled = function (on) {
    sponsorEnabled = !!on;
    if (!sponsorEnabled) {
      segments.clear();
      asked.clear();
      restoreSegmentMute(playerVideo());
      if (!BLOCK_ADS) stopTimers();
    } else {
      asked.clear();
      attempts.clear();
      startTimers();
    }
    tick();
  };

  function checkSegments() {
    var id = videoId();
    if (!id) return;
    lastVideo = id;
    var list = activeSegments(id);
    var video = playerVideo();
    if (!list.length) {
      restoreSegmentMute(video);
      lastMuteKey = "";
      return;
    }
    if (document.querySelector(".ad-showing")) return;
    if (!video || video.readyState < 1 || !isFinite(video.currentTime)) return;
    var t = video.currentTime;
    var now = Date.now();
    var muting = null;
    for (var i = 0; i < list.length; i++) {
      var seg = list[i];
      if (!seg || seg.category === "poi_highlight" || typeof seg.start !== "number" || typeof seg.end !== "number") continue;
      if (seg.actionType && seg.actionType !== "skip" && seg.actionType !== "mute") continue;
      if (t < seg.start || t >= seg.end - 0.08) continue;
      var key = id + ":" + (seg.UUID || seg.category + "@" + seg.start);
      if (seg.actionType === "mute") {
        muting = { key: key, seg: seg };
      } else {
        restoreSegmentMute(video);
        lastMuteKey = "";
        if (lastSkip.key === key && now - lastSkip.at < 1200) return;
        lastSkip = { key: key, at: now };
        try {
          video.currentTime = Math.min(seg.end + 0.02, isFinite(video.duration) && video.duration > 0 ? video.duration : seg.end + 0.02);
        } catch (e) {}
        toast(LABELS[seg.category] || "Skipped segment");
        return;
      }
    }
    if (muting) {
      if (!mutedBySegment) {
        savedMuted = video.muted;
        mutedBySegment = true;
      }
      try { video.muted = true; } catch (e) {}
      if (lastMuteKey !== muting.key) {
        lastMuteKey = muting.key;
        toast(LABELS[muting.seg.category] || "Muted segment");
      }
    } else {
      restoreSegmentMute(video);
      lastMuteKey = "";
    }
  }

  var pending = null;
  var observed = false;
  function tick() {
    pending = null;
    if (!BLOCK_ADS && !sponsorEnabled) return;
    installStyle();
    if (BLOCK_ADS) {
      try { skipAds(); } catch (e) {}
    }
    // Only do SponsorBlock work on watch, shorts, embed or music pages.
    if (/(^|\.)youtube(-nocookie)?\.com$/.test(location.hostname)) {
      try { checkSegments(); } catch (e) {}
    }
  }
  function schedule() {
    if (pending !== null) return;
    pending = setTimeout(tick, 160);
  }

  var observer = null;
  function observe() {
    if (observed || !document.documentElement) return;
    try {
      observer = new MutationObserver(schedule);
      observer.observe(document.documentElement, {
        childList: true,
        subtree: true,
        attributes: true,
        attributeFilter: ["class", "aria-hidden"]
      });
      observed = true;
    } catch (e) {}
  }

  function ready() {
    installStyle();
    observe();
    tick();
  }

  window.addEventListener("yt-navigate-finish", function () { lastSkip = { key: "", at: 0 }; setTimeout(tick, 200); }, true);
  window.addEventListener("yt-page-data-updated", schedule, true);
  window.addEventListener("popstate", schedule, true);
  try {
    document.addEventListener("play", schedule, true);
    document.addEventListener("loadedmetadata", schedule, true);
    document.addEventListener("timeupdate", schedule, true);
  } catch (e) {}
  // Run early and keep checking only while an add-on needs it. YouTube is a
  // single page app and changes its player DOM long after DOMContentLoaded.
  var timer = null;
  function startTimers() {
    if (timer !== null || !(BLOCK_ADS || sponsorEnabled)) return;
    ready();
    timer = setInterval(tick, 500);
  }
  function stopTimers() {
    if (timer !== null) {
      clearInterval(timer);
      timer = null;
    }
    if (pending !== null) {
      clearTimeout(pending);
      pending = null;
    }
    if (observer !== null) {
      try { observer.disconnect(); } catch (e) {}
      observer = null;
      observed = false;
    }
  }
  window.__breadwebSponsorStart = startTimers;
  if (document.readyState === "loading") {
    try { document.addEventListener("DOMContentLoaded", startTimers); } catch (e) {}
  } else {
    startTimers();
  }
  setTimeout(startTimers, 200);
})();
