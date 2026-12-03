import asyncio
import socket
import unittest

from discovery import Discovery, QUERY, REPLY


class DiscoveryTests(unittest.TestCase):
    def test_reply_only_to_valid_query_and_include_tcp_port(self):
        async def exchange():
            loop = asyncio.get_running_loop()
            transport, _ = await loop.create_datagram_endpoint(
                lambda: Discovery(25600), local_addr=("127.0.0.1", 0)
            )
            try:
                with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as client:
                    client.setblocking(False)
                    address = transport.get_extra_info("sockname")
                    client.sendto(QUERY + b"short", address)
                    nonce = bytes(range(16))
                    client.sendto(QUERY + nonce, address)
                    reply, _ = await asyncio.wait_for(loop.sock_recvfrom(client, 128), 1)
                    self.assertEqual(reply, REPLY + nonce + (25600).to_bytes(2, "big"))
                    with self.assertRaises(asyncio.TimeoutError):
                        await asyncio.wait_for(loop.sock_recvfrom(client, 128), 0.05)
            finally:
                transport.close()

        asyncio.run(exchange())
