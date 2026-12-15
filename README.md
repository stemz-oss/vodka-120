# VODKA 120

[**Download VODKA 120 for Windows**](https://github.com/stemz-oss/vodka-120/releases/latest/download/vodka-120-win64.zip) · [Release notes and checksums](https://github.com/stemz-oss/vodka-120/releases/latest)

This unofficial version of [VODKA](https://github.com/skuza-oss/vodka) aims for **120 FPS** using DLSS frame generation. You need your own game files.

## First-time setup

**Already playing VODKA?** Close the game. In your old launcher, choose **Saves → Back up now** if available, then close the launcher.

1. Right-click `vodka-120-win64.zip` → **Extract All**. Pick a **new folder** so your old version stays intact.
2. Open **`vodka-launcher.exe`** in the new folder.
3. Click **Choose folder** and select the folder containing `game_scarlett_master.exe`. If asked to **Locate core**, select `vodka-water60.exe` in the new VODKA folder.
4. Under **Bring your saves**, choose your old install, check the date and click **Import**. Starting fresh? Choose **Skip**.
5. At **Prepare shaders**, click **Later**. Open **System → Runtimes** and click **Install recommended**. Skip this if everything is already verified.
6. Check the settings below. Click the arrow next to **Play** and choose **Prepare & play**. Give it a few minutes the first time.

**Next time**, open `vodka-launcher.exe` and click **Play**.

**Missing saves?** Open **Saves → Pick folder** and select your old save folder or backup. After importing, progress in the two installations stays separate.

## RTX 5080 and ultrawide settings

Use the search box in **Settings** to find each option. Most are already set for you.

| Setting | What to choose |
| --- | --- |
| Resolution | Match **Windows Settings → System → Display → Display resolution**. |
| Ultrawide | **3440 × 1440** works automatically. Turn **Ultrawide** on if your resolution is missing. |
| DLSS | **Quality**. Try **Balanced** if driving feels choppy. |
| Frame generation | **DLSS 3×** |
| Frame generation unlocker | **Off**. RTX 50 series cards already support 3×. |
| Reflex | **On** |
| Shader preparation | **Full** |
| Frame Warp and Neural Rendering | Leave both **Off** for your first drive. |

**Seeing 60 in the settings?** Leave it there. The patch aims for **40 FPS × 3 = 120 displayed FPS**. Press **F9** while driving to see how it’s running.

**Getting about 60 FPS while driving?** Open the launcher in your **VODKA 120** folder. Under **Settings → Folders**, check that **VODKA core** points to `vodka-water60.exe` in that folder. Then check that **Frame generation** is set to **DLSS 3×**.

## Send a performance report

**Already on VODKA 120 v0.7.5?** Close the game and launcher. [Download the launcher update](https://github.com/stemz-oss/vodka-120/releases/download/v0.7.5-r2/vodka-120-launcher.zip) and replace only `vodka-launcher.exe` in your **VODKA 120** folder. The in-app updater checks for newer game runner versions, so this launcher-only revision needs a manual install.

1. Open the updated launcher, click **Play** and reproduce the stutter. Quit the game soon afterwards.
2. In the launcher, click **Logs → Export Performance Report**.
3. A folder opens. Send the newest **`VODKA-Performance-….zip`** to the person helping you. Mention what you were doing and roughly how long before quitting it happened.

The ZIP covers up to the last five minutes of the latest run. It includes frame timings, current graphics settings, hardware, driver and available sensor readings. New drives record GPU load, clocks, temperature, power, RAM, Windows power plan and the last DLSS feature dimensions. Older drives may have fewer readings.

Nothing is uploaded automatically. The report excludes saves, game files, raw logs and personal folder paths. You can open it to review the contents before sharing.

## Which update should I choose?

- **Update with patch** keeps the 120 FPS limiter and diagnostics. If the button is greyed out, keep playing your current version and check again later.
- **Update without patch** opens the official version in a separate `Stock` folder. It shares your VODKA 120 saves. To return to the patch, close the official launcher and open `vodka-launcher.exe` in your VODKA 120 folder.

## More information

<details>
<summary>How the limiter works and what happens during updates</summary>

The game target stays at 60 Hz. The limiter waits at least 25 ms between frame starts and resets after a late frame. DLSS can add two frames per rendered frame. Actual performance varies.

If the driver drops to 2×, the limiter targets 30 rendered FPS for about 60 displayed FPS. The limiter pauses when frame generation pauses. This build overrides some picture settings. It requires a compatible NVIDIA RTX GPU and a Windows x64 CPU with AVX2.

Each [official VODKA release](https://github.com/skuza-oss/vodka/releases) needs a matching patch. The launcher checks the tag, ZIP and checksum. If verification fails, the update stops.

The official copy under `Stock/vX.Y.Z` shares this profile's save folder, settings and configured mod and binding paths. It has its own shader cache. Plugins beside the patched executable stay there. Back up your saves before switching versions and run only one copy at a time.

</details>

<details>
<summary>Optional performance logs and troubleshooting</summary>

If you notice a stutter, note what you were doing and roughly when it happened. Look in the `logs` folder for the latest `flow-` and `water-` CSV files. These stay on your PC and can grow during long sessions.

To analyse the last 90 seconds with Python 3.11 or later, run these commands from the installation folder.

~~~powershell
python report/report.py --last 90
python report/paced_report.py --last 90
~~~

The pacing report estimates output from continuous Streamline queries. It excludes transitions and cannot measure monitor scanout or game-clock speed.

The updated launcher samples the first NVIDIA RTX device during play. For analysis, extract the performance ZIP and point the scripts at the extracted CSV files. The older `performance.py` wrapper is optional.

</details>

## Source and licence

Based on [VODKA v0.7.5](https://github.com/skuza-oss/vodka/tree/926b76cb0a931daeb6f8bf04cd99907f4ff2f1cf). This independent build adds frame pacing, diagnostics, launch defaults and update choices. Changes dated 15 December 2026.

[Build instructions](BUILD-120.md) · [Original VODKA guide](UPSTREAM.md) · [GPL-3.0-or-later licence](LICENSE)

Each release tag includes the corresponding source. Upstream copyrights and third-party notices are preserved. The ZIP excludes game files, saves, personal settings, game caches, optional runtime DLLs and trainers.
