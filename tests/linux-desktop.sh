#!/bin/sh
# Runs the tests that need a desktop on one of their own: a screen in memory, and a sound server
# whose speaker and microphone exist only there. The ones you use stay out of it.
# With arguments, runs that command there instead: tests/linux-desktop.sh tests/end-to-end.sh …
# Needs these packages: xvfb openbox xterm pulseaudio pulseaudio-utils
# SOUND=pipewire takes PipeWire, as Ubuntu itself does since 22.10. Then instead of pulseaudio:
# pipewire pipewire-alsa pipewire-pulse wireplumber dbus-daemon
set -eu
cd "$(dirname "$0")/.."
[ $# -gt 0 ] || set -- "$(cargo test --locked --no-run --message-format=json | sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' | tail -1)" --ignored --test-threads=1 desktop_

work=$(mktemp -d)
sound= screen= windows=
trap 'kill $windows $sound $screen 2>/dev/null || true; rm -rf "$work"' EXIT
mkdir "$work/home"
export HOME="$work/home" XDG_CONFIG_HOME="$work/settings" XDG_RUNTIME_DIR="$work" XDG_SESSION_TYPE=x11 LC_ALL=C.UTF-8
unset WAYLAND_DISPLAY PULSE_SERVER DBUS_SESSION_BUS_ADDRESS XAUTHORITY 2>/dev/null || true

Xvfb -displayfd 3 -nolisten tcp 3>"$work/display" >"$work/xvfb.log" 2>&1 &
screen=$!
if [ "${SOUND:-pulseaudio}" = pipewire ]; then
    export DBUS_SESSION_BUS_ADDRESS="unix:path=$work/bus" PULSE_SERVER="unix:$work/pulse/native"
    dbus-daemon --session --nofork --address="$DBUS_SESSION_BUS_ADDRESS" >"$work/sound.log" 2>&1 &
    sound=$!
    for part in pipewire wireplumber pipewire-pulse; do
        [ $part = pipewire ] || until [ -S "$work/pipewire-0" ]; do sleep 0.1; done
        $part >>"$work/sound.log" 2>&1 &
        sound="$! $sound"
    done
else
    export PULSE_SERVER="unix:$work/pulse.sock"
    pulseaudio -n --daemonize=no --exit-idle-time=-1 --log-target=file:"$work/sound.log" \
        -L "module-native-protocol-unix socket=$work/pulse.sock" &
    sound=$!
fi
until [ -s "$work/display" ] && pactl info >/dev/null 2>&1; do sleep 0.1; done
pactl load-module module-null-sink sink_name=speaker sink_properties=device.description=Speaker >/dev/null
pactl load-module module-null-sink sink_name=voice >/dev/null
pactl load-module module-remap-source source_name=whisp_mic master=voice.monitor source_properties=device.description=Microphone >/dev/null
DISPLAY=":$(cat "$work/display")"
export DISPLAY
# A window that opens before openbox is ready never comes to the front.
openbox --startup "touch $work/ready" >"$work/windows.log" 2>&1 &
windows=$!
until [ -e "$work/ready" ]; do sleep 0.1; done
pactl set-default-sink speaker
pactl set-default-source whisp_mic

"$@"
