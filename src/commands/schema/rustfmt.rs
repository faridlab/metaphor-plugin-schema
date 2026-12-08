//! Format generated Rust with the consumer's own `rustfmt`.
//!
//! Every `.rs` file the generator writes, and every one `schema fmt` rewrites, goes through
//! [`RustFormatter`], so the consumer's `cargo fmt --check` passes on generated code and its gate
//! need not exclude it.
//!
//! Why `rustfmt` and not `prettyplease` (already a dependency): the goal is output that
//! `cargo fmt --check` accepts byte for byte, and only rustfmt itself gives that. prettyplease
//! prints from a `syn` tree, so it drops every non-doc comment (the generator banner, the
//! `// <<< CUSTOM` markers that hand code lives between) and its layout differs from rustfmt's.
//! It cannot stand in when rustfmt is missing either: a file it printed would still fail the
//! check and would lose its markers. So with no rustfmt the text is written as generated, and
//! the run says so once.
//!
//! rustfmt runs the way `cargo fmt` runs it for the consumer: from the consumer's root (so rustup
//! picks its `rust-toolchain.toml` and rustfmt finds its `rustfmt.toml`), with the edition of the
//! consumer's `Cargo.toml`, reading the text on stdin (so `mod` declarations are not followed
//! into other files). rustfmt is deterministic, so formatting twice gives the same bytes.

use std::fmt;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Why a text was left as it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum FormatError {
    /// No runnable `rustfmt` for the consumer's toolchain.
    Unavailable,
    /// rustfmt refused the text, normally because it does not parse.
    Rejected(String),
    /// The formatted text moved code across a `// <<< CUSTOM` marker, or reflowed a line an
    /// inline CUSTOM tag sits on. The merge places hand code by those markers, so such output is
    /// never written.
    MarkersMoved,
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => write!(f, "rustfmt is not available"),
            Self::Rejected(reason) => write!(f, "rustfmt rejected it: {reason}"),
            Self::MarkersMoved => {
                write!(
                    f,
                    "formatting would move code across a `// <<< CUSTOM` marker"
                )
            }
        }
    }
}

/// Formats Rust text as the consumer's `cargo fmt` would.
pub(super) struct RustFormatter {
    /// The consumer's root: rustfmt runs here.
    root: PathBuf,
    /// The edition passed to rustfmt, as `cargo fmt` passes it.
    edition: String,
    /// Whether `rustfmt --version` ran in `root`.
    available: bool,
}

impl RustFormatter {
    /// A formatter for the crate at `root`: reads its edition and checks that rustfmt runs there.
    pub(super) fn for_root(root: &Path) -> Self {
        // The generate command's output root can be the empty relative path (a schema at
        // `./schema`), which no process can be started in.
        let root = if root.as_os_str().is_empty() {
            Path::new(".")
        } else {
            root
        };
        let available = Command::new("rustfmt")
            .arg("--version")
            .current_dir(root)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        Self {
            root: root.to_path_buf(),
            edition: consumer_edition(root),
            available,
        }
    }

    /// Whether rustfmt can run; when it cannot, [`Self::format`] always fails with
    /// [`FormatError::Unavailable`].
    pub(super) fn is_available(&self) -> bool {
        self.available
    }

    /// The edition rustfmt is run with.
    pub(super) fn edition(&self) -> &str {
        &self.edition
    }

    /// `source` formatted by rustfmt. Fails rather than return text whose CUSTOM markers moved.
    pub(super) fn format(&self, source: &str) -> Result<String, FormatError> {
        if !self.available {
            return Err(FormatError::Unavailable);
        }
        let mut child = Command::new("rustfmt")
            .args(["--edition", &self.edition, "--emit", "stdout", "--quiet"])
            .current_dir(&self.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| FormatError::Rejected(e.to_string()))?;
        // Write on another thread: a large file would otherwise fill the stdout pipe while we
        // are still writing stdin, and both processes would wait on each other.
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| FormatError::Rejected("no stdin pipe".to_string()))?;
        let input = source.to_string();
        let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
        let output = child
            .wait_with_output()
            .map_err(|e| FormatError::Rejected(e.to_string()))?;
        writer
            .join()
            .map_err(|_| FormatError::Rejected("stdin writer panicked".to_string()))?
            .map_err(|e| FormatError::Rejected(e.to_string()))?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr);
            let first = err
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("no output");
            return Err(FormatError::Rejected(first.trim().to_string()));
        }
        let formatted =
            String::from_utf8(output.stdout).map_err(|e| FormatError::Rejected(e.to_string()))?;
        if markers_intact(source, &formatted) {
            Ok(formatted)
        } else {
            Err(FormatError::MarkersMoved)
        }
    }
}

/// The edition `cargo fmt` would pass for a crate at `root`: the nearest `Cargo.toml` with a
/// `[package]`, following `edition.workspace = true` up to `[workspace.package]`. A package that
/// names no edition is 2015, as cargo reads it. With no `Cargo.toml` at all, 2021, the edition
/// the generated code is written for.
fn consumer_edition(root: &Path) -> String {
    let mut wants_workspace = false;
    for dir in root.ancestors() {
        let Ok(text) = std::fs::read_to_string(dir.join("Cargo.toml")) else {
            continue;
        };
        let manifest = read_editions(&text);
        if wants_workspace {
            if let Some(edition) = manifest.workspace {
                return edition;
            }
            continue;
        }
        match manifest.package {
            Some(PackageEdition::Named(edition)) => return edition,
            Some(PackageEdition::FromWorkspace) => {
                if let Some(edition) = manifest.workspace {
                    return edition;
                }
                wants_workspace = true;
            }
            Some(PackageEdition::Default) => return "2015".to_string(),
            None => {}
        }
    }
    "2021".to_string()
}

/// What a `[package]` section says about its edition.
#[derive(Debug, PartialEq, Eq)]
enum PackageEdition {
    Named(String),
    FromWorkspace,
    Default,
}

/// The editions one `Cargo.toml` declares.
#[derive(Debug, Default, PartialEq, Eq)]
struct ManifestEditions {
    package: Option<PackageEdition>,
    workspace: Option<String>,
}

/// Read the `[package]` and `[workspace.package]` editions from a manifest, line by line; the
/// crate has no TOML parser and these keys are always plain one-line entries.
fn read_editions(text: &str) -> ManifestEditions {
    let mut out = ManifestEditions::default();
    let mut section = String::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.starts_with('[') {
            section = line
                .trim_matches(|c| c == '[' || c == ']')
                .trim()
                .to_string();
            if section == "package" && out.package.is_none() {
                out.package = Some(PackageEdition::Default);
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        let quoted = value.trim_matches('"').to_string();
        match (section.as_str(), key) {
            ("package", "edition") if value.contains("workspace") => {
                out.package = Some(PackageEdition::FromWorkspace);
            }
            ("package", "edition") => out.package = Some(PackageEdition::Named(quoted)),
            ("package", "edition.workspace") => out.package = Some(PackageEdition::FromWorkspace),
            ("workspace.package", "edition") => out.workspace = Some(quoted),
            _ => {}
        }
    }
    out
}

/// Whether a trimmed line is a whole-line CUSTOM marker (start, end, or a named paired form).
fn is_marker_line(trimmed: &str) -> bool {
    trimmed.starts_with("// <<< CUSTOM") || trimmed.starts_with("// END CUSTOM")
}

/// Whether formatting kept every CUSTOM marker where the merge expects it: the same marker lines
/// in the same order, the same code between each pair of neighbouring markers (compared on its
/// characters, ignoring the whitespace, commas, semicolons and braces rustfmt may change), and
/// each code line carrying an inline `<<< CUSTOM` tag still whole on one line. A file with no
/// marker has nothing to keep in place.
fn markers_intact(before: &str, after: &str) -> bool {
    if !before.contains("<<< CUSTOM") && !before.contains("END CUSTOM") {
        return true;
    }
    let (b, a) = (marker_layout(before), marker_layout(after));
    b == a
}

/// The shape [`markers_intact`] compares: per segment between whole-line markers, the marker
/// that closes it and the sorted characters of its code; plus every inline-tagged line, without
/// whitespace.
#[derive(Debug, PartialEq, Eq)]
struct MarkerLayout {
    segments: Vec<(String, Vec<char>)>,
    inline_tags: Vec<String>,
}

fn marker_layout(text: &str) -> MarkerLayout {
    let mut segments = Vec::new();
    let mut inline_tags = Vec::new();
    let mut chars: Vec<char> = Vec::new();
    let significant = |c: &char| !c.is_whitespace() && !matches!(c, ',' | ';' | '{' | '}');
    for line in text.lines() {
        let trimmed = line.trim();
        if is_marker_line(trimmed) {
            chars.sort_unstable();
            segments.push((trimmed.to_string(), std::mem::take(&mut chars)));
            continue;
        }
        if trimmed.contains("<<< CUSTOM") || trimmed.contains("END CUSTOM") {
            inline_tags.push(trimmed.chars().filter(|c| !c.is_whitespace()).collect());
        }
        chars.extend(line.chars().filter(significant));
    }
    chars.sort_unstable();
    segments.push((String::new(), chars));
    MarkerLayout {
        segments,
        inline_tags,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn formatter() -> RustFormatter {
        let dir = std::env::temp_dir();
        let f = RustFormatter::for_root(&dir);
        assert!(f.is_available(), "these tests need rustfmt on PATH");
        f
    }

    #[test]
    fn an_empty_relative_root_means_the_current_directory() {
        assert!(RustFormatter::for_root(Path::new("")).is_available());
    }

    #[test]
    fn formats_like_cargo_fmt_and_is_stable() {
        let f = formatter();
        let once = f
            .format("fn main(){let x=1;println!(\"{}\",x);}\n")
            .unwrap();
        assert_eq!(
            once,
            "fn main() {\n    let x = 1;\n    println!(\"{}\", x);\n}\n"
        );
        assert_eq!(f.format(&once).unwrap(), once);
    }

    #[test]
    fn keeps_custom_blocks_and_their_content_between_the_markers() {
        let f = formatter();
        let src = "impl A {\nfn a(&self){}\n    // <<< CUSTOM\nfn  hand( &self )->u8{ 1 }\n    // END CUSTOM\n}\nmod b;\n// <<< CUSTOM\nmod a;\n// END CUSTOM\n";
        let out = f.format(src).unwrap();
        assert!(out.contains("    // <<< CUSTOM\n    fn hand(&self) -> u8 {\n        1\n    }\n    // END CUSTOM\n"), "{out}");
        // `mod a;` sits inside the block, `mod b;` outside: sorting must not swap them.
        assert!(
            out.contains("mod b;\n// <<< CUSTOM\nmod a;\n// END CUSTOM\n"),
            "{out}"
        );
    }

    #[test]
    fn unparsable_text_is_rejected_not_mangled() {
        let f = formatter();
        assert!(matches!(
            f.format("fn main( {"),
            Err(FormatError::Rejected(_))
        ));
    }

    #[test]
    fn a_marker_crossing_is_detected() {
        let before = "a();\n// <<< CUSTOM\nb();\n// END CUSTOM\n";
        let moved = "// <<< CUSTOM\na();\nb();\n// END CUSTOM\n";
        assert!(markers_intact(before, before));
        assert!(!markers_intact(before, moved));
        let reflowed_tag = "let x = f(a, b); // <<< CUSTOM\n";
        assert!(!markers_intact(
            reflowed_tag,
            "let x = f(\n    a, b); // <<< CUSTOM\n"
        ));
    }

    #[test]
    fn edition_follows_the_manifest_as_cargo_reads_it() {
        assert_eq!(
            read_editions("[package]\nname = \"x\"\nedition = \"2024\"\n").package,
            Some(PackageEdition::Named("2024".into()))
        );
        assert_eq!(
            read_editions("[package]\nname = \"x\"\n").package,
            Some(PackageEdition::Default)
        );
        assert_eq!(
            read_editions("[package]\nedition.workspace = true\n").package,
            Some(PackageEdition::FromWorkspace)
        );
        assert_eq!(
            read_editions("[workspace.package]\nedition = \"2021\"\n").workspace,
            Some("2021".into())
        );
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[workspace.package]\nedition = \"2024\"\n",
        )
        .unwrap();
        let member = dir.path().join("member");
        std::fs::create_dir(&member).unwrap();
        std::fs::write(
            member.join("Cargo.toml"),
            "[package]\nname = \"m\"\nedition = { workspace = true }\n",
        )
        .unwrap();
        assert_eq!(consumer_edition(&member), "2024");
    }
}
