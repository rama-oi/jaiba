//! Only the event loop owns a commit capability. A background task can
//! return a verified encrypted candidate, never publish it.
use crate::{
    app::{App, Screen},
    config::AuthenticationMethod,
};
use anyhow::{Context, ensure};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use keepass::{Database, DatabaseKey};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

mod backup;
pub fn nonce() -> anyhow::Result<u128> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("randomness unavailable"))?;
    Ok(u128::from_ne_bytes(bytes))
}

#[derive(Clone, PartialEq, Eq)]
pub struct Revision {
    digest: [u8; 32],
    stamp: Stamp,
}
#[derive(Clone, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    identity: (u64, u64, u32, i64, i64),
}
fn stamp(m: Metadata) -> anyhow::Result<Stamp> {
    ensure!(m.is_file(), "regular file required");
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    Ok(Stamp {
        len: m.len(),
        modified: m.modified()?,
        #[cfg(unix)]
        identity: (m.dev(), m.ino(), m.mode(), m.ctime(), m.ctime_nsec()),
    })
}
fn inspect(path: &Path) -> anyhow::Result<Stamp> {
    stamp(fs::symlink_metadata(path)?)
}
pub fn read(path: &Path) -> anyhow::Result<(Vec<u8>, Revision)> {
    let before = inspect(path)?;
    let mut file = File::open(path)?;
    ensure!(stamp(file.metadata()?)? == before, "file changed");
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    ensure!(
        inspect(path)? == before && before.len == bytes.len() as u64,
        "file changed"
    );
    let digest = Sha256::digest(&bytes).into();
    Ok((
        bytes,
        Revision {
            digest,
            stamp: before,
        },
    ))
}
const CONFLICT: &str = "Database has changed outside Jaiba.\n\nSaving was cancelled.\nThe external database has not been overwritten.";
fn original(path: &Path, expected: &Revision) -> anyhow::Result<Vec<u8>> {
    let (bytes, revision) = read(path).map_err(|_| anyhow::anyhow!(CONFLICT))?;
    ensure!(&revision == expected, CONFLICT);
    Ok(bytes)
}
struct Temp(Option<PathBuf>, File);
impl Drop for Temp {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            // Do not unlink a replacement at a former temporary name.
            if inspect(path).is_ok_and(|actual| {
                self.1
                    .metadata()
                    .ok()
                    .and_then(|m| stamp(m).ok())
                    .is_some_and(|ours| actual == ours)
            }) {
                let _ = fs::remove_file(path);
            }
        }
    }
}
struct Candidate {
    #[cfg(feature = "yubikey")]
    presence: crate::presence::Session,
    recovery: Option<backup::Recovery>,
    temp: Temp,
    file: File,
    revision: Revision,
    _guard: File,
    directory: Option<File>,
}
fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}
fn lock(path: &Path) -> anyhow::Result<File> {
    inspect(path)?;
    let file = File::open(path)?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: the live File owns this descriptor until the guard drops.
        ensure!(
            unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0,
            "Another save is in progress"
        );
    }
    #[cfg(not(unix))]
    file.try_lock()?;
    Ok(file)
}

#[derive(Clone, Copy, PartialEq)]
enum Stage {
    Create,
    Write,
    Flush,
    Sync,
    Validate,
    Replace,
}
#[cfg(test)]
thread_local! {static FAIL:std::cell::Cell<Option<Stage>>=const{std::cell::Cell::new(None)};}
fn checkpoint(_stage: Stage) -> anyhow::Result<()> {
    #[cfg(test)]
    ensure!(FAIL.get() != Some(_stage), "injected failure");
    Ok(())
}
#[cfg(all(feature = "yubikey", test))]
thread_local! {static DISCONNECT:std::cell::Cell<Option<crate::presence::Session>>=const{std::cell::Cell::new(None)};}
fn prepare(
    path: &Path,
    expected: &Revision,
    db: Database,
    key: DatabaseKey,
    hardware: bool,
    cancel: &AtomicBool,
) -> anyhow::Result<Candidate> {
    let check = || {
        ensure!(!cancel.load(Ordering::Acquire), "Cancelled");
        Ok::<_, anyhow::Error>(())
    };
    check()?;
    let guard = lock(path).map_err(|e| {
        if !path.exists() {
            anyhow::anyhow!(CONFLICT)
        } else {
            e
        }
    })?;
    let source = original(path, expected)?;
    let version = keepass::config::DatabaseVersion::parse(&source)?;
    ensure!(
        version == db.config.version && db.write_blocker().is_none(),
        "Source version mismatch or unsupported content"
    );
    if hardware {
        let authenticated = Database::parse(&source, key.clone())
            .map_err(|_| anyhow::anyhow!("Source authentication failed"))?;
        ensure!(
            authenticated.config == db.config
                && authenticated.root().id() == db.root().id()
                && authenticated.write_blocker().is_none(),
            "Source configuration mismatch"
        );
    }
    check()?;
    let mut bytes = Vec::new();
    db.save(&mut bytes, key.clone())
        .map_err(|_| anyhow::anyhow!("Encryption failed"))?;
    check()?;
    let dir = parent(path);
    let tmp = dir.join(format!(".jaiba-{:032x}.tmp", nonce()?));
    let mut options = OpenOptions::new();
    options.create_new(true).write(true).read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    checkpoint(Stage::Create)?;
    let mut file = options.open(&tmp)?;
    let cleanup = file.try_clone().inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })?;
    let temp = Temp(Some(tmp.clone()), cleanup);
    checkpoint(Stage::Write)?;
    file.write_all(&bytes)?;
    checkpoint(Stage::Flush)?;
    file.flush()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = guard.metadata()?.permissions().mode();
        ensure!(mode & 0o200 != 0, "Destination is read-only");
        file.set_permissions(fs::Permissions::from_mode(mode & 0o600))?;
    }
    checkpoint(Stage::Sync)?;
    file.sync_all()?;
    check()?;
    let (disk, revision) = read(&tmp)?;
    ensure!(bytes == disk, "Candidate mismatch");
    checkpoint(Stage::Validate)?;
    #[cfg(all(feature = "yubikey", test))]
    DISCONNECT.with(|s| {
        if let Some(session) = s.take() {
            crate::presence::remove(&session)
        }
    });
    let reopened = Database::parse(&disk, key)
        .map_err(|_| anyhow::anyhow!("Candidate authentication failed"))?;
    // Full model equality includes cryptographic settings, binary bytes, protection
    // flags, identifiers, history, deleted objects and metadata. Never log the model.
    ensure!(db == reopened, "Candidate content mismatch");
    check()?;
    original(path, expected)?;
    Ok(Candidate {
        #[cfg(feature = "yubikey")]
        presence: Default::default(),
        recovery: None,
        temp,
        file,
        revision,
        _guard: guard,
        directory: File::open(dir).ok(),
    })
}
impl Candidate {
    fn commit(
        mut self,
        path: &Path,
        expected: &Revision,
    ) -> anyhow::Result<(Option<Revision>, Option<File>, Option<backup::Recovery>)> {
        if let Some(r) = &self.recovery {
            r.check()?;
        }
        let tmp = self.temp.0.as_ref().context("Missing candidate")?;
        ensure!(
            inspect(tmp)? == self.revision.stamp
                && stamp(self.file.metadata()?)? == self.revision.stamp,
            "Candidate changed"
        );
        ensure!(
            inspect(path).ok().as_ref() == Some(&expected.stamp),
            CONFLICT
        );
        checkpoint(Stage::Replace)?;
        #[cfg(feature = "yubikey")]
        ensure!(
            crate::presence::valid(&self.presence, None),
            "USB monitor lost"
        );
        // Irreversible boundary. No fallible return after successful rename.
        fs::rename(tmp, path)?;
        self.temp.0 = None;
        let revision = self
            .file
            .metadata()
            .ok()
            .and_then(|m| stamp(m).ok())
            .map(|stamp| Revision {
                stamp,
                digest: self.revision.digest,
            });
        Ok((revision, self.directory, self.recovery))
    }
}

#[derive(Default)]
pub struct Save {
    pub consent: bool,
    prompt: Option<KeyEvent>,
    job: Option<Job>,
    pub new_key: Option<DatabaseKey>,
    pub failed: Option<String>,
}
struct Job {
    device: Option<(u32, u8)>,
    cancel: Arc<AtomicBool>,
    receiver: mpsc::Receiver<anyhow::Result<Candidate>>,
    vault: usize,
    tab: usize,
    path: PathBuf,
    expected: Revision,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
fn supported(app: &App) -> bool {
    app.kdbx
        .as_ref()
        .is_some_and(|db| db.write_blocker().is_none())
}
pub fn writable(app: &App) -> bool {
    if !supported(app) {
        return false;
    }
    app.tabs.get(app.active_tab).is_some_and(|t| {
        t.revision.is_some()
            && (app.config.authentication.method != AuthenticationMethod::Yubikey
                || t.serial.is_some())
    })
}
pub fn start(app: &mut App) {
    if app.save.job.is_some() {
        return;
    }
    app.unsaved_changes = true;
    app.save.failed = None;
    if let Err(e) = launch(app) {
        app.save.failed = Some(e.to_string());
    }
}
fn launch(app: &mut App) -> anyhow::Result<()> {
    ensure!(
        app.save.consent && writable(app),
        "No authorized writable session"
    );
    let tab = &app.tabs[app.active_tab];
    let expected = tab.revision.clone().context("Missing revision")?;
    let path = tab.path.clone();
    let db = app.kdbx.as_ref().context("Locked")?.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    let hardware = app.config.authentication.method == AuthenticationMethod::Yubikey;
    let key = if hardware {
        #[cfg(not(feature = "yubikey"))]
        anyhow::bail!("Hardware disabled");
        #[cfg(feature = "yubikey")]
        {
            let settings = &app.config.yubikey;
            let serial = tab.serial.context("Missing serial")?;
            ensure!(
                settings.permits(serial)
                    && tab.slot == Some(settings.slot)
                    && app.config.default_database.as_ref() == Some(&path),
                "Vault mismatch"
            );
            let provider = crate::worker::SupervisedProvider::new(
                serial,
                settings.slot,
                std::time::Duration::from_secs(settings.touch_timeout_seconds),
                cancel.clone(),
            );
            #[cfg(test)]
            let provider = {
                let mut p = provider;
                p.set_test_script(app.hardware_test_script);
                p
            };
            DatabaseKey::new().with_challenge_response_key(keepass::ChallengeResponseKey::External(
                keepass::ExternalChallengeProvider::new(Arc::new(provider)),
            ))
        }
    } else {
        app.save
            .new_key
            .as_ref()
            .or(app.db_key.as_ref())
            .context("Locked")?
            .clone()
    };
    let (tx, receiver) = mpsc::channel();
    let job = Job {
        device: tab.serial.zip(tab.slot),
        cancel: cancel.clone(),
        receiver,
        vault: app.selected_vault,
        tab: app.active_tab,
        path: path.clone(),
        expected: expected.clone(),
    };
    app.save_threads.retain(|t| !t.is_finished());
    #[cfg(feature = "yubikey")]
    let session = app.presence.clone();
    #[cfg(all(feature = "yubikey", test))]
    let disconnect = app.disconnect_at_validation;
    let settings = backup::settings(&app.config);
    let thread = std::thread::Builder::new().spawn(move || {
        #[cfg(all(feature = "yubikey", test))]
        if disconnect {
            DISCONNECT.set(Some(session.clone()));
        }
        #[cfg(feature = "yubikey")]
        if !crate::presence::valid(&session, None) {
            return;
        }
        let result =
            prepare(&path, &expected, db, key, hardware, &cancel).and_then(|mut candidate| {
                if let Some((root, keep)) = settings {
                    ensure!(!cancel.load(Ordering::Acquire), "Save cancelled");
                    let source = original(&path, &expected)?;
                    candidate.recovery = Some(
                        backup::create(&root, keep, &path, &source, &expected)
                            .context("Encrypted backup failed. Original unchanged.")?,
                    );
                    original(&path, &expected)?;
                }
                #[cfg(feature = "yubikey")]
                {
                    crate::presence::fresh(&session)?;
                    candidate.presence = session;
                }
                Ok(candidate)
            });
        let _ = tx.send(result);
    })?;
    app.save_threads.push(thread);
    app.save.job = Some(job);
    Ok(())
}
pub fn poll(app: &mut App) {
    #[cfg(feature = "yubikey")]
    if crate::presence::enforce(app) {
        return;
    }
    if app.sync_warning.swap(false, Ordering::AcqRel) && !matches!(app.screen, Screen::Login) {
        app.status =
            Some("A prior save committed but directory sync or backup retention failed".into());
    }
    let Some(job) = app.save.job.as_ref() else {
        return;
    };
    let result = match job.receiver.try_recv() {
        Err(mpsc::TryRecvError::Empty) => return,
        Err(_) => Err(anyhow::anyhow!("Save task stopped")),
        Ok(r) => r,
    };
    let job = app.save.job.take().unwrap();
    let result = (|| {
        ensure!(!job.cancel.load(Ordering::Acquire), "Save cancelled");
        ensure!(
            app.save.consent
                && app.unsaved_changes
                && app.selected_vault == job.vault
                && app.active_tab == job.tab
                && app.active_database_path().as_ref() == Some(&job.path)
                && app.tabs[job.tab].serial.zip(app.tabs[job.tab].slot) == job.device
                && app.tabs[job.tab].revision.as_ref() == Some(&job.expected),
            "Stale save rejected"
        );
        result?.commit(&job.path, &job.expected)
    })();
    match result {
        Ok((revision, directory, recovery)) => {
            let warning = app.sync_warning.clone();
            let sync = directory.and_then(|dir| {
                std::thread::Builder::new()
                    .spawn(move || {
                        if dir.sync_all().is_err() || recovery.is_some_and(|r| r.prune().is_err()) {
                            warning.store(true, Ordering::Release)
                        }
                    })
                    .ok()
            });
            let syncing = sync.is_some();
            if let Some(thread) = sync {
                app.save_threads.push(thread)
            }
            app.tabs[job.tab].revision = revision;
            if let Some(key) = app.save.new_key.take() {
                app.db_key = Some(key)
            }
            app.unsaved_changes = false;
            app.save = Save::default();
            app.status = Some(
                if !writable(app) {
                    "Saved. Reopen to edit."
                } else if syncing {
                    "Saved"
                } else {
                    "Saved. Directory sync unavailable."
                }
                .into(),
            );
        }
        Err(e) => app.save.failed = Some(e.to_string()),
    }
}
pub fn modal(app: &App) -> bool {
    app.save.prompt.is_some() || app.unsaved_changes
}
pub fn draw(frame: &mut ratatui::Frame, app: &App) {
    let message = if app.save.prompt.is_some() {
        "Before editing\n\nAny lock (Ctrl+K, timeout or device loss) discards unsaved drafts, even after a failed save.\nNo recovery copy is kept.\n\n[Ctrl+Y] This edit   [Ctrl+T] This tab until lock   [Esc] Cancel".into()
    } else if let Some(job) = &app.save.job {
        let name = app
            .config
            .vaults
            .get(app.selected_vault)
            .map(|v| v.name.as_str())
            .unwrap_or("current");
        #[cfg(feature = "yubikey")]
        let name = if let Some(serial) = app.tabs[job.tab].serial {
            format!("{name} · {}", app.config.yubikey.label(serial))
        } else {
            name.to_owned()
        };
        let touch = if app.config.authentication.method == AuthenticationMethod::Yubikey {
            "Touch your YubiKey to authorize saving.\nUp to three touches: original, encryption, verification."
        } else {
            "Encrypting and verifying database."
        };
        if job.cancel.load(Ordering::Acquire) {
            "Cancelling save…".into()
        } else {
            format!("Saving vault: {name}\n\n{touch}\n\n[Esc] Cancel")
        }
    } else {
        format!(
            "{}\n\nUnsaved changes. [R] Retry\nAny lock discards unsaved changes.",
            app.save.failed.as_deref().unwrap_or("Save failed")
        )
    };
    frame.render_widget(
        ratatui::widgets::Paragraph::new(message).wrap(ratatui::widgets::Wrap { trim: false }),
        frame.area(),
    );
}
pub fn intercept(app: &mut App, key: KeyEvent) -> bool {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    if let Some(pending) = app.save.prompt {
        if key.code == KeyCode::Esc {
            app.save.prompt = None;
        } else if ctrl && matches!(key.code, KeyCode::Char('y' | 'Y' | 't' | 'T')) {
            if let Some(tab) = app.tabs.get_mut(app.active_tab) {
                tab.draft_session = matches!(key.code, KeyCode::Char('t' | 'T'));
            }
            app.save.prompt = None;
            app.save.consent = true;
            crate::app::handle_event(app, crossterm::event::Event::Key(pending));
        }
        return true;
    }
    if let Some(job) = &app.save.job {
        if key.code == KeyCode::Esc {
            job.cancel.store(true, Ordering::Release);
        }
        return true;
    }
    if app.unsaved_changes {
        if matches!(key.code, KeyCode::Char('r' | 'R')) {
            start(app)
        }
        return true;
    }
    let mutation = match app.screen {
        Screen::Index => {
            ctrl && (matches!(key.code, KeyCode::Char('a' | 'A'))
                || (matches!(key.code, KeyCode::Char('h' | 'H')) && app.selected_entry().is_some()))
        }
        Screen::Edit => matches!(key.code, KeyCode::Enter | KeyCode::Char('d' | 'D')),
        Screen::Settings => {
            key.code == KeyCode::Enter
                && matches!(
                    app.settings_state.selected(),
                    Some(
                        crate::input::settings::IMPORT_ROW
                            | crate::input::settings::CHANGE_PASSWORD_ROW
                    )
                )
        }
        _ => false,
    };
    if mutation && !writable(app) {
        let reason = app
            .kdbx
            .as_ref()
            .and_then(Database::write_blocker)
            .unwrap_or("reopen the vault before editing");
        app.status = Some(format!("Read-only: {reason}"));
        return true;
    }
    if mutation
        && app.config.authentication.method == AuthenticationMethod::Yubikey
        && matches!(app.screen, Screen::Settings)
        && app.settings_state.selected() != Some(crate::input::settings::IMPORT_ROW)
    {
        return false;
    }
    if mutation && !app.save.consent && writable(app) {
        if app
            .tabs
            .get(app.active_tab)
            .is_some_and(|tab| tab.draft_session)
        {
            app.save.consent = true;
            return false;
        }
        app.save.prompt = Some(key);
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fixture {
        dir: PathBuf,
        path: PathBuf,
        db: Database,
        key: DatabaseKey,
        revision: Revision,
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }
    impl Fixture {
        fn version(minor: u16) -> Self {
            let dir = std::env::temp_dir().join(format!("jaiba-save-{}", nonce().unwrap()));
            fs::create_dir(&dir).unwrap();
            let path = dir.join("vault.kdbx");
            let mut db = Database::new();
            db.config.version = keepass::config::DatabaseVersion::KDB4(minor);
            db.config.kdf_config = keepass::config::KdfConfig::Aes { rounds: 100 };
            let key = DatabaseKey::new().with_password("synthetic");
            db.save(&mut File::create_new(&path).unwrap(), key.clone())
                .unwrap();
            let revision = read(&path).unwrap().1;
            Self {
                dir,
                path,
                db,
                key,
                revision,
            }
        }
        fn stage(&self) -> anyhow::Result<Candidate> {
            prepare(
                &self.path,
                &self.revision,
                self.db.clone(),
                self.key.clone(),
                false,
                &AtomicBool::new(false),
            )
        }
    }
    #[test]
    fn verified_backup_retention_recovery_and_isolation() {
        let f = Fixture::version(0);
        let g = Fixture::version(1);
        let root = f.dir.canonicalize().unwrap().join("private");
        let bytes = original(&f.path, &f.revision).unwrap();
        let make = || backup::create(&root, 1, &f.path, &bytes, &f.revision).unwrap();
        let other = backup::create(
            &root,
            1,
            &g.path,
            &original(&g.path, &g.revision).unwrap(),
            &g.revision,
        )
        .unwrap();
        let first = make();
        let old = first.path.clone();
        assert!(backup::exclusive(&old).is_err());
        drop(first);
        let unmanaged = parent(&old).join("other.kdbx");
        fs::write(&unmanaged, b"keep").unwrap();
        let latest = make();
        let saved = latest.path.clone();
        let mut c = f.stage().unwrap();
        c.recovery = Some(latest);
        let (_, _, r) = c.commit(&f.path, &f.revision).unwrap();
        assert!(old.exists());
        r.unwrap().prune().unwrap();
        assert!(!old.exists() && unmanaged.exists() && other.path.exists());
        assert_eq!(fs::read(&saved).unwrap(), bytes);
        let recovered = Database::open(&mut File::open(saved).unwrap(), f.key.clone()).unwrap();
        assert_eq!(
            recovered.config.version,
            keepass::config::DatabaseVersion::KDB4(0)
        );
    }
    #[cfg(unix)]
    #[test]
    fn backup_refuses_tampering_links_and_unsafe_permissions() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let f = Fixture::version(1);
        let root = f.dir.canonicalize().unwrap().join("private");
        let bytes = original(&f.path, &f.revision).unwrap();
        let make = |path: &Path, data: &[u8]| backup::create(path, 1, &f.path, data, &f.revision);
        assert!(make(&root, b"corrupt").is_err());
        let link = f.dir.canonicalize().unwrap().join("link");
        symlink(&root, &link).unwrap();
        assert!(make(&link, &bytes).is_err());
        let r = make(&root, &bytes).unwrap();
        assert_eq!(
            fs::metadata(&r.path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::write(&r.path, b"bad").unwrap();
        let mut c = f.stage().unwrap();
        c.recovery = Some(r);
        assert!(c.commit(&f.path, &f.revision).is_err());
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(make(&root, &bytes).is_err());
        assert_eq!(original(&f.path, &f.revision).unwrap(), bytes);
    }
    #[test]
    fn failed_stages_preserve_original_and_cleanup() {
        check_failed_stages_preserve_original_and_cleanup(1);
    }

    #[test]
    fn kdbx40_failed_stages_preserve_original_and_cleanup() {
        check_failed_stages_preserve_original_and_cleanup(0);
    }

    fn check_failed_stages_preserve_original_and_cleanup(minor: u16) {
        let f = Fixture::version(minor);
        for stage in [
            Stage::Create,
            Stage::Write,
            Stage::Flush,
            Stage::Sync,
            Stage::Validate,
            Stage::Replace,
        ] {
            FAIL.set(Some(stage));
            let result = f.stage().and_then(|c| c.commit(&f.path, &f.revision));
            FAIL.set(None);
            assert!(result.is_err());
            assert!(original(&f.path, &f.revision).is_ok());
            assert_eq!(fs::read_dir(&f.dir).unwrap().count(), 1);
        }
    }
    #[test]
    fn concurrent_save_and_candidate_tampering() {
        check_concurrent_save_and_candidate_tampering(1);
    }

    #[test]
    fn kdbx40_concurrent_save_and_candidate_tampering() {
        check_concurrent_save_and_candidate_tampering(0);
    }

    fn check_concurrent_save_and_candidate_tampering(minor: u16) {
        let f = Fixture::version(minor);
        let c = f.stage().unwrap();
        assert!(f.stage().is_err());
        fs::write(c.temp.0.as_ref().unwrap(), b"invalid").unwrap();
        assert!(c.commit(&f.path, &f.revision).is_err());
        assert!(original(&f.path, &f.revision).is_ok());
        let c = f.stage().unwrap();
        let (revision, _, _) = c.commit(&f.path, &f.revision).unwrap();
        assert!(original(&f.path, &revision.unwrap()).is_ok());
        assert!(f.stage().is_err());
    }
    #[test]
    fn external_edits_replacement_and_removal() {
        check_external_edits_replacement_and_removal(1);
    }

    #[test]
    fn kdbx40_external_edits_replacement_and_removal() {
        check_external_edits_replacement_and_removal(0);
    }

    fn check_external_edits_replacement_and_removal(minor: u16) {
        for i in 0..3 {
            let f = Fixture::version(minor);
            let c = f.stage().unwrap();
            match i {
                0 => fs::write(&f.path, b"external").unwrap(),
                1 => {
                    let other = f.dir.join("external");
                    fs::copy(&f.path, &other).unwrap();
                    fs::rename(other, &f.path).unwrap()
                }
                _ => fs::remove_file(&f.path).unwrap(),
            }
            let expected = fs::read(&f.path).ok();
            assert!(c.commit(&f.path, &f.revision).is_err());
            assert!(f.stage().is_err());
            assert_eq!(expected, fs::read(&f.path).ok());
        }
    }
    #[cfg(feature = "yubikey")]
    #[test]
    fn rotation_and_independent_candidate_verification() {
        check_rotation_and_independent_candidate_verification(1);
    }
    #[cfg(feature = "yubikey")]
    #[test]
    fn kdbx40_rotation_and_independent_candidate_verification() {
        check_rotation_and_independent_candidate_verification(0);
    }
    #[cfg(feature = "yubikey")]
    fn check_rotation_and_independent_candidate_verification(minor: u16) {
        use keepass::{ChallengeResponseKey, ChallengeResponseProvider, ExternalChallengeProvider};
        use std::sync::Mutex;
        struct Trace(Mutex<Vec<Vec<u8>>>);
        impl ChallengeResponseProvider for Trace {
            fn respond(&self, c: &[u8]) -> Result<Vec<u8>, String> {
                self.0.lock().unwrap().push(c.to_vec());
                Ok(vec![42; 20])
            }
        }
        let trace = Arc::new(Trace(Mutex::new(Vec::new())));
        let key = DatabaseKey::new().with_challenge_response_key(ChallengeResponseKey::External(
            ExternalChallengeProvider::new(trace.clone()),
        ));
        let f = Fixture::version(minor);
        f.db.save(&mut File::create(&f.path).unwrap(), key.clone())
            .unwrap();
        let rev = read(&f.path).unwrap().1;
        let _candidate = prepare(
            &f.path,
            &rev,
            f.db.clone(),
            key,
            true,
            &AtomicBool::new(false),
        )
        .unwrap();
        let calls = trace.0.lock().unwrap();
        assert_eq!(calls.len(), 4);
        assert!(calls[0] == calls[1] && calls[1] != calls[2] && calls[2] == calls[3]);
    }
    #[test]
    fn version_change_is_never_implicit() {
        for minor in [0, 1] {
            let mut f = Fixture::version(minor);
            f.db.config.version = keepass::config::DatabaseVersion::KDB4(1 - minor);
            assert!(f.stage().is_err());
            assert!(original(&f.path, &f.revision).is_ok());
        }
    }

    #[test]
    fn kdbx40_rejects_features_it_cannot_express() {
        let f = Fixture::version(0);
        for case in 0..5 {
            let mut db = f.db.clone();
            match case {
                0 => db.root_mut().tags.push("group-tag".into()),
                1 => db.root_mut().add_entry().quality_check = false,
                2 => db.root_mut().set_icon_custom_new(vec![1]).name = Some("named".into()),
                3 => {
                    db.meta
                        .custom_data
                        .entry("dated".into())
                        .or_default()
                        .last_modification_time = Some(keepass::db::Times::now())
                }
                _ => db.config.version = keepass::config::DatabaseVersion::KDB4(2),
            }
            let mut bytes = Vec::new();
            assert!(
                db.write_blocker().is_some()
                    && db.save(&mut bytes, f.key.clone()).is_err()
                    && bytes.is_empty()
            );
        }
    }
    #[test]
    fn kdbx40_password_and_keyfile_keep_both_factors() {
        let mut f = Fixture::version(0);
        let keyfile = f.dir.join("fixture.key");
        fs::write(&keyfile, b"local synthetic key").unwrap();
        f.key = crate::db::build_database_key("pw", Some(&keyfile)).unwrap();
        f.db.save(&mut File::create(&f.path).unwrap(), f.key.clone())
            .unwrap();
        f.revision = read(&f.path).unwrap().1;
        f.stage().unwrap().commit(&f.path, &f.revision).unwrap();
        assert!(crate::db::unlock_database(&f.path, "pw", None).is_err());
        assert!(crate::db::unlock_database(&f.path, "wrong", Some(&keyfile)).is_err());
        let (db, _, _) = crate::db::unlock_database(&f.path, "pw", Some(&keyfile)).unwrap();
        assert!(db == f.db);
    }
    #[test]
    fn rich_kdbx40_and_41_round_trip() {
        use keepass::db::{CustomDataItem, CustomDataValue, Times, Value, fields};
        for minor in [0, 1] {
            let mut f = Fixture::version(minor);
            let db = &mut f.db;
            db.meta.database_name = Some("Synthetic 雪".into());
            db.meta.database_description = Some("metadata & notes".into());
            db.meta.settings_changed = Some(Times::epoch());
            let item = CustomDataItem {
                value: Some(CustomDataValue::String("test-value!".into())),
                last_modification_time: (minor == 1).then(Times::epoch),
            };
            db.meta.custom_data.insert("plugin".into(), item.clone());
            let old = db.root_mut().add_entry().id();
            db.entry_mut(old).unwrap().remove();
            db.deleted_objects.insert(old.uuid(), Some(Times::epoch()));
            let mut root = db.root_mut();
            let mut group = root.add_group();
            group.name = "first".into();
            group.custom_data.insert("group".into(), item.clone());
            if minor == 1 {
                group.tags.push("group-tag".into());
            }
            let mut sub = group.add_group();
            sub.name = "second".into();
            let mut e = sub.add_entry();
            let id = e.id();
            e.times.creation = Some(Times::epoch());
            e.tags = vec!["work".into(), "test".into()];
            e.custom_data.insert("entry".into(), item);
            e.set_unprotected(fields::TITLE, "before");
            e.set_protected(fields::PASSWORD, "synthetic password");
            e.set_unprotected(fields::USERNAME, "test-user");
            e.set_unprotected(fields::URL, "https://example.invalid/");
            e.set_protected(fields::NOTES, "line one\nline two");
            e.set_protected("Private field", "protected synthetic data");
            e.set_unprotected("Whitespace", "  padded  ");
            e.quality_check = minor == 0;
            e.track_changes().set_unprotected(fields::TITLE, "after");
            e.add_attachment("data.bin", Value::protected(vec![0u8, 255, 1, 2, 3]));
            e.add_attachment("public.bin", Value::unprotected(vec![0u8, 4, 7]));
            let mut icon = e.set_icon_custom_new(vec![137, 80, 78, 71, 13, 10, 26, 10]);
            icon.last_modification_time = None;
            if minor == 1 {
                icon.name = Some("icon".into());
                icon.last_modification_time = Some(Times::epoch());
            }
            db.save(&mut File::create(&f.path).unwrap(), f.key.clone())
                .unwrap();
            let (bytes, rev) = read(&f.path).unwrap();
            f.revision = rev;
            let parsed = Database::parse(&bytes, f.key.clone()).unwrap();
            assert!(
                parsed.write_blocker().is_none(),
                "{:?}",
                parsed.write_blocker()
            );
            assert!(*db == parsed, "fixture changed on initial parsing");
            let mut e = db.entry_mut(id).unwrap();
            e.set_unprotected(fields::TITLE, "edited");
            f.stage().unwrap().commit(&f.path, &f.revision).unwrap();
            let saved = fs::read(&f.path).unwrap();
            assert_eq!(&saved[8..12], &[minor as u8, 0, 4, 0]);
            let xml =
                String::from_utf8(Database::get_xml(&mut saved.as_slice(), f.key.clone()).unwrap())
                    .unwrap();
            assert!(xml.contains("<DeletionTime>") && !xml.contains("<deletion_time>"));
            assert!(!xml.contains("protected synthetic data"));
            assert_eq!(xml.contains("<QualityCheck>"), minor == 1);
            assert_eq!(xml.contains("<Name>icon</Name>"), minor == 1);
            let reopened = Database::parse(&saved, f.key.clone()).unwrap();
            assert!(f.db == reopened);
            let e = reopened.entry(id).unwrap();
            assert_eq!(
                e.history.as_ref().unwrap().get_entries()[0].get_title(),
                Some("before")
            );
            assert_eq!(
                e.attachment_by_name("data.bin").unwrap().data.get(),
                &[0, 255, 1, 2, 3]
            );
        }
    }
    #[test]
    fn kdbx40_delete_preserves_remaining_attachment_and_history() {
        use keepass::db::Value;
        let mut f = Fixture::version(0);
        let mut root = f.db.root_mut();
        let mut first = root.add_entry();
        let id = first.id();
        first.add_attachment("first", Value::unprotected(vec![1u8]));
        let mut second = root.add_entry();
        let retained = second.id();
        second.add_attachment("second", Value::protected(vec![2u8, 3]));
        second.track_changes().set_unprotected("Title", "after");
        f.db.save(&mut File::create(&f.path).unwrap(), f.key.clone())
            .unwrap();
        let (bytes, rev) = read(&f.path).unwrap();
        f.db = Database::parse(&bytes, f.key.clone()).unwrap();
        f.revision = rev;
        f.db.entry_mut(id).unwrap().track_changes().remove();
        f.db.compact_attachment_ids();
        f.stage().unwrap().commit(&f.path, &f.revision).unwrap();
        let reopened = Database::open(&mut File::open(&f.path).unwrap(), f.key.clone()).unwrap();
        assert!(reopened.deleted_objects.contains_key(&id.uuid()));
        let entry = reopened.entry(retained).unwrap();
        for version in [&entry, &entry.historical(0).unwrap()] {
            let binary = version.attachment_by_name("second").unwrap();
            assert!(binary.data.is_protected() && binary.data.get() == &[2, 3]);
        }
    }
    #[cfg(feature = "yubikey")]
    #[test]
    fn kdbx40_wrong_response_on_candidate_reopen_cannot_commit() {
        use keepass::{ChallengeResponseKey, ChallengeResponseProvider, ExternalChallengeProvider};
        use std::sync::atomic::AtomicUsize;
        struct WrongOnFourthCall(AtomicUsize);
        impl ChallengeResponseProvider for WrongOnFourthCall {
            fn respond(&self, _: &[u8]) -> Result<Vec<u8>, String> {
                Ok(vec![
                    if self.0.fetch_add(1, Ordering::SeqCst) == 3 {
                        2
                    } else {
                        1
                    };
                    20
                ])
            }
        }
        let provider = Arc::new(WrongOnFourthCall(AtomicUsize::new(0)));
        let key = DatabaseKey::new().with_challenge_response_key(ChallengeResponseKey::External(
            ExternalChallengeProvider::new(provider.clone()),
        ));
        let f = Fixture::version(0);
        f.db.save(&mut File::create(&f.path).unwrap(), key.clone())
            .unwrap();
        let rev = read(&f.path).unwrap().1;
        let result = prepare(
            &f.path,
            &rev,
            f.db.clone(),
            key,
            true,
            &AtomicBool::new(false),
        );
        assert!(matches!(result,Err(e) if e.to_string()=="Candidate authentication failed"));
        assert_eq!(provider.0.load(Ordering::SeqCst), 4);
        assert!(original(&f.path, &rev).is_ok());
        assert_eq!(fs::read_dir(&f.dir).unwrap().count(), 1);
    }
    #[test]
    fn kdbx40_ambiguous_blank_field_is_read_only() {
        let mut f = Fixture::version(0);
        f.db.root_mut()
            .add_entry()
            .set_unprotected("Whitespace", "   ");
        let mut bytes = Vec::new();
        f.db.save(&mut bytes, f.key.clone()).unwrap();
        let db = Database::parse(&bytes, f.key.clone()).unwrap();
        assert!(db.write_blocker().is_some());
        assert!(db.save(&mut Vec::new(), f.key.clone()).is_err());
    }
    #[cfg(feature = "yubikey")]
    #[test]
    fn replaying_a_faulty_encryption_response_masks_an_unopenable_candidate() {
        use keepass::{ChallengeResponseKey, ChallengeResponseProvider, ExternalChallengeProvider};
        struct Synthetic(u8);
        impl ChallengeResponseProvider for Synthetic {
            fn respond(&self, _: &[u8]) -> Result<Vec<u8>, String> {
                Ok(vec![self.0; 20])
            }
        }
        let key = |v| {
            DatabaseKey::new().with_challenge_response_key(ChallengeResponseKey::External(
                ExternalChallengeProvider::new(Arc::new(Synthetic(v))),
            ))
        };
        for minor in [0, 1] {
            let f = Fixture::version(minor);
            let mut candidate = Vec::new();
            // The token normally returns 1. Inject one well-formed but wrong response.
            f.db.save(&mut candidate, key(2)).unwrap();
            assert!(Database::parse(&candidate, key(2)).unwrap() == f.db);
            assert!(Database::parse(&candidate, key(1)).is_err());
        }
    }
}
