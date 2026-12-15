//! Opt-in Water Test pipeline timing. This channel is independent of the
//! existing per-present CSV. Only the writer formats data or touches disk
//! after startup. A slow disk drops events instead of delaying a frame.
use std::io::{self, BufWriter, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{OnceLock, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows_sys::Win32::System::Threading::{GetCurrentProcessorNumber, GetCurrentThread, GetCurrentThreadId};

const HEADER: &str = "stage,qpc,reflex_frame,tid,cpu,cycles,a,b,dropped";
const FLUSH: Duration = Duration::from_millis(200);
const LIMIT: usize = 3_000_000;
static LOST: AtomicU64 = AtomicU64::new(0);
static DONE: AtomicBool = AtomicBool::new(false);
type Sender = mpsc::SyncSender<Sample>;
#[derive(Clone, Copy)]
struct Sample {
    stage: &'static str,
    qpc: i64,
    frame: u64,
    tid: u32,
    cpu: u32,
    cycles: u64,
    a: u64,
    b: u64,
    lost: u64,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn QueryThreadCycleTime(thread: windows_sys::Win32::Foundation::HANDLE, cycles: *mut u64) -> i32;
}

fn sample(stage: &'static str, frame: u64, a: u64, b: u64) -> Sample {
    let mut qpc = 0;
    let mut cycles = 0;
    // SAFETY: all three thread calls refer to this thread. Both out parameters
    // are valid scalars. Zero cycles denotes an unavailable reading.
    unsafe {
        QueryPerformanceCounter(&mut qpc);
        if QueryThreadCycleTime(GetCurrentThread(), &mut cycles) == 0 {
            cycles = 0;
        }
        Sample {
            stage, qpc, frame, tid: GetCurrentThreadId(), cpu: GetCurrentProcessorNumber(),
            cycles, a, b, lost: LOST.load(Relaxed),
        }
    }
}

fn row(out: &mut impl Write, s: Sample) -> io::Result<()> {
    writeln!(out, "{},{},{},{},{},{},{},{},{}", s.stage, s.qpc, s.frame, s.tid, s.cpu, s.cycles, s.a, s.b, s.lost)
}

fn writer(mut out: impl Write, rx: mpsc::Receiver<Sample>) -> io::Result<()> {
    let mut last = Instant::now();
    let mut n = 0;
    loop {
        match rx.recv_timeout(FLUSH) {
            Ok(s) => {
                row(&mut out, s)?;
                n += 1;
                if n == LIMIT {
                    row(&mut out, sample("limit", 0, n as u64, 0))?;
                    return out.flush();
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return out.flush(),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        if last.elapsed() >= FLUSH {
            out.flush()?;
            last = Instant::now();
        }
    }
}

fn open() -> io::Result<Sender> {
    let mut hz = 0;
    // SAFETY: out parameter points to a live i64.
    if unsafe { QueryPerformanceFrequency(&mut hz) } == 0 || hz <= 0 {
        return Err(io::Error::other("no performance counter"));
    }
    let mut dir = std::env::current_exe()?;
    dir.set_file_name("logs");
    std::fs::create_dir_all(&dir)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_micros() as u64;
    let zero = sample("sync", 0, hz as u64, now);
    let path = dir.join(format!("flow-{now}-{}.csv", std::process::id()));
    let mut out = BufWriter::new(std::fs::File::create_new(&path)?);
    writeln!(out, "{HEADER}")?;
    row(&mut out, zero)?;
    out.flush()?;
    let (tx, rx) = mpsc::sync_channel(8192);
    std::thread::Builder::new().name("frame-flow-csv".into()).spawn(move || {
        let result = writer(out, rx);
        DONE.store(true, Relaxed);
        if let Err(error) = result {
            tracing::warn!(%error, "Water Test frame tracing stopped");
        }
    })?;
    tracing::info!(path=%path.display(), hz, "Water Test frame tracing enabled");
    Ok(tx)
}

#[inline]
fn sender() -> Option<&'static Sender> {
    static TX: OnceLock<Option<Sender>> = OnceLock::new();
    if DONE.load(Relaxed) { return None; }
    TX.get_or_init(|| {
        if !crate::water60::enabled() || std::env::var("LARP_WATER_FLOW").as_deref() != Ok("1") {
            return None;
        }
        match open() {
            Ok(tx) => Some(tx),
            Err(error) => {
                tracing::warn!(%error, "Water Test frame tracing unavailable");
                None
            }
        }
    }).as_ref()
}

#[inline]
pub fn enabled() -> bool { sender().is_some() }

fn send(tx: &Sender, s: Sample, lost: &AtomicU64) {
    if tx.try_send(s).is_err() { lost.fetch_add(1, Relaxed); }
}

#[inline]
pub fn event(stage: &'static str, frame: u64, a: u64, b: u64) {
    if let Some(tx) = sender() { send(tx, sample(stage, frame, a, b), &LOST); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn water_flow_format_and_bounded_queue() {
        let (tx, rx) = mpsc::sync_channel(1);
        let lost = AtomicU64::new(0);
        let s = sample("tick", 123, 2, 7);
        assert!(s.qpc > 0 && s.tid > 0);
        send(&tx,s,&lost);
        send(&tx,s,&lost);
        assert_eq!(lost.load(Relaxed),1);
        drop(tx);
        let mut out = Vec::new();
        writer(&mut out,rx).unwrap();
        let text=String::from_utf8(out).unwrap();
        assert_eq!(text.lines().count(),1);
        let cols: Vec<_> = text.trim().split(',').collect();
        assert_eq!(cols.len(), HEADER.split(',').count());
        assert_eq!((cols[0],cols[2],cols[6],cols[7]),("tick","123","2","7"));
    }

    #[test]
    #[ignore = "renamed harness in a separate scratch directory only"]
    fn water_flow_capture() {
        assert!(enabled());
        for f in 1..=99 {
            event("begin", f, 0, 0);
            event("tick", f, 0, 1);
            event("built", f, 0, 0);
            event("posted", f, 1, 1);
            event("tick_end", f, 0, 0);
            event("submit", f, 0, 1);
            if f==52 {
                event("io_read", 0, 6050, 0);
                std::thread::sleep(Duration::from_millis(71));
            }
            event("present", f, 0, 1);
            event("done", f, 0, 0);
        }
        std::thread::sleep(Duration::from_millis(490));
        assert_eq!(LOST.load(Relaxed),0);
    }
}
