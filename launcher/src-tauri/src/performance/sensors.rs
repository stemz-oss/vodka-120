//! One background worker per patched Play. No injection, subprocesses or network.
use std::{fs::File, io::Write, path::PathBuf, process::Command, sync::mpsc, time::Duration};
use windows::{
    Win32::{
        Foundation::{FreeLibrary, HMODULE},
        System::{
            LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
            Performance::QueryPerformanceCounter,
            Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW},
            SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
        },
    },
    core::{PCSTR, PCWSTR, w},
};

fn registry(key: PCWSTR, value: PCWSTR) -> String {
    let mut text = [0u16; 128];
    let mut size = size_of_val(&text) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            key,
            value,
            RRF_RT_REG_SZ,
            None,
            Some(text.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if !status.is_ok() {
        return String::new();
    }
    String::from_utf16_lossy(text.split(|v| *v == 0).next().unwrap_or_default())
        .trim()
        .to_owned()
}

pub(super) fn cpu() -> String {
    registry(
        w!(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0"),
        w!("ProcessorNameString"),
    )
}

fn plan() -> u32 {
    let guid = registry(
        w!(r"SYSTEM\CurrentControlSet\Control\Power\User\PowerSchemes"),
        w!("ActivePowerScheme"),
    );
    match guid.to_ascii_lowercase().as_str() {
        "381b4222-f694-41f0-9685-ff5bb260df2e" => 1,
        "a1841308-3541-4fab-bc81-f71556f20b4a" => 2,
        "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c" => 3,
        "e9a42b02-d5df-448d-aa00-03f14749eb61" => 4,
        "" => 0,
        // Windows gives duplicated built-in plans a fresh GUID. Classify
        // recognized defaults locally and never export arbitrary names or IDs.
        _ if guid.len() == 36 && guid.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') => {
            let key = windows::core::HSTRING::from(format!(
                r"SYSTEM\CurrentControlSet\Control\Power\User\PowerSchemes\{guid}"
            ));
            let friendly = registry(PCWSTR(key.as_ptr()), w!("FriendlyName"));
            match friendly.rsplit(',').next() {
                Some("Ultimate Performance") => 4,
                Some("High performance") => 3,
                Some("Power saver") => 2,
                Some("Balanced") => 1,
                _ => 5,
            }
        }
        _ => 5,
    }
}

// NVML C ABI. Only resolve symbols from the Windows system directory.
// Keep the module alive until after shutdown, even on a missing-device path.
type Device = *mut std::ffi::c_void;
type Status = i32;
type Query = unsafe extern "C" fn(Device, *mut u32) -> Status;
type Indexed = unsafe extern "C" fn(Device, u32, *mut u32) -> Status;
struct Module(HMODULE);
impl Drop for Module {
    fn drop(&mut self) {
        unsafe {
            let _ = FreeLibrary(self.0);
        }
    }
}
struct Gpu {
    _module: Module,
    shutdown: unsafe extern "C" fn() -> Status,
    device: Device,
    utilization: unsafe extern "C" fn(Device, *mut [u32; 2]) -> Status,
    memory: unsafe extern "C" fn(Device, *mut [u64; 3]) -> Status,
    clock: Indexed,
    temp: Indexed,
    power: Query,
    state: Query,
}
impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            (self.shutdown)();
        }
    }
}
impl Gpu {
    fn open() -> Option<Self> {
        unsafe {
            let module =
                Module(LoadLibraryExW(w!("nvml.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?);
            macro_rules! symbol {
                ($name:literal, $ty:ty) => {{
                    let address = GetProcAddress(module.0, PCSTR(concat!($name, "\0").as_ptr()))?;
                    std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(address)
                }};
            }
            let init = symbol!("nvmlInit_v2", unsafe extern "C" fn() -> Status);
            let count = symbol!(
                "nvmlDeviceGetCount_v2",
                unsafe extern "C" fn(*mut u32) -> Status
            );
            let get = symbol!(
                "nvmlDeviceGetHandleByIndex_v2",
                unsafe extern "C" fn(u32, *mut Device) -> Status
            );
            let name = symbol!(
                "nvmlDeviceGetName",
                unsafe extern "C" fn(Device, *mut u8, u32) -> Status
            );
            let shutdown = symbol!("nvmlShutdown", unsafe extern "C" fn() -> Status);
            let utilization = symbol!(
                "nvmlDeviceGetUtilizationRates",
                unsafe extern "C" fn(Device, *mut [u32; 2]) -> Status
            );
            let memory = symbol!(
                "nvmlDeviceGetMemoryInfo",
                unsafe extern "C" fn(Device, *mut [u64; 3]) -> Status
            );
            let clock = symbol!("nvmlDeviceGetClockInfo", Indexed);
            let temp = symbol!("nvmlDeviceGetTemperature", Indexed);
            let power = symbol!("nvmlDeviceGetPowerUsage", Query);
            let state = symbol!("nvmlDeviceGetPerformanceState", Query);
            if init() != 0 {
                return None;
            }
            let mut gpu = Self {
                _module: module,
                shutdown,
                utilization,
                memory,
                clock,
                temp,
                power,
                state,
                device: std::ptr::null_mut(),
            };
            let mut n = 0;
            if count(&mut n) != 0 {
                return None;
            }
            for i in 0..n {
                let mut buf = [0u8; 128];
                if get(i, &mut gpu.device) == 0
                    && name(gpu.device, buf.as_mut_ptr(), 128) == 0
                    && buf.windows(4).any(|s| s == b"RTX ")
                {
                    return Some(gpu);
                }
            }
            None
        }
    }

    fn fields(&self) -> String {
        let d = self.device;
        let mut util = [0; 2];
        let mut mem = [0; 3];
        let mut clock = 0;
        let mut power = 0;
        let mut temp = 0;
        let mut state = 0;
        unsafe {
            let usage = (self.utilization)(d, &mut util);
            let values = [
                (usage == 0).then_some(util[0] as f64),
                (usage == 0).then_some(util[1] as f64),
                ((self.clock)(d, 0, &mut clock) == 0).then_some(clock as f64),
                ((self.memory)(d, &mut mem) == 0).then_some((mem[2] >> 20) as f64),
                ((self.power)(d, &mut power) == 0).then_some(power as f64 / 1000.0),
                ((self.temp)(d, 0, &mut temp) == 0).then_some(temp as f64),
                ((self.state)(d, &mut state) == 0).then_some(state as f64),
            ];
            values
                .map(|v| v.map(|n| n.to_string()).unwrap_or_default())
                .join(",")
        }
    }
}

pub(crate) struct Monitor {
    dir: PathBuf,
    started: u64,
    multiplier: u32,
}

pub(crate) fn prepare(cmd: &Command) -> Option<Monitor> {
    let exe = std::path::Path::new(cmd.get_program());
    if !exe.file_name()?.eq_ignore_ascii_case("vodka-water60.exe") {
        return None;
    }
    let four = cmd
        .get_envs()
        .any(|(key, value)| key == "LARP_WATER_TRIAL" && value == Some("30x4".as_ref()));
    Some(Monitor {
        dir: exe.parent()?.join("logs"),
        started: super::now(),
        multiplier: if four { 4 } else { 3 },
    })
}

// Forward only numeric dimensions from this child, never the log text.
pub(crate) fn sizes(line: &str) -> Option<[u16; 4]> {
    fn pair(s: &str) -> Option<(u16, u16)> {
        let (w, h) = s.split_once('x')?;
        Some((w.parse().ok()?, h.parse().ok()?))
    }
    let (_, tail) = line.split_once("DLSS: feature made render=")?;
    let mut fields = tail.split_whitespace();
    let (rw, rh) = pair(fields.next()?)?;
    let (ow, oh) = pair(fields.next()?.strip_prefix("output=")?)?;
    Some([rw, rh, ow, oh])
}

impl Monitor {
    pub(crate) fn start(self, pid: u32) -> Option<mpsc::SyncSender<[u16; 4]>> {
        let (sender, rx) = mpsc::sync_channel(8);
        std::thread::Builder::new()
            .name("performance-sensors".into())
            .spawn(move || {
                let mut dims = [0u16; 4];
                let mut wait = |timeout| match rx.recv_timeout(timeout) {
                    Ok(sizes) => {
                        dims = sizes;
                        Some(dims)
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => Some(dims),
                    Err(mpsc::RecvTimeoutError::Disconnected) => None,
                };
                // Match the exact flow filename, even when Windows reuses a PID.
                loop {
                    if let Some((stamp, _)) =
                        super::latest(&self.dir, Some(pid)).filter(|(t, _)| *t >= self.started)
                    {
                        let path = self.dir.join(format!("system-{stamp}-{pid}.csv"));
                        if let Ok(mut file) = File::create_new(path) {
                            let _ = writeln!(file, "{}", super::SYSTEM);
                            let gpu = Gpu::open();
                            while let Some(sizes) = wait(Duration::from_millis(500)) {
                                if sample(&mut file, gpu.as_ref(), self.multiplier, sizes).is_err()
                                {
                                    break;
                                }
                            }
                        }
                        break;
                    }
                    if wait(Duration::from_secs(1)).is_none() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(sender)
    }
}

fn sample(
    file: &mut File,
    gpu: Option<&Gpu>,
    multiplier: u32,
    [rw, rh, ow, oh]: [u16; 4],
) -> std::io::Result<()> {
    let mut qpc = 0;
    let mut ram = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    unsafe {
        QueryPerformanceCounter(&mut qpc).map_err(std::io::Error::other)?;
        GlobalMemoryStatusEx(&mut ram).map_err(std::io::Error::other)?;
    }
    let fields = gpu.map(Gpu::fields).unwrap_or_else(|| ",,,,,,".to_owned());
    writeln!(
        file,
        "{qpc},{fields},{},{},{},{multiplier},{rw},{rh},{ow},{oh}",
        ram.ullTotalPhys >> 20,
        ram.ullAvailPhys >> 20,
        plan()
    )
}
