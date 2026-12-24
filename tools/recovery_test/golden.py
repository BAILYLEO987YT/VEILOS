import threading; from vm import *
def run(fw):
    src=f'{S}/base/veilos-{fw}-disk.img'; dst=f'{S}/base/gold-{fw}.img'
    subprocess.run(['cp','--sparse=always',src,dst],check=True)
    vm=VM(f'gold-{fw}',fw,dst); vm.wait('gui_refresh_task started',55); time.sleep(3)
    vm.key('ret'); time.sleep(.5)
    vm.text('ann'); vm.key('ret'); vm.key('ret'); time.sleep(.5)
    vm.text('secret99'); vm.key('ret'); vm.text('secret99'); vm.key('ret'); time.sleep(.7)
    vm.key('ret'); time.sleep(.7); vm.shot('w4'); vm.key('ret'); vm.wait('recovery key',20); time.sleep(1); vm.shot('w5'); vm.key('ret')
    vm.wait('config.vsh loaded',20); time.sleep(6); vm.shot('desk')
    vm.key('meta_l'); time.sleep(1); vm.shot('menu')
    if fw=='uefi':
        vm.key('esc')
    # sign out to be tidy, then ACPI power button
    vm.cmd('system_powerdown'); 
    try: vm.p.wait(25)
    except Exception: print(fw,'did not power off'); vm.shot('stuck'); vm.kill()
    print(fw, 'seclog:', re.findall(r'\[SECLOG\].*', vm.log())[-6:])
ts=[threading.Thread(target=run,args=(f,)) for f in ('bios','uefi')]
[t.start() for t in ts]; [t.join() for t in ts]
