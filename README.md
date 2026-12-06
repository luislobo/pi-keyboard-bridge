<img src="docs/logo.png" width="112" height="112" alt="Pi Keyboard Bridge logo">

# Pi Keyboard Bridge

Share a keyboard and mouse from Windows, Linux, or macOS with a second computer through a Raspberry Pi Zero W. A project from [lobo.ar](https://lobo.ar/).

## Quick start

1. Connect the keyboard and mouse to the **local computer**, where the bridge app runs.
2. [Install the receiver](#install-the-pi-receiver) on the Pi and join the same network as the local computer.
3. Connect the Pi's **USB** data port to the **target computer**. The target sees a standard USB keyboard and mouse and needs no bridge app. Unlock the Mac and approve the accessory if prompted.
4. Download the desktop app for the local computer and [pair it](#pair-a-desktop-client) with the one-time code from the Pi.
5. [Switch control](#switch-between-computers) to test the connection.

| Local computer | File in the [latest release](https://github.com/luislobo/pi-keyboard-bridge/releases/latest) |
| --- | --- |
| Windows x64 | `PiKeyboardBridge-win-x64.exe` |
| Linux x64 | `PiKeyboardBridge-linux-x64.tar.gz` |
| Mac with Apple silicon | `PiKeyboardBridge-macos-arm64.tar.gz` |
| Mac with Intel | `PiKeyboardBridge-macos-x64.tar.gz` |

## About the project

The desktop app sends input over an authenticated TLS connection. The Pi turns those events into USB keyboard and mouse reports. **Local** is the default and the fallback if the connection drops.

![Architecture showing the local client, Raspberry Pi, and USB target](docs/architecture.svg)

The Pi Zero W Rev 1.1 and Windows setup have been tested on hardware through USB enumeration. CI builds and smoke-checks the Linux and macOS clients. Test input switching on your own hardware, especially with a different USB host.

## Hardware and wiring

Use a Raspberry Pi Zero W, microSD card, and USB data cable. The Pi socket labeled **USB** carries data and power; **PWR IN** carries power only.

For a bare Pi powered by the Mac:

1. Connect the Mac to the Pi's **USB** socket using a USB data cable.
2. Leave **PWR IN** empty.
3. Keep the keyboard and mouse connected to the local computer.
4. Connect the local computer and the Pi to the same network.

A USB-C-to-Micro-USB **2.0 Micro-B** cable works with a USB-C Mac. A USB-A data cable plus a USB-C adapter also works.

Disconnect any USB hub/Ethernet HAT's upstream USB connection. The Zero's single USB controller cannot simultaneously host that hub and act as a device for the Mac.

If a UPS or external supply powers the Pi, isolate USB 5V/VBUS between Pi and Mac while preserving D+, D− and ground. A USB **power blocker** differs from a USB **data blocker**. Alternatively, disable and disconnect the external power source before using Mac power. Consult the specific UPS wiring; do not connect two active 5V supplies together.

References: [PiKVM power wiring](https://docs.pikvm.org/faq/), [Linux USB HID gadget](https://docs.kernel.org/usb/gadget_hid.html).

## Install the Pi receiver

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

### Update an existing receiver

From the Pi's existing checkout of this repository, run:

```sh
git pull --ff-only
sudo bash pi/install.sh --headless
```

Omit `--headless` if you use the optional LCD. The installer restarts the services and keeps your pairing credentials and boot configuration. If you installed from a source archive, extract the new release and run the installer from that directory. Run the USB setup script only when setting up gadget mode for the first time.

### Pair a desktop client

On the Pi, generate a one-time setup code from an administrator session:

```sh
sudo python3 /opt/pi-kvm/pi/pair.py
```

On Windows, open **Settings → Pair with Pi** and paste the code. On Linux or macOS, paste it into the app's first-run pairing window. To pair again on Linux or macOS, launch `./pi-keyboard-bridge --pair`. The Pi receiver must be v0.3.0 or later to issue setup codes. The code expires in five minutes and can be used once. The app verifies the Pi's certificate and saves its credentials.

If the network blocks broadcasts, enter the Pi's address in Windows Settings or pass `--pair --host PI_ADDRESS` on Linux or macOS.

Existing pairings continue to work. For manual provisioning, `sudo python3 /opt/pi-kvm/pi/export_pairing.py --host auto` exports the settings. Transfer them securely and save as `config.json` in the platform’s configuration directory:

| Client | Configuration directory |
| --- | --- |
| Windows | `%LOCALAPPDATA%\PiKeyboardBridge` |
| Linux | `$XDG_CONFIG_HOME/PiKeyboardBridge` or `~/.config/PiKeyboardBridge` |
| macOS | `~/Library/Application Support/PiKeyboardBridge` |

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

## Switch between computers

Open a blank text editor on the USB target for your first test. Select the target, release all keys and mouse buttons, then type or move the mouse.

| Local client | Switch to the USB target | Return to Local |
| --- | --- | --- |
| Windows | **Use Mac** in the app or tray menu | **Ctrl+Alt+F12** |
| Linux or macOS | Focus the bridge window and press **Return** | **Escape**, **F12**, or switch away from the window |

**Use MacBook Option and Command placement** is an optional setting on every sender. Choose it based on your physical keyboard. It defaults to off, which preserves the usual mapping of Alt/Option to Option and Windows/Super/Command to Command. Leave it off for a keyboard that already has Command next to Space.

- **Windows** — Open **Settings**, enable the checkbox under **Keyboard layout**, then select **Save and connect**.
- **Linux and macOS** — Switch to **Local** and enable the checkbox in the bridge window. The app saves it automatically.

With the option on, the two modifiers swap on both sides of the keyboard. On a standard PC keyboard, Alt sends Command and Windows/Super sends Option, putting Command next to Space. The setting is saved on the sender and applies only during forwarding. Ctrl, Shift, and the local return shortcuts keep their usual behavior.

The Mac's input layout determines typed characters. The HID keyboard supports six simultaneous non-modifier keys. Media and consumer keys are outside this mapping. Windows secure desktops and UAC retain system restrictions.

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

USB target selection requires both the desktop client and USB host to be ready.

`pi/fix_backlight.sh` is a maintenance helper for an existing Waveshare fbcp source tree at `/home/pi/waveshare_fbcp`. It backs up that specific setup, rebuilds without the one-minute idle timeout, and creates `pi-kvm-display.service`. Review its paths before using it elsewhere.

## Troubleshooting and rollback

```sh
sudo journalctl -u pi-kvm -n 40 --no-pager
sudo journalctl -u pi-kvm-gadget -n 40 --no-pager
```

If the app cannot connect, check Wi-Fi reachability and TCP port 24850. If discovery fails, try the Pi's address directly. For an expired or used setup code, generate a fresh one. If the app reports that the Pi's certificate changed, verify the Pi's identity through your administrator session before pairing again. If USB is unavailable, check that the cable supports data and is connected to the socket labeled **USB**.

To restore host mode, stop/disable `pi-kvm` and `pi-kvm-gadget`, restore `/var/backups/pi-kvm/config.before-usb-device.txt` to the boot configuration location used by your OS (`/boot/config.txt` or `/boot/firmware/config.txt`), reboot, then reconnect the hub. Existing OS files and user accounts are retained by the installer.

## Credential handling

Setup codes, exported `config.json` files, pairing tokens, and the Pi's TLS private key are private. Keep them out of Git, screenshots, and issue reports. If a credential is exposed, rotate it on the Pi and pair the affected clients again. Removing a value from the latest commit leaves it in any earlier commits.

## Rust migration

The Rust preview includes a desktop sender for Windows, Linux, and macOS, and a receiver for the original Raspberry Pi Zero W. Download the archives from a successful [Rust desktop and Pi builds](https://github.com/luislobo/pi-keyboard-bridge/actions/workflows/rust-build.yml) run. The existing versioned downloads remain available for hardware rollback.

### Run the Rust sender

Extract the archive for your OS and run `pi-bridge-desktop` (`.exe` on Windows). Close any other sender first because the Pi accepts one sender session at a time. The Rust sender can use your existing saved pairing and works with the Python receiver. **Settings** shows **Pi paired** when a pairing is saved, even if the Pi is offline.

On first launch, the app opens **Set up your Pi**. Choose **New Pi** for a blank microSD card. The guide walks you through Raspberry Pi OS Lite (32-bit), 2.4 GHz Wi-Fi, and SSH. After the Pi boots, continue to the bridge installer. [Raspberry Pi Imager and official setup instructions](https://www.raspberrypi.com/documentation/computers/getting-started.html#install-using-imager)

Choose **Pair only** if the receiver is already installed. Use **Copy** to get the pairing command, then **Paste** and **Pair with Pi** after running it. The app saves your pairing. Use **Pi address** when automatic discovery is unavailable. If the Pi is running the Python receiver, generate the code with `sudo python3 /opt/pi-kvm/pi/pair.py`.

Continue from **New Pi** or select **Install Pi** from the pairing screen to download and install the Rust receiver on the Pi.

- **Install SSH** waits for the hostname you set in Imager, or an IP address you enter. It uses your SSH username, port, and optional key file. OpenSSH handles host key confirmation and password or passphrase prompts. The account needs permission to run `sudo` on the Pi. The app installs the receiver, reboots the Pi, pairs automatically, and verifies the new boot over the authenticated connection. Linux requires a supported desktop terminal and OpenSSH.
- **Copy command** puts the same installation command on the clipboard. Run it in a terminal on the Pi, or paste it into an SSH session you already opened. It does not need the SSH fields filled in.

Both paths verify the receiver download before running it. The manual command prints a setup code you can paste into **Pair with Pi**. Choose **No Waveshare screen or joystick** for a bare Pi. Enable USB device mode when it still needs setup. Verify Wi-Fi and disconnect the hub's upstream USB adapter first. With the manual command, reboot afterward if you enabled USB device mode.

On Windows, **Ctrl+Alt+F12** switches back to Local and forwarding can continue while the window is in the background. On Linux and macOS, keep the bridge window focused during forwarding and use **Escape** or **F12** to return to Local.

On Windows, closing or minimizing the window leaves the app running in the notification area. Click the **lobo.ar wolf** to reopen it. Right-click for **Use Local** or **Quit**. If the icon is hidden, open the tray overflow with the arrow next to the clock. [Tray icon source](https://lobo.ar/favicon.png)

### Install the Rust receiver when ready to test

Copy the extracted ARMv6 `pi-bridge-pi` executable to the Pi and run these commands over SSH.

```sh
chmod +x pi-bridge-pi
sudo ./pi-bridge-pi install
sudo /opt/pi-kvm/bin/pi-bridge-pi pair
```

The installer preserves the existing Pi config, certificate, and pairing token. It backs up any previous Bridge systemd units and reports the backup directory. For rollback, restore the backed-up units in `/etc/systemd/system/`, run `sudo systemctl daemon-reload`, and restart `pi-kvm-gadget.service` and `pi-kvm.service`.

The LCD still uses the existing Waveshare framebuffer driver. Use `install --headless` without the LCD and joystick. On a fresh Pi that still needs USB peripheral mode, verify SSH over Wi-Fi and disconnect the hub's data link before running `sudo ./pi-bridge-pi enable-usb-device` and rebooting. An existing USB peripheral setup can be reused.

### Build from source

Use stable Rust and Cargo. Desktop builds also use CMake to bundle SDL2. On Linux, install OpenSSL development headers and your desktop's X11 or Wayland development libraries. Run the following from the repository root. Build the receiver command on Linux or use the ARMv6 archive from CI.

```sh
cargo build --locked --manifest-path rust/Cargo.toml --release --features desktop --bin pi-bridge-desktop
cargo build --locked --manifest-path rust/Cargo.toml --release --no-default-features --features receiver --bin pi-bridge-pi
```

The optional command-line probe authenticates and reports USB readiness. It opens a short-lived session, so close the sender first. Append an IP address or hostname to override the configured host, or append `auto` for LAN discovery.

```powershell
cargo run --locked --manifest-path rust/Cargo.toml -- probe "$env:LOCALAPPDATA/PiKeyboardBridge/config.json"
```

```bash
# Linux
cargo run --locked --manifest-path rust/Cargo.toml -- probe "${XDG_CONFIG_HOME:-$HOME/.config}/PiKeyboardBridge/config.json"
# macOS
cargo run --locked --manifest-path rust/Cargo.toml -- probe "$HOME/Library/Application Support/PiKeyboardBridge/config.json"
```

## Checks and releases

[GitHub Actions](https://github.com/luislobo/pi-keyboard-bridge/actions) scans Git history for credentials, runs the Pi tests, and builds and checks the portable desktop executables on pushes to `main`, pull requests to `main`, and manual runs. Each successful build uploads its executable or archive and SHA-256 checksum.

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
