/*!
Interactive terminal UI for viewing and applying migrations
*/
use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use migrant_lib::{Config, Direction, FileMigration, MigrationStatus, Migrator};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::{DefaultTerminal, Frame};

use crate::status::StatusRow;

/// How long a run waits for another one's lock. The interface is frozen
/// meanwhile.
const LOCK_TIMEOUT: Duration = Duration::from_secs(5);

/// Terminal width from which the detail pane is beside the list, not below it
const WIDE: u16 = 110;

const HELP: &str = "u: apply next  d: revert last  a: apply all  D: revert all  \
                    t: apply or revert to selected  r: refresh  PgUp/PgDn: scroll  q: quit";

pub fn run(config: &Config) -> super::Result<()> {
    use std::io::IsTerminal;
    if !std::io::stdout().is_terminal() {
        return Err("`migrant tui` requires an interactive terminal".into());
    }
    let mut app = App::new(config)?;
    // The logger would write over the interface.
    log::set_max_level(log::LevelFilter::Off);
    let previous_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic_info| {
        ratatui::restore();
        previous_hook(panic_info);
    }));
    let mut terminal = ratatui::init();
    let res = app.run(&mut terminal);
    ratatui::restore();
    res
}

/// A run to make
#[derive(Debug, Clone)]
struct Job {
    direction: Direction,
    extent: Extent,
    /// The migrations that it was confirmed to run
    confirmed: Option<Vec<String>>,
}

impl Job {
    fn new(direction: Direction, extent: Extent) -> Self {
        Self {
            direction,
            extent,
            confirmed: None,
        }
    }
}

#[derive(Debug, Clone)]
enum Extent {
    One,
    All,
    /// Through this tag going up, or back to it going down
    To(String),
}

struct App {
    config: Config,
    statuses: Vec<MigrationStatus>,
    /// The migrations directory's files, for the detail pane
    files: Vec<FileMigration>,
    list_state: ListState,
    detail_scroll: u16,
    message: String,
    /// A run to make if the next key confirms it
    confirm: Option<Job>,
    /// A run to make once the message about it is on the screen
    job: Option<Job>,
    lock_timeout: Duration,
    quit: bool,
}

impl App {
    fn new(config: &Config) -> super::Result<Self> {
        let config = config.clone();
        let statuses = config.migration_statuses()?;
        // Start where the next run does, else at the latest migration.
        let next = statuses.iter().position(|status| !status.applied());
        let list_state = ListState::default().with_selected(next.or(statuses.len().checked_sub(1)));
        let message = if statuses.is_empty() {
            "No migrations. Create one with `migrant new <NAME>`"
        } else {
            "Ready"
        };
        Ok(Self {
            files: migration_files(&config),
            config,
            statuses,
            list_state,
            detail_scroll: 0,
            message: message.to_string(),
            confirm: None,
            job: None,
            lock_timeout: LOCK_TIMEOUT,
            quit: false,
        })
    }

    fn run(&mut self, terminal: &mut DefaultTerminal) -> super::Result<()> {
        while !self.quit {
            terminal.draw(|frame| self.render(frame))?;
            if self.job.is_some() {
                let succeeded = self.run_job();
                while event::poll(Duration::ZERO)? {
                    if let Event::Key(key) = event::read()? {
                        self.handle_late_key(key, succeeded);
                    }
                }
                continue;
            }
            if let Event::Key(key) = event::read()? {
                if key.kind == KeyEventKind::Press {
                    self.handle_key(key);
                }
            }
        }
        Ok(())
    }

    /// Handle a key pressed during a run, which was not meant for what is shown
    /// after it. Only quitting still is, unless there is an error to read.
    fn handle_late_key(&mut self, key: KeyEvent, succeeded: bool) {
        let quits = is_ctrl_c(key) || matches!(key.code, KeyCode::Char('q') | KeyCode::Esc);
        if succeeded && quits && key.kind == KeyEventKind::Press {
            self.quit = true;
        }
    }

    fn handle_key(&mut self, key: KeyEvent) {
        if is_ctrl_c(key) {
            self.quit = true;
            return;
        }
        if let Some(job) = self.confirm.take() {
            match key.code {
                KeyCode::Char('y' | 'Y') => self.start(job),
                _ => self.message = "Cancelled".to_string(),
            }
            return;
        }
        match key.code {
            KeyCode::Char('q') | KeyCode::Esc => self.quit = true,
            KeyCode::Char('j') | KeyCode::Down => self.select_next(),
            KeyCode::Char('k') | KeyCode::Up => self.select_previous(),
            KeyCode::Char('g') | KeyCode::Home if !self.statuses.is_empty() => self.select(0),
            KeyCode::Char('G') | KeyCode::End if !self.statuses.is_empty() => {
                self.select(self.statuses.len() - 1);
            }
            KeyCode::PageDown => self.detail_scroll = self.detail_scroll.saturating_add(5),
            KeyCode::PageUp => self.detail_scroll = self.detail_scroll.saturating_sub(5),
            KeyCode::Char('u') => self.start(Job::new(Direction::Up, Extent::One)),
            KeyCode::Char('d') => self.ask(Job::new(Direction::Down, Extent::One)),
            KeyCode::Char('a') => self.ask(Job::new(Direction::Up, Extent::All)),
            KeyCode::Char('D') => self.ask(Job::new(Direction::Down, Extent::All)),
            KeyCode::Char('t') => {
                if let Some(selected) = self.selected() {
                    let direction = if selected.applied() {
                        Direction::Down
                    } else {
                        Direction::Up
                    };
                    let extent = Extent::To(selected.tag().to_string());
                    self.ask(Job::new(direction, extent));
                }
            }
            KeyCode::Char('r') => self.refresh("Refreshed"),
            _ => {}
        }
    }

    fn selected(&self) -> Option<&MigrationStatus> {
        self.statuses.get(self.list_state.selected()?)
    }

    fn select(&mut self, index: usize) {
        if self.list_state.selected() != Some(index) {
            self.detail_scroll = 0;
        }
        self.list_state.select(Some(index));
    }

    fn select_next(&mut self) {
        if self.statuses.is_empty() {
            return;
        }
        let next = match self.list_state.selected() {
            Some(i) => (i + 1).min(self.statuses.len() - 1),
            None => 0,
        };
        self.select(next);
    }

    fn select_previous(&mut self) {
        if self.statuses.is_empty() {
            return;
        }
        let previous = self
            .list_state
            .selected()
            .map_or(0, |i| i.saturating_sub(1));
        self.select(previous);
    }

    fn migrator(&self, job: &Job) -> Migrator {
        let migrator = Migrator::with_config(&self.config)
            .direction(job.direction)
            .lock_timeout(self.lock_timeout);
        match &job.extent {
            Extent::One => migrator.step(1),
            Extent::All => migrator.all(),
            Extent::To(tag) => migrator.target(tag),
        }
    }

    /// Ask to confirm `job`, saying what it would run
    fn ask(&mut self, mut job: Job) {
        let plan = match self.migrator(&job).plan() {
            Ok(plan) => plan,
            Err(e) => {
                self.message = e.to_string();
                return;
            }
        };
        let Some(last) = plan.tags().last() else {
            self.message = nothing_to_do(job.direction).to_string();
            return;
        };
        let verb = match job.direction {
            Direction::Up => "Apply",
            Direction::Down => "Revert",
        };
        self.message = match plan.len() {
            1 => format!("{} `{}`? [y/N]", verb, last),
            n => format!("{} {} migrations, through `{}`? [y/N]", verb, n, last),
        };
        job.confirmed = Some(plan.tags().to_vec());
        self.confirm = Some(job);
    }

    /// Run `job` after the next draw
    fn start(&mut self, job: Job) {
        self.message = match job.direction {
            Direction::Up => "Applying...",
            Direction::Down => "Reverting...",
        }
        .to_string();
        self.job = Some(job);
    }

    /// Run the job, if there is one. Returns whether it succeeded.
    fn run_job(&mut self) -> bool {
        let Some(job) = self.job.take() else {
            return true;
        };
        let migrator = self.migrator(&job);
        // The question can have been open for a while.
        if let Some(confirmed) = &job.confirmed {
            if migrator.plan().is_ok_and(|plan| plan.tags() != confirmed) {
                self.refresh("Nothing was run, because the migrations have changed meanwhile");
                return false;
            }
        }
        let result = migrator.apply();
        let succeeded = result.is_ok();
        let message = match result {
            Ok(report) if report.is_empty() => nothing_to_do(job.direction).to_string(),
            Ok(report) => {
                let n = report.len();
                format!(
                    "{} {} migration{}",
                    match job.direction {
                        Direction::Up => "Applied",
                        Direction::Down => "Reverted",
                    },
                    n,
                    if n == 1 { "" } else { "s" }
                )
            }
            Err(e) => e.to_string(),
        };
        self.refresh(&message);
        succeeded
    }

    fn refresh(&mut self, message: &str) {
        self.message = match self.reload() {
            Ok(()) => message.to_string(),
            Err(e) => e.to_string(),
        };
        // keep the selection in bounds
        match self.list_state.selected() {
            _ if self.statuses.is_empty() => self.list_state.select(None),
            Some(i) => self.select(i.min(self.statuses.len() - 1)),
            None => self.select(0),
        }
    }

    fn reload(&mut self) -> migrant_lib::Result<()> {
        self.config = self.config.reload()?;
        self.statuses = self.config.migration_statuses()?;
        self.files = migration_files(&self.config);
        Ok(())
    }

    fn render(&mut self, frame: &mut Frame) {
        let width = frame.area().width.saturating_sub(2);
        let message_height = wrapped_height(&self.message, width).min(8);
        let [header_area, main_area, footer_area] = Layout::vertical([
            Constraint::Length(3),
            Constraint::Min(1),
            Constraint::Length(wrapped_height(HELP, width) + message_height + 2),
        ])
        .areas(frame.area());
        let halves = if frame.area().width >= WIDE {
            Layout::horizontal([Constraint::Fill(1), Constraint::Fill(1)])
        } else {
            Layout::vertical([Constraint::Fill(1), Constraint::Fill(1)])
        };
        let [list_area, detail_area] = halves.areas(main_area);

        let applied = self.statuses.iter().filter(|m| m.applied()).count();
        let header = Paragraph::new(Line::from(vec![
            Span::styled("migrant", Style::new().add_modifier(Modifier::BOLD)),
            Span::raw(format!(
                "  |  {}  |  {}/{} applied",
                self.config.database_type(),
                applied,
                self.statuses.len()
            )),
        ]))
        .block(Block::bordered());
        frame.render_widget(header, header_area);

        let items = self
            .statuses
            .iter()
            .map(|mig| {
                let row = StatusRow::from(mig);
                let mark = row.mark();
                let color = match mark {
                    '!' => Color::Red,
                    '~' => Color::Yellow,
                    _ if row.drifted || row.out_of_order => Color::Yellow,
                    '✓' => Color::Green,
                    _ => Color::DarkGray,
                };
                ListItem::new(Line::from(vec![
                    Span::styled(format!("[{}] ", mark), Style::new().fg(color)),
                    Span::raw(mig.tag().to_string()),
                    Span::styled(row.note(), Style::new().fg(Color::DarkGray)),
                ]))
            })
            .collect::<Vec<_>>();
        let list = List::new(items)
            .block(Block::bordered().title("Migrations"))
            .highlight_style(Style::new().add_modifier(Modifier::REVERSED))
            .highlight_symbol("> ");
        frame.render_stateful_widget(list, list_area, &mut self.list_state);

        let detail = self.detail();
        // Stop scrolling when the last line is at the top.
        let width = detail_area.width.saturating_sub(2);
        let rows = detail.iter().fold(0u16, |rows, line| {
            rows.saturating_add(wrapped_height(&line.to_string(), width))
        });
        self.detail_scroll = self.detail_scroll.min(rows.saturating_sub(1));
        let title = self.selected().map_or("", |s| s.tag()).to_string();
        let detail = Paragraph::new(detail)
            .wrap(Wrap { trim: false })
            .scroll((self.detail_scroll, 0))
            .block(Block::bordered().title(title));
        frame.render_widget(detail, detail_area);

        let mut footer = vec![Line::from(Span::styled(
            HELP,
            Style::new().fg(Color::DarkGray),
        ))];
        let message_style = if self.confirm.is_some() {
            Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD)
        } else {
            Style::new()
        };
        footer.extend(
            self.message
                .lines()
                .map(|line| Line::from(Span::styled(line, message_style))),
        );
        let footer = Paragraph::new(footer)
            .wrap(Wrap { trim: false })
            .block(Block::bordered());
        frame.render_widget(footer, footer_area);
    }

    /// The selected migration's state and SQL
    fn detail(&self) -> Vec<Line<'static>> {
        let Some(status) = self.selected() else {
            return vec![];
        };
        let mut lines = vec![];
        lines.push(Line::from(match (status.applied(), status.applied_at()) {
            (true, Some(at)) => format!("applied {}", ago(at, SystemTime::now())),
            (true, None) => "applied".to_string(),
            (false, _) => "not applied".to_string(),
        }));
        if status.drifted() {
            for (name, checksum) in [
                ("recorded checksum", status.recorded_checksum()),
                ("current checksum ", status.checksum()),
            ] {
                lines.push(Line::from(format!("{}: {}", name, checksum.unwrap_or("-"))));
            }
        }
        if let Some(files) = self.files.iter().find(|f| f.tag() == status.tag()) {
            for path in [files.up_path(), files.down_path()].into_iter().flatten() {
                lines.extend(file_lines(path));
            }
        }
        lines
    }
}

/// The files of the migrations directory. Reading `config`'s statuses reports
/// any error in it.
fn migration_files(config: &Config) -> Vec<FileMigration> {
    if config.is_explicit() {
        return vec![];
    }
    config
        .migration_location()
        .and_then(migrant_lib::discover_migrations)
        .unwrap_or_default()
}

/// The contents of the file at `path`, under its name
fn file_lines(path: &Path) -> Vec<Line<'static>> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut lines = vec![
        Line::default(),
        Line::from(Span::styled(
            format!("-- {} --", name),
            Style::new().fg(Color::DarkGray),
        )),
    ];
    match fs::read_to_string(path) {
        // A tab has no width in the terminal buffer.
        Ok(sql) => lines.extend(sql.lines().map(|l| Line::from(l.replace('\t', "    ")))),
        Err(e) => lines.push(Line::from(e.to_string())),
    }
    lines
}

fn nothing_to_do(direction: Direction) -> &'static str {
    match direction {
        Direction::Up => "Nothing to apply",
        Direction::Down => "Nothing to revert",
    }
}

/// How long before `now` the time `at` was, in its largest whole unit
fn ago(at: SystemTime, now: SystemTime) -> String {
    let secs = now.duration_since(at).unwrap_or_default().as_secs();
    let (n, unit) = match secs {
        0..60 => return "just now".to_string(),
        60..3_600 => (secs / 60, "minute"),
        3_600..86_400 => (secs / 3_600, "hour"),
        _ => (secs / 86_400, "day"),
    };
    format!("{} {}{} ago", n, unit, if n == 1 { "" } else { "s" })
}

/// How many rows `text` takes when wrapped at words to `width`, or a little more
fn wrapped_height(text: &str, width: u16) -> u16 {
    let width = usize::from(width).max(1);
    let rows = text
        .lines()
        .map(|line| {
            let mut rows = 1;
            let mut used = 0;
            for word in line.split_inclusive(' ') {
                let len = word.chars().count();
                if used > 0 && used + word.trim_end().chars().count() > width {
                    rows += 1;
                    used = 0;
                }
                used += len;
                // A word longer than a row is broken up.
                rows += used.saturating_sub(1) / width;
                used = used.saturating_sub(1) % width + 1;
            }
            rows
        })
        .sum::<usize>();
    u16::try_from(rows.max(1)).unwrap_or(u16::MAX)
}

fn is_ctrl_c(key: KeyEvent) -> bool {
    key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL)
}

#[cfg(all(test, feature = "sqlite"))]
mod tests {
    use super::*;
    use migrant_lib::{EmbeddedMigration, Settings};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn test_app() -> App {
        let settings = Settings::configure_sqlite().memory().build().unwrap();
        let config = Config::with_settings(settings)
            .use_migrations(&[
                EmbeddedMigration::with_tag("create-users")
                    .up("create table users (id integer primary key);")
                    .down("drop table users;")
                    .boxed(),
                EmbeddedMigration::with_tag("create-posts")
                    .up("create table posts (id integer primary key);")
                    .down("drop table posts;")
                    .boxed(),
            ])
            .unwrap();
        config.setup().unwrap();
        App::new(&config).unwrap()
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    /// Press `code` and make the run it starts, as the event loop does
    fn press(app: &mut App, code: KeyCode) {
        app.handle_key(key(code));
        app.run_job();
    }

    fn applied_count(app: &App) -> usize {
        app.statuses.iter().filter(|m| m.applied()).count()
    }

    fn buffer_text(app: &mut App) -> String {
        sized_buffer_text(app, 80, 24)
    }

    fn sized_buffer_text(app: &mut App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| app.render(frame)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        let mut text = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                text.push_str(buffer.cell((x, y)).unwrap().symbol());
            }
            text.push('\n');
        }
        text
    }

    // TUI-1
    #[test]
    fn lists_migrations_with_applied_status() {
        let mut app = test_app();
        assert_eq!(2, app.statuses.len());

        let text = buffer_text(&mut app);
        assert!(text.contains("migrant"));
        assert!(text.contains("0/2 applied"));
        assert!(text.contains("[ ] create-users"));
        assert!(text.contains("[ ] create-posts"));

        press(&mut app, KeyCode::Char('u'));
        let text = buffer_text(&mut app);
        assert!(text.contains("1/2 applied"));
        assert!(text.contains("[✓] create-users"));
        assert!(text.contains("[ ] create-posts"));
    }

    // TUI-2
    #[test]
    fn navigation_moves_selection() {
        let mut app = test_app();
        assert_eq!(Some(0), app.list_state.selected());

        app.handle_key(key(KeyCode::Char('j')));
        assert_eq!(Some(1), app.list_state.selected());
        // clamped at the last entry
        app.handle_key(key(KeyCode::Char('j')));
        assert_eq!(Some(1), app.list_state.selected());

        app.handle_key(key(KeyCode::Char('k')));
        assert_eq!(Some(0), app.list_state.selected());
        // clamped at the first entry
        app.handle_key(key(KeyCode::Char('k')));
        assert_eq!(Some(0), app.list_state.selected());

        app.handle_key(key(KeyCode::Down));
        assert_eq!(Some(1), app.list_state.selected());
        app.handle_key(key(KeyCode::Up));
        assert_eq!(Some(0), app.list_state.selected());

        for (code, selected) in [
            (KeyCode::End, 1),
            (KeyCode::Home, 0),
            (KeyCode::Char('G'), 1),
            (KeyCode::Char('g'), 0),
        ] {
            app.handle_key(key(code));
            assert_eq!(Some(selected), app.list_state.selected());
        }

        // It starts at the next migration to apply, or else at the latest.
        for _ in 0..2 {
            Migrator::with_config(&app.config).step(1).apply().unwrap();
            let app = App::new(&app.config).unwrap();
            assert_eq!(Some(1), app.list_state.selected());
        }
    }

    // TUI-2
    #[test]
    fn an_empty_project_says_what_to_do() {
        let settings = Settings::configure_sqlite().memory().build().unwrap();
        let config = Config::with_settings(settings)
            .use_migrations(Vec::<Box<dyn migrant_lib::Migratable>>::new())
            .unwrap();
        config.setup().unwrap();
        let mut app = App::new(&config).unwrap();
        assert!(buffer_text(&mut app).contains("migrant new <NAME>"));
        for code in ['j', 'k', 'g', 'G', 't', 'd', 'u'] {
            press(&mut app, KeyCode::Char(code));
            assert_eq!(None, app.list_state.selected(), "{code}");
        }
        assert_eq!("Nothing to apply", app.message);
    }

    // TUI-3
    #[test]
    fn apply_keys_run_migrations() {
        let mut app = test_app();
        assert_eq!(0, applied_count(&app));

        // `d` with nothing applied reports there's nothing to do
        press(&mut app, KeyCode::Char('d'));
        assert_eq!("Nothing to revert", app.message);

        // `u` applies one up migration at a time
        press(&mut app, KeyCode::Char('u'));
        assert_eq!(1, applied_count(&app));
        assert_eq!("Applied 1 migration", app.message);
        press(&mut app, KeyCode::Char('u'));
        assert_eq!(2, applied_count(&app));

        // `u` with everything applied reports completion
        press(&mut app, KeyCode::Char('u'));
        assert_eq!(2, applied_count(&app));
        assert_eq!("Nothing to apply", app.message);

        // `D` un-applies everything
        press(&mut app, KeyCode::Char('D'));
        press(&mut app, KeyCode::Char('y'));
        assert_eq!(0, applied_count(&app));
        assert_eq!("Reverted 2 migrations", app.message);

        // `a` applies everything
        press(&mut app, KeyCode::Char('a'));
        press(&mut app, KeyCode::Char('y'));
        assert_eq!(2, applied_count(&app));
        assert_eq!("Applied 2 migrations", app.message);

        // `d` un-applies one down migration
        press(&mut app, KeyCode::Char('d'));
        assert_eq!("Revert `create-posts`? [y/N]", app.message);
        press(&mut app, KeyCode::Char('y'));
        assert_eq!(1, applied_count(&app));
        assert_eq!("Reverted 1 migration", app.message);
    }

    // TUI-4
    #[test]
    fn refresh_picks_up_external_changes() {
        let mut app = test_app();
        assert_eq!(0, applied_count(&app));

        // apply a migration outside the app; config clones share the
        // same in-memory database
        Migrator::with_config(&app.config).step(1).apply().unwrap();
        assert_eq!(0, applied_count(&app));

        app.handle_key(key(KeyCode::Char('r')));
        assert_eq!(1, applied_count(&app));
        assert_eq!("Refreshed", app.message);
    }

    // TUI-1
    #[test]
    fn lists_applied_migrations_that_are_missing() {
        let app = test_app();
        Migrator::with_config(&app.config).apply().unwrap();
        let config = app
            .config
            .use_migrations(&[EmbeddedMigration::with_tag("create-users")
                .up("create table users (id integer primary key);")
                .boxed()])
            .unwrap();
        let text = buffer_text(&mut App::new(&config).unwrap());
        assert!(text.contains("[✓] create-users"), "{text}");
        assert!(
            text.contains("[!] create-posts  (applied, not in migrations)"),
            "{text}"
        );
    }

    // TUI-4
    #[test]
    fn quit_keys() {
        for quit_key in [
            key(KeyCode::Char('q')),
            key(KeyCode::Esc),
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        ] {
            let mut app = test_app();
            assert!(!app.quit);
            app.handle_key(quit_key);
            assert!(app.quit);
        }
        let mut app = test_app();
        app.handle_key(key(KeyCode::Char('c')));
        app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL));
        assert!(!app.quit);
    }

    // TUI-3
    #[test]
    fn runs_of_several_migrations_are_confirmed() {
        let mut app = test_app();
        for cancel in [KeyCode::Char('n'), KeyCode::Esc, KeyCode::Char('a')] {
            press(&mut app, KeyCode::Char('a'));
            assert_eq!(
                "Apply 2 migrations, through `create-posts`? [y/N]",
                app.message
            );
            press(&mut app, cancel);
            assert_eq!("Cancelled", app.message);
            assert_eq!(0, applied_count(&app));
            assert!(!app.quit);
        }

        // `t` applies through the selected migration, or reverts what is after it.
        press(&mut app, KeyCode::Char('t'));
        assert_eq!("Apply `create-users`? [y/N]", app.message);
        press(&mut app, KeyCode::Char('y'));
        assert_eq!(1, applied_count(&app));
        press(&mut app, KeyCode::Char('t'));
        assert_eq!("Nothing to revert", app.message);
        press(&mut app, KeyCode::Char('u'));
        assert_eq!(2, applied_count(&app));
        press(&mut app, KeyCode::Char('t'));
        assert_eq!("Revert `create-posts`? [y/N]", app.message);
        press(&mut app, KeyCode::Char('y'));
        assert_eq!("Reverted 1 migration", app.message);
        assert_eq!(1, applied_count(&app));
    }

    // TUI-3
    #[test]
    fn a_confirmed_run_is_not_made_once_it_would_run_others() {
        let mut app = test_app();
        press(&mut app, KeyCode::Char('u'));
        app.handle_key(key(KeyCode::Char('d')));
        assert_eq!("Revert `create-users`? [y/N]", app.message);
        Migrator::with_config(&app.config).apply().unwrap();
        app.handle_key(key(KeyCode::Char('y')));
        assert!(!app.run_job());
        assert!(
            app.message.starts_with("Nothing was run"),
            "{}",
            app.message
        );
        assert_eq!(2, applied_count(&app));
        press(&mut app, KeyCode::Char('d'));
        assert_eq!("Revert `create-posts`? [y/N]", app.message);
    }

    /// An app for a settings file in a new directory, with one migration
    fn file_app() -> (tempfile::TempDir, App) {
        let dir = tempfile::tempdir().unwrap();
        let migration = dir.path().join("migrations/20200101000000_create-users");
        fs::create_dir_all(&migration).unwrap();
        let up = (0..40).fold(
            "create table users (\n\tid integer\n);\n".to_string(),
            |sql, n| format!("{sql}-- line {n}\n"),
        );
        fs::write(migration.join("up.sql"), up).unwrap();
        fs::write(migration.join("down.sql"), "drop table users;\n").unwrap();
        let settings = dir.path().join("Migrant.toml");
        fs::write(
            &settings,
            "database_type = \"sqlite\"\ndatabase_path = \"db.db\"\nmigration_location = \"migrations\"\n",
        )
        .unwrap();
        let app = App::new(&Config::from_settings_file(&settings).unwrap()).unwrap();
        (dir, app)
    }

    // TUI-5
    #[test]
    fn the_detail_pane_shows_the_selected_migration() {
        let (dir, mut app) = file_app();
        let text = buffer_text(&mut app);
        assert!(text.contains("not applied"), "{text}");
        assert!(text.contains("-- up.sql --"), "{text}");
        assert!(text.contains("    id integer"), "{text}");
        press(&mut app, KeyCode::PageDown);
        let text = buffer_text(&mut app);
        assert!(!text.contains("-- up.sql --"), "{text}");
        for _ in 0..30 {
            press(&mut app, KeyCode::PageDown);
        }
        // The end of the file stays in view.
        let text = buffer_text(&mut app);
        assert!(text.contains("drop table users;"), "{text}");
        for _ in 0..30 {
            press(&mut app, KeyCode::PageUp);
        }

        press(&mut app, KeyCode::Char('u'));
        let up = dir
            .path()
            .join("migrations/20200101000000_create-users/up.sql");
        fs::write(up, "select 1;").unwrap();
        press(&mut app, KeyCode::Char('r'));
        // Beside the list in a wide terminal.
        let text = sized_buffer_text(&mut app, 180, 16);
        assert!(text.contains("applied just now"), "{text}");
        let recorded = app.statuses[0].recorded_checksum().unwrap();
        assert!(text.contains(recorded), "{text}");
        assert!(text.contains("(changed since applied)"), "{text}");
    }

    // TUI-5
    #[test]
    fn a_long_line_wraps_in_the_detail_pane() {
        let (dir, mut app) = file_app();
        let up = dir
            .path()
            .join("migrations/20200101000000_create-users/up.sql");
        let line = format!("insert into users values ({}999)", "1, ".repeat(300));
        fs::write(up, format!("{line};\n-- last\n")).unwrap();
        let mut seen = String::new();
        for _ in 0..12 {
            seen.push_str(&buffer_text(&mut app));
            press(&mut app, KeyCode::PageDown);
        }
        assert!(seen.contains("999);"), "{seen}");
        assert!(seen.contains("-- last"), "{seen}");
        assert!(seen.contains("drop table users;"), "{seen}");
    }

    // TUI-3, TUI-4
    #[test]
    fn a_quit_key_pressed_during_a_run_quits_after_it() {
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        for (pressed, succeeded, quit) in [
            (key(KeyCode::Char('q')), true, true),
            (key(KeyCode::Esc), true, true),
            (ctrl_c, true, true),
            (key(KeyCode::Char('q')), false, false),
            (key(KeyCode::Char('D')), true, false),
        ] {
            let mut app = test_app();
            app.handle_late_key(pressed, succeeded);
            assert_eq!(quit, app.quit, "{pressed:?}");
            assert!(app.confirm.is_none());
        }

        let (dir, mut app) = file_app();
        app.handle_key(key(KeyCode::Char('u')));
        assert!(app.run_job());
        app.lock_timeout = Duration::from_millis(50);
        let other = migrant_lib::rusqlite::Connection::open(dir.path().join("db.db")).unwrap();
        other.execute_batch("begin immediate").unwrap();
        press(&mut app, KeyCode::Char('d'));
        app.handle_key(key(KeyCode::Char('y')));
        assert!(!app.run_job());
    }

    // TUI-6
    #[test]
    fn a_held_lock_is_an_error() {
        let (dir, mut app) = file_app();
        press(&mut app, KeyCode::Char('u'));
        app.lock_timeout = Duration::from_millis(50);
        let other = migrant_lib::rusqlite::Connection::open(dir.path().join("db.db")).unwrap();
        other.execute_batch("begin immediate").unwrap();
        press(&mut app, KeyCode::Char('d'));
        press(&mut app, KeyCode::Char('y'));
        assert!(app.message.contains("LockTimeout"), "{}", app.message);
        other.execute_batch("rollback").unwrap();
        press(&mut app, KeyCode::Char('d'));
        press(&mut app, KeyCode::Char('y'));
        assert_eq!("Reverted 1 migration", app.message);
    }

    // TUI-6
    #[test]
    fn the_footer_fits_a_long_message() {
        let mut app = test_app();
        app.message = format!("first line\n{}END", "word ".repeat(30));
        for width in [40, 60, 80, 120] {
            let text = sized_buffer_text(&mut app, width, 40);
            assert!(text.contains("first line"), "{text}");
            assert!(text.contains("END"), "{text}");
            assert!(text.contains("quit"), "{text}");
        }
    }

    #[test]
    fn ages_use_the_largest_whole_unit() {
        let now = SystemTime::now();
        for (secs, expected) in [
            (0, "just now"),
            (59, "just now"),
            (60, "1 minute ago"),
            (7_199, "1 hour ago"),
            (86_400 * 400, "400 days ago"),
        ] {
            assert_eq!(expected, ago(now - Duration::from_secs(secs), now));
        }
        assert_eq!("just now", ago(now + Duration::from_secs(90), now));
    }
}
