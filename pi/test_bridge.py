import asyncio
import struct
import unittest
from bridge import Bridge, mouse_reports
from gadget import KEYBOARD, MOUSE

class FakeHID:
    def __init__(self):self.pending_release=False;self.fault='';self.usb=True;self.releases=0
    def ready(self):return self.usb
    async def release(self):self.releases+=1;self.pending_release=False

class BridgeTests(unittest.TestCase):
    def test_relative_motion_and_scroll_preserved_when_split(self):
        reports=list(mouse_reports(31,80000,-90000,400,-300))
        decoded=[struct.unpack('<Bhhbb',r) for r in reports]
        self.assertEqual([sum(r[i] for r in decoded) for i in range(1,5)],[80000,-90000,400,-300])
        self.assertTrue(all(len(r)==7 for r in reports))
        self.assertTrue(all(r[0]==31 for r in decoded))
    def test_mac_refused_without_usb_or_live_client(self):
        async def run():
            b=Bridge({'token':'test'},False);b.hid=FakeHID()
            await b.select('mac');self.assertEqual(b.target,'windows')
            b.client=object();b.last_seen=__import__('time').monotonic();b.hid.usb=False
            await b.select('mac');self.assertEqual(b.target,'windows')
        asyncio.run(run())
    def test_switch_releases_held_keys(self):
        async def run():
            b=Bridge({'token':'test'},False);b.hid=FakeHID();b.client=object();b.last_seen=__import__('time').monotonic()
            await b.select('mac');self.assertEqual(b.target,'mac')
            await b.select('windows');self.assertEqual(b.target,'windows');self.assertEqual(b.hid.releases,2)
        asyncio.run(run())
    def test_descriptors_have_no_report_id_prefix(self):
        self.assertEqual(len(KEYBOARD),63)
        self.assertTrue(MOUSE.endswith(b'\xc0\xc0'))

if __name__=='__main__':unittest.main()
