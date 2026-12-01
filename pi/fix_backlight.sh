#!/bin/bash
set -euo pipefail
BACKUP=/var/backups/pi-kvm/backlight-$(date +%Y%m%d-%H%M%S)
mkdir -p "$BACKUP"
cp -a /usr/local/bin/fbcp /etc/rc.local /home/pi/waveshare_fbcp/src/config/config.h "$BACKUP/"
python3 - <<'PY'
from pathlib import Path
p=Path('/home/pi/waveshare_fbcp/src/config/config.h')
s=p.read_text()
line='#define TURN_DISPLAY_OFF_AFTER_USECS_OF_INACTIVITY (1 * 60 * 1000000)'
if line not in s:raise SystemExit('Expected display timeout setting not found')
s=s.replace(line,'// Pi keyboard selector stays visible.\n// '+line)
p.write_text(s)
PY
cmake --build /home/pi/waveshare_fbcp/build -- -j1
test -x /home/pi/waveshare_fbcp/build/fbcp
systemctl stop pi-kvm.service
pkill -TERM -x fbcp || true
sleep 1
install -m 755 /home/pi/waveshare_fbcp/build/fbcp /usr/local/bin/fbcp
python3 - <<'PY'
from pathlib import Path
p=Path('/etc/rc.local')
s=p.read_text()
s='\n'.join(line for line in s.splitlines() if line.strip() not in ('fbcp&','fbcp &'))+'\n'
p.write_text(s)
PY
cat >/etc/systemd/system/pi-kvm-display.service <<'EOF'
[Unit]
Description=Waveshare LCD display driver for Pi keyboard selector
After=local-fs.target
Before=pi-kvm.service
[Service]
Type=simple
ExecStart=/usr/local/bin/fbcp
Restart=on-failure
RestartSec=2
[Install]
WantedBy=multi-user.target
EOF
mkdir -p /etc/systemd/system/pi-kvm.service.d
cat >/etc/systemd/system/pi-kvm.service.d/display.conf <<'EOF'
[Unit]
Wants=pi-kvm-display.service
After=pi-kvm-display.service
EOF
systemctl daemon-reload
systemctl enable pi-kvm-display.service
systemctl start pi-kvm-display.service
systemctl start pi-kvm.service
printf 'LCD inactivity timeout disabled. Backups: %s\n' "$BACKUP"
