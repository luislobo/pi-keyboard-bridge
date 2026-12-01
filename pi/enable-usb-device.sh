#!/bin/bash
# Run only AFTER Wi-Fi SSH is verified and the hub's USB link is disconnected.
set -euo pipefail
if ! ip -4 addr show wlan0 | grep -q 'inet '; then
  echo 'Wi-Fi has no IPv4 address; refusing to remove Ethernet access.' >&2
  exit 1
fi
if lsusb | grep -Eq '1a40:0101|0bda:8152'; then
  echo 'Hub/Ethernet still connected to the USB controller; disconnect its USB link first.' >&2
  exit 1
fi
BOOT_CONFIG=/boot/config.txt
if [ -f /boot/firmware/config.txt ]; then BOOT_CONFIG=/boot/firmware/config.txt; fi
mkdir -p /var/backups/pi-kvm
cp -a "$BOOT_CONFIG" /var/backups/pi-kvm/config.before-usb-device.txt
export BOOT_CONFIG
python3 - <<'PY'
from pathlib import Path
import os
p=Path(os.environ['BOOT_CONFIG'])
s=p.read_text()
if 'dtoverlay=dwc2,dr_mode=peripheral' not in s:
    p.write_text(s+'\n[all]\n# Personal keyboard/mouse bridge\ndtoverlay=dwc2,dr_mode=peripheral\n')
p=Path('/etc/modules')
s=p.read_text()
if 'libcomposite' not in s.splitlines():p.write_text(s+'\nlibcomposite\n')
PY
echo 'USB device mode prepared. Reboot to apply it.'
