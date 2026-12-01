#!/usr/bin/env python3
"""Create a composite USB HID keyboard + relative mouse using Linux configfs."""
import os
from pathlib import Path
import subprocess

KEYBOARD = bytes.fromhex('05010906a101050719e029e71500250175019508810295017508810195057501050819012905910295017503910195067508150025650507190029658100c0')
# Five buttons, 16-bit relative X/Y, signed vertical wheel and horizontal pan.
MOUSE = bytes.fromhex('05010902a1010901a1000509190129051500250195057501810295017503810105010930093116008026ff7f75109502810609381581257f750895018106050c0a38021581257f750895018106c0c0')

def setup():
    controllers = list(Path('/sys/class/udc').glob('*'))
    if not controllers:
        print('USB device controller unavailable; retaining Windows mode.', flush=True)
        return
    subprocess.run(['modprobe', 'libcomposite'], check=True)
    if not os.path.ismount('/sys/kernel/config'):
        subprocess.run(['mount', '-t', 'configfs', 'none', '/sys/kernel/config'], check=True)
    base = Path('/sys/kernel/config/usb_gadget/pi-kvm')
    if base.exists() and (base/'UDC').read_text().strip():
        return
    base.mkdir(exist_ok=True)
    def put(name, value):
        (base/name).write_bytes(value if isinstance(value, bytes) else str(value).encode())
    # Linux Foundation multifunction gadget IDs, for a personal prototype.
    put('idVendor', '0x1d6b'); put('idProduct', '0x0104')
    put('bcdDevice', '0x0100'); put('bcdUSB', '0x0200')
    (base/'strings/0x409').mkdir(parents=True, exist_ok=True)
    serial = next((x.split(':')[1].strip() for x in Path('/proc/cpuinfo').read_text().splitlines() if x.startswith('Serial')), 'pizero-kvm')
    put('strings/0x409/serialnumber', serial)
    put('strings/0x409/manufacturer', 'Personal Pi Bridge')
    put('strings/0x409/product', 'Pi Keyboard and Mouse Bridge')
    cfg = base/'configs/c.1'; cfg.mkdir(parents=True, exist_ok=True)
    (cfg/'strings/0x409').mkdir(parents=True, exist_ok=True)
    put('configs/c.1/strings/0x409/configuration', 'Keyboard + Mouse')
    # Mac supplies the Pi, Wi-Fi, LCD and attached (idle) HATs through USB.
    # Request the USB 2.0 maximum of 500 mA after configuration.
    put('configs/c.1/MaxPower', '500')
    put('configs/c.1/bmAttributes', '0x80')
    for name, protocol, subclass, length, descriptor in [('keyboard',1,1,8,KEYBOARD), ('mouse',0,0,7,MOUSE)]:
        fn = 'functions/hid.'+name
        (base/fn).mkdir(parents=True, exist_ok=True)
        put(fn+'/protocol', protocol); put(fn+'/subclass', subclass)
        put(fn+'/report_length', length); put(fn+'/report_desc', descriptor)
        link = cfg/('hid.'+name)
        if not link.exists(): link.symlink_to(base/fn)
    put('UDC', controllers[0].name)
    print('USB HID keyboard and mouse configured.', flush=True)

if __name__ == '__main__': setup()
