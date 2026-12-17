"""Isolated A/B for rs-desktop. No SwitchDesktop, shell registration or global input."""
import argparse
import ctypes as c
import ctypes.wintypes as w
import csv
import json
import os
import hashlib
from pathlib import Path
import statistics
import time
import uuid

u, k, g = (c.WinDLL(name, use_last_error=True) for name in ('user32','kernel32','gdi32'))
P = c.c_void_p
for fun in (u.CreateDesktopW, u.FindWindowW, u.FindWindowExW, u.GetDC, g.CreateCompatibleDC,
            g.CreateCompatibleBitmap, g.SelectObject, u.GetThreadDesktop):
    fun.restype = P
class SI(c.Structure):
    _fields_ = [('cb',w.DWORD),('reserved',P),('desktop',w.LPWSTR),('title',P),
                ('pad',w.DWORD*8),('show',w.WORD),('cbReserved',w.WORD),('rest',P*4)]
class PI(c.Structure):
    _fields_ = [('process',P),('thread',P),('pid',w.DWORD),('tid',w.DWORD)]
class Counters(c.Structure):
    _fields_ = [('cb',w.DWORD),('faults',w.DWORD),('peak',c.c_size_t),('ws',c.c_size_t),
                ('other',c.c_size_t*6),('private',c.c_size_t),('private_ws',c.c_size_t),('shared',c.c_size_t)]
def check(ok):
    if not ok:
        raise c.WinError(c.get_last_error())
    return ok
def sample(h):
    mem = Counters()
    mem.cb = c.sizeof(mem)
    check(k.K32GetProcessMemoryInfo(h,c.byref(mem),mem.cb))
    ts = [c.c_ulonglong() for _ in range(4)]
    check(k.GetProcessTimes(h,*(c.byref(t) for t in ts)))
    cycles = c.c_ulonglong()
    check(k.QueryProcessCycleTime(h,c.byref(cycles)))
    return [time.perf_counter(),sum(t.value for t in ts[2:]),cycles.value,mem.ws,mem.private,mem.private_ws,mem.peak]
def capture(hwnd,path):
    from PIL import Image
    r = w.RECT()
    check(u.GetWindowRect(hwnd,c.byref(r)))
    width,height = r.right-r.left, r.bottom-r.top
    dc = P(check(u.GetDC(hwnd)))
    copy = P(check(g.CreateCompatibleDC(dc)))
    bm = P(check(g.CreateCompatibleBitmap(dc,width,height)))
    old = P(g.SelectObject(copy,bm))
    try:
        check(u.PrintWindow(hwnd,copy,2))
        g.SelectObject(copy,old)
        header = (c.c_int*10)(40,width,-height,0x200001)
        pixels = c.create_string_buffer(width*height*4)
        check(g.GetDIBits(copy,bm,0,height,pixels,c.byref(header),0))
        Image.frombytes('RGB',(width,height),pixels.raw,'raw','BGRX').save(path)
    finally:
        g.DeleteObject(bm)
        g.DeleteDC(copy)
        u.ReleaseDC(hwnd,dc)
def measure(h,hwnd,phase):
    samples = [sample(h)]
    if phase == 'paint':
        for _ in range(args.frames):
            check(u.RedrawWindow(hwnd,None,None,0x185)) # invalidate, erase, all children, now
            check(u.SendMessageTimeoutW(hwnd,0,0,0,2,2500,None))
    else:
        for _ in range(args.seconds*2):
            time.sleep(.5)
            samples.append(sample(h))
    samples.append(sample(h))
    first,last = samples[0],samples[-1]
    dt = last[0]-first[0]
    cpu = (last[1]-first[1])/10000
    return dict(phase=phase,wall_s=round(dt,4),cpu_ms=cpu,
        cpu_pct=round(cpu/10/dt/os.cpu_count(),5),cycles=last[2]-first[2],
        **{name:round(statistics.median(x[i] for x in samples)/2**20,4)
           for i,name in enumerate(['ws_mib','private_mib','private_ws_mib','peak_ws_mib'],3)})
def trial(exe, mode, pair):
    name = 'EcoTest'+uuid.uuid4().hex
    orig = P(u.GetThreadDesktop(k.GetCurrentThreadId()))
    desktop = P(check(u.CreateDesktopW(name,None,None,0,0x1ff,None)))
    si,pi = SI(), PI()
    si.cb,si.desktop = c.sizeof(si),name
    try:
        check(u.SetThreadDesktop(desktop))
        switch = '--eco-preview' if args.preview else '--desktop'
        cmd = c.create_unicode_buffer('"'+str(exe)+'" '+switch)
        check(k.CreateProcessW(str(exe),cmd,None,None,False,0,None,str(args.project),c.byref(si),c.byref(pi)))
        handle = P(pi.process)
        deadline = time.monotonic()+55
        while True:
            if k.WaitForSingleObject(handle,0) == 0:
                raise RuntimeError('test instance exited')
            hwnd = P(u.FindWindowW('EcoPreview','Terminal Eco') if args.preview else u.FindWindowW('Progman','rs-desktop'))
            if hwnd and u.IsWindowVisible(hwnd):
                break
            if time.monotonic()>deadline:
                raise TimeoutError('rs-desktop')
            time.sleep(.1)
        pid = w.DWORD()
        u.GetWindowThreadProcessId(hwnd,c.byref(pid))
        assert pid.value == pi.pid
        time.sleep(2)
        edit = P(u.FindWindowExW(hwnd,None,'Edit',None))
        assert bool(edit) == (mode=='eco'), (mode,edit)
        def add(phase):
            row = dict(pair=pair,mode=mode,**measure(handle,hwnd,phase))
            print(row,flush=True)
            data.append(row)
            (args.out/'samples.json').write_text(json.dumps(data,indent=2))
        add('idle')
        add('paint')
        if mode=='eco' and args.ui:
            capture(hwnd,args.out/'home.png')
            u.SendMessageW(edit,0x000c,0,'bench')
            time.sleep(2)
            u.PostMessageW(edit,0x100,0x72,0)
            time.sleep(2)
            capture(hwnd,args.out/'search.png')
            u.PostMessageW(edit,0x100,0x28,0)
            time.sleep(1)
            capture(hwnd,args.out/'next.png')
            u.PostMessageW(edit,0x100,0x1b,0)
            time.sleep(.4)
            capture(hwnd,args.out/'back.png')
            assert u.GetWindowTextLengthW(edit) == 0
            from PIL import Image, ImageChops
            with Image.open(args.out/'home.png') as home, Image.open(args.out/'back.png') as back:
                diff=ImageChops.difference(home,back).getbbox()
                if diff:
                    # Only a blinking native caret at the start of the empty edit may vary.
                    win,field=w.RECT(),w.RECT()
                    check(u.GetWindowRect(hwnd,c.byref(win)))
                    check(u.GetWindowRect(edit,c.byref(field)))
                    assert field.left-win.left-1 <= diff[0] < diff[2] <= field.left-win.left+18, diff
                    assert field.top-win.top-1 <= diff[1] < diff[3] <= field.bottom-win.top+1, diff
            assert (args.out/'search.png').read_bytes() != (args.out/'next.png').read_bytes()
            assert k.WaitForSingleObject(handle,0) == 258
            if args.preview:
                u.PostMessageW(hwnd,0x10,0,0)
                assert k.WaitForSingleObject(handle,3000) == 0
    finally:
        if pi.process:
            k.TerminateProcess(P(pi.process),0)
            k.WaitForSingleObject(P(pi.process),3000)
            k.CloseHandle(P(pi.thread))
            k.CloseHandle(P(pi.process))
        check(u.SetThreadDesktop(orig))
        check(u.CloseDesktop(desktop))

if __name__=='__main__':
    parser=argparse.ArgumentParser()
    parser.add_argument('out',type=Path)
    parser.add_argument('--classic',type=Path)
    parser.add_argument('--eco',type=Path)
    parser.add_argument('--project',type=Path,default=Path.cwd())
    parser.add_argument('--seconds',type=int,default=12)
    parser.add_argument('--pairs',type=int,default=4)
    parser.add_argument('--frames',type=int,default=30)
    parser.add_argument('--ui',action='store_true')
    parser.add_argument('--preview',action='store_true')
    args=parser.parse_args()
    args.project=args.project.resolve()
    args.out.mkdir(exist_ok=True,parents=True)
    os.environ['WINRUST_ECO_PROJECT']=str(args.project)
    if args.preview and args.classic:
        parser.error("preview applies only to the Eco executable")
    info=dict(logical_processors=os.cpu_count(),idle_seconds=args.seconds,pairs=args.pairs,
              paints=args.frames,hashes={k:hashlib.sha256(path.read_bytes()).hexdigest()
                 for k,path in [('classic',args.classic),('eco',args.eco)] if path})
    (args.out/'run.json').write_text(json.dumps(info,indent=2))
    data=[]
    u.SetProcessDpiAwarenessContext(P(-4))
    for i in range(args.pairs):
        for mode in (['classic','eco'] if i%2==0 else ['eco','classic']):
            exe = getattr(args,mode)
            if exe:
                trial(exe.resolve(strict=True),mode,i)
    with (args.out/'samples.csv').open('w',newline='') as f:
        out=csv.DictWriter(f,fieldnames=data[0].keys())
        out.writeheader()
        out.writerows(data)
