//! Opt-in local water workload / pacing trace. All storage is bounded except
//! for one CSV per session. No readback waits or additional queue submissions.
use std::io::{self, BufWriter, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::*};
use std::sync::{Mutex, MutexGuard, OnceLock, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::host::HostList;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

static SEQ: AtomicU64 = AtomicU64::new(0);
static LOST: AtomicU64 = AtomicU64::new(0);
static DISABLED: AtomicBool = AtomicBool::new(false);
const HEADER: &str = "kind,unix_us,qpc,frame,seq,dt_us,draws,present_us,dlssfg_us,prep_us,pre_prep_us,gpu_wait_us,thin_wait_us,reflex_us,frame_wait_us,heapfeed_us,pso_wait_us,making,queue,full_record,split,x,y,z,water_gpu_us,landed_us,dropped,tick,requested_us,tick_ok,pace_us,sl_shown,sl_status,sl_continuous,reflex_frame";
const FLUSH: Duration = Duration::from_millis(200);

#[derive(Clone, Copy)]
struct Stamp {
    unix_us: u64,
    qpc: u64,
    frame: u64,
    seq: u64,
}

fn unix_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64
}

fn now(frame: u64, seq: u64) -> Stamp {
    let mut qpc = 0;
    // SAFETY: writable LARGE_INTEGER on this stack.
    unsafe { QueryPerformanceCounter(&mut qpc) };
    Stamp {
        unix_us: unix_us(),
        qpc: qpc as u64,
        frame,
        seq,
    }
}

enum Event {
    Present(Stamp, u32, u64, [u64; 10], u64),
    Origin(Stamp, Option<u64>, u64, u64, bool),
    Water(Record, [u32; 3], f64, u64),
    Pace(Stamp, Option<u64>, u64, u64),
    Dlss(Stamp, Option<u64>, Option<(u32, u32, u32)>, bool, u64),
}

fn write_row(out: &mut impl Write, event: Event, lost: u64) -> io::Result<()> {
    // All formatting and file writes happen on the reader thread.
    let mut col = [None; 34];
    let mut gpu = None;
    let (name, t) = match event {
        Event::Pace(t, dt, wait, frame) => {
            col[4] = dt;
            col[29] = Some(wait);
            col[33] = Some(frame);
            ("pace", t)
        }
        Event::Dlss(t, dt, state, continuous, frame) => {
            col[4] = dt;
            if let Some((status, shown, _)) = state {
                col[30] = Some(shown as u64);
                col[31] = Some(status as u64);
            }
            col[32] = Some(continuous as u64);
            col[33] = Some(frame);
            ("dlss", t)
        }
        Event::Present(t, dt, draws, phases, making) => {
            col[4] = Some(dt as u64);
            col[5] = Some(draws);
            for (slot, value) in col[6..16].iter_mut().zip(phases) {
                *slot = Some(value);
            }
            col[16] = Some(making);
            ("present", t)
        }
        Event::Origin(t, dt, tick, wait, ok) => {
            col[4] = dt;
            col[26] = Some(tick);
            col[27] = Some(wait);
            col[28] = Some(ok as u64);
            ("origin", t)
        }
        Event::Water(r, xyz, us, landed) => {
            col[17] = Some(r.compute as u64);
            col[18] = Some(r.full as u64);
            col[19] = Some(r.split as u64);
            for (slot, v) in col[20..23].iter_mut().zip(xyz) {
                *slot = Some(v as u64);
            }
            gpu = Some(us);
            col[24] = Some(landed);
            ("water", r.when)
        }
    };
    col[..4].copy_from_slice(&[Some(t.unix_us), Some(t.qpc), Some(t.frame), Some(t.seq)]);
    col[25] = Some(lost);
    write!(out, "{name}")?;
    for (i, value) in col.into_iter().enumerate() {
        write!(out, ",")?;
        if let Some(value) = value {
            write!(out, "{value}")?;
        }
        if i == 23
            && let Some(us) = gpu
        {
            write!(out, "{us:.3}")?;
        }
    }
    writeln!(out)
}

fn writer(mut out: impl Write, rx: mpsc::Receiver<Event>) -> io::Result<()> {
    let mut last = Instant::now();
    loop {
        match rx.recv_timeout(FLUSH) {
            Ok(e) => write_row(&mut out, e, LOST.load(Relaxed))?,
            Err(mpsc::RecvTimeoutError::Timeout) => (),
            Err(mpsc::RecvTimeoutError::Disconnected) => return out.flush(),
        }
        if last.elapsed() >= FLUSH {
            out.flush()?;
            last = Instant::now();
        }
    }
}

struct Trace {
    tx: mpsc::SyncSender<Event>,
    freq: u64,
    every: u64,
}

impl Trace {
    fn send(&self, event: Event) {
        if self.tx.try_send(event).is_err() {
            LOST.fetch_add(1, Relaxed);
        }
    }
}

fn open() -> io::Result<Option<Trace>> {
    let Some(dir) = std::env::current_exe()?
        .parent()
        .map(std::path::Path::to_owned)
    else {
        return Ok(None);
    };
    let flag = dir.join("water-timing.enabled");
    if !flag.is_file() {
        return Ok(None);
    }
    // 0 = pacing alone (control), 1 = every matching resolve, 4 = default.
    let every = std::fs::read_to_string(flag)?
        .trim()
        .parse::<u64>()
        .unwrap_or(4);
    let mut freq = 0;
    // SAFETY: writable LARGE_INTEGER on this stack.
    if unsafe { QueryPerformanceFrequency(&mut freq) } == 0 || freq <= 0 {
        return Err(io::Error::other("no performance counter"));
    }
    let logs = dir.join("logs");
    std::fs::create_dir_all(&logs)?;
    let path = logs.join(format!("water-{}-{}.csv", unix_us(), std::process::id()));
    let mut out = BufWriter::new(std::fs::File::create_new(&path)?);
    writeln!(out, "{HEADER}")?;
    out.flush()?;
    let (tx, rx) = mpsc::sync_channel(4096);
    std::thread::Builder::new()
        .name("water-csv".into())
        .spawn(move || {
            if let Err(error) = writer(out, rx) {
                DISABLED.store(true, Release);
                tracing::warn!(%error, "water timing stopped");
            }
        })?;
    tracing::info!(path = %path.display(), freq, every, "water timing enabled");
    Ok(Some(Trace {
        tx,
        freq: freq as u64,
        every,
    }))
}

fn trace() -> Option<&'static Trace> {
    static TRACE: OnceLock<Option<Trace>> = OnceLock::new();
    if DISABLED.load(Acquire) {
        return None;
    }
    TRACE
        .get_or_init(|| {
            open().unwrap_or_else(|error| {
                tracing::warn!(%error, "water timing unavailable");
                None
            })
        })
        .as_ref()
}

pub(crate) fn present(dt: u32, draws: u64, phases: [u64; 10]) {
    if let Some(trace) = trace() {
        let t = now(crate::frame::current(), SEQ.fetch_add(1, Relaxed) + 1);
        trace.send(Event::Present(
            t,
            dt,
            draws,
            phases,
            crate::pipeline::making(),
        ));
    }
}

pub(crate) fn pace(frame: u64, dt: Option<u64>, wait_us: u64) {
    if let Some(trace) = trace() {
        let t = now(crate::frame::current(), SEQ.load(Relaxed));
        trace.send(Event::Pace(t, dt, wait_us, frame));
    }
}

pub(crate) fn dlss(frame: u64, state: Option<(u32, u32, u32)>, continuous: bool) {
    static PREV: AtomicU64 = AtomicU64::new(0);
    if let Some(trace) = trace() {
        let t = now(crate::frame::current(), SEQ.load(Relaxed));
        let prev = PREV.swap(t.qpc, Relaxed);
        let dt = (continuous && prev > 0 && t.qpc > prev)
            .then(|| (t.qpc - prev).saturating_mul(1_000_000) / trace.freq);
        trace.send(Event::Dlss(t, dt, state, continuous && dt.is_some(), frame));
    }
}

pub(crate) fn origin(frame: u64, tick: u64, requested_us: u64, ok: bool) {
    static PREV: AtomicU64 = AtomicU64::new(0);
    if let Some(trace) = trace() {
        let t = now(frame, SEQ.load(Relaxed));
        let prev = PREV.swap(t.qpc, Relaxed);
        let dt = (prev > 0 && t.qpc > prev)
            .then(|| (t.qpc - prev).saturating_mul(1_000_000) / trace.freq);
        trace.send(Event::Origin(t, dt, tick, requested_us, ok));
    }
}

// Eight slots per recording. Each carries two timestamp ticks and the original
// xyz dispatch record in a disjoint 32-byte region. Storage follows HostList.
const SLOTS: usize = 8;
const STRIDE: u64 = 32;
#[derive(Clone, Copy)]
struct Record {
    when: Stamp,
    compute: bool,
    full: bool,
    split: bool,
}

struct Buffer {
    heap: ID3D12QueryHeap,
    back: ID3D12Resource,
    mapped: *const u8,
    hz: u64,
    records: Vec<Record>,
}

// SAFETY: the mapping is owned by back and never escapes the list lock.
// No CPU reads occur until the corresponding list fence has completed.
unsafe impl Send for Buffer {}

impl Buffer {
    fn create(device: &ID3D12Device, hz: u64) -> Option<Self> {
        if hz == 0 {
            return None;
        }
        let mut heap: Option<ID3D12QueryHeap> = None;
        let mut back: Option<ID3D12Resource> = None;
        let props = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_READBACK,
            ..Default::default()
        };
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: STRIDE * SLOTS as u64,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let mut at = std::ptr::null_mut();
        // SAFETY: matching timestamp heap and permanently mapped readback.
        unsafe {
            device
                .CreateQueryHeap(
                    &D3D12_QUERY_HEAP_DESC {
                        Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                        Count: 2 * SLOTS as u32,
                        NodeMask: 0,
                    },
                    &mut heap,
                )
                .ok()?;
            device
                .CreateCommittedResource(
                    &props,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    None,
                    &mut back,
                )
                .ok()?;
            back.as_ref()?.Map(0, None, Some(&mut at)).ok()?;
        }
        if at.is_null() {
            return None;
        }
        crate::hostmem::committed(crate::hostmem::Pool::Diagnostics, &props, back.as_ref()?);
        Some(Self {
            heap: heap?,
            back: back?,
            mapped: at.cast(),
            hz,
            records: Vec::with_capacity(SLOTS),
        })
    }

    fn copy(
        &self,
        list: &ID3D12GraphicsCommandList,
        source: &ID3D12Resource,
        offset: u64,
        slot: u32,
    ) {
        // SAFETY: the source has a checked 12-byte range. Each slot owns 32 bytes.
        unsafe {
            list.CopyBufferRegion(
                &self.back,
                STRIDE * u64::from(slot) + 16,
                source,
                offset,
                12,
            )
        }
    }

    fn start(&self, list: &ID3D12GraphicsCommandList, slot: u32) {
        // SAFETY: open graphics or compute list, valid timestamp index.
        unsafe { list.EndQuery(&self.heap, D3D12_QUERY_TYPE_TIMESTAMP, slot * 2) }
    }

    fn finish(&self, list: &ID3D12GraphicsCommandList, slot: u32) {
        // SAFETY: both queries have ended on this list before resolve.
        unsafe {
            list.EndQuery(&self.heap, D3D12_QUERY_TYPE_TIMESTAMP, slot * 2 + 1);
            list.ResolveQueryData(
                &self.heap,
                D3D12_QUERY_TYPE_TIMESTAMP,
                slot * 2,
                2,
                &self.back,
                STRIDE * u64::from(slot),
            );
        }
    }

    // Caller guarantees this recording has landed.
    fn result(&self, slot: usize) -> Option<([u32; 3], f64)> {
        if slot >= SLOTS {
            return None;
        }
        // SAFETY: each slot starts 32-byte aligned in a live D3D12 mapping.
        // The last four padding bytes have not been written, so never read them.
        unsafe {
            let base = self.mapped.add(slot * STRIDE as usize);
            let first = base.cast::<u64>().read_unaligned();
            let last = base.add(8).cast::<u64>().read_unaligned();
            let xyz = base.add(16).cast::<[u32; 3]>().read_unaligned();
            Some((xyz, last.checked_sub(first)? as f64 * 1e6 / self.hz as f64))
        }
    }
}

#[derive(Default)]
pub(crate) struct OnList {
    pending: AtomicBool,
    buffer: Mutex<Option<Box<Buffer>>>,
}

impl OnList {
    pub(crate) fn reset(&self) {
        if self.pending.swap(false, AcqRel)
            && let Some(b) = self
                .buffer
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_mut()
        {
            // Discarded command lists have no GPU result to consume.
            LOST.fetch_add(b.records.len() as u64, Relaxed);
            b.records.clear();
        }
    }

    pub(crate) fn landed(&self) {
        if !self.pending.swap(false, AcqRel) {
            return;
        }
        let mut guard = self.buffer.lock().unwrap_or_else(|e| e.into_inner());
        let Some(b) = guard.as_mut() else { return };
        if let Some(trace) = trace() {
            let landed = unix_us();
            for (i, r) in b.records.iter().enumerate() {
                if let Some((xyz, us)) = b.result(i) {
                    trace.send(Event::Water(*r, xyz, us, landed));
                } else {
                    LOST.fetch_add(1, Relaxed);
                }
            }
        }
        b.records.clear();
    }
}

pub(crate) struct Pending<'a> {
    guard: MutexGuard<'a, Option<Box<Buffer>>>,
    slot: u32,
}

impl Pending<'_> {
    pub(crate) fn end(self, list: &ID3D12GraphicsCommandList) {
        if let Some(b) = self.guard.as_ref() {
            b.finish(list, self.slot);
        }
    }
}

fn create(compute: bool) -> Option<Box<Buffer>> {
    static HZ: [OnceLock<u64>; 2] = [const { OnceLock::new() }; 2];
    let host = crate::host::host()?;
    let queue = if compute {
        crate::queues::COMPUTE
    } else {
        crate::queues::GRAPHICS
    };
    let hz = *HZ[queue].get_or_init(|| host.queue_clock(queue).map_or(0, |(_, hz)| hz));
    Buffer::create(&host.device, hz).map(Box::new)
}

pub(crate) fn begin<'a>(
    list: &'a HostList,
    source: &ID3D12Resource,
    offset: u64,
    full: bool,
    split: bool,
) -> Option<Pending<'a>> {
    static CALLS: AtomicU64 = AtomicU64::new(0);
    static FAILED: AtomicBool = AtomicBool::new(false);
    let every = trace()?.every;
    if every == 0 || FAILED.load(Relaxed) || !CALLS.fetch_add(1, Relaxed).is_multiple_of(every) {
        return None;
    }
    // SAFETY: the argument buffer is held alive by the recording list.
    let desc = unsafe { source.GetDesc() };
    if desc.Dimension != D3D12_RESOURCE_DIMENSION_BUFFER || desc.Width.saturating_sub(offset) < 12 {
        LOST.fetch_add(1, Relaxed);
        return None;
    }
    let mut guard = list
        .water_log
        .buffer
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = create(list.compute);
    }
    let Some(b) = guard.as_mut() else {
        FAILED.store(true, Relaxed);
        LOST.fetch_add(1, Relaxed);
        tracing::warn!("water GPU probe unavailable, retaining frame timing");
        return None;
    };
    if b.records.len() >= SLOTS {
        LOST.fetch_add(1, Relaxed);
        return None;
    }
    let slot = b.records.len() as u32;
    let when = now(crate::frame::current(), SEQ.load(Relaxed));
    b.records.push(Record {
        when,
        compute: list.compute,
        full,
        split,
    });
    list.water_log.pending.store(true, Release);
    // Use the layer's existing enhanced copy barriers. Keep both the copy
    // and its ordering outside of the interval around ExecuteIndirect.
    crate::barriers::wait(list, crate::barriers::Wait::CopyBefore);
    b.copy(&list.list, source, offset, slot);
    crate::barriers::wait(list, crate::barriers::Wait::CopyAfter);
    b.start(&list.list, slot);
    Some(Pending { guard, slot })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_and_clock_agree() {
        let t = Stamp {
            unix_us: 11,
            qpc: 12,
            frame: 13,
            seq: 14,
        };
        let record = Record {
            when: t,
            compute: true,
            full: false,
            split: true,
        };
        let (tx, rx) = mpsc::sync_channel(4);
        tx.send(Event::Present(
            t,
            60_000,
            901,
            [1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
            99,
        ))
        .unwrap();
        tx.send(Event::Origin(t, None, 22, 4000, true)).unwrap();
        tx.send(Event::Water(record, [0, 1, 1], 12.375, 25))
            .unwrap();
        drop(tx);
        let mut out = Vec::new();
        writer(&mut out, rx).unwrap();
        let lines = String::from_utf8(out).unwrap();
        let fields = HEADER.split(',').collect::<Vec<_>>();
        let rows = lines
            .lines()
            .map(|s| s.split(',').collect::<Vec<_>>())
            .collect::<Vec<_>>();
        assert_eq!(rows.len(), 3);
        for row in &rows {
            assert_eq!(row.len(), fields.len());
            assert_eq!(row[1..5], ["11", "12", "13", "14"]);
        }
        let get = |n: usize, key: &str| rows[n][fields.iter().position(|k| *k == key).unwrap()];
        assert_eq!(get(0, "dt_us"), "60000");
        assert_eq!(get(0, "draws"), "901");
        assert_eq!(get(0, "gpu_wait_us"), "5");
        assert_eq!(get(0, "pso_wait_us"), "10");
        assert_eq!(get(0, "making"), "99");
        assert_eq!(get(0, "x"), "");
        assert_eq!(get(1, "dt_us"), "");
        assert_eq!(get(1, "tick"), "22");
        assert_eq!(get(1, "requested_us"), "4000");
        assert_eq!(get(1, "tick_ok"), "1");
        assert_eq!(get(2, "x"), "0");
        assert_eq!(get(2, "queue"), "1");
        assert_eq!(get(2, "water_gpu_us"), "12.375");
        assert_eq!(get(2, "landed_us"), "25");
        assert_eq!(get(2, "full_record"), "0");
        assert_eq!(get(2, "split"), "1");
    }

    #[test]
    fn full_channel_does_not_block() {
        let (tx, _rx) = mpsc::sync_channel(0);
        let trace = Trace {
            tx,
            freq: 10_000_000,
            every: 1,
        };
        let before = LOST.load(Relaxed);
        trace.send(Event::Present(now(0, 0), 0, 0, [0; 10], 0));
        assert!(LOST.load(Relaxed) > before);
    }

    // Run alone, with "1" in water-timing.enabled beside the unit test exe.
    // Tests genuine host lists, timestamps, offset selection, copy barriers,
    // list reuse and landing. Uses no title assets, shaders or user data.
    #[test]
    #[ignore = "requires D3D12 enhanced barriers and the test trace flag"]
    fn gpu_roundtrip() {
        use windows::core::Interface;
        let host = crate::host::offline_host().expect("offline D3D12 host");
        assert_eq!(trace().expect("test trace flag").every, 1);
        for compute in [false, true] {
            let list = host.new_list_for(compute).unwrap();
            let kind = unsafe { list.list.GetType() };
            assert_eq!(
                kind,
                if compute {
                    D3D12_COMMAND_LIST_TYPE_COMPUTE
                } else {
                    D3D12_COMMAND_LIST_TYPE_DIRECT
                }
            );
            // SAFETY: the test keeps list, upload, queue and fence alive until completion.
            unsafe {
                let queue: ID3D12CommandQueue = host
                    .device
                    .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                        Type: kind,
                        ..Default::default()
                    })
                    .unwrap();
                let fence: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
                for pass in 1_u64..=2 {
                    if pass == 2 {
                        list.reset();
                    }
                    let (src, data) = list.upload(host, 256).unwrap();
                    let expected = [[0u32, 1, 1], [853, 1, 1], [pass as u32 * 470, 2, 3]];
                    list.note_gpu_work();
                    origin(pass, pass, 0, true);
                    for (i, xyz) in expected.iter().enumerate() {
                        let off = 64 * (i + 1);
                        data.add(off).cast::<[u32; 3]>().write_unaligned(*xyz);
                        let token = begin(&list, &src, off as u64, i == 2, false).unwrap();
                        // A known GPU command between query endpoints.
                        list.list.CopyBufferRegion(
                            &token.guard.as_ref().unwrap().back,
                            224,
                            &src,
                            64,
                            12,
                        );
                        token.end(&list.list);
                    }
                    list.close();
                    queue.ExecuteCommandLists(&[Some(list.list.cast().unwrap())]);
                    queue.Signal(&fence, pass).unwrap();
                    let start = Instant::now();
                    while fence.GetCompletedValue() < pass {
                        assert!(start.elapsed() < Duration::from_secs(10));
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    assert_eq!(fence.GetCompletedValue(), pass);
                    {
                        let guard = list.water_log.buffer.lock().unwrap();
                        let buffer = guard.as_ref().unwrap();
                        assert_eq!(buffer.records.len(), expected.len());
                        for (i, expected) in expected.iter().enumerate() {
                            let (xyz, us) = buffer.result(i).expect("timestamp pair");
                            assert_eq!(xyz, *expected);
                            assert!(us.is_finite() && (0.0..1e6).contains(&us));
                            println!("compute={compute} pass={pass} xyz={xyz:?} {us:.3}us");
                        }
                    }
                    list.land_readbacks_for_test();
                    assert!(!list.water_log.pending.load(Acquire));
                    present(33_333, 2000, [0; 10]);
                }
            }
        }
        std::thread::sleep(FLUSH * 3);
        assert_eq!(LOST.load(Relaxed), 0);
    }
}
