"""LAN discovery advertises the TCP port only. Pairing still happens over TLS."""
import asyncio
import struct

PORT = 24851
QUERY = b"PIKB/1?"
REPLY = b"PIKB/1!"
NONCE_SIZE = 16


class Discovery(asyncio.DatagramProtocol):
    def __init__(self, bridge_port):
        self.bridge_port = bridge_port

    def connection_made(self, transport):
        self.transport = transport

    def datagram_received(self, payload, address):
        if len(payload) == len(QUERY) + NONCE_SIZE and payload.startswith(QUERY):
            self.transport.sendto(
                REPLY + payload[len(QUERY):] + struct.pack("!H", self.bridge_port),
                address,
            )
