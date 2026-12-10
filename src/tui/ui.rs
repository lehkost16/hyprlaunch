use crate::config::{FailurePolicy, StepType, Workflow, WorkflowStep};
use crate::launcher::{LaunchStatus, StepRunState, WorkflowRunState};
use crate::tui::input::{truncate_chars, FormField};
use crate::tui::{ActivePane, App, FormModal, Modal};

use ratatui::{
    layout::{Alignment, Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{
        Block, BorderType, Borders, Clear, Gauge, List, ListItem, ListState, Padding, Paragraph,
    },
    Frame,
};
use std::path::Path;

// Mid-tone + 5:1 WCAG pill palette designed for crisp clarity on both light and dark terminals.
const ACCENT: Color = Color::Rgb(13, 148, 136); // Teal 600
const SEL_BG: Color = Color::Rgb(15, 118, 110); // Teal 700 (5.5:1 with white)
const WHITE: Color = Color::Rgb(255, 255, 255);
const SEL_SOFT: Color = Color::Rgb(204, 251, 241); // Teal 100 on SEL_BG
const MUTED: Color = Color::Rgb(113, 113, 122); // Zinc 500 (4.8:1 on white, 3.6:1 on dark)

// Badge pill backgrounds (all >= 5.0:1 contrast with WHITE foreground).
const PILL_APP: Color = Color::Rgb(37, 99, 235); // Blue 600
const PILL_CMD: Color = Color::Rgb(15, 118, 110); // Teal 700
const PILL_WAIT: Color = Color::Rgb(180, 83, 9); // Amber 700
const PILL_WIN: Color = Color::Rgb(124, 58, 237); // Violet 600
const PILL_NOTE: Color = Color::Rgb(190, 24, 93); // Pink 700
const PILL_HYPR: Color = Color::Rgb(21, 128, 61); // Green 700

// Inline semantic foreground accents (balanced for both light and dark backgrounds).
const COLOR_OK: Color = Color::Rgb(22, 163, 74); // Emerald 600
const COLOR_WARN: Color = Color::Rgb(217, 119, 6); // Amber 600
const COLOR_ERR: Color = Color::Rgb(220, 38, 38); // Red 600

const FORM_LABEL_WIDTH: usize = 12;

fn text_style() -> Style {
    Style::default().fg(Color::Reset)
}

fn muted_style() -> Style {
    Style::default().fg(MUTED)
}

fn accent_bold() -> Style {
    Style::default().fg(ACCENT).add_modifier(Modifier::BOLD)
}

fn sel_bar_style() -> Style {
    Style::default().bg(SEL_BG).fg(WHITE)
}

fn pill(bg: Color) -> Style {
    Style::default()
        .bg(bg)
        .fg(WHITE)
        .add_modifier(Modifier::BOLD)
}

fn inverted_sel_pill() -> Style {
    Style::default()
        .bg(WHITE)
        .fg(SEL_BG)
        .add_modifier(Modifier::BOLD)
}

pub fn render(f: &mut Frame, app: &mut App) -> Option<(u16, u16)> {
    let size = f.area();
    let help_rows = if size.width < 104 { 2 } else { 1 };

    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // Top brand & mode bar
            Constraint::Length(1), // Clean breathing gap
            Constraint::Min(10),   // Main workspace
            Constraint::Length(help_rows),
        ])
        .split(size);

    render_header(f, outer[0], app);

    let narrow = size.width < 92;
    let (left_area, right_area) = if narrow {
        let split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(32), Constraint::Percentage(68)])
            .split(outer[2]);
        (split[0], split[1])
    } else {
        let split = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Length(28),
                Constraint::Length(1),
                Constraint::Min(46),
            ])
            .split(outer[2]);
        (split[0], split[2])
    };

    if narrow {
        render_workflows_pane(f, left_area, app);
    } else {
        let left_split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(6), Constraint::Length(7)])
            .split(left_area);
        render_workflows_pane(f, left_split[0], app);
        render_summary_card(f, left_split[1], app);
    }

    let right_split = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(6), Constraint::Length(5)])
        .split(right_area);

    render_steps_pane(f, right_split[0], app);
    render_inspector_card(f, right_split[1], app);
    render_help_bar(f, outer[3], app.active_pane, size.width);

    render_modal(f, size, app)
}

fn render_header(f: &mut Frame, area: Rect, app: &App) {
    let chunks = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(24), Constraint::Length(36)])
        .split(area);

    let left = Line::from(vec![
        Span::styled(" ◆ HYPRLAUNCH ", pill(SEL_BG)),
        Span::raw("  "),
        Span::styled("★ ", Style::default().fg(COLOR_WARN)),
        Span::styled(
            app.config.active_workflow.as_str(),
            text_style().add_modifier(Modifier::BOLD),
        ),
        Span::styled(" · startup default", muted_style()),
    ]);
    f.render_widget(Paragraph::new(left), chunks[0]);

    let right = if let Some(s) = app.last_status.as_ref() {
        let pct = (s.current_step * 100)
            .checked_div(s.total_steps)
            .unwrap_or(0);
        let (icon, bg, label) = match s.run_state {
            WorkflowRunState::Running => ("▶", PILL_WAIT, "RUNNING"),
            WorkflowRunState::Completed => ("✓", PILL_HYPR, "DONE"),
            WorkflowRunState::CompletedWithErrors => ("!", COLOR_ERR, "ERRORS"),
        };
        Line::from(vec![Span::styled(
            format!(" {icon} {label}  {}/{} ({pct}%) ", s.current_step, s.total_steps),
            pill(bg),
        )])
    } else {
        let (wf_style, st_style) = match app.active_pane {
            ActivePane::Workflows => (pill(SEL_BG), muted_style()),
            ActivePane::Steps => (muted_style(), pill(SEL_BG)),
        };
        Line::from(vec![
            Span::styled(" 1 WORKFLOWS ", wf_style),
            Span::raw(" "),
            Span::styled(" 2 PIPELINE ", st_style),
        ])
    };
    f.render_widget(Paragraph::new(right).alignment(Alignment::Right), chunks[1]);
}

fn render_workflows_pane(f: &mut Frame, area: Rect, app: &mut App) {
    let focused = app.active_pane == ActivePane::Workflows;
    let selected_idx = app.workflow_state.selected();
    let inner_w = area.width.saturating_sub(4) as usize;

    let items: Vec<ListItem> = app
        .workflow_names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let is_sel = selected_idx == Some(i);
            let is_active = name == &app.config.active_workflow;
            let wf = app.config.workflows.get(name);
            let is_stop = wf.is_some_and(|w| w.on_error == FailurePolicy::Stop);
            let count = wf.map_or(0, |w| w.steps.len());

            let badge = if is_stop {
                format!("{count}!")
            } else {
                format!("{count}")
            };
            let max_name = inner_w.saturating_sub(4 + 1 + badge.len()).max(4);
            let display_name = truncate_chars(name, max_name);
            let name_w = Span::raw(display_name.as_ref()).width();
            let pad = inner_w.saturating_sub(4 + name_w + badge.len());

            if is_sel && focused {
                let mark = if is_active { "★ " } else { "  " };
                ListItem::new(Line::from(vec![
                    Span::styled("┃ ", Style::default().fg(SEL_SOFT)),
                    Span::styled(mark, Style::default().fg(WHITE).add_modifier(Modifier::BOLD)),
                    Span::styled(
                        display_name.into_owned(),
                        Style::default().fg(WHITE).add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(" ".repeat(pad)),
                    Span::styled(badge, Style::default().fg(SEL_SOFT)),
                ]))
            } else {
                let lead = if is_sel {
                    Span::styled("┃ ", accent_bold())
                } else {
                    Span::raw("  ")
                };
                let mark = if is_active {
                    Span::styled("★ ", Style::default().fg(COLOR_WARN))
                } else {
                    Span::raw("  ")
                };
                let name_style = if is_sel || is_active {
                    text_style().add_modifier(Modifier::BOLD)
                } else {
                    text_style()
                };
                let badge_style = if is_stop {
                    Style::default().fg(COLOR_WARN)
                } else {
                    muted_style()
                };
                ListItem::new(Line::from(vec![
                    lead,
                    mark,
                    Span::styled(display_name.into_owned(), name_style),
                    Span::raw(" ".repeat(pad)),
                    Span::styled(badge, badge_style),
                ]))
            }
        })
        .collect();

    let block = pane_block(
        " Workflows ",
        Some(format!(" {} ", app.workflow_names.len())),
        focused,
    );
    let list = List::new(items)
        .block(block)
        .highlight_style(if focused {
            sel_bar_style()
        } else {
            Style::default()
        });
    f.render_stateful_widget(list, area, &mut app.workflow_state);
}

fn render_summary_card(f: &mut Frame, area: Rect, app: &App) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(muted_style())
        .padding(Padding::horizontal(1))
        .title_top(
            Line::from(Span::styled(
                " Overview ",
                muted_style().add_modifier(Modifier::BOLD),
            ))
            .left_aligned(),
        );
    let inner = block.inner(area);
    f.render_widget(block, area);

    let Some(name) = app.selected_workflow_name() else {
        return;
    };
    let Some(wf) = app.config.workflows.get(name) else {
        return;
    };

    // If this workflow has an active/recent run status, show a live progress gauge.
    let run_status = app
        .last_status
        .as_ref()
        .filter(|s| s.workflow_name == name);

    let (apps, scripts, waits, other, total_wait_ms, par_groups) = workflow_stats(wf);
    let policy_span = match wf.on_error {
        FailurePolicy::Continue => Span::styled("Continue", Style::default().fg(COLOR_OK)),
        FailurePolicy::Stop => Span::styled("Stop", Style::default().fg(COLOR_WARN)),
    };

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(4), Constraint::Length(1)])
        .split(inner);

    let mut lines = vec![
        Line::from(vec![
            Span::styled("Apps    ", muted_style()),
            Span::styled(format!("{apps:<4}"), text_style().add_modifier(Modifier::BOLD)),
            Span::styled("Scripts ", muted_style()),
            Span::styled(format!("{scripts}"), text_style().add_modifier(Modifier::BOLD)),
        ]),
        Line::from(vec![
            Span::styled("Waits   ", muted_style()),
            Span::styled(format!("{waits:<4}"), text_style().add_modifier(Modifier::BOLD)),
            Span::styled("Other   ", muted_style()),
            Span::styled(format!("{other}"), text_style().add_modifier(Modifier::BOLD)),
        ]),
        Line::from(vec![
            Span::styled("Delay   ", muted_style()),
            Span::styled(
                format_duration_ms(total_wait_ms),
                Style::default().fg(COLOR_WARN).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                if par_groups > 0 {
                    format!("  · {par_groups} par")
                } else {
                    String::new()
                },
                muted_style(),
            ),
        ]),
        Line::from(vec![
            Span::styled("Policy  ", muted_style()),
            policy_span,
        ]),
    ];

    if let Some(status) = run_status {
        let ratio = if status.total_steps > 0 {
            (status.current_step as f64 / status.total_steps as f64).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let gauge_color = match status.run_state {
            WorkflowRunState::Running => ACCENT,
            WorkflowRunState::Completed => COLOR_OK,
            WorkflowRunState::CompletedWithErrors => COLOR_ERR,
        };
        let label = format!("{}/{} steps", status.current_step, status.total_steps);
        let gauge = Gauge::default()
            .gauge_style(Style::default().fg(gauge_color))
            .ratio(ratio)
            .label(label);
        f.render_widget(Paragraph::new(lines), rows[0]);
        f.render_widget(gauge, rows[1]);
    } else {
        if let Some(desc) = wf.description.as_deref().filter(|d| !d.is_empty()) {
            lines.push(Line::from(Span::styled(
                truncate_chars(desc, inner.width as usize).into_owned(),
                muted_style(),
            )));
        }
        f.render_widget(Paragraph::new(lines), inner);
    }
}

fn workflow_stats(wf: &Workflow) -> (usize, usize, usize, usize, u64, usize) {
    let (mut apps, mut scripts, mut waits, mut other, mut total_ms, mut par_groups) =
        (0, 0, 0, 0, 0u64, 0);
    let mut in_par = false;
    for step in &wf.steps {
        let is_par = matches!(step.step_type, StepType::Launch { parallel: true, .. });
        if is_par && !in_par {
            par_groups += 1;
        }
        in_par = is_par;

        match &step.step_type {
            StepType::Launch { .. } => apps += 1,
            StepType::RunScript { .. } => scripts += 1,
            StepType::Wait { ms } => {
                waits += 1;
                total_ms = total_ms.saturating_add(*ms);
            }
            StepType::WaitForWindow { .. }
            | StepType::Notify { .. }
            | StepType::Dispatch { .. } => other += 1,
        }
    }
    (apps, scripts, waits, other, total_ms, par_groups)
}

fn render_steps_pane(f: &mut Frame, area: Rect, app: &mut App) {
    let focused = app.active_pane == ActivePane::Steps;
    let selected_wf = app.selected_workflow_name().map(str::to_string);
    let wf = selected_wf
        .as_deref()
        .and_then(|name| app.config.workflows.get(name));
    let steps = wf.map(|w| w.steps.as_slice()).unwrap_or(&[]);

    let title = match &selected_wf {
        Some(name) => format!(" Pipeline · {name} "),
        None => " Pipeline ".to_string(),
    };
    let right_meta = wf.map(|w| {
        let total_ms: u64 = w
            .steps
            .iter()
            .filter_map(|s| match s.step_type {
                StepType::Wait { ms } => Some(ms),
                _ => None,
            })
            .sum();
        if total_ms > 0 {
            format!(" {} steps · {} wait ", w.steps.len(), format_duration_ms(total_ms))
        } else {
            format!(" {} steps ", w.steps.len())
        }
    });
    let block = pane_block(&title, right_meta, focused);

    if steps.is_empty() {
        let empty = Paragraph::new(vec![
            Line::raw(""),
            Line::from(Span::styled("  Pipeline is empty.", muted_style())),
            Line::from(vec![
                Span::styled("  Press ", muted_style()),
                Span::styled("a", accent_bold()),
                Span::styled(" to append your first step.", muted_style()),
            ]),
        ])
        .block(block);
        f.render_widget(empty, area);
        return;
    }

    let status = app
        .last_status
        .as_ref()
        .filter(|s| selected_wf.as_deref() == Some(s.workflow_name.as_str()));
    let active_idx = status.and_then(|s| {
        (s.run_state == WorkflowRunState::Running && s.current_step > 0)
            .then_some(s.current_step - 1)
    });
    let selected_idx = app.step_state.selected();

    let items: Vec<ListItem> = steps
        .iter()
        .enumerate()
        .map(|(i, step)| {
            let rail = parallel_rail(steps, i);
            format_step_item(
                i,
                step,
                rail,
                status,
                active_idx == Some(i),
                selected_idx == Some(i),
                focused,
            )
        })
        .collect();

    let list = List::new(items)
        .block(block)
        .highlight_style(if focused {
            sel_bar_style()
        } else {
            Style::default()
        });
    f.render_stateful_widget(list, area, &mut app.step_state);
}

/// Visual rail connecting consecutive parallel launch steps.
fn parallel_rail(steps: &[WorkflowStep], i: usize) -> (&'static str, bool) {
    let is_par = |idx: usize| {
        steps
            .get(idx)
            .is_some_and(|s| matches!(s.step_type, StepType::Launch { parallel: true, .. }))
    };
    if !is_par(i) {
        return ("│", false);
    }
    let prev = i > 0 && is_par(i - 1);
    let next = is_par(i + 1);
    match (prev, next) {
        (false, true) => ("╭", true),
        (true, true) => ("┃", true),
        (true, false) => ("╰", true),
        (false, false) => ("║", true),
    }
}

fn format_step_item<'a>(
    index: usize,
    step: &'a WorkflowStep,
    (rail, is_parallel_rail): (&'static str, bool),
    status: Option<&LaunchStatus>,
    is_running: bool,
    is_selected: bool,
    pane_focused: bool,
) -> ListItem<'a> {
    let run_glyph = match status.and_then(|s| s.step_states.get(index)) {
        Some(StepRunState::Running) => Some(("▶", COLOR_WARN)),
        Some(StepRunState::Succeeded) => Some(("✓", COLOR_OK)),
        Some(StepRunState::Skipped) => Some(("↷", MUTED)),
        Some(StepRunState::Failed(_)) => Some(("✗", COLOR_ERR)),
        _ => None,
    };

    let (badge, pill_bg, main, secondary) = match &step.step_type {
        StepType::Launch {
            desktop,
            workspace,
            silent,
            monitor_cond,
            terminal,
            parallel,
        } => {
            let clean = friendly_app_name(desktop);
            let mut tags = Vec::new();
            if let Some(ws) = workspace {
                tags.push(format!("ws:{ws}"));
            }
            if let Some(cond) = monitor_cond {
                tags.push(cond.clone());
            }
            if silent.unwrap_or(false) {
                tags.push("silent".to_string());
            }
            if terminal.unwrap_or(false) {
                tags.push("term".to_string());
            }
            if *parallel {
                tags.push("parallel".to_string());
            }
            (" APP  ", PILL_APP, clean, join_tags(&tags))
        }
        StepType::RunScript {
            command,
            dir,
            terminal,
        } => {
            let mut tags = Vec::new();
            if let Some(d) = dir {
                let name = Path::new(d)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or(d);
                tags.push(format!("in:{name}"));
            }
            if terminal.unwrap_or(false) {
                tags.push("term".to_string());
            }
            (
                " CMD  ",
                PILL_CMD,
                truncate_chars(command, 34).into_owned(),
                join_tags(&tags),
            )
        }
        StepType::Wait { ms } => (" WAIT ", PILL_WAIT, format_duration_ms(*ms), String::new()),
        StepType::WaitForWindow { class, timeout_ms } => (
            " WIN  ",
            PILL_WIN,
            class.clone(),
            format!("  timeout {}", format_duration_ms(*timeout_ms)),
        ),
        StepType::Notify { title, body } => (
            " NOTE ",
            PILL_NOTE,
            title.clone(),
            format!("  {}", truncate_chars(body, 28)),
        ),
        StepType::Dispatch { command } => (" HYPR ", PILL_HYPR, command.clone(), String::new()),
    };

    let cond = if step.condition.is_some() {
        "  [guard]"
    } else {
        ""
    };

    if is_selected && pane_focused {
        let marker = run_glyph.map_or(rail, |(g, _)| g);
        ListItem::new(Line::from(vec![
            Span::styled("┃ ", Style::default().fg(SEL_SOFT)),
            Span::styled(format!("{:02} ", index + 1), Style::default().fg(SEL_SOFT)),
            Span::styled(
                format!("{marker} "),
                Style::default().fg(WHITE).add_modifier(Modifier::BOLD),
            ),
            Span::styled(badge, inverted_sel_pill()),
            Span::raw("  "),
            Span::styled(
                format!("{main:<20}"),
                Style::default().fg(WHITE).add_modifier(Modifier::BOLD),
            ),
            Span::styled(secondary, Style::default().fg(SEL_SOFT)),
            Span::styled(cond, Style::default().fg(WHITE).add_modifier(Modifier::BOLD)),
        ]))
    } else {
        let lead = if is_selected {
            Span::styled("┃ ", accent_bold())
        } else {
            Span::raw("  ")
        };
        let (marker, marker_style) = match run_glyph {
            Some((g, col)) => (
                g,
                Style::default()
                    .fg(if is_running { COLOR_WARN } else { col })
                    .add_modifier(Modifier::BOLD),
            ),
            None if is_parallel_rail => (rail, Style::default().fg(ACCENT)),
            None => (rail, muted_style()),
        };
        let main_style = if is_selected {
            text_style().add_modifier(Modifier::BOLD)
        } else {
            text_style()
        };
        ListItem::new(Line::from(vec![
            lead,
            Span::styled(format!("{:02} ", index + 1), muted_style()),
            Span::styled(format!("{marker} "), marker_style),
            Span::styled(badge, pill(pill_bg)),
            Span::raw("  "),
            Span::styled(format!("{main:<20}"), main_style),
            Span::styled(secondary, muted_style()),
            Span::styled(cond, Style::default().fg(COLOR_WARN)),
        ]))
    }
}

fn friendly_app_name(desktop: &str) -> String {
    let base = Path::new(desktop)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(desktop);
    if let Some(stem) = base.strip_suffix(".desktop") {
        // Turn reverse-DNS IDs like "com.alibabainc.dingtalk" into "dingtalk".
        let short = stem.rsplit('.').next().unwrap_or(stem);
        if !short.is_empty() {
            return short.to_string();
        }
    }
    base.to_string()
}

fn format_duration_ms(ms: u64) -> String {
    if ms >= 1000 && ms.is_multiple_of(100) {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        format!("{ms}ms")
    }
}

fn join_tags(tags: &[String]) -> String {
    if tags.is_empty() {
        String::new()
    } else {
        format!("  {}", tags.join(" · "))
    }
}

fn render_inspector_card(f: &mut Frame, area: Rect, app: &mut App) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(muted_style())
        .padding(Padding::horizontal(1))
        .title_top(
            Line::from(Span::styled(
                " Inspector ",
                muted_style().add_modifier(Modifier::BOLD),
            ))
            .left_aligned(),
        );
    let inner = block.inner(area);
    f.render_widget(block, area);

    let Some(idx) = app.step_state.selected() else {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "Select a step to inspect its full configuration.",
                muted_style(),
            ))),
            inner,
        );
        return;
    };

    let Some(step) = app.selected_steps().get(idx).cloned() else {
        return;
    };

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(62), Constraint::Percentage(38)])
        .split(inner);

    let mut left_lines = Vec::new();
    let mut right_lines = Vec::new();
    let yn = |b: bool| if b { "on" } else { "off" };

    match &step.step_type {
        StepType::Launch {
            desktop,
            workspace,
            silent,
            monitor_cond,
            terminal,
            parallel,
        } => {
            left_lines.push(Line::from(vec![
                Span::styled("Desktop  ", muted_style()),
                Span::styled(desktop.as_str(), text_style().add_modifier(Modifier::BOLD)),
            ]));
            let mut flags = format!(
                "ws {} · silent {} · term {}",
                workspace.as_deref().unwrap_or("auto"),
                yn(silent.unwrap_or(false)),
                yn(terminal.unwrap_or(false)),
            );
            if let Some(cond) = monitor_cond {
                flags.push_str(&format!(" · mon {cond}"));
            }
            left_lines.push(Line::from(vec![
                Span::styled("Options  ", muted_style()),
                Span::styled(flags, text_style()),
            ]));

            let (st, col) = if desktop.ends_with(".desktop") {
                if app.desktop_exists(desktop) {
                    ("● Installed", COLOR_OK)
                } else {
                    ("● Missing", COLOR_ERR)
                }
            } else {
                ("● Command", ACCENT)
            };
            right_lines.push(Line::from(Span::styled(
                st,
                Style::default().fg(col).add_modifier(Modifier::BOLD),
            )));
            right_lines.push(Line::from(vec![
                Span::styled("Mode  ", muted_style()),
                if *parallel {
                    Span::styled("Parallel", accent_bold())
                } else {
                    Span::styled("Sequential", muted_style())
                },
            ]));
        }
        StepType::RunScript {
            command,
            dir,
            terminal,
        } => {
            left_lines.push(Line::from(vec![
                Span::styled("Command  ", muted_style()),
                Span::styled(command.as_str(), text_style().add_modifier(Modifier::BOLD)),
            ]));
            left_lines.push(Line::from(vec![
                Span::styled("Workdir  ", muted_style()),
                Span::styled(dir.as_deref().unwrap_or("current directory"), text_style()),
            ]));
            right_lines.push(Line::from(vec![
                Span::styled("Terminal  ", muted_style()),
                Span::styled(yn(terminal.unwrap_or(false)), text_style()),
            ]));
        }
        StepType::Wait { ms } => {
            left_lines.push(Line::from(vec![
                Span::styled("Duration ", muted_style()),
                Span::styled(
                    format!("{ms} ms ({})", format_duration_ms(*ms)),
                    Style::default().fg(COLOR_WARN).add_modifier(Modifier::BOLD),
                ),
            ]));
            right_lines.push(Line::from(Span::styled("Barrier step", muted_style())));
        }
        StepType::WaitForWindow { class, timeout_ms } => {
            left_lines.push(Line::from(vec![
                Span::styled("Class    ", muted_style()),
                Span::styled(class.as_str(), text_style().add_modifier(Modifier::BOLD)),
            ]));
            right_lines.push(Line::from(vec![
                Span::styled("Timeout  ", muted_style()),
                Span::styled(format!("{timeout_ms} ms"), Style::default().fg(COLOR_WARN)),
            ]));
        }
        StepType::Notify { title, body } => {
            left_lines.push(Line::from(vec![
                Span::styled("Title    ", muted_style()),
                Span::styled(title.as_str(), text_style().add_modifier(Modifier::BOLD)),
            ]));
            left_lines.push(Line::from(vec![
                Span::styled("Body     ", muted_style()),
                Span::styled(body.as_str(), text_style()),
            ]));
            right_lines.push(Line::from(Span::styled("notify-send", muted_style())));
        }
        StepType::Dispatch { command } => {
            left_lines.push(Line::from(vec![
                Span::styled("Hyprctl  ", muted_style()),
                Span::styled(command.as_str(), text_style().add_modifier(Modifier::BOLD)),
            ]));
            right_lines.push(Line::from(Span::styled("hyprctl dispatch", muted_style())));
        }
    }

    if let Some(ref cond) = step.condition {
        let mut tags = Vec::new();
        if let Some(bat) = cond.if_battery {
            tags.push(format!("power:{}", if bat { "battery" } else { "ac" }));
        }
        if let Some(ref p) = cond.if_process_not_running {
            tags.push(format!("!proc:{p}"));
        }
        if let Some(ref t) = cond.if_time {
            tags.push(format!("time:{t}"));
        }
        left_lines.push(Line::from(vec![
            Span::styled("Guard    ", muted_style()),
            Span::styled(tags.join(" · "), Style::default().fg(COLOR_WARN)),
        ]));
    }

    let selected_wf = app.selected_workflow_name();
    if let Some(err) = app
        .last_status
        .as_ref()
        .filter(|s| selected_wf == Some(s.workflow_name.as_str()))
        .and_then(|s| s.step_states.get(idx))
        .and_then(|st| match st {
            StepRunState::Failed(msg) => Some(msg.as_str()),
            _ => None,
        })
    {
        right_lines.push(Line::from(vec![
            Span::styled(
                "✗ ",
                Style::default().fg(COLOR_ERR).add_modifier(Modifier::BOLD),
            ),
            Span::styled(err, Style::default().fg(COLOR_ERR)),
        ]));
    }

    f.render_widget(Paragraph::new(left_lines), cols[0]);
    f.render_widget(
        Paragraph::new(right_lines).alignment(Alignment::Right),
        cols[1],
    );
}

fn render_help_bar(f: &mut Frame, area: Rect, pane: ActivePane, width: u16) {
    let groups: &[&[(&str, &str)]] = match pane {
        ActivePane::Workflows => &[
            &[("Enter", "Run"), ("Space", "Default"), ("Tab", "Pipeline")],
            &[
                ("c", "New"),
                ("s", "Snapshot"),
                ("r", "Rename"),
                ("y", "Clone"),
                ("d", "Delete"),
            ],
            &[("p", "Policy"), ("v", "Health"), ("q", "Quit")],
        ],
        ActivePane::Steps => &[
            &[("Esc", "Back"), ("Enter", "Test")],
            &[
                ("a", "Add"),
                ("e", "Edit"),
                ("c", "Guard"),
                ("y", "Copy"),
                ("d", "Delete"),
                ("S-↑↓", "Move"),
            ],
            &[("q", "Quit")],
        ],
    };

    let max_width = width.saturating_sub(1) as usize;
    let mut lines = Vec::new();
    let mut spans = Vec::new();
    let mut row_len = 0;

    for (gi, group) in groups.iter().enumerate() {
        if gi > 0 && !spans.is_empty() {
            if row_len + 3 <= max_width {
                spans.push(Span::styled(" │ ", muted_style()));
                row_len += 3;
            } else {
                lines.push(Line::from(std::mem::take(&mut spans)));
                row_len = 0;
            }
        }
        for (ii, &(key, desc)) in group.iter().enumerate() {
            let entry_len = key.chars().count() + 1 + desc.chars().count();
            let gap = if ii == 0 || spans.is_empty() { 0 } else { 2 };
            if row_len + gap + entry_len > max_width && !spans.is_empty() {
                lines.push(Line::from(std::mem::take(&mut spans)));
                row_len = 0;
            } else if gap > 0 {
                spans.push(Span::raw("  "));
                row_len += gap;
            }
            spans.push(Span::styled(key, accent_bold()));
            spans.push(Span::styled(format!(" {desc}"), muted_style()));
            row_len += entry_len;
        }
    }
    if !spans.is_empty() {
        lines.push(Line::from(spans));
    }

    f.render_widget(Paragraph::new(lines), area);
}

fn render_modal(f: &mut Frame, size: Rect, app: &App) -> Option<(u16, u16)> {
    match &app.modal {
        Modal::None => None,
        Modal::Select {
            title,
            options,
            selected,
            ..
        } => {
            let height = options.len() as u16 + 4;
            let area = centered_fixed(48, height, size);
            let inner = render_popup_frame(f, area, title, None);
            let items: Vec<ListItem> = options
                .iter()
                .enumerate()
                .map(|(i, opt)| {
                    if i == *selected {
                        ListItem::new(Line::from(vec![
                            Span::styled("┃ ", Style::default().fg(SEL_SOFT)),
                            Span::styled(
                                *opt,
                                Style::default().fg(WHITE).add_modifier(Modifier::BOLD),
                            ),
                        ]))
                        .style(sel_bar_style())
                    } else {
                        ListItem::new(Line::from(vec![
                            Span::raw("  "),
                            Span::styled(*opt, text_style()),
                        ]))
                    }
                })
                .collect();
            f.render_widget(List::new(items), inner);
            None
        }
        Modal::Form(form) => render_form_modal(f, size, form),
        Modal::AppSearch {
            query,
            filtered,
            selected,
        } => {
            let total = app.apps_cache.as_ref().map_or(0, Vec::len);
            let counter = format!(" {}/{total} ", filtered.len());
            let area = centered_rect(64, 72, size);
            let inner = render_popup_frame(f, area, " Launch Application ", Some(counter));
            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(2), Constraint::Min(1)])
                .split(inner);

            let search_line = Line::from(vec![
                Span::styled("⌕ ", accent_bold()),
                Span::styled(query.value.as_str(), text_style().add_modifier(Modifier::BOLD)),
            ]);
            let search_bar = Paragraph::new(search_line).block(
                Block::default()
                    .borders(Borders::BOTTOM)
                    .border_style(muted_style()),
            );
            f.render_widget(search_bar, chunks[0]);
            let cursor = Some((chunks[0].x + 2 + query.cursor_display_width(), chunks[0].y));

            let apps = app.apps_cache.as_deref().unwrap_or(&[]);
            let clamped = (!filtered.is_empty()).then(|| (*selected).min(filtered.len() - 1));

            let items: Vec<ListItem> = if filtered.is_empty() {
                vec![ListItem::new("  No matching applications.").style(muted_style())]
            } else {
                filtered
                    .iter()
                    .enumerate()
                    .filter_map(|(row, &idx)| apps.get(idx).map(|a| (row, a)))
                    .map(|(row, a)| {
                        let term = if a.entry.terminal { " · term" } else { "" };
                        if clamped == Some(row) {
                            ListItem::new(Line::from(vec![
                                Span::styled("┃ ", Style::default().fg(SEL_SOFT)),
                                Span::styled(
                                    a.entry.name.as_str(),
                                    Style::default().fg(WHITE).add_modifier(Modifier::BOLD),
                                ),
                                Span::styled(
                                    format!("  {}{term}", a.entry.filename),
                                    Style::default().fg(SEL_SOFT),
                                ),
                            ]))
                        } else {
                            ListItem::new(Line::from(vec![
                                Span::raw("  "),
                                Span::styled(a.entry.name.as_str(), text_style()),
                                Span::styled(
                                    format!("  {}{term}", a.entry.filename),
                                    muted_style(),
                                ),
                            ]))
                        }
                    })
                    .collect()
            };

            let mut list_state = ListState::default();
            list_state.select(clamped);
            let list = List::new(items).highlight_style(sel_bar_style());
            f.render_stateful_widget(list, chunks[1], &mut list_state);
            cursor
        }
        Modal::HealthReport { reports, scroll } => {
            let height = (reports.len() as u16 + 6).clamp(7, size.height.saturating_sub(4));
            let area = centered_fixed(72, height, size);
            let count = format!(" {} ", reports.len());
            let inner = render_popup_frame(f, area, " Workflow Health Check ", Some(count));
            let items: Vec<ListItem> = reports
                .iter()
                .skip(*scroll)
                .enumerate()
                .map(|(i, r)| {
                    let color = if r.starts_with('✔') {
                        COLOR_OK
                    } else if r.contains("not found")
                        || r.contains("does not exist")
                        || r.contains("invalid")
                        || r.contains("Error")
                    {
                        COLOR_ERR
                    } else {
                        COLOR_WARN
                    };
                    ListItem::new(format!("{}. {r}", i + 1 + *scroll))
                        .style(Style::default().fg(color))
                })
                .collect();
            f.render_widget(List::new(items), inner);
            None
        }
    }
}

fn render_form_modal(f: &mut Frame, size: Rect, form: &FormModal) -> Option<(u16, u16)> {
    // 2 borders + 2 vertical padding + N fields + 1 divider + 1 hint
    let height = form.fields.len() as u16 + 6;
    let width_pct = if form.fields.len() > 2 { 62 } else { 52 };
    let progress = (form.fields.len() > 1)
        .then(|| format!(" {}/{} ", form.active + 1, form.fields.len()));
    let inner = render_popup_frame(
        f,
        centered_fixed(width_pct, height, size),
        form.title,
        progress,
    );

    let mut lines = Vec::with_capacity(form.fields.len() + 2);
    let mut cursor = None;

    for (i, field) in form.fields.iter().enumerate() {
        let focused = i == form.active;
        let lead = if focused {
            Span::styled("┃ ", accent_bold())
        } else {
            Span::raw("  ")
        };
        let label_style = if focused { accent_bold() } else { muted_style() };

        match field {
            FormField::Text { label, input } => {
                let val_style = if focused {
                    text_style().add_modifier(Modifier::UNDERLINED)
                } else {
                    text_style()
                };
                lines.push(Line::from(vec![
                    lead,
                    Span::styled(format!("{label:<FORM_LABEL_WIDTH$}"), label_style),
                    Span::styled(input.value.as_str(), val_style),
                ]));
                if focused {
                    let x = inner.x + 2 + FORM_LABEL_WIDTH as u16 + input.cursor_display_width();
                    let y = inner.y + i as u16;
                    if x < inner.x + inner.width && y < inner.y + inner.height {
                        cursor = Some((x, y));
                    }
                }
            }
            FormField::Toggle { label, value } => {
                let switch = if *value {
                    Span::styled(" ON  ", pill(PILL_HYPR))
                } else {
                    Span::styled(" OFF ", muted_style())
                };
                lines.push(Line::from(vec![
                    lead,
                    Span::styled(format!("{label:<FORM_LABEL_WIDTH$}"), label_style),
                    switch,
                ]));
            }
            FormField::Cycle {
                label,
                options,
                idx,
            } => {
                let val = options.get(*idx).map(String::as_str).unwrap_or("");
                let arrow_style = if focused { accent_bold() } else { muted_style() };
                lines.push(Line::from(vec![
                    lead,
                    Span::styled(format!("{label:<FORM_LABEL_WIDTH$}"), label_style),
                    Span::styled("◀ ", arrow_style),
                    Span::styled(val, text_style().add_modifier(Modifier::BOLD)),
                    Span::styled(" ▶", arrow_style),
                ]));
            }
        }
    }

    lines.push(Line::from(Span::styled(
        "─".repeat(inner.width as usize),
        muted_style(),
    )));
    let hint = if form.fields.len() > 1 {
        "↑↓/Tab Move  ·  Space/←→ Toggle  ·  Enter Save  ·  Esc Cancel"
    } else {
        "Enter Confirm  ·  Esc Cancel"
    };
    lines.push(Line::from(Span::styled(hint, muted_style())));

    f.render_widget(Paragraph::new(lines), inner);
    cursor
}

fn pane_block<'a>(title: &'a str, right_title: Option<String>, focused: bool) -> Block<'a> {
    let title_style = if focused {
        accent_bold()
    } else {
        muted_style().add_modifier(Modifier::BOLD)
    };
    let border_style = if focused {
        Style::default().fg(ACCENT)
    } else {
        muted_style()
    };

    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(border_style)
        .padding(Padding::horizontal(1))
        .title_top(Line::from(Span::styled(title, title_style)).left_aligned());

    if let Some(rt) = right_title {
        block = block.title_top(Line::from(Span::styled(rt, muted_style())).right_aligned());
    }
    block
}

fn render_popup_frame(
    f: &mut Frame,
    area: Rect,
    title: &str,
    right_title: Option<String>,
) -> Rect {
    f.render_widget(Clear, area);
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT))
        .padding(Padding::new(2, 2, 1, 1))
        .title_top(Line::from(Span::styled(title, accent_bold())).left_aligned());
    if let Some(rt) = right_title {
        block = block.title_top(Line::from(Span::styled(rt, muted_style())).right_aligned());
    }
    let inner = block.inner(area);
    f.render_widget(block, area);
    inner
}

fn centered_fixed(percent_x: u16, height: u16, r: Rect) -> Rect {
    let dx = if r.width < 80 {
        92
    } else if r.width < 110 {
        76
    } else {
        percent_x
    };
    let h = height.min(r.height.saturating_sub(2)).max(4);
    let y = r.y + r.height.saturating_sub(h) / 2;
    let w = (r.width * dx / 100).max(28).min(r.width);
    let x = r.x + r.width.saturating_sub(w) / 2;
    Rect::new(x, y, w, h)
}

fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let dx = if r.width < 80 {
        92
    } else if r.width < 110 {
        76
    } else {
        percent_x
    };
    let dy = if r.height < 24 { 90 } else { percent_y };
    let w = (r.width * dx / 100).max(28).min(r.width);
    let h = (r.height * dy / 100).max(8).min(r.height);
    Rect::new(
        r.x + r.width.saturating_sub(w) / 2,
        r.y + r.height.saturating_sub(h) / 2,
        w,
        h,
    )
}
