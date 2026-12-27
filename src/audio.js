//! Reports whether this tab is making sound, so the sidebar can show it.
(function () {
  var last = null;
  function active() {
    var media = document.querySelectorAll("video, audio");
    for (var i = 0; i < media.length; i++) {
      var m = media[i];
      if (!m.paused && !m.ended && m.readyState > 2 && !m.muted && m.volume > 0) {
        return true;
      }
    }
    return false;
  }
  function report() {
    var on = active();
    if (on !== last) {
      last = on;
      try {
        if (typeof window.breadwebAudio === "function") {
          window.breadwebAudio(on ? "1" : "0");
        }
      } catch (e) {}
    }
  }
  var events = ["play", "playing", "pause", "ended", "volumechange", "emptied", "loadedmetadata"];
  for (var i = 0; i < events.length; i++) {
    try { document.addEventListener(events[i], report, true); } catch (e) {}
  }
  setInterval(report, 400);
  report();
})();
