//! Design documents in a folder: the plain-text prose and diagram files an extraction reads. The text is sent for one call
//! and not stored by the backend. Only text formats are read (Markdown, AsciiDoc, reStructuredText, plain text, PlantUML,
//! Mermaid); a file of any other kind is ignored. What does not fit is reported, never silently dropped or cut short.

use serde::Serialize;
use std::path::Path;

/// Extensions read, lowercase, matched without regard to case.
pub const EXTENSIONS: &[&str] = &["md", "adoc", "rst", "txt", "puml", "plantuml", "mmd", "mermaid"];

/// The backend refuses more than this many documents in one extraction.
pub const MAX_DOCUMENTS: usize = 200;
/// The backend leaves out a document larger than this.
pub const MAX_FILE_BYTES: usize = 256 * 1024;
/// What one extraction takes (the backend's `extraction.max-chars` is 300000, and each document is headed by its path), so
/// the folder is cut into runs here instead of being refused there.
pub const MAX_TOTAL_BYTES: usize = 270_000;

/// Folders that never hold design documents.
const SKIPPED_DIRS: &[&str] = &["node_modules", "target", "build", "dist", "out", "vendor", "reviews", "__pycache__", "venv"];

#[derive(Debug, Serialize, PartialEq)]
pub struct Doc {
    /// The path relative to the folder, with `/` separators: the evidence reference the design components carry.
    pub path: String,
    pub content: String,
}

#[derive(Debug, Default)]
pub struct Collected {
    pub documents: Vec<Doc>,
    /// What was not sent, each with the reason, so the user can run the rest or fix the file.
    pub left_out: Vec<String>,
    /// The size of the text sent, in bytes.
    pub bytes: usize,
}

/// The design documents under `folder`, in path order. A hidden folder, a link and the usual build and dependency folders are
/// not entered. Errors when the folder does not exist or is not a folder.
pub fn collect(folder: &Path) -> Result<Collected, String> {
    let meta = std::fs::metadata(folder).map_err(|e| format!("cannot read the design folder {}: {e}", folder.display()))?;
    if !meta.is_dir() {
        return Err(format!("{} is not a folder", folder.display()));
    }
    let mut files = Vec::new();
    walk(folder, folder, &mut files)?;
    files.sort();

    let mut out = Collected::default();
    for rel in files {
        let full = folder.join(&rel);
        let size = match std::fs::metadata(&full) {
            Ok(m) => m.len() as usize,
            Err(e) => {
                out.left_out.push(format!("{rel} (unreadable: {e})"));
                continue;
            }
        };
        if size == 0 {
            out.left_out.push(format!("{rel} (empty)"));
        } else if size > MAX_FILE_BYTES {
            out.left_out.push(format!("{rel} (over {} KiB)", MAX_FILE_BYTES / 1024));
        } else if out.documents.len() >= MAX_DOCUMENTS {
            out.left_out.push(format!("{rel} (more than {MAX_DOCUMENTS} documents: run the rest separately)"));
        } else if out.bytes + size > MAX_TOTAL_BYTES {
            out.left_out.push(format!("{rel} (over what one extraction takes: run the rest separately)"));
        } else {
            match std::fs::read_to_string(&full) {
                Ok(content) if !content.trim().is_empty() => {
                    out.bytes += content.len();
                    out.documents.push(Doc { path: rel, content });
                }
                Ok(_) => out.left_out.push(format!("{rel} (empty)")),
                Err(_) => out.left_out.push(format!("{rel} (not UTF-8 text)")),
            }
        }
    }
    if out.documents.is_empty() {
        return Err(format!(
            "no design documents found in {}. Looked for {}.{}",
            folder.display(),
            EXTENSIONS.iter().map(|e| format!(".{e}")).collect::<Vec<_>>().join(", "),
            if out.left_out.is_empty() { String::new() } else { format!(" Left out: {}.", out.left_out.join("; ")) }
        ));
    }
    Ok(out)
}

fn walk(root: &Path, dir: &Path, files: &mut Vec<String>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_symlink() {
            continue;
        }
        let path = entry.path();
        if kind.is_dir() {
            if !name.starts_with('.') && !SKIPPED_DIRS.contains(&name.as_str()) {
                walk(root, &path, files)?;
            }
        } else if kind.is_file() && is_design_file(&name) {
            if let Ok(rel) = path.strip_prefix(root) {
                files.push(rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/"));
            }
        }
    }
    Ok(())
}

fn is_design_file(name: &str) -> bool {
    if name.starts_with('.') {
        return false;
    }
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn temp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("meridian-design-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(dir: &Path, rel: &str, content: &str) {
        let p = dir.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content).unwrap();
    }

    #[test]
    fn reads_text_prose_and_diagrams_in_path_order_with_relative_paths() {
        let d = temp();
        write(&d, "overview.md", "Payments calls Ledger.");
        write(&d, "diagrams/flow.PUML", "@startuml\nA -> B\n@enduml");
        write(&d, "diagrams/flow.mmd", "graph TD; A-->B");
        write(&d, "adr/0001.adoc", "= ADR");
        write(&d, "notes.rst", "Notes");
        write(&d, "plain.txt", "text");
        write(&d, "spec.docx", "binary");
        write(&d, "main.rs", "fn main() {}");

        let c = collect(&d).unwrap();

        let paths: Vec<&str> = c.documents.iter().map(|x| x.path.as_str()).collect();
        assert_eq!(paths, vec!["adr/0001.adoc", "diagrams/flow.PUML", "diagrams/flow.mmd", "notes.rst", "overview.md", "plain.txt"]);
        assert!(c.left_out.is_empty(), "files of other kinds are ignored, not reported: {:?}", c.left_out);
        fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn does_not_enter_hidden_build_or_dependency_folders() {
        let d = temp();
        write(&d, "design.md", "x");
        write(&d, ".git/notes.md", "x");
        write(&d, "node_modules/pkg/README.md", "x");
        write(&d, "target/doc.md", "x");
        write(&d, "reviews/full/report.md", "x");
        write(&d, ".hidden.md", "x");

        let c = collect(&d).unwrap();
        assert_eq!(c.documents.len(), 1);
        assert_eq!(c.documents[0].path, "design.md");
        fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn reports_what_it_leaves_out_and_why() {
        let d = temp();
        write(&d, "ok.md", "fine");
        write(&d, "empty.md", "  \n");
        write(&d, "big.md", &"x".repeat(MAX_FILE_BYTES + 1));
        fs::write(d.join("binary.txt"), [0xff, 0xfe, 0x00, 0x9f]).unwrap();

        let c = collect(&d).unwrap();
        assert_eq!(c.documents.len(), 1);
        let left = c.left_out.join("|");
        assert!(left.contains("big.md (over 256 KiB)"), "{left}");
        assert!(left.contains("empty.md (empty)"), "{left}");
        assert!(left.contains("binary.txt (not UTF-8 text)"), "{left}");
        fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn stops_at_what_one_extraction_takes_and_says_so() {
        let d = temp();
        let chunk = "y".repeat(MAX_FILE_BYTES - 10);
        write(&d, "a.md", &chunk);
        write(&d, "b.md", &chunk);
        write(&d, "c.md", "small");

        let c = collect(&d).unwrap();
        assert_eq!(c.documents.iter().map(|x| x.path.as_str()).collect::<Vec<_>>(), vec!["a.md", "c.md"]);
        assert!(c.bytes <= MAX_TOTAL_BYTES);
        assert!(c.left_out.iter().any(|l| l.starts_with("b.md") && l.contains("run the rest separately")), "{:?}", c.left_out);
        fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn a_missing_folder_a_file_and_a_folder_with_no_documents_are_errors() {
        let d = temp();
        assert!(collect(&d.join("nope")).unwrap_err().contains("cannot read the design folder"));
        write(&d, "a.md", "x");
        assert!(collect(&d.join("a.md")).unwrap_err().contains("is not a folder"));
        let empty = temp();
        write(&empty, "code.rs", "x");
        assert!(collect(&empty).unwrap_err().contains("no design documents found"));
        fs::remove_dir_all(&d).ok();
        fs::remove_dir_all(&empty).ok();
    }

    #[cfg(unix)]
    #[test]
    fn does_not_follow_links() {
        let d = temp();
        let outside = temp();
        write(&outside, "secret.md", "private");
        write(&d, "design.md", "x");
        std::os::unix::fs::symlink(&outside, d.join("link")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret.md"), d.join("secret.md")).unwrap();

        let c = collect(&d).unwrap();
        assert_eq!(c.documents.len(), 1);
        fs::remove_dir_all(&d).ok();
        fs::remove_dir_all(&outside).ok();
    }
}
