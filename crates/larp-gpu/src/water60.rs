//! Water Test: pace real frame starts separately from the title clock and
//! from generated presents. The default runner does not enter this mode.
use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub const EXE: &str = "vodka-water60.exe";
const PERIOD: Duration = Duration::from_nanos(33_333_333);
const FORTY: Duration = Duration::from_millis(25);
const SPIN: Duration = Duration::from_micros(800);
const GAP: Duration = Duration::from_millis(500);

pub fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| {
        std::env::current_exe()
            .ok()
            .is_some_and(|p| p.file_name().is_some_and(|n| n.eq_ignore_ascii_case(EXE)))
    })
}

// Only the dedicated runner reads this launch-local choice. Unknown values
// retain the 30 x 2 control. The title clock remains at 60 in every mode.
fn selection(option: Option<&str>) -> u32 {
    match option {
        Some("40x3") => 2,
        Some("30x4") => 3,
        _ => 1,
    }
}

pub fn requested_extra() -> u32 {
    static REQUEST: OnceLock<u32> = OnceLock::new();
    *REQUEST.get_or_init(|| selection(std::env::var("LARP_WATER_TRIAL").ok().as_deref()))
}

pub fn multiplier() -> &'static str {
    match requested_extra() {
        2 => "3x",
        3 => "4x",
        _ => "2x",
    }
}

// Fall back to 30 base on a driver step-down. Never increase simulation
// speed to make up for missing generated frames.
fn period_for(request: u32, active: u32) -> Duration {
    if request == 2 && active == 2 { FORTY } else { PERIOD }
}

pub fn requested_hz() -> u32 {
    if requested_extra() == 2 { 40 } else { 30 }
}

// The low two bits hold the active extra-frame count. Zero means paused.
// Invalidate old deadlines across focus loss AND multiplier changes.
static GENERATION: AtomicU64 = AtomicU64::new(0);
thread_local! {
    static LAST: Cell<Option<(u64, Instant)>> = const { Cell::new(None) };
}

fn switch(active: u32) -> u64 {
    let g = GENERATION.load(Ordering::Acquire);
    if g & 3 == u64::from(active) {
        return g;
    }
    // Only the presentation thread changes eligibility.
    let next = (g.wrapping_add(4) & !3) | u64::from(active);
    GENERATION.store(next, Ordering::Release);
    next
}

pub(crate) fn pause() {
    if enabled() {
        switch(0);
    }
}

/// Reuse the existing DLSS-G state read, whose count covers the preceding
/// interval. A second read would consume samples used by the game's overlay.
pub(crate) fn observe(
    frame: u64,
    focused: bool,
    count: u32,
    continuous: bool,
    state: Option<(u32, u32, u32)>,
) {
    if !enabled() {
        return;
    }
    let usable = focused && (1..=3).contains(&count) && matches!(state, Some((0, _, _)));
    let old = GENERATION.load(Ordering::Acquire);
    let g = switch(if usable { count } else { 0 });
    if usable && old != g {
        let hz = if period_for(requested_extra(), count) == FORTY { 40 } else { 30 };
        tracing::info!(
            "Water Test: pacing real frame starts at {hz} Hz after Reflex, DLSS {}x configured ({} requested)",
            count + 1, multiplier()
        );
    }
    crate::waterlog::dlss(frame, state, usable && old == g && continuous);
}

fn previous(last: Option<(u64, Instant)>, generation: u64, now: Instant) -> Option<Instant> {
    let (old, released) = last?;
    (generation & 3 != 0 && generation == old && now.checked_duration_since(released)? < GAP)
        .then_some(released)
}

fn remaining(released: Instant, now: Instant, period: Duration) -> Duration {
    period.saturating_sub(now.saturating_duration_since(released))
}

// Sleep for the unused part of *one* period. The next start is always timed
// from the actual release, even on oversleep, so missed periods never pile up.
fn release(previous: Option<Instant>, now: Instant, period: Duration) -> Instant {
    let Some(last) = previous else { return now };
    let left = remaining(last, now, period);
    if left.is_zero() {
        return now;
    }
    if left > SPIN {
        std::thread::sleep(left - SPIN);
    }
    let target = last + period;
    loop {
        let at = Instant::now();
        if at >= target {
            return at;
        }
        std::hint::spin_loop();
    }
}

/// One call per update on the title thread, after slReflexSleep and before
/// SimulationStart. No presentation lock, queue lock, or extra GPU fence.
pub(crate) fn before_tick(frame: u64) {
    if !enabled() {
        return;
    }
    let g = GENERATION.load(Ordering::Acquire);
    if g & 3 == 0 {
        return;
    }
    let now = Instant::now();
    let prior = previous(LAST.get(), g, now);
    let at = release(prior, now, period_for(requested_extra(), (g & 3) as u32));
    if GENERATION.load(Ordering::Acquire) != g {
        LAST.set(None);
        return;
    }
    LAST.set(Some((g, at)));
    let dt = prior.map(|v| (at - v).as_micros() as u64);
    crate::waterlog::pace(frame, dt, (at - now).as_micros() as u64);
}

/// Standalone release-binary check. Exercises the same deadline calculation
/// and wait as gameplay, without a title, driver changes or fake game logs.
pub fn check() -> Result<(), &'static str> {
    if !enabled() {
        return Err("run water-check with vodka-water60.exe");
    }
    let period = period_for(requested_extra(), requested_extra());
    println!("VODKA-120-RUNNER/1");
    println!("Requested base {} Hz, DLSS {}", requested_hz(), multiplier());
    let mut gaps = Vec::new();
    let mut prior = Instant::now();
    for i in 0..91 {
        let work = if i == 45 {
            81
        } else {
            [4, 15, 22, 2, 9][i % 5]
        };
        std::thread::sleep(Duration::from_millis(work));
        let arrived = Instant::now();
        let at = release(Some(prior), arrived, period);
        let dt = at - prior;
        if dt < period {
            return Err("release earlier than the frame period");
        }
        if i == 45 {
            if at != arrived {
                return Err("unexpected wait after late frame");
            }
            println!("Injected late interval {:.3} ms", dt.as_secs_f64() * 1000.);
        } else {
            if i == 46 {
                println!("Following interval {:.3} ms", dt.as_secs_f64() * 1000.);
            }
            gaps.push(dt.as_secs_f64() * 1000.);
        }
        prior = at;
    }
    gaps.sort_by(f64::total_cmp);
    println!(
        "Synthetic frame starts ({} regular intervals): min {:.3}, median {:.3}, p95 {:.3}, max {:.3} ms",
        gaps.len(),
        gaps[0],
        gaps[gaps.len() / 2],
        gaps[gaps.len() * 95 / 100],
        gaps[gaps.len() - 1]
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    // In a scratch directory, name the test binary vodka-water60.exe, enable
    // the trace and run this test alone. No actual DLSS, title or save data.
    #[test]
    #[ignore = "requires the dedicated executable name and test flag"]
    fn water60_sequence() {
        assert!(enabled());
        assert_eq!(GENERATION.load(Ordering::Acquire), 0);
        before_tick(1);
        assert!(LAST.get().is_none());
        let count = requested_extra();
        let period = period_for(count, count);
        let ok = Some((0, count + 1, count));
        observe(1, true, 0, true, ok);
        observe(2, false, 1, true, ok);
        observe(3, true, 1, true, None);
        observe(4, true, 1, true, Some((2, 1, 1)));
        assert_eq!(GENERATION.load(Ordering::Acquire), 0);
        observe(5, true, count, false, Some((0, 1, count)));
        let mut last = None;
        for frame in 6..=185 {
            std::thread::sleep(Duration::from_millis(if frame == 95 { 82 } else { 6 }));
            before_tick(frame);
            let (_, at) = LAST.get().unwrap();
            if let Some(prev) = last {
                assert!(at.duration_since(prev) >= period);
            }
            last = Some(at);
            observe(frame, true, count, true, if frame == 100 { Some((0,1,count)) } else { ok });
            crate::waterlog::present(period.as_micros() as u32, 5000, [0;10]);
        }
        let initial = LAST.get().unwrap().0;
        pause();
        assert_eq!(GENERATION.load(Ordering::Acquire) & 3, 0);
        before_tick(186);
        assert_eq!(LAST.get().map(|(_, at)| at), last);
        observe(186, true, count, true, ok);
        before_tick(187);
        assert_ne!(LAST.get().unwrap().0, initial);
        assert_eq!(LAST.get().unwrap().0 & 3, u64::from(count));
        let active = LAST.get().unwrap().0;
        if count > 1 {
            observe(187, true, 1, false, Some((0,2,1)));
            let fall = GENERATION.load(Ordering::Acquire);
            assert_ne!(fall, active);
            assert_eq!(fall & 3, 1);
            assert_eq!(previous(LAST.get(), fall, Instant::now()), None);
            before_tick(188);
            assert_eq!(LAST.get().unwrap().0, fall);
            observe(189, true, count, false, ok);
            let rearmed = GENERATION.load(Ordering::Acquire);
            assert_ne!(rearmed, active);
            assert_eq!(rearmed & 3, u64::from(count));
            assert_eq!(previous(LAST.get(), rearmed, Instant::now()), None);
        }
        observe(190, false, count, true, ok);
        assert_eq!(GENERATION.load(Ordering::Acquire) & 3, 0);
        std::thread::sleep(Duration::from_millis(500));
    }

    #[test]
    fn trial_selection_and_driver_fallback() {
        for input in [None, Some(""), Some("40x4"), Some("120")] {
            assert_eq!(selection(input), 1);
        }
        assert_eq!(selection(Some("40x3")), 2);
        assert_eq!(selection(Some("30x4")), 3);
        for request in 1..=3 {
            for active in 1..=3 {
                let p = period_for(request, active);
                assert_eq!(p, if request == 2 && active == 2 { FORTY } else { PERIOD });
            }
        }
    }

    #[test]
    fn water60_late_release_restarts_phase() {
        let start = Instant::now();
        let late = start + Duration::from_millis(89);
        for period in [PERIOD, FORTY] {
            assert_eq!(release(Some(start), late, period), late);
            assert_eq!(
                remaining(late, late + Duration::from_millis(4), period),
                period - Duration::from_millis(4)
            );
            assert_eq!(remaining(late, late + period, period), Duration::ZERO);
        }
    }
    #[test]
    fn water60_accounts_for_reflex_and_work() {
        let t = Instant::now();
        for elapsed in [0, 1, 7, 12, 19, 29, 32, 33, 34, 67, 123] {
            let used = Duration::from_millis(elapsed);
            for period in [PERIOD, FORTY] {
                assert_eq!(used + remaining(t, t + used, period), used.max(period));
            }
        }
    }
    #[test]
    fn water60_forgets_deadlines_across_focus_loss_and_long_gaps() {
        let t = Instant::now();
        let last = Some((1, t));
        assert_eq!(previous(last, 1, t + PERIOD), Some(t));
        assert_eq!(previous(None, 1, t), None);
        assert_eq!(previous(last, 2, t), None);
        assert_eq!(previous(last, 3, t), None);
        assert_eq!(previous(last, 1, t + GAP), None);
        assert_eq!(release(None, t, PERIOD), t);
    }
}
