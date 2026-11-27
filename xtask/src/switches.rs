//! Every `VICTORY_*` switch the documents name is read by the code (#49).
//!
//! A switch is read through a string literal of its whole name
//! (`std::env::var("VICTORY_X")`, `crate::switch::on("VICTORY_X")`,
//! `crate::ab::pick("VICTORY_X")`), so a name the Markdown files give must
//! appear quoted in at least one Rust file, or be read by one of the start
//! scripts in `scripts/` (`${VICTORY_X:-}`, `$env:VICTORY_X`, docs/linux.md).
//! xtask's own files are left out of the search: this module's tests name
//! switches of their own.

use std::collections::BTreeSet;

/// The `VICTORY_*` names in `text`, without trailing underscores (a prefix
/// such as `VICTORY_` alone or `VICTORY_...` is not a name).
fn names(text: &str) -> BTreeSet<String> {
    const PREFIX: &str = "VICTORY_";
    let mut found = BTreeSet::new();
    let mut rest = text;
    while let Some(at) = rest.find(PREFIX) {
        let tail = &rest[at + PREFIX.len()..];
        let len = tail
            .bytes()
            .take_while(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
            .count();
        let suffix = tail[..len].trim_end_matches('_');
        if !suffix.is_empty() {
            found.insert(format!("{PREFIX}{suffix}"));
        }
        rest = &tail[len..];
    }
    found
}

/// The names of `documented` that no text of `sources` holds in quotes.
fn unread<'a>(documented: &'a BTreeSet<String>, sources: &[String]) -> Vec<&'a str> {
    documented
        .iter()
        .filter(|name| {
            let quoted = format!("\"{name}\"");
            !sources.iter().any(|s| s.contains(&quoted))
        })
        .map(String::as_str)
        .collect()
}

/// Whether the shell, PowerShell or Python script `text` reads `name`:
/// `${NAME}`, `${NAME:-..}`, `$NAME`, `$env:NAME` or `"NAME"`.
fn script_reads(text: &str, name: &str) -> bool {
    let is_name = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_';
    ["${", "$env:", "$", "\"", "'"].iter().any(|lead| {
        let wanted = format!("{lead}{name}");
        text.match_indices(&wanted).any(|(at, _)| {
            let next = text.as_bytes().get(at + wanted.len()).copied();
            next.is_none_or(|b| !is_name(b))
        })
    })
}

#[test]
fn documented_switches_are_read() {
    let root = crate::workspace_root();
    let files = crate::policy::list_files(&root, false).unwrap();
    let read = |path: &String| std::fs::read_to_string(root.join(path)).ok();
    let mut documented = BTreeSet::new();
    let mut doc_of = Vec::new();
    for path in files.iter().filter(|p| p.ends_with(".md")) {
        for name in names(&read(path).unwrap_or_default()) {
            doc_of.push((name.clone(), path.clone()));
            documented.insert(name);
        }
    }
    let sources: Vec<String> = files
        .iter()
        .filter(|p| p.ends_with(".rs") && !p.starts_with("xtask/"))
        .filter_map(read)
        .collect();
    assert!(
        !documented.is_empty(),
        "no VICTORY_* names found in the Markdown files"
    );
    let scripts: Vec<String> = files
        .iter()
        .filter(|p| p.starts_with("scripts/"))
        .filter(|p| [".sh", ".ps1", ".py"].iter().any(|e| p.ends_with(e)))
        .filter_map(read)
        .collect();
    let dead: Vec<&str> = unread(&documented, &sources)
        .into_iter()
        .filter(|name| !scripts.iter().any(|s| script_reads(s, name)))
        .collect();
    let report: Vec<String> = dead
        .iter()
        .map(|name| {
            let docs: Vec<&str> = doc_of
                .iter()
                .filter(|(n, _)| n == name)
                .map(|(_, p)| p.as_str())
                .collect();
            format!("{name} (named in {})", docs.join(", "))
        })
        .collect();
    assert!(
        dead.is_empty(),
        "switches the documents name but no Rust source reads: {}",
        report.join("; ")
    );
}

#[test]
fn finds_whole_names_only() {
    let text =
        "`VICTORY_LATE_WAIT=3`, VICTORY_LATE_WAITS, `VICTORY_...`, VICTORY_ alone, VICTORY_X_ end";
    let found: Vec<String> = names(text).into_iter().collect();
    assert_eq!(
        found,
        ["VICTORY_LATE_WAIT", "VICTORY_LATE_WAITS", "VICTORY_X"]
    );
}

#[test]
fn a_longer_name_does_not_read_a_shorter_one() {
    let documented = names("VICTORY_LATE_WAIT and VICTORY_WIDE_BACK");
    let sources = [
        "std::env::var_os(\"VICTORY_LATE_WAITS\")".to_owned(),
        "on(\"VICTORY_WIDE_BACK\")".to_owned(),
    ];
    assert_eq!(unread(&documented, &sources), ["VICTORY_LATE_WAIT"]);
}

#[test]
fn scripts_read_switches_by_whole_name() {
    let script = "wine=${VICTORY_WINE:-wine}\nprefix=$VICTORY_PROTON_PREFIX/x\n$env:VICTORY_PS = 1\n# VICTORY_COMMENT only\n";
    assert!(script_reads(script, "VICTORY_WINE"));
    assert!(script_reads(script, "VICTORY_PROTON_PREFIX"));
    assert!(script_reads(script, "VICTORY_PS"));
    assert!(!script_reads(script, "VICTORY_PROTON"), "a longer name is no read of a shorter one");
    assert!(!script_reads(script, "VICTORY_COMMENT"), "a comment is no read");
}
