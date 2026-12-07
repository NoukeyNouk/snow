#!/bin/sh
set -eu
case ${1:-} in -h|--help) printf "%s\n" "Usage: scripts/restore-old.sh [--backup ID]" "Восстанавливает старый VPN из закрытого backup; автоматически вызывает sudo."; exit 0;; esac
# The rollback implementation is saved outside the checkout before cutover.
if [ "$(id -u)" -eq 0 ]; then
    exec /usr/bin/python3 -I /var/lib/snow-client-migration/restore.py restore "$@"
fi
exec sudo -- /usr/bin/python3 -I /var/lib/snow-client-migration/restore.py restore "$@"
