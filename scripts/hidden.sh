#!/usr/bin/env bash
# Runs a command inside a hidden Sway on the real GPU, away from the live
# desktop, with an empty home folder and its own D-Bus.
# Usage: scripts/hidden.sh COMMAND [ARGS...]
set -euo pipefail
# Socket paths have a length limit, so keep this short.
run=$(mktemp -d /tmp/bw.XXXX)
mkdir -m700 "$run/r" "$run/home"
sway=
test_session=

stop_session() {
    local session=$1 signal=$2 pid
    [ -n "$session" ] || return 0
    # The vault starts a separate process group, but stays in this session.
    while read -r pid; do
        [ -z "$pid" ] || kill -s "$signal" -- "$pid" 2>/dev/null || true
    done < <(ps -s "$session" -o pid= 2>/dev/null || true)
}

cleanup() {
    stop_session "$test_session" TERM
    stop_session "$sway" TERM
    if [ -n "$test_session" ] || [ -n "$sway" ]; then
        sleep 0.2
        stop_session "$test_session" KILL
        stop_session "$sway" KILL
    fi
    wait 2>/dev/null || true
    rm -rf "$run" 2>/dev/null || { sleep 1; rm -rf "$run"; }
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

unset WAYLAND_DISPLAY DISPLAY SWAYSOCK DBUS_SESSION_BUS_ADDRESS
unset HYPRLAND_INSTANCE_SIGNATURE HYPRLAND_CMD KNEAD_SOCKET
unset XDG_CONFIG_HOME XDG_CACHE_HOME XDG_DATA_HOME XDG_STATE_HOME
export HOME=$run/home XDG_RUNTIME_DIR=$run/r BREADWEB_PROFILE=$run/home/profile

# Xwayland stays off: it would share /tmp/.X11-unix with the live session.
cat > "$run/sway" <<'CONF'
xwayland disable
output HEADLESS-1 resolution 1920x1200
default_border none
CONF
WLR_BACKENDS=headless WLR_RENDERER=gles2 WLR_LIBINPUT_NO_DEVICES=1 \
    WLR_RENDER_DRM_DEVICE=${GPU:-/dev/dri/renderD128} \
    setsid sway -c "$run/sway" >"$run/sway.log" 2>&1 &
sway=$!
for _ in $(seq 100); do
    [ ! -S "$run/r/wayland-1" ] || break
    sleep 0.05
done
[ -S "$run/r/wayland-1" ] || { cat "$run/sway.log" >&2; exit 1; }
export WAYLAND_DISPLAY=wayland-1
SWAYSOCK=$(echo "$run"/r/sway-ipc.*.sock)
export SWAYSOCK
# With job control off, the background child is not already a group leader,
# so setsid can create the session without forking away from this PID.
setsid dbus-run-session -- "$@" <&0 &
test_session=$!
wait "$test_session"
