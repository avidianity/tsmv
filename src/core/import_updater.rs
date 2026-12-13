use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::core::alias::PathAliasConfig;
use crate::core::import_ast::rewrite_imports;
use crate::core::import_path::{calculate_relative_path, normalize_path, relative_specifier};

/// Configuration for the AST-based import updater.
pub struct ImportUpdaterConfig {
    pub verbose: bool,
    /// Extensions (without leading dot) tried when resolving an import to a file.
    pub extensions: Vec<String>,
    /// tsconfig `paths` aliases, so alias specifiers can be followed to the
    /// file they point at and rewritten in the same form.
    pub aliases: PathAliasConfig,
}

/// How a specifier was written, so a rewrite can be emitted the same way.
///
/// A project that imports exclusively through aliases must not have relative
/// paths introduced into it, and vice versa.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpecifierForm {
    Relative,
    Alias,
}

/// How a specifier names the file it resolves to, so a rewrite keeps the same
/// spelling. A project on `nodenext` that writes `./a.ts` or `./a.js` breaks if
/// the extension is dropped, and one that writes `./a` should not gain one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SpecifierSuffix {
    /// The specifier names the file exactly, extension included (`./a.ts`).
    Exact,
    /// The resolver supplies the extension or `/index` file (`./a`, `./dir`).
    Implied,
    /// The specifier names a TypeScript source by the JavaScript extension it
    /// compiles to (`./a.js` for `a.ts`); holds the extension as written.
    Emitted(&'static str),
}

/// JavaScript extensions that TypeScript maps back to its own source files,
/// with the source extensions each one may stand for.
const EMITTED_EXTENSIONS: &[(&str, &[&str])] = &[
    ("js", &["ts", "tsx"]),
    ("jsx", &["tsx"]),
    ("mjs", &["mts"]),
    ("cjs", &["cts"]),
];

/// Find the source file an already-resolved specifier path names, the way the
/// TypeScript resolver would.
///
/// A file counts as present when it is on disk or is the old path of a moved
/// file, because moved files are no longer at their old location.
fn resolve_target(
    path: &Path,
    extensions: &[String],
    moved_files: &HashMap<PathBuf, PathBuf>,
) -> Option<(PathBuf, SpecifierSuffix)> {
    let present = |candidate: &Path| moved_files.contains_key(candidate) || candidate.is_file();

    if present(path) {
        return Some((path.to_path_buf(), SpecifierSuffix::Exact));
    }
    for ext in extensions {
        let candidate = PathBuf::from(format!("{}.{ext}", path.display()));
        if present(&candidate) {
            return Some((candidate, SpecifierSuffix::Implied));
        }
    }
    if let Some(written) = path.extension().and_then(|e| e.to_str()) {
        let sources = EMITTED_EXTENSIONS.iter().find(|(js, _)| *js == written);
        if let Some((js, source_exts)) = sources {
            for source_ext in *source_exts {
                let candidate = path.with_extension(source_ext);
                if present(&candidate) {
                    return Some((candidate, SpecifierSuffix::Emitted(js)));
                }
            }
        }
    }
    for ext in extensions {
        let candidate = path.join(format!("index.{ext}"));
        if present(&candidate) {
            return Some((candidate, SpecifierSuffix::Implied));
        }
    }
    None
}

/// Resolve a module specifier to the absolute path it points at.
///
/// Returns `None` for bare package specifiers such as `react`, which refer to
/// no file in this project.
fn resolve_specifier(
    specifier: &str,
    from_dir: &Path,
    aliases: &PathAliasConfig,
) -> Option<(PathBuf, SpecifierForm)> {
    if specifier.starts_with('.') {
        return Some((
            normalize_path(&from_dir.join(specifier)),
            SpecifierForm::Relative,
        ));
    }
    aliases
        .resolve(specifier)
        .map(|path| (path, SpecifierForm::Alias))
}

/// Render `target` as a specifier written the same way as the original.
///
/// An alias import that no mapping covers falls back to a relative path, which
/// is always correct even if it breaks a project's alias-only convention;
/// emitting an unresolvable alias would not be.
fn render_specifier(
    target: &Path,
    form: SpecifierForm,
    suffix: SpecifierSuffix,
    from_dir: &Path,
    aliases: &PathAliasConfig,
) -> String {
    if form == SpecifierForm::Alias {
        if let Some(alias) = aliases.to_alias(target) {
            return alias;
        }
    }
    match suffix {
        SpecifierSuffix::Implied => calculate_relative_path(from_dir, target),
        SpecifierSuffix::Exact => relative_specifier(from_dir, target),
        SpecifierSuffix::Emitted(js) => relative_specifier(from_dir, &target.with_extension(js)),
    }
}

/// Update imports in all TypeScript files within a project directory
/// after files have been moved. Returns the number of distinct files modified.
pub fn update_imports_in_project(
    moved_files: &HashMap<PathBuf, PathBuf>, // old -> new
    project_root: &Path,
    config: &ImportUpdaterConfig,
) -> usize {
    if config.verbose {
        eprintln!("Starting simple import updates...");
        eprintln!("Processing {} moved files", moved_files.len());
        eprintln!("Project root: {}", project_root.display());
    }

    let all_files = find_typescript_files(project_root, &config.extensions);

    if config.verbose {
        eprintln!("Found {} TypeScript files to check", all_files.len());
    }

    // Track distinct files we modify so a file touched by both passes is counted once.
    let mut modified: HashSet<PathBuf> = HashSet::new();

    // Pass 1: update imports in all files that reference moved files (old→new paths).
    for file in &all_files {
        match update_imports_in_file(file, moved_files, config) {
            Ok(true) => {
                modified.insert(file.clone());
            }
            Err(e) if config.verbose => {
                eprintln!("Error processing {}: {e}", file.display());
            }
            _ => {}
        }
    }

    // Pass 2: recalculate the moved files' own imports relative to their new locations.
    // A moved file's import of a non-moved sibling (e.g. ./sibling) is now at a
    // different path and must be recomputed.
    for (old_path, new_path) in moved_files {
        if let Ok(true) = recalculate_own_imports(old_path, new_path, moved_files, config) {
            modified.insert(new_path.clone());
        }
    }

    if config.verbose {
        eprintln!("Updated imports in {} files", modified.len());
    }

    modified.len()
}

/// Update imports in a single file. Returns true if the file was modified.
fn update_imports_in_file(
    file_path: &Path,
    moved_files: &HashMap<PathBuf, PathBuf>,
    config: &ImportUpdaterConfig,
) -> anyhow::Result<bool> {
    let original_content = std::fs::read_to_string(file_path)?;
    let file_dir = file_path.parent().unwrap_or(Path::new("."));

    let (content, modified) = rewrite_imports(&original_content, |import_path, _kind| {
        let (resolved, form) = resolve_specifier(import_path, file_dir, &config.aliases)?;
        let (target, suffix) = resolve_target(&resolved, &config.extensions, moved_files)?;
        let new_path = moved_files.get(&target)?;
        Some(render_specifier(
            new_path,
            form,
            suffix,
            file_dir,
            &config.aliases,
        ))
    });

    if modified {
        std::fs::write(file_path, &content)?;
        if config.verbose {
            eprintln!(
                "  Updated imports in: {}",
                file_path.file_name().unwrap_or_default().to_string_lossy()
            );
        }
    }

    Ok(modified)
}

/// Pass 2: recalculate a moved file's own imports from its new location.
///
/// A relative import meant something different at the old location and must be
/// recomputed. An alias import points at a fixed path, so it only changes when
/// the file it names was itself moved.
fn recalculate_own_imports(
    old_path: &Path,
    new_path: &Path,
    moved_files: &HashMap<PathBuf, PathBuf>,
    config: &ImportUpdaterConfig,
) -> anyhow::Result<bool> {
    if !new_path.exists() {
        return Ok(false);
    }

    let file_content = std::fs::read_to_string(new_path)?;
    let old_dir = old_path.parent().unwrap_or(Path::new("."));
    let new_dir = new_path.parent().unwrap_or(Path::new("."));

    let (content, modified) = rewrite_imports(&file_content, |import_path, _kind| {
        // Resolve the import as it was written, from the ORIGINAL location.
        let (resolved, form) = resolve_specifier(import_path, old_dir, &config.aliases)?;
        let found = resolve_target(&resolved, &config.extensions, moved_files);

        match form {
            // Location-independent: untouched unless its target moved.
            SpecifierForm::Alias => {
                let (target, suffix) = found?;
                let moved_to = moved_files.get(&target)?;
                Some(render_specifier(
                    moved_to,
                    form,
                    suffix,
                    new_dir,
                    &config.aliases,
                ))
            }
            // Relative to the file, so recompute whether or not the target moved.
            // A target that resolves to nothing keeps its spelling and is only
            // re-anchored at the new location.
            SpecifierForm::Relative => {
                let (target, suffix) = match found {
                    Some((target, suffix)) => {
                        (moved_files.get(&target).cloned().unwrap_or(target), suffix)
                    }
                    None => (resolved, SpecifierSuffix::Exact),
                };
                Some(render_specifier(
                    &target,
                    form,
                    suffix,
                    new_dir,
                    &config.aliases,
                ))
            }
        }
    });

    if modified {
        std::fs::write(new_path, &content)?;
        if config.verbose {
            eprintln!(
                "  Recalculated own imports: {}",
                new_path.file_name().unwrap_or_default().to_string_lossy()
            );
        }
    }

    Ok(modified)
}

/// Recursively find all source files matching the configured extensions.
fn find_typescript_files(base_dir: &Path, extensions: &[String]) -> Vec<PathBuf> {
    let mut files = Vec::new();
    scan_directory(base_dir, &mut files, extensions);
    files
}

fn scan_directory(dir: &Path, files: &mut Vec<PathBuf>, extensions: &[String]) {
    let iter = match std::fs::read_dir(dir) {
        Ok(it) => it,
        Err(_) => return,
    };

    for entry in iter.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let dir_name = path.file_name().unwrap_or_default().to_string_lossy();
            // Skip common non-source directories
            let skip = ["node_modules", "dist", ".git", ".next", "build", "target"];
            if !skip.contains(&dir_name.as_ref()) {
                scan_directory(&path, files, extensions);
            }
        } else if path.is_file() {
            if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
                if extensions.iter().any(|e| e == ext) {
                    files.push(path);
                }
            }
        }
    }
}
