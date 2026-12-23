import os; os.environ.setdefault('VKERN', os.environ['VEILOS_TEST_DIR']+'/new')
from survey import *
import vm as V
def disk(name, fw, files={}, rm=(), fresh=False):
    """New kernel in front of the golden volume (accounts ann=admin, bob=standard)."""
    img=f'{OUT}/{name}.img'; new=f'{S}/new/veilos-{fw}-disk.img'
    subprocess.run(['cp','--sparse=always',new if fresh else f'{S}/base/gold-{fw}.img',img],check=True)
    if not fresh:
        assert off(fw,new)==off(fw,img), 'volume moved'
        subprocess.run(['dd',f'if={new}',f'of={img}','bs=1M',f'count={off(fw,img)}','iflag=count_bytes','conv=notrunc,sparse','status=none'],check=True)
        subprocess.run(['dd',f'if={new}',f'of={img}','bs=1M',f'count={off(fw,img)}','iflag=count_bytes','conv=notrunc','status=none'],check=True)
        put(img,fw,{'/SETTINGS.VSH':open(STO+'SETTINGS.VSH','rb').read()})
    put(img,fw,files,rm); return img
state=lambda img,fw:(get(img,fw,'/etc/boot.state') or b'').rstrip(b'\0').decode()
def signin(v,pw='secret99',user=None):
    v.key('ret'); time.sleep(.6); v.text(pw); v.key('ret')
def rec_signin(v,user='ann',pw='secret99'):
    v.text(user); v.key('ret'); v.text(pw); v.key('ret'); time.sleep(1.2)
def fails(fw): return
def par(fns,n=3):
    with cf.ThreadPoolExecutor(n) as ex:
        fs=[(f,ex.submit(f)) for f in fns]
        for f,r in fs:
            try: r.result()
            except Exception as e: import traceback; print('EXC',getattr(f,'__name__',f),repr(e)); traceback.print_exc(limit=3)
