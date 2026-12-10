mod input;
mod ui;

use crate::config::{
    load_config, save_config, Config, FailurePolicy, StepCondition, StepType, Workflow,
    WorkflowStep,
};
use crate::desktop::{find_desktop_file, scan_desktop_entries, DesktopEntry};
use crate::health::validate_workflow_steps;
use crate::launcher::{
    capture_open_clients, execute_step, get_active_monitors, get_launch_status,
    is_workflow_running, launch_workflow_with_policy, set_is_tui, status_version, LaunchStatus,
};
use input::{FormField, TextInput};

use crossterm::{
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{backend::CrosstermBackend, widgets::ListState, Terminal};
use std::collections::HashMap;
use std::io;
use std::time::Duration;

const WORKFLOW_TEMPLATE_OPTIONS: &[&str] = &[
    "1. Create Blank Workflow",
    "2. Preset: Deep Coding",
    "3. Preset: Gaming Mode",
    "4. Preset: Content Creation",
    "5. Preset: System Maintenance",
];

const WORKFLOW_PRESETS: &[&str] = &[
    "Deep Coding",
    "Gaming Mode",
    "Content Creation",
    "System Maintenance",
];

const STEP_TYPE_OPTIONS: &[&str] = &[
    "1. Launch Desktop Application",
    "2. Launch Custom Window Command",
    "3. Run Shell Command / Script",
    "4. Send Hyprland Dispatch Command",
    "5. Wait / Delay (ms)",
    "6. Send Desktop Notification",
    "7. Wait for Window Class",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActivePane {
    Workflows,
    Steps,
}

pub(crate) struct IndexedApp {
    pub entry: DesktopEntry,
    pub name_lower: String,
    pub filename_lower: String,
}

impl IndexedApp {
    fn from_entry(entry: DesktopEntry) -> Self {
        let name_lower = entry.name.to_lowercase();
        let filename_lower = entry.filename.to_lowercase();
        Self {
            entry,
            name_lower,
            filename_lower,
        }
    }
}

pub(crate) enum SelectKind {
    WorkflowTemplate,
    StepType,
}

pub(crate) enum FormKind {
    NewWorkflow,
    SnapshotWorkflow,
    RenameWorkflow { old_name: String },
    CloneWorkflow { old_name: String },
    AddLaunchCommand,
    AddScript,
    AddDispatch,
    EditDispatch { step_idx: usize },
    AddWait,
    EditWait { step_idx: usize },
    WaitForWindow { step_idx: Option<usize> },
    Notify { step_idx: Option<usize> },
    EditLaunch { step_idx: usize },
    EditScript { step_idx: usize },
    EditConditions { step_idx: usize },
}

pub(crate) struct FormModal {
    pub kind: FormKind,
    pub title: &'static str,
    pub fields: Vec<FormField>,
    pub active: usize,
}

impl FormModal {
    fn new(kind: FormKind, title: &'static str, fields: Vec<FormField>) -> Self {
        Self {
            kind,
            title,
            fields,
            active: 0,
        }
    }

    fn focus_field(&mut self, next: usize) {
        self.active = next;
        if let Some(FormField::Text { input, .. }) = self.fields.get_mut(self.active) {
            input.move_end();
        }
    }
}

pub(crate) enum Modal {
    None,
    Select {
        kind: SelectKind,
        title: &'static str,
        options: &'static [&'static str],
        selected: usize,
    },
    Form(FormModal),
    AppSearch {
        query: TextInput,
        filtered: Vec<usize>,
        selected: usize,
    },
    HealthReport {
        reports: Vec<String>,
        scroll: usize,
    },
}

pub(crate) struct App {
    pub config: Config,
    pub workflow_names: Vec<String>,
    pub workflow_state: ListState,
    pub step_state: ListState,
    pub active_pane: ActivePane,
    pub modal: Modal,
    pub apps_cache: Option<Vec<IndexedApp>>,
    desktop_exists_cache: HashMap<String, bool>,
    pub last_status: Option<LaunchStatus>,
    last_status_ver: u64,
    launch_pending: bool,
    dirty: bool,
}

impl App {
    fn new(config: Config) -> Self {
        let mut app = Self {
            config,
            workflow_names: Vec::new(),
            workflow_state: ListState::default(),
            step_state: ListState::default(),
            active_pane: ActivePane::Workflows,
            modal: Modal::None,
            apps_cache: None,
            desktop_exists_cache: HashMap::new(),
            last_status: None,
            last_status_ver: u64::MAX,
            launch_pending: false,
            dirty: true,
        };
        let active = app.config.active_workflow.clone();
        app.sync_workflows(Some(&active));
        app.refresh_status();
        app
    }

    fn sync_workflows(&mut self, select_name: Option<&str>) {
        self.workflow_names = self.config.workflows.keys().cloned().collect();
        self.workflow_names.sort();

        if self.workflow_names.is_empty() {
            self.workflow_state.select(None);
        } else if let Some(target) = select_name {
            let pos = self
                .workflow_names
                .iter()
                .position(|w| w == target)
                .unwrap_or(0);
            self.workflow_state.select(Some(pos));
        } else {
            let clamped = self
                .workflow_state
                .selected()
                .map_or(0, |i| i.min(self.workflow_names.len() - 1));
            self.workflow_state.select(Some(clamped));
        }
        self.clamp_step_selection();
    }

    fn clamp_step_selection(&mut self) {
        let len = self.selected_steps().len();
        if len == 0 {
            self.step_state.select(None);
        } else {
            let idx = self.step_state.selected().map_or(0, |i| i.min(len - 1));
            self.step_state.select(Some(idx));
        }
    }

    pub(crate) fn selected_workflow_name(&self) -> Option<&str> {
        self.workflow_state
            .selected()
            .and_then(|i| self.workflow_names.get(i))
            .map(String::as_str)
    }

    pub(crate) fn selected_steps(&self) -> &[WorkflowStep] {
        self.selected_workflow_name()
            .and_then(|name| self.config.workflows.get(name))
            .map(|w| w.steps.as_slice())
            .unwrap_or(&[])
    }

    pub(crate) fn desktop_exists(&mut self, desktop: &str) -> bool {
        if let Some(&cached) = self.desktop_exists_cache.get(desktop) {
            return cached;
        }
        let exists = self
            .apps_cache
            .as_ref()
            .is_some_and(|apps| apps.iter().any(|a| a.entry.filename == desktop))
            || find_desktop_file(desktop).is_some();
        self.desktop_exists_cache
            .insert(desktop.to_string(), exists);
        exists
    }

    fn ensure_apps_loaded(&mut self) -> &[IndexedApp] {
        self.apps_cache.get_or_insert_with(|| {
            scan_desktop_entries()
                .into_iter()
                .map(IndexedApp::from_entry)
                .collect()
        })
    }

    fn refresh_status(&mut self) -> bool {
        let ver = status_version();
        if ver == self.last_status_ver {
            return false;
        }
        self.last_status_ver = ver;
        self.launch_pending = false;
        self.last_status = get_launch_status().lock().ok().and_then(|g| g.clone());
        self.dirty = true;
        true
    }

    fn save(&self) {
        let _ = save_config(&self.config);
    }

    fn push_step(&mut self, step_type: StepType) {
        let Some(name) = self.selected_workflow_name().map(str::to_string) else {
            return;
        };
        if let Some(wf) = self.config.workflows.get_mut(&name) {
            wf.steps.push(WorkflowStep {
                step_type,
                condition: None,
            });
            let last = wf.steps.len() - 1;
            self.save();
            self.active_pane = ActivePane::Steps;
            self.step_state.select(Some(last));
        }
    }

    fn replace_step(&mut self, idx: usize, step_type: StepType) {
        let Some(name) = self.selected_workflow_name().map(str::to_string) else {
            return;
        };
        if let Some(step) = self
            .config
            .workflows
            .get_mut(&name)
            .and_then(|w| w.steps.get_mut(idx))
        {
            step.step_type = step_type;
            self.save();
        }
    }

    fn open_step_type(&mut self, index: usize) {
        self.modal = match index {
            0 => {
                let count = self.ensure_apps_loaded().len();
                Modal::AppSearch {
                    query: TextInput::empty(),
                    filtered: (0..count).collect(),
                    selected: 0,
                }
            }
            1 => Modal::Form(FormModal::new(
                FormKind::AddLaunchCommand,
                " Launch Command ",
                vec![FormField::text("Command", "")],
            )),
            2 => Modal::Form(FormModal::new(
                FormKind::AddScript,
                " Run Script ",
                vec![FormField::text("Command", "")],
            )),
            3 => Modal::Form(FormModal::new(
                FormKind::AddDispatch,
                " Hyprland Dispatch ",
                vec![FormField::text("Command", "")],
            )),
            4 => Modal::Form(FormModal::new(
                FormKind::AddWait,
                " Wait Delay ",
                vec![FormField::digits("Duration ms", "")],
            )),
            5 => Modal::Form(FormModal::new(
                FormKind::Notify { step_idx: None },
                " Add Notification ",
                vec![
                    FormField::text("Title", ""),
                    FormField::text("Body", ""),
                ],
            )),
            _ => Modal::Form(FormModal::new(
                FormKind::WaitForWindow { step_idx: None },
                " Wait for Window ",
                vec![
                    FormField::text("Class", ""),
                    FormField::digits("Timeout ms", "15000"),
                ],
            )),
        };
    }

    fn open_step_editor(&mut self, idx: usize) {
        let Some(step) = self.selected_steps().get(idx).cloned() else {
            return;
        };
        self.modal = Modal::Form(match step.step_type {
            StepType::Launch {
                desktop,
                workspace,
                silent,
                monitor_cond,
                terminal,
                parallel,
            } => {
                let mut monitors = vec!["None".to_string()];
                for m in get_active_monitors() {
                    if !monitors.contains(&m) {
                        monitors.push(m);
                    }
                }
                let (mut mon_idx, mut ws_true, mut ws_false) = (0, String::new(), String::new());
                if let Some(cond) = monitor_cond {
                    if let Some((m, rest)) = cond.split_once('?') {
                        if let Some((t, f)) = rest.split_once(':') {
                            let m = m.trim().to_string();
                            ws_true = t.trim().to_string();
                            ws_false = f.trim().to_string();
                            mon_idx = monitors.iter().position(|x| x == &m).unwrap_or_else(|| {
                                monitors.push(m);
                                monitors.len() - 1
                            });
                        }
                    }
                }
                FormModal::new(
                    FormKind::EditLaunch { step_idx: idx },
                    " Edit Launch Step ",
                    vec![
                        FormField::text("Desktop", desktop),
                        FormField::text("Workspace", workspace.unwrap_or_default()),
                        FormField::cycle("Monitor", monitors, mon_idx),
                        FormField::text("WS (conn)", ws_true),
                        FormField::text("WS (disc)", ws_false),
                        FormField::toggle("Silent", silent.unwrap_or(false)),
                        FormField::toggle("Terminal", terminal.unwrap_or(false)),
                        FormField::toggle("Parallel", parallel),
                    ],
                )
            }
            StepType::RunScript {
                command,
                dir,
                terminal,
            } => FormModal::new(
                FormKind::EditScript { step_idx: idx },
                " Edit Script Step ",
                vec![
                    FormField::text("Command", command),
                    FormField::text("Directory", dir.unwrap_or_default()),
                    FormField::toggle("Terminal", terminal.unwrap_or(false)),
                ],
            ),
            StepType::Dispatch { command } => FormModal::new(
                FormKind::EditDispatch { step_idx: idx },
                " Edit Dispatch Step ",
                vec![FormField::text("Command", command)],
            ),
            StepType::Wait { ms } => FormModal::new(
                FormKind::EditWait { step_idx: idx },
                " Edit Wait Step ",
                vec![FormField::digits("Duration ms", ms.to_string())],
            ),
            StepType::WaitForWindow { class, timeout_ms } => FormModal::new(
                FormKind::WaitForWindow {
                    step_idx: Some(idx),
                },
                " Edit Wait for Window ",
                vec![
                    FormField::text("Class", class),
                    FormField::digits("Timeout ms", timeout_ms.to_string()),
                ],
            ),
            StepType::Notify { title, body } => FormModal::new(
                FormKind::Notify {
                    step_idx: Some(idx),
                },
                " Edit Notification ",
                vec![
                    FormField::text("Title", title),
                    FormField::text("Body", body),
                ],
            ),
        });
    }

    fn choose_preset(&mut self, preset_name: &str) {
        if let Some(wf) = preset_workflow(preset_name) {
            let name = wf.name.clone();
            if !self.config.workflows.contains_key(&name) {
                self.config.workflows.insert(name.clone(), wf);
                self.save();
            }
            self.sync_workflows(Some(&name));
        }
    }

    fn handle_key(&mut self, key: KeyEvent) -> bool {
        if !matches!(self.modal, Modal::None) {
            self.handle_modal_key(key);
            return false;
        }
        match self.active_pane {
            ActivePane::Workflows => self.handle_workflows_key(key),
            ActivePane::Steps => self.handle_steps_key(key),
        }
    }

    fn handle_workflows_key(&mut self, key: KeyEvent) -> bool {
        match key.code {
            KeyCode::Char('q') => return true,
            KeyCode::Char('1') => {
                self.active_pane = ActivePane::Workflows;
            }
            KeyCode::Char('2') | KeyCode::Tab | KeyCode::Right | KeyCode::Char('l') => {
                self.active_pane = ActivePane::Steps;
                self.clamp_step_selection();
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if let Some(sel) = self.workflow_state.selected().filter(|&s| s > 0) {
                    self.workflow_state.select(Some(sel - 1));
                    self.clamp_step_selection();
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if let Some(sel) = self
                    .workflow_state
                    .selected()
                    .filter(|&s| s + 1 < self.workflow_names.len())
                {
                    self.workflow_state.select(Some(sel + 1));
                    self.clamp_step_selection();
                }
            }
            KeyCode::Char(' ') => {
                if let Some(name) = self.selected_workflow_name().map(str::to_string) {
                    self.config.active_workflow = name;
                    self.save();
                }
            }
            KeyCode::Enter => {
                if !is_workflow_running() {
                    if let Some(name) = self.selected_workflow_name().map(str::to_string) {
                        self.config.active_workflow = name.clone();
                        self.save();
                        if let Some(wf) = self.config.workflows.get(&name) {
                            let steps = wf.steps.clone();
                            let policy = wf.on_error;
                            self.launch_pending = true;
                            std::thread::spawn(move || {
                                let _ = launch_workflow_with_policy(&name, &steps, policy);
                            });
                        }
                    }
                }
            }
            KeyCode::Char('p') => {
                if let Some(name) = self.selected_workflow_name().map(str::to_string) {
                    if let Some(wf) = self.config.workflows.get_mut(&name) {
                        wf.on_error = match wf.on_error {
                            FailurePolicy::Continue => FailurePolicy::Stop,
                            FailurePolicy::Stop => FailurePolicy::Continue,
                        };
                        self.save();
                    }
                }
            }
            KeyCode::Char('c') => {
                self.modal = Modal::Select {
                    kind: SelectKind::WorkflowTemplate,
                    title: " Select Workflow Template (1-5) ",
                    options: WORKFLOW_TEMPLATE_OPTIONS,
                    selected: 0,
                };
            }
            KeyCode::Char('s') => {
                self.modal = Modal::Form(FormModal::new(
                    FormKind::SnapshotWorkflow,
                    " Snapshot Hyprland Session ",
                    vec![FormField::text("Name", "snapshot")],
                ));
            }
            KeyCode::Char('r') => {
                if let Some(name) = self.selected_workflow_name().map(str::to_string) {
                    self.modal = Modal::Form(FormModal::new(
                        FormKind::RenameWorkflow {
                            old_name: name.clone(),
                        },
                        " Rename Workflow ",
                        vec![FormField::text("Name", name)],
                    ));
                }
            }
            KeyCode::Char('y') => {
                if let Some(name) = self.selected_workflow_name().map(str::to_string) {
                    self.modal = Modal::Form(FormModal::new(
                        FormKind::CloneWorkflow {
                            old_name: name.clone(),
                        },
                        " Clone Workflow ",
                        vec![FormField::text("New name", format!("{name}_copy"))],
                    ));
                }
            }
            KeyCode::Char('d') if self.workflow_names.len() > 1 => {
                if let Some(name) = self.selected_workflow_name().map(str::to_string) {
                    self.config.workflows.remove(&name);
                    if self.config.active_workflow == name {
                        if let Some(next) = self.config.workflows.keys().min().cloned() {
                            self.config.active_workflow = next;
                        }
                    }
                    self.save();
                    let active = self.config.active_workflow.clone();
                    self.sync_workflows(Some(&active));
                }
            }
            KeyCode::Char('v') => {
                if let Some(wf) = self
                    .selected_workflow_name()
                    .and_then(|n| self.config.workflows.get(n))
                {
                    let mut reports = validate_workflow_steps(&wf.steps);
                    if reports.is_empty() {
                        reports
                            .push("✔ All checks passed. No diagnostics issues found.".to_string());
                    }
                    self.modal = Modal::HealthReport { reports, scroll: 0 };
                }
            }
            _ => {}
        }
        false
    }

    fn handle_steps_key(&mut self, key: KeyEvent) -> bool {
        let reorder = key
            .modifiers
            .intersects(KeyModifiers::SHIFT | KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('q') => return true,
            KeyCode::Char('1') | KeyCode::Tab | KeyCode::Esc | KeyCode::Left | KeyCode::Char('h') => {
                self.active_pane = ActivePane::Workflows;
            }
            KeyCode::Char('2') => {
                self.active_pane = ActivePane::Steps;
            }
            KeyCode::Up | KeyCode::Char('k') => self.move_or_swap_step(-1, reorder),
            KeyCode::Down | KeyCode::Char('j') => self.move_or_swap_step(1, reorder),
            KeyCode::Char('a') => {
                self.modal = Modal::Select {
                    kind: SelectKind::StepType,
                    title: " Select Step Type (1-7) ",
                    options: STEP_TYPE_OPTIONS,
                    selected: 0,
                };
            }
            KeyCode::Char('e') => {
                if let Some(idx) = self.step_state.selected() {
                    self.open_step_editor(idx);
                }
            }
            KeyCode::Char('c') => {
                if let Some(idx) = self.step_state.selected() {
                    if let Some(step) = self.selected_steps().get(idx) {
                        let (bat_idx, proc_str, time_str) =
                            if let Some(ref cond) = step.condition {
                                let b = match cond.if_battery {
                                    Some(true) => 1,
                                    Some(false) => 2,
                                    None => 0,
                                };
                                (
                                    b,
                                    cond.if_process_not_running.clone().unwrap_or_default(),
                                    cond.if_time.clone().unwrap_or_default(),
                                )
                            } else {
                                (0, String::new(), String::new())
                            };
                        self.modal = Modal::Form(FormModal::new(
                            FormKind::EditConditions { step_idx: idx },
                            " Step Conditions ",
                            vec![
                                FormField::cycle(
                                    "Power",
                                    vec![
                                        "Any".to_string(),
                                        "Battery only".to_string(),
                                        "AC only".to_string(),
                                    ],
                                    bat_idx,
                                ),
                                FormField::text("If not run", proc_str),
                                FormField::text("Time", time_str),
                            ],
                        ));
                    }
                }
            }
            KeyCode::Char('y') => {
                if let (Some(name), Some(idx)) = (
                    self.selected_workflow_name().map(str::to_string),
                    self.step_state.selected(),
                ) {
                    if let Some(wf) = self.config.workflows.get_mut(&name) {
                        if let Some(step) = wf.steps.get(idx).cloned() {
                            wf.steps.insert(idx + 1, step);
                            self.step_state.select(Some(idx + 1));
                            self.save();
                        }
                    }
                }
            }
            KeyCode::Char('d') | KeyCode::Delete => {
                if let (Some(name), Some(idx)) = (
                    self.selected_workflow_name().map(str::to_string),
                    self.step_state.selected(),
                ) {
                    let is_empty = self
                        .config
                        .workflows
                        .get_mut(&name)
                        .map(|wf| {
                            if idx < wf.steps.len() {
                                wf.steps.remove(idx);
                            }
                            wf.steps.is_empty()
                        })
                        .unwrap_or(false);
                    if is_empty {
                        self.step_state.select(None);
                        self.active_pane = ActivePane::Workflows;
                    } else {
                        self.clamp_step_selection();
                    }
                    self.save();
                }
            }
            KeyCode::Enter => {
                if let Some(step) = self
                    .step_state
                    .selected()
                    .and_then(|i| self.selected_steps().get(i))
                    .cloned()
                {
                    std::thread::spawn(move || {
                        let _ = execute_step(&step);
                    });
                }
            }
            _ => {}
        }
        false
    }

    fn move_or_swap_step(&mut self, delta: isize, swap: bool) {
        let len = self.selected_steps().len();
        let Some(idx) = self.step_state.selected() else {
            return;
        };
        let Some(target) = idx.checked_add_signed(delta).filter(|&t| t < len) else {
            return;
        };
        if swap {
            if let Some(name) = self.selected_workflow_name().map(str::to_string) {
                if let Some(wf) = self.config.workflows.get_mut(&name) {
                    wf.steps.swap(idx, target);
                    self.save();
                }
            }
        }
        self.step_state.select(Some(target));
    }

    fn handle_modal_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Esc {
            self.modal = Modal::None;
            return;
        }

        let mut modal = std::mem::replace(&mut self.modal, Modal::None);
        let mut keep_open = true;

        match &mut modal {
            Modal::None => keep_open = false,
            Modal::Select {
                kind,
                options,
                selected,
                ..
            } => {
                let mut picked = None;
                match key.code {
                    KeyCode::Up | KeyCode::Char('k') => *selected = selected.saturating_sub(1),
                    KeyCode::Down | KeyCode::Char('j') if *selected + 1 < options.len() => {
                        *selected += 1;
                    }
                    KeyCode::Char(c @ '1'..='9') => {
                        let idx = (c as u8 - b'1') as usize;
                        if idx < options.len() {
                            picked = Some(idx);
                        }
                    }
                    KeyCode::Enter => picked = Some(*selected),
                    _ => {}
                }
                if let Some(idx) = picked {
                    match kind {
                        SelectKind::WorkflowTemplate => {
                            if idx == 0 {
                                self.modal = Modal::Form(FormModal::new(
                                    FormKind::NewWorkflow,
                                    " New Workflow ",
                                    vec![FormField::text("Name", "")],
                                ));
                                return;
                            }
                            self.choose_preset(WORKFLOW_PRESETS[idx - 1]);
                            keep_open = false;
                        }
                        SelectKind::StepType => {
                            self.open_step_type(idx);
                            return;
                        }
                    }
                }
            }
            Modal::Form(form) => match key.code {
                KeyCode::Char('p') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    if matches!(form.kind, FormKind::EditLaunch { .. }) {
                        if let Some(FormField::Toggle { value, .. }) = form.fields.get_mut(7) {
                            *value = !*value;
                        }
                    }
                }
                KeyCode::Tab | KeyCode::Down if form.fields.len() > 1 => {
                    let next = (form.active + 1) % form.fields.len();
                    form.focus_field(next);
                }
                KeyCode::Up if form.fields.len() > 1 => {
                    let prev = (form.active + form.fields.len() - 1) % form.fields.len();
                    form.focus_field(prev);
                }
                KeyCode::Enter => {
                    if self.submit_form(form) {
                        keep_open = false;
                    }
                }
                _ => {
                    if let Some(field) = form.fields.get_mut(form.active) {
                        field.handle_key(key);
                    }
                }
            },
            Modal::AppSearch {
                query,
                filtered,
                selected,
            } => match key.code {
                KeyCode::Up => *selected = selected.saturating_sub(1),
                KeyCode::Down if *selected + 1 < filtered.len() => *selected += 1,
                KeyCode::Enter => {
                    let chosen = filtered
                        .get((*selected).min(filtered.len().saturating_sub(1)))
                        .and_then(|&idx| self.apps_cache.as_deref()?.get(idx))
                        .map(|a| a.entry.filename.clone());
                    if let Some(desktop) = chosen {
                        self.push_step(StepType::Launch {
                            desktop,
                            workspace: None,
                            silent: Some(false),
                            monitor_cond: None,
                            terminal: None,
                            parallel: false,
                        });
                    }
                    keep_open = false;
                }
                _ => {
                    if query.handle_key(key) {
                        let apps = self.apps_cache.as_deref().unwrap_or(&[]);
                        *filtered = search_desktop_apps(apps, &query.value);
                        *selected = 0;
                    }
                }
            },
            Modal::HealthReport { reports, scroll } => match key.code {
                KeyCode::Enter => keep_open = false,
                KeyCode::Up | KeyCode::Char('k') => *scroll = scroll.saturating_sub(1),
                KeyCode::Down | KeyCode::Char('j') if *scroll + 1 < reports.len() => {
                    *scroll += 1;
                }
                _ => {}
            },
        }

        if keep_open {
            self.modal = modal;
        }
    }

    /// Applies a submitted form. Returns `true` to close the modal.
    fn submit_form(&mut self, form: &FormModal) -> bool {
        let f = &form.fields;
        match &form.kind {
            FormKind::NewWorkflow => {
                if let Some(name) = f[0].as_text().non_empty_trimmed() {
                    self.config.workflows.insert(
                        name.clone(),
                        Workflow {
                            name: name.clone(),
                            description: None,
                            project_path: None,
                            on_error: FailurePolicy::Continue,
                            steps: Vec::new(),
                        },
                    );
                    self.save();
                    self.sync_workflows(Some(&name));
                }
                true
            }
            FormKind::SnapshotWorkflow => {
                if let Some(name) = f[0].as_text().non_empty_trimmed() {
                    let clients = capture_open_clients();
                    let apps = self.ensure_apps_loaded();
                    let mut seen = std::collections::HashSet::new();
                    let mut steps = Vec::new();
                    for client in clients {
                        let desktop = match_client_to_desktop(&client.class, &client.initial_class, apps);
                        if !seen.insert((desktop.clone(), client.workspace.clone())) {
                            continue;
                        }
                        steps.push(WorkflowStep {
                            step_type: StepType::Launch {
                                desktop,
                                workspace: client.workspace,
                                silent: Some(false),
                                monitor_cond: None,
                                terminal: None,
                                parallel: true,
                            },
                            condition: None,
                        });
                    }
                    self.config.workflows.insert(
                        name.clone(),
                        Workflow {
                            name: name.clone(),
                            description: Some("Captured from active Hyprland session".to_string()),
                            project_path: None,
                            on_error: FailurePolicy::Continue,
                            steps,
                        },
                    );
                    self.save();
                    self.sync_workflows(Some(&name));
                }
                true
            }
            FormKind::RenameWorkflow { old_name } => {
                let new_name = f[0].as_text().trimmed();
                if !new_name.is_empty() && new_name != old_name {
                    if let Some(mut wf) = self.config.workflows.remove(old_name) {
                        let new_name = new_name.to_string();
                        wf.name = new_name.clone();
                        self.config.workflows.insert(new_name.clone(), wf);
                        if self.config.active_workflow == *old_name {
                            self.config.active_workflow = new_name.clone();
                        }
                        self.save();
                        self.sync_workflows(Some(&new_name));
                    }
                }
                true
            }
            FormKind::CloneWorkflow { old_name } => {
                let new_name = f[0].as_text().trimmed();
                if !new_name.is_empty() && new_name != old_name {
                    if let Some(mut wf) = self.config.workflows.get(old_name).cloned() {
                        let new_name = new_name.to_string();
                        wf.name = new_name.clone();
                        self.config.workflows.insert(new_name.clone(), wf);
                        self.save();
                        self.sync_workflows(Some(&new_name));
                    }
                }
                true
            }
            FormKind::AddLaunchCommand => {
                if let Some(desktop) = f[0].as_text().non_empty_trimmed() {
                    self.push_step(StepType::Launch {
                        desktop,
                        workspace: None,
                        silent: Some(false),
                        monitor_cond: None,
                        terminal: None,
                        parallel: false,
                    });
                }
                true
            }
            FormKind::AddScript => {
                if let Some(command) = f[0].as_text().non_empty_trimmed() {
                    self.push_step(StepType::RunScript {
                        command,
                        dir: None,
                        terminal: None,
                    });
                }
                true
            }
            FormKind::AddDispatch => {
                if let Some(command) = f[0].as_text().non_empty_trimmed() {
                    self.push_step(StepType::Dispatch { command });
                }
                true
            }
            FormKind::EditDispatch { step_idx } => {
                self.replace_step(
                    *step_idx,
                    StepType::Dispatch {
                        command: f[0].as_text().trimmed().to_string(),
                    },
                );
                true
            }
            FormKind::AddWait => {
                if let Ok(ms) = f[0].as_text().trimmed().parse::<u64>() {
                    self.push_step(StepType::Wait { ms });
                }
                true
            }
            FormKind::EditWait { step_idx } => {
                if let Ok(ms) = f[0].as_text().trimmed().parse::<u64>() {
                    self.replace_step(*step_idx, StepType::Wait { ms });
                }
                true
            }
            FormKind::WaitForWindow { step_idx } => {
                let class = f[0].as_text().trimmed();
                let Ok(timeout_ms) = f[1].as_text().trimmed().parse::<u64>() else {
                    return false;
                };
                if class.is_empty() || timeout_ms == 0 {
                    return false;
                }
                let step_type = StepType::WaitForWindow {
                    class: class.to_string(),
                    timeout_ms,
                };
                match *step_idx {
                    Some(idx) => self.replace_step(idx, step_type),
                    None => self.push_step(step_type),
                }
                true
            }
            FormKind::Notify { step_idx } => {
                let title = f[0].as_text().trimmed().to_string();
                let body = f[1].as_text().trimmed().to_string();
                if step_idx.is_some() || !title.is_empty() {
                    let step_type = StepType::Notify { title, body };
                    match *step_idx {
                        Some(idx) => self.replace_step(idx, step_type),
                        None => self.push_step(step_type),
                    }
                }
                true
            }
            FormKind::EditLaunch { step_idx } => {
                let (_, mon) = f[2].as_cycle();
                let monitor_cond = (mon != "None").then(|| {
                    format!("{mon}?{}:{}", f[3].as_text().trimmed(), f[4].as_text().trimmed())
                });
                self.replace_step(
                    *step_idx,
                    StepType::Launch {
                        desktop: f[0].as_text().trimmed().to_string(),
                        workspace: f[1].as_text().non_empty_trimmed(),
                        silent: Some(f[5].as_bool()),
                        monitor_cond,
                        terminal: Some(f[6].as_bool()),
                        parallel: f[7].as_bool(),
                    },
                );
                true
            }
            FormKind::EditScript { step_idx } => {
                self.replace_step(
                    *step_idx,
                    StepType::RunScript {
                        command: f[0].as_text().trimmed().to_string(),
                        dir: f[1].as_text().non_empty_trimmed(),
                        terminal: Some(f[2].as_bool()),
                    },
                );
                true
            }
            FormKind::EditConditions { step_idx } => {
                let (bat_idx, _) = f[0].as_cycle();
                let if_battery = match bat_idx {
                    1 => Some(true),
                    2 => Some(false),
                    _ => None,
                };
                let if_process = f[1].as_text().non_empty_trimmed();
                let if_time = f[2].as_text().non_empty_trimmed();
                let cond = (if_battery.is_some() || if_process.is_some() || if_time.is_some())
                    .then_some(StepCondition {
                        if_battery,
                        if_process_not_running: if_process,
                        if_time,
                    });
                if let Some(name) = self.selected_workflow_name().map(str::to_string) {
                    if let Some(step) = self
                        .config
                        .workflows
                        .get_mut(&name)
                        .and_then(|w| w.steps.get_mut(*step_idx))
                    {
                        step.condition = cond;
                        self.save();
                    }
                }
                true
            }
        }
    }
}

pub fn run_tui() -> Result<(), Box<dyn std::error::Error>> {
    set_is_tui(true);
    let config = load_config()?;

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(stdout))?;

    let mut app = App::new(config);
    let res = run_event_loop(&mut terminal, &mut app);

    let _ = disable_raw_mode();
    let _ = execute!(terminal.backend_mut(), LeaveAlternateScreen);
    let _ = terminal.show_cursor();
    set_is_tui(false);

    if let Err(err) = res {
        eprintln!("TUI Error: {err:?}");
    }
    Ok(())
}

fn run_event_loop<B: ratatui::backend::Backend>(
    terminal: &mut Terminal<B>,
    app: &mut App,
) -> io::Result<()>
where
    io::Error: From<B::Error>,
{
    loop {
        app.refresh_status();

        if app.dirty {
            let mut cursor_pos = None;
            terminal.draw(|f| {
                cursor_pos = ui::render(f, app);
            })?;
            if let Some(pos) = cursor_pos {
                terminal.show_cursor()?;
                terminal.set_cursor_position(pos)?;
            } else {
                terminal.hide_cursor()?;
            }
            app.dirty = false;
        }

        // Catch any status update that landed during rendering before blocking.
        if status_version() != app.last_status_ver {
            continue;
        }

        // Block with 0% CPU when idle; poll lightly only while a background workflow runs.
        let ev = if is_workflow_running() || app.launch_pending {
            if event::poll(Duration::from_millis(80))? {
                Some(event::read()?)
            } else {
                None
            }
        } else {
            Some(event::read()?)
        };

        if let Some(ev) = ev {
            match ev {
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    if app.handle_key(key) {
                        return Ok(());
                    }
                    app.dirty = true;
                }
                Event::Resize(_, _) => app.dirty = true,
                _ => {}
            }
        }
    }
}

/// Zero-allocation single-pass fuzzy/substring scorer on pre-lowercased strings.
fn app_match_score(candidate_lower: &str, query_lower: &str) -> Option<usize> {
    if query_lower.is_empty() {
        return Some(0);
    }
    if let Some(byte_pos) = candidate_lower.find(query_lower) {
        return Some(if byte_pos == 0 {
            query_lower.len()
        } else {
            20 + byte_pos
        });
    }

    let mut chars = candidate_lower.chars().enumerate();
    let mut first_match: Option<usize> = None;
    let mut prev_match: Option<usize> = None;
    let mut gaps = 0usize;

    for qch in query_lower.chars() {
        let (pos, _) = chars.find(|&(_, ch)| ch == qch)?;
        first_match.get_or_insert(pos);
        if let Some(prev) = prev_match {
            gaps += pos.saturating_sub(prev + 1);
        }
        prev_match = Some(pos);
    }

    Some(100 + first_match.unwrap_or(0) * 2 + gaps)
}

fn search_desktop_apps(apps: &[IndexedApp], query: &str) -> Vec<usize> {
    let query_lower = query.trim().to_lowercase();
    if query_lower.is_empty() {
        return (0..apps.len()).collect();
    }

    let mut scored: Vec<(usize, usize)> = apps
        .iter()
        .enumerate()
        .filter_map(|(idx, app)| {
            let s1 = app_match_score(&app.name_lower, &query_lower);
            let s2 = app_match_score(&app.filename_lower, &query_lower);
            match (s1, s2) {
                (Some(a), Some(b)) => Some((a.min(b), idx)),
                (Some(a), None) | (None, Some(a)) => Some((a, idx)),
                (None, None) => None,
            }
        })
        .collect();

    scored.sort_by(|&(sa, ia), &(sb, ib)| {
        sa.cmp(&sb)
            .then_with(|| apps[ia].name_lower.cmp(&apps[ib].name_lower))
    });
    scored.into_iter().map(|(_, idx)| idx).collect()
}

fn match_client_to_desktop(class: &str, initial_class: &str, apps: &[IndexedApp]) -> String {
    let targets = [class, initial_class];
    let matches_any = |candidate: &str| {
        !candidate.is_empty()
            && targets.iter().any(|t| {
                !t.is_empty()
                    && (t.eq_ignore_ascii_case(candidate)
                        || t.rsplit('.')
                            .next()
                            .is_some_and(|tail| tail.eq_ignore_ascii_case(candidate)))
            })
    };

    if let Some(app) = apps.iter().find(|a| {
        a.entry
            .startup_wm_class
            .as_deref()
            .is_some_and(&matches_any)
            || a.entry
                .filename
                .strip_suffix(".desktop")
                .is_some_and(&matches_any)
            || a.entry
                .exec
                .first()
                .and_then(|e| std::path::Path::new(e).file_name().and_then(|s| s.to_str()))
                .is_some_and(&matches_any)
    }) {
        return app.entry.filename.clone();
    }

    if !class.is_empty() {
        class.to_string()
    } else {
        initial_class.to_string()
    }
}

fn preset_workflow(preset_name: &str) -> Option<Workflow> {
    let step = |step_type| WorkflowStep {
        step_type,
        condition: None,
    };
    let launch = |desktop: &str, ws: Option<&str>, silent: bool, parallel: bool| {
        step(StepType::Launch {
            desktop: desktop.to_string(),
            workspace: ws.map(String::from),
            silent: Some(silent),
            monitor_cond: None,
            terminal: None,
            parallel,
        })
    };
    let notify = |title: &str, body: &str| {
        step(StepType::Notify {
            title: title.to_string(),
            body: body.to_string(),
        })
    };
    let script = |command: &str| {
        step(StepType::RunScript {
            command: command.to_string(),
            dir: None,
            terminal: None,
        })
    };

    match preset_name {
        "Deep Coding" => Some(Workflow {
            name: "Deep Coding".to_string(),
            description: Some("Workplace with editor and browser focus".to_string()),
            project_path: None,
            on_error: FailurePolicy::Continue,
            steps: vec![
                notify("Deep Coding", "Entering development space..."),
                launch("firefox.desktop", Some("1"), false, true),
                launch("kitty.desktop", Some("2"), true, true),
                step(StepType::Wait { ms: 500 }),
                step(StepType::Dispatch {
                    command: r#"hl.dsp.focus({ workspace = "2" })"#.to_string(),
                }),
            ],
        }),
        "Gaming Mode" => Some(Workflow {
            name: "Gaming Mode".to_string(),
            description: Some("Optimize effects and boot Steam".to_string()),
            project_path: None,
            on_error: FailurePolicy::Continue,
            steps: vec![
                notify("Gaming Mode", "Disabling decorations and launching steam..."),
                script("hyprctl keyword decoration:blur:enabled false"),
                script("hyprctl keyword decoration:shadow:enabled false"),
                launch("steam.desktop", Some("4"), false, false),
            ],
        }),
        "Content Creation" => Some(Workflow {
            name: "Content Creation".to_string(),
            description: Some("Studio environment for recording and notes".to_string()),
            project_path: None,
            on_error: FailurePolicy::Continue,
            steps: vec![
                notify("Media Studio", "Booting video studio..."),
                launch("obsidian.desktop", Some("3"), false, true),
                launch("obs.desktop", Some("3"), true, true),
            ],
        }),
        "System Maintenance" => Some(Workflow {
            name: "System Maintenance".to_string(),
            description: Some("Runs system updates and cache cleaning".to_string()),
            project_path: None,
            on_error: FailurePolicy::Continue,
            steps: vec![
                notify("Maintenance", "Running system updates..."),
                launch("kitty -e yay -Syu", None, false, false),
                script("rm -rf ~/.cache/thumbnails/*"),
            ],
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use input::truncate_chars;
    use std::path::PathBuf;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn test_text_input_utf8_editing_and_digits() {
        let mut ti = TextInput::new("工作");
        ti.handle_key(key(KeyCode::Left));
        ti.handle_key(key(KeyCode::Char('流')));
        assert_eq!(ti.value, "工流作");
        ti.handle_key(key(KeyCode::Backspace));
        assert_eq!(ti.value, "工作");
        ti.handle_key(key(KeyCode::Delete));
        assert_eq!(ti.value, "工");

        let mut num = TextInput::digits("12");
        assert!(!num.handle_key(key(KeyCode::Char('a'))));
        assert!(num.handle_key(key(KeyCode::Char('5'))));
        assert_eq!(num.value, "125");
    }

    #[test]
    fn test_truncate_chars_utf8_safe() {
        assert_eq!(truncate_chars("hello", 5), "hello");
        assert_eq!(truncate_chars("你好世界测试", 4), "你好世…");
    }

    #[test]
    fn test_search_desktop_apps_ranking() {
        let mk = |name: &str, filename: &str| {
            IndexedApp::from_entry(DesktopEntry {
                filename: filename.to_string(),
                file_path: PathBuf::new(),
                name: name.to_string(),
                exec: vec![],
                path: None,
                hidden: false,
                terminal: false,
                startup_wm_class: None,
            })
        };
        let apps = vec![
            mk("Visual Studio Code", "code.desktop"),
            mk("Firefox", "firefox.desktop"),
            mk("Firetools", "firetools.desktop"),
        ];
        assert_eq!(search_desktop_apps(&apps, "ffx"), vec![1]);
        assert_eq!(search_desktop_apps(&apps, "fire"), vec![1, 2]);
    }

    #[test]
    fn test_compact_ui_renders_on_80x24() {
        let mut terminal = Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        let mut app = App::new(Config::default());
        terminal
            .draw(|f| {
                let _ = ui::render(f, &mut app);
            })
            .unwrap();
        // Open EditLaunch form and verify compact 1-line-per-field modal fits 80x24.
        app.active_pane = ActivePane::Steps;
        app.step_state.select(Some(1));
        app.open_step_editor(1);
        let mut cursor = None;
        terminal
            .draw(|f| {
                cursor = ui::render(f, &mut app);
            })
            .unwrap();
        assert!(cursor.is_some());
    }
}
