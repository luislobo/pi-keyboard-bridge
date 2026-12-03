"""128x128 framebuffer UI; reuses the existing Waveshare fbcp driver."""
import fcntl
import mmap
import os
import socket
import struct
import time

# Compact 5x7 bitmap font, rendered without Pillow or a package install.
FONT = {
'A':'0E11111F111111','B':'1E11111E11111E','C':'0E11101010110E','D':'1E11111111111E',
'E':'1F10101E10101F','F':'1F10101E101010','G':'0E11101711110F','H':'1111111F111111',
'I':'0E04040404040E','J':'0702020212120C','K':'11121418141211','L':'1010101010101F',
'M':'111B1515111111','N':'11191513111111','O':'0E11111111110E','P':'1E11111E101010',
'Q':'0E11111115120D','R':'1E11111E141211','S':'0F10100E01011E','T':'1F040404040404',
'U':'1111111111110E','V':'11111111110A04','W':'11111115151B11','X':'11110A040A1111',
'Y':'11110A04040404','Z':'1F01020408101F','0':'0E11131519110E','1':'040C040404040E',
'2':'0E11010204081F','3':'1E01010601011E','4':'02060A121F0202','5':'1F101E0101110E',
'6':'0610101E11110E','7':'1F010204080808','8':'0E11110E11110E','9':'0E11110F01010C',
'.':'00000000000C0C',':':'000C0C000C0C00','-':'0000001F000000','/':'01010204081010',
'>':'10080402040810','<':'01020408040201','!':'04040404040004',' ':'00000000000000',
'?':'0E110102040004','+':'0004041F040400','%':'19190204081313'}

class Display:
    def __init__(self):
        self.fd = os.open('/dev/fb0', os.O_RDWR)
        raw = bytearray(160); fcntl.ioctl(self.fd, 0x4600, raw, True)
        vals = struct.unpack_from('8I', raw)
        self.w,self.h = vals[0:2]; self.bpp = vals[6]
        if self.bpp != 32 or (self.w,self.h) != (128,128):
            raise RuntimeError('Expected the existing 128x128 32-bit framebuffer')
        self.offsets = [struct.unpack_from('I', raw, n)[0] for n in (32,44,56)]
        self.stride = int(open('/sys/class/graphics/fb0/stride').read())
        self.fb = mmap.mmap(self.fd, self.stride*self.h, mmap.MAP_SHARED, mmap.PROT_WRITE|mmap.PROT_READ)
        self.buffer = bytearray(self.stride*self.h)
        self.tty = None
        try:
            self.tty = os.open('/dev/tty1', os.O_RDWR)
            fcntl.ioctl(self.tty, 0x4B3A, 1) # KD_GRAPHICS; keep console from overwriting UI
        except OSError: pass
    def color(self,rgb):
        return struct.pack('<I',sum(c<<o for c,o in zip(rgb,self.offsets)))
    def rect(self,x,y,w,h,rgb):
        line=self.color(rgb)*w
        for yy in range(y,min(y+h,self.h)):
            off=yy*self.stride+x*4; self.buffer[off:off+w*4]=line
    def text(self,x,y,text,rgb=(230,235,245),scale=1):
        for ch in text.upper():
            glyph=bytes.fromhex(FONT.get(ch,FONT['?']))
            for row,bits in enumerate(glyph):
                for col in range(5):
                    if bits & (1<<(4-col)): self.rect(x+col*scale,y+row*scale,scale,scale,rgb)
            x+=6*scale
    def render(self,target,connected,ready,address,battery=None):
        self.rect(0,0,128,128,(10,15,25))
        self.text(7,6,'KEYBOARD + MOUSE')
        self.rect(0,19,128,1,(50,65,85))
        self.rect(4,25,120,25,(20,91,65) if target=='windows' else (25,35,50))
        self.text(12,32,'LOCAL',scale=2)
        self.rect(4,54,120,25,(30,88,145) if target=='mac' else (25,35,50))
        self.text(12,61,'USB TARGET',scale=1)
        self.text(5,86,'PC '+('CONNECTED' if connected else 'OFFLINE'),(100,220,165) if connected else (255,180,90))
        self.text(5,97,'USB '+('READY' if ready else 'NOT CONNECTED'))
        self.text(5,109,address[:21],(150,165,185))
        self.text(5,120,'1:LOCAL 2:USB 3:LOCAL',(140,155,175))
        self.fb[:]=self.buffer
    def close(self):
        if self.tty is not None:
            try: fcntl.ioctl(self.tty,0x4B3A,0)
            except OSError: pass
            os.close(self.tty)
        self.fb.close(); os.close(self.fd)

class Buttons:
    PINS={6:'windows',5:'windows',19:'mac',26:'mac',13:'toggle',21:'windows',20:'mac',16:'windows'}
    def __init__(self):
        import RPi.GPIO as GPIO
        self.gpio=GPIO; GPIO.setwarnings(False); GPIO.setmode(GPIO.BCM)
        for pin in self.PINS: GPIO.setup(pin,GPIO.IN,pull_up_down=GPIO.PUD_UP)
        self.previous={pin:GPIO.input(pin) for pin in self.PINS}
        self.last=0
    def poll(self):
        result=None; now=time.monotonic()
        for pin,action in self.PINS.items():
            value=self.gpio.input(pin)
            if value==0 and self.previous[pin]==1 and now-self.last>.18:
                result=action;self.last=now
            self.previous[pin]=value
        return result
    def close(self): self.gpio.cleanup(list(self.PINS))
