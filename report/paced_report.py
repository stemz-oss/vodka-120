"""Analyze saved paced DLSS traces locally using only the Python standard library."""
import argparse
import csv
import math
from bisect import bisect_right
from pathlib import Path
from statistics import mean, median

BASE = 'kind,unix_us,qpc,frame,seq,dt_us,draws,present_us,dlssfg_us,prep_us,pre_prep_us,gpu_wait_us,thin_wait_us,reflex_us,frame_wait_us,heapfeed_us,pso_wait_us,making,queue,full_record,split,x,y,z,water_gpu_us,landed_us,dropped,tick,requested_us,tick_ok'.split(',')
HEADER = BASE + ['pace_us','sl_shown','sl_status','sl_continuous','reflex_frame']
KINDS = {'present','water','origin','pace','dlss'}
DEFAULT_DIR = Path(__file__).resolve().parents[1]/'logs'


def newest(directory=DEFAULT_DIR):
    skipped = 0
    for path in sorted(directory.glob('water-*.csv'), key=lambda p:p.stat().st_mtime, reverse=True):
        try:
            with path.open(encoding='utf-8-sig',newline='') as f:
                if next(csv.reader(f),[]) == HEADER:
                    return path, skipped
        except (OSError,UnicodeError,csv.Error):
            pass
        skipped += 1
    raise ValueError(f'No trace with the paced schema was found in {directory}. Skipped {skipped} older or unreadable traces.')


def load(path):
    rows, warnings = [], []
    with path.open(encoding='utf-8-sig',newline='') as f:
        reader=csv.reader(f)
        if next(reader,[]) != HEADER:
            raise ValueError('The trace does not have the complete paced diagnostic header.')
        for line, fields in enumerate(reader,2):
            if len(fields) != len(HEADER):
                warnings.append(f'Ignored truncated or malformed row {line}.')
                continue
            try:
                r=dict(zip(HEADER,fields))
                if r['kind'] not in KINDS:
                    raise ValueError()
                for key in HEADER[1:]:
                    value=r[key]
                    if value.lower() in ('true','false'):
                        value='1' if value.lower()=='true' else '0'
                    if value:
                        # Signed status codes are meaningful failures.
                        r[key]=int(value,16) if value.lower().startswith(('0x','-0x')) else float(value)
                        if not math.isfinite(r[key]) or (key!='sl_status' and r[key]<0):
                            raise ValueError()
                    else:
                        r[key]=None
                if r['unix_us'] is None or r['qpc'] is None:
                    raise ValueError()
                if r['sl_continuous'] not in (None,0,1):
                    raise ValueError()
                if r['sl_shown'] is not None and r['sl_shown'] != int(r['sl_shown']):
                    raise ValueError()
                rows.append(r)
            except ValueError:
                warnings.append(f'Ignored invalid row {line}.')
    if any(b['unix_us']<a['unix_us'] for a,b in zip(rows,rows[1:])):
        warnings.append('Rows arrived out of time order. Delayed GPU readback can cause this.')
    rows.sort(key=lambda r:r['unix_us'])
    return rows,warnings


def monotonic(rows, hz):
    """The emitter computes interval lengths with QPC. Resolve boundaries
    on the same clock, retaining the UTC origin for comparison to launcher.log.
    Wall-clock slew otherwise produces spurious overlapping intervals."""
    if not rows:
        return []
    ordered=sorted(rows,key=lambda r:r['qpc'])
    origin=ordered[0]
    return [dict(r,unix_us=origin['unix_us']+round((r['qpc']-origin['qpc'])*1e6/hz))
            for r in ordered]


def percentile(xs,p):
    return sorted(xs)[max(0,math.ceil(p*len(xs))-1)] if xs else None


def distribution(xs):
    return dict(n=len(xs),mean=mean(xs) if xs else None,median=median(xs) if xs else None,
                p95=percentile(xs,.95),p99=percentile(xs,.99),max=max(xs) if xs else None)


def summarize(rows, start, end):
    selected=[r for r in rows if start <= r['unix_us'] <= end]
    ds=[r for r in selected if r['kind']=='dlss']
    ps=[r for r in selected if r['kind']=='pace']
    # A query's counts belong to its entire preceding interval. Never assign
    # its entire count to a window containing only a portion of that interval.
    contained=lambda r: r['dt_us'] is not None and r['dt_us']>0 and r['unix_us']-r['dt_us']>=start-1
    known=[r for r in ds if contained(r)]
    valid=[r for r in known if r['sl_continuous']==1 and r['sl_status']==0 and r['sl_shown'] is not None]
    seconds=sum(r['dt_us'] for r in valid)/1e6
    known_seconds=sum(r['dt_us'] for r in known)/1e6
    shown=sum(r['sl_shown'] for r in valid)
    paced=[r for r in ps if contained(r)]
    intervals=[r['dt_us']/1000 for r in paced]
    waits=[r['pace_us']/1000 for r in ps if r['pace_us'] is not None]
    duration=(end-start)/1e6
    # Overlapping query intervals would double-count elapsed time and frames.
    overlap=any(b['unix_us']-b['dt_us'] < a['unix_us']-1 for a,b in zip(known,known[1:]))
    render=[r['dt_us']/1000 for r in selected if r['kind']=='present' and contained(r)]
    return dict(span_s=duration,queries=len(ds),pace_events=len(ps),valid=len(valid),
                host_fps=1000/mean(render) if render else None,
                host_p95_ms=percentile(render,.95),
                host_65ms=sum(v>=65 for v in render),
                pace_rate=1000/mean(intervals) if intervals else None,
                valid_seconds=seconds,known_seconds=known_seconds,shown=shown,
                rate=shown/seconds if seconds and not overlap else None,
                coverage=seconds/duration if duration>0 and not overlap else None,
                known_coverage=seconds/known_seconds if known_seconds and not overlap else None,
                failures=sum(r['sl_status'] is not None and r['sl_status']!=0 for r in ds),
                missing_status=sum(r['sl_status'] is None for r in ds),
                transitions=sum(r['sl_continuous']!=1 for r in ds),
                missing_shown=sum(r['sl_shown'] is None for r in ds),
                missing_dt=sum(r['dt_us'] is None or r['dt_us']==0 for r in ds),
                boundary=sum(r['dt_us'] is not None and r['dt_us']>0 and not contained(r) for r in ds),
                one_or_zero=sum(r['sl_shown']<=1 for r in valid),
                pace_starts=sum(r['dt_us'] is None for r in ps),
                hitches=sum(v>=50 for v in intervals),
                pace=distribution(intervals),wait=distribution(waits),
                query=distribution([r['dt_us']/1000 for r in known]),
                overlap=overlap,dropped=max((r['dropped'] or 0 for r in selected),default=0))


def fmt(v):
    return 'NA' if v is None else f'{v:.3f}'


def report(rows,warnings,window=5,last=None):
    if not rows:
        return 'The trace contains no complete valid rows.'
    start,end=rows[0]['unix_us'],rows[-1]['unix_us']
    if last:
        start=max(start,end-last*1e6)
    s=summarize(rows,start,end)
    lines=['This report estimates Streamline presentation rate from raw query results.',
           'It does not measure display scanout timing or the native game clock. Native clock analysis requires a separate capture.',
           'The estimate divides summed sl_shown by summed dt_us for continuous, successful, complete intervals.',
           'Zero shown frames remains a valid zero contribution. Missing values and transition intervals are excluded.',
           f'The selected span is {s["span_s"]:.3f}s with {s["queries"]} DLSS queries and {s["pace_events"]} paced ticks.',
           f'The estimated presented rate is {fmt(s["rate"])} frames/s from {s["shown"]:g} frames over {s["valid_seconds"]:.3f}s.',
           f'Valid intervals cover {fmt(None if s["coverage"] is None else s["coverage"]*100)}% of the selected span and {fmt(None if s["known_coverage"] is None else s["known_coverage"]*100)}% of known query time.',
           f'There are {s["valid"]} valid intervals, {s["failures"]} failed statuses, {s["missing_status"]} missing statuses, {s["missing_shown"]} missing shown counts and {s["transitions"]} transition or unknown-continuity queries.',
           f'There are {s["missing_dt"]} missing or zero query intervals and {s["boundary"]} query intervals crossing the selected start.',
           f'There are {s["one_or_zero"]} valid intervals showing at most one frame.',
           f'There are {s["pace_starts"]} observed paced stretch starts and {s["hitches"]} paced intervals of at least 50ms.',
           f'The paced tick release rate is {fmt(s["pace_rate"])} ticks/s over complete known release intervals.',
           f'Host presents averaged {fmt(s["host_fps"])} FPS across this selection, including any menus or loading. The 95th percentile interval was {fmt(s["host_p95_ms"])} ms. There were {s["host_65ms"]} gaps of at least 65 ms.',
           'Pace events establish that the guarded limiter ran. Missing pace events do not identify why it was inactive.',
           'Counts of stretch starts include first events with blank dt_us. A truncated capture can miss a start.']
    if s['pace_events']==0:
        lines.append('FLAG: No paced ticks were recorded in this selection.')
    if s['overlap']:
        lines.append('FLAG: Query intervals overlap. Rate and coverage estimates are suppressed.')
    if s['dropped']:
        lines.append(f'FLAG: Cumulative dropped events reached {s["dropped"]:g}. Coverage can be incomplete.')
    if not s['valid']:
        lines.append('FLAG: No valid continuous DLSS intervals support a rate estimate.')
    lines += ['WARNING: '+w for w in warnings]
    lines.append('interval_ms,n,mean,median,p95,p99,max')
    for name,key in [('paced_release','pace'),('extra_limiter_wait','wait'),('raw_query','query')]:
        d=s[key]
        lines.append(','.join([name,str(d['n'])]+[fmt(d[k]) for k in ('mean','median','p95','p99','max')]))
    lines.append('Windows use complete query intervals. Boundary-crossing intervals are excluded without extrapolation. The last window can be shorter.')
    keys=['span_s','queries','pace_events','valid','valid_seconds','shown','rate','coverage','failures','transitions','missing_shown','boundary','one_or_zero','pace_starts','hitches','pace_rate','host_fps','host_p95_ms','host_65ms']
    lines.append('window_start_s,'+','.join(keys)+',pace_p95_ms,extra_wait_mean_ms,overlap')
    edge=start
    times=[r['unix_us'] for r in rows]
    left=0
    while edge<end:
        stop=min(end,edge+window*1e6)
        # Shared-boundary events belong to the preceding window so an
        # interval ending exactly on its edge remains fully represented.
        right=bisect_right(times,stop)
        candidates=rows[left:right]
        left=right
        w=summarize(candidates,edge,stop)
        lines.append(','.join([fmt((edge-start)/1e6)]+[fmt(w[k]) for k in keys]+[fmt(w['pace']['p95']),fmt(w['wait']['mean']),str(w['overlap'])]))
        edge=stop
    return '\n'.join(lines)


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('trace',nargs='?',type=Path)
    parser.add_argument('--last',type=float,help='final N seconds of the trace, including menus')
    parser.add_argument('--window',type=float,default=5)
    parser.add_argument('--qpc-hz',type=int,default=10_000_000,help='QPC frequency from water timing enabled in launcher.log')
    args=parser.parse_args()
    if args.qpc_hz<=0 or not math.isfinite(args.window) or args.window<.001 or (args.last is not None and (not math.isfinite(args.last) or args.last<=0)):
        parser.error('Window and last must be finite positive seconds.')
    try:
        path,skipped=(args.trace,0) if args.trace else newest()
        rows,warnings=load(path)
        rows=monotonic(rows,args.qpc_hz)
        print(f'Using QPC at {args.qpc_hz} Hz for all interval boundaries.')
        print(f'Trace: {path}. Skipped {skipped} files without the paced schema.')
        print(report(rows,warnings,args.window,args.last))
    except (OSError,ValueError,UnicodeError,csv.Error) as exc:
        parser.exit(1,str(exc)+'\n')


if __name__=='__main__':
    main()

