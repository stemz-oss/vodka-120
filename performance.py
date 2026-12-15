"""Optional VODKA 120 GPU logger. Reads NVML counters in a separate process."""
import csv
import ctypes as c
from ctypes import wintypes as w
import json
import os
from pathlib import Path
import subprocess
import sys
import time
import traceback
import winreg

ROOT=Path(__file__).resolve().parent
LOGS=ROOT/'logs'
EXE=ROOT/'vodka-water60.exe'
LAUNCHER=ROOT/'vodka-launcher.exe'
FIELDS='qpc,util_pct,memory_busy_pct,graphics_mhz,vram_mib,power_w,temp_c,pstate'.split(',')
SYS=Path(os.environ['SystemRoot'])/'System32'
K=c.WinDLL('kernel32',use_last_error=True)
K.OpenProcess.argtypes=[w.DWORD,w.BOOL,w.DWORD]
K.OpenProcess.restype=w.HANDLE
K.QueryFullProcessImageNameW.argtypes=[w.HANDLE,w.DWORD,w.LPWSTR,c.POINTER(w.DWORD)]
K.WaitForSingleObject.argtypes=[w.HANDLE,w.DWORD]
K.CloseHandle.argtypes=[w.HANDLE]
K.QueryPerformanceCounter.argtypes=[c.POINTER(c.c_longlong)]
def qpc():
    out=c.c_longlong()
    if not K.QueryPerformanceCounter(c.byref(out)):raise c.WinError(c.get_last_error())
    return out.value

class Util(c.Structure):
    _fields_=[('gpu',w.DWORD),('memory',w.DWORD)]

class Memory(c.Structure):
    _fields_=[('total',c.c_ulonglong),('free',c.c_ulonglong),('used',c.c_ulonglong)]

class Monitor:
    def __init__(self):
        self.dll=c.CDLL(str(SYS/'nvml.dll'),winmode=0x800)
        if self.dll.nvmlInit_v2()!=0:raise RuntimeError('NVML unavailable')
        try:
            count=c.c_uint()
            if self.dll.nvmlDeviceGetCount_v2(c.byref(count)): raise RuntimeError('Cannot enumerate NVIDIA GPUs')
            for i in range(count.value):
                dev=c.c_void_p()
                name=c.create_string_buffer(128)
                if self.dll.nvmlDeviceGetHandleByIndex_v2(i,c.byref(dev)): continue
                if self.dll.nvmlDeviceGetName(dev,name,len(name)): continue
                if b'RTX ' in name.value:
                    self.dev=dev
                    self.name=name.value.decode('ascii',errors='replace')
                    return
            raise RuntimeError('NVIDIA RTX GPU not found')
        except Exception:
            self.close()
            raise
    def close(self):self.dll.nvmlShutdown()
    def value(self,key,*args):
        result=c.c_uint()
        f=getattr(self.dll,'nvmlDeviceGet'+key,None)
        if f and f(self.dev,*args,c.byref(result))==0:return result.value
        return None
    def sample(self):
        start=qpc()
        u,mem=Util(),Memory()
        util=self.dll.nvmlDeviceGetUtilizationRates(self.dev,c.byref(u))==0
        vram=self.dll.nvmlDeviceGetMemoryInfo(self.dev,c.byref(mem))==0
        power=self.value('PowerUsage')
        return [start,u.gpu if util else None,u.memory if util else None,self.value('ClockInfo',0),
                round(mem.used/1048576,1) if vram else None,power/1000 if power is not None else None,
                self.value('Temperature',0),self.value('PerformanceState')]

def active_plan():
    try:
        with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE,r'SYSTEM\CurrentControlSet\Control\Power\User\PowerSchemes') as h:
            return winreg.QueryValueEx(h,'ActivePowerScheme')[0]
    except OSError:return 'unknown'

def open_runner(pid,expected):
    # Only ask for identity and process lifetime, never read process memory.
    h=K.OpenProcess(0x100000|0x1000,False,pid)
    if not h:return None
    image=c.create_unicode_buffer(32768)
    n=w.DWORD(len(image))
    if K.QueryFullProcessImageNameW(h,0,image,c.byref(n)) and Path(image.value)==expected:
        return h
    K.CloseHandle(h)
    return None

def watch(h,monitor,path):
    with path.open('x',newline='',encoding='ascii') as fp:
        rows=csv.writer(fp)
        rows.writerow(FIELDS)
        while K.WaitForSingleObject(h,0)==0x102:
            rows.writerow(monitor.sample())
            fp.flush()
            if K.WaitForSingleObject(h,500)!=0x102:break

def settings():
    cfg=json.loads((ROOT/'launcher-config.json').read_bytes())
    if Path(cfg['paths']['larpExe'])!=EXE or not EXE.is_file() or not LAUNCHER.is_file():
        raise RuntimeError('The portable launcher or its configured runner has changed.')
    mode=os.environ.get('LARP_WATER_TRIAL','40x3')
    if mode not in ('40x3','30x4'):
        raise RuntimeError('Expected 40x3 or 30x4.')
    env=dict(os.environ,LARP_WATER_TRIAL=mode,LARP_WATER_FLOW='1',LARP_THIN_TRACE_MS='15')
    # Keep frame timing and hardware data. Skip heavy per-draw and audio probes.
    for key in ('LARP_CARD_TIMES','LARP_AUDIO_TIMING','LARP_WATER_SPEECH'):
        env.pop(key,None)
    return env
def launch():
    env=settings()
    known=set(LOGS.glob('flow-*.csv'))
    p=subprocess.Popen([str(LAUNCHER)],cwd=ROOT,env=env)
    # A user may leave the launcher open without pressing Play. Stop looking
    # on close or after 20 minutes. The launcher and game are never stopped.
    deadline=time.monotonic()+1200
    while p.poll() is None and time.monotonic()<deadline:
        for f in sorted(set(LOGS.glob('flow-*.csv'))-known,reverse=True):
            pid=f.stem.rsplit('-',1)[-1]
            if not pid.isdecimal() or not 1<=int(pid)<2**32:continue
            h=open_runner(int(pid),EXE)
            if not h:
                known.add(f)
                continue
            known.add(f)
            try:
                monitor=Monitor()
                try:
                    path=LOGS/f'gpu-{pid}.csv'
                    if path.exists():path=LOGS/f'gpu-{f.stem[5:]}.csv'
                    plan=active_plan()
                    with (LOGS/f'plan-{f.stem[5:]}.txt').open('x') as info:
                        info.write(f'{monitor.name}\nAt start {plan}\n')
                        info.flush()
                        watch(h,monitor,path)
                        info.write(f'At exit {active_plan()}\n')
                finally:monitor.close()
            finally:K.CloseHandle(h)
            # Re-arm for a second Play in this launcher. No device is sampled
            # while idle, and the timer is measured from the runner's exit.
            deadline=time.monotonic()+1200
            break
        time.sleep(.5)
if __name__=='__main__':
    if sys.argv[1:]==['--check']:
        child=settings()
        print('Trial',child['LARP_WATER_TRIAL'],'Frame timing on, heavy per-draw profiling off')
        m=Monitor()
        try:print(m.name, active_plan(),dict(zip(FIELDS,m.sample())))
        finally:m.close()
    elif len(sys.argv)==1:
        try:launch()
        except Exception:
            (LOGS/'performance-launch-error.txt').write_text(traceback.format_exc(),encoding='utf8')
    else:raise SystemExit('Expected --check or no arguments')
