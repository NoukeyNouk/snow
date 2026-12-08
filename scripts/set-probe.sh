#!/bin/sh
# Temporary administrative switch; run from a host terminal, outside run-vpn.
set -eu
umask 077
test "$#" -le 1 || { echo 'Usage: set-probe.sh [off|on]' >&2; exit 2; }
case "${1:-off}" in
    off) disabled=1 ;;
    on) disabled=0 ;;
    *) echo 'Usage: set-probe.sh [off|on]' >&2; exit 2 ;;
esac
project_dir=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
sudo -v
cd "$project_dir"
cargo build --locked --release
temporary=$(mktemp)
trap 'rm -f -- "$temporary"' EXIT HUP INT TERM
printf '[Service]\nEnvironment=SNOW_CLIENT_DISABLE_PROBE=%s\n' "$disabled" > "$temporary"
sudo install -m755 target/release/snow-client /usr/local/lib/snow-client/snow-client
sudo install -m755 target/release/snow-client /usr/local/bin/snow-client
sudo install -d -m755 /etc/systemd/system/snow-clientd.service.d
sudo install -m644 "$temporary" /etc/systemd/system/snow-clientd.service.d/90-probe.conf
sudo systemctl daemon-reload
sudo systemctl restart snow-clientd.service
/usr/local/lib/snow-client/snow-client connect
