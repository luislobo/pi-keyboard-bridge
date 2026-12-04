"""Issue a one-time desktop setup code from an administrator session on the Pi."""
import argparse
import base64
import hashlib
import json
from pathlib import Path
import re
import secrets
import ssl
import time

TTL_SECONDS = 300


def directory(config_path):
    return Path(config_path).parent / "pairing"


def issue(config_path, config):
    fingerprint = hashlib.sha256(ssl.PEM_cert_to_DER_cert(Path(config["cert"]).read_text())).digest()
    port = config.get("port", 24850).to_bytes(2, "big")
    grants = directory(config_path)
    grants.mkdir(mode=0o700, exist_ok=True)
    now = time.time()
    for grant in grants.glob("*.grant"):
        try:
            if now - grant.stat().st_mtime >= TTL_SECONDS:
                grant.unlink()
        except FileNotFoundError:
            pass
    secret = secrets.token_bytes(24)
    digest = hashlib.sha256(secret).hexdigest()
    with (grants / (digest + ".grant")).open("x"):
        pass
    code = base64.urlsafe_b64encode(fingerprint + secret + port).decode().rstrip("=")
    return "PIKB1." + code


def consume(config_path, secret):
    if not isinstance(secret, str) or not re.fullmatch("[0-9a-f]{48}", secret):
        return False
    digest = hashlib.sha256(bytes.fromhex(secret)).hexdigest()
    grant = directory(config_path) / (digest + ".grant")
    try:
        age = time.time() - grant.stat().st_mtime
        grant.unlink()
        return 0 <= age < TTL_SECONDS
    except FileNotFoundError:
        return False


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--config", type=Path, default=Path("/etc/pi-kvm/config.json"))
    args = parser.parse_args()
    print(issue(args.config, json.loads(args.config.read_text())))
