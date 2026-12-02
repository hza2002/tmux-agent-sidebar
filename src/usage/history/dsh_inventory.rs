//! DSH discovery belongs only to the ledger's elected writer.
use super::{Source, SourceFile, schedule::Stamp, stamp};
use std::fs::{self, DirEntry};
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

fn generation(filename: &str) -> Option<u64> {
    let filename = filename.strip_suffix(".zstd").unwrap_or(filename);
    let stem = filename.strip_suffix(".jsonl")?;
    if stem == "session" {
        return Some(0);
    }
    let version = stem.strip_prefix("session.v")?;
    if version.starts_with('0') || !version.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    version.parse().ok()
}

fn entries(path: &Path, errors: &mut Vec<String>) -> Vec<DirEntry> {
    match fs::read_dir(path) {
        Ok(entries) => entries
            .filter_map(|entry| match entry {
                Ok(entry) => Some(entry),
                Err(error) => {
                    errors.push(format!(
                        "DSH directory entry unreadable: {} ({})",
                        path.display(),
                        error.kind()
                    ));
                    None
                }
            })
            .collect(),
        // DSH may atomically remove a session during the walk.
        Err(error) if error.kind() == ErrorKind::NotFound => Vec::new(),
        Err(error) => {
            errors.push(format!(
                "DSH directory unreadable: {} ({})",
                path.display(),
                error.kind()
            ));
            Vec::new()
        }
    }
}

fn file_kind(entry: &DirEntry, errors: &mut Vec<String>) -> Option<fs::FileType> {
    match entry.file_type() {
        Ok(kind) => Some(kind),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => {
            errors.push(format!(
                "DSH entry type unavailable: {} ({})",
                entry.path().display(),
                error.kind()
            ));
            None
        }
    }
}

fn discover_session(path: &Path, found: &mut Vec<(SourceFile, Stamp)>, errors: &mut Vec<String>) {
    let mut latest = None;
    let mut ambiguous = false;
    for entry in entries(path, errors) {
        let Some(version) = entry.file_name().to_str().and_then(generation) else {
            continue;
        };
        if !file_kind(&entry, errors).is_some_and(|kind| kind.is_file()) {
            continue;
        }
        match latest.as_ref().map(|(highest, _)| version.cmp(highest)) {
            Some(std::cmp::Ordering::Less) => {}
            Some(std::cmp::Ordering::Equal) => ambiguous = true,
            _ => {
                latest = Some((version, entry.path()));
                ambiguous = false;
            }
        }
    }
    let Some((version, artifact)) = latest else {
        return;
    };
    if ambiguous {
        errors.push(format!(
            "DSH session has competing artifacts for version {version}: {}",
            path.display()
        ));
    } else if version != 4 {
        errors.push(format!(
            "DSH session format version {version} is unsupported: {}",
            path.display()
        ));
    } else {
        match fs::symlink_metadata(&artifact) {
            Ok(meta) if meta.is_file() => found.push((
                SourceFile {
                    source: Source::Dsh,
                    path: artifact,
                    modified: meta.mtime(),
                },
                stamp(&meta),
            )),
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => errors.push(format!(
                "DSH artifact metadata unavailable: {} ({})",
                artifact.display(),
                error.kind()
            )),
        }
    }
}

pub(super) fn is_authoritative(path: &Path) -> bool {
    let Some(directory) = path.parent() else {
        return false;
    };
    let mut found = Vec::new();
    discover_session(directory, &mut found, &mut Vec::new());
    found.first().is_some_and(|(file, _)| file.path == path)
}

pub(super) fn inventory(roots: &[(Source, PathBuf)]) -> (Vec<(SourceFile, Stamp)>, Vec<String>) {
    let mut found = Vec::new();
    let mut errors = Vec::new();
    for (_, root) in roots {
        match fs::symlink_metadata(root) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => {
                errors.push(format!(
                    "DSH session root must be a directory: {}",
                    root.display()
                ));
                continue;
            }
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => {
                errors.push(format!(
                    "DSH session root unavailable: {} ({})",
                    root.display(),
                    error.kind()
                ));
                continue;
            }
        }
        for project in entries(root, &mut errors) {
            if !file_kind(&project, &mut errors).is_some_and(|kind| kind.is_dir()) {
                continue;
            }
            for session in entries(&project.path(), &mut errors) {
                let Some(kind) = file_kind(&session, &mut errors) else {
                    continue;
                };
                if kind.is_dir() {
                    discover_session(&session.path(), &mut found, &mut errors);
                } else if kind.is_file()
                    && session.file_name().to_str().is_some_and(|name| {
                        name.ends_with(".jsonl") || name.ends_with(".jsonl.zstd")
                    })
                {
                    errors.push(format!(
                        "DSH session uses the obsolete flat-file layout: {}",
                        session.path().display()
                    ));
                }
            }
        }
    }
    found.sort_by(|(a, _), (b, _)| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.path.cmp(&b.path))
    });
    errors.sort_unstable();
    (found, errors)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn highest_canonical_generation_must_be_unambiguous() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("sessions");
        let roots = [(Source::Dsh, root.clone())];
        let dir = root.join("project/session-id");
        fs::create_dir_all(&dir).unwrap();
        let v4 = dir.join("session.v4.jsonl.zstd");
        for name in [
            "session.jsonl",
            "session.v4.jsonl.zstd",
            "session.v5.jsonl.tmp",
            "session.v05.jsonl",
        ] {
            fs::write(dir.join(name), "").unwrap();
        }
        symlink(&v4, dir.join("session.v6.jsonl")).unwrap();
        symlink(dir.parent().unwrap(), root.join("linked-project")).unwrap();
        let (files, errors) = inventory(&roots);
        assert!(errors.is_empty());
        let [(file, _)] = files.as_slice() else {
            panic!("expected one session");
        };
        assert_eq!(file.path, v4);
        let competing = dir.join("session.v4.jsonl");
        fs::write(&competing, "").unwrap();
        let (files, errors) = inventory(&roots);
        assert!(files.is_empty());
        assert!(errors[0].contains("competing artifacts"));
        fs::remove_file(competing).unwrap();
        fs::write(dir.join("session.v5.jsonl"), "").unwrap();
        let (files, errors) = inventory(&roots);
        assert!(files.is_empty());
        assert!(errors[0].contains("version 5 is unsupported"));
    }
}
