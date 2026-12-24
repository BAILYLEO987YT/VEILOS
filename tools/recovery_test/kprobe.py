# Which bytes does the keyboard interrupt read when F8 is pressed very early? Traced by QEMU itself.
from lib import *
import functools
def run(i,fw):
    n=f'kp{i}-{fw}'; img=disk(n,fw); v=VM(n,fw,img,extra=['-trace','pckbd_kbd_read_data','-trace','ps2_put_keycode','-trace','ps2_read_data','-trace','pckbd_kbd_write_command','-trace','ps2_write_keyboard','-D',f'{OUT}/{n}.trace']); v.wait('SSE enabled',40); v.key('f8'); m=v.wait('recovery screen|gui_refresh_task',40); v.kill(); os.remove(img)
    t=open(f'{OUT}/{n}.trace').read().splitlines(); k=[j for j,l in enumerate(t) if 'ps2_put_keycode' in l]; print(n,m.group(0),'read by interrupt' if v.log().split('RECOVERY')[0].count('Scancode_Queue')>1 else 'polled')
par([functools.partial(run,i,fw) for i in range(6) for fw in ('bios','uefi')],4)
