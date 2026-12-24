from lib import *
def run(fw):
    img=f'{S}/base/gold-{fw}.img'; v=VM('bob-'+fw,fw,img); v.wait('gui_refresh_task started',40); time.sleep(3); signin(v); v.wait('SHELL.VSH running',15); time.sleep(4)
    v.key('meta_l'); time.sleep(.6); v.key('down'); time.sleep(.2); v.key('ret'); time.sleep(2.5); v.text('useradd bob standard\n'); time.sleep(1.5); v.shot('a'); v.text('bobpass77\n'); time.sleep(1); v.text('bobpass77\n'); time.sleep(3); v.shot('b')
    v.cmd('system_powerdown')
    try: v.p.wait(25)
    except Exception: print('kill'); v.kill()
    print(fw,[l[:80] for l in get(img,fw,'/etc/users2.vdb').decode().splitlines()])
par([lambda:run('uefi'),lambda:run('bios')],2)
