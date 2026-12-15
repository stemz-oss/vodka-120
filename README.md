# VODKA 120

Unofficial Windows build of [skuza-oss/vodka v0.7.5](https://github.com/skuza-oss/vodka/tree/926b76cb0a931daeb6f8bf04cd99907f4ff2f1cf) with a real-frame limiter, local timing reports and a choice of stock or patched updates. This project is independent of upstream.

**[Download the Windows ZIP](https://github.com/stemz-oss/vodka-120/releases/latest/download/vodka-120-win64.zip)** · [Release notes and hashes](https://github.com/stemz-oss/vodka-120/releases/latest)

## First launch

1. Extract the entire ZIP into a **new writable folder**. Keep any existing VODKA installation intact. Leave the executable names and portable marker in place.
2. Run **vodka-launcher.exe**. Select your own game folder and choose your actual display resolution. The selected core should be **vodka-water60.exe**. Use a supported Windows x64 CPU with AVX2 and a compatible NVIDIA RTX GPU.
3. Under **System → Get Runtimes**, install the required Direct3D, DLSS, Streamline and controller components. **RTX 50 series** users can leave MFG Unlocker off. Older cards need working 3× DLSS frame generation support for this target. Check the runtime and driver prompts for your device.
4. For existing progress, use VODKA's save import from a backup into the new portable profile. Saves are separate by default. Check the selected slot before starting.
5. Prepare shaders using **Full**, then press **Play**. Start with DLSS Quality. Keep experimental Frame Warp and neural rendering off for an initial comparison.

No game data, personal settings, prebuilt game caches, save files, optional runtime DLLs or trainer are bundled. You supply your own game files. Python is optional.

## What 120 means

The runner asks for DLSS upscaling, 3× frame generation and Reflex. The title target stays at 60 Hz. After Reflex the limiter spaces eligible frame starts by at least 25 ms. One real frame plus two generated frames can yield about 120 output FPS. It cannot guarantee 120 FPS or 120 simulation updates. A slow frame resets the schedule so the next frame does not have to catch up.

If the runtime steps down to 2× the limiter uses 30 real FPS for a 60 FPS output target. When frame generation is paused, this limiter disengages. Launch from the supplied launcher for the 40 × 3 profile. Some picture controls are overridden by this build.

## Updating

The launcher checks [upstream releases](https://github.com/skuza-oss/vodka/releases) and looks for the matching release tag here.

- **Update without patch** installs the verified official build in a new Stock/vX.Y.Z folder and opens its launcher. It keeps the patched installation available. The stock copy uses this portable profile's save folder, settings and configured mod and binding paths. Its shader cache is separate. Plugins installed next to the patched executable stay there.
- **Update with patch** becomes available when this repository has a matching stable release with both the ZIP and checksums. Reopen the 120 launcher and check for updates again if you used stock first. A failed patch check stops the patched update.

New upstream releases need a separate port, build, test and publication. Patches are never applied automatically to an unfamiliar executable. Stock and patched copies sharing a profile should be used one at a time. Back up saves before switching versions.

## Diagnostics

Frame stage and pacing CSVs are written under **logs**. To analyse them with Python 3.11 or later, run these from the installation folder.

~~~powershell
python report/report.py --last 90
python report/paced_report.py --last 90
~~~

The pacing report estimates output from continuous Streamline queries. It excludes transitions. It cannot verify monitor scanout or game-clock speed. For optional GPU sampling, close the launcher after initial setup and run **python performance.py** instead. The helper samples the first NVIDIA RTX device while a matching runner is active. It stops waiting after the launcher exits or 20 idle minutes. Logs remain on the local machine and can grow during long sessions.

## Source and licence

See [BUILD-120.md](BUILD-120.md) for the paired Windows build and verification steps, [UPSTREAM.md](UPSTREAM.md) for upstream documentation and [LICENSE](LICENSE) for GPL-3.0-or-later. The complete corresponding source for each release is available from its tag. Upstream copyrights and third-party notices are preserved. Changes in this fork on 15 December 2026 cover pacing, diagnostics, launch defaults and update handling.
