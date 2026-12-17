use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{
    Block, BorderType, Borders, Cell, Clear, Gauge, Paragraph, Row, Table, Wrap,
};
use ratatui::{DefaultTerminal, Frame};

use crate::driver::DriverInfo;
use crate::error::AppResult;
use crate::gpu::Vendor;
use crate::http::make_download_client;
use crate::sysutil::format_bytes;
use crate::updater::{
    GpuStatus, InstallOptions, UpdateStatus, check_gpus, default_download_dir,
    download_destination, download_file, launch_installer, open_url,
};

const ACCENT: Color = Color::Cyan;
const GOOD: Color = Color::Green;
const WARN: Color = Color::Yellow;
const BAD: Color = Color::Red;
const MUTED: Color = Color::DarkGray;
const SELECTED_BG: Color = Color::Indexed(24);

enum WorkerMsg {
    RefreshDone(Result<Vec<GpuStatus>, String>),
    DownloadProgress {
        index: usize,
        downloaded: u64,
        total: Option<u64>,
        speed_bps: f64,
    },
    DownloadDone {
        index: usize,
        path: PathBuf,
        size: u64,
    },
    DownloadFailed {
        index: usize,
        error: String,
    },
    InstallFinished {
        index: usize,
        result: Result<Option<i32>, String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoticeKind {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone)]
struct Notice {
    kind: NoticeKind,
    text: String,
}

impl Notice {
    fn info(text: impl Into<String>) -> Self {
        Self {
            kind: NoticeKind::Info,
            text: text.into(),
        }
    }
    fn success(text: impl Into<String>) -> Self {
        Self {
            kind: NoticeKind::Success,
            text: text.into(),
        }
    }
    fn warning(text: impl Into<String>) -> Self {
        Self {
            kind: NoticeKind::Warning,
            text: text.into(),
        }
    }
    fn error(text: impl Into<String>) -> Self {
        Self {
            kind: NoticeKind::Error,
            text: text.into(),
        }
    }

    fn color(&self) -> Color {
        match self.kind {
            NoticeKind::Info => ACCENT,
            NoticeKind::Success => GOOD,
            NoticeKind::Warning => WARN,
            NoticeKind::Error => BAD,
        }
    }
}

#[derive(Debug, Clone)]
struct DownloadState {
    index: usize,
    downloaded: u64,
    total: Option<u64>,
    speed_bps: f64,
}

struct App {
    tx: Sender<WorkerMsg>,
    gpus: Vec<GpuStatus>,
    selected: usize,
    loading: bool,
    downloading: bool,
    launching_install: bool,
    progress: Option<DownloadState>,
    notice: Option<Notice>,
    confirm_install: Option<usize>,
    pending_install: Option<usize>,
    show_help: bool,
    notes_scroll: u16,
    last_checked: Option<Instant>,
    started: Instant,
    download_dir: PathBuf,
    should_quit: bool,
    deferred_install: Option<usize>,
}

enum LoopExit {
    Quit,
    Install(usize),
}

impl App {
    fn new(tx: Sender<WorkerMsg>) -> Self {
        Self {
            tx,
            gpus: Vec::new(),
            selected: 0,
            loading: true,
            downloading: false,
            launching_install: false,
            progress: None,
            notice: Some(Notice::info("Scanning display adapters...")),
            confirm_install: None,
            pending_install: None,
            show_help: false,
            notes_scroll: 0,
            last_checked: None,
            started: Instant::now(),
            download_dir: default_download_dir(),
            should_quit: false,
            deferred_install: None,
        }
    }

    fn selected_status(&self) -> Option<&GpuStatus> {
        self.gpus.get(self.selected)
    }

    fn select_next(&mut self) {
        if self.gpus.is_empty() {
            return;
        }
        self.selected = (self.selected + 1) % self.gpus.len();
        self.notes_scroll = 0;
    }

    fn select_previous(&mut self) {
        if self.gpus.is_empty() {
            return;
        }
        self.selected = if self.selected == 0 {
            self.gpus.len() - 1
        } else {
            self.selected - 1
        };
        self.notes_scroll = 0;
    }

    fn refresh(&mut self) {
        if self.downloading {
            self.notice = Some(Notice::warning(
                "Cannot refresh while a download is in progress.",
            ));
            return;
        }
        if self.loading {
            return;
        }
        self.loading = true;
        self.notice = Some(Notice::info("Refreshing GPU and driver information..."));
        spawn_refresh(self.tx.clone());
    }

    fn start_download(&mut self, index: usize, force: bool) {
        if cfg!(target_os = "linux") {
            self.notice = Some(Notice::warning(
                "On Linux, drivers are installed with the system package manager. Press i to install.",
            ));
            return;
        }
        if self.downloading {
            self.notice = Some(Notice::warning("A download is already in progress."));
            return;
        }
        let Some(status) = self.gpus.get(index) else {
            return;
        };
        let Some(driver) = status.latest.clone() else {
            self.notice = Some(Notice::warning(format!(
                "No driver download is available for {}.",
                status.gpu.name
            )));
            return;
        };

        let destination = download_destination(&self.download_dir, &driver, status.gpu.vendor);
        if !force && destination.exists() {
            let size = fs::metadata(&destination).map(|m| m.len()).unwrap_or(0);
            if size > 0 {
                self.notice = Some(Notice::info(format!(
                    "Already downloaded: {} (press D to re-download)",
                    destination.display()
                )));
                return;
            }
        }

        self.downloading = true;
        self.progress = Some(DownloadState {
            index,
            downloaded: 0,
            total: None,
            speed_bps: 0.0,
        });
        self.notice = Some(Notice::info(format!(
            "Downloading {} v{} to {}...",
            status.gpu.name,
            driver.version,
            destination.display()
        )));
        spawn_download(
            self.tx.clone(),
            index,
            driver,
            status.gpu.vendor,
            self.download_dir.clone(),
            force,
        );
    }

    fn request_install(&mut self, index: usize) {
        if self.downloading || self.launching_install {
            self.notice = Some(Notice::warning(
                "Another operation is already in progress. Please wait.",
            ));
            return;
        }
        let Some(status) = self.gpus.get(index) else {
            return;
        };
        if status.latest.is_none() {
            self.notice = Some(Notice::warning(format!(
                "No {} is available for {}.",
                if cfg!(target_os = "linux") {
                    "driver package"
                } else {
                    "installer"
                },
                status.gpu.name
            )));
            return;
        }
        self.confirm_install = Some(index);
    }

    fn launch_for(&mut self, index: usize) {
        if cfg!(target_os = "linux") {
            self.deferred_install = Some(index);
            return;
        }
        let Some(status) = self.gpus.get(index) else {
            return;
        };
        let Some(driver) = status.latest.clone() else {
            return;
        };
        let destination = download_destination(&self.download_dir, &driver, status.gpu.vendor);
        if destination.exists() {
            self.launching_install = true;
            self.notice = Some(Notice::info(format!(
                "Launching installer for {} (administrator permission required)...",
                status.gpu.name
            )));
            spawn_install(self.tx.clone(), index, destination, status.gpu.vendor);
        } else {
            self.pending_install = Some(index);
            self.start_download(index, false);
        }
    }

    fn open_selected_url(&mut self) {
        let Some(status) = self.selected_status() else {
            return;
        };
        let url = status
            .latest
            .as_ref()
            .map(|d| d.details_url.clone())
            .filter(|u| !u.trim().is_empty())
            .or_else(|| status.gpu.vendor.download_url().map(str::to_string));
        match url {
            Some(url) => {
                if let Err(err) = open_url(&url) {
                    self.notice = Some(Notice::error(format!("Could not open browser: {err}")));
                }
            }
            None => {
                self.notice = Some(Notice::warning(
                    "No download page is available for this GPU.",
                ));
            }
        }
    }

    fn handle_msg(&mut self, msg: WorkerMsg) {
        match msg {
            WorkerMsg::RefreshDone(Ok(gpus)) => {
                let selected_name = self.selected_status().map(|s| s.gpu.name.clone());
                self.gpus = gpus;
                self.selected = selected_name
                    .and_then(|name| self.gpus.iter().position(|s| s.gpu.name == name))
                    .unwrap_or(0)
                    .min(self.gpus.len().saturating_sub(1));
                self.notes_scroll = 0;
                self.loading = false;
                self.last_checked = Some(Instant::now());

                if self.gpus.is_empty() {
                    self.notice = Some(Notice::warning(
                        "No physical display adapters were detected.",
                    ));
                } else {
                    let updates = self
                        .gpus
                        .iter()
                        .filter(|s| s.status == UpdateStatus::UpdateAvailable)
                        .count();
                    let errors = self
                        .gpus
                        .iter()
                        .filter(|s| s.status == UpdateStatus::Error)
                        .count();
                    if updates > 0 {
                        let action = if cfg!(target_os = "linux") {
                            "Press i to install."
                        } else {
                            "Press i to install or d to download."
                        };
                        self.notice = Some(Notice::warning(format!(
                            "Driver update available for {updates} GPU(s). {action}"
                        )));
                    } else if errors > 0 {
                        self.notice = Some(Notice::warning(format!(
                            "Checked {} GPU(s); {errors} GPU(s) could not be checked.",
                            self.gpus.len()
                        )));
                    } else {
                        self.notice = Some(Notice::success(format!(
                            "Checked {} GPU(s). Everything is up to date.",
                            self.gpus.len()
                        )));
                    }
                }
            }
            WorkerMsg::RefreshDone(Err(err)) => {
                self.loading = false;
                self.notice = Some(Notice::error(format!("Refresh failed: {err}")));
            }
            WorkerMsg::DownloadProgress {
                index,
                downloaded,
                total,
                speed_bps,
            } => {
                if let Some(progress) = &mut self.progress
                    && progress.index == index
                {
                    progress.downloaded = downloaded;
                    progress.total = total;
                    progress.speed_bps = speed_bps;
                }
            }
            WorkerMsg::DownloadDone { index, path, size } => {
                self.downloading = false;
                self.progress = None;
                let file_name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| path.display().to_string());
                self.notice = Some(Notice::success(format!(
                    "Downloaded {} ({}) to {}",
                    file_name,
                    format_bytes(size),
                    self.download_dir.display()
                )));
                if self.pending_install == Some(index) {
                    self.pending_install = None;
                    self.launch_for(index);
                }
            }
            WorkerMsg::DownloadFailed { index, error } => {
                self.downloading = false;
                self.progress = None;
                if self.pending_install == Some(index) {
                    self.pending_install = None;
                }
                self.notice = Some(Notice::error(format!("Download failed: {error}")));
            }
            WorkerMsg::InstallFinished { index, result } => {
                self.launching_install = false;
                let gpu_name = self
                    .gpus
                    .get(index)
                    .map(|s| s.gpu.name.clone())
                    .unwrap_or_else(|| "GPU".to_string());
                match result {
                    Ok(Some(0)) => {
                        self.notice = Some(Notice::success(format!(
                            "Installer for {gpu_name} completed. Reboot if prompted."
                        )));
                    }
                    Ok(Some(code)) => {
                        self.notice = Some(Notice::warning(format!(
                            "Installer for {gpu_name} exited with code {code}. A reboot may be required."
                        )));
                    }
                    Ok(None) => {
                        self.notice = Some(Notice::success(format!(
                            "Installer for {gpu_name} launched. Follow the prompts; a reboot may be required."
                        )));
                    }
                    Err(err) => {
                        self.notice =
                            Some(Notice::error(format!("Could not launch installer: {err}")));
                    }
                }
            }
        }
    }

    fn handle_key(&mut self, key: KeyEvent) {
        // Ctrl+C always exits.
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
        {
            self.should_quit = true;
            return;
        }

        if self.show_help {
            self.show_help = false;
            return;
        }

        if let Some(index) = self.confirm_install {
            match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    self.confirm_install = None;
                    self.launch_for(index);
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    self.confirm_install = None;
                    self.notice = Some(Notice::info("Install cancelled."));
                }
                _ => {}
            }
            return;
        }

        match key.code {
            KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc => {
                self.should_quit = true;
            }
            KeyCode::Up | KeyCode::Char('k') => self.select_previous(),
            KeyCode::Down | KeyCode::Char('j') => self.select_next(),
            KeyCode::Home | KeyCode::Char('g') => {
                if !self.gpus.is_empty() {
                    self.selected = 0;
                    self.notes_scroll = 0;
                }
            }
            KeyCode::End | KeyCode::Char('G') => {
                if !self.gpus.is_empty() {
                    self.selected = self.gpus.len() - 1;
                    self.notes_scroll = 0;
                }
            }
            KeyCode::Char('r') | KeyCode::Char('R') => self.refresh(),
            KeyCode::Char('d') => self.start_download(self.selected, false),
            KeyCode::Char('D') => self.start_download(self.selected, true),
            KeyCode::Char('i') | KeyCode::Char('I') | KeyCode::Enter => {
                self.request_install(self.selected)
            }
            KeyCode::Char('o') | KeyCode::Char('O') => self.open_selected_url(),
            KeyCode::Char('?') | KeyCode::Char('h') | KeyCode::Char('H') => self.show_help = true,
            KeyCode::PageUp => self.notes_scroll = self.notes_scroll.saturating_sub(5),
            KeyCode::PageDown => self.notes_scroll = self.notes_scroll.saturating_add(5),
            KeyCode::Char('[') => self.notes_scroll = self.notes_scroll.saturating_sub(2),
            KeyCode::Char(']') => self.notes_scroll = self.notes_scroll.saturating_add(2),
            _ => {}
        }
    }
}

fn spawn_refresh(tx: Sender<WorkerMsg>) {
    thread::spawn(move || {
        let result = check_gpus(false).map_err(|e| e.to_string());
        let _ = tx.send(WorkerMsg::RefreshDone(result));
    });
}

fn spawn_download(
    tx: Sender<WorkerMsg>,
    index: usize,
    driver: DriverInfo,
    vendor: Vendor,
    dir: PathBuf,
    force: bool,
) {
    thread::spawn(move || {
        let destination = download_destination(&dir, &driver, vendor);
        if !force && destination.exists() {
            let size = fs::metadata(&destination).map(|m| m.len()).unwrap_or(0);
            if size > 0 {
                let _ = tx.send(WorkerMsg::DownloadDone {
                    index,
                    path: destination,
                    size,
                });
                return;
            }
        }

        let client = match make_download_client() {
            Ok(client) => client,
            Err(err) => {
                let _ = tx.send(WorkerMsg::DownloadFailed {
                    index,
                    error: err.to_string(),
                });
                return;
            }
        };

        let mut last_emit: Option<Instant> = None;
        let mut last_time = Instant::now();
        let mut last_bytes: u64 = 0;
        let mut speed_bps: f64 = 0.0;

        let result = download_file(
            &client,
            &driver.download_url,
            &destination,
            |downloaded, total| {
                let now = Instant::now();
                let elapsed = now.duration_since(last_time).as_secs_f64();
                if elapsed >= 0.25 {
                    let delta = downloaded.saturating_sub(last_bytes) as f64;
                    speed_bps = delta / elapsed;
                    last_bytes = downloaded;
                    last_time = now;
                }
                if last_emit.is_none_or(|t| now.duration_since(t) >= Duration::from_millis(100))
                    || Some(downloaded) == total
                {
                    last_emit = Some(now);
                    let _ = tx.send(WorkerMsg::DownloadProgress {
                        index,
                        downloaded,
                        total,
                        speed_bps,
                    });
                }
            },
        );

        match result {
            Ok(size) => {
                let _ = tx.send(WorkerMsg::DownloadDone {
                    index,
                    path: destination,
                    size,
                });
            }
            Err(err) => {
                let _ = tx.send(WorkerMsg::DownloadFailed {
                    index,
                    error: err.to_string(),
                });
            }
        }
    });
}

fn spawn_install(tx: Sender<WorkerMsg>, index: usize, path: PathBuf, vendor: Vendor) {
    thread::spawn(move || {
        let result =
            launch_installer(&path, &InstallOptions::default(), vendor).map_err(|e| e.to_string());
        let _ = tx.send(WorkerMsg::InstallFinished { index, result });
    });
}

pub fn run_tui() -> AppResult<()> {
    let mut pending_notice: Option<Notice> = None;
    loop {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut app = App::new(tx.clone());
        if let Some(notice) = pending_notice.take() {
            app.notice = Some(notice);
        }
        spawn_refresh(tx.clone());

        let mut terminal = ratatui::init();
        let result = run_loop(&mut terminal, &mut app, &rx);
        ratatui::restore();
        match result? {
            LoopExit::Quit => return Ok(()),
            LoopExit::Install(index) => {
                let status = app.gpus.get(index).cloned();
                pending_notice = Some(run_install_outside_tui(status));
            }
        }
    }
}

/// Linux package managers are terminal programs that may prompt for
/// administrator credentials, so the TUI restores the terminal before running
/// the install outside of raw mode.
fn run_install_outside_tui(status: Option<GpuStatus>) -> Notice {
    let Some(status) = status else {
        return Notice::error("Selected GPU is no longer available.");
    };
    let Some(driver) = status.latest.as_ref() else {
        return Notice::warning(format!(
            "No driver package is available for {}.",
            status.gpu.name
        ));
    };
    let Some(package) = status.package.as_ref() else {
        return Notice::error(format!(
            "No distribution driver package is available for {}.",
            status.gpu.name
        ));
    };

    println!();
    println!(
        "Installing {} {} for {} with {} (administrator permission may be requested)...",
        package.package,
        driver.version,
        status.gpu.name,
        package.manager.label()
    );
    let notice = match crate::package::install_package(package, &InstallOptions::default()) {
        Ok(()) => Notice::success(format!(
            "Driver package {} installed. A reboot may be required.",
            package.package
        )),
        Err(err) => Notice::error(format!("Package installation failed: {err}")),
    };
    println!("{}", notice.text);
    println!("Press Enter to return to gpupdate...");
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
    notice
}

fn run_loop(
    terminal: &mut DefaultTerminal,
    app: &mut App,
    rx: &Receiver<WorkerMsg>,
) -> AppResult<LoopExit> {
    loop {
        loop {
            match rx.try_recv() {
                Ok(msg) => app.handle_msg(msg),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }

        terminal.draw(|frame| draw(frame, app))?;

        if let Some(index) = app.deferred_install {
            return Ok(LoopExit::Install(index));
        }
        if app.should_quit {
            return Ok(LoopExit::Quit);
        }

        if event::poll(Duration::from_millis(80))? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => app.handle_key(key),
                _ => {}
            }
        }
    }
}

fn status_badge(status: UpdateStatus) -> (&'static str, Color) {
    match status {
        UpdateStatus::UpToDate => ("Up to date", GOOD),
        UpdateStatus::UpdateAvailable => ("Update", WARN),
        UpdateStatus::Unsupported => ("Unsupported", MUTED),
        UpdateStatus::Error => ("Error", BAD),
        UpdateStatus::Unknown => ("Unknown", WARN),
    }
}

fn status_dot(status: UpdateStatus) -> &'static str {
    match status {
        UpdateStatus::UpToDate => "●",
        UpdateStatus::UpdateAvailable => "▲",
        UpdateStatus::Unsupported => "○",
        UpdateStatus::Error => "✖",
        UpdateStatus::Unknown => "?",
    }
}

fn draw(frame: &mut Frame, app: &mut App) {
    let area = frame.area();
    let chunks = Layout::vertical([
        Constraint::Length(3),
        Constraint::Min(8),
        Constraint::Length(3),
        Constraint::Length(2),
    ])
    .split(area);

    draw_header(frame, app, chunks[0]);

    let main = Layout::horizontal([Constraint::Percentage(47), Constraint::Percentage(53)])
        .spacing(1)
        .split(chunks[1]);
    draw_gpu_table(frame, app, main[0]);
    draw_details(frame, app, main[1]);
    draw_status(frame, app, chunks[2]);
    draw_footer(frame, app, chunks[3]);

    if app.confirm_install.is_some() {
        draw_confirm(frame, app, area);
    }
    if app.show_help {
        draw_help(frame, area);
    }
}

fn panel_block(title: &str) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(MUTED))
        .title(Line::from(vec![
            Span::raw(" "),
            Span::styled(
                title.to_string(),
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
        ]))
}

fn draw_header(frame: &mut Frame, app: &App, area: Rect) {
    let spinner_frames = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    let spinner =
        spinner_frames[(app.started.elapsed().as_millis() / 100) as usize % spinner_frames.len()];

    let mut spans: Vec<Span> = Vec::new();
    spans.push(Span::styled(
        format!("{} GPU(s)", app.gpus.len()),
        Style::default()
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    ));

    if app.loading {
        spans.push(Span::styled("  •  ", Style::default().fg(MUTED)));
        spans.push(Span::styled(
            format!("{spinner} Checking for driver updates..."),
            Style::default().fg(ACCENT),
        ));
    } else if app.gpus.is_empty() {
        spans.push(Span::styled("  •  ", Style::default().fg(MUTED)));
        spans.push(Span::styled(
            "No physical GPUs detected",
            Style::default().fg(WARN),
        ));
    } else {
        let updates = app
            .gpus
            .iter()
            .filter(|s| s.status == UpdateStatus::UpdateAvailable)
            .count();
        let errors = app
            .gpus
            .iter()
            .filter(|s| s.status == UpdateStatus::Error)
            .count();
        spans.push(Span::styled("  •  ", Style::default().fg(MUTED)));
        if updates > 0 {
            spans.push(Span::styled(
                format!("{updates} update(s) available"),
                Style::default().fg(WARN).add_modifier(Modifier::BOLD),
            ));
        } else if errors > 0 {
            spans.push(Span::styled(
                format!("{errors} lookup error(s)"),
                Style::default().fg(BAD),
            ));
        } else {
            spans.push(Span::styled(
                "All drivers up to date",
                Style::default().fg(GOOD),
            ));
        }
    }

    if let Some(checked) = app.last_checked {
        let secs = checked.elapsed().as_secs();
        let ago = if secs < 1 {
            "just now".to_string()
        } else if secs < 60 {
            format!("{secs}s ago")
        } else {
            format!("{}m ago", secs / 60)
        };
        spans.push(Span::styled("  •  ", Style::default().fg(MUTED)));
        spans.push(Span::styled(
            format!("Checked {ago}"),
            Style::default().fg(MUTED),
        ));
    }

    let block = panel_block("GPU Driver Updater");
    let paragraph = Paragraph::new(Line::from(spans))
        .block(block)
        .alignment(Alignment::Left);
    frame.render_widget(paragraph, area);
}

fn draw_gpu_table(frame: &mut Frame, app: &mut App, area: Rect) {
    let block = panel_block("GPUs");

    if app.gpus.is_empty() {
        let (text, color) = if app.loading {
            ("Scanning display adapters...\n\nPlease wait.", ACCENT)
        } else {
            ("No physical display adapters were detected.", WARN)
        };
        let paragraph = Paragraph::new(Text::from(text))
            .style(Style::default().fg(color))
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: true })
            .block(block);
        frame.render_widget(paragraph, area);
        return;
    }

    let header = Row::new(vec![
        Cell::from("#"),
        Cell::from("GPU"),
        Cell::from("Installed"),
        Cell::from("Latest"),
        Cell::from("Status"),
    ])
    .style(Style::default().fg(ACCENT).add_modifier(Modifier::BOLD));

    let rows: Vec<Row> = app
        .gpus
        .iter()
        .enumerate()
        .map(|(i, status)| {
            let selected = i == app.selected;
            let (status_label, status_color) = status_badge(status.status);
            let row_style = if selected {
                Style::default()
                    .bg(SELECTED_BG)
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default()
            };
            let installed = status.normalized_version.clone().unwrap_or_else(|| {
                if status.gpu.driver_version.is_empty() {
                    "?".to_string()
                } else {
                    status.gpu.driver_version.clone()
                }
            });
            let latest = status
                .latest
                .as_ref()
                .map(|d| d.version.clone())
                .unwrap_or_else(|| "-".to_string());
            let status_cell = Span::styled(
                format!("{} {}", status_dot(status.status), status_label),
                Style::default()
                    .fg(status_color)
                    .add_modifier(Modifier::BOLD),
            );
            let marker = if selected { "›" } else { " " };
            Row::new(vec![
                Cell::from(format!("{marker}{}", status.gpu.index)),
                Cell::from(status.gpu.name.clone()),
                Cell::from(installed),
                Cell::from(latest),
                Cell::from(status_cell),
            ])
            .style(row_style)
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Length(3),
            Constraint::Fill(1),
            Constraint::Length(8),
            Constraint::Length(7),
            Constraint::Length(14),
        ],
    )
    .header(header)
    .column_spacing(1)
    .block(block);
    frame.render_widget(table, area);
}

fn draw_details(frame: &mut Frame, app: &App, area: Rect) {
    let block = panel_block("Details");
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let Some(status) = app.selected_status() else {
        let message = if app.loading {
            "Loading GPU details..."
        } else {
            "Select a GPU to view details."
        };
        let paragraph = Paragraph::new(message)
            .style(Style::default().fg(MUTED))
            .alignment(Alignment::Center)
            .block(Block::default().padding(ratatui::widgets::Padding::uniform(1)));
        frame.render_widget(paragraph, inner);
        return;
    };

    let label = |text: &str| {
        Span::styled(
            format!("{:<11}", text),
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        )
    };
    let value = |text: String| Span::styled(text, Style::default().fg(Color::White));

    let mut top_lines: Vec<Line> = Vec::new();
    top_lines.push(Line::from(vec![Span::styled(
        status.gpu.name.clone(),
        Style::default()
            .fg(Color::White)
            .add_modifier(Modifier::BOLD),
    )]));
    let mut meta = vec![
        Span::styled(status.gpu.vendor.label(), Style::default().fg(ACCENT)),
        Span::styled(
            format!("  •  {}", status.gpu.vendor_id.as_deref().unwrap_or("?")),
            Style::default().fg(MUTED),
        ),
    ];
    if let Some(device) = &status.gpu.device_id {
        meta.push(Span::styled(
            format!(":{device}"),
            Style::default().fg(MUTED),
        ));
    }
    if let Some(date) = &status.gpu.driver_date {
        meta.push(Span::styled(
            "  •  Driver date ",
            Style::default().fg(MUTED),
        ));
        meta.push(Span::styled(date.clone(), Style::default().fg(Color::Gray)));
    }
    top_lines.push(Line::from(meta));
    top_lines.push(Line::from(""));

    let installed_value = match (&status.normalized_version, status.gpu.driver_version.trim()) {
        (Some(norm), raw) if raw.is_empty() || norm == raw => norm.clone(),
        (Some(norm), raw) => format!("{norm}  ({raw})"),
        (None, "") => "Unknown".to_string(),
        (None, raw) => raw.to_string(),
    };
    top_lines.push(Line::from(vec![label("Installed"), value(installed_value)]));

    if let Some(driver) = &status.latest {
        top_lines.push(Line::from(vec![
            label("Latest"),
            Span::styled(
                driver.version.clone(),
                Style::default().fg(WARN).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  {}", driver.name),
                Style::default().fg(Color::White),
            ),
        ]));
        let mut release_spans = vec![
            Span::styled("           ", Style::default()),
            Span::styled(
                format!(
                    "{}  •  {}",
                    if driver.release_date.is_empty() {
                        "release date unknown"
                    } else {
                        driver.release_date.as_str()
                    },
                    if driver.file_size.is_empty() {
                        "size unknown"
                    } else {
                        driver.file_size.as_str()
                    }
                ),
                Style::default().fg(Color::Gray),
            ),
        ];
        if driver.is_whql {
            release_spans.push(Span::styled("  •  WHQL", Style::default().fg(GOOD)));
        }
        if driver.is_beta {
            release_spans.push(Span::styled("  •  Beta", Style::default().fg(WARN)));
        }
        top_lines.push(Line::from(release_spans));

        if !driver.download_url.trim().is_empty() {
            let destination = download_destination(&app.download_dir, driver, status.gpu.vendor);
            if destination.exists() {
                top_lines.push(Line::from(vec![
                    label("Downloaded"),
                    Span::styled(destination.display().to_string(), Style::default().fg(GOOD)),
                ]));
            }
            top_lines.push(Line::from(vec![
                label("Download"),
                Span::styled(
                    driver.download_url.clone(),
                    Style::default().fg(Color::LightCyan),
                ),
            ]));
        } else if let Some(package) = &status.package {
            top_lines.push(Line::from(vec![
                label("Package"),
                Span::styled(
                    format!("{} ({})", package.package, package.manager.label()),
                    Style::default().fg(Color::White),
                ),
            ]));
        }
    } else {
        top_lines.push(Line::from(vec![
            label("Latest"),
            Span::styled("Not available", Style::default().fg(MUTED)),
        ]));
    }

    let (status_label, status_color) = status_badge(status.status);
    top_lines.push(Line::from(vec![
        label("Status"),
        Span::styled(
            status_label,
            Style::default()
                .fg(status_color)
                .add_modifier(Modifier::BOLD),
        ),
        status
            .latest_version()
            .map(|v| Span::styled(format!("  (latest {v})"), Style::default().fg(MUTED)))
            .unwrap_or_else(|| Span::raw("")),
    ]));
    if let Some(message) = &status.message {
        top_lines.push(Line::from(vec![
            label("Note"),
            Span::styled(message.clone(), Style::default().fg(status_color)),
        ]));
    }

    let inner_chunks = Layout::vertical([
        Constraint::Length((top_lines.len() as u16 + 1).min(inner.height.saturating_sub(3))),
        Constraint::Min(2),
    ])
    .split(inner);

    let top = Paragraph::new(Text::from(top_lines)).wrap(Wrap { trim: false });
    frame.render_widget(top, inner_chunks[0]);

    let notes_title = if cfg!(target_os = "linux") && status.package.is_some() {
        "PACKAGE NOTES"
    } else {
        "RELEASE NOTES"
    };
    let mut notes_lines: Vec<Line> = Vec::new();
    notes_lines.push(Line::from(vec![Span::styled(
        notes_title,
        Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
    )]));
    let notes_text = status
        .latest
        .as_ref()
        .map(|d| d.release_notes.trim().to_string())
        .unwrap_or_default();
    if notes_text.is_empty() {
        notes_lines.push(Line::from(Span::styled(
            status
                .message
                .clone()
                .unwrap_or_else(|| "No release notes available.".to_string()),
            Style::default().fg(MUTED),
        )));
    } else {
        for line in notes_text.lines() {
            notes_lines.push(Line::from(Span::styled(
                line.to_string(),
                Style::default().fg(Color::Gray),
            )));
        }
    }

    let notes = Paragraph::new(Text::from(notes_lines))
        .wrap(Wrap { trim: false })
        .scroll((app.notes_scroll, 0));
    frame.render_widget(notes, inner_chunks[1]);

    if app.notes_scroll > 0 {
        let hint = Paragraph::new(Line::from(Span::styled(
            format!("notes scroll: {}", app.notes_scroll),
            Style::default().fg(MUTED),
        )))
        .alignment(Alignment::Right);
        frame.render_widget(hint, inner_chunks[1]);
    }
}

fn draw_status(frame: &mut Frame, app: &App, area: Rect) {
    if app.downloading
        && let Some(progress) = &app.progress
    {
        let ratio = progress
            .total
            .map(|total| {
                if total == 0 {
                    0.0
                } else {
                    (progress.downloaded as f64 / total as f64).clamp(0.0, 1.0)
                }
            })
            .unwrap_or(0.0);
        let label = match progress.total {
            Some(total) => format!(
                "{:.1}%  {} / {}  •  {}/s",
                ratio * 100.0,
                format_bytes(progress.downloaded),
                format_bytes(total),
                format_bytes(progress.speed_bps.max(0.0) as u64)
            ),
            None => format!(
                "{}  •  {}/s",
                format_bytes(progress.downloaded),
                format_bytes(progress.speed_bps.max(0.0) as u64)
            ),
        };
        let gauge = Gauge::default()
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .border_style(Style::default().fg(ACCENT))
                    .title(" Downloading "),
            )
            .gauge_style(Style::default().fg(ACCENT).bg(Color::Indexed(236)))
            .ratio(ratio)
            .label(label);
        frame.render_widget(gauge, area);
        return;
    }

    let (text, color) = match &app.notice {
        Some(notice) => (notice.text.clone(), notice.color()),
        None => (
            if cfg!(target_os = "linux") {
                "Ready. Press i to install the driver package, r to refresh, ? for help."
                    .to_string()
            } else {
                "Ready. Press d to download, i to install, r to refresh, ? for help.".to_string()
            },
            MUTED,
        ),
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(MUTED))
        .title(Line::from(vec![
            Span::raw(" "),
            Span::styled(
                "Status",
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
        ]));
    let paragraph = Paragraph::new(Line::from(Span::styled(text, Style::default().fg(color))))
        .wrap(Wrap { trim: true })
        .block(block);
    frame.render_widget(paragraph, area);
}

fn draw_footer(frame: &mut Frame, _app: &App, area: Rect) {
    let key_style = Style::default().fg(ACCENT).add_modifier(Modifier::BOLD);
    let label_style = Style::default().fg(MUTED);
    let hints: Vec<(&str, &str)> = if cfg!(target_os = "linux") {
        vec![
            ("↑/↓", "Select"),
            ("r", "Refresh"),
            ("i", "Install"),
            ("o", "Open guide"),
            ("PgUp/PgDn", "Notes"),
            ("?", "Help"),
            ("q", "Quit"),
        ]
    } else {
        vec![
            ("↑/↓", "Select"),
            ("r", "Refresh"),
            ("d", "Download"),
            ("i", "Install"),
            ("o", "Open page"),
            ("PgUp/PgDn", "Notes"),
            ("?", "Help"),
            ("q", "Quit"),
        ]
    };
    let mut spans = Vec::new();
    for (idx, (key, label)) in hints.iter().enumerate() {
        if idx > 0 {
            spans.push(Span::styled("   ", label_style));
        }
        spans.push(Span::styled(*key, key_style));
        spans.push(Span::styled(format!(" {label}"), label_style));
    }
    let paragraph = Paragraph::new(Line::from(spans)).block(
        Block::default()
            .borders(Borders::TOP)
            .border_style(Style::default().fg(MUTED)),
    );
    frame.render_widget(paragraph, area);
}

fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    let x = area.x + (area.width.saturating_sub(width)) / 2;
    let y = area.y + (area.height.saturating_sub(height)) / 2;
    Rect::new(x, y, width, height)
}

fn draw_confirm(frame: &mut Frame, app: &App, area: Rect) {
    let Some(index) = app.confirm_install else {
        return;
    };
    let Some(status) = app.gpus.get(index) else {
        return;
    };
    let popup = centered_rect(78, 12, area);
    frame.render_widget(Clear, popup);

    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::from(vec![
        Span::styled("Install driver for ", Style::default().fg(Color::White)),
        Span::styled(
            status.gpu.name.clone(),
            Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
        ),
        Span::styled("?", Style::default().fg(Color::White)),
    ]));
    if let Some(driver) = &status.latest {
        lines.push(Line::from(vec![
            Span::styled(
                format!("{} v{}", driver.name, driver.version),
                Style::default().fg(Color::Gray),
            ),
            Span::styled(
                format!("  •  {}", driver.file_size),
                Style::default().fg(Color::Gray),
            ),
        ]));
    }
    lines.push(Line::from(""));
    if cfg!(target_os = "linux") {
        lines.push(Line::from(Span::styled(
            "The driver will be installed with the system package manager and administrator rights.",
            Style::default().fg(Color::Gray),
        )));
        if let Some(package) = &status.package {
            for command in crate::package::command_preview(package) {
                lines.push(Line::from(Span::styled(
                    format!("Command: {command}"),
                    Style::default().fg(Color::Gray),
                )));
            }
        }
    } else {
        lines.push(Line::from(Span::styled(
            "The installer will be downloaded if needed and launched with administrator rights.",
            Style::default().fg(Color::Gray),
        )));
        let destination = status
            .latest
            .as_ref()
            .map(|d| download_destination(&app.download_dir, d, status.gpu.vendor));
        if let Some(dest) = destination {
            if dest.exists() {
                lines.push(Line::from(Span::styled(
                    "The installer is already downloaded and ready to launch.",
                    Style::default().fg(GOOD),
                )));
            } else {
                lines.push(Line::from(Span::styled(
                    format!("Download folder: {}", app.download_dir.display()),
                    Style::default().fg(Color::Gray),
                )));
            }
        }
    }
    lines.push(Line::from(Span::styled(
        "A reboot may be required after installation.",
        Style::default().fg(Color::Gray),
    )));
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled(
            "[y]",
            Style::default().fg(GOOD).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" Install    ", Style::default().fg(Color::Gray)),
        Span::styled(
            "[n / Esc]",
            Style::default().fg(BAD).add_modifier(Modifier::BOLD),
        ),
        Span::styled(" Cancel", Style::default().fg(Color::Gray)),
    ]));

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(WARN))
        .title(Line::from(vec![
            Span::raw(" "),
            Span::styled(
                "Confirm Install",
                Style::default().fg(WARN).add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
        ]));
    let paragraph = Paragraph::new(Text::from(lines))
        .wrap(Wrap { trim: false })
        .block(block);
    frame.render_widget(paragraph, popup);
}

fn draw_help(frame: &mut Frame, area: Rect) {
    let popup = centered_rect(70, 22, area);
    frame.render_widget(Clear, popup);

    let key_style = Style::default().fg(ACCENT).add_modifier(Modifier::BOLD);
    let text_style = Style::default().fg(Color::Gray);
    let mut entries: Vec<(&str, &str)> = vec![
        ("↑/↓ or j/k", "Select a GPU"),
        ("Home/End or g/G", "Jump to first/last GPU"),
        ("r", "Refresh GPU and driver information"),
    ];
    if cfg!(target_os = "linux") {
        entries.push((
            "i or Enter",
            "Install the driver package with the system package manager (with confirmation)",
        ));
    } else {
        entries.push(("d", "Download latest driver for selected GPU"));
        entries.push(("D", "Force re-download of latest driver"));
        entries.push(("i or Enter", "Download and launch installer (UAC prompt)"));
    }
    let (open_desc, scroll_desc) = if cfg!(target_os = "linux") {
        (
            "Open driver guide or package page in browser",
            "Scroll driver/package notes",
        )
    } else {
        (
            "Open release/download page in browser",
            "Scroll release notes",
        )
    };
    entries.extend([
        ("o", open_desc),
        ("PgUp/PgDn or [ ]", scroll_desc),
        ("?", "Show / hide this help"),
        ("q or Esc", "Quit"),
    ]);
    let mut lines: Vec<Line> = Vec::new();
    for (key, desc) in entries {
        lines.push(Line::from(vec![
            Span::styled(format!("{:<18}", key), key_style),
            Span::styled(desc, text_style),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        if cfg!(target_os = "linux") {
            "Automatic package updates support NVIDIA, AMD, and Intel GPUs on Arch-based and Debian-based distributions."
        } else {
            "Automatic lookups support NVIDIA, AMD, and Intel GPUs."
        },
        Style::default().fg(MUTED),
    )));

    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT))
        .title(Line::from(vec![
            Span::raw(" "),
            Span::styled(
                "Help — Keybindings",
                Style::default().fg(ACCENT).add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
        ]));
    let paragraph = Paragraph::new(Text::from(lines))
        .wrap(Wrap { trim: false })
        .block(block);
    frame.render_widget(paragraph, popup);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::DriverInfo;
    use crate::gpu::{Gpu, Vendor};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn sample_status(status: UpdateStatus) -> GpuStatus {
        let has_latest = matches!(
            status,
            UpdateStatus::UpToDate | UpdateStatus::UpdateAvailable
        );
        let latest = if has_latest {
            Some(DriverInfo {
                id: "1".into(),
                name: "GeForce Game Ready Driver".into(),
                version: "621.47".into(),
                release_date: "Tue Dec 01, 2026".into(),
                file_size: "1.04 GB".into(),
                download_url: "https://example.com/621.47.exe".into(),
                details_url: "https://example.com/details/1".into(),
                release_notes: "Game Ready\n- Fixed a bug".into(),
                is_beta: false,
                is_whql: true,
                product_family: Some("GeForce RTX 3060".into()),
                os_name: Some("Windows 11".into()),
            })
        } else {
            None
        };
        GpuStatus {
            gpu: Gpu {
                index: 1,
                name: "NVIDIA GeForce RTX 3060".into(),
                vendor: Vendor::Nvidia,
                vendor_id: Some("10DE".into()),
                device_id: Some("2504".into()),
                subsystem_id: None,
                subvendor_id: None,
                pnp_id: "PCI\\VEN_10DE&DEV_2504".into(),
                adapter_compatibility: "NVIDIA".into(),
                driver_version: "32.0.16.2147".into(),
                driver_date: Some("2026-11-28".into()),
                physical: true,
            },
            normalized_version: Some("621.47".into()),
            installed_version: "621.47".into(),
            latest,
            status,
            message: if status == UpdateStatus::UpdateAvailable {
                Some("Update available: 621.47 -> 700.00".into())
            } else {
                None
            },
            package: None,
        }
    }

    fn render_app(app: &mut App, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| draw(frame, app)).unwrap();
        let buffer = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buffer.area.height {
            for x in 0..buffer.area.width {
                out.push_str(buffer[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn renders_dashboard_with_gpu_details() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut app = App::new(tx);
        app.loading = false;
        app.gpus = vec![sample_status(UpdateStatus::UpdateAvailable)];
        app.notice = Some(Notice::info("Ready"));
        let rendered = render_app(&mut app, 120, 36);
        assert!(rendered.contains("GPU Driver Updater"));
        assert!(rendered.contains("NVIDIA GeForce RTX 3060"));
        assert!(rendered.contains("Update available"));
        assert!(rendered.contains("RELEASE NOTES"));
        assert!(rendered.contains("621.47"));
    }

    #[test]
    fn renders_confirm_dialog() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut app = App::new(tx);
        app.loading = false;
        app.gpus = vec![sample_status(UpdateStatus::UpToDate)];
        app.confirm_install = Some(0);
        let rendered = render_app(&mut app, 120, 36);
        assert!(rendered.contains("Confirm Install"));
        assert!(rendered.contains("[y] Install"));
    }

    #[test]
    fn renders_loading_state() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut app = App::new(tx);
        let rendered = render_app(&mut app, 100, 30);
        assert!(rendered.contains("Scanning display adapters"));
    }
}
