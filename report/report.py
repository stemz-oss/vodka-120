"""Read-only stdlib pipeline report. Durations overlap; correlation is not cause."""
import argparse
import csv
import datetime as dt
from pathlib import Path

PAIRS = [('begin','tick'),('tick','tick_end'),('tick','built'),
         ('built','posted'),('posted','submit'),('submit','present'),
         ('present','done'),('tick','done')]
DURATIONS = {'title_fence_wait','cmd_execute','cmd_wait','cmd_signal',
             'cmd_present','event_poll','event_wait','speech_play_end',
             'speech_prepare_status','speech_dsp_status'}

def number(row, key, default=None):
    try:
        return float(row.get(key, ''))
    except (TypeError, ValueError):
        return default

def read(path):
    if path is None or not Path(path).exists():
        return []
    with open(path, encoding='utf-8-sig', newline='') as f:
        return [r for r in csv.DictReader(f) if number(r,'qpc') is not None]

def percentile(vals, p):
    vals = sorted(vals)
    if not vals: return None
    at = (len(vals)-1)*p
    lo = int(at)
    return vals[lo] + (vals[min(lo+1,len(vals)-1)]-vals[lo])*(at-lo)

def summary(vals):
    return '/'.join(f'{percentile(vals,p):.3f}' for p in (.5,.95,.99)) if vals else 'n/a'

def active_water(rows, hz):
    """Only matched, successful continuous DLSS and pace IDs; no inferred gameplay."""
    pace = {int(number(r,'reflex_frame',0)):r for r in rows
            if r.get('kind')=='pace' and number(r,'reflex_frame',0)>0}
    intervals=[]; ids=set()
    for r in rows:
        frame=int(number(r,'reflex_frame',0))
        if (r.get('kind')=='dlss' and frame in pace
            and number(r,'sl_status')==0 and number(r,'sl_continuous')==1
            and number(r,'sl_shown',-1)>=0 and number(r,'dt_us',0)>0):
            start=number(pace[frame],'qpc'); end=number(r,'qpc')
            if end>=start:
                ids.add(frame); intervals.append((start,end))
    intervals.sort(); merged=[]
    for a,b in intervals:
        if merged and a<=merged[-1][1]+hz*.5:
            merged[-1]=(merged[-1][0],max(b,merged[-1][1]))
        else: merged.append((a,b))
    return ids,merged

def analyze(path, water=None, gpu=None, last=None):
    path=Path(path); rows=read(path)
    sync=next((r for r in rows if r.get('stage')=='sync' and number(r,'a',0)>0),None)
    if not sync: raise ValueError('Missing sync row / QPC frequency; refusing guessed timestamps')
    hz=number(sync,'a'); q0=number(sync,'qpc'); utc=number(sync,'b')
    rows=sorted((r for r in rows if r.get('stage')!='sync'),key=lambda r:number(r,'qpc'))
    pid=path.stem.rsplit('-',1)[-1]
    if water is None:
        candidates=list(path.parent.glob(f'water-*-{pid}.csv'))
        # PID reuse: choose the water origin nearest this flow clock anchor.
        loaded=[(p,read(p)) for p in candidates]
        water_rows=min(loaded,key=lambda v:abs(number(v[1][0],'qpc')-q0) if v[1] else float('inf'))[1] if loaded else []
    else: water_rows=read(water)
    exact_gpu=path.with_name('gpu-'+path.name[5:])
    gpu_rows=read(gpu or (exact_gpu if exact_gpu.exists() else path.parent/f'gpu-{pid}.csv'))
    ids, intervals=active_water(water_rows,hz)
    dlss_by_ref={int(number(r,'reflex_frame',0)):r for r in water_rows if r.get('kind')=='dlss'}
    presents={int(number(r,'frame',0)):r for r in water_rows if r.get('kind')=='present'}
    origins={int(number(r,'frame',0)):r for r in water_rows if r.get('kind')=='origin'}
    cutoff=max((number(r,'qpc') for r in rows),default=q0)-(last*hz if last else float('inf'))
    groups={}
    for r in rows:
        frame=int(number(r,'reflex_frame',0))
        if frame>0:
            group=groups.setdefault(frame,{})
            # Duplicate markers are ambiguous: omit that stage, not an arbitrary pairing.
            stage=r.get('stage','')
            group[stage]=r if stage not in group else None
    selected={f:g for f,g in groups.items() if (not water_rows or f in ids)
              and g.get('tick') and g.get('done') and number(g['done'],'qpc')>=cutoff}
    stats={}; slow=[]
    for a,b in PAIRS:
        wall=[]; cycles=[]
        for frame,g in selected.items():
            x,y=g.get(a),g.get(b)
            if not x or not y: continue
            duration=(number(y,'qpc')-number(x,'qpc'))/hz*1000
            if duration<0: continue
            wall.append(duration)
            if (number(x,'tid',0)>0 and number(x,'tid')==number(y,'tid')
                and number(x,'cycles',0)>0 and number(y,'cycles',0)>=number(x,'cycles')):
                cycles.append((number(y,'cycles')-number(x,'cycles'))/1e6)
            if (a,b)==('tick','done'): slow.append((duration,frame,x,y))
        stats[a+'->'+b]=(wall,cycles)
    def timestamp(q):
        if utc is None:return f'QPC={q:.0f}'
        return dt.datetime.fromtimestamp(utc/1e6+(q-q0)/hz,dt.timezone.utc).isoformat(timespec='milliseconds')
    out=[f'{path.name}: {len(rows)} events, {len(selected)} frames with tick/done endpoints',
         f'Water matched active frames: {len(ids)}; active spans: {len(intervals)}; GPU samples: {len(gpu_rows)}',
         'Selection: matched pace + successful continuous DLSS (may include menus).' if water_rows else
         'NO WATER PARTNER: unfiltered diagnostic data; gameplay/loading classification unavailable.']
    if water_rows and not ids:out.append('No active matches: stage statistics intentionally empty.')
    def inside(t):
        return t>=cutoff and (not water_rows or any(a<=t<=b for a,b in intervals))
    current=[r for r in gpu_rows if inside(number(r,'qpc'))]
    valid=[dlss_by_ref[i] for i in selected if i in dlss_by_ref]
    elapsed=sum(number(r,'dt_us',0) for r in valid)/1e6
    if elapsed:
        shown=sum(number(r,'sl_shown',0) for r in valid)
        out.append(f'Paired valid DLSS queries {len(valid)} over {elapsed:.2f}s, {shown/elapsed:.2f} reported FPS, {len(valid)/elapsed:.2f} queries/s.')
    if current:
        out.append(f'GPU device-wide samples in selected spans: {len(current)} (median/p95/p99)')
        for key in ('util_pct','memory_busy_pct','graphics_mhz','vram_mib','power_w','temp_c'):
            out.append(f'  {key} {summary([number(r,key) for r in current if number(r,key) is not None])}')
    for name in ('tick','posted','submit'):
        points=[g[name] for g in selected.values() if g.get(name)]
        cpus=sorted({int(number(r,'cpu')) for r in points if number(r,'cpu') is not None})
        if cpus:out.append(f'  {name} logical CPUs observed {cpus}')
    depths=[number(g['posted'],'a') for g in selected.values() if g.get('posted') and number(g['posted'],'a') is not None]
    if depths:out.append(f'  posted depth median/p95/p99 {summary(depths)}')
    totals={}
    for r in rows:
        stage=r.get('stage','')
        if (stage in DURATIONS or stage.startswith('io_') or stage=='repeat') and inside(number(r,'qpc')):
            totals.setdefault(stage,[]).append(number(r,'a',0)*.001)
    for stage,values in sorted(totals.items()):
        out.append(f'  {stage} n={len(values)}'+('' if stage=='repeat' else f' recorded ms median/p95/p99 {summary(values)}'))
    for a,b in sorted(intervals,key=lambda v:v[1]-v[0],reverse=True)[:3]:
        out.append(f'  active {timestamp(a)} .. {timestamp(b)} ({(b-a)/hz:.1f}s)')
    out.append('stage: n wall ms median/p95/p99; same-thread n cycles MILLIONS median/p95/p99')
    for stage,(wall,cycles) in stats.items():
        out.append(f'  {stage}: {len(wall)} {summary(wall)}; {len(cycles)} {summary(cycles)}')
    overlaps=[]
    for r in rows:
        stage=r.get('stage','')
        if stage in DURATIONS or stage.startswith('io_') or stage=='repeat' or stage.startswith('speech_'):
            end=number(r,'qpc'); elapsed=number(r,'a',0) if stage in DURATIONS or stage.startswith('io_') else 0
            overlaps.append((end-elapsed*hz/1e6,end,r))
    for duration,frame,x,y in sorted(slow,reverse=True,key=lambda v:v[0])[:5]:
        lo,hi=number(x,'qpc'),number(y,'qpc')
        out.append(f'Longest frame {frame}: {duration:.3f}ms {timestamp(hi)} tid {x.get("tid","?")}->{y.get("tid","?")}')
        d=dlss_by_ref.get(frame)
        if d:
            token=int(number(d,'frame',0));p=presents.get(token);o=origins.get(token)
            out.append(f'  water token={token} DLSS shown={d.get("sl_shown", "?")} query-release={(number(d,"qpc")-lo)/hz*1000:.3f}ms')
            if p:out.append(f'  host interval={number(p,"dt_us",0)/1000:.3f}ms draws={p.get("draws","?")}')
            if o and p:out.append(f'  origin->host={(number(p,"qpc")-number(o,"qpc"))/hz*1000:.3f}ms (token match, not simulation ID)')
        hits=[(a,b,r) for a,b,r in overlaps if a<=hi and b>=lo]
        for a,b,r in sorted(hits,key=lambda v:v[1]-v[0],reverse=True)[:8]:
            out.append(f'  overlap {r["stage"]} tid={r.get("tid","?")} duration={(b-a)/hz*1000:.3f}ms a={r.get("a","")} b={r.get("b","")}')
        samples=[r for r in gpu_rows if lo<=number(r,'qpc')<=hi]
        if samples:
            out.append('  GPU overlapping samples: '+', '.join(f'{k}={summary([number(r,k) for r in samples if number(r,k) is not None])}' for k in ('util_pct','memory_busy_pct','graphics_mhz')))
    out.append(f'Dropped counter max={max((number(r,"dropped",0) for r in rows),default=0):.0f}; limit marker={any(r.get("stage")=="limit" for r in rows)}')
    out.append('Wall spans overlap: never sum. Cycles are not CPU time or utilization. Overlap is correlation, not cause; sparse GPU samples may miss hitches.')
    return '\n'.join(out),stats

def main():
    ap=argparse.ArgumentParser(description=__doc__)
    ap.add_argument('path',nargs='?',type=Path)
    ap.add_argument('--dir',type=Path,default=Path(__file__).resolve().parents[1]/'logs')
    ap.add_argument('--water',type=Path);ap.add_argument('--gpu',type=Path)
    ap.add_argument('--last',type=float,help='last N seconds of captured flow')
    args=ap.parse_args()
    if args.last is not None and args.last<=0:ap.error('--last must be positive seconds')
    path=args.path
    if path is None:
        paths=list(args.dir.glob('flow-*-*.csv'))
        if not paths:ap.error(f'No flow CSV in {args.dir}')
        path=max(paths,key=lambda p:p.stat().st_mtime)
    try: print(analyze(path,args.water,args.gpu,args.last)[0])
    except (OSError,ValueError) as e:ap.error(str(e))

if __name__=='__main__':main()
