"""Focused-window sender for Linux and macOS."""
import argparse
import asyncio
import base64
import binascii
import hashlib
import hmac
import json
import os
from pathlib import Path
import socket
import ssl
import sys
import time
import tempfile

LOCAL = "windows"  # Compatibility with Pi receivers from v0.1.0.
REMOTE = "mac"
DISCOVERY_PORT = 24851


async def endpoints(host, port):
    if host.lower() != "auto":
        yield host, port
        return
    nonce = os.urandom(16)
    expected = b"PIKB/1!" + nonce
    loop = asyncio.get_running_loop()
    deadline = loop.time() + 2
    seen = set()
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp:
        udp.setsockopt(socket.SOL_SOCKET, socket.SO_BROADCAST, 1)
        udp.setblocking(False)
        udp.sendto(b"PIKB/1?" + nonce, ("255.255.255.255", DISCOVERY_PORT))
        while len(seen) < 16 and loop.time() < deadline:
            try:
                data, address = await asyncio.wait_for(loop.sock_recvfrom(udp, 256), deadline - loop.time())
            except asyncio.TimeoutError:
                break
            if len(data) != len(expected) + 2 or not data.startswith(expected):
                continue
            endpoint = address[0], int.from_bytes(data[-2:], "big")
            if endpoint[1] and endpoint not in seen:
                seen.add(endpoint)
                yield endpoint


class Link:
    def __init__(self, config):
        self.config = config
        self.writer = None
        self.status = {}
        self.last_status = 0
        self.error = "Connecting to the Pi"

    @property
    def ready(self):
        return self.writer is not None and self.status.get("ready") and time.monotonic() - self.last_status < 0.6

    def send(self, kind, **fields):
        if self.writer is None or self.writer.is_closing():
            return
        if self.writer.transport.get_write_buffer_size() > 16384:
            self.writer.close()
            return
        self.writer.write(json.dumps({"type": kind, **fields}, separators=(",", ":")).encode() + b"\n")

    async def connect(self):
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
        context.check_hostname = False
        context.verify_mode = ssl.CERT_NONE
        context.minimum_version = ssl.TLSVersion.TLSv1_2
        fingerprint = self.config["CertificateSha256"]
        candidates = endpoints(self.config["Host"], self.config.get("Port", 24850))
        try:
            async for host, port in candidates:
                try:
                    reader, writer = await asyncio.wait_for(asyncio.open_connection(host, port, ssl=context, limit=4096), 1.5)
                except (OSError, asyncio.TimeoutError):
                    if self.config["Host"].lower() != "auto":
                        raise
                    continue
                cert = writer.get_extra_info("ssl_object").getpeercert(binary_form=True)
                if hmac.compare_digest(hashlib.sha256(cert).hexdigest(), fingerprint):
                    return reader, writer
                writer.close()
                if self.config["Host"].lower() != "auto":
                    raise ConnectionError("The Pi certificate differs from the saved pairing.")
        finally:
            await candidates.aclose()
        raise ConnectionError("Paired Pi not found. Check the LAN or enter its address.")

    async def keep_alive(self):
        while True:
            self.send("ping")
            await asyncio.sleep(0.1)

    async def run(self):
        while True:
            heartbeat = None
            try:
                reader, self.writer = await self.connect()
                self.send("auth", token=self.config["Token"])
                heartbeat = asyncio.create_task(self.keep_alive())
                while True:
                    data = await asyncio.wait_for(reader.readline(), 1)
                    if not data:
                        raise ConnectionError("Pi closed the session. Check pairing or other clients.")
                    status = json.loads(data)
                    if status["type"] == "status":
                        self.status = status
                        self.last_status = time.monotonic()
                        self.error = "Connected"
            except (OSError, ValueError, KeyError, asyncio.TimeoutError) as exc:
                self.error = str(exc) or "Connection timed out"
            finally:
                if heartbeat:
                    heartbeat.cancel()
                    await asyncio.gather(heartbeat, return_exceptions=True)
                if self.writer:
                    self.writer.close()
                    self.writer = None
                self.status = {}
            await asyncio.sleep(1)


def keyboard_report(keys, macbook_placement=False):
    modifiers = sum(1 << (key - 224) for key in keys if 224 <= key <= 231)
    if macbook_placement:
        # Swap the Alt and GUI bits on each side of the HID report.
        alt, gui = 0b01000100, 0b10001000
        modifiers = (modifiers & ~(alt | gui)) | ((modifiers & alt) << 1) | ((modifiers & gui) >> 1)
    ordinary = sorted(key for key in keys if 4 <= key <= 101)
    codes = [1] * 6 if len(ordinary) > 6 else ordinary + [0] * (6 - len(ordinary))
    return [modifiers, 0, *codes]


async def redeem(host, code):
    code = code.strip()
    if not code.startswith("PIKB1.") or len(code) != 84:
        raise ValueError("Paste the complete Pi setup code.")
    try:
        data = base64.b64decode(code[6:] + "==", altchars=b"-_", validate=True)
    except binascii.Error as exc:
        raise ValueError("The setup code is malformed.") from exc
    port = int.from_bytes(data[56:], "big")
    if len(data) != 58 or not port:
        raise ValueError("The setup code is malformed.")
    config = dict(Host=host, Port=port, CertificateSha256=data[:32].hex())
    reader, writer = await Link(config).connect()
    try:
        request = {"type": "pair", "secret": data[32:56].hex()}
        writer.write(json.dumps(request).encode() + b"\n")
        await writer.drain()
        reply = await reader.readline()
        if not reply:
            raise ConnectionError("Pairing unavailable. Check the Pi receiver version.")
        response = json.loads(reply)
        if response.get("type") != "paired" or not response.get("token"):
            raise ConnectionError("Setup code rejected. Generate a new code.")
        return dict(config, Token=response["token"])
    finally:
        writer.close()


def save_config(path, config):
    path.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(mode="w", dir=path.parent, delete=False) as output:
        try:
            json.dump(config, output, indent=2)
            output.close()
            os.replace(output.name, path)
        finally:
            Path(output.name).unlink(missing_ok=True)


async def pairing_window(path, host):
    os.environ.setdefault("PYGAME_HIDE_SUPPORT_PROMPT", "1")
    import pygame

    pygame.display.init()
    pygame.font.init()
    screen = pygame.display.set_mode((620, 285))
    pygame.display.set_caption("Pi Keyboard Bridge — Pair with Pi")
    title = pygame.font.Font(None, 36)
    body = pygame.font.Font(None, 23)
    message = "Copy the code, then paste it here."
    pending = None
    try:
        previous_config = json.loads(path.read_text())
        macbook_placement = previous_config.get("MacBookModifierPlacement") is True
    except (OSError, ValueError, AttributeError):
        macbook_placement = False
    try:
        while True:
            for event in pygame.event.get():
                if event.type == pygame.QUIT or (event.type == pygame.KEYDOWN and event.key == pygame.K_ESCAPE):
                    return None
                if pending is None and event.type == pygame.KEYDOWN:
                    if event.key == pygame.K_RETURN or (
                        event.key == pygame.K_v and event.mod & (pygame.KMOD_CTRL | pygame.KMOD_GUI)
                    ):
                        try:
                            code = pygame.scrap.get_text()
                            pending = asyncio.ensure_future(asyncio.wait_for(redeem(host, code), 12))
                            message = "Pairing securely with the Pi…"
                        except pygame.error:
                            message = "Clipboard unavailable. Copy the code and try again."
            if pending is not None and pending.done():
                try:
                    config = pending.result()
                    config["MacBookModifierPlacement"] = macbook_placement
                    save_config(path, config)
                    return config
                except (OSError, ValueError, asyncio.TimeoutError) as exc:
                    message = str(exc) or "Pairing timed out."
                    pending = None
            screen.fill("#101827")
            screen.blit(title.render("Pair with Pi", True, "#edf3fa"), (28, 25))
            for y, line in [(81, "Run this command on the Pi to generate a setup code:"),
                            (113, "sudo python3 /opt/pi-kvm/pi/pair.py"),
                            (171, "Paste with Ctrl+V or Command+V, or press Return."),
                            (215, message[:76])]:
                screen.blit(body.render(line, True, "#c6d4e7"), (28, y))
            pygame.display.flip()
            await asyncio.sleep(0.03)
    finally:
        if pending is not None and not pending.done():
            pending.cancel()
            await asyncio.gather(pending, return_exceptions=True)
        pygame.quit()


async def run_window(config, config_path, smoke=False):
    os.environ.setdefault("PYGAME_HIDE_SUPPORT_PROMPT", "1")
    import pygame

    pygame.display.init()
    pygame.font.init()
    window = pygame.display.set_mode((600, 360))
    pygame.display.set_caption("Pi Keyboard Bridge")
    title = pygame.font.Font(None, 36)
    body = pygame.font.Font(None, 24)
    link = Link(config)
    worker = None if smoke else asyncio.create_task(link.run())
    active = False
    permit_remote = True
    keys = set()
    buttons = 0
    shown = None
    previous_target = LOCAL
    button_bits = {1: 1, 2: 4, 3: 2, 6: 8, 7: 16}
    macbook_placement = config.get("MacBookModifierPlacement") is True
    layout_control = pygame.Rect(28, 279, 440, 27)
    layout_message = ""

    def local():
        nonlocal active, permit_remote, buttons
        permit_remote = False
        if active:
            active = False
            keys.clear()
            buttons = 0
            pygame.event.set_grab(False)
            pygame.mouse.set_visible(True)
            link.send("release")
        link.send("select", target=LOCAL)

    try:
        if smoke:
            pygame.event.post(pygame.event.Event(pygame.MOUSEBUTTONDOWN, button=1, pos=layout_control.center))
        while True:
            target = link.status.get("target", LOCAL)
            if target == LOCAL and previous_target != LOCAL:
                permit_remote = True
            previous_target = target
            if active and (not link.ready or target != REMOTE or not pygame.key.get_focused()):
                local()
            dx = dy = 0
            for event in pygame.event.get():
                if event.type == pygame.QUIT:
                    return
                if event.type == pygame.WINDOWFOCUSLOST:
                    keys.clear()
                    if active or target == REMOTE:
                        local()
                elif event.type in (pygame.KEYDOWN, pygame.KEYUP):
                    down = event.type == pygame.KEYDOWN
                    if down and event.key in (pygame.K_ESCAPE, pygame.K_F12):
                        local()
                        continue
                    if not active and down and event.key == pygame.K_RETURN and link.ready:
                        permit_remote = True
                        link.send("select", target=REMOTE)
                        continue
                    if active:
                        if down:
                            keys.add(event.scancode)
                        else:
                            keys.discard(event.scancode)
                        link.send("key", report=keyboard_report(keys, macbook_placement))
                elif (not active and event.type == pygame.MOUSEBUTTONDOWN and event.button == 1
                      and layout_control.collidepoint(event.pos)):
                    try:
                        saved = json.loads(config_path.read_text())
                        saved["MacBookModifierPlacement"] = not macbook_placement
                        save_config(config_path, saved)
                    except (OSError, ValueError, TypeError):
                        layout_message = "Could not save the keyboard layout."
                    else:
                        macbook_placement = not macbook_placement
                        layout_message = ""
                elif active and event.type == pygame.MOUSEMOTION:
                    dx += event.rel[0]
                    dy += event.rel[1]
                elif active and event.type == pygame.MOUSEWHEEL:
                    link.send("mouse", buttons=buttons, wheel=event.y, pan=event.x)
                elif active and event.type in (pygame.MOUSEBUTTONDOWN, pygame.MOUSEBUTTONUP):
                    if dx or dy:
                        link.send("mouse", buttons=buttons, dx=dx, dy=dy)
                        dx = dy = 0
                    bit = button_bits.get(event.button, 0)
                    buttons = (buttons | bit) if event.type == pygame.MOUSEBUTTONDOWN else (buttons & ~bit)
                    if bit:
                        link.send("mouse", buttons=buttons)
            if active and (dx or dy):
                link.send("mouse", buttons=buttons, dx=dx, dy=dy)
            if not active and permit_remote and target == REMOTE and link.ready and pygame.key.get_focused():
                if not any(pygame.key.get_pressed()) and not any(pygame.mouse.get_pressed()):
                    pygame.event.set_grab(True)
                    pygame.mouse.set_visible(False)
                    pygame.mouse.get_rel()
                    active = True
            status = ("USB TARGET" if active else "LOCAL", link.error,
                      "USB ready" if link.ready else "Waiting for the Pi and USB host",
                      macbook_placement, layout_message)
            if shown != status:
                shown = status
                window.fill("#101827")
                window.blit(title.render("Pi Keyboard Bridge", True, "#edf3fa"), (28, 25))
                pygame.draw.rect(window, "#19364a", (28, 75, 544, 75), border_radius=12)
                window.blit(title.render(status[0], True, "#8cebd7"), (45, 88))
                window.blit(body.render(status[2], True, "#d4e4f2"), (45, 122))
                for y, line in [(174, status[1]), (215, "Return: use USB target  |  Escape or F12: use Local"),
                                (244, "Switching away from this window releases control.")]:
                    window.blit(body.render(line[:75], True, "#c6d4e7"), (28, y))
                color = "#8092a8" if active else "#c6d4e7"
                box = pygame.Rect(28, 281, 20, 20)
                pygame.draw.rect(window, color, box, width=2, border_radius=3)
                if macbook_placement:
                    pygame.draw.lines(window, color, False, [(32, 291), (37, 296), (44, 286)], width=2)
                window.blit(body.render("Use MacBook Option and Command placement", True, color), (58, 283))
                hint = layout_message or ("Switch to Local to change the layout." if active else
                                          "For PC keyboards, Alt sends Command and Super sends Option.")
                window.blit(body.render(hint, True, color), (28, 319))
                pygame.display.flip()
            if smoke:
                return
            await asyncio.sleep(0.008)
    finally:
        local()
        if worker:
            worker.cancel()
            await asyncio.gather(worker, return_exceptions=True)
        pygame.quit()


def main():
    if sys.platform == "darwin":
        default = Path.home() / "Library/Application Support/PiKeyboardBridge/config.json"
    else:
        default = Path(os.environ.get("XDG_CONFIG_HOME", Path.home() / ".config")) / "PiKeyboardBridge/config.json"
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config", type=Path, default=default)
    parser.add_argument("--host", help="Override the saved address, or use auto for LAN discovery")
    parser.add_argument("--pair", action="store_true", help="Pair again using a one-time setup code")
    parser.add_argument("--smoke-test", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.smoke_test:
        assert keyboard_report({4, 225}) == [2, 0, 4, 0, 0, 0, 0, 0]
        assert keyboard_report(set(range(4, 11)))[2:] == [1] * 6
        keys = {4, 224, 225, 226, 231}
        assert keyboard_report(keys, True) == [75, 0, 4, 0, 0, 0, 0, 0]
        assert keyboard_report({227, 230}, True)[0] == 132
        assert keyboard_report(set(), True) == [0] * 8
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "config.json"
            saved = {"Host": "auto"}
            save_config(path, saved)
            asyncio.run(run_window({"Host": "192.0.2.10"}, path, smoke=True))
            assert json.loads(path.read_text()) == dict(saved, MacBookModifierPlacement=True)
            asyncio.run(run_window(json.loads(path.read_text()), path, smoke=True))
            assert json.loads(path.read_text()) == dict(saved, MacBookModifierPlacement=False)
        return
    if args.pair or not args.config.exists():
        config = asyncio.run(pairing_window(args.config, args.host or "auto"))
        if config is not None:
            asyncio.run(run_window(config, args.config))
        return
    try:
        config = json.loads(args.config.read_text())
        config["Host"] = args.host or config.get("Host") or "auto"
        fingerprint = config["CertificateSha256"].replace(":", "").replace(" ", "").strip().lower()
        if len(fingerprint) != 64 or len(bytes.fromhex(fingerprint)) != 32 or not config["Token"]:
            raise ValueError("Pairing token and SHA-256 certificate fingerprint are required.")
        config["CertificateSha256"] = fingerprint
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as exc:
        parser.error(f"Cannot use {args.config}: {exc}")
    asyncio.run(run_window(config, args.config))


if __name__ == "__main__":
    main()
