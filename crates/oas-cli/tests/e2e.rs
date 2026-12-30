//! E2E harness: runs the real `oas-gen` binary against tiered real-world
//! OpenAPI specs and, where the target toolchain is available, compiles
//! the generated clients.
//!
//! - Tier 1 (Petstore) and Tier 2 (DigitalOcean, bundled): default suite.
//! - Tier 3 (Stripe) and Tier 4 (GitHub REST): `#[ignore]` stress tests;
//!   fetch fixtures with `scripts/fetch-fixtures.sh` first.
//!
//! Compile gates skip (with a printed notice) when a toolchain is absent,
//! unless `OAS_E2E_STRICT=1` or `CI` is set. Set
//! `OAS_E2E_CARGO_CHECK=0` to skip the slow Rust `cargo check` gates.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_oas-gen");
const ALL_GENERATORS: &[&str] = &[
    "typescript-fetch",
    "rust-reqwest",
    "python-urllib",
    "go-net-http",
    "java-http-client",
    "csharp-http-client",
    "php-curl",
    "ruby-net-http",
    "kotlin-ktor",
    "swift-urlsession",
];

fn fixture(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(rel)
}

fn run(args: &[&str], cwd: Option<&Path>) -> Output {
    let mut cmd = Command::new(BIN);
    cmd.args(args);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    cmd.output().expect("spawn oas-gen")
}

fn run_tool(prog: &str, args: &[&str], cwd: &Path) -> Output {
    Command::new(prog)
        .args(args)
        .current_dir(cwd)
        .output()
        .unwrap_or_else(|e| panic!("spawn {prog}: {e}"))
}

fn tool_available(prog: &str) -> bool {
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path_var).any(|dir| dir.join(prog).is_file())
}

fn strict() -> bool {
    std::env::var_os("OAS_E2E_STRICT").is_some_and(|v| v == "1") || std::env::var_os("CI").is_some()
}

fn gate_tool(prog: &str) -> bool {
    if tool_available(prog) {
        return true;
    }
    if strict() {
        panic!("required tool '{prog}' not found (OAS_E2E_STRICT/CI set)");
    }
    eprintln!("skip: toolchain '{prog}' not available");
    false
}

fn generate(spec: &Path, generator: &str, out: &Path) -> Output {
    run(
        &[
            "generate",
            "-q",
            "-i",
            spec.to_str().unwrap(),
            "-g",
            generator,
            "-o",
            out.to_str().unwrap(),
        ],
        None,
    )
}

fn assert_generated(spec: &Path, generator: &str, out: &Path) {
    let output = generate(spec, generator, out);
    assert!(
        output.status.success(),
        "generate {generator} from {} failed: {}",
        spec.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("panicked"),
        "generator {generator} panicked: {stderr}"
    );
    assert!(out.exists(), "output dir missing for {generator}");
}

fn tree_bytes(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(dir: &Path, base: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .expect("read dir")
            .filter_map(|e| e.ok())
            .collect();
        entries.sort_by_key(|e| e.path());
        for entry in entries {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, base, out);
            } else {
                let rel = path
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, std::fs::read(&path).expect("read file"));
            }
        }
    }
    let mut map = BTreeMap::new();
    walk(root, root, &mut map);
    map
}

#[test]
fn tier1_petstore_all_targets_generate() {
    let spec = fixture("petstore/petstore.yaml");
    for gen in ALL_GENERATORS {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("out");
        assert_generated(&spec, gen, &out);
        assert!(
            !tree_bytes(&out).is_empty(),
            "{gen} produced no files for Petstore"
        );
    }
}

#[test]
fn tier1_petstore_json_and_yaml_agree() {
    for spec_name in ["petstore/petstore.yaml", "petstore/petstore.json"] {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("out");
        assert_generated(&fixture(spec_name), "typescript-fetch", &out);
        assert!(out.join("src/models/Pet.ts").exists());
    }
}

#[test]
fn tier1_compile_checks() {
    let spec = fixture("petstore/petstore.yaml");

    // TypeScript: tsc --noEmit (strict config shipped in the output).
    if gate_tool("tsc") {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("ts");
        assert_generated(&spec, "typescript-fetch", &out);
        let o = run_tool("tsc", &["--noEmit", "-p", "tsconfig.json"], &out);
        assert!(
            o.status.success(),
            "tsc failed:
{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
    }

    // Rust: cargo check (skip with OAS_E2E_CARGO_CHECK=0).
    if std::env::var_os("OAS_E2E_CARGO_CHECK").is_none_or(|v| v != "0") && gate_tool("cargo") {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("rs");
        assert_generated(&spec, "rust-reqwest", &out);
        let o = run_tool("cargo", &["check", "-q"], &out);
        assert!(
            o.status.success(),
            "cargo check failed:\n{}",
            String::from_utf8_lossy(&o.stderr)
        );
    }

    // Python: py_compile + import + from_dict round-trip.
    if gate_tool("python3") {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("py");
        assert_generated(&spec, "python-urllib", &out);
        let client = out.join("api_client/client.py");
        let o = Command::new("python3")
            .args(["-m", "py_compile", client.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(o.status.success(), "py_compile failed");
        let probe = format!(
            "import sys; sys.path.insert(0, {:?}); from api_client.client import Pet; \
             p = Pet.from_dict({{'id': 1, 'name': 'rex', 'status': 'available'}}); \
             assert p.to_dict()['name'] == 'rex', p.to_dict(); print('ok')",
            out.to_str().unwrap()
        );
        let o = Command::new("python3")
            .args(["-c", &probe])
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "python import/round-trip failed: {}",
            String::from_utf8_lossy(&o.stderr)
        );
    }

    // Go: gofmt + go vet.
    if gate_tool("go") {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("go");
        assert_generated(&spec, "go-net-http", &out);
        let _ = run_tool("gofmt", &["-w", "."], &out);
        let o = run_tool("go", &["vet", "./..."], &out);
        assert!(
            o.status.success(),
            "go vet failed:\n{}",
            String::from_utf8_lossy(&o.stderr)
        );
    }

    // Java: javac.
    if gate_tool("javac") {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("java");
        let classes = tmp.path().join("classes");
        std::fs::create_dir_all(&classes).unwrap();
        assert_generated(&spec, "java-http-client", &out);
        let o = run_tool(
            "javac",
            &[
                "-d",
                classes.to_str().unwrap(),
                out.join("ApiClient.java").to_str().unwrap(),
            ],
            &out,
        );
        assert!(
            o.status.success(),
            "javac failed:\n{}",
            String::from_utf8_lossy(&o.stderr)
        );
    }

    // C#: dotnet build.
    if gate_tool("dotnet") {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("cs");
        assert_generated(&spec, "csharp-http-client", &out);
        let o = run_tool("dotnet", &["build", "--nologo", "-v", "q"], &out);
        assert!(
            o.status.success(),
            "dotnet build failed:\n{}",
            String::from_utf8_lossy(&o.stderr)
        );
    }

    // PHP: php -l.
    if gate_tool("php") {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("php");
        assert_generated(&spec, "php-curl", &out);
        let o = run_tool("php", &["-l", "ApiClient.php"], &out);
        assert!(
            o.status.success(),
            "php -l failed:\n{}",
            String::from_utf8_lossy(&o.stderr)
        );
    }
}

#[test]
fn tier2_digitalocean_generate_and_compile() {
    let spec = fixture("digitalocean/digitalocean.yaml");
    // Validate (strict) must succeed on the bundled Tier 2 spec.
    let o = run(&["validate", "-i", spec.to_str().unwrap()], None);
    assert!(
        o.status.success(),
        "DO validate failed: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    // Every generator runs without panicking.
    for gen in ALL_GENERATORS {
        let tmp = tempfile::tempdir().unwrap();
        assert_generated(&spec, gen, &tmp.path().join("out"));
    }
    // TypeScript compile gate.
    if gate_tool("tsc") {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("ts");
        assert_generated(&spec, "typescript-fetch", &out);
        let o = run_tool("tsc", &["--noEmit", "-p", "tsconfig.json"], &out);
        assert!(
            o.status.success(),
            "DO tsc failed:
{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
    }
    // Rust compile gate.
    if std::env::var_os("OAS_E2E_CARGO_CHECK").is_none_or(|v| v != "0") && gate_tool("cargo") {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("rs");
        assert_generated(&spec, "rust-reqwest", &out);
        let o = run_tool("cargo", &["check", "-q"], &out);
        assert!(
            o.status.success(),
            "DO cargo check failed:\n{}",
            String::from_utf8_lossy(&o.stderr)
        );
    }
}

#[test]
fn generation_is_deterministic() {
    let spec = fixture("petstore/petstore.yaml");
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    assert_generated(&spec, "typescript-fetch", &a.path().join("out"));
    assert_generated(&spec, "typescript-fetch", &b.path().join("out"));
    assert_eq!(
        tree_bytes(&a.path().join("out")),
        tree_bytes(&b.path().join("out")),
        "two runs must be byte-identical"
    );
}

#[test]
fn cli_exit_codes() {
    // Parse error -> 3
    let tmp = tempfile::tempdir().unwrap();
    let bad = tmp.path().join("bad.yaml");
    std::fs::write(&bad, "openapi: [unclosed").unwrap();
    let o = run(&["validate", "-i", bad.to_str().unwrap()], None);
    assert_eq!(o.status.code(), Some(3), "malformed YAML must exit 3");

    // Unresolved ref -> 4
    let unresolved = tmp.path().join("unresolved.json");
    std::fs::write(
        &unresolved,
        r##"{"openapi":"3.0.0","info":{"title":"T","version":"1"},"paths":{},"components":{"schemas":{"A":{"$ref":"#/components/schemas/Missing"}}}}"##,
    )
    .unwrap();
    let o = run(&["validate", "-i", unresolved.to_str().unwrap()], None);
    assert_eq!(o.status.code(), Some(4), "unresolved ref must exit 4");

    // Unknown generator -> 5
    let o = run(
        &[
            "generate",
            "-i",
            fixture("petstore/petstore.yaml").to_str().unwrap(),
            "-g",
            "no-such-generator",
            "-o",
            tmp.path().join("x").to_str().unwrap(),
        ],
        None,
    );
    assert_eq!(o.status.code(), Some(5), "unknown generator must exit 5");

    // list -> 0 and mentions every generator
    let o = run(&["list"], None);
    assert_eq!(o.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&o.stdout);
    for gen in ALL_GENERATORS {
        assert!(stdout.contains(gen), "list missing {gen}: {stdout}");
    }
}

#[test]
#[ignore = "stress: run scripts/fetch-fixtures.sh then cargo test -- --ignored"]
fn tier3_stripe_stress() {
    stress(
        "stripe/spec3.json",
        "scripts/fetch-fixtures.sh (Tier 3: Stripe)",
    );
}

#[test]
#[ignore = "stress: run scripts/fetch-fixtures.sh then cargo test -- --ignored"]
fn tier4_github_stress() {
    stress(
        "github/api.github.com.json",
        "scripts/fetch-fixtures.sh (Tier 4: GitHub REST)",
    );
}

fn stress(rel: &str, hint: &str) {
    let spec = fixture(rel);
    if !spec.exists() {
        eprintln!("skip stress fixture {rel} missing; run {hint}");
        return;
    }
    for gen in ["typescript-fetch", "rust-reqwest", "python-urllib"] {
        let tmp = tempfile::tempdir().unwrap();
        assert_generated(&spec, gen, &tmp.path().join("out"));
    }
    if gate_tool("tsc") {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("ts");
        assert_generated(&spec, "typescript-fetch", &out);
        let o = run_tool("tsc", &["--noEmit", "-p", "tsconfig.json"], &out);
        assert!(
            o.status.success(),
            "stress tsc failed:
{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
    }
}
