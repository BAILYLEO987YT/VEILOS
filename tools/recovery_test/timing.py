"""timing.py FW RUNS [NEW BASE]: the kernel's own clock at the desktop task's start, two builds in turn. Run it alone.

Which 4 KiB page boundary vga_buffer's draw_cell crosses, if any, moves this by 100 ms and more under QEMU's TCG (it
can't chain translated code over one), and any change can move it. To compare two builds, build both with
#[rustc_align(2048)] on draw_cell (#![feature(fn_align)])."""
from lib import *
import statistics as st
fw=sys.argv[1]; N=int(sys.argv[2]); new,base=(sys.argv[3:]+['new','base'])[:2]; imgs={}
imgs['new']=disk('t-new-'+fw,fw,kernel=new); imgs['old']=disk('t-old-'+fw,fw,kernel=base)
r={'new':[],'old':[]}
# Killing a start as soon as it is timed is a failed start: put back the record of a good one, as most starts find it.
# Both disks get the same history first (a desktop session leaves files a start reads).
def warm(k):
    v=VM(f't-{k}-{fw}',fw,imgs[k]); v.wait('gui_refresh_task started',40); time.sleep(2.5); signin(v); v.wait('SHELL.VSH running',15); time.sleep(23); v.kill()
par([lambda k=k: warm(k) for k in imgs],2)
good=get(imgs['new'],fw,'/etc/boot.state'); assert b'phase=good' in good
for i in range(N):
    for k in (('old','new') if i%2 else ('new','old')):
        v=VM(f't-{k}-{fw}',fw,imgs[k]); v.wait('gui_refresh_task started',40); m=v.wait(r'TICKS\s+= (\d+)',10); r[k].append(int(m.group(1))); time.sleep(.2); v.kill()
        if k=='new': put(imgs[k],fw,{'/etc/boot.state':good})
for k in r: x=r[k][1:]; print(fw,k,'first',r[k][0],'then median',st.median(x),'mean %.0f sd %.0f'%(st.mean(x),st.stdev(x)),x)
