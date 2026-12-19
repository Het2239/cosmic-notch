#!/usr/bin/env bash
# Start cosmic-notch automatically when you log in.
#
#   scripts/autostart.sh [install]  build a release, install it to ~/.local/bin,
#                                   add the login entry, start it if not running
#   scripts/autostart.sh restart    switch the running notch to the installed build
#   scripts/autostart.sh start | stop | status
#   scripts/autostart.sh uninstall  remove the login entry and installed files
#
# Only one notch runs at a time: it registers org.cosmicnotch.Notch on
# D-Bus, and a second launch hands over to the running one and exits.
set -euo pipefail

cd "$(dirname "$0")/.."
BIN_DIR="$HOME/.local/bin"
BIN="$BIN_DIR/cosmic-notch"
LAUNCHER="$BIN_DIR/cosmic-notch-session"
AUTOSTART="${XDG_CONFIG_HOME:-$HOME/.config}/autostart/cosmic-notch.desktop"
LOG="${XDG_STATE_HOME:-$HOME/.local/state}/cosmic-notch/notch.log"
APP_ID="${COSMIC_NOTCH_APP_ID:-org.cosmicnotch.Notch}"  # the notch reads the same variable

running() {
    gdbus call --session --dest org.freedesktop.DBus --object-path /org/freedesktop/DBus \
        --method org.freedesktop.DBus.NameHasOwner "$APP_ID" 2>/dev/null | grep -q true
}

# Copies $1 to $2 through a temporary file, so a running copy keeps working.
put() {
    install -Dm755 "$1" "$2.new"
    mv -f "$2.new" "$2"
}

start() {
    if running; then
        echo "The notch is already running."
        return
    fi
    setsid -f "$LAUNCHER" </dev/null >/dev/null 2>&1
    for _ in $(seq 1 30); do
        running && { echo "Started the notch."; return; }
        sleep 0.2
    done
    echo "The notch didn't start; see $LOG" >&2
    return 1
}

stop() {
    if ! running; then
        echo "The notch isn't running."
        return
    fi
    "$BIN" quit 2>/dev/null || ./target/release/cosmic-notch quit
    for _ in $(seq 1 50); do
        running || { echo "Stopped the notch."; return; }
        sleep 0.1
    done
    echo "The notch didn't stop." >&2
    return 1
}

case "${1:-install}" in
install)
    cargo build --release
    put target/release/cosmic-notch "$BIN"
    put scripts/cosmic-notch-session "$LAUNCHER"
    mkdir -p "$(dirname "$AUTOSTART")"
    cat >"$AUTOSTART" <<EOF
[Desktop Entry]
Type=Application
Name=Cosmic Notch
Comment=The notch at the top of the screen
Exec=$LAUNCHER
Terminal=false
NoDisplay=true
X-GNOME-Autostart-enabled=true
EOF
    echo "Installed $BIN"
    echo "It starts when you log in ($AUTOSTART)."
    if running; then
        echo "A notch is running already; 'scripts/autostart.sh restart' switches it to this build."
    else
        start
    fi
    ;;
start) start ;;
stop) stop ;;
restart)
    stop
    start
    ;;
status)
    if running; then echo "Running."; else echo "Not running."; fi
    if [ -f "$AUTOSTART" ]; then echo "Starts at login ($AUTOSTART)."; else echo "Doesn't start at login."; fi
    if [ -x "$BIN" ]; then echo "Installed: $BIN ($(date -r "$BIN" '+%F %T'))"; fi
    if [ -f "$LOG" ]; then echo "Log: $LOG"; fi
    ;;
uninstall)
    rm -f "$AUTOSTART" "$LAUNCHER"
    echo "Removed the login entry."
    if running; then
        echo "The notch is still running; 'scripts/autostart.sh stop' closes it. $BIN is kept until then."
    else
        rm -f "$BIN"
        echo "Removed $BIN"
    fi
    ;;
*)
    sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'
    exit 2
    ;;
esac
