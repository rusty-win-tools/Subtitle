use anyhow::{Context, Result, bail, ensure};
use std::{
    fs,
    io::Write,
    path::{Component, Path, PathBuf, Prefix},
};
use windows::{Win32::Storage::FileSystem::GetDriveTypeW, core::HSTRING};

pub fn extension(path: &Path) -> String {
    path.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
}

fn disk(path: &Path) -> Result<()> {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        bail!("Choose an absolute path on a local drive")
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        bail!("Use a local drive, not a network or device path")
    };
    let root = HSTRING::from(format!("{}:\\", char::from(letter)));
    let kind = unsafe { GetDriveTypeW(&root) };
    ensure!(
        path.is_absolute() && matches!(kind, 2 | 3 | 5 | 6),
        "Choose a file on a local drive"
    );
    Ok(())
}

pub fn local_file(path: &Path) -> Result<()> {
    disk(path)?;
    let real = path
        .canonicalize()
        .with_context(|| format!("Cannot open {}", path.display()))?;
    disk(&real)?;
    ensure!(real.is_file(), "Choose a regular file");
    Ok(())
}

pub fn save_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let dir = path.parent().context("Select an output folder")?;
    disk(dir)?;
    disk(&dir.canonicalize()?)?;
    ensure!(
        !path.try_exists()?,
        "That file already exists. Choose a different name."
    );
    let mut pending =
        tempfile::NamedTempFile::new_in(dir).context("Cannot write in this folder")?;
    pending.write_all(bytes)?;
    pending.as_file().sync_all()?;
    pending
        .persist_noclobber(path)
        .map_err(|e| e.error)
        .context("Could not save a new file. Check the name and folder permissions.")?;
    Ok(())
}

pub fn read_limited(path: &Path, max: u64) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut buf = Vec::new();
    fs::File::open(path)?.take(max + 1).read_to_end(&mut buf)?;
    ensure!(
        buf.len() as u64 <= max,
        "File exceeds the {} MiB limit",
        max / 1_048_576
    );
    Ok(buf)
}

pub fn stamp(ms: u64, separator: char) -> String {
    format!(
        "{:02}:{:02}:{:02}{separator}{:03}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60,
        ms % 1000
    )
}

pub fn clock(ms: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        ms / 3_600_000,
        ms / 60_000 % 60,
        ms / 1000 % 60
    )
}

pub fn destination(mut path: PathBuf, ext: &str) -> Result<PathBuf> {
    if path.extension().is_none() {
        path.set_extension(ext);
    }
    ensure!(
        extension(&path) == ext,
        "Select a filename ending in .{ext}"
    );
    Ok(path)
}
