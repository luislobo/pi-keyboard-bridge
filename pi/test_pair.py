import asyncio
import base64
import json
import os
from pathlib import Path
import ssl
import subprocess
import tempfile
import time
import unittest

from bridge import Bridge
from pair import directory, issue, TTL_SECONDS


class PairingTests(unittest.TestCase):
    def test_expiry_single_use_and_existing_token(self):
        async def check(folder):
            root = Path(folder)
            cert = root / "cert.pem"
            key = root / "key.pem"
            subprocess.run(
                ["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
                 "-subj", "/CN=pairing-test", "-keyout", str(key), "-out", str(cert)],
                capture_output=True, check=True,
            )
            config_path = root / "config.json"
            config = {"cert": str(cert), "token": "existing-token"}
            ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            ctx.load_cert_chain(str(cert), str(key))
            bridge = Bridge(config, False, config_path)
            server = await asyncio.start_server(bridge.session, "127.0.0.1", 0, ssl=ctx)
            port = server.sockets[0].getsockname()[1]
            config["port"] = port
            client = ssl.create_default_context(cafile=str(cert))

            async def send(message):
                reader, writer = await asyncio.open_connection("127.0.0.1", port, ssl=client, server_hostname="pairing-test")
                try:
                    writer.write(json.dumps(message).encode() + b"\n")
                    await writer.drain()
                    return json.loads(await asyncio.wait_for(reader.readline(), 2))
                finally:
                    writer.close()
                    await writer.wait_closed()

            def secret():
                code = issue(config_path, config)
                self.assertEqual(len(code), 84)
                return base64.urlsafe_b64decode(code[6:] + "==")[32:56].hex()

            async with server:
                expired = secret()
                grant = next(directory(config_path).glob("*.grant"))
                timestamp = time.time() - TTL_SECONDS - 1
                os.utime(str(grant), (timestamp, timestamp))
                self.assertEqual(await send({"type": "pair", "secret": expired}), {"type": "pair_denied"})
                invitation = secret()
                self.assertEqual(await send({"type": "pair", "secret": invitation}), {"type": "paired", "token": config["token"]})
                self.assertEqual(await send({"type": "pair", "secret": invitation}), {"type": "pair_denied"})
                status = await send({"type": "auth", "token": config["token"]})
                self.assertEqual(status["target"], "windows")

        with tempfile.TemporaryDirectory() as folder:
            asyncio.run(check(folder))
