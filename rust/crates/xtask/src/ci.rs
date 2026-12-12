use std::error::Error;
use std::path::Path;
use std::process::Command;

use serde_json::Value;

use crate::{
    Paths, apply_difftest, cargo, cb_surface_difftest, detile_difftest, difftest, gen_isa, parity,
    run_command, srd_difftest, tile_difftest, uapi_layout,
};

const PROFILE_EDITION: &str = "2024";
const MESA_RUST_VERSION: &str = "1.85";

/// Runs every gate the workspace must pass before a commit.
pub(crate) fn run(paths: &Paths) -> Result<(), Box<dyn Error>> {
    let ws = &paths.workspace;
    run_command(cargo(ws, None, &["fmt", "--all", "--check"]))?;
    run_command(cargo(
        ws,
        None,
        &clippy_args(&["--workspace", "--all-targets"]),
    ))?;
    // The parity crate is a standalone workspace root, so --all and --workspace
    // do not reach it. Its fmt and clippy run separately on the host. Neither
    // needs the C link, which only the dev env build provides.
    run_command(cargo(
        ws,
        None,
        &["fmt", "--manifest-path", "parity/Cargo.toml", "--check"],
    ))?;
    run_command(cargo(
        ws,
        None,
        &clippy_args(&["--manifest-path", "parity/Cargo.toml", "--all-targets"]),
    ))?;
    run_command(cargo(ws, None, &["test", "--workspace", "--locked"]))?;
    // The parity crate is a standalone workspace root outside --workspace, so
    // its pure lib tests run here on the host without the C link.
    run_command(cargo(
        ws,
        None,
        &[
            "test",
            "--lib",
            "--manifest-path",
            "parity/Cargo.toml",
            "--locked",
        ],
    ))?;
    // The fuzz crate is a standalone workspace root too, so --all and --workspace
    // do not reach it. Its fmt and clippy run separately on the host, and a build
    // step keeps the targets compiling against the lg1xx-hw API. The cargo fuzz
    // loop needs cargo-fuzz installed, which the build host does not have, so this
    // build is the gate that owns the targets (RUST_PORT.md watch item).
    run_command(cargo(
        ws,
        None,
        &["fmt", "--manifest-path", "fuzz/Cargo.toml", "--check"],
    ))?;
    run_command(cargo(
        ws,
        None,
        &clippy_args(&["--manifest-path", "fuzz/Cargo.toml", "--all-targets"]),
    ))?;
    run_command(cargo(
        ws,
        None,
        &["build", "--manifest-path", "fuzz/Cargo.toml", "--locked"],
    ))?;
    let mut doc = cargo(ws, None, &["doc", "--workspace", "--no-deps", "--locked"]);
    doc.env("RUSTDOCFLAGS", "-D warnings");
    run_command(doc)?;
    let crates = profile_crates(&cargo_metadata(ws)?)?;
    let toolchain = full_version(MESA_RUST_VERSION);
    run_command(profile_cargo(ws, &toolchain, &["test"], &crates))?;
    run_command(profile_cargo(
        ws,
        &toolchain,
        &["check", "--all-targets", "--target", Paths::LOONGARCH],
        &crates,
    ))?;
    run_command(paths.cross_cargo(&clippy_args(&[
        "--workspace",
        "--exclude",
        "xtask",
        "--all-targets",
        "--target",
        Paths::LOONGARCH,
    ])))?;
    run_command(paths.cross_cargo(&[
        "test",
        "--workspace",
        "--exclude",
        "xtask",
        "--locked",
        "--target",
        Paths::LOONGARCH,
    ]))?;
    gen_isa::check(paths)?;
    uapi_layout::run(paths)?;
    difftest::run(paths)?;
    srd_difftest::run(paths)?;
    tile_difftest::run(paths)?;
    detile_difftest::run(paths)?;
    cb_surface_difftest::run(paths)?;
    apply_difftest::run(paths)?;
    parity::run(paths)
}

fn clippy_args<'a>(scope: &[&'a str]) -> Vec<&'a str> {
    let mut args = vec!["clippy", "--locked"];
    args.extend_from_slice(scope);
    args.extend_from_slice(&["--", "-D", "warnings"]);
    args
}

fn cargo_metadata(workspace: &Path) -> Result<Value, Box<dyn Error>> {
    let output = cargo(
        workspace,
        None,
        &["metadata", "--no-deps", "--format-version", "1", "--locked"],
    )
    .output()?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn profile_cargo(
    workspace: &Path,
    toolchain: &str,
    command: &[&str],
    crates: &[String],
) -> Command {
    let mut args = command.to_vec();
    args.extend_from_slice(&["--locked", "--target-dir", "target/msrv"]);
    for name in crates {
        args.extend_from_slice(&["--package", name]);
    }
    let mut command = cargo(workspace, Some(toolchain), &args);
    command.env("RUSTFLAGS", "-D warnings");
    command
}

/// Lists the crates in the mesa profile.
fn profile_crates(metadata: &Value) -> Result<Vec<String>, Box<dyn Error>> {
    let packages = metadata["packages"]
        .as_array()
        .ok_or("cargo metadata has no packages array")?;
    let own_version = full_version(env!("CARGO_PKG_RUST_VERSION"));
    // A mesa-profile crate may depend on another crate in this workspace, so
    // the gate only fails a dependency that reaches outside it. The meson
    // build wires the workspace edges by hand with `link_with`.
    let workspace_members: Vec<String> = packages
        .iter()
        .filter_map(|package| package["name"].as_str().map(str::to_owned))
        .collect();
    let mut profile = Vec::new();
    for package in packages {
        let name = package["name"].as_str().ok_or("package without a name")?;
        let version = full_version(
            package["rust_version"]
                .as_str()
                .ok_or_else(|| format!("{name} sets no rust-version"))?,
        );
        if version == own_version {
            continue;
        }
        if let Some(reason) = profile_rule_broken(package, &version, &workspace_members)? {
            return Err(format!("{name} sets rust-version {version} and {reason}").into());
        }
        profile.push(name.to_owned());
    }
    if profile.is_empty() {
        return Err(format!("no crate sets a rust-version other than {own_version}").into());
    }
    Ok(profile)
}

/// Names the first mesa-profile rule a package breaks. `workspace_members`
/// holds every crate in this workspace, which a mesa-profile crate may depend
/// on. Anything else that is a normal dependency is external and fails.
fn profile_rule_broken(
    package: &Value,
    version: &str,
    workspace_members: &[String],
) -> Result<Option<String>, Box<dyn Error>> {
    let mesa_version = full_version(MESA_RUST_VERSION);
    if version != mesa_version {
        return Ok(Some(format!("the mesa profile needs {mesa_version}")));
    }
    let targets = package["targets"]
        .as_array()
        .ok_or("package without targets")?;
    let editions = targets
        .iter()
        .map(|target| &target["edition"])
        .chain([&package["edition"]]);
    for edition in editions {
        let edition = edition
            .as_str()
            .ok_or("package or target without an edition")?;
        if edition != PROFILE_EDITION {
            return Ok(Some(format!(
                "builds with edition {edition}, not {PROFILE_EDITION}"
            )));
        }
    }
    let has_external_dependency = package["dependencies"]
        .as_array()
        .ok_or("package without dependencies")?
        .iter()
        .any(|dependency| {
            dependency["kind"].is_null()
                && !workspace_members.iter().any(|member| {
                    member.as_str() == dependency["name"].as_str().unwrap_or_default()
                })
        });
    if has_external_dependency {
        return Ok(Some(String::from("has an external dependency")));
    }
    let has_build_script = targets
        .iter()
        .filter_map(|target| target["kind"].as_array())
        .flatten()
        .any(|kind| kind.as_str() == Some("custom-build"));
    if has_build_script {
        return Ok(Some(String::from("has a build script")));
    }
    let has_features = !package["features"]
        .as_object()
        .ok_or("package without features")?
        .is_empty();
    if has_features {
        return Ok(Some(String::from("has features")));
    }
    Ok(None)
}

fn full_version(version: &str) -> String {
    let mut parts: Vec<&str> = version.split('.').collect();
    parts.resize(3, "0");
    parts.join(".")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn package(name: &str, rust_version: Option<&str>, kinds: &[&str]) -> Value {
        json!({
            "name": name,
            "rust_version": rust_version,
            "edition": "2024",
            "targets": [{ "kind": kinds, "edition": "2024" }],
            "features": {},
            "dependencies": [{ "name": "dev-only", "kind": "dev" }],
        })
    }

    fn profile_error(packages: &[Value]) -> String {
        profile_crates(&json!({ "packages": packages }))
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn profile_crates_lists_the_crates_off_the_workspace_version() {
        let metadata = json!({ "packages": [
            package("xtask", Some(env!("CARGO_PKG_RUST_VERSION")), &["bin"]),
            package("a", Some("1.85"), &["lib"]),
            package("b", Some("1.85.0"), &["lib"]),
            package("d", Some(&full_version(env!("CARGO_PKG_RUST_VERSION"))), &["lib"]),
        ]});
        let expected = vec!["a".to_owned(), "b".to_owned()];

        let actual = profile_crates(&metadata).unwrap();

        assert_eq!(actual, expected);
    }

    #[test]
    fn profile_crates_rejects_a_rust_version_off_the_mesa_floor() {
        let actual = profile_error(&[package("a", Some("1.88"), &["lib"])]);

        assert_eq!(
            actual,
            "a sets rust-version 1.88.0 and the mesa profile needs 1.85.0"
        );
    }

    #[test]
    fn readme_names_the_mesa_rust_version() {
        let expected = format!(
            "rustup toolchain install {}",
            full_version(MESA_RUST_VERSION)
        );

        let actual = include_str!("../../../README.md").contains(&expected);

        assert!(actual, "rust/README.md lacks {expected}");
    }

    #[test]
    fn profile_crates_rejects_a_build_script() {
        let actual = profile_error(&[package("a", Some("1.85"), &["lib", "custom-build"])]);

        assert_eq!(actual, "a sets rust-version 1.85.0 and has a build script");
    }

    #[test]
    fn profile_crates_rejects_an_older_edition() {
        let mut crate_a = package("a", Some("1.85"), &["lib"]);
        crate_a["edition"] = json!("2021");

        let actual = profile_error(&[crate_a]);

        assert_eq!(
            actual,
            "a sets rust-version 1.85.0 and builds with edition 2021, not 2024"
        );
    }

    #[test]
    fn profile_crates_rejects_an_older_target_edition() {
        let mut crate_a = package("a", Some("1.85"), &["lib"]);
        crate_a["targets"][0]["edition"] = json!("2021");

        let actual = profile_error(&[crate_a]);

        assert_eq!(
            actual,
            "a sets rust-version 1.85.0 and builds with edition 2021, not 2024"
        );
    }

    #[test]
    fn profile_crates_rejects_features() {
        let mut crate_a = package("a", Some("1.85"), &["lib"]);
        crate_a["features"] = json!({ "extra": [] });

        let actual = profile_error(&[crate_a]);

        assert_eq!(actual, "a sets rust-version 1.85.0 and has features");
    }

    #[test]
    fn profile_crates_rejects_an_external_dependency() {
        let mut crate_a = package("a", Some("1.85"), &["lib"]);
        crate_a["dependencies"] = json!([{ "name": "serde_json", "kind": null }]);

        let actual = profile_error(&[crate_a]);

        assert_eq!(
            actual,
            "a sets rust-version 1.85.0 and has an external dependency"
        );
    }

    #[test]
    fn profile_crates_allows_a_dependency_on_a_workspace_crate() {
        let mut crate_a = package("a", Some("1.85"), &["lib"]);
        crate_a["dependencies"] = json!([{ "name": "lg1xx-isa", "kind": null }]);
        let metadata = json!({ "packages": [
            package("xtask", Some(env!("CARGO_PKG_RUST_VERSION")), &["bin"]),
            crate_a,
            package("lg1xx-isa", Some("1.85"), &["lib"]),
        ]});

        let actual = profile_crates(&metadata).unwrap();

        assert_eq!(actual, vec!["a".to_owned(), "lg1xx-isa".to_owned()]);
    }

    #[test]
    fn profile_crates_rejects_a_crate_without_rust_version() {
        let actual = profile_error(&[package("c", None, &["lib"])]);

        assert_eq!(actual, "c sets no rust-version");
    }

    #[test]
    fn profile_crates_rejects_an_empty_profile() {
        let actual = profile_error(&[package(
            "xtask",
            Some(env!("CARGO_PKG_RUST_VERSION")),
            &["bin"],
        )]);

        assert!(actual.starts_with("no crate sets a rust-version other than"));
    }
}
