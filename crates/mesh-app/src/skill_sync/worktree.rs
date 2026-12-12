//! Worktree guard helpers for skill sync (SK-3 strengthening): resolve a
//! destination through symlinks and detect git-worktree containment.

use std::path::{Path, PathBuf};

/// Resolve the file a write to `path` would actually land in: canonicalize
/// when it (or a symlink target) exists; otherwise canonicalize the deepest
/// existing ancestor and append the remainder. A broken symlink still
/// resolves through its link target, so the link itself stays intact.
pub fn resolve_destination(path: &Path) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(path) {
        return c;
    }
    if path.is_symlink() {
        if let Ok(target) = std::fs::read_link(path) {
            let abs = if target.is_absolute() {
                target
            } else {
                match path.parent() {
                    Some(p) => p.join(target),
                    None => target,
                }
            };
            return canonicalize_ancestor(&abs);
        }
    }
    canonicalize_ancestor(path)
}

fn canonicalize_ancestor(path: &Path) -> PathBuf {
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    let mut anc = path;
    loop {
        if let Ok(c) = std::fs::canonicalize(anc) {
            let mut out = c;
            for seg in rest.iter().rev() {
                out.push(seg);
            }
            return out;
        }
        let Some(parent) = anc.parent() else {
            return path.to_path_buf();
        };
        if let Some(name) = anc.file_name() {
            rest.push(name.to_os_string());
        }
        anc = parent;
    }
}

/// Innermost ancestor of `resolved` (a file path) containing a `.git` entry —
/// dir or file (linked-worktree gitdir) — i.e. the worktree root, if any.
pub fn worktree_root(resolved: &Path) -> Option<PathBuf> {
    worktree_root_with(resolved, |p| p.exists())
}

fn worktree_root_with(resolved: &Path, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    // Ancestors after the first are the parent dirs of `resolved`.
    resolved
        .ancestors()
        .skip(1)
        .find(|a| exists(&a.join(".git")))
        .map(PathBuf::from)
}

/// True iff the resolved path lives inside a git worktree. Writing there
/// would dirty a checkout (SK-3 strengthening), so sync skips it.
pub fn is_inside_worktree(resolved: &Path) -> bool {
    worktree_root(resolved).is_some()
}

#[allow(dead_code)] // exercised from tests with a fake exists-check
pub(super) fn is_inside_worktree_with(resolved: &Path, exists: impl Fn(&Path) -> bool) -> bool {
    worktree_root_with(resolved, exists).is_some()
}
