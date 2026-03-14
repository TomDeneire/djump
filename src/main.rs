use crossterm::{
    event::{self, Event, KeyCode, KeyEventKind},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph},
    Terminal,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

// Key orders by keyboard layout, sorted by physical accessibility (home row first).
const KEYS_QWERTY: &[char] = &[
    'h', 'j', 'k', 'l', 'a', 's', 'd', 'f', 'g', ';', // home row
    'w', 'e', 'r', 't', 'y', 'u', 'i', 'o', 'p',       // top row (no q — quit)
    'z', 'x', 'c', 'v', 'b', 'n', 'm',                   // bottom row
    '1', '2', '3', '4', '5', '6', '7', '8', '9', '0',
];

const KEYS_AZERTY: &[char] = &[
    'h', 'j', 'k', 'l', 's', 'd', 'f', 'g', 'm',        // home row (no q — quit)
    'a', 'z', 'e', 'r', 't', 'y', 'u', 'i', 'o', 'p',   // top row
    'w', 'x', 'c', 'v', 'b', 'n',                         // bottom row
    '1', '2', '3', '4', '5', '6', '7', '8', '9', '0',
];

fn detect_keys() -> &'static [char] {
    // 1. Manual override via env var
    if let Ok(layout) = env::var("DJUMP_LAYOUT") {
        match layout.to_lowercase().as_str() {
            "azerty" => return KEYS_AZERTY,
            "qwerty" => return KEYS_QWERTY,
            _ => {}
        }
    }

    // 2. Try /etc/default/keyboard (Debian/Ubuntu)
    if let Ok(contents) = fs::read_to_string("/etc/default/keyboard") {
        for line in contents.lines() {
            if let Some(val) = line.trim().strip_prefix("XKBLAYOUT=") {
                let primary = val.trim_matches('"').to_lowercase();
                let primary = primary.split(',').next().unwrap_or("");
                if matches!(primary, "be" | "fr") {
                    return KEYS_AZERTY;
                }
            }
        }
    }

    // 3. Try /etc/vconsole.conf (Fedora/Arch)
    if let Ok(contents) = fs::read_to_string("/etc/vconsole.conf") {
        for line in contents.lines() {
            if let Some(val) = line.trim().strip_prefix("KEYMAP=") {
                let val = val.trim_matches('"').to_lowercase();
                if val.starts_with("be") || val.starts_with("fr") {
                    return KEYS_AZERTY;
                }
            }
        }
    }

    KEYS_QWERTY
}

// ── Frecency ──────────────────────────────────────────────

#[derive(Debug, Serialize, Deserialize, Clone)]
struct HistoryEntry {
    count: u64,
    last_used: u64, // unix timestamp
}

type History = HashMap<String, HistoryEntry>;

fn history_path() -> PathBuf {
    let home = env::var("HOME").unwrap_or_else(|_| ".".into());
    PathBuf::from(home)
        .join(".local/share/djump")
        .join("history.json")
}

fn load_history() -> History {
    let path = history_path();
    fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_history(history: &History) {
    let path = history_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(history) {
        let _ = fs::write(&path, json);
    }
}

fn record_jump(dir: &Path) {
    let mut history = load_history();
    let key = dir.to_string_lossy().to_string();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let entry = history.entry(key).or_insert(HistoryEntry {
        count: 0,
        last_used: now,
    });
    entry.count += 1;
    entry.last_used = now;
    save_history(&history);
}

fn frecency_score(entry: &HistoryEntry) -> f64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let days_ago = (now.saturating_sub(entry.last_used)) as f64 / 86400.0;
    let recency = 1.0 / (1.0 + days_ago / 7.0);
    entry.count as f64 * recency
}

// ── Tree building ─────────────────────────────────────────

struct TreeNode {
    name: String,
    path: PathBuf,
    is_cwd: bool,
    children: Vec<TreeNode>,
}

struct FlatEntry {
    key: Option<char>,
    path: PathBuf,
    is_cwd: bool,
    prefix: String,
    name: String,
    frecency: f64,
}

fn dir_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.display().to_string())
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return vec![];
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.path().is_dir())
        .map(|e| e.path())
        .collect();
    dirs.sort();
    dirs
}

/// Maximum number of entries before we start trimming levels.
const MAX_ENTRIES: usize = 25;

/// Count how many entries a level would add (without building the full tree).
fn count_subdirs(dir: &Path) -> usize {
    subdirs(dir).len()
}

/// Decide how many levels up and down to show, keeping total entries manageable.
/// Priority: children > parent/siblings > grandchildren > grandparent/uncles.
fn decide_levels(cwd: &Path) -> (usize, usize) {
    let children = subdirs(cwd);
    let n_children = children.len();

    // Always start with children (1 down)
    let mut total = n_children;
    let mut levels_down: usize = 1;
    let mut levels_up: usize = 0;

    // Try adding parent + siblings (1 up)
    if let Some(parent) = cwd.parent() {
        let n_siblings = count_subdirs(parent).saturating_sub(1); // exclude cwd itself
        if total + n_siblings + 1 <= MAX_ENTRIES {
            total += n_siblings + 1; // +1 for parent node
            levels_up = 1;
        }
    }

    // Try adding grandchildren (2 down)
    let n_grandchildren: usize = children.iter().map(|c| count_subdirs(c)).sum();
    if total + n_grandchildren <= MAX_ENTRIES {
        total += n_grandchildren;
        levels_down = 2;
    }

    // Try adding grandparent + uncles (2 up), only if we already have 1 up
    if levels_up == 1 {
        if let Some(grandparent) = cwd.parent().and_then(|p| p.parent()) {
            let n_uncles = count_subdirs(grandparent).saturating_sub(1); // exclude parent
            if total + n_uncles + 1 <= MAX_ENTRIES {
                levels_up = 2;
            }
        }
    }

    (levels_up, levels_down)
}

fn build_tree(cwd: &Path) -> TreeNode {
    let (levels_up, levels_down) = decide_levels(cwd);

    // Walk up to find the root
    let mut root_path = cwd.to_path_buf();
    for _ in 0..levels_up {
        if let Some(parent) = root_path.parent() {
            root_path = parent.to_path_buf();
        }
    }

    build_node(&root_path, cwd, 0, levels_up, levels_down)
}

fn build_node(
    path: &Path,
    cwd: &Path,
    depth: usize,
    levels_up: usize,
    levels_down: usize,
) -> TreeNode {
    let is_cwd = path == cwd;

    // max_depth = levels_up (root to cwd) + levels_down (cwd to deepest)
    let max_depth = levels_up + levels_down;

    let children = if depth < max_depth {
        let on_path_to_cwd = is_ancestor(path, cwd);
        let below_cwd = is_cwd || is_ancestor(cwd, path);
        // Expand: nodes on the ancestor path to cwd, cwd itself, and cwd's subtree
        if on_path_to_cwd || below_cwd {
            subdirs(path)
                .into_iter()
                .map(|child| build_node(&child, cwd, depth + 1, levels_up, levels_down))
                .collect()
        } else {
            vec![]
        }
    } else {
        vec![]
    };

    TreeNode {
        name: dir_name(path),
        path: path.to_path_buf(),
        is_cwd,
        children,
    }
}

fn is_ancestor(potential_ancestor: &Path, potential_descendant: &Path) -> bool {
    potential_descendant.starts_with(potential_ancestor) && potential_ancestor != potential_descendant
}

fn flatten_tree(node: &TreeNode, prefix: &str, is_last: bool, is_root: bool) -> Vec<FlatEntry> {
    let mut result = Vec::new();

    let connector = if is_root {
        String::new()
    } else if is_last {
        format!("{prefix}└── ")
    } else {
        format!("{prefix}├── ")
    };

    result.push(FlatEntry {
        key: None,
        path: node.path.clone(),
        is_cwd: node.is_cwd,
        prefix: connector,
        name: node.name.clone(),
        frecency: 0.0,
    });

    let child_prefix = if is_root {
        String::new()
    } else if is_last {
        format!("{prefix}    ")
    } else {
        format!("{prefix}│   ")
    };

    let count = node.children.len();
    for (i, child) in node.children.iter().enumerate() {
        let child_is_last = i == count - 1;
        result.extend(flatten_tree(child, &child_prefix, child_is_last, false));
    }

    result
}

/// Assign keys based on frecency: highest-scored entries get the most accessible keys.
fn assign_keys(entries: &mut [FlatEntry], history: &History, keys: &[char]) {
    // Compute frecency scores
    for entry in entries.iter_mut() {
        let key = entry.path.to_string_lossy().to_string();
        if let Some(h) = history.get(&key) {
            entry.frecency = frecency_score(h);
        }
    }

    // Build list of (index, frecency) for jumpable entries, sorted by frecency descending
    let mut jumpable: Vec<(usize, f64)> = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| !e.is_cwd)
        .map(|(i, e)| (i, e.frecency))
        .collect();
    jumpable.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());

    // Assign keys in order of accessibility to highest-frecency entries
    for (key_idx, (entry_idx, _)) in jumpable.iter().enumerate() {
        if key_idx < keys.len() {
            entries[*entry_idx].key = Some(keys[key_idx]);
        }
    }
}

// ── UI ────────────────────────────────────────────────────

fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    Rect::new(x, y, width.min(area.width), height.min(area.height))
}

enum Mode {
    Normal,
    Filter(String),
}

fn matches_filter(name: &str, filter: &str) -> bool {
    let name_lower = name.to_lowercase();
    let filter_lower = filter.to_lowercase();
    // Substring match
    if name_lower.contains(&filter_lower) {
        return true;
    }
    // Fuzzy: all filter chars appear in order
    let mut chars = filter_lower.chars();
    let mut current = chars.next();
    for c in name_lower.chars() {
        if let Some(fc) = current {
            if c == fc {
                current = chars.next();
            }
        } else {
            break;
        }
    }
    current.is_none()
}

/// Build spans for a directory name with fuzzy-matched characters highlighted.
fn highlight_name(name: &str, filter: &str, base_style: Style) -> Vec<Span<'static>> {
    let highlight_style = base_style
        .fg(Color::Yellow)
        .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);

    let name_chars: Vec<char> = name.chars().collect();
    let filter_lower: Vec<char> = filter.to_lowercase().chars().collect();

    // Find which character positions match (fuzzy)
    let mut match_positions = Vec::new();
    let mut fi = 0;
    for (ni, &nc) in name_chars.iter().enumerate() {
        if fi < filter_lower.len() && nc.to_lowercase().next() == Some(filter_lower[fi]) {
            match_positions.push(ni);
            fi += 1;
        }
    }

    // If not a full fuzzy match, don't highlight (shouldn't happen since we pre-filter)
    if fi < filter_lower.len() {
        return vec![Span::styled(format!("{name}/"), base_style)];
    }

    // Build spans: group consecutive chars into highlighted/non-highlighted runs
    let mut spans = Vec::new();
    let mut buf = String::new();
    let mut in_highlight = false;

    for (i, &c) in name_chars.iter().enumerate() {
        let is_match = match_positions.contains(&i);
        if is_match != in_highlight {
            if !buf.is_empty() {
                let style = if in_highlight { highlight_style } else { base_style };
                spans.push(Span::styled(buf.clone(), style));
                buf.clear();
            }
            in_highlight = is_match;
        }
        buf.push(c);
    }
    buf.push('/');
    let style = if in_highlight { highlight_style } else { base_style };
    spans.push(Span::styled(buf, style));

    spans
}

fn build_lines<'a>(entries: &'a [FlatEntry], mode: &'a Mode) -> Vec<Line<'a>> {
    let mut lines: Vec<Line> = Vec::new();

    for entry in entries {
        let visible = match mode {
            Mode::Normal => true,
            Mode::Filter(f) if f.is_empty() => true,
            Mode::Filter(f) => entry.is_cwd || matches_filter(&entry.name, f),
        };
        if !visible {
            continue;
        }

        let mut spans = Vec::new();

        let in_filter = matches!(mode, Mode::Filter(_));
        if let Some(key) = entry.key {
            if in_filter {
                spans.push(Span::styled("     ", Style::default()));
            } else {
                spans.push(Span::styled(
                    format!(" [{}] ", key),
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ));
            }
        } else if entry.is_cwd {
            spans.push(Span::styled("  *  ", Style::default().fg(Color::Blue)));
        } else {
            spans.push(Span::raw("     "));
        }

        spans.push(Span::styled(
            entry.prefix.clone(),
            Style::default().fg(Color::DarkGray),
        ));

        if entry.is_cwd {
            spans.push(Span::styled(
                format!("{}/", entry.name),
                Style::default()
                    .fg(Color::Blue)
                    .add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(" (cwd)", Style::default().fg(Color::DarkGray)));
        } else {
            let name_style = if entry.frecency > 0.0 {
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::White)
            };
            match mode {
                Mode::Filter(f) if !f.is_empty() => {
                    spans.extend(highlight_name(&entry.name, f, name_style));
                }
                _ => {
                    spans.push(Span::styled(format!("{}/", entry.name), name_style));
                }
            }
        }

        lines.push(Line::from(spans));
    }

    lines
}

fn run_ui(entries: &[FlatEntry]) -> io::Result<Option<PathBuf>> {
    enable_raw_mode()?;
    let mut stderr = io::stderr();
    execute!(stderr, EnterAlternateScreen)?;
    let backend = ratatui::backend::CrosstermBackend::new(stderr);
    let mut terminal = Terminal::new(backend)?;

    let mut mode = Mode::Normal;

    let result = loop {
        terminal.draw(|f| {
            let area = f.area();

            let mut lines = build_lines(entries, &mode);

            // Footer
            lines.push(Line::from(""));
            match &mode {
                Mode::Normal => {
                    lines.push(Line::from(Span::styled(
                        " key: jump  /: filter  q/Esc: cancel",
                        Style::default().fg(Color::DarkGray),
                    )));
                }
                Mode::Filter(f) => {
                    lines.push(Line::from(vec![
                        Span::styled(" /", Style::default().fg(Color::Cyan)),
                        Span::styled(
                            f.clone(),
                            Style::default()
                                .fg(Color::Cyan)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            "▌ Enter: jump  Esc: clear",
                            Style::default().fg(Color::DarkGray),
                        ),
                    ]));
                }
            }

            let max_line_width = lines
                .iter()
                .map(|l| l.spans.iter().map(|s| s.content.len()).sum::<usize>())
                .max()
                .unwrap_or(20) as u16;
            let popup_w = (max_line_width + 4).min(area.width.saturating_sub(4));
            let popup_h = (lines.len() as u16 + 2).min(area.height.saturating_sub(2));

            let popup_area = centered_rect(popup_w, popup_h, area);

            f.render_widget(Clear, popup_area);
            let block = Block::default()
                .title(" 🦘 ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Blue));
            let paragraph = Paragraph::new(lines).block(block);
            f.render_widget(paragraph, popup_area);
        })?;

        if let Event::Key(key) = event::read()? {
            if key.kind != KeyEventKind::Press {
                continue;
            }
            match &mode {
                Mode::Normal => match key.code {
                    KeyCode::Esc | KeyCode::Char('q') => break None,
                    KeyCode::Char('/') => {
                        mode = Mode::Filter(String::new());
                    }
                    KeyCode::Char(c) => {
                        if let Some(entry) = entries.iter().find(|e| e.key == Some(c)) {
                            break Some(entry.path.clone());
                        }
                    }
                    _ => {}
                },
                Mode::Filter(filter) => match key.code {
                    KeyCode::Esc => {
                        mode = Mode::Normal;
                    }
                    KeyCode::Backspace => {
                        let mut f = filter.clone();
                        f.pop();
                        if f.is_empty() {
                            mode = Mode::Normal;
                        } else {
                            mode = Mode::Filter(f);
                        }
                    }
                    KeyCode::Enter => {
                        // Jump to first visible, non-cwd entry
                        let target = entries.iter().find(|e| {
                            !e.is_cwd
                                && e.key.is_some()
                                && (filter.is_empty() || matches_filter(&e.name, filter))
                        });
                        if let Some(entry) = target {
                            break Some(entry.path.clone());
                        }
                    }
                    KeyCode::Char(c) => {
                        let mut f = filter.clone();
                        f.push(c);
                        mode = Mode::Filter(f);
                    }
                    _ => {}
                },
            }
        }
    };

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;

    Ok(result)
}

fn main() {
    let cwd = env::current_dir().expect("cannot determine current directory");
    let history = load_history();
    let keys = detect_keys();

    let tree = build_tree(&cwd);
    let mut entries = flatten_tree(&tree, "", true, true);
    assign_keys(&mut entries, &history, keys);

    if entries.len() <= 1 {
        eprintln!("No directories to jump to.");
        std::process::exit(1);
    }

    match run_ui(&entries) {
        Ok(Some(path)) => {
            record_jump(&path);
            println!("{}", path.display());
        }
        Ok(None) => println!("{}", cwd.display()),
        Err(e) => {
            eprintln!("Error: {}", e);
            std::process::exit(1);
        }
    }
}
