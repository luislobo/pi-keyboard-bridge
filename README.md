# Pi Keyboard Bridge

Share a keyboard and mouse from Windows, Linux, or macOS with a second computer through a Raspberry Pi Zero W.

![Architecture showing the local client, Raspberry Pi, and USB target](docs/architecture.svg)

The Mac sees a standard USB keyboard and mouse. No Mac software is required; macOS may ask to approve the accessory.

This is a personal prototype tested with a Pi Zero W Rev 1.1, Raspbian 10, and Windows with .NET 10. USB enumeration is verified. Check actual input behavior on your hardware before relying on it.

## Features

- Windows tray controls for selecting Windows or Mac.
- Automatic Pi discovery on the local network, with manual host and port available.
- Portable Windows x64, Linux x64, and macOS Apple silicon and Intel builds.
- **Settings → Test connection** verifies pairing and USB readiness.
- **Save and connect** applies changes without rebuilding or restarting the app.
- Emergency return to Windows: **Ctrl+Alt+F12**.
- Optional Waveshare LCD HAT, joystick, and buttons.
- TLS with certificate pinning and a random authentication token.
- Local is the startup default. Connection loss returns input locally and releases held USB keys/buttons.

## Hardware and wiring

Use a Raspberry Pi Zero W, microSD card, and USB data cable. The Pi socket labeled **USB** carries data and power; **PWR IN** carries power only.

For a bare Pi powered by the Mac:

1. Connect the Mac to the Pi's **USB** socket using a USB data cable.
2. Leave **PWR IN** empty.
3. Keep the keyboard and mouse connected to Windows.
4. Connect Windows and the Pi to the same network.

A USB-C-to-Micro-USB **2.0 Micro-B** cable works with a USB-C Mac. A USB-A data cable plus a USB-C adapter also works.

Disconnect any USB hub/Ethernet HAT's upstream USB connection. The Zero's single USB controller cannot simultaneously host that hub and act as a device for the Mac.

If a UPS or external supply powers the Pi, isolate USB 5V/VBUS between Pi and Mac while preserving D+, D− and ground. A USB **power blocker** differs from a USB **data blocker**. Alternatively, disable and disconnect the external power source before using Mac power. Consult the specific UPS wiring; do not connect two active 5V supplies together.

References: [PiKVM power wiring](https://docs.pikvm.org/faq/), [Linux USB HID gadget](https://docs.kernel.org/usb/gadget_hid.html).

## Install on the Pi

Start with Raspberry Pi OS, working Wi-Fi, and SSH access. The receiver uses Python 3.7+ and its standard library. OpenSSL and Linux USB gadget/configfs support are required.

```sh
git clone https://github.com/luislobo/pi-keyboard-bridge.git
cd pi-keyboard-bridge
sudo bash pi/install.sh --headless
sudo bash pi/enable-usb-device.sh
sudo reboot
```

The installer creates `/opt/pi-kvm/pi`, private TLS/pairing files under `/etc/pi-kvm`, and systemd services. Reinstallation preserves pairing credentials. Backups are under `/var/backups/pi-kvm`.

The USB-enabling script requires an IPv4 address on `wlan0` and refuses to run while the known USB hub/Ethernet HAT is attached. It adds `dtoverlay=dwc2,dr_mode=peripheral` to the boot configuration; reboot to apply it.

```sh
sudo systemctl status pi-kvm pi-kvm-gadget
ls -l /dev/hidg0 /dev/hidg1
cat /sys/class/udc/*/state
```

`configured` means a USB host has enumerated the gadget; `not attached` means no USB host is connected.

### Pair a desktop client

On the Pi, generate a one-time setup code from an administrator session:

```sh
sudo python3 /opt/pi-kvm/pi/pair.py
```

On Windows, open **Settings → Pair with Pi** and paste the code. On Linux or macOS, paste it into the app's first-run pairing window. To pair again on Linux or macOS, launch `./pi-keyboard-bridge --pair`. The code expires in five minutes and can be used once. The app verifies the Pi's certificate and saves its credentials. Keep setup codes private.

If the network blocks broadcasts, enter the Pi's address in Windows Settings or pass `--pair --host PI_ADDRESS` on Linux or macOS.

Existing pairings continue to work. For manual provisioning, `sudo python3 /opt/pi-kvm/pi/export_pairing.py --host auto` exports the settings. Transfer them securely and save as `config.json` in the platform’s configuration directory:

| Client | Configuration directory |
| --- | --- |
| Windows | `%LOCALAPPDATA%\PiKeyboardBridge` |
| Linux | `$XDG_CONFIG_HOME/PiKeyboardBridge` or `~/.config/PiKeyboardBridge` |
| macOS | `~/Library/Application Support/PiKeyboardBridge` |

The manual export contains a private pairing token. Keep it out of Git.

![Discovery sequence showing UDP candidates and certificate verification](docs/discovery.svg)

Discovery uses UDP port 24851 on the same IPv4 broadcast network. The Pi replies with its TLS port. Clients match the saved certificate fingerprint before sending the token. Existing v0.1 Pi installs need the updated receiver for discovery. The manual address still works with older receivers.

## Download, build, and run Windows

Download `PiKeyboardBridge-win-x64.exe` from [GitHub Releases](https://github.com/luislobo/pi-keyboard-bridge/releases). The executable bundles .NET and runs without an installer. Pairing settings are stored separately under `%LOCALAPPDATA%\PiKeyboardBridge`.

Build with the .NET 10 SDK. A framework-dependent build requires the .NET 10 Windows Desktop Runtime.

```powershell
dotnet publish windows/PiKvm.csproj -c Release --no-self-contained -o "$env:LOCALAPPDATA\PiKeyboardBridge\App"
& "$env:LOCALAPPDATA\PiKeyboardBridge\App\PiKeyboardBridge.exe"
```

The app opens Settings if configuration is missing or invalid. Otherwise choose **Settings…** in the main window or tray menu. Enter `auto` as the address to follow the paired Pi when DHCP changes, then select **Save and connect**. Moving the same SD card preserves its pairing details.

Input stays on Windows while Settings is open. **Test connection** checks settings without saving; Cancel reconnects with the previous configuration. The main window displays the current endpoint.

Closing the window keeps the app in the tray. Choose **Exit** to stop it. Add a shortcut to your Windows Startup folder for automatic sign-in startup.

Command-line options: `--settings` opens Settings at startup; `--config PATH` selects another settings file; `--probe OUTPUT.json` performs a non-interactive connection check.

## Run on Linux or macOS

Download the archive for your architecture from [GitHub Releases](https://github.com/luislobo/pi-keyboard-bridge/releases), extract it, and run `./pi-keyboard-bridge` in a terminal from your desktop session. The executable bundles Python. The Linux build targets x64 distributions with glibc 2.35 or newer and an SDL-compatible desktop. The macOS executables are unsigned by a Developer ID.

The bridge window must be focused for these clients to capture input. Press **Return** in the window to use the USB target. Press **Escape**, **F12**, or switch away from the window to return to Local. Those two return keys are reserved while forwarding. The target must be a separate computer connected to the Pi via USB.

Use `--config PATH` to load a different pairing file or `--host auto` to try discovery without editing the file. To build locally, install the dependencies in `desktop/requirements.txt` using Python 3.12 and run `python -m PyInstaller --onefile --name pi-keyboard-bridge desktop/client.py`.

## Operation

1. Open a blank text editor on the Mac for the first test.
2. Select **Use Mac** in the Windows app or tray menu.
3. Release all keys and mouse buttons, then type or move the mouse.
4. Press **Ctrl+Alt+F12** to return to Windows.

Windows keys map to Mac Command; Alt maps to Option. The Mac's input layout determines typed characters. The initial HID keyboard supports six simultaneous non-modifier keys. Media/consumer keys are not mapped. Windows secure desktops/UAC retain system restrictions.

## Optional LCD and physical controls

The UI targets the Waveshare **1.44-inch 128×128 LCD HAT (ST7735S)**. It needs an existing 128×128, 32-bit framebuffer, working `fbcp` driver, and `RPi.GPIO`. The installer does not configure the display driver automatically.

Once the display works, install without `--headless`:

```sh
sudo bash pi/install.sh
```

| Control | Action |
| --- | --- |
| KEY1 / GPIO21 | Local |
| KEY2 / GPIO20 | USB target |
| KEY3 / GPIO16 | Local / emergency return |
| Joystick up / left | Local |
| Joystick down / right | USB target |
| Joystick press | Toggle |

Mac selection requires both the Windows client and USB host to be ready.

`pi/fix_backlight.sh` is a maintenance helper for an existing Waveshare fbcp source tree at `/home/pi/waveshare_fbcp`. It backs up that specific setup, rebuilds without the one-minute idle timeout, and creates `pi-kvm-display.service`. Review its paths before using it elsewhere.

## Troubleshooting and rollback

```sh
sudo journalctl -u pi-kvm -n 40 --no-pager
sudo journalctl -u pi-kvm-gadget -n 40 --no-pager
```

Check the address, Wi-Fi reachability, and TCP port 24850 if Windows cannot connect. For pairing failures, compare the token and certificate fingerprint with the Pi export. For USB failures, check the cable and use the socket labeled USB.

To restore host mode, stop/disable `pi-kvm` and `pi-kvm-gadget`, restore `/var/backups/pi-kvm/config.before-usb-device.txt` to the boot configuration location used by your OS (`/boot/config.txt` or `/boot/firmware/config.txt`), reboot, then reconnect the hub. Existing OS files and user accounts are retained by the installer.

## Checks

[GitHub Actions](https://github.com/luislobo/pi-keyboard-bridge/actions) runs the Pi tests and builds and checks the portable desktop executables on pushes to `main`, pull requests to `main`, and manual runs. Each successful build uploads its executable or archive and SHA-256 checksum.

Push a version tag in the form `v1.2.3` to create a GitHub Release after all jobs pass. Install the Pi component separately using the release's source archive or a checkout of its tag.

```sh
cd pi
python3 -m unittest -v
```

```powershell
dotnet build windows/PiKvm.csproj -c Release
& windows/bin/Release/net10.0-windows/PiKeyboardBridge.exe --check-settings "$env:TEMP\pi-bridge-settings-checks.json"
```

Windows settings checks validate addresses, ports, tokens and fingerprints, confirm save/reload behavior, and render the dialog with sample pairing data. They do not modify the user's settings or install input hooks.
