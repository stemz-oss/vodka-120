"""Make a paired release from clean builds and pinned official shader assets."""
from hashlib import sha256
from pathlib import Path
import re
import sys
from zipfile import ZipFile, ZIP_DEFLATED

ROOT = Path(__file__).resolve().parents[1]
TARGET = Path("target/x86_64-pc-windows-msvc/release")
OFFICIAL = "7470b853d01d175240aa90221274b3f174489d6c28a905cfe10da053b3536607"


def stamp(data):
    matches = set(re.findall(rb"VODKA-BUILD-ID:([0-9a-f]{12}-[0-9]{14});", data))
    if len(matches) != 1 or not data.startswith(b"MZ"):
        raise ValueError("Missing or ambiguous build stamp")
    for marker in ("C:\\Users\\", "C:/Users/"):
        if marker.encode() in data or marker.encode("utf-16le") in data:
            raise ValueError("Use a neutral checkout and remap build paths")
    return matches.pop()


def build(official):
    if sha256(official.read_bytes()).hexdigest() != OFFICIAL:
        raise ValueError("Expected the official VODKA 0.7.5 Windows ZIP")
    runner = (ROOT / TARGET / "vodka.exe").read_bytes()
    launcher = (ROOT / "launcher/src-tauri" / TARGET / "larp-launcher.exe").read_bytes()
    if stamp(runner) != stamp(launcher) or b"VODKA-120-RUNNER/1" not in runner:
        raise ValueError("Incorrect runner or mismatched builds")
    if b"https://api.github.com/repos/stemz-oss/vodka-120/releases" not in launcher:
        raise ValueError("Wrong updater")
    out = ROOT / "dist"
    out.mkdir(exist_ok=True)
    path = out / "vodka-120-win64.zip"
    with ZipFile(official) as source, ZipFile(path, "w", ZIP_DEFLATED, compresslevel=6) as dest:
        for name in source.namelist():
            if not name.endswith("/") and (name.startswith(("shader-replace/", "licenses/"))
                                            or name == "scripts/get-runtimes.ps1"):
                dest.writestr(name, source.read(name))
        for name in ("README.md", "BUILD-120.md", "LICENSE", "UPSTREAM.md",
                     "performance.py", "report/report.py", "report/paced_report.py"):
            dest.write(ROOT / name, name)
        dest.writestr("vodka-portable.txt", b"")
        dest.writestr("water-timing.enabled", b"0\r\n")
        dest.writestr("data/7952987A/settings.ini",
                      b"[picture]\r\nupscaler = dlss\r\nupscaler_mode = quality\r\n"
                      b"frame_generation = 3x\r\nframe_generator = dlss\r\nreflex = on\r\n"
                      b"frame_rate = 60\r\nframe_warp = off\r\nneural_rendering = off\r\n")
        dest.writestr("vodka-water60.exe", runner)
        dest.writestr("vodka-launcher.exe", launcher)
    with ZipFile(path) as archive:
        if archive.testzip() or len(archive.namelist()) != len(set(archive.namelist())):
            raise ValueError("Failed ZIP integrity check")
    update = out / "vodka-120-launcher.zip"
    with ZipFile(update, "w", ZIP_DEFLATED, compresslevel=6) as dest:
        dest.writestr("vodka-launcher.exe", launcher)
    with ZipFile(update) as archive:
        if archive.namelist() != ["vodka-launcher.exe"] or archive.read("vodka-launcher.exe") != launcher:
            raise ValueError("Launcher-only ZIP failed verification")
    sums = "".join(f"{sha256(item.read_bytes()).hexdigest()}  {item.name}\n" for item in (path, update))
    (out / "SHA256SUMS.txt").write_text(sums, encoding="ascii")
    print(sums.strip())


if __name__ == "__main__":
    build(Path(sys.argv[1]))
