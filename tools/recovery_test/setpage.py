from suite3 import *
import sys
def run(fw,pts):
    n='set-'+fw; img=disk(n,fw); v=boot(n,fw,img); desktop(v); v.key('meta_l'); time.sleep(.8)
    for _ in range(8): v.key('down')
    v.key('ret'); time.sleep(1.5); v.shot('p0')
    for i,p in enumerate(pts): mouse(v,*p); v.shot(f'h{i}'); click(v); time.sleep(1); v.shot(f'c{i}')
    if len(pts)>=3: m=v.wait('starting in safe mode',30); up=v.wait('gui_refresh',30); time.sleep(3); v.shot('safe'); ok('Settings: Restart in safe mode',fw,safe=bool(m and up))
    v.kill(); os.remove(img)
run(sys.argv[1],eval(sys.argv[2]))
