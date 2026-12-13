//! Regression tests for issue #1: relative imports written with an explicit file
//! extension (`./a.ts`, `./a.js`) must be rewritten as correctly as extensionless
//! ones, and must keep the extension they were written with.

use std::fs;
use std::path::Path;

use tempfile::TempDir;
use tsmv::options::MoveOptions;

fn opts() -> MoveOptions {
    MoveOptions {
        force: true,
        recursive: true,
        absolute_imports: false,
        ..MoveOptions::default()
    }
}

fn write(path: &Path, contents: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn nodenext_project(dir: &Path) {
    write(
        &dir.join("pkg/tsconfig.json"),
        r#"{"compilerOptions":{"module":"nodenext","moduleResolution":"nodenext","noEmit":true,"allowImportingTsExtensions":true,"strict":true},"include":["src/**/*.ts","test/**/*.ts"]}"#,
    );
}

fn move_paths(root: &Path, sources: &[&str], dest: &str) {
    let sources: Vec<String> = sources
        .iter()
        .map(|s| root.join(s).to_string_lossy().to_string())
        .collect();
    let dest = root.join(dest).to_string_lossy().to_string();
    tsmv::move_files(&sources, &dest, &opts()).unwrap();
}

/// The exact reproduction from issue #1, driven through the CLI.
#[test]
fn cli_folder_move_keeps_internal_ts_extension_import() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    nodenext_project(root);
    write(&root.join("pkg/src/a.ts"), "export const a = 1;\n");
    write(
        &root.join("pkg/src/b.ts"),
        "import { a } from './a.ts';\nexport const b = a + 1;\n",
    );
    fs::create_dir_all(root.join("tools/pkg")).unwrap();

    assert_cmd::Command::cargo_bin("tsmv")
        .unwrap()
        .args(["-r", "--no-absolute-imports", "pkg/src", "tools/pkg/"])
        .current_dir(root)
        .assert()
        .success();

    let b = fs::read_to_string(root.join("tools/pkg/src/b.ts")).unwrap();
    assert!(
        b.contains("from './a.ts'"),
        "internal import should stay './a.ts'. Got:\n{b}"
    );
}

#[test]
fn folder_move_keeps_internal_js_extension_import() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    nodenext_project(root);
    write(&root.join("pkg/src/a.ts"), "export const a = 1;\n");
    write(
        &root.join("pkg/src/b.ts"),
        "import { a } from './a.js';\nexport const b = a + 1;\n",
    );

    move_paths(root, &["pkg/src"], "tools/pkg");

    let b = fs::read_to_string(root.join("tools/pkg/src/b.ts")).unwrap();
    assert!(
        b.contains("from './a.js'"),
        "internal import should stay './a.js'. Got:\n{b}"
    );
}

#[test]
fn folders_moved_together_keep_cross_folder_extension_import() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    nodenext_project(root);
    write(&root.join("pkg/src/b.ts"), "export const b = 1;\n");
    write(
        &root.join("pkg/test/b.test.ts"),
        "import { b } from '../src/b.ts';\nexport const t = b;\n",
    );

    move_paths(root, &["pkg/src", "pkg/test"], "tools/pkg");

    let t = fs::read_to_string(root.join("tools/pkg/test/b.test.ts")).unwrap();
    assert!(
        t.contains("from '../src/b.ts'"),
        "cross-folder import should stay '../src/b.ts'. Got:\n{t}"
    );
}

#[test]
fn moved_file_import_of_non_moved_sibling_keeps_extension() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    nodenext_project(root);
    write(&root.join("pkg/src/sibling.ts"), "export const s = 1;\n");
    write(&root.join("pkg/src/helper.ts"), "export const h = 1;\n");
    write(
        &root.join("pkg/src/mover.ts"),
        "import { s } from './sibling.ts';\nimport { h } from './helper.js';\nexport const m = s + h;\n",
    );

    move_paths(root, &["pkg/src/mover.ts"], "pkg/src/dest");

    let mover = fs::read_to_string(root.join("pkg/src/dest/mover.ts")).unwrap();
    assert!(
        mover.contains("from '../sibling.ts'"),
        "import should become '../sibling.ts'. Got:\n{mover}"
    );
    assert!(
        mover.contains("from '../helper.js'"),
        "import should become '../helper.js'. Got:\n{mover}"
    );
}

#[test]
fn consumer_of_moved_file_keeps_extension() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    nodenext_project(root);
    write(&root.join("pkg/src/a/target.ts"), "export const t = 1;\n");
    write(
        &root.join("pkg/src/b/consumer.ts"),
        "import { t } from '../a/target.ts';\nexport { t as js } from '../a/target.js';\nexport const u = t;\n",
    );

    move_paths(root, &["pkg/src/a/target.ts"], "pkg/src/dest");

    let consumer = fs::read_to_string(root.join("pkg/src/b/consumer.ts")).unwrap();
    assert!(
        consumer.contains("from '../dest/target.ts'"),
        "inbound import should become '../dest/target.ts'. Got:\n{consumer}"
    );
    assert!(
        consumer.contains("from '../dest/target.js'"),
        "inbound import should become '../dest/target.js'. Got:\n{consumer}"
    );
}

#[test]
fn explicit_index_import_keeps_index_and_extension() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    nodenext_project(root);
    write(&root.join("pkg/src/lib/index.ts"), "export const i = 1;\n");
    write(
        &root.join("pkg/src/main.ts"),
        "import { i } from './lib/index.js';\nexport const m = i;\n",
    );

    move_paths(root, &["pkg/src/lib"], "pkg/src/dest");

    let main = fs::read_to_string(root.join("pkg/src/main.ts")).unwrap();
    assert!(
        main.contains("from './dest/lib/index.js'"),
        "inbound import should become './dest/lib/index.js'. Got:\n{main}"
    );
}
