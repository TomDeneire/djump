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
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const KEYS: &[char] = &[
    'h', 'j', 'k', 'l', 'a', 's', 'd', 'f', 'g', ';', 'w', 'e', 'r', 't', 'y', 'u', 'i', 'o',
    'p', 'z', 'x', 'c', 'v', 'b', 'n', 'm', '1', '2', '3', '4', '5', '6', '7', '8', '9', '0',
];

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

/// Build the tree starting from the grandparent (or as high as we can go).
/// The tree goes: grandparent -> its children (including parent) -> parent's children
/// (including cwd) -> cwd's children -> grandchildren.
fn build_tree(cwd: &Path) -> TreeNode {
    let parent = cwd.parent();
    let grandparent = parent.and_then(|p| p.parent());

    // Determine the root of our tree
    let root_path = grandparent
        .or(parent)
        .unwrap_or(cwd)
        .to_path_buf();

    build_node(&root_path, cwd, 0, &root_path)
}

fn build_node(path: &Path, cwd: &Path, depth: usize, root: &Path) -> TreeNode {
    let is_cwd = path == cwd;
    let max_depth_from_root = if let Some(gp) = cwd.parent().and_then(|p| p.parent()) {
        if root == gp { 4 } else { 3 } // gp(0)->parent(1)->cwd(2)->child(3)->gchild(4)
    } else if cwd.parent().is_some() {
        3
    } else {
        2
    };

    let children = if depth < max_depth_from_root {
        // Only expand children if this node is on the path to/from CWD,
        // or is CWD itself, or is a child of CWD
        let dominated = is_ancestor(path, cwd) || is_cwd || is_ancestor(cwd, path);
        // For siblings of parent (uncles) and siblings of cwd, don't recurse
        // For the path from root->cwd, and cwd's subtree, do recurse
        if dominated || is_cwd {
            subdirs(path)
                .into_iter()
                .map(|child| build_node(&child, cwd, depth + 1, root))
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

/// Flatten the tree into lines with tree-drawing prefixes.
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
        key: None, // assigned later
        path: node.path.clone(),
        is_cwd: node.is_cwd,
        prefix: connector,
        name: node.name.clone(),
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

fn assign_keys(entries: &mut [FlatEntry]) {
    let mut key_idx = 0;
    for entry in entries.iter_mut() {
        if !entry.is_cwd {
            if key_idx < KEYS.len() {
                entry.key = Some(KEYS[key_idx]);
                key_idx += 1;
            }
        }
    }
}

fn centered_rect(width: u16, height: u16, area: Rect) -> Rect {
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    Rect::new(x, y, width.min(area.width), height.min(area.height))
}

fn run_ui(entries: &[FlatEntry]) -> io::Result<Option<PathBuf>> {
    enable_raw_mode()?;
    let mut stderr = io::stderr();
    execute!(stderr, EnterAlternateScreen)?;
    let backend = ratatui::backend::CrosstermBackend::new(stderr);
    let mut terminal = Terminal::new(backend)?;

    let result = loop {
        terminal.draw(|f| {
            let area = f.area();

            let mut lines: Vec<Line> = Vec::new();

            for entry in entries {
                let mut spans = Vec::new();

                // Key label or spacing
                if let Some(key) = entry.key {
                    spans.push(Span::styled(
                        format!(" [{}] ", key),
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    ));
                } else if entry.is_cwd {
                    spans.push(Span::styled("  *  ", Style::default().fg(Color::Magenta)));
                } else {
                    spans.push(Span::raw("     "));
                }

                // Tree prefix (connectors)
                spans.push(Span::styled(
                    &entry.prefix,
                    Style::default().fg(Color::DarkGray),
                ));

                // Directory name
                if entry.is_cwd {
                    spans.push(Span::styled(
                        format!("{}/", entry.name),
                        Style::default()
                            .fg(Color::Magenta)
                            .add_modifier(Modifier::BOLD),
                    ));
                    spans.push(Span::styled(
                        " (cwd)",
                        Style::default().fg(Color::DarkGray),
                    ));
                } else {
                    spans.push(Span::styled(
                        format!("{}/", entry.name),
                        Style::default().fg(Color::White),
                    ));
                }

                lines.push(Line::from(spans));
            }

            // Footer
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                " Press key to jump, q/Esc to cancel",
                Style::default().fg(Color::DarkGray),
            )));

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
                .title(" 🦘 djump ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(Color::Magenta));
            let paragraph = Paragraph::new(lines).block(block);
            f.render_widget(paragraph, popup_area);
        })?;

        if let Event::Key(key) = event::read()? {
            if key.kind != KeyEventKind::Press {
                continue;
            }
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') => break None,
                KeyCode::Char(c) => {
                    if let Some(entry) = entries.iter().find(|e| e.key == Some(c)) {
                        break Some(entry.path.clone());
                    }
                }
                _ => {}
            }
        }
    };

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;

    Ok(result)
}

fn main() {
    let cwd = env::current_dir().expect("cannot determine current directory");

    let tree = build_tree(&cwd);
    let mut entries = flatten_tree(&tree, "", true, true);
    assign_keys(&mut entries);

    if entries.len() <= 1 {
        eprintln!("No directories to jump to.");
        std::process::exit(1);
    }

    match run_ui(&entries) {
        Ok(Some(path)) => println!("{}", path.display()),
        Ok(None) => println!("{}", cwd.display()),
        Err(e) => {
            eprintln!("Error: {}", e);
            std::process::exit(1);
        }
    }
}
