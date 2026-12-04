#!/usr/bin/env python3
"""Authenticated TLS input receiver and physical target selector (Python 3.7+)."""
import argparse
import asyncio
import errno
import hmac
import json
import logging
import os
from pathlib import Path
import signal
import socket
import ssl
import struct
import time
from discovery import Discovery, PORT as DISCOVERY_PORT
from pair import consume

LOG=logging.getLogger('pi-kvm')

def mouse_reports(buttons,dx,dy,wheel=0,pan=0):
    # Split large relative movement/wheel values instead of losing distance.
    while True:
        x=max(-32767,min(32767,dx));y=max(-32767,min(32767,dy))
        w=max(-127,min(127,wheel));p=max(-127,min(127,pan))
        yield struct.pack('<Bhhbb',buttons&31,x,y,w,p)
        dx-=x;dy-=y;wheel-=w;pan-=p
        if not any((dx,dy,wheel,pan)): break

class HID:
    def __init__(self):
        self.fds={};self.pending_release=True;self.fault=''
    def configured(self):
        return any(p.read_text().strip()=='configured' for p in Path('/sys/class/udc').glob('*/state'))
    def ready(self):
        return self.configured() and Path('/dev/hidg0').exists() and Path('/dev/hidg1').exists() and not self.fault
    async def write(self,kind,report):
        if kind not in self.fds:
            self.fds[kind]=os.open('/dev/hidg'+str(kind),os.O_WRONLY|os.O_NONBLOCK)
        deadline=time.monotonic()+.06
        while True:
            try:
                count=os.write(self.fds[kind],report)
                if count!=len(report): raise OSError('Incomplete HID report')
                return
            except OSError as exc:
                if exc.errno in (errno.EAGAIN,errno.EWOULDBLOCK) and time.monotonic()<deadline:
                    await asyncio.sleep(.002);continue
                raise
    async def release(self):
        self.pending_release=True
        if not self.configured(): return
        try:
            await self.write(0,b'\0'*8);await self.write(1,b'\0'*7)
            self.pending_release=False;self.fault=''
        except OSError:
            # Keep retrying after reconnection, before accepting any input.
            for fd in self.fds.values(): os.close(fd)
            self.fds.clear()
    def close(self):
        for fd in self.fds.values(): os.close(fd)
        self.fds.clear()

class Bridge:
    def __init__(self,config,ui=True,config_path=None):
        self.config=config;self.hid=HID();self.target='windows'
        self.config_path = config_path
        self.client=None;self.last_seen=0;self.lock=asyncio.Lock();self.ui=None;self.buttons=None
        self.address='NO NETWORK';self.last_ip=0;self.last_render=None
        if ui:
            from display import Display,Buttons
            try: self.ui=Display()
            except Exception: LOG.exception('Display unavailable')
            try: self.buttons=Buttons()
            except Exception: LOG.exception('Buttons unavailable')
    def connected(self):
        return self.client is not None and time.monotonic()-self.last_seen<.8
    def status(self):
        ready=self.hid.ready() and not self.hid.pending_release
        return dict(type='status',target=self.target,ready=ready,connected=self.connected(),fault=self.hid.fault)
    async def select(self,target):
        if target not in ('windows','mac'): return
        if target=='mac' and (not self.connected() or not self.hid.ready() or self.hid.pending_release): return
        if target!=self.target:
            self.target='windows'
            await self.hid.release()
            if target=='mac' and not self.hid.pending_release:self.target='mac'
            LOG.info('Target: %s',self.target)
    async def periodic(self):
        tick=0
        while True:
            async with self.lock:
                if self.target=='mac' and (not self.connected() or not self.hid.ready()):
                    self.target='windows';await self.hid.release()
                if self.hid.pending_release: await self.hid.release()
                if self.buttons:
                    action=self.buttons.poll()
                    if action: await self.select(('windows' if self.target=='mac' else 'mac') if action=='toggle' else action)
            if tick%4==0:
                if time.monotonic()-self.last_ip>10:
                    try:
                        with socket.socket(socket.AF_INET,socket.SOCK_DGRAM) as s:
                            peer=self.client.get_extra_info('peername')[0] if self.client else '192.0.2.1'
                            s.connect((peer,9));self.address=s.getsockname()[0]
                    except OSError:self.address='NO NETWORK'
                    self.last_ip=time.monotonic()
                if self.ui:
                    try:
                        snapshot=(self.target,self.connected(),self.status()['ready'],self.address)
                        if snapshot!=self.last_render:
                            self.ui.render(*snapshot);self.last_render=snapshot
                    except Exception:LOG.exception('Display render failed')
            tick+=1;await asyncio.sleep(.025)
    async def status_sender(self,writer):
        while True:
            writer.write((json.dumps(self.status(),separators=(',',':'))+'\n').encode())
            await asyncio.wait_for(writer.drain(),.5)
            await asyncio.sleep(.1)
    async def session(self,reader,writer):
        sender=None;owned=False
        try:
            raw=await asyncio.wait_for(reader.readline(),5)
            hello=json.loads(raw)
            if not isinstance(hello, dict):
                return
            if hello.get("type") == "pair":
                if self.config_path is not None and consume(self.config_path, hello.get("secret")):
                    response = {"type": "paired", "token": self.config["token"]}
                else:
                    response = {"type": "pair_denied"}
                writer.write(json.dumps(response).encode() + b"\n")
                await asyncio.wait_for(writer.drain(), 1)
                return
            token = hello.get("token")
            if hello.get('type') != 'auth' or not isinstance(token, str) or not hmac.compare_digest(token.encode(), self.config['token'].encode()):
                return
            if self.client is not None:return
            self.client=writer;self.last_seen=time.monotonic();owned=True
            LOG.info('Local client connected: %s',writer.get_extra_info('peername'))
            sender=asyncio.ensure_future(self.status_sender(writer))
            while True:
                raw=await asyncio.wait_for(reader.readline(),.8)
                if not raw:break
                msg=json.loads(raw)
                if not isinstance(msg,dict):raise ValueError('Expected object')
                kind=msg.get('type');self.last_seen=time.monotonic()
                async with self.lock:
                    if kind=='select':await self.select(msg.get('target'))
                    elif kind=='release':
                        await self.hid.release()
                    elif self.target=='mac' and self.hid.ready() and not self.hid.pending_release:
                        if kind=='key':
                            report=msg.get('report')
                            if not isinstance(report,list) or len(report)!=8 or any(type(x)!=int or x<0 or x>255 for x in report):raise ValueError('Invalid keyboard report')
                            if report[1]!=0:raise ValueError('Reserved byte must be zero')
                            await self.hid.write(0,bytes(report))
                        elif kind=='mouse':
                            vals=[msg.get(k,0) for k in ('buttons','dx','dy','wheel','pan')]
                            if any(type(x)!=int or abs(x)>100000 for x in vals) or not 0<=vals[0]<=31:raise ValueError('Invalid mouse report')
                            for report in mouse_reports(*vals):await self.hid.write(1,report)
        except (OSError,ValueError,asyncio.TimeoutError,asyncio.IncompleteReadError) as exc:
            LOG.info('Session ended: %s',exc)
        finally:
            if sender:
                sender.cancel()
                try:await sender
                except (asyncio.CancelledError,Exception):pass
            if owned:
                async with self.lock:
                    self.target='windows';self.client=None;await self.hid.release()
            writer.close()
            try:await writer.wait_closed()
            except (OSError,AttributeError):pass
    async def run(self):
        ctx=ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        ctx.minimum_version=ssl.TLSVersion.TLSv1_2
        ctx.load_cert_chain(self.config['cert'],self.config['key'])
        server=await asyncio.start_server(self.session,self.config.get('bind','0.0.0.0'),self.config.get('port',24850),ssl=ctx,limit=4096)
        discovery = None
        if self.config.get('discovery', True) and self.config.get('bind', '0.0.0.0') == '0.0.0.0':
            try:
                discovery, _ = await asyncio.get_running_loop().create_datagram_endpoint(
                    lambda: Discovery(self.config.get('port',24850)),
                    local_addr=('0.0.0.0', DISCOVERY_PORT),
                )
            except OSError as exc:
                LOG.warning('LAN discovery unavailable: %s', exc)
        LOG.info('Listening with TLS on port %s',self.config.get('port',24850))
        periodic=asyncio.ensure_future(self.periodic())
        stop=asyncio.Event()
        for sig in (signal.SIGINT,signal.SIGTERM):asyncio.get_running_loop().add_signal_handler(sig,stop.set)
        try:await stop.wait()
        finally:
            if discovery is not None:
                discovery.close()
            self.target='windows';await self.hid.release();self.hid.close()
            server.close();await server.wait_closed();periodic.cancel()
            if self.client:self.client.close()
            if self.buttons:self.buttons.close()
            if self.ui:self.ui.close()

if __name__=='__main__':
    p=argparse.ArgumentParser();p.add_argument('--config',default='/etc/pi-kvm/config.json');p.add_argument('--no-ui',action='store_true');args=p.parse_args()
    logging.basicConfig(level=logging.INFO,format='%(asctime)s %(message)s')
    asyncio.run(Bridge(json.loads(Path(args.config).read_text()),not args.no_ui,args.config).run())
