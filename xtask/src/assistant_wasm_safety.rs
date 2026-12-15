//! `cargo xtask assistant-wasm-safety`: deny wasm-hostile std APIs in Assistant code that is
//! compiled for wasm32.
//!
//! Connect, send, compaction and tool logs must not call `std::time::SystemTime::now`,
//! `std::env::temp_dir`, `std::process::id`, blocking `std::thread::{spawn,sleep,Builder}`, or
//! `std::fs::{…}` outside `#[cfg(not(target_arch = "wasm32"))]` (or `#[cfg(test)]`) items.
//! Use `web_time`, `solidcraft_io::vfs`, or a cfg-gated desktop path instead.

use std::path::{Path, PathBuf};

const ROOTS: &[&str] = &[
    "crates/ui-egui/src/agent_chat",
    "crates/ui-egui/src/ai_connect.rs",
    "apps/solidcraft-web/src/agent_net.rs",
];

/// Patterns that panic or block on wasm32-unknown-unknown when reached from Assistant Connect /
/// send / compaction. `web_time::…` and cfg-gated desktop modules are fine.
const FORBIDDEN: &[(&str, &str)] = &[
    ("std::time::SystemTime::now", "use web_time::SystemTime::now"),
    ("std::time::Instant::now", "use web_time::Instant::now"),
    ("std::env::temp_dir", "use solidcraft_io::vfs::temp_dir"),
    ("std::process::id", "use an atomic counter (no process id on wasm)"),
    ("std::process::Command", "desktop-only; cfg(not(target_arch = \"wasm32\"))"),
    ("std::thread::spawn", "desktop-only; cfg(not(target_arch = \"wasm32\"))"),
    ("std::thread::Builder", "desktop-only; cfg(not(target_arch = \"wasm32\"))"),
    ("std::thread::sleep", "desktop-only; cfg(not(target_arch = \"wasm32\"))"),
    ("std::thread::scope", "desktop-only; cfg(not(target_arch = \"wasm32\"))"),
    ("std::fs::", "desktop-only or vfs; cfg(not(target_arch = \"wasm32\"))"),
    ("std::env::current_dir", "desktop-only; cfg(not(target_arch = \"wasm32\"))"),
    ("std::env::current_exe", "desktop-only; cfg(not(target_arch = \"wasm32\"))"),
];

/// Modules that are entirely omitted from the wasm build (`#[cfg(not(target_arch = "wasm32"))]
/// mod …` in `agent_chat/mod.rs`). Their sources may use desktop APIs freely.
const DESKTOP_ONLY_FILES: &[&str] = &["acp_client.rs", "discover.rs", "export.rs", "paste.rs", "process.rs"];

pub fn run(root: &Path) -> Result<(), String> {
    let mut hits = Vec::new();
    for entry in ROOTS {
        let path = root.join(entry);
        if path.is_file() {
            scan_file(&path, root, &mut hits)?;
        } else if path.is_dir() {
            for file in rust_files(&path)? {
                let name = file.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name.ends_with("tests.rs") || DESKTOP_ONLY_FILES.contains(&name) {
                    continue;
                }
                scan_file(&file, root, &mut hits)?;
            }
        } else {
            return Err(format!("assistant-wasm-safety: missing {entry}"));
        }
    }
    if hits.is_empty() {
        println!("assistant-wasm-safety: no wasm-hostile std APIs in Assistant wasm paths");
        return Ok(());
    }
    let mut msg = String::from("assistant-wasm-safety: wasm-hostile std APIs in Assistant code compiled for wasm32:\n");
    for h in &hits {
        msg.push_str(h);
        msg.push('\n');
    }
    msg.push_str("Gate the call with #[cfg(not(target_arch = \"wasm32\"))] or replace it (see the hint).\n");
    Err(msg)
}

fn rust_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d).map_err(|e| format!("{}: {e}", d.display()))? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(path);
            }
        }
    }
    out.sort();
    Ok(out)
}

fn scan_file(path: &Path, root: &Path, hits: &mut Vec<String>) -> Result<(), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let lines: Vec<&str> = text.lines().collect();
    let skip = gated_ranges(&lines);
    let rel = path.strip_prefix(root).unwrap_or(path);
    for (i, line) in lines.iter().enumerate() {
        let n = i + 1;
        // skip ranges are 1-based inclusive start..=end of the gated item body.
        if skip.iter().any(|&(a, b)| n >= a && n <= b) {
            continue;
        }
        let trimmed = line.trim();
        if trimmed.starts_with("//") || trimmed.starts_with("///") || trimmed.starts_with("//!") {
            continue;
        }
        for &(needle, hint) in FORBIDDEN {
            if !line.contains(needle) {
                continue;
            }
            hits.push(format!("{}:{n}: `{needle}` — {hint}", rel.display()));
        }
    }
    Ok(())
}

/// Line ranges (1-based inclusive) covered by `#[cfg(not(target_arch = "wasm32"))]`,
/// `#[cfg(test)]`, or `#[cfg(…test…)]` items (fn / impl / mod / const / type / struct / enum /
/// and `cfg` blocks).
fn gated_ranges(lines: &[&str]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let s = lines[i].trim();
        let not_wasm = s.starts_with("#[") && s.contains("not(target_arch = \"wasm32\")");
        let is_test = s.starts_with("#[cfg(test)]")
            || (s.starts_with("#[cfg(") && s.contains("test") && !s.contains("not(test)") && !not_wasm);
        if !not_wasm && !is_test {
            i += 1;
            continue;
        }
        let attr_line = i + 1;
        let mut j = i + 1;
        while j < lines.len() && (lines[j].trim().is_empty() || lines[j].trim().starts_with("#[")) {
            j += 1;
        }
        if j >= lines.len() {
            break;
        }
        let item = lines[j].trim();
        // `#[cfg(test)] mod …` is almost always at the end of the file, and test bodies are full of
        // braces in JSON/string literals that defeat naive brace matching — gate through EOF.
        if is_test && item.starts_with("mod ") {
            out.push((attr_line, lines.len()));
            break;
        }
        // `cfg` block: `#[cfg(...)] { … }`
        if item.starts_with('{') || item == "{" {
            if let Some(end) = brace_end(lines, j) {
                out.push((attr_line, end));
                i = end; // 1-based end → next 0-based index is end
                continue;
            }
        }
        // Item with a body (fn / impl / mod / struct / enum / …).
        if item_has_body(item) || lines[j..].iter().take(20).any(|l| l.contains('{')) {
            if let Some(end) = brace_end_from_item(lines, j) {
                out.push((attr_line, end));
                i = end;
                continue;
            }
        }
        // Single-line item (use, const, type, static) with no brace body: just the attr + item.
        out.push((attr_line, j + 1));
        i = j + 1;
    }
    out
}

fn item_has_body(item: &str) -> bool {
    let head = item.split_whitespace().next().unwrap_or("");
    matches!(head, "fn" | "pub" | "impl" | "mod" | "struct" | "enum" | "trait" | "async" | "unsafe" | "const")
}

/// End line (1-based) of the `{…}` that opens at or after `start` (0-based).
fn brace_end_from_item(lines: &[&str], start: usize) -> Option<usize> {
    let mut k = start;
    while k < lines.len() && !lines[k].contains('{') {
        k += 1;
    }
    if k >= lines.len() {
        return None;
    }
    brace_end(lines, k)
}

fn brace_end(lines: &[&str], open_line: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut started = false;
    let mut k = open_line;
    while k < lines.len() {
        depth += lines[k].chars().filter(|&c| c == '{').count() as i32;
        depth -= lines[k].chars().filter(|&c| c == '}').count() as i32;
        if lines[k].contains('{') {
            started = true;
        }
        k += 1;
        if started && depth <= 0 {
            return Some(k); // 1-based last line of the block
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn not_wasm_fn_body_is_skipped() {
        let lines = [
            "#[cfg(not(target_arch = \"wasm32\"))]",
            "fn f() {",
            "    let _ = std::fs::read(\"x\");",
            "    if true {",
            "        let _ = std::fs::write(\"y\", b\"\");",
            "    }",
            "}",
            "fn g() {",
            "    let _ = std::time::SystemTime::now();",
            "}",
        ];
        let skip = gated_ranges(&lines);
        assert!(skip.iter().any(|&(a, b)| 3 >= a && 3 <= b), "fs::read should be gated: {skip:?}");
        assert!(skip.iter().any(|&(a, b)| 5 >= a && 5 <= b), "nested fs::write should be gated: {skip:?}");
        assert!(!skip.iter().any(|&(a, b)| 9 >= a && 9 <= b), "ungated SystemTime must not be skipped: {skip:?}");
    }

    #[test]
    fn cfg_block_is_skipped() {
        let lines = [
            "fn is_plan() {",
            "    #[cfg(not(target_arch = \"wasm32\"))]",
            "    {",
            "        let _ = std::fs::canonicalize(\"x\");",
            "    }",
            "}",
        ];
        let skip = gated_ranges(&lines);
        assert!(skip.iter().any(|&(a, b)| 4 >= a && 4 <= b), "{skip:?}");
    }
}
