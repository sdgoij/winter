//! Repository tasks. Today there is one: the third-party notice file.
//!
//! `notices` walks the release dependency graph — the `app` binary with every
//! feature, for each target a release ships — and reproduces the license text
//! each third-party package ships. The output is deterministic: packages, texts
//! and groups are sorted, so the same `Cargo.lock` always writes the same file.
//!
//! Each target is resolved with `cargo metadata --filter-platform`, not
//! `cargo tree --target`: a build-dependency is compiled for the host, so
//! `cargo tree --target` resolves those against the machine running the task and
//! the file would differ on Windows, macOS and Linux. The filter platform asks
//! what that platform would build, on that platform, which is what a release
//! contains.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;
use sha2::{Digest, Sha256};

type Failure = Box<dyn Error>;

/// The targets the release pipeline packages (`.github/workflows/ci.yml`).
const TARGETS: [&str; 5] = [
    "x86_64-unknown-linux-gnu",
    "aarch64-unknown-linux-gnu",
    "x86_64-pc-windows-msvc",
    "x86_64-apple-darwin",
    "aarch64-apple-darwin",
];

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    resolve: Option<Resolve>,
}

#[derive(Deserialize)]
struct Resolve {
    nodes: Vec<Node>,
}

#[derive(Deserialize)]
struct Node {
    id: String,
    #[serde(default)]
    deps: Vec<NodeDep>,
}

#[derive(Deserialize)]
struct NodeDep {
    pkg: String,
    #[serde(default)]
    dep_kinds: Vec<DepKind>,
}

#[derive(Deserialize)]
struct DepKind {
    /// `None` is a normal edge; only `dev` edges are left out.
    kind: Option<String>,
}

#[derive(Deserialize, Clone)]
struct Package {
    id: String,
    name: String,
    version: String,
    license: Option<String>,
    license_file: Option<PathBuf>,
    repository: Option<String>,
    manifest_path: PathBuf,
    /// `None` for a path dependency in this workspace.
    source: Option<String>,
}

struct Group {
    text: String,
    users: Vec<User>,
}

struct User {
    name: String,
    version: String,
    license: String,
}

fn main() -> Result<(), Failure> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some("notices") {
        eprintln!("usage: cargo run -p xtask -- notices [--check]");
        std::process::exit(2);
    }
    let check = args.any(|arg| arg == "--check");

    let generated = notices()?;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .ok_or("the xtask crate is not two levels below the workspace root")?;
    let path = root.join("THIRD_PARTY_NOTICES.md");

    if check {
        let current = std::fs::read_to_string(&path).unwrap_or_default();
        if current != generated {
            eprintln!("{} is stale; run `just notices`", path.display());
            std::process::exit(1);
        }
        return Ok(());
    }

    std::fs::write(&path, generated)?;
    println!("wrote {}", path.display());
    Ok(())
}

fn notices() -> Result<String, Failure> {
    let packages = release_packages()?;

    // A package that ships no text file of its own borrows its repository's,
    // when another package from that repository carries it. Monorepos that
    // keep the licence at the root rely on this.
    let mut by_repository: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut shipped: Vec<Vec<String>> = Vec::with_capacity(packages.len());
    for package in &packages {
        let own = texts(package);
        if let Some(repository) = &package.repository
            && !own.is_empty()
        {
            let entry = by_repository.entry(repository_key(repository)).or_default();
            entry.extend(own.iter().cloned());
            entry.sort();
            entry.dedup();
        }
        shipped.push(own);
    }

    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    let mut without_text: Vec<&Package> = Vec::new();

    for (package, own) in packages.iter().zip(shipped) {
        let selected = if own.is_empty() {
            package
                .repository
                .as_ref()
                .and_then(|repository| by_repository.get(&repository_key(repository)))
                .filter(|texts| !texts.is_empty())
        } else {
            None
        };
        let chosen: Vec<&String> = if own.is_empty() {
            selected.map(|texts| texts.iter().collect()).unwrap_or_default()
        } else {
            own.iter().collect()
        };
        if chosen.is_empty() {
            without_text.push(package);
            continue;
        }

        let license = package.license.clone().unwrap_or_else(|| "unspecified".to_owned());
        for text in chosen {
            let key: String = Sha256::digest(text.as_bytes())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            let group = groups.entry(key).or_insert_with(|| Group {
                text: text.clone(),
                users: Vec::new(),
            });
            group.users.push(User {
                name: package.name.clone(),
                version: package.version.clone(),
                license: license.clone(),
            });
        }
    }

    for group in groups.values_mut() {
        group
            .users
            .sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
    }

    let mut ordered: Vec<&Group> = groups.values().collect();
    ordered.sort_by(|a, b| {
        let left = a.users.first().map(|user| (&user.name, &user.version));
        let right = b.users.first().map(|user| (&user.name, &user.version));
        left.cmp(&right).then_with(|| a.text.cmp(&b.text))
    });

    let mut out = String::new();
    writeln!(
        out,
        "<!-- Generated by `cargo run -p xtask -- notices`; do not edit. -->"
    )?;
    writeln!(out)?;
    writeln!(out, "# Third-party notices")?;
    writeln!(out)?;
    writeln!(
        out,
        "Winter is distributed under Apache-2.0 (see `LICENSE.md`). A release links the third-party \
         packages below, and this file reproduces the license text each one ships. The graph is the \
         `app` binary with every feature, for the targets the release pipeline packages: x86-64 and \
         arm64 Linux, x86-64 Windows, and x86-64 and arm64 macOS. Dev-only dependencies are \
         excluded; a package that ships no text file of its own uses its repository's when another \
         package there carries it."
    )?;
    writeln!(out)?;
    writeln!(out, "- {} third-party packages", packages.len())?;
    writeln!(out, "- {} distinct license texts", ordered.len())?;
    if !without_text.is_empty() {
        writeln!(out, "- {} packages with no license file", without_text.len())?;
    }

    if !without_text.is_empty() {
        writeln!(out)?;
        writeln!(out, "## Packages with no license file")?;
        writeln!(out)?;
        writeln!(
            out,
            "These name a license in their manifest but ship no text file, and no package from the \
             same repository carries one. The expression is taken from the package metadata."
        )?;
        writeln!(out)?;
        for package in without_text {
            let license = package.license.as_deref().unwrap_or("unspecified");
            match &package.repository {
                Some(repository) => writeln!(
                    out,
                    "- `{} {}` — `{license}` — <{repository}>",
                    package.name, package.version
                )?,
                None => writeln!(out, "- `{} {}` — `{license}`", package.name, package.version)?,
            }
        }
    }

    for (index, group) in ordered.iter().enumerate() {
        writeln!(out)?;
        writeln!(out, "## License text {}", index + 1)?;
        writeln!(out)?;
        writeln!(out, "Used by:")?;
        writeln!(out)?;
        for user in &group.users {
            writeln!(out, "- `{} {}` (`{}`)", user.name, user.version, user.license)?;
        }
        writeln!(out)?;
        let fence = fence(&group.text);
        writeln!(out, "{fence}text")?;
        writeln!(out, "{}", group.text)?;
        writeln!(out, "{fence}")?;
    }

    Ok(out)
}

fn metadata(target: &str) -> Result<Metadata, Failure> {
    let output = cargo(&[
        "metadata",
        "--format-version",
        "1",
        "--all-features",
        "--filter-platform",
        target,
    ])?;
    Ok(serde_json::from_slice(&output)?)
}

/// The third-party packages `app` links when any release target is built.
///
/// The union across the release targets also covers each platform's build
/// dependencies, because the filter platform stands in for the host.
fn release_packages() -> Result<Vec<Package>, Failure> {
    let mut wanted: BTreeMap<(String, String), Package> = BTreeMap::new();

    for target in TARGETS {
        let metadata = metadata(target)?;
        let resolve = metadata.resolve.ok_or("cargo metadata resolved no graph")?;
        let nodes: BTreeMap<&str, &Node> = resolve.nodes.iter().map(|node| (node.id.as_str(), node)).collect();
        let packages: BTreeMap<&str, &Package> = metadata
            .packages
            .iter()
            .map(|package| (package.id.as_str(), package))
            .collect();
        let root = metadata
            .packages
            .iter()
            .find(|package| package.name == "app" && package.source.is_none())
            .ok_or("the workspace has no `app` package")?;

        let mut reached: BTreeSet<&str> = BTreeSet::new();
        let mut pending = vec![root.id.as_str()];
        while let Some(id) = pending.pop() {
            if !reached.insert(id) {
                continue;
            }
            let Some(node) = nodes.get(id) else {
                continue;
            };
            for dep in &node.deps {
                // A dev edge is test-only, which upstream's `-e normal,build`
                // also left out; everything else is shipped or shipped against.
                if dep.dep_kinds.iter().any(|kind| kind.kind.as_deref() != Some("dev")) {
                    pending.push(dep.pkg.as_str());
                }
            }
        }

        for id in reached {
            let Some(package) = packages.get(id) else {
                continue;
            };
            if package.source.is_some() {
                wanted.insert((package.name.clone(), package.version.clone()), (*package).clone());
            }
        }
    }

    Ok(wanted.into_values().collect())
}

fn cargo(arguments: &[&str]) -> Result<Vec<u8>, Failure> {
    let executable = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(executable).args(arguments).output()?;
    if !output.status.success() {
        return Err(format!(
            "cargo {} failed:\n{}",
            arguments.join(" "),
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(output.stdout)
}

/// The license texts a package ships: the manifest's `license-file` if it names
/// one, otherwise every top-level licence, copying or notice file. A git
/// checkout may keep the licence at the repository root, so a crate directory
/// without one looks a few levels up.
fn texts(package: &Package) -> Vec<String> {
    let directory = package.manifest_path.parent().unwrap_or_else(|| Path::new("."));
    let mut own = Vec::new();
    if let Some(file) = &package.license_file {
        let path = if file.is_absolute() {
            file.clone()
        } else {
            directory.join(file)
        };
        own = read(vec![path]);
    }
    if own.is_empty() {
        own = texts_in(directory);
    }
    if !own.is_empty()
        || !package
            .source
            .as_deref()
            .is_some_and(|source| source.starts_with("git+"))
    {
        return own;
    }
    for ancestor in directory.ancestors().skip(1).take(3) {
        let texts = texts_in(ancestor);
        if !texts.is_empty() {
            return texts;
        }
    }
    own
}

fn texts_in(directory: &Path) -> Vec<String> {
    let mut paths: Vec<PathBuf> = Vec::new();

    if let Ok(entries) = std::fs::read_dir(directory) {
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(std::ffi::OsStr::to_str) else {
                continue;
            };
            let name = name.to_ascii_lowercase();
            let licence = name.starts_with("license") || name.starts_with("licence") || name.starts_with("copying");
            if path.is_file() && (licence || name.starts_with("notice")) {
                paths.push(path);
            }
        }
    }

    read(paths)
}

fn read(mut paths: Vec<PathBuf>) -> Vec<String> {
    paths.sort();
    let mut seen = BTreeSet::new();
    let mut texts = Vec::new();
    for path in paths {
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        // Normalise line endings and trailing spaces: the file is committed,
        // and `git diff --check` treats either as an error.
        let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
        let text = text.lines().map(str::trim_end).collect::<Vec<_>>().join("\n");
        let text = text.trim().to_owned();
        if !text.is_empty() && seen.insert(text.clone()) {
            texts.push(text);
        }
    }
    texts
}

/// `scheme://host/owner/repo`, so crates from one monorepo share a key even
/// when a manifest names a subdirectory of it.
fn repository_key(url: &str) -> String {
    let trimmed = url.trim_end_matches('/');
    let mut parts = trimmed.split('/');
    match (parts.next(), parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(scheme), Some(_), Some(host), Some(owner), Some(repo)) => {
            format!("{scheme}//{host}/{owner}/{repo}")
        }
        _ => trimmed.to_owned(),
    }
}

/// A fence longer than any run of backticks in the text, so the payload cannot
/// end the block early.
fn fence(text: &str) -> String {
    let mut ticks = 3;
    while text.contains(&"`".repeat(ticks)) {
        ticks += 1;
    }
    "`".repeat(ticks)
}
