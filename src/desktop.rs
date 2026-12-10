use std::collections::HashSet;
use std::path::{Path, PathBuf};

const EXEC_PLACEHOLDERS: &[&str] = &[
    "%f", "%F", "%u", "%U", "%d", "%D", "%n", "%N", "%i", "%c", "%k",
];

#[derive(Debug, Clone, PartialEq)]
pub struct DesktopEntry {
    pub filename: String,
    pub file_path: PathBuf,
    pub name: String,
    pub exec: Vec<String>,
    pub path: Option<String>,
    pub hidden: bool,
    pub terminal: bool,
    pub startup_wm_class: Option<String>,
}

pub fn get_desktop_search_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();

    if let Ok(val) = std::env::var("XDG_DATA_HOME") {
        if !val.is_empty() {
            paths.push(Path::new(&val).join("applications"));
        }
    } else if let Ok(home) = std::env::var("HOME") {
        paths.push(Path::new(&home).join(".local/share/applications"));
    }

    if let Ok(val) = std::env::var("XDG_DATA_DIRS") {
        for dir in val.split(':').filter(|d| !d.is_empty()) {
            paths.push(Path::new(dir).join("applications"));
        }
    } else {
        paths.push(PathBuf::from("/usr/local/share/applications"));
        paths.push(PathBuf::from("/usr/share/applications"));
    }

    paths
}

pub fn scan_desktop_entries() -> Vec<DesktopEntry> {
    let mut entries = Vec::new();
    let mut seen_filenames = HashSet::new();

    for dir in get_desktop_search_paths() {
        let Ok(read_dir) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in read_dir.flatten() {
            let file_path = entry.path();
            if file_path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let Some(filename) = file_path.file_name().and_then(|f| f.to_str()) else {
                continue;
            };
            if !seen_filenames.insert(filename.to_string()) {
                continue;
            }
            if let Some(desktop_entry) = parse_desktop_file(&file_path) {
                if !desktop_entry.hidden {
                    entries.push(desktop_entry);
                }
            }
        }
    }

    entries.sort_by_cached_key(|e| e.name.to_lowercase());
    entries
}

pub fn find_desktop_file(name: &str) -> Option<PathBuf> {
    let path = Path::new(name);
    if path.is_absolute() && path.exists() {
        return Some(path.to_path_buf());
    }

    let target = if name.ends_with(".desktop") {
        name.to_string()
    } else {
        format!("{name}.desktop")
    };

    get_desktop_search_paths()
        .into_iter()
        .map(|dir| dir.join(&target))
        .find(|file_path| file_path.is_file())
}

pub fn parse_desktop_file(file_path: &Path) -> Option<DesktopEntry> {
    let content = std::fs::read_to_string(file_path).ok()?;
    let filename = file_path.file_name()?.to_string_lossy().into_owned();

    let mut in_desktop_entry = false;
    let mut name = None;
    let mut exec = None;
    let mut path = None;
    let mut no_display = false;
    let mut hidden = false;
    let mut terminal = false;
    let mut startup_wm_class = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            if line == "[Desktop Entry]" {
                in_desktop_entry = true;
            } else if in_desktop_entry {
                // Only [Desktop Entry] holds launch metadata; skip trailing action sections.
                break;
            }
            continue;
        }
        if !in_desktop_entry {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "Name" => name = Some(val.to_string()),
            "Exec" => exec = Some(val),
            "Path" if !val.is_empty() => path = Some(val.to_string()),
            "NoDisplay" => no_display = val.eq_ignore_ascii_case("true"),
            "Hidden" => hidden = val.eq_ignore_ascii_case("true"),
            "Terminal" => terminal = val.eq_ignore_ascii_case("true"),
            "StartupWMClass" if !val.is_empty() => startup_wm_class = Some(val.to_string()),
            _ => {}
        }
    }

    let exec_args = parse_exec_line(exec?)?;
    let name = name.unwrap_or_else(|| {
        filename
            .strip_suffix(".desktop")
            .unwrap_or(&filename)
            .to_string()
    });

    Some(DesktopEntry {
        filename,
        file_path: file_path.to_path_buf(),
        name,
        exec: exec_args,
        path,
        hidden: no_display || hidden,
        terminal,
        startup_wm_class,
    })
}

pub fn parse_exec_line(cmd_line: &str) -> Option<Vec<String>> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;

    for c in cmd_line.chars() {
        if escaped {
            current.push(c);
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == '"' && !in_single {
            in_double = !in_double;
        } else if c == '\'' && !in_double {
            in_single = !in_single;
        } else if c.is_whitespace() && !in_double && !in_single {
            if !current.is_empty() {
                if !EXEC_PLACEHOLDERS.contains(&current.as_str()) {
                    args.push(std::mem::take(&mut current));
                } else {
                    current.clear();
                }
            }
        } else {
            current.push(c);
        }
    }

    if !current.is_empty() && !EXEC_PLACEHOLDERS.contains(&current.as_str()) {
        args.push(current);
    }

    (!args.is_empty()).then_some(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_exec_line() {
        assert_eq!(parse_exec_line("firefox %u").unwrap(), vec!["firefox"]);
        assert_eq!(
            parse_exec_line("steam -tony %U").unwrap(),
            vec!["steam", "-tony"]
        );
        assert_eq!(
            parse_exec_line("kitty -e \"tmux new-session\"").unwrap(),
            vec!["kitty", "-e", "tmux new-session"]
        );
        assert_eq!(
            parse_exec_line("cmd \\\"escaped\\\"").unwrap(),
            vec!["cmd", "\"escaped\""]
        );
    }

    #[test]
    fn test_parse_desktop_file_terminal_and_stops_at_action() {
        use std::io::Write;
        let file_path = Path::new("target").join("test_term.desktop");
        let mut file = std::fs::File::create(&file_path).unwrap();
        writeln!(file, "[Desktop Entry]").unwrap();
        writeln!(file, "Name=Test App").unwrap();
        writeln!(file, "Exec=btop").unwrap();
        writeln!(file, "Terminal=true").unwrap();
        writeln!(file, "[Desktop Action Extra]").unwrap();
        writeln!(file, "Name=Ignored Action").unwrap();
        writeln!(file, "Exec=wrong").unwrap();
        drop(file);

        let entry = parse_desktop_file(&file_path).unwrap();
        assert_eq!(entry.name, "Test App");
        assert_eq!(entry.exec, vec!["btop"]);
        assert!(entry.terminal);

        std::fs::remove_file(file_path).ok();
    }
}
