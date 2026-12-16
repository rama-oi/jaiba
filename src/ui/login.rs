use ratatui::{
    Frame,
    layout::{Alignment, Constraint, Direction, Layout, Margin, Rect},
    style::Style,
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Wrap},
};

use crate::app::App;
use crate::input::login::database_missing;
use crate::util::default_new_database_path;

pub fn draw_login(frame: &mut Frame, app: &mut App) {
    let area = frame.area().inner(Margin {
        horizontal: 1,
        vertical: 1,
    });

    let logo_height = if app.slim_mode { 0 } else { 20 };

    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Fill(1),
            Constraint::Length(logo_height),
            Constraint::Length(3),
            Constraint::Fill(1),
        ])
        .split(area);

    let logo_area = vertical[1];
    let input_row = vertical[2];

    let horizontal = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Fill(1),
            Constraint::Length(50),
            Constraint::Fill(1),
        ])
        .split(input_row);

    let input_area = horizontal[1];

    // Calculate available input characters
    app.max_len = input_area.width.saturating_sub(2) as usize;

    let missing = database_missing(app);

    enum BoxContent<'a> {
        Masked(&'a str),
        Static(&'a str),
    }

    let hardware = app.config.authentication.method == crate::config::AuthenticationMethod::Yubikey;
    #[cfg(feature = "yubikey")]
    let hardware_idle = app.hardware_auto_started && app.hardware_attempt.is_none();
    #[cfg(not(feature = "yubikey"))]
    let hardware_idle = false;
    let (title, content) = if hardware {
        (
            " YubiKey ",
            BoxContent::Static(if hardware_idle {
                "[R] authenticate  [Esc] quit"
            } else {
                "Finding authorized YubiKey… [Esc] cancel"
            }),
        )
    } else if app.creating_database {
        if app.confirming_new_db_password {
            (
                " Confirm master password ",
                BoxContent::Masked(&app.new_db_confirm),
            )
        } else {
            (" New master password ", BoxContent::Masked(&app.password))
        }
    } else if missing {
        (
            " No database found ",
            BoxContent::Static("Press [n] to create a new database"),
        )
    } else {
        ("", BoxContent::Masked(&app.password))
    };

    let input_text = match content {
        BoxContent::Masked(buf) => "•".repeat(buf.chars().count()),
        BoxContent::Static(text) => text.to_string(),
    };

    #[cfg(feature = "yubikey")]
    let input_text = if hardware {
        let settings = &app.config.yubikey;
        if let Some(s) = app.key_choices.first() {
            format!("{} [↑↓] [Enter]", settings.label(*s))
        } else if let Some([s]) = app
            .hardware_attempt
            .as_ref()
            .and_then(|a| a.selection.get())
            .map(Vec::as_slice)
        {
            format!("Touch {} [Esc] cancel", settings.label(*s))
        } else {
            input_text
        }
    } else {
        input_text
    };
    let title = if let Some(vault) = app.config.vaults.get(app.selected_vault) {
        if hardware {
            format!(
                " {} — YubiKey slot {} [Ctrl+V] ",
                vault.name, app.config.yubikey.slot
            )
        } else {
            format!(" {} — password [Ctrl+V] ", vault.name)
        }
    } else {
        title.to_owned()
    };
    let input = Paragraph::new(input_text)
        .alignment(Alignment::Center)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_style(Style::default().fg(app.theme.border))
                .title(title),
        );

    if !app.slim_mode {
        let claws_style = Style::default().fg(app.theme.claws);
        let claws_light_style = Style::default().fg(app.theme.claws_light);
        let claws_shadow_style = Style::default().fg(app.theme.claws_shadow);
        let shell_style = Style::default().fg(app.theme.shell);
        let shell_light_style = Style::default().fg(app.theme.shell_light);
        let shell_shadow_style = Style::default().fg(app.theme.shell_shadow);

        let logo = Paragraph::new(vec![
            Line::from(vec![
                Span::styled("         ███", claws_light_style),
                Span::styled("                  ███         ", claws_style),
            ]),
            Line::from(vec![
                Span::styled("        ██", claws_light_style),
                Span::styled("█                    ███        ", claws_style),
            ]),
            Line::from(vec![
                Span::styled("       ██", claws_light_style),
                Span::styled("█   █              █   ███       ", claws_style),
            ]),
            Line::from(vec![
                Span::styled("      ██", claws_light_style),
                Span::styled("█  ██                ██  ███      ", claws_style),
            ]),
            Line::from(vec![
                Span::styled("      ██", claws_light_style),
                Span::styled("███                    █████      ", claws_style),
            ]),
            Line::from(vec![
                Span::styled(" ██", claws_light_style),
                Span::styled("    ██          ", claws_style),
                Span::styled("█  █", claws_light_style),
                Span::styled("          ██    ██ ", claws_style),
            ]),
            Line::from(vec![
                Span::styled("██", claws_light_style),
                Span::styled("█     ██         ", claws_style),
                Span::styled("█  █", claws_style),
                Span::styled("         ██     ███", claws_style),
            ]),
            Line::from(vec![
                Span::styled("██", claws_light_style),
                Span::styled("██     ██  ", claws_style),
                Span::styled("████████████████", shell_light_style),
                Span::styled("  ██     ████", claws_style),
            ]),
            Line::from(vec![
                Span::styled("  ██", claws_light_style),
                Span::styled("██     ", claws_style),
                Span::styled("██", shell_light_style),
                Span::styled("██████████████████", shell_style),
                Span::styled("     ████  ", claws_style),
            ]),
            Line::from(vec![
                Span::styled("    ████  ", claws_style),
                Span::styled("██", shell_light_style),
                Span::styled("████████████████████", shell_style),
                Span::styled("  ████    ", claws_style),
            ]),
            Line::from(vec![
                Span::styled("       ███", claws_style),
                Span::styled("██", shell_light_style),
                Span::styled("████████████████████", shell_style),
                Span::styled("███       ", claws_style),
            ]),
            Line::from(vec![
                Span::styled("          ████████████████████", shell_style),
                Span::styled("██          ", shell_shadow_style),
            ]),
            Line::from(vec![
                Span::styled("       ███", claws_style),
                Span::styled("████████████████████", shell_style),
                Span::styled("██", shell_shadow_style),
                Span::styled("███       ", claws_shadow_style),
            ]),
            Line::from(vec![
                Span::styled("     ███  ██", claws_style),
                Span::styled("████████████████", shell_style),
                Span::styled("██", shell_shadow_style),
                Span::styled("██  ███     ", claws_shadow_style),
            ]),
            Line::from(vec![
                Span::styled("    ██   ██  ", claws_style),
                Span::styled("████████████████", shell_shadow_style),
                Span::styled("  ██   ██    ", claws_shadow_style),
            ]),
            Line::from(vec![
                Span::styled("     █  ██    ", claws_style),
                Span::styled("██          ██    ██   █    ", claws_shadow_style),
            ]),
            Line::from(vec![
                Span::styled("         █   ", claws_style),
                Span::styled("██            ██    █        ", claws_shadow_style),
            ]),
            Line::from(vec![Span::styled(
                "              █            █              ",
                claws_shadow_style,
            )]),
        ])
        .alignment(Alignment::Center)
        .style(claws_style);
        frame.render_widget(logo, logo_area);
    }

    frame.render_widget(input, input_area);

    if let Some(error) = &app.login_error {
        let error_area = Rect {
            x: input_area.x,
            y: input_area.y + input_area.height,
            width: input_area.width,
            height: 3,
        };

        let error_text = Paragraph::new(error.as_str())
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: true })
            .style(Style::new().fg(app.theme.error));

        frame.render_widget(error_text, error_area);
    } else if app.creating_database {
        let path = app
            .config
            .default_database
            .clone()
            .unwrap_or_else(default_new_database_path);

        let hint_area = Rect {
            x: input_area.x,
            y: input_area.y + input_area.height,
            width: input_area.width,
            height: 2,
        };

        let hint = Paragraph::new(vec![
            Line::from(format!("will create {}", path.display())),
            Line::from("[enter] confirm  [esc] cancel"),
        ])
        .alignment(Alignment::Center)
        .style(Style::new().fg(app.theme.warning));

        frame.render_widget(hint, hint_area);
    } else if missing {
        let hint_area = Rect {
            x: input_area.x,
            y: input_area.y + input_area.height,
            width: input_area.width,
            height: 1,
        };

        let hint = Paragraph::new("[n] create a new database  [esc] quit")
            .alignment(Alignment::Center)
            .style(Style::new().fg(app.theme.warning));

        frame.render_widget(hint, hint_area);
    }

    // Keep cursor inside the box, but only while actually typing into it.
    let typed_len = if hardware {
        return;
    } else if app.creating_database {
        if app.confirming_new_db_password {
            app.new_db_confirm.chars().count() as u16
        } else {
            app.password.chars().count() as u16
        }
    } else if missing {
        // Static prompt, nothing to place a cursor in.
        return;
    } else {
        app.password.chars().count() as u16
    };

    let inner_width = input_area.width.saturating_sub(1);
    let cursor_x = input_area.x + (inner_width.saturating_sub(typed_len) / 2) + typed_len;

    frame.set_cursor_position((cursor_x, input_area.y + 1));
}

pub fn draw_vault_picker(frame: &mut Frame, app: &App, cursor: usize) {
    use ratatui::style::Modifier;
    use ratatui::widgets::{List, ListState};
    let area = frame.area();
    let width = area.width.min(56);
    let height = area
        .height
        .min((app.config.vaults.len() + 2).min(18) as u16);
    let popup = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    );
    let rows = app.config.vaults.iter().enumerate().map(|(i, vault)| {
        let marker = if i == app.selected_vault { "*" } else { " " };
        format!("{marker} {}", vault.name)
    });
    let list = List::new(rows)
        .block(
            Block::bordered()
                .border_style(Style::new().fg(app.theme.border))
                .title(" Select vault ")
                .title_bottom(" ↑↓ j/k   Enter: select   Esc: cancel "),
        )
        .highlight_symbol("> ")
        .highlight_style(Style::new().add_modifier(Modifier::REVERSED));
    frame.render_stateful_widget(
        list,
        popup,
        &mut ListState::default().with_selected(Some(cursor)),
    );
}
