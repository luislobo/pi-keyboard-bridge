#!/bin/bash
set -euo pipefail
SOURCE=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
UI_ARGS=''
if [ "${1:-}" = '--headless' ]; then UI_ARGS='--no-ui'; elif [ $# -gt 0 ]; then SOURCE=$1; fi
DEST=/opt/pi-kvm
BACKUP=/var/backups/pi-kvm/$(date +%Y%m%d-%H%M%S)
mkdir -p "$BACKUP" "$DEST" /etc/pi-kvm
chmod 700 /etc/pi-kvm
install -d -m 700 /etc/pi-kvm/pairing
for original in /boot/config.txt /boot/cmdline.txt /boot/firmware/config.txt /boot/firmware/cmdline.txt /etc/rc.local; do
  if [ -f "$original" ]; then cp -a "$original" "$BACKUP/"; fi
done
if [ -d "$DEST/pi" ]; then cp -a "$DEST/pi" "$BACKUP/app"; fi
cp -a "$SOURCE/pi" "$DEST/"
chown -R root:root "$DEST"
chmod -R go-w "$DEST"
if [ ! -f /etc/pi-kvm/server.key ]; then
  openssl req -x509 -newkey rsa:2048 -nodes -sha256 -days 3650 \
    -keyout /etc/pi-kvm/server.key -out /etc/pi-kvm/server.crt \
    -subj '/CN=Personal Pi Keyboard Bridge'
fi
chmod 600 /etc/pi-kvm/server.key
if [ ! -f /etc/pi-kvm/config.json ]; then
  python3 - <<'PY'
import json, os, secrets
path='/etc/pi-kvm/config.json'
with open(path,'w') as f:
    json.dump(dict(token=secrets.token_hex(32),port=24850,cert='/etc/pi-kvm/server.crt',key='/etc/pi-kvm/server.key'),f)
os.chmod(path,0o600)
PY
fi
cat >/etc/systemd/system/pi-kvm-gadget.service <<'EOF'
[Unit]
Description=Pi keyboard and mouse USB gadget
After=systemd-modules-load.service
Before=pi-kvm.service
[Service]
Type=oneshot
ExecStart=/usr/bin/python3 /opt/pi-kvm/pi/gadget.py
RemainAfterExit=yes
[Install]
WantedBy=multi-user.target
EOF
cat >/etc/systemd/system/pi-kvm.service <<EOF
[Unit]
Description=Pi keyboard bridge and physical target selector
Wants=network-online.target pi-kvm-gadget.service
After=network-online.target pi-kvm-gadget.service rc-local.service
[Service]
Type=simple
ExecStart=/usr/bin/python3 /opt/pi-kvm/pi/bridge.py $UI_ARGS
Restart=on-failure
RestartSec=3
TimeoutStopSec=5
UMask=0077
NoNewPrivileges=yes
ProtectHome=yes
ProtectSystem=full
ReadWritePaths=/etc/pi-kvm/pairing
[Install]
WantedBy=multi-user.target
EOF
systemctl daemon-reload
systemctl enable pi-kvm-gadget.service pi-kvm.service
systemctl restart pi-kvm-gadget.service
systemctl restart pi-kvm.service
printf 'Installed; USB controller mode has NOT been changed. Backups: %s\n' "$BACKUP"
printf 'To pair a desktop, run sudo python3 /opt/pi-kvm/pi/pair.py\n'
