# breadweb

The web browser for Bread OS.

**Status: early prototype.** It opens real sites, with tabs, spaces, logins and
screen sharing. Downloads, history and much else are still missing, and the
graphics process is not fully sandboxed yet, so keep important accounts out of
it. BOS ships Zen, and keeps it until breadweb can be trusted with logins, video
calls and streaming.

## Try it

```sh
scripts/build.sh
target/release/breadweb
```

The first build downloads CEF, about 170 MB. `scripts/hidden.sh scripts/smoke.py`
tests it with real keys and clicks, away from the desktop.

## Why

A browser that feels like part of the OS: it follows the same design and theme
as the other bread apps, and works with them. It should be fast and careful with
memory, but not minimal.

## Design

This is a proposal, and can still change.

- Rust and Slint, with web pages drawn by Chromium through CEF. It is its own
  app, made for Knead, and works in Hyprland too.
- It uses the shell's theme files, and colours that follow the wallpaper.
- Everything can be done from the keyboard. Knead keeps Super, and breadweb uses
  Ctrl and Alt.

The first thing to prove is that CEF pages run smoothly inside Slint, drawn on
the GPU. If they do not, the engine or the toolkit changes before anything else
is built.

### Spaces

Like Zen's workspaces. They are called spaces because Knead already has
workspaces, and the two are not connected.

- Each has an icon, pinned tabs and its own tabs
- A strip of icons in the sidebar switches between them, and + adds one
- A space can have its own logins. This is off by default

### Working with the rest of BOS

- Knead's search finds open tabs, bookmarks and history
- Knead's scenes reopen the browser in the right space
- The bar shows downloads and media
- The drop shelf takes links, images and files, and gives them back
- breadpad keeps a page or a selection as a note
- breadd can open spaces and hear about pages, if this is switched on

### Add-ons

breadweb has no ad blocker and stores no passwords. Add-ons do that, and each
can be left out. CEF cannot run Chrome extensions in pages drawn inside Slint,
so these are our own, and extensions from the Chrome store do not work.

**BetterSEQTA+** is an optional port of the upstream theme and soft sidebar
for SEQTA Learn. Enable it in Settings under Privacy. It follows the browser's
light or dark preference and adds timetable zoom and dim controls plus a button
that copies a rubric as a table. It does not include upstream plugins, cloud
sync, or the extension's settings popup yet.

- **Ad blocker**: uses Brave's `adblock` library, with the filter lists that
  uBlock Origin uses
- **Bitwarden**: a panel in Slint that opens at once and searches as you type,
  all from the keyboard. A small background program keeps the vault ready, so
  nothing waits for the network. It works with Bitwarden and Vaultwarden

### Memory

Tabs that are not in use are suspended. The aim is to use no more than Zen with
the same tabs open, and much less when they are idle.

### Safety

- Chromium's sandbox and site isolation stay on, even where they cost memory
- Passwords are filled only when asked for, only on the site they belong to, and
  never into a frame from another site
- The vault is encrypted on disk, and locks when the screen locks
- Private windows are never shared with breadd or any other app
- Engine security updates must reach users quickly and automatically before
  breadweb becomes the default browser
