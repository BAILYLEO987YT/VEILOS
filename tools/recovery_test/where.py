"""Where the start time goes: each serial line's arrival, new against base (medians, ms after the volume's mount and between lines)."""
from lib import *
import statistics as st
fw=sys.argv[1]; N=int(sys.argv[2])
MARKS=['SSE enabled','Storage -> ahci',': the VEILOS volume','RECOVERY\\] build','a crash will be saved','time zone','Network -> ','Display -> ','exec::dll','users::init','gui::desktop::init','fonts:','All subsystems','gui_refresh_task started']
res={}
for k,kern in (('new','new'),('old','base')):
    img=disk(f'w-{k}-{fw}',fw,kernel=kern); good=None; runs=[]
    for i in range(N+1):
        v=VM(f'w-{k}-{fw}',fw,img); t={}; b=''; f=None
        while 'gui_refresh_task started' not in b and time.time()-v.t0<40:
            try: f=f or open(v.serial,errors='replace')
            except OSError: continue
            c=f.read()
            if c:
                b+=c; now=time.time()
                for m in MARKS:
                    if m not in t and re.search(m,b): t[m]=now
            time.sleep(.0005)
        if i==0: time.sleep(7)
        v.kill()
        if k=='new':
            if i==0: good=get(img,fw,'/etc/boot.state')
            else: put(img,fw,{'/etc/boot.state':good})
        if i: runs.append(t)
    res[k]=runs
base=MARKS[0]
for m in MARKS: print('%-28s'%m,*['%s %7.1f'%(k,1000*st.median(r[m]-r[base] for r in res[k])) if all(m in r for r in res[k]) else k+'       -' for k in ('old','new')])
