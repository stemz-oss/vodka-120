# Building VODKA 120 on Windows

Start with the tagged source and upstream Windows prerequisites in UPSTREAM.md. This release used Rust 1.98.1 with the x86_64-pc-windows-msvc toolchain, Visual Studio C++ build tools, Windows SDK dxc, Node.js, pnpm 11 and Python 3.11. Build from a neutral folder with no personal identifiers. The build may embed source paths.

~~~powershell
$env:RUSTUP_TOOLCHAIN = 'stable-x86_64-pc-windows-msvc'
$env:VODKA_BUILD_ID = '926b76cb0a93-20261215164200'
$env:VODKA_SOURCE_COMMIT = '926b76cb0a931daeb6f8bf04cd99907f4ff2f1cf'
$common = "--remap-path-prefix=$env:USERPROFILE=/build --remap-path-prefix=$($env:USERPROFILE.Replace('\','/'))=/build -C link-arg=/PDBALTPATH:%_PDB%"
$env:RUSTFLAGS = "$common -C target-cpu=x86-64-v3"
$env:CARGO_PROFILE_RELEASE_DEBUG = '0'
cargo build --release --locked -p larp --target x86_64-pc-windows-msvc
cargo test --locked -p larp-gpu --target x86_64-pc-windows-msvc --lib water
Remove-Item Env:CARGO_PROFILE_RELEASE_DEBUG
$env:RUSTFLAGS = $common
Push-Location launcher
pnpm install --frozen-lockfile --ignore-scripts
pnpm run build
Push-Location src-tauri
cargo build --release --locked --target x86_64-pc-windows-msvc
cargo test --release --locked --target x86_64-pc-windows-msvc -- updater::
Pop-Location
Pop-Location
python -m unittest discover -s report
~~~

The two executables must have the same VODKA_BUILD_ID. For a new upstream version, refresh the upstream commit, shared timestamp, package versions and official Windows ZIP hash. Review the port against the new renderer before publishing.

Download the matching [official ZIP](https://github.com/skuza-oss/vodka/releases/download/v0.7.5/vodka-win64.zip) to a separate location. Packaging checks its SHA-256 and takes only the official shader pack, notices and runtime download script. No installed profile is used. From the repository root run the following commands, supplying your ZIP path.

~~~powershell
$env:VODKA_TEST_STOCK = (Resolve-Path ..\vodka-win64.zip).Path
python scripts/package-120.py $env:VODKA_TEST_STOCK
$env:VODKA_TEST_PATCH = (Resolve-Path dist\vodka-120-win64.zip).Path
Push-Location launcher/src-tauri
cargo test --release --locked --target x86_64-pc-windows-msvc -- release_archives_roundtrip --ignored
Pop-Location
~~~

The archive test runs in a temporary directory. It checks version pairing, rejected mismatches, recovery after a simulated failed restart, a patched update, separate stock installation and unchanged test save data. A real gameplay drive is needed to assess motion, graphics and actual output. For GitHub Releases use the matching stable tag vX.Y.Z with **vodka-120-win64.zip** and **SHA256SUMS.txt**. The script also builds **vodka-120-launcher.zip** for launcher-only revisions. Publish these under a separate revision tag such as v0.7.5-r2, keep the matching paired runner and original tag intact, and include both hashes. Never publish local profiles or user data.
