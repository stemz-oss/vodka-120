//! Install an official release next to the custom build. Only the profile
//! paths carry over. Never replace the launcher that owns this transaction.
use super::*;

// Hold directory handles without delete sharing while using child paths.
// In particular, Stock and runtime folders must never redirect through a
// junction. Missing optional runtimes are fine, inaccessible ones are not.
fn open(path: &Path, directory: bool) -> Result<Option<File>> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
            FILE_SHARE_WRITE,
        };
        options
            .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
            .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    let file = match options.open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("Opening {}", path.display())),
    };
    let meta = file.metadata()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            meta.file_attributes() & 0x400 == 0,
            "Linked path: {}",
            path.display()
        );
    }
    ensure!(
        if directory {
            meta.is_dir()
        } else {
            meta.is_file()
        },
        "Unexpected file type: {}",
        path.display()
    );
    Ok(Some(file))
}

fn directory(path: &Path) -> Result<File> {
    match fs::create_dir(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    open(path, true)?.context("Installation directory disappeared")
}

// Use exactly the launcher's runtime manifest. Do not inherit proxies, mods
// next to the executable, temporary files or old shader replacements.
fn copy_runtime(root: &Path, stage: &Path, rel: &Path, pin: &str) -> Result<()> {
    let mut source = root.to_owned();
    let mut target = stage.to_owned();
    let mut guards = Vec::new();
    for part in rel
        .parent()
        .context("Missing runtime directory")?
        .components()
    {
        source.push(part);
        let Some(dir) = open(&source, true)? else {
            return Ok(());
        };
        guards.push(dir);
        target.push(part);
        guards.push(directory(&target)?);
    }
    let Some(file) = open(&root.join(rel), false)? else {
        return Ok(());
    };
    let mut copy = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(stage.join(rel))?;
    const LIMIT: u64 = 512 * 1024 * 1024;
    ensure!(
        std::io::copy(&mut file.take(LIMIT + 1), &mut copy)? <= LIMIT,
        "Runtime too large"
    );
    copy.sync_all()?;
    copy.rewind()?;
    let mut hash = Sha256::new();
    std::io::copy(&mut copy, &mut hash)?;
    ensure!(
        format!("{:x}", hash.finalize()).eq_ignore_ascii_case(pin),
        "Could not verify {}. Restore it in System → Get Runtimes and try again.",
        rel.display()
    );
    Ok(())
}

// Even if the target appeared during staging, never replace it.
fn publish(from: &Path, to: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        use windows::{Win32::Storage::FileSystem::MoveFileW, core::HSTRING};
        // SAFETY: both nul-terminated path strings are valid for the call.
        unsafe {
            MoveFileW(
                &HSTRING::from(from.as_os_str()),
                &HSTRING::from(to.as_os_str()),
            )
        }?;
    }
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{CWD, RenameFlags, renameat_with};
        renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)?;
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    bail!("Unsupported platform");
    Ok(())
}

pub(super) fn install(
    base: &Path,
    root: &Path,
    version: &str,
    package: super::install::Package,
    restart: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    let v = parse_semver(version).context("Invalid release version")?;
    ensure!(
        version == format!("{}.{}.{}", v.major, v.minor, v.patch),
        "Expected a stable release version"
    );
    let _base = open(base, true)?.context("Missing launcher folder")?;
    let _saved = open(&base.join("launcher-config.json"), false)?.context("Save settings first")?;
    let mut config = Config::read_saved(base)?.context("Missing launcher settings")?;
    let paths = &mut config.paths;
    // Preserve the ordinary Windows spelling from the saved configuration,
    // even when the transaction lock uses a canonical verbatim path.
    let selected = paths.larp_exe.parent().context("Select the custom build")?;
    let _root = open(root, true)?.context("Missing custom installation")?;
    let _selected = open(selected, true)?.context("Missing selected installation")?;
    ensure!(
        selected.is_absolute()
            && paths
                .larp_exe
                .file_name()
                .is_some_and(|s| s.eq_ignore_ascii_case(PATCH_RUNNER))
            && same_file::is_same_file(root, selected)?,
        "The selected VODKA build changed. Reopen the launcher and try again."
    );
    let _core = open(&paths.larp_exe, false)?.context("Missing custom runner")?;
    crate::config::validate_path("dataDir", &paths.data_dir)?;
    let stock = selected.join("Stock");
    let _stock = directory(&stock)?;
    let dest = stock.join(format!("v{version}"));
    match fs::symlink_metadata(&dest) {
        Ok(_) => bail!("{} already exists. No files were replaced.", dest.display()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let stage = tempfile::Builder::new()
        .prefix(".vodka-stock-")
        .tempdir_in(&stock)?;
    {
        let dir = stage.path();
        let _stage = open(dir, true)?.context("Missing staging folder")?;
        // With no running launcher in the staging directory, apply returns
        // the paired launcher bytes instead of replacing a live executable.
        let (launcher, modern) = super::install::apply(package, dir, None, |_| Ok(()))?;
        let launcher = launcher.context("Missing stock launcher")?;
        ensure!(
            modern
                && !dir.join("larp.exe").try_exists()?
                && history::build_stamp(&fs::read(dir.join("vodka.exe"))?)?
                    == history::build_stamp(&launcher)?,
            "Expected a matching stock launcher and core"
        );
        let mut exe = File::create_new(dir.join("vodka-launcher.exe"))?;
        exe.write_all(&launcher)?;
        exe.sync_all()?;
        for (relative, pin) in crate::runtimes::runtime_files() {
            copy_runtime(root, dir, &relative, pin)?;
        }
        fs::create_dir(dir.join("cache"))?;
        File::create_new(dir.join("vodka-portable.txt"))?;
        paths.larp_exe = dest.join("vodka.exe");
        paths.cache_dir = dest.join("cache");
        paths.shader_replace.clear();
        config.save(dir)?;
    }
    publish(stage.path(), &dest).with_context(|| format!("Installing {}", dest.display()))?;
    let _ = stage.keep();
    let launcher = dest.join("vodka-launcher.exe");
    restart(&launcher).with_context(|| {
        format!(
            "The stock build was installed. Open {} manually.",
            launcher.display()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(paired: bool) -> super::super::install::Package {
        let mut archive = zip::ZipWriter::new(tempfile::tempfile().unwrap());
        for executable in ["vodka.exe", "vodka-launcher.exe"] {
            archive
                .start_file(executable, zip::write::SimpleFileOptions::default())
                .unwrap();
            let stamp = if paired || executable == "vodka.exe" {
                "0123456789ab"
            } else {
                "abc123123123"
            };
            write!(
                archive,
                "MZ{executable} VODKA-BUILD-ID:{stamp}-20261215123456;"
            )
            .unwrap();
        }
        super::super::install::unpack(archive.finish().unwrap(), None).unwrap()
    }

    fn fixture() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut config = Config::default();
        let paths = &mut config.paths;
        paths.larp_exe = root.join(PATCH_RUNNER);
        paths.bindings = root.join("bindings.ini");
        paths.data_dir = root.join("data");
        paths.mods_dir = root.join("mods");
        paths.cache_dir = root.join("cache");
        paths.shader_replace = root.join("old-shader-pack");
        for folder in [
            &paths.data_dir,
            &paths.mods_dir,
            &paths.cache_dir,
            &paths.shader_replace,
        ] {
            fs::create_dir(folder).unwrap();
        }
        fs::write(paths.data_dir.join("slot"), b"progress").unwrap();
        fs::write(&paths.larp_exe, b"custom").unwrap();
        fs::write(&paths.bindings, b"input").unwrap();
        fs::write(root.join("proxy.dll"), b"not a runtime").unwrap();
        config.save(root).unwrap();
        dir
    }

    #[test]
    fn stock_is_published_once_and_keeps_profile_paths() {
        let dir = fixture();
        let root = dir.path();
        let before = fs::read(root.join("launcher-config.json")).unwrap();
        let dest = root.join("Stock").join("v1.2.3");
        install(
            root,
            &root.canonicalize().unwrap(),
            "1.2.3",
            package(true),
            |launcher| {
                assert_eq!(launcher, dest.join("vodka-launcher.exe"));
                assert!(launcher.is_file() && dest.join("vodka-portable.txt").is_file());
                let paths = Config::read_saved(&dest)?.unwrap().paths;
                assert_eq!(paths.larp_exe, dest.join("vodka.exe"));
                assert!(paths.larp_exe.is_file());
                assert_eq!(paths.cache_dir, dest.join("cache"));
                assert!(paths.cache_dir.is_dir() && paths.shader_replace.as_os_str().is_empty());
                assert_eq!(paths.bindings, root.join("bindings.ini"));
                assert_eq!(paths.mods_dir, root.join("mods"));
                assert_eq!(paths.data_dir, root.join("data"));
                assert!(!dest.join("proxy.dll").exists());
                Ok(())
            },
        )
        .unwrap();
        fs::write(dest.join("vodka.exe"), b"already installed").unwrap();
        let err = install(root, root, "1.2.3", package(true), |_| panic!()).unwrap_err();
        assert!(err.to_string().contains(&dest.display().to_string()));
        assert_eq!(
            fs::read(dest.join("vodka.exe")).unwrap(),
            b"already installed"
        );
        assert_eq!(fs::read(root.join("launcher-config.json")).unwrap(), before);
        assert_eq!(fs::read(root.join("data/slot")).unwrap(), b"progress");
        assert_eq!(fs::read(root.join(PATCH_RUNNER)).unwrap(), b"custom");
    }

    #[test]
    fn rejected_version_mixed_build_or_unverified_runtime_never_publishes() {
        let dir = fixture();
        let root = dir.path();
        assert!(install(root, root, "1.2.3/../other", package(true), |_| panic!()).is_err());
        assert!(!root.join("Stock").exists());
        assert!(install(root, root, "1.2.3", package(false), |_| panic!()).is_err());
        fs::write(root.join("SDL3.dll"), b"corrupt").unwrap();
        assert!(install(root, root, "1.2.3", package(true), |_| panic!()).is_err());
        assert_eq!(fs::read_dir(root.join("Stock")).unwrap().count(), 0);
    }

    #[test]
    fn runtime_is_a_private_copy_and_publish_never_replaces_a_late_directory() {
        let root = tempfile::tempdir().unwrap();
        let stage = tempfile::tempdir_in(root.path()).unwrap();
        let rel = Path::new("D3D12/LICENSE.txt");
        fs::create_dir(root.path().join("D3D12")).unwrap();
        fs::write(root.path().join(rel), b"fixture").unwrap();
        let pin = format!("{:x}", Sha256::digest(b"fixture"));
        copy_runtime(root.path(), stage.path(), rel, &pin).unwrap();
        fs::write(root.path().join(rel), b"changed").unwrap();
        assert_eq!(fs::read(stage.path().join(rel)).unwrap(), b"fixture");
        let dest = root.path().join("late");
        fs::create_dir(&dest).unwrap();
        assert!(publish(stage.path(), &dest).is_err());
        assert_eq!(fs::read_dir(dest).unwrap().count(), 0);
    }
}
