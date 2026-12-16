use crossterm::event::KeyCode;

use crate::app::{App, Screen};
use crate::db::calculate_warnings;

const FIELD_COUNT: usize = 7;
const LAST_MODIFIED_INDEX: usize = 6;

pub fn handle_edit_input(app: &mut App, key: KeyCode) {
    if app.config.authentication.method == crate::config::AuthenticationMethod::Yubikey
        && !crate::saving::writable(app)
    {
        match key {
            KeyCode::Esc => reset_edit_state(app),
            KeyCode::Char('v') => app.reveal_password = !app.reveal_password,
            KeyCode::Up => move_selection(app, -1),
            KeyCode::Down => move_selection(app, 1),
            _ => app.status = Some("YubiKey mode is read-only".into()),
        }
        return;
    }
    if app.editing_field {
        handle_field_input(app, key);
        return;
    }

    if app.confirm_exit {
        handle_exit_confirmation(app, key);
        return;
    }

    if app.confirm_delete {
        handle_delete_confirmation(app, key);
        return;
    }

    match crate::input::normalize_shortcut(key) {
        KeyCode::Esc => request_close_edit(app),

        KeyCode::Enter => start_editing_field(app),

        KeyCode::Char('v') => {
            app.reveal_password = !app.reveal_password;
        }

        KeyCode::Char('d') => start_delete_confirmation(app),

        KeyCode::Down => move_selection(app, 1),
        KeyCode::Up => move_selection(app, -1),

        _ => {}
    }
}

fn handle_field_input(app: &mut App, key: KeyCode) {
    match key {
        KeyCode::Esc => {
            app.editing_field = false;
            app.field_buffer.clear();
        }

        KeyCode::Enter => commit_field(app),

        KeyCode::Char(c) => app.field_buffer.push(c),

        KeyCode::Backspace => {
            app.field_buffer.pop();
        }

        _ => {}
    }
}

fn move_selection(app: &mut App, delta: i32) {
    let current = app.edit_state.selected().unwrap_or(0) as i32;
    let next = (current + delta).rem_euclid(FIELD_COUNT as i32) as usize;
    app.edit_state.select(Some(next));
}

fn start_editing_field(app: &mut App) {
    let selected = app.edit_state.selected().unwrap_or(0);

    if selected == LAST_MODIFIED_INDEX {
        app.status = Some("Last modified is set automatically".to_string());
        return;
    }

    let Some(entry) = app.edit_entry.as_ref() else {
        return;
    };

    app.field_buffer = match selected {
        0 => entry.name.clone(),
        1 => entry.user.clone(),
        2 => entry.password.clone(),
        3 => entry.url.clone(),
        4 => entry.totp.clone(),
        5 => entry.notes.clone(),
        _ => return,
    };

    app.editing_field = true;
    app.status = None;

    if selected == 2 {
        app.reveal_password = true;
    }
}

fn commit_field(app: &mut App) {
    let selected = app.edit_state.selected().unwrap_or(0);
    let value = std::mem::take(&mut app.field_buffer);

    if let Some(entry) = app.edit_entry.as_mut() {
        match selected {
            0 => entry.name = value,
            1 => entry.user = value,
            2 => entry.password = value,
            3 => entry.url = value,
            4 => entry.totp = value,
            5 => entry.notes = value,
            _ => {}
        }
    }

    app.editing_field = false;
}

fn request_close_edit(app: &mut App) {
    if has_unsaved_changes(app) {
        app.confirm_exit = true;
        app.status = Some("Save changes? [y] yes  [n] no".to_string());
    } else {
        reset_edit_state(app);
    }
}

pub(crate) fn has_unsaved_changes(app: &App) -> bool {
    let (Some(entry), Some(original)) = (app.edit_entry.as_ref(), app.edit_original.as_ref())
    else {
        return false;
    };

    entry.name != original.name
        || entry.user != original.user
        || entry.password != original.password
        || entry.url != original.url
        || entry.totp != original.totp
        || entry.notes != original.notes
}

fn handle_exit_confirmation(app: &mut App, key: KeyCode) {
    match crate::input::normalize_shortcut(key) {
        KeyCode::Char('y') => {
            app.confirm_exit = false;
            close_edit(app);
        }

        KeyCode::Char('n') => {
            app.confirm_exit = false;
            reset_edit_state(app);
            app.status = Some("Changes discarded".to_string());
        }

        KeyCode::Esc => {
            app.confirm_exit = false;
            app.status = None;
        }

        _ => {}
    }
}

fn close_edit(app: &mut App) {
    save_edit(app);
    reset_edit_state(app);
}

fn reset_edit_state(app: &mut App) {
    if !app.unsaved_changes {
        app.save.consent = false;
    }
    app.edit_entry = None;
    app.edit_original = None;
    app.edit_target = None;
    app.editing_field = false;
    app.field_buffer.clear();
    app.confirm_delete = false;
    app.confirm_exit = false;
    app.reveal_password = false;
    app.edit_state.select(None);
    app.screen = Screen::Index;
}

fn save_edit(app: &mut App) {
    let Some(entry) = app.edit_entry.take() else {
        return;
    };

    let saved_idx = match app.edit_target {
        Some(idx) => {
            if let Some(slot) = app.entries.get_mut(idx) {
                *slot = entry;
            }
            Some(idx)
        }
        None => {
            if entry.name.trim().is_empty() {
                None
            } else {
                app.entries.push(entry);
                Some(app.entries.len() - 1)
            }
        }
    };

    calculate_warnings(&mut app.entries);
    app.refresh_filter();

    if let Some(idx) = saved_idx {
        persist_entry(app, idx);
    }
}

pub(crate) fn persist_entry(app: &mut App, idx: usize) {
    if app.config.authentication.method == crate::config::AuthenticationMethod::Yubikey
        && !crate::saving::writable(app)
    {
        app.status = Some("YubiKey mode is read-only".into());
        return;
    }
    let (Some(db), Some(entry)) = (app.kdbx.as_mut(), app.entries.get_mut(idx)) else {
        return;
    };
    if crate::db::write_entry(db, entry).is_err() {
        app.status = Some("Entry missing".into());
        return;
    }
    crate::saving::start(app);
}

fn start_delete_confirmation(app: &mut App) {
    if app.edit_entry.is_none() {
        return;
    }

    app.confirm_delete = true;
    app.status = Some("Delete this entry? [y] confirm  [any other key] cancel".to_string());
}

fn handle_delete_confirmation(app: &mut App, key: KeyCode) {
    app.confirm_delete = false;
    app.status = None;

    if let KeyCode::Char('y') = crate::input::normalize_shortcut(key) {
        delete_current_entry(app);
    }
}

fn delete_current_entry(app: &mut App) {
    let Some(entry) = app.edit_entry.take() else {
        reset_edit_state(app);
        return;
    };

    if let Some(id) = entry.id {
        let Some(db) = app.kdbx.as_mut() else {
            app.edit_entry = Some(entry);
            return;
        };
        let Some(mut target) = db.entry_mut(id) else {
            app.status = Some("Entry missing".into());
            app.edit_entry = Some(entry);
            return;
        };
        target.track_changes().remove();
        db.compact_attachment_ids();
    }

    if let Some(idx) = app.edit_target {
        if idx < app.entries.len() {
            app.entries.remove(idx);
        }
    }

    calculate_warnings(&mut app.entries);
    app.refresh_filter();

    if entry.id.is_some() {
        crate::saving::start(app);
    }
    reset_edit_state(app);
}
