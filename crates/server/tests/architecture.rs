//! Rules that crate boundaries alone do not enforce. Do not weaken them to make code pass.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest.ancestors().nth(2).unwrap().to_owned()
}

fn package_dependencies(package: &str) -> Vec<(String, Option<String>)> {
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(root())
        .output()
        .unwrap();
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let packages = metadata["packages"].as_array().unwrap();
    let package = packages.iter().find(|p| p["name"] == package).unwrap();
    let dependencies = package["dependencies"].as_array().unwrap();
    dependencies
        .iter()
        .map(|dependency| {
            (
                dependency["name"].as_str().unwrap().to_owned(),
                dependency["kind"].as_str().map(str::to_owned),
            )
        })
        .collect()
}

fn dependencies(package: &str) -> Vec<String> {
    let mut names: Vec<_> = package_dependencies(package)
        .into_iter()
        .filter(|(_, kind)| kind.is_none())
        .map(|(name, _)| name)
        .collect();
    names.sort();
    names
}

fn rust_files(directory: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(rust_files(&path));
        } else if path.extension().is_some_and(|e| e == "rs") {
            files.push(path);
        }
    }
    files
}

fn relative(path: &Path) -> String {
    path.strip_prefix(root()).unwrap().display().to_string()
}

#[test]
fn domain_dependencies_are_exact() {
    assert_eq!(
        dependencies("domain"),
        ["async-trait", "thiserror", "time", "uuid"]
    );
}

#[test]
fn layers_do_not_depend_on_each_other() {
    for (package, forbidden) in [
        ("api", ["infra", "server", "sqlx", "redis"].as_slice()),
        ("infra", ["api", "server", "axum"].as_slice()),
    ] {
        let dependencies = dependencies(package);
        for name in forbidden {
            let found = dependencies.iter().any(|d| d == name);
            assert!(!found, "{package} must not depend on {name}");
        }
    }
}

#[test]
fn authkit_dependencies_follow_layer_rules() {
    let api = package_dependencies("api");
    assert!(api.contains(&("authkit".to_owned(), None)));

    let infra = package_dependencies("infra");
    assert!(!infra.contains(&("authkit".to_owned(), None)));
    assert!(infra.contains(&("authkit".to_owned(), Some("dev".to_owned()))));

    assert!(
        !package_dependencies("domain")
            .iter()
            .any(|(name, _)| name == "authkit")
    );
}

#[test]
fn environment_is_read_only_in_server() {
    let allowed = ["crates/server/src/config.rs", "crates/server/src/main.rs"];
    for file in rust_files(&root().join("crates")) {
        let name = relative(&file);
        if allowed.contains(&name.as_str()) || !name.contains("/src/") {
            continue;
        }
        let source = fs::read_to_string(&file).unwrap();
        // Tests may read the addresses that `make test` passes in.
        let production = source.split("#[cfg(test)]\nmod tests").next().unwrap();
        for pattern in ["env::var", "env::vars", "dotenvy"] {
            assert!(!production.contains(pattern), "{name} uses {pattern}");
        }
    }
}

fn is_migration_name(name: &str) -> bool {
    let Some(stem) = name
        .strip_suffix(".up.sql")
        .or_else(|| name.strip_suffix(".down.sql"))
    else {
        return false;
    };
    let mut parts = stem.splitn(3, '_');
    let (Some(version), Some(module), Some(change)) = (parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let word = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit();
    version.len() == 14
        && version.chars().all(|c| c.is_ascii_digit())
        && !module.is_empty()
        && module.chars().all(word)
        && !change.is_empty()
        && change.chars().all(|c| word(c) || c == '_')
}

#[test]
fn migration_names_are_recognized() {
    assert!(is_migration_name(
        "20260101000000_product_create_table.up.sql"
    ));
    for name in [
        "20260101000000_product_create_table.sql",
        "20260101_product_create_table.up.sql",
        "20260101000000_product.up.sql",
        "20260101000000_Product_create.up.sql",
    ] {
        assert!(!is_migration_name(name), "{name}");
    }
}

#[test]
fn migrations_are_well_formed() {
    let (mut up, mut down) = (BTreeSet::new(), BTreeSet::new());
    let mut versions = BTreeSet::new();
    for entry in fs::read_dir(root().join("migrations")).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        if name == "README.md" {
            continue;
        }
        assert!(is_migration_name(&name), "{name}");
        if let Some(stem) = name.strip_suffix(".up.sql") {
            assert!(versions.insert(name[..14].to_owned()), "{name}: version");
            up.insert(stem.to_owned());
        } else if let Some(stem) = name.strip_suffix(".down.sql") {
            down.insert(stem.to_owned());
        }
    }
    assert!(!up.is_empty());
    assert_eq!(up, down, "every up migration needs its down migration");
}

const OWN_PATHS: [&str; 6] = ["crate", "self", "super", "domain", "infra", "api"];

/// The text of every `use` statement for this workspace's own code, across lines.
fn imports(code: &str) -> String {
    let mut inside = false;
    let mut found = String::new();
    for line in code.lines() {
        let start = line.trim_start();
        let path = match start.split_once("use ") {
            Some((before, path)) if before.is_empty() || before.starts_with("pub") => path,
            _ => "",
        };
        let first = path.trim_start_matches(':').split("::").next();
        inside |= path.starts_with('{') || first.is_some_and(|first| OWN_PATHS.contains(&first));
        if inside {
            found.push_str(line);
            found.push('\n');
        }
        inside &= !line.contains(';');
    }
    found
}

/// Names other modules used in a path, such as `crate::product::Product`, or anywhere in an import.
fn foreign_modules(source: &str, own: &str, modules: &[&str]) -> Vec<String> {
    let code: Vec<_> = source
        .lines()
        .map(|line| line.split("//").next().unwrap_or_default())
        .collect();
    let code = code.join("\n");
    let imports = imports(&code);
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    modules
        .iter()
        .filter(|module| **module != own)
        .filter(|module| {
            code.match_indices(&format!("{module}::"))
                .any(|(at, _)| !code[..at].ends_with(is_word))
                || imports.split(|c| !is_word(c)).any(|word| word == **module)
        })
        .map(|module| (*module).to_owned())
        .collect()
}

#[test]
fn foreign_modules_detects_imports() {
    let found = |source| foreign_modules(source, "order", &["order", "product"]);
    for source in [
        "use crate::product::X;",
        "use domain::product::X;",
        "use domain::{order::A, product::B};",
        "use super::super::product::X;",
        "use domain::product as p;",
        "pub(crate) use domain::{\n    order::A,\n    product as p,\n};",
    ] {
        assert_eq!(found(source), ["product"], "{source}");
    }
    for source in [
        "use crate::order::X;",
        "let product = 1;",
        "// product::x",
        "by_product::x();",
        "use crate::order::by_product;\nlet x = f(a, product);",
        "use axum::routing::{get, product};",
    ] {
        assert!(found(source).is_empty(), "{source}");
    }
}

#[test]
fn modules_do_not_import_each_other() {
    let layers = ["domain", "infra", "api"];
    let source_of = |layer: &str| root().join("crates").join(layer).join("src");
    let mut modules = BTreeSet::new();
    for layer in layers {
        for entry in fs::read_dir(source_of(layer)).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap();
            if path.is_dir() && name != "shared" {
                modules.insert(name.to_owned());
            }
        }
    }
    assert!(!modules.is_empty());

    let names: Vec<_> = modules.iter().map(String::as_str).collect();
    for layer in layers {
        for module in names.iter().chain(&["shared"]) {
            let directory = source_of(layer).join(module);
            if !directory.exists() {
                continue;
            }
            for file in rust_files(&directory) {
                let source = fs::read_to_string(&file).unwrap();
                let foreign = foreign_modules(&source, module, &names);
                assert!(foreign.is_empty(), "{} uses {foreign:?}", relative(&file));
            }
        }
    }
}

/// Modules written as one file, which the import rule would not scan.
fn single_file_modules(layer: &str, files: &[&str], modules: &[&str]) -> Vec<String> {
    files
        .iter()
        .filter(|file| {
            let stem = file.strip_suffix(".rs");
            // `domain` holds nothing but modules, so any other file there is one.
            stem.is_some_and(|s| s != "lib" && (layer == "domain" || modules.contains(&s)))
        })
        .map(|file| (*file).to_owned())
        .collect()
}

#[test]
fn modules_are_folders() {
    let names = |layer: &str| -> Vec<String> {
        let source = root().join("crates").join(layer).join("src");
        let entries = fs::read_dir(source).unwrap();
        entries
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect()
    };
    let domain = names("domain");
    let modules: Vec<_> = domain.iter().map(String::as_str).collect();
    for layer in ["domain", "infra", "api"] {
        let files = names(layer);
        let files: Vec<_> = files.iter().map(String::as_str).collect();
        let found = single_file_modules(layer, &files, &modules);
        assert!(found.is_empty(), "{layer}: {found:?} must be a folder");
    }
}

#[test]
fn single_file_modules_are_detected() {
    let modules = ["product"];
    let found = |layer, files: &[&str]| single_file_modules(layer, files, &modules);
    assert_eq!(found("domain", &["lib.rs", "order.rs"]), ["order.rs"]);
    assert_eq!(found("api", &["lib.rs", "product.rs"]), ["product.rs"]);
    assert!(found("api", &["lib.rs", "error.rs", "product"]).is_empty());
}
