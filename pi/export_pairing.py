#!/usr/bin/env python3
"""Export a private Windows config from an installed Pi. Run with sudo."""
import argparse
import hashlib
import json
from pathlib import Path
import ssl

parser=argparse.ArgumentParser(description=__doc__)
parser.add_argument('--host',required=True,help='The Pi IP address or hostname reachable from Windows')
args=parser.parse_args()
config=json.loads(Path('/etc/pi-kvm/config.json').read_text())
cert=ssl.PEM_cert_to_DER_cert(Path(config['cert']).read_text())
print(json.dumps(dict(Host=args.host,Port=config.get('port',24850),Token=config['token'],CertificateSha256=hashlib.sha256(cert).hexdigest()),indent=2))
