use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::app::App;
use crate::input::command::{handle_shortcut, preview_entry};

fn read_only_allows(key: KeyEvent) -> bool {
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        matches!(key.code, KeyCode::Char('u' | 'p' | 't' | 'r' | 'l' | 'k'))
    } else {
        true
    }
}

pub fn handle_index_input(app: &mut App, key: KeyEvent) {
    if app.config.authentication.method == crate::config::AuthenticationMethod::Yubikey
        && key.modifiers.contains(KeyModifiers::CONTROL)
        && !read_only_allows(key)
        && !matches!(key.code, KeyCode::Char('a' | 's' | 'h'))
    {
        return;
    }
    if app.config.authentication.method == crate::config::AuthenticationMethod::Yubikey
        && !crate::saving::writable(app)
        && key.modifiers.contains(KeyModifiers::CONTROL)
        && !read_only_allows(key)
    {
        app.status = Some("YubiKey mode is read-only".into());
        return;
    }
    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('o') => {
                app.reset_open_database();
                app.screen = crate::app::Screen::OpenDatabase;
                return;
            }
            KeyCode::Char('w') => {
                if app.unsaved_changes {
                    app.status = Some("Cannot close: unsaved changes need attention".into());
                    return;
                }
                app.close_active_tab();
                return;
            }
            KeyCode::Left => {
                switch_relative(app, -1);
                return;
            }
            KeyCode::Right | KeyCode::Tab => {
                switch_relative(app, 1);
                return;
            }
            _ => {}
        }

        if let KeyCode::Char(c) = key.code {
            app.status = None;
            handle_shortcut(app, c.to_ascii_lowercase());
        }
        return;
    }

    match key.code {
        KeyCode::Char(c) => {
            app.status = None;

            if app.query.len() < app.max_len {
                app.query.push(c);
                app.refresh_filter();
            }
        }

        KeyCode::Backspace => {
            app.status = None;
            app.query.pop();
            app.refresh_filter();
        }

        KeyCode::Enter => {
            app.status = None;
            preview_entry(app);
        }

        KeyCode::Esc => {
            if app.unsaved_changes {
                app.status = Some("Cannot quit: unsaved changes need attention".into());
            } else {
                app.should_quit = true;
            }
        }

        KeyCode::Down => {
            let row_count = app.filtered.len();

            if row_count == 0 {
                return;
            }

            app.status = None;

            let selected = app.index_state.selected().unwrap_or(0);

            let next = if selected >= row_count - 1 {
                0
            } else {
                selected + 1
            };

            app.index_state.select(Some(next));
        }

        KeyCode::Up => {
            let row_count = app.filtered.len();

            if row_count == 0 {
                return;
            }

            app.status = None;

            let selected = app.index_state.selected().unwrap_or(0);

            let prev = if selected == 0 {
                row_count - 1
            } else {
                selected - 1
            };

            app.index_state.select(Some(prev));
        }

        _ => {}
    }
}

fn switch_relative(app: &mut App, delta: isize) {
    if app.tabs.len() < 2 {
        return;
    }

    let count = app.tabs.len() as isize;
    let target = (app.active_tab as isize + delta).rem_euclid(count) as usize;
    app.switch_tab(target);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn read_only_blocks_all_mutating_entry_points() {
        for key in ['a', 's', 'h', 'o', 'w'] {
            assert!(!read_only_allows(KeyEvent::new(
                KeyCode::Char(key),
                KeyModifiers::CONTROL
            )));
        }
        assert!(read_only_allows(KeyEvent::new(
            KeyCode::Enter,
            KeyModifiers::NONE
        )));
        assert!(read_only_allows(KeyEvent::new(
            KeyCode::Char('k'),
            KeyModifiers::CONTROL
        )));
        assert!(read_only_allows(KeyEvent::new(
            KeyCode::Char('p'),
            KeyModifiers::CONTROL
        )));
    }
}
