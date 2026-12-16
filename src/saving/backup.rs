use super::*;
use std::time::UNIX_EPOCH;

pub(super) fn settings(c: &crate::config::Config) -> Option<(PathBuf, usize)> {
    if c.auto_backup == Some(false) {
        return None;
    }
    let root = c
        .backup_directory
        .as_deref()
        .map(crate::util::expand_tilde)
        .unwrap_or_else(|| {
            #[cfg(test)]
            {
                std::env::temp_dir()
                    .canonicalize()
                    .unwrap()
                    .join(format!("jaiba-test-backups-{}", std::process::id()))
            }
            #[cfg(not(test))]
            {
                crate::util::expand_tilde("~/.local/share/jaiba/backups")
            }
        });
    Some((root, c.backup_keep.unwrap_or(10)))
}

#[cfg(unix)]
fn private(m: &Metadata, mode: u32) -> bool {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid has no preconditions.
    m.uid() == unsafe { libc::geteuid() }
        && m.mode() & 0o7777 == mode
        && (m.is_dir() || m.nlink() == 1)
}
#[cfg(not(unix))]
fn private(_: &Metadata, _: u32) -> bool {
    false
}

#[cfg(unix)]
fn directory(path: &Path, create: bool) -> anyhow::Result<File> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
    use std::path::Component;
    ensure!(path.is_absolute(), "absolute directory required");
    let mut dir = File::open("/")?;
    let mut current = PathBuf::from("/");
    for part in path.components() {
        if part == Component::RootDir {
            continue;
        }
        ensure!(matches!(part, Component::Normal(_)), "invalid directory");
        current.push(part);
        if create {
            match fs::DirBuilder::new().mode(0o700).create(&current) {
                Ok(()) => dir.sync_all()?,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
                Err(e) => return Err(e.into()),
            }
        }
        dir = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
            .open(&current)?;
        let m = dir.metadata()?;
        // Only trusted ancestors or sticky system temporary directories.
        ensure!(
            (m.uid() == 0 || m.uid() == unsafe { libc::geteuid() })
                && (m.mode() & 0o022 == 0 || (m.uid() == 0 && m.mode() & 0o1000 != 0)),
            "unsafe ancestor"
        );
    }
    ensure!(
        private(&dir.metadata()?, 0o700),
        "private directory required"
    );
    Ok(dir)
}
#[cfg(not(unix))]
fn directory(_: &Path, _: bool) -> anyhow::Result<File> {
    anyhow::bail!("private backups unsupported")
}

pub(super) struct Recovery {
    dir: File,
    pub(super) path: PathBuf,
    revision: Revision,
    keep: usize,
}

pub(super) fn exclusive(path: &Path) -> anyhow::Result<File> {
    let mut opts = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    Ok(opts.create_new(true).write(true).open(path)?)
}
pub(super) fn create(
    root: &Path,
    keep: usize,
    path: &Path,
    source: &[u8],
    expected: &Revision,
) -> anyhow::Result<Recovery> {
    let active = path.canonicalize()?;
    ensure!(!active.starts_with(root), "vault inside backup directory");
    let id = format!(
        "{:x}",
        Sha256::digest(active.as_os_str().as_encoded_bytes())
    );
    directory(root, true)?;
    let folder = root.join(&id);
    let dir = directory(&folder, true)?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: dir owns the descriptor for the whole retention transaction.
        ensure!(
            unsafe { libc::flock(dir.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0,
            "backup directory busy"
        );
    }
    let time = UNIX_EPOCH.elapsed()?.as_nanos();
    let path = folder.join(format!(
        "jaiba-v1-{id}-{time:032x}-{:032x}-{:x}.kdbx",
        nonce()?,
        Sha256::digest(source)
    ));
    let mut tmp = Temp(Some(path.clone()), exclusive(&path)?);
    ensure!(
        private(&tmp.1.metadata()?, 0o600),
        "unsafe file permissions"
    );
    tmp.1.write_all(source)?;
    tmp.1.flush()?;
    tmp.1.sync_all()?;
    let (bytes, revision) = read(&path)?;
    ensure!(
        revision.digest == expected.digest
            && bytes == source
            && stamp(tmp.1.metadata()?)? == revision.stamp,
        "backup verification failed"
    );
    dir.sync_all()?;
    tmp.0 = None;
    Ok(Recovery {
        dir,
        path,
        revision,
        keep,
    })
}

impl Recovery {
    pub(super) fn check(&self) -> anyhow::Result<()> {
        let current = directory(parent(&self.path), false)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let (a, b) = (current.metadata()?, self.dir.metadata()?);
            ensure!(
                (a.dev(), a.ino()) == (b.dev(), b.ino()),
                "backup directory changed"
            );
        }
        ensure!(
            inspect(&self.path)? == self.revision.stamp,
            "backup changed"
        );
        Ok(())
    }
    pub(super) fn prune(self) -> anyhow::Result<()> {
        self.check()?;
        let id = parent(&self.path)
            .file_name()
            .and_then(|v| v.to_str())
            .context("vault identity")?;
        let prefix = format!("jaiba-v1-{id}-");
        let mut previous = Vec::new();
        for entry in fs::read_dir(parent(&self.path))? {
            let entry = entry?;
            let path = entry.path();
            if path == self.path {
                continue;
            }
            let name = entry.file_name();
            let Some(body) = name
                .to_str()
                .and_then(|n| n.strip_prefix(&prefix))
                .and_then(|n| n.strip_suffix(".kdbx"))
            else {
                continue;
            };
            let fields: Vec<_> = body.split('-').collect();
            if fields.iter().map(|s| s.len()).ne([32, 32, 64])
                || !fields
                    .iter()
                    .all(|s| s.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                continue;
            }
            let m = fs::symlink_metadata(&path)?;
            if !m.is_file() || !private(&m, 0o600) {
                continue;
            }
            let (bytes, rev) = read(&path)?;
            if bytes.starts_with(&[3, 217, 162, 154, 103, 251, 75, 181])
                && format!("{:x}", Sha256::digest(&bytes)) == fields[2]
            {
                previous.push((path, rev));
            }
        }
        previous.sort_by(|a, b| b.0.cmp(&a.0));
        for (path, rev) in previous.into_iter().skip(self.keep - 1) {
            self.check()?;
            ensure!(inspect(&path)? == rev.stamp, "recovery point changed");
            fs::remove_file(path)?;
        }
        self.dir.sync_all()?;
        Ok(())
    }
}
