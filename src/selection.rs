//! Input path resolution and C# source file discovery.

use crate::error::{fail, ErrorKind, Result, ResultExt};
use ignore::{
    gitignore::{Gitignore, GitignoreBuilder},
    WalkBuilder,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    rc::Rc,
};
use walkdir::WalkDir;

/// Walk without following links and retain walkdir 2's bound of ten open
/// directories. Walkdir 3 otherwise keeps a descriptor per ancestor.
pub(crate) fn walk(root: &Path) -> WalkDir {
    WalkDir::new(root).follow_links(false).max_open(10)
}

/// Whether a directory name is a build or VCS directory that is never scanned.
fn is_excluded_dir_name(name: &str) -> bool {
    matches!(name, "bin" | "obj" | ".git")
}
/// Selection policy beyond the input paths themselves.
pub(crate) struct Filters<'a> {
    /// Apply `.gitignore` and `.ignore` files at the root and below to directory walks.
    pub(crate) respect_ignore_files: bool,
    /// Root-relative include patterns; empty keeps every file.
    pub(crate) include: &'a [String],
    /// Root-relative exclude patterns.
    pub(crate) exclude: &'a [String],
}

/// Compile gitignore-style patterns rooted at `root`; `None` when there are none.
fn compile(root: &Path, role: &str, patterns: &[String]) -> Result<Option<Gitignore>> {
    if patterns.is_empty() {
        return Ok(None);
    }
    let mut builder = GitignoreBuilder::new(root);
    for pattern in patterns {
        if pattern.trim().is_empty() {
            fail!(
                InvalidInput,
                "invalid {role} pattern {pattern:?}: empty pattern"
            );
        }
        builder
            .add_line(None, pattern)
            .with_context(ErrorKind::InvalidInput, || {
                format!("invalid {role} pattern {pattern:?}")
            })?;
    }
    builder
        .build()
        .with_context(ErrorKind::InvalidInput, || {
            format!("invalid {role} patterns")
        })
        .map(Some)
}

/// Compiled include and exclude patterns.
struct Patterns {
    include: Option<Gitignore>,
    exclude: Option<Gitignore>,
}

impl Patterns {
    /// Whether a root-relative file passes the include and exclude rules.
    fn allows(&self, relative: &Path) -> bool {
        let matches =
            |set: &Gitignore| set.matched_path_or_any_parents(relative, false).is_ignore();
        self.include.as_ref().is_none_or(matches) && !self.exclude.as_ref().is_some_and(matches)
    }
}

/// Whether a file is a non-generated `.cs` source by name.
fn is_source_name(path: &Path) -> bool {
    if !path
        .extension()
        .is_some_and(|x| x.eq_ignore_ascii_case("cs"))
    {
        return false;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    !name.ends_with(".g.cs") && !name.ends_with(".generated.cs") && !name.ends_with(".designer.cs")
}

/// The ignore rules one directory adds for everything below it.
struct Rules {
    ignore: Rc<Gitignore>,
    gitignore: Rc<Gitignore>,
}

/// Read one ancestor file for a batch of named siblings. Lift a line for
/// every sibling if it excludes a shared ancestor, otherwise test each name.
/// Drop the individual matcher before compiling the next line.
fn sibling_rules<'a>(
    dir: &'a Path,
    name: &str,
    siblings: &[&Path],
) -> impl Iterator<Item = Rc<Gitignore>> + 'a {
    // Links are followed, as in the ordinary walk. A FIFO would block.
    let path = dir.join(name);
    let text = if path.is_file() {
        std::fs::read(path).unwrap_or_default()
    } else {
        Vec::new()
    };
    let text = text.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&text);
    let mut lines = Vec::new();
    let mut lifted = vec![Vec::new(); siblings.len()];
    for line in text.split(|&byte| byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let Ok(line) = std::str::from_utf8(line) else {
            continue;
        };
        let mut alone = GitignoreBuilder::new(dir);
        let rule = alone.add_line(None, line).ok().and_then(|b| b.build().ok());
        if let Some(rule) = rule.filter(|_| siblings[0] != dir) {
            let mut between = siblings[0].ancestors().skip(1).take_while(|p| *p != dir);
            if between.any(|p| rule.matched(p, true).is_ignore()) {
                continue;
            }
            for (named, indices) in siblings.iter().zip(&mut lifted) {
                if rule.matched(named, true).is_ignore() {
                    indices.push(lines.len());
                }
            }
        }
        lines.push(line.to_owned());
    }

    // Keep only the previous combined matcher. A rule lifted for one
    // sibling may still exclude a nested directory under the next.
    let mut last = None;
    lifted.into_iter().map(move |indices| {
        if let Some((previous, rules)) = &last {
            if previous == &indices {
                return Rc::clone(rules);
            }
        }
        let mut rules = GitignoreBuilder::new(dir);
        let mut skip = indices.iter().copied().peekable();
        for (i, line) in lines.iter().enumerate() {
            if skip.next_if_eq(&i).is_none() {
                // An invalid line adds no rule.
                let _ = rules.add_line(None, line);
            }
        }
        let rules = Rc::new(rules.build().unwrap_or_else(|_| Gitignore::empty()));
        last = Some((indices, Rc::clone(&rules)));
        rules
    })
}

impl Rules {
    fn read<'a>(dir: &'a Path, siblings: &[&Path]) -> impl Iterator<Item = Self> + 'a {
        sibling_rules(dir, ".ignore", siblings)
            .zip(sibling_rules(dir, ".gitignore", siblings))
            .map(|(ignore, gitignore)| Self { ignore, gitignore })
    }
}

/// Whether the rules of an entry's ancestors, outermost first, exclude it. The
/// deepest file with a matching rule decides, and `.ignore` files are asked
/// before `.gitignore` files, as in the ordinary walk.
fn is_ignored(levels: &[Rules], path: &Path, is_dir: bool) -> bool {
    let decide = |set: fn(&Rules) -> &Gitignore| {
        levels
            .iter()
            .rev()
            .map(|rules| set(rules).matched(path, is_dir))
            .find(|found| !found.is_none())
    };
    decide(|rules| &rules.ignore)
        .or_else(|| decide(|rules| &rules.gitignore))
        .is_some_and(|found| found.is_ignore())
}

/// Walk ignored siblings with their shared ancestors' rules. Bound the
/// per-line list of sibling matches even for very large argument lists.
fn walk_ignored(
    root: &Path,
    siblings: &[&Path],
    mut keep: impl FnMut(&Path) -> Result<()>,
) -> Result<()> {
    for batch in siblings.chunks(64) {
        walk_batch(root, batch, &mut keep)?;
    }
    Ok(())
}

fn walk_batch(
    root: &Path,
    siblings: &[&Path],
    mut keep: impl FnMut(&Path) -> Result<()>,
) -> Result<()> {
    let first = siblings[0];
    let mut ancestors: Vec<_> = first
        .ancestors()
        .skip(1)
        .take_while(|p| p.starts_with(root))
        .map(|p| Rules::read(p, siblings))
        .collect();
    ancestors.reverse();
    for named in siblings {
        let levels = ancestors
            .iter_mut()
            .map(|rules| rules.next().unwrap())
            .collect();
        walk_named(named, levels, &mut keep)?;
    }
    Ok(())
}

fn walk_named(
    named: &Path,
    mut levels: Vec<Rules>,
    mut keep: impl FnMut(&Path) -> Result<()>,
) -> Result<()> {
    let above = levels.len();
    let entries = walk(named).into_iter().filter_entry(|e| {
        // Entries come in pre-order, so the levels kept here are the ancestors'.
        levels.truncate(above + e.depth());
        let is_dir = e.file_type().is_dir();
        if e.file_type().is_symlink()
            || is_dir && is_excluded_dir_name(&e.file_name().to_string_lossy())
            || is_ignored(&levels, e.path(), is_dir)
        {
            return false;
        }
        if is_dir {
            levels.push(Rules::read(e.path(), &[e.path()]).next().unwrap());
        }
        true
    });
    for entry in entries {
        let e = entry.kind(ErrorKind::Io)?;
        if e.file_type().is_file() {
            keep(e.path())?;
        }
    }
    Ok(())
}

/// Every entry below `dir` that is not always skipped, whatever ignore files say.
fn walk_all(
    dir: &Path,
) -> impl Iterator<Item = std::result::Result<walkdir::DirEntry, walkdir::Error>> {
    walk(dir).into_iter().filter_entry(|e| {
        e.depth() == 0
            || !(e.file_type().is_symlink()
                || e.file_type().is_dir() && is_excluded_dir_name(&e.file_name().to_string_lossy()))
    })
}

/// The files a scan reads, and what the caller may want to be told about them.
#[derive(Debug)]
pub(crate) struct Selection {
    pub(crate) files: BTreeSet<PathBuf>,
    /// Directories given as inputs, as written, that select no file only
    /// because ignore files exclude every eligible one, with those files.
    pub(crate) emptied: BTreeMap<PathBuf, Vec<PathBuf>>,
}

/// Start at the root so all applicable ignore files participate.
fn source_walk(
    root: &Path,
    related: impl Fn(&Path) -> bool + Send + Sync + 'static,
) -> ignore::Walk {
    WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .ignore(true)
        .require_git(false)
        .parents(false)
        .git_global(false)
        .git_exclude(false)
        .follow_links(false)
        .filter_entry(move |e| {
            let file_type = e.file_type();
            related(e.path())
                && (e.depth() == 0
                    || !(file_type.is_some_and(|t| t.is_symlink())
                        || file_type.is_some_and(|t| t.is_dir())
                            && is_excluded_dir_name(&e.file_name().to_string_lossy())))
        })
        .build()
}

fn ignored_files(candidate: &Path, eligible: &impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    walk_all(candidate)
        .flatten()
        .filter(|e| e.file_type().is_file() && eligible(e.path()))
        .map(walkdir::DirEntry::into_path)
        .collect()
}

/// Try one root walk for distinct sibling directories. On any input or walk
/// error, retry individually so the first reported error follows argument order.
fn select_siblings(
    root: &Path,
    paths: &[PathBuf],
    eligible: &impl Fn(&Path) -> bool,
) -> Option<Selection> {
    let mut candidates = Vec::with_capacity(paths.len());
    let mut names = BTreeSet::new();
    for path in paths {
        let candidate = root.join(path).canonicalize().ok()?;
        let relative = candidate.strip_prefix(root).ok()?;
        if relative.as_os_str().is_empty()
            || relative
                .components()
                .any(|part| part.as_os_str().to_str().is_some_and(is_excluded_dir_name))
            || !candidate.is_dir()
            || candidates
                .first()
                .is_some_and(|first: &PathBuf| first.parent() != candidate.parent())
            || !names.insert(candidate.file_name()?.to_owned())
        {
            return None;
        }
        candidates.push(candidate);
    }
    let parent = candidates.first()?.parent()?.to_owned();
    let walker = source_walk(root, move |path| {
        parent.starts_with(path)
            || path
                .strip_prefix(&parent)
                .ok()
                .and_then(|relative| relative.iter().next())
                .is_some_and(|name| names.contains(name))
    });
    let mut files = BTreeSet::new();
    let mut reached = BTreeSet::new();
    let depth = candidates[0].strip_prefix(root).ok()?.components().count();
    for entry in walker {
        let entry = entry.ok()?;
        if entry.depth() == depth {
            reached.insert(entry.into_path());
        } else if entry.file_type().is_some_and(|t| t.is_file()) && eligible(entry.path()) {
            files.insert(entry.into_path());
        }
    }

    let ignored: Vec<_> = candidates
        .iter()
        .map(PathBuf::as_path)
        .filter(|path| !reached.contains(*path))
        .collect();
    walk_ignored(root, &ignored, |file| {
        if eligible(file) {
            files.insert(file.to_owned());
        }
        Ok(())
    })
    .ok()?;
    let mut emptied = BTreeMap::new();
    for (path, candidate) in paths.iter().zip(candidates) {
        // Path ordering groups every descendant immediately after its directory.
        if !files
            .range(candidate.clone()..)
            .next()
            .is_some_and(|file| file.starts_with(&candidate))
        {
            emptied.insert(path.clone(), ignored_files(&candidate, eligible));
        }
    }
    Some(Selection { files, emptied })
}

/// Resolve inputs against the canonical root and collect eligible `.cs` files.
/// An empty input list selects the root; escaping the root is an error.
pub(crate) fn select(root: &Path, paths: &[PathBuf], filters: &Filters<'_>) -> Result<Selection> {
    let patterns = Patterns {
        include: compile(root, "include", filters.include)?,
        exclude: compile(root, "exclude", filters.exclude)?,
    };
    let eligible = |path: &Path| {
        is_source_name(path)
            && path
                .strip_prefix(root)
                .is_ok_and(|relative| patterns.allows(relative))
    };
    if filters.respect_ignore_files && paths.len() > 1 {
        if let Some(selection) = select_siblings(root, paths, &eligible) {
            return Ok(selection);
        }
    }
    let mut files = BTreeSet::new();
    let mut emptied = BTreeMap::new();
    for path in if paths.is_empty() {
        vec![PathBuf::from(".")]
    } else {
        paths.to_vec()
    } {
        let mut found = false;
        let mut keep = |path: &Path| -> Result<()> {
            if eligible(path) {
                found = true;
                files.insert(path.to_path_buf());
            }
            Ok(())
        };
        let candidate = root.join(&path);
        let candidate = candidate
            .canonicalize()
            .context(ErrorKind::InvalidInput, "invalid input path")?;
        if !candidate.starts_with(root) {
            fail!(InvalidInput, "input path escapes root");
        }
        if candidate
            .strip_prefix(root)
            .kind(ErrorKind::InvalidInput)?
            .components()
            .any(|part| part.as_os_str().to_str().is_some_and(is_excluded_dir_name))
        {
            continue;
        }
        if !candidate.is_dir() {
            // An explicitly named file bypasses ignore files. A FIFO, socket
            // or device is skipped, since reading it could block forever.
            if candidate.is_file() {
                keep(&candidate)?;
            }
        } else if filters.respect_ignore_files {
            // Walk from the root so its ignore files apply, pruned to the selection.
            let walker = source_walk(root, {
                let candidate = candidate.clone();
                move |path| path.starts_with(&candidate) || candidate.starts_with(path)
            });
            let mut reached = false;
            for entry in walker {
                let e = entry.kind(ErrorKind::Io)?;
                reached |= e.path() == candidate;
                if e.file_type().is_some_and(|t| t.is_file()) && e.path().starts_with(&candidate) {
                    keep(e.path())?;
                }
            }
            if !reached {
                // A named directory is walked even when it is ignored.
                walk_ignored(root, &[&candidate], &mut keep)?;
            }
            // Only for the note, so an entry that cannot be read is no error.
            if !paths.is_empty() && !found {
                emptied.insert(path, ignored_files(&candidate, &eligible));
            }
        } else {
            for entry in walk_all(&candidate) {
                let e = entry.kind(ErrorKind::Io)?;
                if e.file_type().is_file() {
                    keep(e.path())?;
                }
            }
        }
    }
    Ok(Selection { files, emptied })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const ON: Filters<'static> = Filters {
        respect_ignore_files: true,
        include: &[],
        exclude: &[],
    };

    /// Create `files` (empty contents) under a fresh canonical temp root.
    fn tree(files: &[&str]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for file in files {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "class C {}\n").unwrap();
        }
        (dir, root)
    }

    fn names(root: &Path, files: BTreeSet<PathBuf>) -> Vec<String> {
        files
            .iter()
            .map(|f| {
                f.strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect()
    }

    fn pick(root: &Path, paths: &[&str], filters: &Filters<'_>) -> Vec<String> {
        let paths: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
        names(root, select(root, &paths, filters).unwrap().files)
    }

    #[test]
    fn sibling_walk_matches_individual_selections_and_notes() {
        let (_d, root) = tree(&[
            "src/a/Keep.cs",
            "src/a/Skip.cs",
            "src/a/sub/Drop.cs",
            "src/aa/Skip.cs",
            "src/aa/obj/Other.cs",
            "src/other/Keep.cs",
            "src/hidden/Keep.cs",
            "src/hidden/Skip.cs",
            "src/hidden/Drop.cs",
            "src/empty/Drop.cs",
            "src/Keep.cs",
            "other/Keep.cs",
        ]);
        fs::write(root.join(".gitignore"), "src/hidden/\nSkip.cs\n").unwrap();
        fs::write(root.join("src/.ignore"), "Drop.cs\n").unwrap();
        fs::write(root.join("src/a/.gitignore"), "!Skip.cs\n").unwrap();
        let paths = ["src/hidden", "./src/empty", "src/aa", "src/a"].map(PathBuf::from);
        let include = globs(&["src/**"]);
        let exclude = globs(&["**/Keep.cs"]);
        for filters in [
            ON,
            Filters {
                include: &include,
                exclude: &exclude,
                ..ON
            },
        ] {
            let mut expected = Selection {
                files: BTreeSet::new(),
                emptied: BTreeMap::new(),
            };
            for path in &paths {
                let one = select(&root, std::slice::from_ref(path), &filters).unwrap();
                expected.files.extend(one.files);
                expected.emptied.extend(one.emptied);
            }
            let actual = select(&root, &paths, &filters).unwrap();
            assert_eq!(actual.files, expected.files);
            assert_eq!(actual.emptied, expected.emptied);
        }
    }

    #[test]
    fn ignored_siblings_lift_only_their_own_rules() {
        let (_d, root) = tree(&[
            "src/a/a/Keep.cs",
            "src/b/a/Drop.cs",
            "src/b/b/Keep.cs",
            "src/c/a/Drop.cs",
            "src/c/b/Drop.cs",
            "src/c/Keep.cs",
            "src/d/Keep.cs",
        ]);
        fs::write(
            root.join(".gitignore"),
            b"\xef\xbb\xbfsrc/\r\na/\n\xff\n[z-a\nKeep.cs\n",
        )
        .unwrap();
        fs::write(root.join("src/.ignore"), "b/\n!Keep.cs\n").unwrap();
        let expected = [
            "src/a/a/Keep.cs",
            "src/b/b/Keep.cs",
            "src/c/Keep.cs",
            "src/d/Keep.cs",
        ];
        for paths in [
            ["src/a", "src/b", "src/c", "src/d"],
            ["src/d", "src/c", "src/b", "src/a"],
        ] {
            assert_eq!(pick(&root, &paths, &ON), expected);
        }
    }

    #[cfg(unix)]
    #[test]
    fn sibling_walk_uses_canonical_inputs_without_following_nested_links() {
        let (_d, root) = tree(&["a/A.cs", "b/B.cs", "other/C.cs"]);
        std::os::unix::fs::symlink("a", root.join("alias")).unwrap();
        std::os::unix::fs::symlink("../other", root.join("b/link")).unwrap();
        assert_eq!(pick(&root, &["b", "alias"], &ON), ["a/A.cs", "b/B.cs"]);
        assert_eq!(pick(&root, &["alias", "a", "b"], &ON), ["a/A.cs", "b/B.cs"]);
    }

    #[test]
    fn root_gitignore_applies_when_scanning_a_subdirectory() {
        let (_d, root) = tree(&["src/a.cs", "src/skip.cs", "src/sub/skip.cs", "other.cs"]);
        fs::write(root.join(".gitignore"), "skip.cs\n").unwrap();
        assert_eq!(pick(&root, &["src"], &ON), ["src/a.cs"]);
        assert_eq!(pick(&root, &[], &ON), ["other.cs", "src/a.cs"]);
    }

    #[test]
    fn subdirectory_selection_excludes_siblings() {
        let (_d, root) = tree(&["src/a.cs", "tests/b.cs"]);
        assert_eq!(pick(&root, &["tests"], &ON), ["tests/b.cs"]);
    }

    #[test]
    fn nested_gitignore_applies_below_its_directory_only() {
        let (_d, root) = tree(&["src/a.cs", "src/gen.cs", "gen.cs"]);
        fs::write(root.join("src/.gitignore"), "gen.cs\n").unwrap();
        assert_eq!(pick(&root, &[], &ON), ["gen.cs", "src/a.cs"]);
    }

    #[test]
    fn dot_ignore_files_apply() {
        let (_d, root) = tree(&["a.cs", "b.cs"]);
        fs::write(root.join(".ignore"), "b.cs\n").unwrap();
        assert_eq!(pick(&root, &[], &ON), ["a.cs"]);
    }

    #[test]
    fn negation_re_includes_a_file() {
        let (_d, root) = tree(&["keep.cs", "drop.cs"]);
        fs::write(root.join(".gitignore"), "*.cs\n!keep.cs\n").unwrap();
        assert_eq!(pick(&root, &[], &ON), ["keep.cs"]);
    }

    #[test]
    fn explicit_files_bypass_ignore_files_but_directories_do_not() {
        let (_d, root) = tree(&["src/a.cs", "src/skip.cs"]);
        fs::write(root.join(".gitignore"), "skip.cs\n").unwrap();
        assert_eq!(pick(&root, &["src/skip.cs"], &ON), ["src/skip.cs"]);
        assert_eq!(pick(&root, &["src"], &ON), ["src/a.cs"]);
    }

    #[test]
    fn a_named_directory_is_walked_even_when_an_ignore_file_excludes_it() {
        for rule in ["generated/", "/generated", "generated", "gener*", "*"] {
            let (_d, root) = tree(&["generated/Api/a.cs", "generated/b.cs", "c.cs"]);
            fs::write(root.join(".gitignore"), format!("{rule}\n")).unwrap();
            assert_eq!(
                pick(&root, &["generated"], &ON),
                ["generated/Api/a.cs", "generated/b.cs"],
                "{rule}"
            );
            assert_eq!(
                pick(&root, &["generated/Api"], &ON),
                ["generated/Api/a.cs"],
                "{rule}"
            );
            // Reached only by walking, it is still skipped.
            let walked = pick(&root, &[], &ON);
            assert!(!walked.iter().any(|f| f.starts_with("gen")), "{rule}");
        }
        // Every rule that excludes the directory or a parent is lifted, also
        // one that a later rule repeats, and in `.ignore` files.
        let (_d, root) = tree(&["x/generated/Api/a.cs", "x/generated/Api/sub/b.cs"]);
        fs::write(root.join(".gitignore"), "x/generated/**\nApi/\n").unwrap();
        fs::write(root.join("x/.ignore"), "generated/*\n").unwrap();
        assert_eq!(
            pick(&root, &["x/generated/Api"], &ON),
            ["x/generated/Api/a.cs", "x/generated/Api/sub/b.cs"]
        );
    }

    #[test]
    fn rules_that_match_below_a_named_ignored_directory_still_apply() {
        let (_d, root) = tree(&[
            "gen/a.cs",
            "gen/a.tmp.cs",
            "gen/keep.tmp.cs",
            "gen/old/b.cs",
            "gen/api/c.cs",
            "gen/api/d.cs",
            "gen/api/deep/d.cs",
            "gen/zed/d.cs",
            "gen/bin/e.cs",
            "gen/obj/e.cs",
            "gen/f.g.cs",
        ]);
        // A byte-order mark, a comment, an invalid line and an invalid glob.
        fs::write(
            root.join(".gitignore"),
            b"\xef\xbb\xbf*.tmp.cs\r\n# note\n\xff\n[z-a\ngen/\n/gen/old/\n",
        )
        .unwrap();
        fs::write(root.join("gen/.gitignore"), "!keep.tmp.cs\n").unwrap();
        fs::write(root.join("gen/api/.gitignore"), "d.cs\n").unwrap();
        let expected = [
            "gen/a.cs",
            "gen/api/c.cs",
            "gen/keep.tmp.cs",
            "gen/zed/d.cs",
        ];
        assert_eq!(pick(&root, &["gen"], &ON), expected);
        // Overlapping arguments select each file once.
        assert_eq!(pick(&root, &["gen", "gen/api", "."], &ON), expected);
        // `.ignore` files win over `.gitignore` files at any depth.
        fs::write(root.join(".ignore"), "keep.tmp.cs\n!d.cs\n").unwrap();
        assert_eq!(
            pick(&root, &["gen"], &ON),
            [
                "gen/a.cs",
                "gen/api/c.cs",
                "gen/api/d.cs",
                "gen/api/deep/d.cs",
                "gen/zed/d.cs"
            ]
        );
        let include = globs(&["gen/api/**"]);
        let exclude = globs(&["deep/"]);
        let filters = Filters {
            include: &include,
            exclude: &exclude,
            ..ON
        };
        assert_eq!(
            pick(&root, &["gen"], &filters),
            ["gen/api/c.cs", "gen/api/d.cs"]
        );
    }

    #[test]
    fn the_walk_of_an_ignored_directory_matches_the_ordinary_walk() {
        let files = [
            "gen/a.cs",
            "gen/b.cs",
            "gen/x/a.cs",
            "gen/x/b.cs",
            "gen/x/y/a.cs",
            "gen/x/y/c.cs",
            "gen/z/b.cs",
        ];
        for (outer, inner, deep) in [
            ("a.cs\n", "", ""),
            ("b.cs\n!x/\n", "!b.cs\n", "b.cs\n"),
            ("/gen/x/\n", "", ""),
            ("*.cs\n", "!/a.cs\n", "!b.cs\n"),
            ("y\n", "z/\n", "!y/\nc.cs\n"),
        ] {
            let (_d, root) = tree(&files);
            fs::write(root.join("gen/.gitignore"), inner).unwrap();
            fs::write(root.join("gen/x/.gitignore"), deep).unwrap();
            fs::write(root.join(".gitignore"), outer).unwrap();
            let ordinary = pick(&root, &["gen"], &ON);
            fs::write(root.join(".gitignore"), format!("{outer}/gen/\n")).unwrap();
            assert_eq!(pick(&root, &["gen"], &ON), ordinary, "{outer:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn links_below_a_named_ignored_directory_are_skipped() {
        let (_d, root) = tree(&["gen/a.cs", "real/b.cs"]);
        std::os::unix::fs::symlink(root.join("real/b.cs"), root.join("gen/link.cs")).unwrap();
        std::os::unix::fs::symlink(root.join("real"), root.join("gen/linkdir")).unwrap();
        fs::write(root.join(".gitignore"), "gen/\n").unwrap();
        assert_eq!(pick(&root, &["gen"], &ON), ["gen/a.cs"]);
    }

    #[test]
    fn disabling_ignore_files_selects_ignored_files() {
        let (_d, root) = tree(&["a.cs", "b.cs"]);
        fs::write(root.join(".gitignore"), "b.cs\n").unwrap();
        let off = Filters {
            respect_ignore_files: false,
            ..ON
        };
        assert_eq!(pick(&root, &[], &off), ["a.cs", "b.cs"]);
        assert_eq!(pick(&root, &[], &ON), ["a.cs"]);
    }

    #[test]
    fn ignore_files_above_the_root_are_not_applied() {
        let (_d, outer) = tree(&["project/a.cs", "project/b.cs"]);
        fs::write(outer.join(".gitignore"), "b.cs\n").unwrap();
        fs::write(outer.join(".ignore"), "a.cs\n").unwrap();
        let root = outer.join("project");
        assert_eq!(pick(&root, &[], &ON), ["a.cs", "b.cs"]);
    }

    #[test]
    fn build_directories_stay_skipped_with_ignore_files_on() {
        let (_d, root) = tree(&["a.cs", "bin/x.cs", "obj/y.cs", ".git/z.cs", "src/obj/w.cs"]);
        assert_eq!(pick(&root, &[], &ON), ["a.cs"]);
        assert!(pick(&root, &["bin"], &ON).is_empty());
        assert!(pick(&root, &["src/obj"], &ON).is_empty());
    }

    #[test]
    fn name_rules_still_apply_with_ignore_files_on() {
        let (_d, root) = tree(&["A.CS", "b.g.cs", "c.Generated.cs", "d.designer.cs", "e.txt"]);
        assert_eq!(pick(&root, &[], &ON), ["A.CS"]);
        assert_eq!(pick(&root, &["b.g.cs"], &ON), Vec::<String>::new());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_skipped_with_ignore_files_on() {
        let (_d, root) = tree(&["a.cs", "real/b.cs"]);
        std::os::unix::fs::symlink(root.join("a.cs"), root.join("link.cs")).unwrap();
        std::os::unix::fs::symlink(root.join("real"), root.join("linkdir")).unwrap();
        assert_eq!(pick(&root, &[], &ON), ["a.cs", "real/b.cs"]);
    }

    #[test]
    fn sibling_inputs_report_the_first_invalid_argument() {
        let (_d, root) = tree(&["a/A.cs", "b/B.cs"]);
        for (first, second) in [("missing", ".."), ("..", "missing")] {
            let paths = ["a", "b", first, second].map(PathBuf::from);
            let expected = select(&root, &paths[2..3], &ON).unwrap_err();
            let actual = select(&root, &paths, &ON).unwrap_err();
            assert_eq!(actual.kind(), ErrorKind::InvalidInput);
            assert_eq!(actual.to_string(), expected.to_string());
        }
    }

    #[test]
    fn escaping_the_root_is_an_error() {
        let (_d, outer) = tree(&["project/a.cs", "b.cs"]);
        let root = outer.join("project");
        let error = select(&root, &[outer.join("b.cs")], &ON).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidInput);
        assert_eq!(error.to_string(), "input path escapes root");
    }

    fn globs(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn include_keeps_only_matching_files() {
        let (_d, root) = tree(&["src/a.cs", "tests/b.cs", "c.cs"]);
        let include = globs(&["src/**"]);
        let filters = Filters {
            include: &include,
            ..ON
        };
        assert_eq!(pick(&root, &[], &filters), ["src/a.cs"]);
    }

    #[test]
    fn exclude_drops_matching_files_and_directories() {
        let (_d, root) = tree(&["src/a.cs", "src/Migrations/m.cs", "b.cs"]);
        let exclude = globs(&["**/Migrations/**"]);
        let filters = Filters {
            exclude: &exclude,
            ..ON
        };
        assert_eq!(pick(&root, &[], &filters), ["b.cs", "src/a.cs"]);
        let exclude = globs(&["Migrations/"]);
        let filters = Filters {
            exclude: &exclude,
            ..ON
        };
        assert_eq!(pick(&root, &[], &filters), ["b.cs", "src/a.cs"]);
    }

    #[test]
    fn include_and_exclude_combine() {
        let (_d, root) = tree(&["src/a.cs", "src/b.cs", "tests/c.cs"]);
        let include = globs(&["src/**"]);
        let exclude = globs(&["b.cs"]);
        let filters = Filters {
            include: &include,
            exclude: &exclude,
            ..ON
        };
        assert_eq!(pick(&root, &[], &filters), ["src/a.cs"]);
    }

    #[test]
    fn filters_apply_to_explicit_files_and_without_ignore_files() {
        let (_d, root) = tree(&["src/a.cs", "tests/c.cs"]);
        let exclude = globs(&["tests/**"]);
        let filters = Filters {
            respect_ignore_files: false,
            exclude: &exclude,
            ..ON
        };
        assert_eq!(pick(&root, &["tests/c.cs"], &filters), Vec::<String>::new());
        assert_eq!(pick(&root, &[], &filters), ["src/a.cs"]);
        let include = globs(&["src/**"]);
        let filters = Filters {
            include: &include,
            ..ON
        };
        assert_eq!(pick(&root, &["tests/c.cs"], &filters), Vec::<String>::new());
        assert_eq!(pick(&root, &["src/a.cs"], &filters), ["src/a.cs"]);
    }

    #[test]
    fn invalid_patterns_are_input_errors_naming_the_pattern() {
        let (_d, root) = tree(&["a.cs"]);
        for (role, bad) in [("include", "[z-a"), ("exclude", "{unclosed")] {
            let patterns = globs(&[bad]);
            let filters = if role == "include" {
                Filters {
                    include: &patterns,
                    ..ON
                }
            } else {
                Filters {
                    exclude: &patterns,
                    ..ON
                }
            };
            let error = select(&root, &[], &filters).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidInput);
            let message = error.to_string();
            assert!(
                message.contains(&format!("invalid {role} pattern")) && message.contains(bad),
                "{message}"
            );
        }
    }

    #[test]
    fn blank_patterns_are_rejected() {
        let (_d, root) = tree(&["a.cs"]);
        let blank = globs(&["  "]);
        let filters = Filters {
            include: &blank,
            ..ON
        };
        let error = select(&root, &[], &filters).unwrap_err();
        assert!(error.to_string().contains("empty pattern"));
    }
}
