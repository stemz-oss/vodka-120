//! A local, bounded export. Never copy a log, config, arbitrary filename or directory wholesale.
#[cfg(windows)]
pub(crate) mod sensors;

use crate::{Config, Launcher, Reply, diagnostics, hardware, process};
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};
use tauri::{State, async_runtime};
use zip::{ZipWriter, write::SimpleFileOptions};

const FLOW: &str = "stage,qpc,reflex_frame,tid,cpu,cycles,a,b,dropped";
const WATER: &str = "kind,unix_us,qpc,frame,seq,dt_us,draws,present_us,dlssfg_us,prep_us,pre_prep_us,gpu_wait_us,thin_wait_us,reflex_us,frame_wait_us,heapfeed_us,pso_wait_us,making,queue,full_record,split,x,y,z,water_gpu_us,landed_us,dropped,tick,requested_us,tick_ok,pace_us,sl_shown,sl_status,sl_continuous,reflex_frame";
const GPU: &str = "qpc,util_pct,memory_busy_pct,graphics_mhz,vram_mib,power_w,temp_c,pstate";
const SYSTEM: &str = "qpc,util_pct,memory_busy_pct,graphics_mhz,vram_mib,power_w,temp_c,pstate,ram_total_mib,ram_available_mib,power_plan,requested_multiplier,dlss_render_w,dlss_render_h,dlss_output_w,dlss_output_h";
const NO_TRACE: &str =
    "No frame trace found. Launch vodka-water60.exe with Play, drive, quit, then export again.";

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64
}

fn sessions<'a>(dir: &Path, prefix: &'a str) -> impl Iterator<Item = (u64, u32)> + 'a {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(move |e| {
            if !e.file_type().ok()?.is_file() {
                return None;
            }
            let name = e.file_name();
            let (stamp, pid) = name
                .to_str()?
                .strip_prefix(prefix)?
                .strip_suffix(".csv")?
                .split_once('-')?;
            Some((stamp.parse().ok()?, pid.parse().ok()?))
        })
}

fn latest(dir: &Path, pid: Option<u32>) -> Option<(u64, u32)> {
    sessions(dir, "flow-")
        .filter(|(_, id)| pid.is_none_or(|p| p == *id))
        .max()
}

// Limit memory and output even when a drive lasted hours. Discard a partial
// first/last line, but preserve the original sync anchor for the existing tools.
struct Trace {
    sync: String,
    rows: String,
    schema: &'static str,
}

impl Trace {
    fn read(path: &Path, schema: &'static str) -> Result<Self> {
        ensure!(
            path.symlink_metadata()?.is_file(),
            "Expected a regular trace file."
        );
        let mut f = File::open(path)?;
        let mut head = [0u8; 1024];
        let n = f.read(&mut head)?;
        let mut lines = std::str::from_utf8(&head[..n])?.lines();
        ensure!(lines.next() == Some(schema), "Unexpected trace format.");
        let sync = if schema == FLOW {
            lines.next().context("Missing clock anchor.")?.to_owned()
        } else {
            String::new()
        };
        let cap = if schema == SYSTEM || schema == GPU {
            1 << 20
        } else {
            24 << 20
        };
        let start = f.metadata()?.len().saturating_sub(cap);
        f.seek(SeekFrom::Start(start))?;
        let mut rows = String::new();
        f.take(cap).read_to_string(&mut rows)?;
        rows.truncate(rows.rfind('\n').unwrap_or(0));
        Ok(Self { sync, rows, schema })
    }

    fn records(&self) -> impl DoubleEndedIterator<Item = (u64, &str)> {
        let cols = self.schema.split(',').count();
        let body = self.rows.split_once('\n').map_or("", |(_, tail)| tail);
        body.lines().filter_map(move |line| {
            if line.len() > 1024 {
                return None;
            }
            let (offset, numbers) = match self.schema {
                FLOW => {
                    let (stage, rest) = line.split_once(',')?;
                    if !matches!(
                        stage,
                        "begin"
                            | "tick"
                            | "tick_end"
                            | "built"
                            | "repeat"
                            | "posted"
                            | "submit"
                            | "present"
                            | "done"
                            | "title_fence_wait"
                            | "cmd_execute"
                            | "cmd_wait"
                            | "cmd_signal"
                            | "cmd_present"
                            | "event_poll"
                            | "event_wait"
                            | "speech_play_end"
                            | "speech_prepare_status"
                            | "speech_dsp_status"
                            | "io_read"
                            | "io_inflate"
                            | "io_unpack"
                            | "io_write"
                            | "io_store"
                            | "io_queue"
                            | "io_status"
                    ) {
                        return None;
                    }
                    (1, rest)
                }
                WATER => {
                    let (kind, rest) = line.split_once(',')?;
                    if !matches!(kind, "origin" | "present" | "pace" | "dlss" | "water") {
                        return None;
                    }
                    (1, rest)
                }
                _ => (0, line),
            };
            let mut count = offset;
            for cell in numbers.split(',') {
                count += 1;
                if cell.len() > 24
                    || !cell.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                    || (!cell.is_empty() && cell.contains('.') && cell.parse::<f64>().is_err())
                {
                    return None;
                }
            }
            if count != cols {
                return None;
            }
            let qpc = numbers
                .split(',')
                .nth(usize::from(self.schema == WATER))?
                .parse()
                .ok()?;
            Some((qpc, line))
        })
    }

    fn clock(&self, stamp: u64) -> Result<(u64, u64)> {
        let mut fields = self.sync.split(',');
        ensure!(fields.next() == Some("sync"), "Missing frame clock.");
        let values = fields
            .map(str::parse::<u64>)
            .collect::<Result<Vec<_>, _>>()?;
        ensure!(
            values.len() == 8 && values[6] == stamp && values[5] > 0 && values[5] <= 1_000_000_000,
            "Invalid frame clock."
        );
        Ok((values[0], values[5]))
    }
}

fn archive(dir: &Path, out: &Path, mut info: String) -> Result<String> {
    let (stamp, pid) = latest(dir, None).context(NO_TRACE)?;
    let suffix = format!("{stamp}-{pid}.csv");
    let flow = Trace::read(&dir.join(format!("flow-{suffix}")), FLOW)
        .context("Could not read the latest frame trace. Quit the game before exporting.")?;
    let (start, hz) = flow
        .clock(stamp)
        .context("Invalid frame trace. Run a new drive and try again.")?;
    let end = flow
        .records()
        .rev()
        .find(|(_, r)| r.starts_with("done,"))
        .context("No completed frames in the latest launch. Drive, quit and try again.")?
        .0;
    let from = start.max(end.saturating_sub(hz * 300));
    ensure!(end >= from, "Invalid frame times.");
    fs::create_dir_all(out)?;
    let mut temp = tempfile::NamedTempFile::new_in(out)?;
    let mut zip = ZipWriter::new(temp.as_file_mut());
    let options = SimpleFileOptions::default().compression_level(Some(3));
    info.push_str(&format!("\nVODKA 120 performance report r2\nSession start (Unix us): {stamp}\nClock: {hz} ticks/s\nTrace window: {:.2} to {:.2} s after start (up to 5 minutes, bounded by file size).\nSettings and hardware above are from export time. Samples below are from play.\n",
        (from-start) as f64/hz as f64, (end-start) as f64/hz as f64));
    let water = sessions(dir, "water-")
        .filter(|(t, id)| *id == pid && t.abs_diff(stamp) < 120_000_000)
        .min_by_key(|(t, _)| t.abs_diff(stamp))
        .and_then(|(t, _)| Trace::read(&dir.join(format!("water-{t}-{pid}.csv")), WATER).ok());
    let gpu = Trace::read(&dir.join(format!("system-{suffix}")), SYSTEM)
        .ok()
        .or_else(|| {
            // Legacy Python recorder named files by PID alone. Require both a
            // matching write time and overlapping counter values before inclusion.
            let path = dir.join(format!("gpu-{pid}.csv"));
            let modified = path
                .metadata()
                .ok()?
                .modified()
                .ok()?
                .duration_since(UNIX_EPOCH)
                .ok()?
                .as_micros() as u64;
            let finish = stamp.saturating_add((end - start).saturating_mul(1_000_000) / hz);
            if modified.abs_diff(finish) > 60_000_000 {
                return None;
            }
            Trace::read(&path, GPU).ok()
        });
    for (label, trace) in [("flow", Some(flow)), ("water", water), ("gpu", gpu)] {
        let mut count = 0usize;
        if let Some(trace) = trace {
            for (_, row) in trace.records().filter(|(t, _)| (from..=end).contains(t)) {
                if count == 0 {
                    zip.start_file(format!("{label}-{suffix}"), options)?;
                    writeln!(zip, "{}", trace.schema)?;
                    if label == "flow" {
                        writeln!(zip, "sync,{start},0,0,0,0,{hz},{stamp},0")?;
                    }
                }
                writeln!(zip, "{row}")?;
                count += 1;
            }
        }
        info.push_str(&format!("{label} rows: {count}\n"));
    }
    info.push_str("DLSS sizes are the last reported feature dimensions (zero means unknown), not per-frame measurements.\nGPU samples use the first NVIDIA RTX device. Empty cells or absent files mean unavailable.\nPower plan codes: 0 unknown, 1 Balanced, 2 Power saver, 3 High performance, 4 Ultimate Performance, 5 other.\nFrame generation counts are estimates. Menus and loading can cause timing spikes.\n");
    zip.start_file("Report.txt", options)?;
    zip.write_all(info.as_bytes())?;
    zip.finish()?.sync_all()?;
    let name = format!("VODKA-Performance-{}.zip", now());
    temp.persist_noclobber(out.join(&name))?;
    Ok(name)
}

fn export(base: &Path) -> Result<String> {
    let config = Config::read_saved(base)?.context(NO_TRACE)?;
    let root = process::runtime_dir(&config.paths.larp_exe)?;
    ensure!(
        config
            .paths
            .larp_exe
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("vodka-water60.exe")),
        "Select vodka-water60.exe in Settings > Folders and play a drive first."
    );
    let mut info = diagnostics::system_report(&config, base, &hardware::for_diagnostics());
    #[cfg(windows)]
    info.push_str(&format!("CPU: {}\n", sensors::cpu()));
    archive(&root.join("logs"), &base.join("logs"), info)
}

#[tauri::command]
pub(crate) async fn export_performance(state: State<'_, Launcher>) -> Reply<String> {
    if state.runner.busy() {
        return Err("Quit the game and wait for the launcher to finish before exporting.".into());
    }
    let state = state.inner().clone();
    async_runtime::spawn_blocking(move || {
        let (_operation, settings) =
            crate::begin_operation(&state, "Wait for the current operation to finish.")?;
        drop(settings);
        if state.runner.busy() {
            return Err("Quit the game before exporting.".into());
        }
        export(&state.base).map_err(|e| e.to_string())
    })
    .await
    .map_err(|_| "Could not create the performance ZIP.".to_owned())?
}

#[cfg(test)]
mod tests;
