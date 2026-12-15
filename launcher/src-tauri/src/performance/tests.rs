use super::*;
use zip::ZipArchive;

fn contents(zip: &mut ZipArchive<File>, path: &str) -> String {
    let mut text = String::new();
    zip.by_name(path)
        .unwrap()
        .read_to_string(&mut text)
        .unwrap();
    text
}

#[test]
fn filters_by_session_time_and_schema() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    assert!(archive(dir, dir, String::new()).is_err());
    fs::write(dir.join("flow-100-7.csv"), "private").unwrap();
    fs::write(dir.join("flow-200-7.csv"), format!("{FLOW}\nsync,10,0,1,2,3,1,200,0\ntick,50,0,0,0,0,0,0,0\nunknown,400,0,0,0,0,0,0,0\ntick,400,0,0,0,0,0,=private,0\ndone,410,0,0,0,0,0,0,0\ndone,420,0,0,0,0,0,0,0")).unwrap();
    fs::write(dir.join("water-201-7.csv"), "private").unwrap();
    fs::write(
        dir.join("system-100-7.csv"),
        format!("{SYSTEM}\n400,4,5,6,7,8,9,1,32,10,1,4,0,0,0,0\n"),
    )
    .unwrap();
    fs::write(
        dir.join("system-200-7.csv"),
        format!(
            "{SYSTEM}\n399,3,5,6,7,8,9,1,32,10,1,3,0,0,0,0\n999,3,5,6,7,8,9,1,32,10,1,3,0,0,0,0\n"
        ),
    )
    .unwrap();
    fs::write(dir.join("launcher.log"), "private").unwrap();
    let name = archive(dir, dir, "checked".to_owned()).unwrap();
    let mut zip = ZipArchive::new(File::open(dir.join(name)).unwrap()).unwrap();
    assert_eq!(zip.len(), 3);
    assert_eq!(
        contents(&mut zip, "flow-200-7.csv"),
        format!("{FLOW}\nsync,10,0,0,0,0,1,200,0\ndone,410,0,0,0,0,0,0,0\n")
    );
    assert_eq!(
        contents(&mut zip, "gpu-200-7.csv"),
        format!("{SYSTEM}\n399,3,5,6,7,8,9,1,32,10,1,3,0,0,0,0\n")
    );
    assert!(contents(&mut zip, "Report.txt").contains("water rows: 0"));
}

#[test]
fn incomplete_launch_does_not_export_previous_drive() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    fs::write(
        dir.join("flow-1-8.csv"),
        format!("{FLOW}\nsync,10,0,0,0,0,1,1,0\ndone,11,0,0,0,0,0,0,0\n"),
    )
    .unwrap();
    let name = archive(dir, dir, String::new()).unwrap();
    let mut zip = ZipArchive::new(File::open(dir.join(name)).unwrap()).unwrap();
    assert_eq!(zip.len(), 2);
    assert!(contents(&mut zip, "Report.txt").contains("gpu rows: 0"));
    fs::write(
        dir.join("flow-2-9.csv"),
        format!("{FLOW}\nsync,10,0,0,0,0,1,2,0\n"),
    )
    .unwrap();
    assert!(archive(dir, dir, String::new()).is_err());
}

#[cfg(windows)]
#[test]
fn dimensions_are_strictly_numeric() {
    assert_eq!(
        sensors::sizes(
            "INFO larp_gpu::dlss: DLSS: feature made render=1712x960 output=2560x1440 perf_quality=2"
        ),
        Some([1712, 960, 2560, 1440])
    );
    assert_eq!(
        sensors::sizes("DLSS: feature made render=1712x960 output=2560xusername"),
        None
    );
}

#[cfg(windows)]
#[test]
#[ignore = "live NVIDIA sensor smoke test"]
fn live_sensors() {
    let dir = tempfile::tempdir().unwrap();
    let mut cmd = std::process::Command::new(dir.path().join("vodka-water60.exe"));
    cmd.env("LARP_WATER_TRIAL", "40x3");
    let monitor = sensors::prepare(&cmd).unwrap();
    let stamp = now();
    let logs = dir.path().join("logs");
    fs::create_dir(&logs).unwrap();
    File::create(logs.join(format!("flow-{stamp}-123.csv"))).unwrap();
    let ctrl = monitor.start(123).unwrap();
    ctrl.send([2304, 960, 3440, 1440]).unwrap();
    std::thread::sleep(std::time::Duration::from_secs(3));
    drop(ctrl);
    let path = logs.join(format!("system-{stamp}-123.csv"));
    let samples = Trace::read(&path, SYSTEM).unwrap();
    let rows = samples.records().collect::<Vec<_>>();
    assert!(rows.len() >= 2);
    let last = rows.last().unwrap().1;
    println!("{} / {last}", sensors::cpu());
    assert!(last.ends_with(",3,2304,960,3440,1440"));
    assert!(last.split(',').nth(1).unwrap().parse::<u32>().unwrap() <= 100);
    std::thread::sleep(std::time::Duration::from_millis(800));
    assert_eq!(
        Trace::read(&path, SYSTEM).unwrap().records().count(),
        rows.len()
    );
}

#[test]
#[ignore = "local recorded drive in VODKA_TEST_RUNTIME_ROOT"]
fn recorded_drive() {
    let base = std::path::PathBuf::from(std::env::var_os("VODKA_TEST_RUNTIME_ROOT").unwrap());
    let out = tempfile::tempdir().unwrap();
    let config = Config::read_saved(&base).unwrap().unwrap();
    let info = diagnostics::system_report(&config, &base, &hardware::for_diagnostics());
    let name = archive(&base.join("logs"), out.path(), info).unwrap();
    let file = File::open(out.path().join(name)).unwrap();
    println!("ZIP bytes: {}", file.metadata().unwrap().len());
    let mut zip = ZipArchive::new(file).unwrap();
    let text = contents(&mut zip, "Report.txt");
    println!("{text}");
    assert!(!text.contains(":\\"));
    assert!(!text.contains("current session"));
    assert!(text.contains("upscaler_mode"));
    assert!(!text.contains("water rows: 0"));
    let names: Vec<_> = zip.file_names().map(String::from).collect();
    for name in names {
        if name.ends_with(".csv") {
            let csv = contents(&mut zip, &name);
            assert!(!csv.contains(":\\"));
            assert!(csv.lines().count() > 5);
        }
    }
}
