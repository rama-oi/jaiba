use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use arboard::Clipboard;
use crossterm::event::{self, Event, MouseButton, MouseEvent, MouseEventKind};
use keepass::{Database, DatabaseKey};
use ratatui::{
    Terminal,
    backend::CrosstermBackend,
    style::Style,
    widgets::{Block, ListState, TableState},
};

use crate::clipboard::{ClipboardTimer, maybe_clear_clipboard};
use crate::config::{Config, load_config};
use crate::db::Entry;
use crate::input::edit::handle_edit_input;
use crate::input::index::handle_index_input;
use crate::input::login::handle_login_input;
use crate::input::settings::handle_settings_input;
use crate::theme::{Theme, load_theme};
use crate::ui::edit::draw_edit;
use crate::ui::index::draw_index;
use crate::ui::login::draw_login;
use crate::ui::settings::draw_settings;

pub enum Screen {
    Login,
    Index,
    Edit,
    Settings,
    OpenDatabase,
}

#[derive(PartialEq, Eq)]
pub enum OpenDatabaseStep {
    Path,
    Password,
    Keyfile,
}

pub struct VaultTab {
    pub draft_session: bool,
    pub revision: Option<crate::saving::Revision>,
    pub serial: Option<u32>,
    pub slot: Option<u8>,
    pub path: PathBuf,
    pub keyfile_path: Option<PathBuf>,
    pub label: String,
    pub kdbx: Option<Database>,
    pub db_key: Option<DatabaseKey>,
    pub entries: Vec<Entry>,
    pub filtered: Vec<usize>,
    pub query: String,
    pub index_state: TableState,
    pub show_archived: bool,
}

#[derive(PartialEq, Eq)]
pub enum PasswordChangeStep {
    Current,
    New,
    ConfirmNew,
}

#[derive(PartialEq, Eq)]
pub enum ImportStep {
    Path,
    KdbxPassword,
}

#[derive(PartialEq, Eq)]
pub enum ExportStep {
    Path,
    Confirm,
}

pub struct App {
    pub screen: Screen,
    pub password: String,
    pub query: String,
    pub max_len: usize,
    pub index_state: TableState,
    pub edit_state: ListState,
    pub reveal_password: bool,
    pub edit_entry: Option<Entry>,
    pub edit_original: Option<Entry>,
    pub edit_target: Option<usize>,
    pub editing_field: bool,
    pub field_buffer: String,
    pub confirm_delete: bool,
    pub confirm_exit: bool,
    pub entries: Vec<Entry>,
    pub filtered: Vec<usize>,
    pub show_archived: bool,
    pub kdbx: Option<Database>,
    pub db_key: Option<DatabaseKey>,
    pub theme: Theme,
    pub config: Config,
    pub selected_vault: usize,
    vault_picker: Option<usize>,
    pub unsaved_changes: bool,
    pub save: crate::saving::Save,
    pub sync_warning: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub save_threads: Vec<std::thread::JoinHandle<()>>,
    #[cfg(feature = "yubikey")]
    pub hardware_attempt: Option<crate::input::login::HardwareAttempt>,
    #[cfg(feature = "yubikey")]
    pub hardware_auto_started: bool,
    #[cfg(feature = "yubikey")]
    pub presence: crate::presence::Session,
    #[cfg(feature = "yubikey")]
    pub key_choices: Vec<u32>,
    #[cfg(feature = "yubikey")]
    pub hardware_generation: u64,
    #[cfg(all(test, feature = "yubikey"))]
    pub disconnect_at_validation: bool,
    #[cfg(all(test, feature = "yubikey"))]
    pub test_devices: Vec<crate::worker::Device>,
    #[cfg(all(test, feature = "yubikey"))]
    pub hardware_test_script: Option<&'static str>,
    pub config_default_database: Option<PathBuf>,
    pub cli_vault_override: bool,

    pub creating_database: bool,
    pub confirming_new_db_password: bool,
    pub new_db_confirm: String,

    pub available_themes: Vec<String>,
    pub settings_state: ListState,
    pub choosing_theme: bool,
    pub theme_state: ListState,

    pub changing_password: bool,
    pub password_change_step: PasswordChangeStep,
    pub current_password_buffer: String,
    pub new_password_buffer: String,
    pub new_password_confirm: String,

    pub importing_database: bool,
    pub import_step: ImportStep,
    pub import_path_buffer: String,
    pub import_kdbx_password_buffer: String,
    pub pending_import_path: Option<PathBuf>,

    pub exporting_database: bool,
    pub export_step: ExportStep,
    pub export_path_buffer: String,
    pub pending_export_path: Option<PathBuf>,

    pub login_error: Option<String>,

    pub last_activity: Instant,

    pub status: Option<String>,

    pub clipboard: Option<Clipboard>,

    pub clipboard_timer: Option<ClipboardTimer>,

    pub should_quit: bool,
    pub slim_mode: bool,

    pub tabs: Vec<VaultTab>,
    pub active_tab: usize,
    pub open_database_step: OpenDatabaseStep,
    pub open_path_buffer: String,
    pub open_password_buffer: String,
    pub open_keyfile_buffer: String,
    pub open_completion_candidates: Vec<String>,
    pub open_completion_index: usize,
}

impl Drop for App {
    fn drop(&mut self) {
        self.save = Default::default();
        for thread in self.save_threads.drain(..) {
            let _ = thread.join();
        }
        #[cfg(feature = "yubikey")]
        if let Some(attempt) = &self.hardware_attempt {
            attempt
                .cancel
                .store(true, std::sync::atomic::Ordering::Release);
            let _ = crate::worker::wait_until_idle(Duration::from_secs(3));
        }
    }
}

fn handle_mouse_input(app: &mut App, mouse: MouseEvent) {
    if !matches!(app.screen, Screen::Index | Screen::Edit | Screen::Settings)
        || mouse.kind != MouseEventKind::Down(MouseButton::Left)
        || mouse.row >= 2
    {
        return;
    }

    if let Some(tab) = crate::ui::tabs::tab_at_column(app, mouse.column) {
        app.switch_tab(tab);
    }
}

pub(crate) fn handle_event(app: &mut App, event: Event) {
    #[cfg(feature = "yubikey")]
    if crate::presence::enforce(app) {
        return;
    }
    if crate::saving::modal(app) && !matches!(event, Event::Key(_)) {
        return;
    }
    match event {
        Event::Key(key) => {
            if key.kind == crossterm::event::KeyEventKind::Release {
                return;
            }
            app.last_activity = Instant::now();
            if matches!(
                app.screen,
                Screen::Index | Screen::Edit | Screen::Settings | Screen::OpenDatabase
            ) && key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL)
                && matches!(key.code, crossterm::event::KeyCode::Char('k' | 'K'))
            {
                if !app.save.consent
                    && (app.unsaved_changes
                        || (matches!(app.screen, Screen::Edit)
                            && (app.editing_field || crate::input::edit::has_unsaved_changes(app))))
                {
                    app.status = Some("Cannot lock: unsaved changes need attention".into());
                } else {
                    lock_app(app);
                }
                return;
            }
            if let Some(cursor) = app.vault_picker {
                handle_vault_picker(app, cursor, key.code);
                return;
            }
            if crate::saving::intercept(app, key) {
                return;
            }
            if key
                .modifiers
                .contains(crossterm::event::KeyModifiers::CONTROL)
                && matches!(key.code, crossterm::event::KeyCode::Char('v' | 'V'))
                && !app.config.vaults.is_empty()
            {
                open_vault_picker(app);
                return;
            }
            match app.screen {
                Screen::Login => handle_login_input(app, key.code),
                Screen::Index => handle_index_input(app, key),
                Screen::Edit => handle_edit_input(app, key.code),
                Screen::Settings => handle_settings_input(app, key.code),
                Screen::OpenDatabase => {
                    crate::input::open::handle_open_database_input(app, key.code)
                }
            }
        }
        Event::Mouse(mouse) if app.vault_picker.is_none() => {
            app.last_activity = Instant::now();
            handle_mouse_input(app, mouse);
        }
        _ => {}
    }
}

fn open_vault_picker(app: &mut App) {
    if app.config.vaults.len() < 2 {
        app.status = Some("No other configured vault".into());
        return;
    }
    if matches!(app.screen, Screen::Index) && (app.unsaved_changes || app.tabs.len() != 1) {
        app.status = Some("Cannot switch: unsaved changes or multiple open tabs".into());
        return;
    }
    if !matches!(app.screen, Screen::Login | Screen::Index) {
        return;
    }
    #[cfg(feature = "yubikey")]
    if let Some(attempt) = &app.hardware_attempt {
        attempt
            .cancel
            .store(true, std::sync::atomic::Ordering::Release);
        app.hardware_generation = app.hardware_generation.saturating_add(1);
        app.login_error = Some("Authentication cancelled. Press R to retry.".into());
    }
    app.vault_picker = Some(app.selected_vault);
}

fn handle_vault_picker(app: &mut App, cursor: usize, code: crossterm::event::KeyCode) {
    use crossterm::event::KeyCode;
    let count = app.config.vaults.len();
    app.vault_picker = match code {
        KeyCode::Up | KeyCode::Char('k') => Some((cursor + count - 1) % count),
        KeyCode::Down | KeyCode::Char('j') => Some((cursor + 1) % count),
        KeyCode::Home => Some(0),
        KeyCode::End => Some(count - 1),
        KeyCode::Esc | KeyCode::Enter => None,
        _ => return,
    };
    if code != KeyCode::Enter || cursor == app.selected_vault {
        return;
    }
    lock_app(app);
    app.selected_vault = cursor;
    if let Err(error) = app.config.select_configured_vault(app.selected_vault) {
        app.login_error = Some(format!("Vault selection failed: {error}"));
        return;
    }
    app.login_error = None;
    app.status = None;
    #[cfg(feature = "yubikey")]
    {
        app.hardware_auto_started = false;
    }
}

fn draw_screen(frame: &mut ratatui::Frame, app: &mut App) {
    frame.render_widget(
        Block::default().style(Style::default().bg(app.theme.background)),
        frame.area(),
    );
    if crate::saving::modal(app) {
        crate::saving::draw(frame, app);
        return;
    }
    if let Some(cursor) = app.vault_picker {
        crate::ui::login::draw_vault_picker(frame, app, cursor);
        return;
    }
    match app.screen {
        Screen::Login => draw_login(frame, app),
        Screen::Index => draw_index(frame, app),
        Screen::Edit => draw_edit(frame, app),
        Screen::Settings => draw_settings(frame, app),
        Screen::OpenDatabase => crate::ui::open::draw_open_database(frame, app),
    }
}

impl App {
    fn compute_filtered(&self) -> Vec<usize> {
        let query = self.query.to_lowercase();

        let mut indices: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                entry.archived == self.show_archived
                    && (query.is_empty()
                        || entry.name.to_lowercase().contains(&query)
                        || entry.user.to_lowercase().contains(&query))
            })
            .map(|(i, _)| i)
            .collect();

        indices.sort_by(|&a, &b| {
            let ea = &self.entries[a];
            let eb = &self.entries[b];

            eb.password_reuse_count
                .cmp(&ea.password_reuse_count)
                .then_with(|| eb.duplicate_user_count.cmp(&ea.duplicate_user_count))
                .then_with(|| ea.name.to_lowercase().cmp(&eb.name.to_lowercase()))
        });

        indices
    }

    pub fn refresh_filter(&mut self) {
        self.filtered = self.compute_filtered();

        let count = self.filtered.len();
        self.index_state
            .select(if count == 0 { None } else { Some(0) });
    }

    pub fn selected_entry(&self) -> Option<&Entry> {
        let selected = self.index_state.selected()?;
        let entry_idx = *self.filtered.get(selected)?;
        self.entries.get(entry_idx)
    }

    fn store_active_tab(&mut self) {
        let Some(tab) = self.tabs.get_mut(self.active_tab) else {
            return;
        };

        tab.kdbx = self.kdbx.take();
        tab.db_key = self.db_key.take();
        tab.entries = std::mem::take(&mut self.entries);
        tab.filtered = std::mem::take(&mut self.filtered);
        tab.query = std::mem::take(&mut self.query);
        tab.index_state = std::mem::take(&mut self.index_state);
        tab.show_archived = self.show_archived;
    }

    fn load_active_tab(&mut self) {
        let Some(tab) = self.tabs.get_mut(self.active_tab) else {
            return;
        };

        self.kdbx = tab.kdbx.take();
        self.db_key = tab.db_key.take();
        self.entries = std::mem::take(&mut tab.entries);
        self.filtered = std::mem::take(&mut tab.filtered);
        self.query = std::mem::take(&mut tab.query);
        self.index_state = std::mem::take(&mut tab.index_state);
        self.show_archived = tab.show_archived;
    }

    pub fn active_database_path(&self) -> Option<PathBuf> {
        self.tabs.get(self.active_tab).map(|tab| tab.path.clone())
    }

    pub fn active_keyfile_path(&self) -> Option<PathBuf> {
        self.tabs
            .get(self.active_tab)
            .and_then(|tab| tab.keyfile_path.clone())
    }

    pub fn add_tab(
        &mut self,
        path: PathBuf,
        keyfile_path: Option<PathBuf>,
        db: Database,
        key: DatabaseKey,
        entries: Vec<Entry>,
    ) {
        if !self.tabs.is_empty() {
            self.store_active_tab();
        }

        let label = tab_label(&path);
        self.tabs.push(VaultTab {
            draft_session: false,
            revision: None,
            serial: None,
            slot: None,
            path,
            keyfile_path,
            label,
            kdbx: Some(db),
            db_key: Some(key),
            entries,
            filtered: Vec::new(),
            query: String::new(),
            index_state: TableState::default().with_selected(Some(0)),
            show_archived: false,
        });
        self.refresh_tab_labels();
        self.active_tab = self.tabs.len() - 1;
        self.load_active_tab();
        self.refresh_filter();
    }

    pub fn switch_tab(&mut self, target: usize) {
        if target >= self.tabs.len() || target == self.active_tab {
            return;
        }

        if self.save.consent || self.unsaved_changes || !matches!(self.screen, Screen::Index) {
            return;
        }
        self.store_active_tab();
        self.active_tab = target;
        self.load_active_tab();
    }

    pub fn close_active_tab(&mut self) {
        if self.tabs.is_empty() {
            return;
        }

        self.store_active_tab();
        self.tabs.remove(self.active_tab);

        if self.tabs.is_empty() {
            self.active_tab = 0;
            self.kdbx = None;
            self.db_key = None;
            self.entries.clear();
            self.filtered.clear();
            self.query.clear();
            self.show_archived = false;
            self.screen = Screen::Login;
            return;
        }

        if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        }
        self.load_active_tab();
    }

    pub fn reset_open_database(&mut self) {
        self.open_database_step = OpenDatabaseStep::Path;
        self.open_path_buffer.clear();
        self.open_password_buffer.clear();
        self.open_keyfile_buffer.clear();
        self.open_completion_candidates.clear();
        self.open_completion_index = 0;
    }

    fn refresh_tab_labels(&mut self) {
        for index in 0..self.tabs.len() {
            let base = tab_label(&self.tabs[index].path);
            let duplicate = self
                .tabs
                .iter()
                .enumerate()
                .any(|(other, tab)| other != index && tab_label(&tab.path) == base);

            self.tabs[index].label = if duplicate {
                self.tabs[index]
                    .path
                    .parent()
                    .map(|parent| format!("{base} ({})", parent.display()))
                    .unwrap_or(base)
            } else {
                base
            };
        }
    }

    pub fn save_config(&self) -> anyhow::Result<()> {
        let mut config = self.config.clone();

        if self.cli_vault_override {
            config.default_database = self.config_default_database.clone();
        }

        crate::config::save_config(&config)
    }
}

fn tab_label(path: &Path) -> String {
    path.file_stem()
        .or_else(|| path.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| path.display().to_string())
}

fn maybe_auto_lock(app: &mut App) {
    if !matches!(
        app.screen,
        Screen::Index | Screen::Edit | Screen::Settings | Screen::OpenDatabase
    ) {
        return;
    }

    if app.last_activity.elapsed() < app.config.auto_lock {
        return;
    }

    let pending = app.save.consent;
    lock_app(app);
    app.login_error = Some(
        if pending {
            "Locked after inactivity. Unsaved draft discarded."
        } else {
            "Locked after inactivity"
        }
        .to_string(),
    );
}

pub fn lock_app(app: &mut App) {
    app.vault_picker = None;
    #[cfg(feature = "yubikey")]
    {
        app.key_choices.clear();
        app.presence = Default::default();
    }
    app.login_error = app
        .save
        .consent
        .then(|| "Locked. Unsaved draft discarded.".into());
    app.save = Default::default();
    app.unsaved_changes = false;
    app.status = None;
    #[cfg(feature = "yubikey")]
    {
        if let Some(attempt) = &app.hardware_attempt {
            attempt
                .cancel
                .store(true, std::sync::atomic::Ordering::Release);
        }
        app.hardware_generation = app.hardware_generation.saturating_add(1);
        // A manual or inactivity lock remains visible until an explicit retry.
        app.hardware_auto_started = true;
    }
    app.store_active_tab();
    app.tabs.clear();
    app.index_state.select(None);
    app.edit_state.select(None);
    app.active_tab = 0;
    app.entries.clear();
    app.filtered.clear();
    app.password.clear();
    app.query.clear();
    app.show_archived = false;
    app.kdbx = None;
    app.db_key = None;
    app.edit_entry = None;
    app.edit_original = None;
    app.edit_target = None;
    app.editing_field = false;
    app.field_buffer.clear();
    app.confirm_delete = false;
    app.confirm_exit = false;
    app.reveal_password = false;
    app.available_themes.clear();
    app.settings_state.select(None);
    app.choosing_theme = false;
    app.theme_state.select(None);
    app.creating_database = false;
    app.confirming_new_db_password = false;
    app.new_db_confirm.clear();
    app.changing_password = false;
    app.password_change_step = PasswordChangeStep::Current;
    app.current_password_buffer.clear();
    app.new_password_buffer.clear();
    app.new_password_confirm.clear();
    app.importing_database = false;
    app.import_step = ImportStep::Path;
    app.import_path_buffer.clear();
    app.import_kdbx_password_buffer.clear();
    app.pending_import_path = None;
    app.exporting_database = false;
    app.export_step = ExportStep::Path;
    app.export_path_buffer.clear();
    app.pending_export_path = None;
    app.reset_open_database();
    app.screen = Screen::Login;
}

fn make_app(
    config: Config,
    config_default_database: Option<PathBuf>,
    cli_vault_override: bool,
    theme: Theme,
    slim_mode: bool,
    clipboard: Option<Clipboard>,
) -> App {
    App {
        screen: Screen::Login,
        password: String::new(),
        query: String::new(),
        max_len: 0,
        theme,
        config,
        selected_vault: 0,
        vault_picker: None,
        unsaved_changes: false,
        save: Default::default(),
        sync_warning: Default::default(),
        save_threads: Vec::new(),
        #[cfg(feature = "yubikey")]
        hardware_attempt: None,
        #[cfg(feature = "yubikey")]
        hardware_auto_started: false,
        #[cfg(feature = "yubikey")]
        presence: Default::default(),
        #[cfg(feature = "yubikey")]
        key_choices: Vec::new(),
        #[cfg(feature = "yubikey")]
        hardware_generation: 0,
        #[cfg(all(test, feature = "yubikey"))]
        disconnect_at_validation: false,
        #[cfg(all(test, feature = "yubikey"))]
        test_devices: vec![(123, 1, 1)],
        #[cfg(all(test, feature = "yubikey"))]
        hardware_test_script: if std::env::var_os("JAIBA_TEST_PTY_SUCCESS").is_some() {
            Some(
                "import sys,hmac,hashlib\nr=sys.stdin.buffer.read()\nc=r[16:]\nsys.stdout.buffer.write(r[:8]+b'\\x00'+hmac.new(bytes.fromhex('0102030405060708090a0b0c0d0e0f1011121314'),c,hashlib.sha1).digest())",
            )
        } else if std::env::var_os("JAIBA_TEST_PTY_DB").is_some() {
            Some(
                "import os,sys,time\nopen(os.environ['JAIBA_TEST_WORKER_PID'],'w').write(str(os.getpid()))\nsys.stdin.buffer.read()\ntime.sleep(60)",
            )
        } else {
            None
        },
        config_default_database,
        cli_vault_override,
        available_themes: Vec::new(),
        settings_state: ListState::default(),
        choosing_theme: false,
        theme_state: ListState::default(),
        changing_password: false,
        password_change_step: PasswordChangeStep::Current,
        current_password_buffer: String::new(),
        new_password_buffer: String::new(),
        new_password_confirm: String::new(),
        importing_database: false,
        import_step: ImportStep::Path,
        import_path_buffer: String::new(),
        import_kdbx_password_buffer: String::new(),
        pending_import_path: None,
        exporting_database: false,
        export_step: ExportStep::Path,
        export_path_buffer: String::new(),
        pending_export_path: None,
        login_error: None,
        last_activity: Instant::now(),
        index_state: TableState::default().with_selected(Some(0)),
        edit_state: ListState::default(),
        reveal_password: false,
        edit_entry: None,
        edit_original: None,
        edit_target: None,
        editing_field: false,
        field_buffer: String::new(),
        confirm_delete: false,
        confirm_exit: false,
        entries: Vec::new(),
        filtered: Vec::new(),
        show_archived: false,
        kdbx: None,
        db_key: None,
        creating_database: false,
        confirming_new_db_password: false,
        new_db_confirm: String::new(),
        status: None,
        clipboard,
        clipboard_timer: None,
        should_quit: false,
        slim_mode,
        tabs: Vec::new(),
        active_tab: 0,
        open_database_step: OpenDatabaseStep::Path,
        open_path_buffer: String::new(),
        open_password_buffer: String::new(),
        open_keyfile_buffer: String::new(),
        open_completion_candidates: Vec::new(),
        open_completion_index: 0,
    }
}

pub fn run(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    slim_mode: bool,
    vault_path: Option<PathBuf>,
) -> io::Result<()> {
    let _ = crate::theme::ensure_default_themes();

    let mut config = load_config()
        .map_err(|error| io::Error::other(format!("configuration error: {error:#}")))?;
    let config_default_database = config.default_database.clone();
    let cli_vault_override = vault_path.is_some();

    if cli_vault_override && !config.vaults.is_empty() {
        return Err(io::Error::other(
            "--vault cannot be combined with configured [[vaults]]",
        ));
    }

    if let Some(path) = vault_path {
        config.default_database = Some(path);
    }

    if !cli_vault_override
        && config.default_database.is_none()
        && config.authentication.method != crate::config::AuthenticationMethod::Yubikey
    {
        let default_path = crate::util::default_new_database_path();
        if default_path.is_file() {
            config.default_database = Some(default_path);
            let _ = crate::config::save_config(&config);
        }
    }

    let theme = load_theme(config.theme.as_deref()).unwrap_or_default();

    let mut app = make_app(
        config,
        config_default_database,
        cli_vault_override,
        theme,
        slim_mode,
        Clipboard::new().ok(),
    );

    if app.config.default_database.is_none()
        && app.config.authentication.method != crate::config::AuthenticationMethod::Yubikey
    {
        app.screen = Screen::OpenDatabase;
    }

    const TICK_RATE: Duration = Duration::from_millis(200);

    loop {
        #[cfg(feature = "yubikey")]
        {
            crate::input::login::poll_hardware(&mut app);
            if app.config.authentication.method == crate::config::AuthenticationMethod::Yubikey
                && matches!(app.screen, Screen::Login)
                && app.vault_picker.is_none()
                && !app.hardware_auto_started
                && app.hardware_attempt.is_none()
            {
                app.hardware_auto_started = true;
                crate::input::login::start_hardware(&mut app);
            }
        }
        maybe_auto_lock(&mut app);
        crate::saving::poll(&mut app);
        terminal.draw(|frame| draw_screen(frame, &mut app))?;

        if event::poll(TICK_RATE)? {
            handle_event(&mut app, event::read()?);
        }

        maybe_clear_clipboard(&mut app);
        maybe_auto_lock(&mut app);

        if app.should_quit {
            #[cfg(feature = "yubikey")]
            {
                app.hardware_generation = app.hardware_generation.saturating_add(1);
                if let Some(attempt) = &app.hardware_attempt {
                    attempt
                        .cancel
                        .store(true, std::sync::atomic::Ordering::Release);
                }
            }
            break;
        }
    }

    Ok(())
}

#[cfg(all(test, feature = "yubikey"))]
mod lifecycle_tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::backend::TestBackend;

    #[test]
    fn pty_child_entry() {
        use std::{fs, io::Write};
        let Some(path) = std::env::var_os("JAIBA_TEST_PTY_DB") else {
            return;
        };
        let key = DatabaseKey::new().with_challenge_response_key(
            keepass::ChallengeResponseKey::LocalChallenge(
                "0102030405060708090a0b0c0d0e0f1011121314".into(),
            ),
        );
        let mut bytes = Vec::new();
        let mut database = Database::new();
        database
            .root_mut()
            .add_entry()
            .set_unprotected(keepass::db::fields::TITLE, "synthetic-entry");
        database.save(&mut bytes, key).unwrap();
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .unwrap();
        file.write_all(&bytes).unwrap();
        drop(file);
        let mut terminal = ratatui::init();
        let result = run(&mut terminal, true, None);
        ratatui::restore();
        assert!(result.is_ok());
    }

    #[test]
    fn pty_with_active_simulated_worker_cancels_and_reaps() {
        let _serial = crate::worker::TEST_SERIAL.lock().unwrap();
        let output = std::process::Command::new("/usr/bin/python3")
            .arg("tests/pty_worker.py")
            .arg(std::env::current_exe().unwrap())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "PTY worker test failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn pty_ctrl_k_locks_without_automatically_reauthenticating() {
        let _serial = crate::worker::TEST_SERIAL.lock().unwrap();
        for scenario in ["index", "search", "details", "editing", "saving", "retry"] {
            let output = std::process::Command::new("/usr/bin/python3")
                .arg("tests/pty_ctrlk.py")
                .arg(std::env::current_exe().unwrap())
                .arg(scenario)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "PTY Ctrl+K {scenario} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[test]
    fn dropping_app_cancels_active_supervised_worker() {
        use std::sync::atomic::Ordering;
        let _serial = crate::worker::TEST_SERIAL.lock().unwrap();
        let mut app = app();
        let _sender =
            crate::input::login::inject_attempt(&mut app, Instant::now() + Duration::from_secs(5));
        let cancelled = app.hardware_attempt.as_ref().unwrap().cancel.clone();
        let worker_cancel = cancelled.clone();
        let (ready, waiting) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let mut command = std::process::Command::new("/bin/sleep");
            command.arg("5");
            ready.send(()).unwrap();
            crate::worker::supervise(&mut command, b"", Duration::from_secs(5), &worker_cancel)
        });
        waiting.recv().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        drop(app);
        assert!(cancelled.load(Ordering::Acquire));
        assert!(handle.join().unwrap().is_err());
        assert!(crate::worker::wait_until_idle(Duration::from_secs(1)));
    }

    fn wait_save(app: &mut App) {
        let end = Instant::now() + Duration::from_secs(12);
        while app.unsaved_changes && app.save.failed.is_none() {
            assert!(Instant::now() < end);
            crate::saving::poll(app);
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    fn press(app: &mut App, code: KeyCode, ctrl: bool) {
        handle_event(
            app,
            Event::Key(KeyEvent::new(
                code,
                if ctrl {
                    KeyModifiers::CONTROL
                } else {
                    KeyModifiers::NONE
                },
            )),
        );
    }
    fn control(app: &mut App, c: char) {
        press(app, KeyCode::Char(c), true)
    }
    fn key(app: &mut App, code: KeyCode) {
        press(app, code, false)
    }
    const SCRIPT: &str = "import sys,hmac,hashlib\nr=sys.stdin.buffer.read()\nassert r[8:11]==bytes([1,1,2]) and int.from_bytes(r[11:15],'big')==123\nc=r[16:]\nsys.stdout.buffer.write(r[:8]+b'\\x00'+hmac.new(bytes.fromhex('0102030405060708090a0b0c0d0e0f1011121314'),c,hashlib.sha1).digest())";
    fn login_test(app: &mut App) {
        key(app, KeyCode::Char('r'));
        let end = Instant::now() + Duration::from_secs(8);
        while app.hardware_attempt.is_some() {
            assert!(Instant::now() < end);
            crate::input::login::poll_hardware(app);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(app.screen, Screen::Index));
    }
    fn synthetic() -> (App, PathBuf) {
        synthetic_version(1)
    }
    fn synthetic_version(minor: u16) -> (App, PathBuf) {
        let mut a = app();
        let path =
            std::env::temp_dir().join(format!("jaiba-{}.kdbx", crate::saving::nonce().unwrap()));
        let mut db = Database::new();
        db.config.version = keepass::config::DatabaseVersion::KDB4(minor);
        db.root_mut()
            .add_entry()
            .set_unprotected(keepass::db::fields::TITLE, "z");
        if minor == 0 {
            use keepass::db::{Times, Value, fields};
            db.meta.database_name = Some("test-vault".into());
            db.meta.settings_changed = Some(Times::epoch());
            let id = db.iter_all_entries().next().unwrap().id();
            let mut entry = db.entry_mut(id).unwrap();
            entry.set_protected("test-custom", "value");
            entry
                .track_changes()
                .set_protected(fields::PASSWORD, "synthetic");
            entry.add_attachment("data", Value::protected(vec![1u8, 2, 3]));
        }
        let mut file = std::fs::File::create_new(&path).unwrap();
        db.save(
            &mut file,
            DatabaseKey::new().with_challenge_response_key(
                keepass::ChallengeResponseKey::LocalChallenge(
                    "0102030405060708090a0b0c0d0e0f1011121314".into(),
                ),
            ),
        )
        .unwrap();
        a.config.default_database = Some(path.clone());
        a.config.yubikey.serial = Some(123);
        a.hardware_test_script = Some(SCRIPT);
        login_test(&mut a);
        (a, path)
    }
    fn select_title(a: &mut App, title: &str) {
        let index = a
            .filtered
            .iter()
            .position(|&i| a.entries[i].name == title)
            .unwrap();
        a.index_state.select(Some(index));
    }
    fn create_test(a: &mut App) {
        control(a, 'a');
        assert!(rendered(a).contains("Before editing"));
        control(a, 'y');
        key(a, KeyCode::Enter);
        key(a, KeyCode::Char('a'));
        key(a, KeyCode::Enter);
        key(a, KeyCode::Esc);
        key(a, KeyCode::Char('y'));
        assert!(rendered(a).contains("Saving vault"));
    }
    #[test]
    fn supervised_edit_create_delete_reopen() {
        check_supervised_edit_create_delete_reopen(1);
    }
    #[test]
    fn kdbx40_supervised_edit_create_delete_reopen() {
        check_supervised_edit_create_delete_reopen(0);
    }
    fn check_supervised_edit_create_delete_reopen(minor: u16) {
        let _guard = crate::worker::TEST_SERIAL.lock().unwrap();
        let (mut a, path) = synthetic_version(minor);
        create_test(&mut a);
        wait_save(&mut a);
        assert!(!a.unsaved_changes, "{:?}", a.save.failed);
        control(&mut a, 'k');
        assert_eq!(
            &std::fs::read(&path).unwrap()[8..12],
            &[minor as u8, 0, 4, 0]
        );
        login_test(&mut a);
        assert_eq!(a.entries.len(), 2);
        select_title(&mut a, "a");
        key(&mut a, KeyCode::Enter);
        key(&mut a, KeyCode::Enter);
        control(&mut a, 'y');
        key(&mut a, KeyCode::Char('b'));
        key(&mut a, KeyCode::Enter);
        key(&mut a, KeyCode::Esc);
        key(&mut a, KeyCode::Char('y'));
        wait_save(&mut a);
        assert!(!a.unsaved_changes, "{:?}", a.save.failed);
        control(&mut a, 'k');
        assert_eq!(
            &std::fs::read(&path).unwrap()[8..12],
            &[minor as u8, 0, 4, 0]
        );
        login_test(&mut a);
        assert!(a.entries.iter().any(|e| e.name == "ab"));
        select_title(&mut a, "ab");
        key(&mut a, KeyCode::Enter);
        key(&mut a, KeyCode::Char('d'));
        control(&mut a, 'y');
        key(&mut a, KeyCode::Char('y'));
        wait_save(&mut a);
        assert!(!a.unsaved_changes, "{:?}", a.save.failed);
        control(&mut a, 'k');
        assert_eq!(
            &std::fs::read(&path).unwrap()[8..12],
            &[minor as u8, 0, 4, 0]
        );
        login_test(&mut a);
        assert_eq!(a.entries.len(), 1);
        assert_eq!(a.entries[0].name, "z");
        if minor == 0 {
            let db = a.kdbx.as_ref().unwrap();
            assert_eq!(db.meta.database_name.as_deref(), Some("test-vault"));
            let e = db.iter_all_entries().next().unwrap();
            assert!(e.fields["test-custom"].is_protected());
            assert_eq!(e.attachment_by_name("data").unwrap().data.get(), &[1, 2, 3]);
            assert_eq!(e.history.as_ref().unwrap().get_entries().len(), 1);
            assert_eq!(db.deleted_objects.len(), 1);
        }
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn supervised_failures_cancel_retry_and_stale_vault() {
        check_supervised_failures_cancel_retry_and_stale_vault(1);
    }
    #[test]
    fn kdbx40_supervised_failures_cancel_retry_and_stale_vault() {
        check_supervised_failures_cancel_retry_and_stale_vault(0);
    }
    fn check_supervised_failures_cancel_retry_and_stale_vault(minor: u16) {
        let _guard = crate::worker::TEST_SERIAL.lock().unwrap();
        let (mut a, path) = synthetic_version(minor);
        let bytes = std::fs::read(&path).unwrap();
        a.hardware_test_script = Some("import time;time.sleep(10)");
        create_test(&mut a);
        control(&mut a, 'v');
        key(&mut a, KeyCode::Esc);
        wait_save(&mut a);
        assert!(a.unsaved_changes);
        a.config.yubikey.touch_timeout_seconds = 1;
        for script in [
            "import sys;sys.exit(1)",
            "print('bad')",
            "import time;time.sleep(5)",
            "import sys;r=sys.stdin.buffer.read();sys.stdout.buffer.write(r[:8]+bytes(21))",
        ] {
            a.hardware_test_script = Some(script);
            key(&mut a, KeyCode::Char('r'));
            wait_save(&mut a);
            assert!(a.unsaved_changes && a.entries.len() == 2);
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
        a.hardware_test_script = Some(SCRIPT);
        key(&mut a, KeyCode::Char('r'));
        a.selected_vault += 1;
        wait_save(&mut a);
        assert!(a.save.failed.as_ref().unwrap().contains("Stale"));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        a.selected_vault -= 1;
        key(&mut a, KeyCode::Char('r'));
        wait_save(&mut a);
        assert!(!a.unsaved_changes);
        control(&mut a, 'k');
        assert_eq!(
            &std::fs::read(&path).unwrap()[8..12],
            &[minor as u8, 0, 4, 0]
        );
        login_test(&mut a);
        assert_eq!(a.entries.len(), 2);
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn dual_key_save_and_reauthentication() {
        let _guard = crate::worker::TEST_SERIAL.lock().unwrap();
        let backup_script: &'static str =
            Box::leak(SCRIPT.replace("==123", "==456").into_boxed_str());
        for minor in [0, 1] {
            let (mut a, path) = synthetic_version(minor);
            a.config.yubikey.backup_serials = vec![456];
            a.test_devices = vec![(456, 1, 2), (123, 1, 1)];
            control(&mut a, 'k');
            login_test(&mut a);
            assert_eq!(a.tabs[0].serial, Some(123));
            create_test(&mut a);
            wait_save(&mut a);
            assert!(!a.unsaved_changes);
            crate::presence::remove(&a.presence);
            crate::saving::poll(&mut a);
            assert!(a.kdbx.is_none() && a.hardware_auto_started);
            a.test_devices = vec![(456, 1, 2)];
            a.hardware_test_script = Some(backup_script);
            login_test(&mut a);
            assert_eq!(a.entries.len(), 2);
            assert_eq!(a.tabs[0].serial.zip(a.tabs[0].slot), Some((456, 2)));
            assert!(a.status.as_deref().unwrap().contains("Backup 456"));
            a.test_devices.push((123, 1, 1));
            create_test(&mut a);
            assert!(rendered(&mut a).contains("Backup 456"));
            wait_save(&mut a);
            assert!(!a.unsaved_changes, "{:?}", a.save.failed);
            let bytes = std::fs::read(&path).unwrap();
            assert_eq!(bytes[8..12], [minor as u8, 0, 4, 0]);
            create_test(&mut a);
            for t in a.save_threads.drain(..) {
                t.join().unwrap();
            }
            crate::presence::remove(&a.presence);
            crate::saving::poll(&mut a);
            assert!(a.kdbx.is_none());
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
            a.hardware_test_script = Some(SCRIPT);
            login_test(&mut a);
            assert_eq!(a.entries.len(), 3);
            assert_eq!(a.tabs[0].serial, Some(123));
            std::fs::remove_file(path).unwrap();
        }
    }
    #[test]
    fn disappearing_backup_does_not_redirect_enter_to_primary() {
        let _guard = crate::worker::TEST_SERIAL.lock().unwrap();
        let (mut a, path) = synthetic();
        control(&mut a, 'k');
        a.config.yubikey.backup_serials = vec![456, 789];
        a.test_devices = vec![(456, 1, 2), (789, 1, 3)];
        for code in [KeyCode::Char('r'), KeyCode::Enter] {
            key(&mut a, code);
            let end = Instant::now() + Duration::from_secs(5);
            while a.hardware_attempt.is_some() {
                assert!(Instant::now() < end);
                crate::input::login::poll_hardware(&mut a);
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(a.kdbx.is_none() && a.hardware_auto_started);
            if code != KeyCode::Enter {
                assert_eq!(a.key_choices, [456, 789]);
                a.test_devices = vec![(123, 1, 1), (789, 1, 3)];
            }
        }
        assert!(a.key_choices.is_empty());
        login_test(&mut a);
        assert_eq!(a.tabs[0].serial, Some(123));
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn backup_cancel_and_stale_device_cannot_publish() {
        let _guard = crate::worker::TEST_SERIAL.lock().unwrap();
        let (mut a, path) = synthetic();
        control(&mut a, 'k');
        a.config.yubikey.serial = Some(456);
        a.config.yubikey.backup_serials = vec![123];
        login_test(&mut a);
        let before = std::fs::read(&path).unwrap();
        create_test(&mut a);
        for t in a.save_threads.drain(..) {
            t.join().unwrap();
        }
        key(&mut a, KeyCode::Esc);
        wait_save(&mut a);
        assert!(a.unsaved_changes);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        key(&mut a, KeyCode::Char('r'));
        for t in a.save_threads.drain(..) {
            t.join().unwrap();
        }
        a.tabs[0].serial = Some(456);
        wait_save(&mut a);
        assert!(a.save.failed.as_deref().unwrap().contains("Stale"));
        assert_eq!(std::fs::read(&path).unwrap(), before);
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn explicit_backup_selection_no_fallback_after_bad_secret() {
        let _guard = crate::worker::TEST_SERIAL.lock().unwrap();
        let (mut a, path) = synthetic();
        control(&mut a, 'k');
        a.config.yubikey.backup_serials = vec![456, 789];
        a.test_devices = vec![(789, 1, 3), (456, 1, 2), (999, 1, 4)];
        let attempt = |a: &mut App, keycode| {
            key(a, keycode);
            let end = Instant::now() + Duration::from_secs(8);
            while a.hardware_attempt.is_some() {
                assert!(Instant::now() < end);
                crate::input::login::poll_hardware(a);
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        attempt(&mut a, KeyCode::Char('r'));
        assert_eq!(a.key_choices, [456, 789]);
        key(&mut a, KeyCode::Down);
        assert!(rendered(&mut a).contains("Backup 789"));
        a.hardware_test_script = Some(Box::leak(
            SCRIPT
                .replace("==123", "==789")
                .replace("01020304", "00000000")
                .into_boxed_str(),
        ));
        attempt(&mut a, KeyCode::Enter);
        assert!(a.login_error.as_deref().unwrap().contains("Backup 789"));
        assert!(a.key_choices.is_empty() && a.hardware_attempt.is_none() && a.kdbx.is_none());
        attempt(&mut a, KeyCode::Char('r'));
        a.hardware_test_script = Some(Box::leak(SCRIPT.replace("==123", "==456").into_boxed_str()));
        attempt(&mut a, KeyCode::Enter);
        assert_eq!(a.tabs[0].serial, Some(456));
        control(&mut a, 'k');
        a.test_devices = vec![(999, 1, 4)];
        attempt(&mut a, KeyCode::Char('r'));
        assert!(a.kdbx.is_none() && a.login_error.as_deref().unwrap().contains("authorized"));
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn backup_failure_cancellation_and_hardware_recovery() {
        let _guard = crate::worker::TEST_SERIAL.lock().unwrap();
        let (mut a, path) = synthetic_version(0);
        let original = std::fs::read(&path).unwrap();
        let dir = path.canonicalize().unwrap().with_extension("recovery");
        a.config.backup_directory = Some(path.canonicalize().unwrap().display().to_string());
        create_test(&mut a);
        wait_save(&mut a);
        assert!(a.save.failed.as_deref().unwrap().contains("backup failed"));
        assert_eq!(std::fs::read(&path).unwrap(), original);
        a.config.backup_directory = Some(dir.display().to_string());
        a.config.backup_keep = Some(1);
        key(&mut a, KeyCode::Char('r'));
        for t in a.save_threads.drain(..) {
            t.join().unwrap();
        }
        let vault = std::fs::read_dir(&dir)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(std::fs::read_dir(&vault).unwrap().count(), 1);
        key(&mut a, KeyCode::Esc);
        wait_save(&mut a);
        assert!(a.unsaved_changes);
        assert_eq!(std::fs::read(&path).unwrap(), original);
        key(&mut a, KeyCode::Char('r'));
        wait_save(&mut a);
        assert!(!a.unsaved_changes);
        for t in a.save_threads.drain(..) {
            t.join().unwrap();
        }
        let files: Vec<_> = std::fs::read_dir(vault).unwrap().collect();
        assert_eq!(files.len(), 1);
        let backup = files[0].as_ref().unwrap().path();
        assert_eq!(std::fs::read(&backup).unwrap(), original);
        control(&mut a, 'k');
        a.config.default_database = Some(backup);
        login_test(&mut a);
        assert_eq!(a.entries.len(), 1);
        assert_eq!(a.entries[0].name, "z");
        std::fs::remove_dir_all(dir).unwrap();
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn session_consent_expires_on_lock() {
        let _guard = crate::worker::TEST_SERIAL.lock().unwrap();
        let (mut a, path) = synthetic();
        control(&mut a, 'a');
        key(&mut a, KeyCode::Esc);
        assert!(!a.tabs[0].draft_session);
        control(&mut a, 'a');
        control(&mut a, 't');
        assert!(a.tabs[0].draft_session && a.save.consent);
        key(&mut a, KeyCode::Enter);
        key(&mut a, KeyCode::Char('b'));
        key(&mut a, KeyCode::Enter);
        key(&mut a, KeyCode::Esc);
        key(&mut a, KeyCode::Char('y'));
        wait_save(&mut a);
        assert!(!a.unsaved_changes);
        control(&mut a, 'a');
        assert!(matches!(a.screen, Screen::Edit) && a.save.consent);
        control(&mut a, 'k');
        login_test(&mut a);
        control(&mut a, 'a');
        assert!(rendered(&mut a).contains("Before editing") && !a.tabs[0].draft_session);
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn disconnect_before_and_after_commit_and_on_retry() {
        let _guard = crate::worker::TEST_SERIAL.lock().unwrap();
        let (mut a, path) = synthetic();
        let before = std::fs::read(&path).unwrap();
        for stage in 0..10 {
            match stage {
                0 => (),
                1 => key(&mut a, KeyCode::Char('z')),
                2 => key(&mut a, KeyCode::Enter),
                3 => {
                    control(&mut a, 'a');
                    control(&mut a, 'y');
                }
                4 => {
                    a.hardware_test_script = Some("import time;time.sleep(5)");
                    create_test(&mut a);
                    std::thread::sleep(Duration::from_millis(100));
                }
                5 => {
                    a.disconnect_at_validation = true;
                    create_test(&mut a);
                    wait_save(&mut a);
                    a.disconnect_at_validation = false;
                }
                6 | 7 => {
                    create_test(&mut a);
                    key(&mut a, KeyCode::Esc);
                    if stage == 7 {
                        wait_save(&mut a);
                        key(&mut a, KeyCode::Char('r'));
                    }
                }
                8 => {
                    create_test(&mut a);
                    for t in a.save_threads.drain(..) {
                        t.join().unwrap();
                    }
                }
                _ => {
                    create_test(&mut a);
                    wait_save(&mut a);
                    assert!(!a.unsaved_changes);
                }
            }
            if stage != 5 {
                crate::presence::remove(&a.presence);
            }
            crate::saving::poll(&mut a);
            assert!(
                a.kdbx.is_none()
                    && a.query.is_empty()
                    && a.entries.is_empty()
                    && a.tabs.is_empty()
                    && a.index_state.selected().is_none()
                    && a.edit_entry.is_none()
                    && a.hardware_auto_started
            );
            for t in a.save_threads.drain(..) {
                t.join().unwrap();
            }
            assert_eq!(std::fs::read(&path).unwrap() == before, stage != 9);
            a.hardware_test_script = Some(SCRIPT);
            login_test(&mut a);
            assert_eq!(a.entries.len(), if stage == 9 { 2 } else { 1 });
        }
        control(&mut a, 'k');
        a.hardware_test_script = Some("import time;time.sleep(5)");
        key(&mut a, KeyCode::Char('r'));
        let until = Instant::now() + Duration::from_secs(2);
        while a.presence.get().is_none() {
            assert!(Instant::now() < until);
            std::thread::sleep(Duration::from_millis(5));
        }
        crate::presence::remove(&a.presence);
        while a.hardware_attempt.is_some() {
            assert!(Instant::now() < until);
            crate::input::login::poll_hardware(&mut a);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(a.screen, Screen::Login) && a.kdbx.is_none());
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn lock_in_flight_and_after_failure() {
        let _guard = crate::worker::TEST_SERIAL.lock().unwrap();
        let (mut a, path) = synthetic();
        let bytes = std::fs::read(&path).unwrap();
        for n in 0..4 {
            a.hardware_test_script = Some(if n < 2 {
                "import time;time.sleep(5)"
            } else {
                "print('bad')"
            });
            create_test(&mut a);
            if n >= 2 {
                wait_save(&mut a);
                assert!(a.unsaved_changes)
            } else {
                std::thread::sleep(Duration::from_millis(100));
            }
            if n % 2 == 0 {
                control(&mut a, 'k')
            } else {
                a.last_activity = Instant::now() - a.config.auto_lock;
                maybe_auto_lock(&mut a)
            }
            assert!(a.kdbx.is_none() && a.entries.is_empty() && matches!(a.screen, Screen::Login));
            assert!(crate::worker::wait_until_idle(Duration::from_secs(2)));
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
            a.hardware_test_script = Some(SCRIPT);
            login_test(&mut a);
            assert_eq!(a.entries.len(), 1);
        }
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn supervised_import_archive_and_conflict() {
        check_supervised_import_archive_and_conflict(1);
    }
    #[test]
    fn kdbx40_supervised_import_archive_and_conflict() {
        check_supervised_import_archive_and_conflict(0);
    }
    fn check_supervised_import_archive_and_conflict(minor: u16) {
        let _guard = crate::worker::TEST_SERIAL.lock().unwrap();
        let (mut a, path) = synthetic_version(minor);
        let csv = path.with_extension("csv");
        std::fs::write(&csv,"title,username,password,url,notes\nabc,sample,synthetic,https://example.invalid,sample-note\n").unwrap();
        control(&mut a, 's');
        a.settings_state
            .select(Some(crate::input::settings::IMPORT_ROW));
        key(&mut a, KeyCode::Enter);
        control(&mut a, 'y');
        assert!(a.importing_database);
        a.import_path_buffer = csv.to_string_lossy().into_owned();
        key(&mut a, KeyCode::Enter);
        wait_save(&mut a);
        assert!(!a.unsaved_changes, "{:?}", a.save.failed);
        control(&mut a, 'k');
        assert_eq!(
            &std::fs::read(&path).unwrap()[8..12],
            &[minor as u8, 0, 4, 0]
        );
        login_test(&mut a);
        assert!(a.entries.iter().any(|e| e.name == "abc"
            && e.user == "sample"
            && e.password == "synthetic"
            && e.notes == "sample-note"));
        select_title(&mut a, "abc");
        control(&mut a, 'h');
        control(&mut a, 'y');
        wait_save(&mut a);
        assert!(!a.unsaved_changes);
        control(&mut a, 'k');
        assert_eq!(
            &std::fs::read(&path).unwrap()[8..12],
            &[minor as u8, 0, 4, 0]
        );
        login_test(&mut a);
        assert!(a.entries.iter().any(|e| e.archived && e.name == "abc"));
        std::fs::write(&path, b"external").unwrap();
        create_test(&mut a);
        wait_save(&mut a);
        assert!(a.unsaved_changes && rendered(&mut a).contains("outside Jaiba"));
        assert_eq!(std::fs::read(&path).unwrap(), b"external");
        control(&mut a, 'k');
        assert!(a.entries.is_empty());
        std::fs::remove_file(csv).unwrap();
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    #[cfg(unix)]
    fn password_keyfile_failure_retry_and_lock() {
        use std::os::unix::fs::PermissionsExt;
        let mut a = app();
        let path =
            std::env::temp_dir().join(format!("jaiba-{}.kdbx", crate::saving::nonce().unwrap()));
        let keyfile = path.with_extension("key");
        std::fs::write(&keyfile, b"disposable test key").unwrap();
        crate::db::create_database(&path, "test", Some(&keyfile)).unwrap();
        a.config.authentication.method = crate::config::AuthenticationMethod::Password;
        a.config.default_database = Some(path.clone());
        a.config.keyfile = Some(keyfile.clone());
        a.password = "test".into();
        key(&mut a, KeyCode::Enter);
        let file = std::fs::File::open(&path).unwrap();
        use std::os::fd::AsRawFd;
        // SAFETY: this test holds the descriptor open through the save attempt.
        assert_eq!(
            unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        create_test(&mut a);
        wait_save(&mut a);
        assert!(a.unsaved_changes);
        drop(file);
        key(&mut a, KeyCode::Char('r'));
        wait_save(&mut a);
        assert!(!a.unsaved_changes);
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        control(&mut a, 'k');
        assert!(a.kdbx.is_none());
        assert!(crate::db::unlock_database(&path, "test", None).is_err());
        assert_eq!(
            crate::db::unlock_database(&path, "test", Some(&keyfile))
                .unwrap()
                .2
                .len(),
            1
        );
        std::fs::remove_file(path).unwrap();
        std::fs::remove_file(keyfile).unwrap();
    }
    #[test]
    fn incompatible_format_rejects_edit_before_draft() {
        let _guard = crate::worker::TEST_SERIAL.lock().unwrap();
        let (mut a, path) = synthetic();
        a.kdbx.as_mut().unwrap().config.version = keepass::config::DatabaseVersion::KDB4(2);
        control(&mut a, 'a');
        assert!(matches!(a.screen, Screen::Index) && !crate::saving::modal(&a));
        assert!(a.status.as_deref().unwrap().contains("4.1"));
        std::fs::remove_file(path).unwrap();
    }
    fn app() -> App {
        let mut config = Config::default();
        config.authentication.method = crate::config::AuthenticationMethod::Yubikey;
        config.default_database = Some(PathBuf::from("/tmp/jaiba-synthetic-lifecycle.kdbx"));
        make_app(config, None, false, Theme::default(), true, None)
    }

    fn configured_vault(
        name: &str,
        method: crate::config::AuthenticationMethod,
        slot: Option<u8>,
        serial: Option<u32>,
    ) -> crate::config::VaultConfig {
        crate::config::VaultConfig {
            name: name.into(),
            path: format!("/tmp/{name}.kdbx"),
            keyfile: None,
            authentication: Some(method),
            yubikey_slot: slot,
            yubikey_serial: serial,
            yubikey_backup_serials: None,
            yubikey_touch_timeout_seconds: None,
            lock_on_disconnect: None,
            auto_backup: None,
            backup_keep: None,
            backup_directory: None,
        }
    }

    fn select_next_vault(app: &mut App) {
        handle_event(
            app,
            Event::Key(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL)),
        );
        assert_eq!(app.vault_picker, Some(app.selected_vault));
        for code in [KeyCode::Down, KeyCode::Enter] {
            handle_event(app, Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
        }
    }

    #[test]
    fn picker_cancel_and_reselect_keep_session_and_lock_closes_picker() {
        use crate::config::AuthenticationMethod::Password;
        let mut app = app();
        app.config.vaults = vec![
            configured_vault("first", Password, None, None),
            configured_vault("other", Password, None, None),
        ];
        app.add_tab(
            PathBuf::from("/tmp/first.kdbx"),
            None,
            Database::new(),
            DatabaseKey::new(),
            Vec::new(),
        );
        app.screen = Screen::Index;
        let open = Event::Key(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL));
        let press = |code| Event::Key(KeyEvent::new(code, KeyModifiers::NONE));
        handle_event(&mut app, open.clone());
        handle_event(&mut app, press(KeyCode::Up));
        assert_eq!(app.vault_picker, Some(1));
        for (code, expected) in [
            (KeyCode::Home, 0),
            (KeyCode::End, 1),
            (KeyCode::Char('k'), 0),
            (KeyCode::Char('j'), 1),
        ] {
            handle_event(&mut app, press(code));
            assert_eq!(app.vault_picker, Some(expected));
        }
        handle_event(&mut app, press(KeyCode::Esc));
        assert!(app.vault_picker.is_none());
        handle_event(&mut app, open.clone());
        handle_event(&mut app, press(KeyCode::Enter));
        assert!(app.vault_picker.is_none());
        assert_eq!(app.selected_vault, 0);
        assert!(matches!(app.screen, Screen::Index) && app.kdbx.is_some());
        handle_event(&mut app, open);
        handle_event(
            &mut app,
            Event::Key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL)),
        );
        assert!(app.vault_picker.is_none() && app.kdbx.is_none());
        assert!(matches!(app.screen, Screen::Login));
    }

    #[test]
    fn picker_respects_timeout_disconnect_and_pending_save() {
        use crate::config::AuthenticationMethod::{Password, Yubikey};
        let _guard = crate::worker::TEST_SERIAL.lock().unwrap();
        for scenario in 0..3 {
            let (mut a, path) = synthetic();
            let before = std::fs::read(&path).unwrap();
            a.config.vaults = vec![
                configured_vault("active", Yubikey, Some(2), None),
                configured_vault("other", Password, None, None),
            ];
            if scenario == 2 {
                a.hardware_test_script = Some("import time;time.sleep(5)");
                create_test(&mut a);
                assert!(crate::saving::modal(&a));
            }
            control(&mut a, 'v');
            if scenario == 2 {
                assert!(a.vault_picker.is_none() && crate::saving::modal(&a));
            } else {
                assert_eq!(a.vault_picker, Some(0));
                key(&mut a, KeyCode::Down);
                assert_eq!(a.vault_picker, Some(1));
            }
            if scenario == 0 {
                a.last_activity = Instant::now() - a.config.auto_lock - Duration::from_secs(1);
                maybe_auto_lock(&mut a);
            } else {
                crate::presence::remove(&a.presence);
                key(&mut a, KeyCode::Enter);
            }
            assert!(
                a.vault_picker.is_none() && a.kdbx.is_none() && matches!(a.screen, Screen::Login)
            );
            assert_eq!(a.selected_vault, 0);
            for t in a.save_threads.drain(..) {
                t.join().unwrap();
            }
            assert_eq!(before, std::fs::read(&path).unwrap());
            std::fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn vault_switches_invalidate_stale_results_and_isolate_authentication() {
        use crate::config::AuthenticationMethod::{Password, Yubikey};
        let mut app = app();
        app.config.vaults = vec![
            configured_vault("pw", Password, None, None),
            configured_vault("one", Yubikey, Some(1), Some(111)),
            configured_vault("two", Yubikey, Some(2), Some(222)),
        ];
        app.config.select_configured_vault(0).unwrap();
        app.add_tab(
            PathBuf::from("/tmp/pw.kdbx"),
            None,
            Database::new(),
            DatabaseKey::new(),
            Vec::new(),
        );
        app.screen = Screen::Index;
        select_next_vault(&mut app);
        assert!(matches!(app.screen, Screen::Login));
        assert_eq!(app.config.authentication.method, Yubikey);
        assert_eq!(
            (app.config.yubikey.slot, app.config.yubikey.serial),
            (1, Some(111))
        );
        let stale =
            crate::input::login::inject_attempt(&mut app, Instant::now() + Duration::from_secs(5));
        select_next_vault(&mut app);
        assert_eq!(
            (app.config.yubikey.slot, app.config.yubikey.serial),
            (2, Some(222))
        );
        stale.send(response()).unwrap();
        crate::input::login::poll_hardware(&mut app);
        assert!(matches!(app.screen, Screen::Login) && app.entries.is_empty());
        select_next_vault(&mut app);
        assert_eq!(app.config.authentication.method, Password);
        assert_eq!(
            app.config.default_database,
            Some(PathBuf::from("/tmp/pw.kdbx"))
        );
        app.add_tab(
            PathBuf::from("/tmp/pw.kdbx"),
            None,
            Database::new(),
            DatabaseKey::new(),
            Vec::new(),
        );
        app.screen = Screen::Index;
        app.unsaved_changes = true;
        handle_event(
            &mut app,
            Event::Key(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL)),
        );
        assert!(app.vault_picker.is_none());
        assert!(matches!(app.screen, Screen::Index));
        assert_eq!(app.config.authentication.method, Password);
    }

    #[test]
    fn failed_password_save_blocks_vault_switch_and_retains_changes() {
        use crate::config::AuthenticationMethod::{Password, Yubikey};
        let mut app = app();
        app.config.vaults = vec![
            configured_vault("pw", Password, None, None),
            configured_vault("yk", Yubikey, Some(2), None),
        ];
        app.config.select_configured_vault(0).unwrap();
        let missing = std::env::temp_dir()
            .join(format!("jaiba-no-parent-{}", std::process::id()))
            .join("test.kdbx");
        assert!(!missing.parent().unwrap().exists());
        app.add_tab(
            missing,
            None,
            Database::new(),
            DatabaseKey::new().with_password("synthetic"),
            vec![Entry {
                name: "pending-entry".into(),
                ..Entry::default()
            }],
        );
        app.screen = Screen::Index;
        crate::input::edit::persist_entry(&mut app, 0);
        assert!(app.unsaved_changes);
        handle_event(
            &mut app,
            Event::Key(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::CONTROL)),
        );
        assert!(app.vault_picker.is_none());
        assert!(matches!(app.screen, Screen::Index));
        assert_eq!(app.config.authentication.method, Password);
        assert_eq!(app.entries[0].name, "pending-entry");
        for key in [
            KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL),
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
        ] {
            handle_event(&mut app, Event::Key(key));
            assert!(matches!(app.screen, Screen::Index) && !app.should_quit);
        }
        app.last_activity = Instant::now() - app.config.auto_lock - Duration::from_secs(1);
        maybe_auto_lock(&mut app);
        assert!(matches!(app.screen, Screen::Login));
        assert!(app.kdbx.is_none() && app.entries.is_empty());
    }

    #[test]
    fn ctrl_k_does_not_discard_unsaved_password_entry_edits() {
        let mut app = app();
        app.config.authentication.method = crate::config::AuthenticationMethod::Password;
        app.add_tab(
            PathBuf::from("/tmp/synthetic.kdbx"),
            None,
            Database::new(),
            DatabaseKey::new(),
            vec![Entry {
                name: "original".into(),
                ..Entry::default()
            }],
        );
        app.screen = Screen::Index;
        handle_event(
            &mut app,
            Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        );
        app.edit_entry.as_mut().unwrap().name = "unsaved".into();
        handle_event(
            &mut app,
            Event::Key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL)),
        );
        assert!(matches!(app.screen, Screen::Edit));
        assert_eq!(app.edit_entry.as_ref().unwrap().name, "unsaved");
        assert!(
            app.status
                .as_deref()
                .unwrap_or_default()
                .contains("unsaved")
        );
    }

    #[test]
    fn ctrl_k_clears_active_search_and_locked_entries() {
        let mut app = app();
        app.add_tab(
            PathBuf::from("/tmp/synthetic.kdbx"),
            None,
            Database::new(),
            DatabaseKey::new(),
            vec![Entry {
                name: "synthetic-entry".into(),
                ..Entry::default()
            }],
        );
        app.screen = Screen::Index;
        app.max_len = 40;
        for ch in "synthetic".chars() {
            handle_event(
                &mut app,
                Event::Key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE)),
            );
        }
        assert_eq!(app.query, "synthetic");
        handle_event(
            &mut app,
            Event::Key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL)),
        );
        assert!(matches!(app.screen, Screen::Login));
        assert!(app.query.is_empty() && app.entries.is_empty() && app.filtered.is_empty());
    }

    #[test]
    fn password_and_yubikey_vaults_switch_with_real_synthetic_kdbx() {
        use crate::config::AuthenticationMethod::{Password, Yubikey};
        use keepass::ChallengeResponseKey;
        use std::{fs, io::Write};
        let _serial = crate::worker::TEST_SERIAL.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("jaiba-mixed-vaults-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let password_path = dir.join("password.kdbx");
        let hardware_path = dir.join("hardware.kdbx");
        let password_key = DatabaseKey::new().with_password("synthetic-password");
        let hardware_key = DatabaseKey::new().with_challenge_response_key(
            ChallengeResponseKey::LocalChallenge("0102030405060708090a0b0c0d0e0f1011121314".into()),
        );
        let mut password_bytes = Vec::new();
        let mut hardware_bytes = Vec::new();
        Database::new()
            .save(&mut password_bytes, password_key)
            .unwrap();
        Database::new()
            .save(&mut hardware_bytes, hardware_key)
            .unwrap();
        for (path, bytes) in [
            (&password_path, &password_bytes),
            (&hardware_path, &hardware_bytes),
        ] {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(path)
                .unwrap();
            file.write_all(bytes).unwrap();
        }
        let mut app = app();
        let mut password = configured_vault("pw", Password, None, None);
        password.path = password_path.display().to_string();
        let mut hardware = configured_vault("yk", Yubikey, Some(1), Some(123));
        hardware.path = hardware_path.display().to_string();
        app.config.vaults = vec![password, hardware];
        app.config.select_configured_vault(0).unwrap();
        app.password = "synthetic-password".into();
        crate::input::login::handle_login_input(&mut app, KeyCode::Enter);
        assert!(matches!(app.screen, Screen::Index));
        select_next_vault(&mut app);
        assert!(matches!(app.screen, Screen::Login));
        assert_eq!(
            (app.config.yubikey.slot, app.config.yubikey.serial),
            (1, Some(123))
        );
        app.hardware_test_script = Some(
            "import sys,hmac,hashlib\nr=sys.stdin.buffer.read()\nassert r[8:11]==bytes([1,1,1])\nc=r[16:]\nsys.stdout.buffer.write(r[:8]+b'\\x00'+hmac.new(bytes.fromhex('0102030405060708090a0b0c0d0e0f1011121314'),c,hashlib.sha1).digest())",
        );
        crate::input::login::start_hardware(&mut app);
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.hardware_attempt.is_some() && Instant::now() < deadline {
            crate::input::login::poll_hardware(&mut app);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(app.screen, Screen::Index));
        select_next_vault(&mut app);
        assert_eq!(app.config.authentication.method, Password);
        app.password = "synthetic-password".into();
        crate::input::login::handle_login_input(&mut app, KeyCode::Enter);
        assert!(matches!(app.screen, Screen::Index));
        assert_eq!(fs::read(&password_path).unwrap(), password_bytes);
        assert_eq!(fs::read(&hardware_path).unwrap(), hardware_bytes);
        app.entries.push(Entry {
            name: "password-write-check".into(),
            ..Entry::default()
        });
        let index = app.entries.len() - 1;
        app.save.consent = true;
        crate::input::edit::persist_entry(&mut app, index);
        wait_save(&mut app);
        assert_eq!(app.status.as_deref(), Some("Saved"));
        let (_, _, saved) =
            crate::db::unlock_database(&password_path, "synthetic-password", None).unwrap();
        assert!(
            saved
                .iter()
                .any(|entry| entry.name == "password-write-check")
        );
        assert_eq!(fs::read(&hardware_path).unwrap(), hardware_bytes);
        fs::remove_dir_all(dir).unwrap();
    }

    fn response() -> anyhow::Result<(Database, DatabaseKey, Vec<Entry>)> {
        Ok((
            Database::new(),
            DatabaseKey::new(),
            vec![Entry {
                name: "synthetic-entry".into(),
                ..Entry::default()
            }],
        ))
    }

    fn rendered(app: &mut App) -> String {
        let mut terminal = Terminal::new(TestBackend::new(120, 35)).unwrap();
        terminal.draw(|frame| draw_screen(frame, app)).unwrap();
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect()
    }

    #[test]
    fn authentication_render_lock_and_read_only_events() {
        let mut app = app();
        let mut screen = Terminal::new(TestBackend::new(120, 35)).unwrap();
        let initial = rendered(&mut app);
        assert!(initial.contains("YubiKey"));
        assert!(!initial.contains("Master password"));
        let sender =
            crate::input::login::inject_attempt(&mut app, Instant::now() + Duration::from_secs(5));
        sender.send(response()).unwrap();
        crate::input::login::poll_hardware(&mut app);
        assert!(matches!(app.screen, Screen::Index));
        assert!(rendered(&mut app).contains("synthetic-entry"));
        let release = KeyEvent::new_with_kind(
            KeyCode::Char('k'),
            KeyModifiers::CONTROL,
            crossterm::event::KeyEventKind::Release,
        );
        handle_event(&mut app, Event::Key(release));
        assert!(matches!(app.screen, Screen::Index));
        screen.draw(|frame| draw_screen(frame, &mut app)).unwrap();
        for key in ['a', 's', 'h', 'o', 'w'] {
            handle_event(
                &mut app,
                Event::Key(KeyEvent::new(KeyCode::Char(key), KeyModifiers::CONTROL)),
            );
            assert!(matches!(app.screen, Screen::Index));
        }
        crate::input::command::handle_shortcut(&mut app, 'a');
        assert!(matches!(app.screen, Screen::Index));
        app.screen = Screen::Settings;
        handle_event(
            &mut app,
            Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        );
        assert!(matches!(app.screen, Screen::Index));
        app.screen = Screen::Edit;
        handle_event(
            &mut app,
            Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        );
        assert!(matches!(app.screen, Screen::Edit));
        handle_event(
            &mut app,
            Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
        );
        assert!(matches!(app.screen, Screen::Index));
        handle_event(
            &mut app,
            Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        );
        assert!(matches!(app.screen, Screen::Edit));
        handle_event(
            &mut app,
            Event::Key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE)),
        );
        handle_event(
            &mut app,
            Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        );
        assert!(matches!(app.screen, Screen::Edit) && !app.confirm_delete && !app.editing_field);
        handle_event(
            &mut app,
            Event::Key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL)),
        );
        assert!(matches!(app.screen, Screen::Login));
        assert!(
            app.kdbx.is_none()
                && app.db_key.is_none()
                && app.entries.is_empty()
                && app.filtered.is_empty()
                && app.tabs.is_empty()
        );
        assert!(!rendered(&mut app).contains("synthetic-entry"));
        screen.draw(|frame| draw_screen(frame, &mut app)).unwrap();
        let after_lock: String = screen
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(!after_lock.contains("synthetic-entry"));
        let next =
            crate::input::login::inject_attempt(&mut app, Instant::now() + Duration::from_secs(5));
        next.send(response()).unwrap();
        crate::input::login::poll_hardware(&mut app);
        assert!(matches!(app.screen, Screen::Index));
    }

    #[test]
    fn late_success_is_rejected_after_cancel_lock_and_timeout() {
        let mut app = app();
        let old =
            crate::input::login::inject_attempt(&mut app, Instant::now() + Duration::from_secs(5));
        handle_event(
            &mut app,
            Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
        );
        old.send(response()).unwrap();
        crate::input::login::poll_hardware(&mut app);
        assert!(matches!(app.screen, Screen::Login) && app.entries.is_empty());
        let expired = crate::input::login::inject_attempt(
            &mut app,
            Instant::now() - Duration::from_millis(1),
        );
        expired.send(response()).unwrap();
        crate::input::login::poll_hardware(&mut app);
        assert!(matches!(app.screen, Screen::Login) && app.entries.is_empty());
        let stale =
            crate::input::login::inject_attempt(&mut app, Instant::now() + Duration::from_secs(5));
        lock_app(&mut app);
        stale.send(response()).unwrap();
        crate::input::login::poll_hardware(&mut app);
        assert!(matches!(app.screen, Screen::Login) && app.entries.is_empty());
        let current =
            crate::input::login::inject_attempt(&mut app, Instant::now() + Duration::from_secs(5));
        current.send(response()).unwrap();
        crate::input::login::poll_hardware(&mut app);
        assert!(matches!(app.screen, Screen::Index));
    }

    #[test]
    fn older_result_cannot_replace_or_cancel_newer_attempt() {
        let mut app = app();
        let old =
            crate::input::login::inject_attempt(&mut app, Instant::now() + Duration::from_secs(5));
        let current =
            crate::input::login::inject_attempt(&mut app, Instant::now() + Duration::from_secs(5));
        assert!(old.send(response()).is_err());
        crate::input::login::poll_hardware(&mut app);
        assert!(app.hardware_attempt.is_some());
        current.send(response()).unwrap();
        crate::input::login::poll_hardware(&mut app);
        assert!(matches!(app.screen, Screen::Index));
    }

    #[test]
    fn inactivity_lock_clears_state_and_input_resets_activity() {
        let mut app = app();
        let sender =
            crate::input::login::inject_attempt(&mut app, Instant::now() + Duration::from_secs(5));
        sender.send(response()).unwrap();
        crate::input::login::poll_hardware(&mut app);
        app.config.auto_lock = Duration::from_secs(10);
        app.last_activity = Instant::now() - Duration::from_secs(11);
        let activity = app.last_activity;
        let _ = rendered(&mut app);
        crate::input::login::poll_hardware(&mut app);
        assert_eq!(activity, app.last_activity);
        handle_event(
            &mut app,
            Event::Key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE)),
        );
        maybe_auto_lock(&mut app);
        assert!(matches!(app.screen, Screen::Index));
        app.last_activity = Instant::now() - Duration::from_secs(11);
        let late =
            crate::input::login::inject_attempt(&mut app, Instant::now() + Duration::from_secs(5));
        maybe_auto_lock(&mut app);
        assert!(
            matches!(app.screen, Screen::Login) && app.entries.is_empty() && app.kdbx.is_none()
        );
        late.send(response()).unwrap();
        crate::input::login::poll_hardware(&mut app);
        assert!(matches!(app.screen, Screen::Login) && app.entries.is_empty());
    }

    #[test]
    fn read_only_events_leave_synthetic_kdbx_bytes_unchanged() {
        use std::fs;
        let path = std::env::temp_dir().join(format!("jaiba-readonly-{}.kdbx", std::process::id()));
        let key = DatabaseKey::new().with_password("synthetic-test-password");
        let db = Database::new();
        let mut bytes = Vec::new();
        db.save(&mut bytes, key.clone()).unwrap();
        use std::io::Write;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        file.write_all(&bytes).unwrap();
        drop(file);
        let mut app = app();
        app.config.default_database = Some(path.clone());
        let sender =
            crate::input::login::inject_attempt(&mut app, Instant::now() + Duration::from_secs(5));
        sender
            .send(Ok((
                db,
                key,
                vec![Entry {
                    name: "synthetic-entry".into(),
                    ..Entry::default()
                }],
            )))
            .unwrap();
        crate::input::login::poll_hardware(&mut app);
        for key in ['a', 's', 'h', 'o', 'w'] {
            handle_event(
                &mut app,
                Event::Key(KeyEvent::new(KeyCode::Char(key), KeyModifiers::CONTROL)),
            );
        }
        handle_event(
            &mut app,
            Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        );
        handle_event(
            &mut app,
            Event::Key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL)),
        );
        assert_eq!(fs::read(&path).unwrap(), bytes);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn application_unlocks_synthetic_kdbx_through_supervised_provider_twice() {
        use keepass::ChallengeResponseKey;
        use std::{fs, io::Write};
        let _serial = crate::worker::TEST_SERIAL.lock().unwrap();
        let path = std::env::temp_dir().join(format!("jaiba-e2e-{}.kdbx", std::process::id()));
        let key = DatabaseKey::new().with_challenge_response_key(
            ChallengeResponseKey::LocalChallenge("0102030405060708090a0b0c0d0e0f1011121314".into()),
        );
        let mut db = Database::new();
        db.root_mut()
            .add_entry()
            .set_unprotected(keepass::db::fields::TITLE, "synthetic-entry");
        let mut bytes = Vec::new();
        db.save(&mut bytes, key).unwrap();
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        file.write_all(&bytes).unwrap();
        drop(file);
        let mut app = app();
        app.config.default_database = Some(path.clone());
        const GOOD: &str = "import sys,hmac,hashlib\nr=sys.stdin.buffer.read()\nassert r[8:11]==bytes([1,1,2]) and int.from_bytes(r[11:15],'big')==123\nc=r[16:]\nsys.stdout.buffer.write(r[:8]+b'\\x00'+hmac.new(bytes.fromhex('0102030405060708090a0b0c0d0e0f1011121314'),c,hashlib.sha1).digest())";
        app.hardware_test_script = Some(GOOD);
        for iteration in 0..2 {
            crate::input::login::start_hardware(&mut app);
            let deadline = Instant::now() + Duration::from_secs(5);
            while app.hardware_attempt.is_some() && Instant::now() < deadline {
                crate::input::login::poll_hardware(&mut app);
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(
                matches!(app.screen, Screen::Index),
                "unlock {iteration} failed"
            );
            assert!(
                app.entries
                    .iter()
                    .any(|entry| entry.name == "synthetic-entry")
            );
            handle_event(
                &mut app,
                Event::Key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL)),
            );
            assert!(matches!(app.screen, Screen::Login) && app.entries.is_empty());
        }
        app.hardware_test_script = Some(
            "import sys,time\nr=sys.stdin.buffer.read()\ntime.sleep(3)\nsys.stdout.buffer.write(r[:8]+b'\\x00'+bytes(20))",
        );
        crate::input::login::start_hardware(&mut app);
        std::thread::sleep(Duration::from_millis(100));
        handle_event(
            &mut app,
            Event::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.hardware_attempt.is_some() && Instant::now() < deadline {
            crate::input::login::poll_hardware(&mut app);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(app.hardware_attempt.is_none() && matches!(app.screen, Screen::Login));
        app.hardware_test_script = Some(GOOD);
        handle_event(
            &mut app,
            Event::Key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE)),
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.hardware_attempt.is_some() && Instant::now() < deadline {
            crate::input::login::poll_hardware(&mut app);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(app.screen, Screen::Index));
        assert_eq!(fs::read(&path).unwrap(), bytes);
        fs::remove_file(path).unwrap();
    }
}
