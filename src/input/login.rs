use std::time::Instant;

use crossterm::event::KeyCode;

use crate::app::{App, Screen};
use crate::db::{calculate_warnings, create_database};
use crate::util::default_new_database_path;

#[cfg(feature = "yubikey")]
pub struct HardwareAttempt {
    pub selection: std::sync::Arc<std::sync::OnceLock<Vec<u32>>>,
    slot: u8,
    source: std::sync::Arc<std::sync::OnceLock<(crate::saving::Revision, u32)>>,
    receiver: std::sync::mpsc::Receiver<
        anyhow::Result<(
            keepass::Database,
            keepass::DatabaseKey,
            Vec<crate::db::Entry>,
        )>,
    >,
    pub(crate) cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    deadline: Instant,
    generation: u64,
    completed: bool,
}

#[cfg(feature = "yubikey")]
impl Drop for HardwareAttempt {
    fn drop(&mut self) {
        if !self.completed {
            self.cancel
                .store(true, std::sync::atomic::Ordering::Release);
        }
    }
}

#[cfg(all(test, feature = "yubikey"))]
pub(crate) fn inject_attempt(
    app: &mut App,
    deadline: Instant,
) -> std::sync::mpsc::Sender<
    anyhow::Result<(
        keepass::Database,
        keepass::DatabaseKey,
        Vec<crate::db::Entry>,
    )>,
> {
    let (sender, receiver) = std::sync::mpsc::channel();
    app.hardware_generation += 1;
    app.hardware_attempt = Some(HardwareAttempt {
        selection: Default::default(),
        slot: app.config.yubikey.slot,
        source: Default::default(),
        receiver,
        cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        deadline,
        generation: app.hardware_generation,
        completed: false,
    });
    sender
}

#[cfg(feature = "yubikey")]
fn may_accept_hardware(cancelled: bool, on_login: bool, now: Instant, deadline: Instant) -> bool {
    !cancelled && on_login && now < deadline
}

#[cfg(feature = "yubikey")]
pub fn start_hardware(app: &mut App) {
    start_selected(app, None)
}
#[cfg(feature = "yubikey")]
fn start_selected(app: &mut App, choice: Option<u32>) {
    use std::sync::{Arc, atomic::AtomicBool, mpsc};
    if app.hardware_attempt.is_some() {
        app.login_error = Some("Previous operation is still stopping".into());
        return;
    }
    // Every attempt consumes the initial auto-start, including a manual retry.
    app.hardware_auto_started = true;
    app.key_choices.clear();
    let Some(generation) = app.hardware_generation.checked_add(1) else {
        app.login_error = Some("Authentication generation exhausted".into());
        return;
    };
    let Some(path) = app.config.default_database.clone() else {
        app.login_error = Some("No database configured".into());
        return;
    };
    if !path.is_file() {
        app.login_error = Some("Database not found".into());
        return;
    }
    let selection = Arc::new(std::sync::OnceLock::new());
    let published = selection.clone();
    #[cfg(test)]
    let devices = app.test_devices.clone();
    let settings = app.config.yubikey.clone();
    let timeout = std::time::Duration::from_secs(settings.touch_timeout_seconds);
    let deadline = Instant::now() + timeout;
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = cancel.clone();
    #[cfg(test)]
    let test_script = app.hardware_test_script;
    let (sender, receiver) = mpsc::channel();
    let source = Arc::new(std::sync::OnceLock::new());
    let proof = source.clone();
    app.presence = Default::default();
    let session = app.presence.clone();
    let monitor = app
        .config
        .lock_on_disconnect
        .unwrap_or(cfg!(target_os = "macos"))
        || !settings.backup_serials.is_empty();
    #[cfg(test)]
    let simulated = test_script.is_some();
    #[cfg(not(test))]
    let simulated = false;
    std::thread::spawn(move || {
        let result = (|| {
            let before = (monitor && !simulated)
                .then(crate::presence::snapshot)
                .transpose()?;
            let scan = || {
                crate::worker::discover(
                    deadline.saturating_duration_since(Instant::now()),
                    &worker_cancel,
                )
            };
            #[cfg(test)]
            let inventory = if simulated { devices } else { scan()? };
            #[cfg(not(test))]
            let inventory = scan()?;
            let candidates = crate::worker::select(&settings, &inventory, choice)?;
            let _ = published.set(candidates.iter().map(|d| d.0).collect::<Vec<_>>());
            let [(serial, bus, address)] = candidates.as_slice() else {
                anyhow::bail!("selection required")
            };
            let serial = *serial;
            #[cfg(test)]
            if simulated && monitor {
                crate::presence::simulate(&session);
            }
            if let Some(list) = before {
                crate::presence::bind(&session, list, *bus, *address)?;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            let provider = crate::worker::SupervisedProvider::new(
                serial,
                settings.slot,
                left,
                worker_cancel.clone(),
            );
            #[cfg(test)]
            let provider = {
                let mut provider = provider;
                provider.set_test_script(test_script);
                provider
            };
            let key = keepass::DatabaseKey::new().with_challenge_response_key(
                keepass::ChallengeResponseKey::External(keepass::ExternalChallengeProvider::new(
                    Arc::new(provider),
                )),
            );
            let (opened, revision) = crate::db::open_revision(&path, key)?;
            crate::presence::fresh(&session)?;
            let _ = proof.set((revision, serial));
            Ok(opened)
        })();
        let _ = sender.send(result);
    });
    app.hardware_attempt = Some(HardwareAttempt {
        selection,
        slot: app.config.yubikey.slot,
        source,
        receiver,
        cancel,
        deadline,
        generation,
        completed: false,
    });
    app.hardware_generation = generation;
    app.login_error = None;
}

#[cfg(feature = "yubikey")]
pub fn poll_hardware(app: &mut App) {
    crate::presence::enforce(app);
    use std::sync::{atomic::Ordering, mpsc::TryRecvError};
    let Some(attempt) = &app.hardware_attempt else {
        return;
    };
    if attempt.generation != app.hardware_generation {
        match attempt.receiver.try_recv() {
            Ok(_) | Err(TryRecvError::Disconnected) => app.hardware_attempt = None,
            Err(TryRecvError::Empty) => {}
        }
        return;
    }
    if Instant::now() >= attempt.deadline {
        if !attempt.cancel.load(Ordering::Acquire) {
            app.hardware_generation = app.hardware_generation.saturating_add(1);
        }
        attempt.cancel.store(true, Ordering::Release);
        app.login_error = Some("YubiKey operation timed out. Press R to retry.".into());
    }
    let result = match attempt.receiver.try_recv() {
        Ok(result) => Some(result),
        Err(TryRecvError::Disconnected) => {
            Some(Err(anyhow::anyhow!("authentication worker stopped")))
        }
        Err(TryRecvError::Empty) => None,
    };
    let Some(result) = result else {
        return;
    };
    let accept = attempt.generation == app.hardware_generation
        && may_accept_hardware(
            attempt.cancel.load(Ordering::Acquire),
            matches!(app.screen, Screen::Login),
            Instant::now(),
            attempt.deadline,
        );
    let slot = attempt.slot;
    let selected = attempt.selection.get().cloned().unwrap_or_default();
    let source = attempt.source.get().cloned();
    if let Some(attempt) = app.hardware_attempt.as_mut() {
        attempt.completed = true;
    }
    app.hardware_attempt = None;
    if !accept {
        app.presence = Default::default();
        return;
    }
    match result {
        Ok((db, key, mut entries)) => {
            calculate_warnings(&mut entries);
            if let Some(path) = app.config.default_database.clone() {
                app.add_tab(path, None, db, key, entries);
                if let Some((revision, serial)) = source {
                    let tab = &mut app.tabs[app.active_tab];
                    tab.revision = Some(revision);
                    tab.serial = Some(serial);
                    tab.slot = Some(slot);
                }
                app.screen = Screen::Index;
                app.last_activity = Instant::now();
                app.status = Some(if let Some(serial) = selected.first() {
                    format!(
                        "YubiKey {} unlocked. Ctrl+K locks.",
                        app.config.yubikey.label(*serial)
                    )
                } else {
                    "YubiKey unlocked. Ctrl+K locks.".into()
                });
            }
        }
        Err(_) => {
            app.presence = Default::default();
            app.login_error = Some(match selected.as_slice() {
                [] => "No unique authorized key found. Check USB and press R.".into(),
                [serial] => format!(
                    "{} failed. Check key and press R.",
                    app.config.yubikey.label(*serial)
                ),
                _ => {
                    app.key_choices = selected;
                    "Choose a backup with arrows, Enter to authenticate.".into()
                }
            })
        }
    }
}

#[cfg(all(test, feature = "yubikey"))]
mod hardware_tests {
    use super::*;
    #[test]
    fn stale_results_are_rejected_after_cancel_timeout_or_screen_change() {
        let now = Instant::now();
        let future = now + std::time::Duration::from_secs(1);
        assert!(may_accept_hardware(false, true, now, future));
        assert!(!may_accept_hardware(true, true, now, future));
        assert!(!may_accept_hardware(false, false, now, future));
        assert!(!may_accept_hardware(false, true, future, future));
    }
}

pub fn handle_login_input(app: &mut App, key: KeyCode) {
    #[cfg(feature = "yubikey")]
    if app.config.authentication.method == crate::config::AuthenticationMethod::Yubikey {
        match key {
            KeyCode::Esc => {
                if let Some(attempt) = &app.hardware_attempt {
                    attempt
                        .cancel
                        .store(true, std::sync::atomic::Ordering::Release);
                    app.hardware_generation = app.hardware_generation.saturating_add(1);
                    app.login_error = Some("Cancelled. Press R to retry.".into());
                } else {
                    app.should_quit = true;
                }
            }
            KeyCode::Up | KeyCode::Left if !app.key_choices.is_empty() => {
                app.key_choices.rotate_right(1)
            }
            KeyCode::Down | KeyCode::Right if !app.key_choices.is_empty() => {
                app.key_choices.rotate_left(1)
            }
            KeyCode::Enter => start_selected(app, app.key_choices.first().copied()),
            KeyCode::Char('r' | 'R') => start_hardware(app),
            _ => {}
        }
        return;
    }
    if app.creating_database {
        handle_create_database_input(app, key);
        return;
    }

    if database_missing(app) {
        handle_missing_database_input(app, key);
        return;
    }

    match key {
        KeyCode::Char(c) => {
            app.login_error = None;

            if app.password.len() < app.max_len {
                app.password.push(c);
            }
        }

        KeyCode::Backspace => {
            app.login_error = None;
            app.password.pop();
        }

        KeyCode::Enter => {
            attempt_unlock(app);
        }

        KeyCode::Esc => {
            app.should_quit = true;
        }

        _ => {}
    }
}

pub fn database_missing(app: &App) -> bool {
    match &app.config.default_database {
        None => true,
        Some(path) => !path.is_file(),
    }
}

fn handle_missing_database_input(app: &mut App, key: KeyCode) {
    match crate::input::normalize_shortcut(key) {
        KeyCode::Char('n') => start_create_database(app),

        KeyCode::Esc => {
            app.should_quit = true;
        }

        _ => {}
    }
}

fn start_create_database(app: &mut App) {
    app.creating_database = true;
    app.confirming_new_db_password = false;
    app.password.clear();
    app.new_db_confirm.clear();
    app.login_error = None;
}

fn cancel_create_database(app: &mut App) {
    app.creating_database = false;
    app.confirming_new_db_password = false;
    app.password.clear();
    app.new_db_confirm.clear();
    app.login_error = None;
}

fn handle_create_database_input(app: &mut App, key: KeyCode) {
    match key {
        KeyCode::Char(c) => {
            app.login_error = None;
            let limit = app.max_len;

            if app.confirming_new_db_password {
                if app.new_db_confirm.len() < limit {
                    app.new_db_confirm.push(c);
                }
            } else if app.password.len() < limit {
                app.password.push(c);
            }
        }

        KeyCode::Backspace => {
            app.login_error = None;

            if app.confirming_new_db_password {
                app.new_db_confirm.pop();
            } else {
                app.password.pop();
            }
        }

        KeyCode::Enter => {
            if app.confirming_new_db_password {
                finish_create_database(app);
            } else if app.password.is_empty() {
                app.login_error = Some("Master password can't be empty".to_string());
            } else {
                app.confirming_new_db_password = true;
            }
        }

        KeyCode::Esc => cancel_create_database(app),

        _ => {}
    }
}

fn finish_create_database(app: &mut App) {
    if app.new_db_confirm != app.password {
        app.login_error = Some("Passwords don't match".to_string());
        app.new_db_confirm.clear();
        app.confirming_new_db_password = false;
        return;
    }

    let path = app
        .config
        .default_database
        .clone()
        .unwrap_or_else(default_new_database_path);

    if path.is_file() {
        app.config.default_database = Some(path.clone());
        let _ = app.save_config();

        app.new_db_confirm.clear();
        app.creating_database = false;
        app.confirming_new_db_password = false;
        app.login_error = Some(format!(
            "A vault already exists at {}. Press Enter to try unlocking it with this password.",
            path.display()
        ));
        return;
    }

    match create_database(&path, &app.password, app.config.keyfile.as_deref()).and_then(
        |(created, key, _)| {
            let opened = crate::db::open_revision(&path, key)?;
            anyhow::ensure!(
                opened.0.0.root().id() == created.root().id(),
                "Database changed during creation"
            );
            Ok(opened)
        },
    ) {
        Ok(((db, key, entries), revision)) => {
            app.config.default_database = Some(path.clone());
            let save_result = app.save_config();

            app.add_tab(path.clone(), app.config.keyfile.clone(), db, key, entries);
            app.tabs[app.active_tab].revision = Some(revision);
            app.password.clear();
            app.new_db_confirm.clear();
            app.creating_database = false;
            app.confirming_new_db_password = false;
            app.login_error = None;
            app.last_activity = Instant::now();
            app.screen = Screen::Index;

            app.status = Some(match save_result {
                Ok(()) => format!("Created new database at {}", path.display()),
                Err(err) => format!("Database created, but couldn't save config: {err}"),
            });
        }

        Err(err) => {
            app.login_error = Some(format!("Couldn't create database: {err:#}"));
            app.password.clear();
            app.new_db_confirm.clear();
            app.confirming_new_db_password = false;
        }
    }
}

fn attempt_unlock(app: &mut App) {
    let Some(path) = app.config.default_database.clone() else {
        app.login_error = Some("No default_database set in jaiba_config.toml".to_string());
        return;
    };

    match crate::db::build_database_key(&app.password, app.config.keyfile.as_deref())
        .and_then(|k| crate::db::open_revision(&path, k))
    {
        Ok(((db, key, mut entries), revision)) => {
            calculate_warnings(&mut entries);
            app.add_tab(path, app.config.keyfile.clone(), db, key, entries);
            app.tabs[app.active_tab].revision = Some(revision);
            app.password.clear();
            app.login_error = None;
            app.last_activity = Instant::now();
            app.screen = Screen::Index;
        }
        Err(err) => {
            app.password.clear();
            app.login_error = Some(format!("{err}"));
        }
    }
}
