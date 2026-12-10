use crate::config::{parse_time_condition, StepCondition, StepType, WorkflowStep};
use crate::desktop::find_desktop_file;
use std::path::Path;

pub fn is_executable_in_path(name: &str) -> bool {
    if name.starts_with('/') || name.starts_with("./") || name.starts_with("../") {
        return Path::new(name).exists();
    }
    let Ok(path_env) = std::env::var("PATH") else {
        return false;
    };
    std::env::split_paths(&path_env).any(|dir| dir.join(name).is_file())
}

fn validate_step_condition(cond: &StepCondition, step_num: usize, reports: &mut Vec<String>) {
    if let Some(ref time_cond) = cond.if_time {
        if parse_time_condition(time_cond).is_none() {
            reports.push(format!(
                "Step {step_num}: Time condition '{time_cond}' is malformed. Use 'after HH:MM', 'before HH:MM', or 'between HH:MM-HH:MM'."
            ));
        }
    }
    if let Some(ref proc_name) = cond.if_process_not_running {
        if proc_name.trim().is_empty() {
            reports.push(format!(
                "Step {step_num}: Condition 'process not running' has an empty process name."
            ));
        }
    }
}

pub fn validate_workflow_steps(steps: &[WorkflowStep]) -> Vec<String> {
    let mut reports = Vec::new();
    for (idx, step) in steps.iter().enumerate() {
        let step_num = idx + 1;

        if let Some(ref cond) = step.condition {
            validate_step_condition(cond, step_num, &mut reports);
        }

        match &step.step_type {
            StepType::Launch { desktop, .. } => {
                if desktop.ends_with(".desktop") {
                    if find_desktop_file(desktop).is_none() {
                        reports.push(format!(
                            "Step {step_num}: Desktop application file '{desktop}' not found on system."
                        ));
                    }
                } else {
                    let exec_name = desktop.split_whitespace().next().unwrap_or(desktop);
                    if !is_executable_in_path(exec_name) {
                        reports.push(format!(
                            "Step {step_num}: Custom command executable '{exec_name}' not found in PATH."
                        ));
                    }
                }
            }
            StepType::RunScript { command, dir, .. } => {
                if let Some(d) = dir {
                    let p = Path::new(d);
                    if !p.exists() {
                        reports.push(format!(
                            "Step {step_num}: Script working directory '{d}' does not exist."
                        ));
                    } else if !p.is_dir() {
                        reports.push(format!(
                            "Step {step_num}: Script working directory '{d}' is not a directory."
                        ));
                    }
                }

                let first_word = command.split_whitespace().next().unwrap_or(command);
                if (first_word.starts_with('/')
                    || first_word.starts_with("./")
                    || first_word.starts_with("../"))
                    && !Path::new(first_word).exists()
                {
                    reports.push(format!(
                        "Step {step_num}: Script file path '{first_word}' does not exist."
                    ));
                }
            }
            StepType::Wait { ms } => {
                if *ms > 10_000 {
                    reports.push(format!(
                        "Step {step_num}: Wait duration of {ms}ms is exceptionally long (suggest < 10000ms)."
                    ));
                }
            }
            StepType::WaitForWindow { class, timeout_ms } => {
                if class.trim().is_empty() {
                    reports.push(format!(
                        "Step {step_num}: Wait for Window has an empty window class."
                    ));
                }
                if *timeout_ms == 0 {
                    reports.push(format!(
                        "Step {step_num}: Wait for Window timeout must be greater than zero."
                    ));
                }
            }
            StepType::Notify { title, body } => {
                if title.trim().is_empty() && body.trim().is_empty() {
                    reports.push(format!(
                        "Step {step_num}: Notification has both empty title and empty body."
                    ));
                }
            }
            StepType::Dispatch { command } => {
                if command.trim().is_empty() {
                    reports.push(format!(
                        "Step {step_num}: Hyprland dispatch command is empty."
                    ));
                }
            }
        }
    }
    reports
}
