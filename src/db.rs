use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use anyhow::Context;
use chrono::Utc;
use keepass::db::{EntryId, EntryMut, EntryRef, Times, fields};
use keepass::{Database, DatabaseKey};

fn resolve_totp(e: &EntryRef) -> String {
    if let Some(otp) = e.get_raw_otp_value() {
        if !otp.trim().is_empty() {
            return otp.to_string();
        }
    }

    let Some(seed) = e.get("TOTP Seed") else {
        return String::new();
    };
    let seed = seed.trim();
    if seed.is_empty() {
        return String::new();
    }

    let (period, digits) = e
        .get("TOTP Settings")
        .and_then(|settings| settings.split_once(';'))
        .and_then(|(p, d)| Some((p.trim().parse::<u32>().ok()?, d.trim().parse::<u32>().ok()?)))
        .unwrap_or((30, 6));

    let label = e.get_title().unwrap_or("");
    let user = e.get_username().unwrap_or("");
    let encoded_label = urlencoding_encode(&format!("{label}:{user}"));
    let encoded_issuer = urlencoding_encode(label);

    format!(
        "otpauth://totp/{encoded_label}?secret={seed}&period={period}&digits={digits}&issuer={encoded_issuer}"
    )
}

pub struct TotpCode {
    pub code: String,
    pub valid_for: std::time::Duration,
}

pub fn current_totp_code(raw: &str) -> Option<TotpCode> {
    if raw.trim().is_empty() {
        return None;
    }

    let totp: keepass::db::TOTP = raw.parse().ok()?;
    let otp_code = totp.value_now().ok()?;

    Some(TotpCode {
        code: otp_code.code,
        valid_for: otp_code.valid_for,
    })
}

fn urlencoding_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub const ARCHIVED_TAG: &str = "archived";

#[derive(Clone, Default)]
pub struct Entry {
    pub id: Option<EntryId>,
    pub name: String,
    pub user: String,
    pub password: String,
    pub url: String,
    pub totp: String,
    pub notes: String,
    pub date_last_modify: String,
    pub password_reuse_count: u32,
    pub duplicate_user_count: u32,
    pub archived: bool,
}

fn format_days_ago(dt: chrono::NaiveDateTime) -> String {
    let days = (Utc::now().naive_utc() - dt).num_days();

    match days {
        d if d <= 0 => "today".to_string(),
        1 => "1 day ago".to_string(),
        d => format!("{d} days ago"),
    }
}

pub fn unlock_database(
    path: &Path,
    password: &str,
    keyfile_path: Option<&Path>,
) -> anyhow::Result<(Database, DatabaseKey, Vec<Entry>)> {
    let key = build_database_key(password, keyfile_path)?;
    unlock_with_key(path, key).map_err(|err| match keyfile_path {
        Some(_) => anyhow::anyhow!("unlock failed with password + keyfile: {err}"),
        None => anyhow::anyhow!("unlock failed with password: {err}"),
    })
}

pub fn unlock_with_key(
    path: &Path,
    key: DatabaseKey,
) -> anyhow::Result<(Database, DatabaseKey, Vec<Entry>)> {
    Ok(open_revision(path, key)?.0)
}
pub type Opened = (Database, DatabaseKey, Vec<Entry>);
pub fn open_revision(
    path: &Path,
    key: DatabaseKey,
) -> anyhow::Result<(Opened, crate::saving::Revision)> {
    let (bytes, revision) = crate::saving::read(path)?;
    let db = Database::parse(&bytes, key.clone())
        .map_err(|err| anyhow::anyhow!("database unlock failed: {err}"))?;
    let entries = db
        .iter_all_entries()
        .map(|e| {
            let date_last_modify = e
                .times
                .last_modification
                .map(format_days_ago)
                .unwrap_or_default();

            Entry {
                id: Some(e.id()),
                name: e.get_title().unwrap_or("(no title)").to_string(),
                user: e.get_username().unwrap_or_default().to_string(),
                password: e.get_password().unwrap_or_default().to_string(),
                url: e.get_url().unwrap_or_default().to_string(),
                totp: resolve_totp(&e),
                notes: e.get(fields::NOTES).unwrap_or_default().to_string(),
                date_last_modify,
                password_reuse_count: 0,
                duplicate_user_count: 0,
                archived: e.tags.iter().any(|tag| tag == ARCHIVED_TAG),
            }
        })
        .collect();

    Ok(((db, key, entries), revision))
}

pub fn create_database(
    path: &Path,
    password: &str,
    keyfile_path: Option<&Path>,
) -> anyhow::Result<(Database, DatabaseKey, Vec<Entry>)> {
    if path.exists() {
        anyhow::bail!("a file already exists at {}", path.display());
    }

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("couldn't create {}", parent.display()))?;
    }

    let db = Database::new();
    let key = build_database_key(password, keyfile_path)?;

    write_to_disk(path, &key, &db)?;

    Ok((db, key, Vec::new()))
}

pub fn build_database_key(
    password: &str,
    keyfile_path: Option<&Path>,
) -> anyhow::Result<DatabaseKey> {
    let mut key = DatabaseKey::new().with_password(password);

    if let Some(path) = keyfile_path {
        let mut keyfile = fs::File::open(path)
            .with_context(|| format!("couldn't open keyfile {}", path.display()))?;

        if keyfile
            .metadata()
            .with_context(|| format!("couldn't inspect keyfile {}", path.display()))?
            .len()
            == 0
        {
            anyhow::bail!("keyfile {} is empty", path.display());
        }

        key = key
            .with_keyfile(&mut keyfile)
            .with_context(|| format!("couldn't read keyfile {}", path.display()))?;
    }

    Ok(key)
}

pub fn save_database(
    path: &Path,
    key: &DatabaseKey,
    db: &mut Database,
    entries: &mut [Entry],
) -> anyhow::Result<()> {
    for entry in entries.iter_mut() {
        write_entry(db, entry)?;
    }

    write_to_disk(path, key, db)
}

fn write_to_disk(path: &Path, key: &DatabaseKey, db: &Database) -> anyhow::Result<()> {
    atomic_write(path, |file| {
        db.save(file, key.clone())
            .map_err(|err| anyhow::anyhow!("failed to write database: {err}"))
    })
}

struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn atomic_write(
    path: &Path,
    write: impl FnOnce(&mut fs::File) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let existing = match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_file() => Some(metadata),
        Ok(_) => anyhow::bail!("database path is not a regular file: {}", path.display()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(error).with_context(|| format!("couldn't inspect {}", path.display()));
        }
    };
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let (temporary, mut file) = loop {
        let number = crate::saving::nonce()?;
        let candidate = parent.join(format!(".jaiba-{}-{number}.tmp", std::process::id()));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&candidate) {
            Ok(file) => break (TempFile(candidate), file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error).context("couldn't create temporary database"),
        }
    };
    write(&mut file)?;
    std::io::Write::flush(&mut file)?;
    file.sync_all()
        .context("couldn't sync temporary database")?;
    if let Some(metadata) = &existing {
        file.set_permissions(metadata.permissions())
            .context("couldn't preserve database permissions")?;
    }
    drop(file);
    if existing.is_some() {
        fs::rename(&temporary.0, path)
            .with_context(|| format!("couldn't replace {}", path.display()))?;
    } else {
        fs::hard_link(&temporary.0, path)
            .with_context(|| format!("couldn't create {}", path.display()))?;
    }
    Ok(())
}

pub(crate) fn write_entry(db: &mut Database, entry: &mut Entry) -> anyhow::Result<()> {
    match entry.id {
        Some(id) => {
            let mut e = db
                .entry_mut(id)
                .context("entry no longer exists in the database")?;
            apply_fields(&mut e, entry);
        }
        None => {
            let mut root = db.root_mut();
            let mut e = root.add_entry();
            apply_fields(&mut e, entry);
            entry.id = Some(e.id());
        }
    }

    Ok(())
}

fn apply_fields(e: &mut EntryMut<'_>, entry: &Entry) {
    for (field, value) in [
        (fields::TITLE, &entry.name),
        (fields::USERNAME, &entry.user),
        (fields::PASSWORD, &entry.password),
        (fields::URL, &entry.url),
        (fields::OTP, &entry.totp),
        (fields::NOTES, &entry.notes),
    ] {
        // Preserve absent fields, legacy TOTP storage and existing protection
        // when a different field or the archive tag is edited.
        if entry.id.is_some()
            && (e.get(field).unwrap_or_default() == value
                || (field == fields::OTP && resolve_totp(&e.as_ref()) == *value))
        {
            continue;
        }
        if matches!(field, fields::PASSWORD | fields::OTP)
            || e.fields.get(field).is_some_and(|v| v.is_protected())
        {
            e.set_protected(field, value.clone());
        } else {
            e.set_unprotected(field, value.clone());
        }
    }
    if !entry.archived {
        e.tags.retain(|tag| tag != ARCHIVED_TAG);
    } else if !e.tags.iter().any(|tag| tag == ARCHIVED_TAG) {
        e.tags.push(ARCHIVED_TAG.to_string());
    }
    e.times.last_modification = Some(Times::now());
}

pub fn calculate_warnings(entries: &mut [Entry]) {
    let mut password_counts: HashMap<(bool, String), u32> = HashMap::new();
    let mut user_counts: HashMap<(bool, String), u32> = HashMap::new();

    for entry in entries.iter() {
        if !entry.password.trim().is_empty() {
            *password_counts
                .entry((entry.archived, entry.password.clone()))
                .or_insert(0) += 1;
        }

        if !entry.user.trim().is_empty() {
            *user_counts
                .entry((entry.archived, entry.user.clone()))
                .or_insert(0) += 1;
        }
    }

    for entry in entries.iter_mut() {
        entry.password_reuse_count = if entry.password.trim().is_empty() {
            0
        } else {
            password_counts
                .get(&(entry.archived, entry.password.clone()))
                .copied()
                .unwrap_or(0)
        };

        entry.duplicate_user_count = if entry.user.trim().is_empty() {
            0
        } else {
            user_counts
                .get(&(entry.archived, entry.user.clone()))
                .copied()
                .unwrap_or(0)
        };
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Entry, atomic_write, build_database_key, calculate_warnings, create_database,
        save_database, unlock_database,
    };
    use keepass::db::fields;
    use std::fs;
    use std::path::{Path, PathBuf};

    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_TEST_DIR: AtomicU64 = AtomicU64::new(0);

    const XML_V1_KEYFILE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<KeyFile>
    <Meta>
        <Version>1.00</Version>
    </Meta>
    <Key>
        <Data>NXyYiJMHg3ls+eBmjbAjWec9lcOToJiofbhNiFMTJMw=</Data>
    </Key>
</KeyFile>"#;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let id = NEXT_TEST_DIR.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!("jaiba-test-{}-{id}", std::process::id()));
            fs::create_dir_all(&path).expect("test directory should be created");
            Self(path)
        }

        fn join(&self, path: impl AsRef<Path>) -> PathBuf {
            self.0.join(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn entry(name: &str, user: &str, password: &str, archived: bool) -> Entry {
        Entry {
            name: name.to_string(),
            user: user.to_string(),
            password: password.to_string(),
            archived,
            ..Entry::default()
        }
    }

    #[test]
    fn failed_write_preserves_original_and_removes_temporary_file() {
        use std::io::Write;
        let dir = TestDir::new();
        let path = dir.join("vault.kdbx");
        fs::write(&path, b"original").unwrap();
        let result = atomic_write(&path, |file| {
            file.write_all(b"incomplete")?;
            anyhow::bail!("simulated save failure")
        });
        assert!(result.is_err());
        assert_eq!(fs::read(path).unwrap(), b"original");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn atomic_write_rejects_symlink_and_preserves_permissions() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let dir = TestDir::new();
        let path = dir.join("vault.kdbx");
        fs::write(&path, b"original").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        let link = dir.join("link.kdbx");
        symlink(&path, &link).unwrap();
        assert!(atomic_write(&link, |_| Ok(())).is_err());
        atomic_write(&path, |file| {
            use std::io::Write;
            file.write_all(b"replacement")?;
            Ok(())
        })
        .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"replacement");
        assert_eq!(
            fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }

    #[cfg(feature = "yubikey")]
    #[test]
    fn synthetic_challenge_only_database_round_trips_and_rejects_wrong_secret() {
        use keepass::{ChallengeResponseKey, Database, DatabaseKey};
        let dir = TestDir::new();
        let path = dir.join("synthetic.kdbx");
        let key = DatabaseKey::new().with_challenge_response_key(
            ChallengeResponseKey::LocalChallenge("0102030405060708090a0b0c0d0e0f1011121314".into()),
        );
        let wrong = DatabaseKey::new().with_challenge_response_key(
            ChallengeResponseKey::LocalChallenge("1112131415161718191a1b1c1d1e1f2021222324".into()),
        );
        let mut db = Database::new();
        db.root_mut().add_entry();
        super::write_to_disk(&path, &key, &db).unwrap();
        assert!(Database::open(&mut fs::File::open(&path).unwrap(), wrong).is_err());
        let opened = Database::open(&mut fs::File::open(&path).unwrap(), key.clone()).unwrap();
        super::write_to_disk(&path, &key, &opened).unwrap();
        assert_eq!(
            Database::open(&mut fs::File::open(path).unwrap(), key)
                .unwrap()
                .num_entries(),
            1
        );
    }

    #[test]
    fn empty_database_key_is_rejected_without_writing_a_database() {
        use keepass::{Database, DatabaseKey};
        let dir = TestDir::new();
        let path = dir.join("empty-key.kdbx");
        assert!(super::write_to_disk(&path, &DatabaseKey::new(), &Database::new()).is_err());
        assert!(!path.exists());
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0);
    }

    #[cfg(feature = "yubikey")]
    #[test]
    fn password_plus_synthetic_challenge_requires_both_components() {
        use keepass::{ChallengeResponseKey, Database, DatabaseKey};
        let dir = TestDir::new();
        let path = dir.join("combined.kdbx");
        let make_key = |password: &str, secret: &str| {
            DatabaseKey::new()
                .with_password(password)
                .with_challenge_response_key(ChallengeResponseKey::LocalChallenge(secret.into()))
        };
        let secret = "0102030405060708090a0b0c0d0e0f1011121314";
        let wrong_secret = "1112131415161718191a1b1c1d1e1f2021222324";
        super::write_to_disk(&path, &make_key("synthetic", secret), &Database::new()).unwrap();
        for key in [
            make_key("wrong", secret),
            make_key("synthetic", wrong_secret),
            DatabaseKey::new().with_password("synthetic"),
        ] {
            assert!(Database::open(&mut fs::File::open(&path).unwrap(), key).is_err());
        }
        assert!(
            Database::open(
                &mut fs::File::open(&path).unwrap(),
                make_key("synthetic", secret)
            )
            .is_ok()
        );
    }

    #[test]
    fn archived_entries_do_not_affect_active_counters() {
        let mut entries = vec![
            entry("a", "me", "pw", false),
            entry("b", "me", "pw", false),
            entry("c", "me", "pw", true),
            entry("d", "me", "pw", true),
            entry("e", "me", "pw", true),
        ];

        calculate_warnings(&mut entries);

        assert_eq!(entries[0].password_reuse_count, 2);
        assert_eq!(entries[0].duplicate_user_count, 2);
        assert_eq!(entries[2].password_reuse_count, 3);
        assert_eq!(entries[2].duplicate_user_count, 3);

        entries[1].archived = true;
        calculate_warnings(&mut entries);
        assert_eq!(entries[0].password_reuse_count, 1);
        assert_eq!(entries[1].password_reuse_count, 4);
    }

    #[test]
    fn archived_state_survives_save_and_unlock() {
        let dir = TestDir::new();
        let database_path = dir.join("archive.kdbx");
        let (mut database, key, _) =
            create_database(&database_path, "pw", None).expect("database should be created");

        let mut entries = vec![entry("old", "u", "p", true), entry("new", "u", "p", false)];
        save_database(&database_path, &key, &mut database, &mut entries)
            .expect("database should be saved");

        let (mut database, key, mut loaded) =
            unlock_database(&database_path, "pw", None).expect("database should unlock");
        assert!(loaded.iter().find(|e| e.name == "old").unwrap().archived);
        assert!(!loaded.iter().find(|e| e.name == "new").unwrap().archived);

        for e in loaded.iter_mut() {
            e.archived = !e.archived;
        }
        save_database(&database_path, &key, &mut database, &mut loaded)
            .expect("database should be saved");

        let (_, _, loaded) =
            unlock_database(&database_path, "pw", None).expect("database should unlock");
        assert!(!loaded.iter().find(|e| e.name == "old").unwrap().archived);
        assert!(loaded.iter().find(|e| e.name == "new").unwrap().archived);
    }

    #[test]
    fn password_only_databases_still_unlock() {
        let dir = TestDir::new();
        let database_path = dir.join("password-only.kdbx");

        create_database(&database_path, "correct horse", None)
            .expect("password-only database should be created");
        unlock_database(&database_path, "correct horse", None)
            .expect("password-only database should unlock");
    }

    #[test]
    fn unlock_database_reads_entry_notes() {
        let dir = TestDir::new();
        let database_path = dir.join("notes.kdbx");
        let (mut database, key, mut entries) =
            create_database(&database_path, "correct horse", None)
                .expect("database should be created");

        {
            let mut root = database.root_mut();
            let mut entry = root.add_entry();
            entry.set_unprotected(fields::TITLE, "Entry with notes");
            entry.set_unprotected(fields::NOTES, "first line\nsecond line");
        }

        save_database(&database_path, &key, &mut database, &mut entries)
            .expect("database should be saved");

        let (_, _, entries) =
            unlock_database(&database_path, "correct horse", None).expect("database should unlock");
        let entry = entries
            .iter()
            .find(|entry| entry.name == "Entry with notes")
            .expect("entry should be loaded");

        assert_eq!(entry.notes, "first line\nsecond line");
    }

    #[test]
    fn unlock_database_defaults_missing_notes_to_empty() {
        let dir = TestDir::new();
        let database_path = dir.join("no-notes.kdbx");
        let (mut database, key, mut entries) =
            create_database(&database_path, "correct horse", None)
                .expect("database should be created");

        {
            let mut root = database.root_mut();
            let mut entry = root.add_entry();
            entry.set_unprotected(fields::TITLE, "Entry without notes");
        }

        save_database(&database_path, &key, &mut database, &mut entries)
            .expect("database should be saved");

        let (_, _, entries) =
            unlock_database(&database_path, "correct horse", None).expect("database should unlock");
        let entry = entries
            .iter()
            .find(|entry| entry.name == "Entry without notes")
            .expect("entry should be loaded");

        assert!(entry.notes.is_empty());
    }

    #[test]
    fn password_and_keyfile_databases_require_both_factors() {
        let dir = TestDir::new();
        let database_path = dir.join("composite.kdbx");
        let keyfile_path = dir.join("database.keyx");
        fs::write(&keyfile_path, XML_V1_KEYFILE).expect("XML v1 keyfile should be written");

        create_database(&database_path, "correct horse", Some(&keyfile_path))
            .expect("composite-key database should be created");
        unlock_database(&database_path, "correct horse", Some(&keyfile_path))
            .expect("database should unlock with password and keyfile");

        assert!(unlock_database(&database_path, "correct horse", None).is_err());
        assert!(unlock_database(&database_path, "wrong password", Some(&keyfile_path)).is_err());
    }

    #[test]
    fn password_change_keeps_keyfile_requirement() {
        let dir = TestDir::new();
        let database_path = dir.join("composite.kdbx");
        let keyfile_path = dir.join("database.keyx");
        fs::write(&keyfile_path, [42_u8; 32]).expect("keyfile should be written");

        let (mut database, _, mut entries) =
            create_database(&database_path, "old password", Some(&keyfile_path))
                .expect("composite-key database should be created");
        let new_key = build_database_key("new password", Some(&keyfile_path))
            .expect("new composite key should be built");

        save_database(&database_path, &new_key, &mut database, &mut entries)
            .expect("database should be re-encrypted");

        unlock_database(&database_path, "new password", Some(&keyfile_path))
            .expect("new password and keyfile should unlock");
        assert!(unlock_database(&database_path, "new password", None).is_err());
        assert!(unlock_database(&database_path, "old password", Some(&keyfile_path)).is_err());
    }

    #[test]
    fn missing_and_empty_keyfiles_have_clear_errors() {
        let dir = TestDir::new();
        let database_path = dir.join("placeholder.kdbx");
        let missing_keyfile = dir.join("missing.keyx");
        let empty_keyfile = dir.join("empty.keyx");
        fs::write(&database_path, []).expect("placeholder database should be written");
        fs::write(&empty_keyfile, []).expect("empty keyfile should be written");

        let missing_error = unlock_database(&database_path, "secret", Some(&missing_keyfile))
            .err()
            .expect("missing keyfile should fail")
            .to_string();
        assert!(missing_error.contains("couldn't open keyfile"));
        assert!(missing_error.contains(&missing_keyfile.display().to_string()));

        let empty_error = unlock_database(&database_path, "secret", Some(&empty_keyfile))
            .err()
            .expect("empty keyfile should fail")
            .to_string();
        assert!(empty_error.contains("keyfile"));
        assert!(empty_error.contains("is empty"));
    }

    #[test]
    fn wrong_keyfile_error_preserves_the_root_cause() {
        let dir = TestDir::new();
        let database_path = dir.join("composite.kdbx");
        let correct_keyfile = dir.join("correct.keyx");
        let wrong_keyfile = dir.join("wrong.keyx");
        fs::write(&correct_keyfile, [7_u8; 32]).expect("correct keyfile should be written");
        fs::write(&wrong_keyfile, [9_u8; 32]).expect("wrong keyfile should be written");

        create_database(&database_path, "secret", Some(&correct_keyfile))
            .expect("composite-key database should be created");

        let error = unlock_database(&database_path, "secret", Some(&wrong_keyfile))
            .err()
            .expect("wrong keyfile should fail")
            .to_string();
        assert!(error.contains("password + keyfile"));
        assert!(error.contains("Incorrect key"));
    }
}
