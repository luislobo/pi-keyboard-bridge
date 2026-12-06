"""Exercise the Rust probe against the current Python Pi receiver over TLS."""

import asyncio
import hashlib
import json
from pathlib import Path
import secrets
import ssl
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "pi"))
from bridge import Bridge


async def check(executable, directory):
    certificate, key = directory / "cert.pem", directory / "key.pem"
    subprocess.run(
        ["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
         "-subj", "/CN=probe-test", "-keyout", str(key), "-out", str(certificate)],
        capture_output=True, check=True,
    )
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(certificate, key)
    token = secrets.token_hex(32)
    bridge = Bridge({"token": token}, ui=False)
    fingerprint = hashlib.sha256(ssl.PEM_cert_to_DER_cert(certificate.read_text())).hexdigest()
    config_path = directory / "config.json"

    async def probe(port, pin, credential=token):
        config_path.write_text(json.dumps({
            "Host": "127.0.0.1", "Port": port, "Token": credential,
            "CertificateSha256": pin,
        }))
        process = await asyncio.create_subprocess_exec(
            executable, "probe", str(config_path),
            stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE,
        )
        try:
            stdout, stderr = await asyncio.wait_for(process.communicate(), 10)
        finally:
            if process.returncode is None:
                process.kill()
                await process.wait()
        assert token.encode() not in stdout + stderr
        return process.returncode, stdout, stderr

    async with await asyncio.start_server(bridge.session, "127.0.0.1", 0, ssl=context) as server:
        port = server.sockets[0].getsockname()[1]
        code, output, error = await probe(port, fingerprint)
        assert code == 0, error
        assert json.loads(output) == {
            "type": "status", "target": "windows", "connected": True, "ready": False, "fault": "",
        }
        code, output, error = await probe(port, fingerprint, secrets.token_hex(32))
        assert code != 0 and not output and b"Check pairing" in error

    received = asyncio.get_running_loop().create_future()

    async def record_application_data(reader, writer):
        try:
            received.set_result(await reader.read(1))
        finally:
            writer.close()
            await writer.wait_closed()

    async with await asyncio.start_server(record_application_data, "127.0.0.1", 0, ssl=context) as server:
        port = server.sockets[0].getsockname()[1]
        code, output, error = await probe(port, "00" * 32)
        assert code != 0 and not output and b"certificate differs" in error
        assert await asyncio.wait_for(received, 3) == b"", "Sent application data before verifying the pin"


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        asyncio.run(check(str(Path(sys.argv[1]).resolve()), Path(folder)))
    print("Rust probe authenticated against the Pi receiver and rejected an incorrect token and TLS pin.")
