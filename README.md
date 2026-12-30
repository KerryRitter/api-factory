<p align="center">
  <img src="assets/logo.png" alt="api-factory — factory, code brackets and lightning bolt mark" width="340">
</p>

<h1 align="center">oas-gen</h1>

<p align="center">
  <strong>OpenAPI 3.x client generation in Rust — deterministic, dependency-light clients from a single native binary.</strong>
</p>

<p align="center">
  <a href="https://github.com/KerryRitter/api-factory/actions/workflows/ci.yml"><img alt="CI" src="https://img.shields.io/github/actions/workflow/status/KerryRitter/api-factory/ci.yml?branch=main&label=CI&style=flat-square"></a>
  <a href="https://github.com/KerryRitter/api-factory/releases"><img alt="Release" src="https://img.shields.io/github/v/release/KerryRitter/api-factory?label=Release&style=flat-square"></a>
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/github/license/KerryRitter/api-factory?label=License&style=flat-square"></a>
  <a href="https://github.com/KerryRitter/api-factory/stargazers"><img alt="Stars" src="https://img.shields.io/github/stars/KerryRitter/api-factory?style=flat-square"></a>
  <a href="https://github.com/KerryRitter/api-factory/network/members"><img alt="Forks" src="https://img.shields.io/github/forks/KerryRitter/api-factory?style=flat-square"></a>
  <a href="https://github.com/KerryRitter/api-factory/graphs/contributors"><img alt="Contributors" src="https://img.shields.io/github/contributors/KerryRitter/api-factory?style=flat-square"></a>
  <img alt="Last commit" src="https://img.shields.io/github/last-commit/KerryRitter/api-factory?style=flat-square">
  <img alt="Primary language: Rust" src="https://img.shields.io/github/languages/top/KerryRitter/api-factory?label=Rust&style=flat-square">
  <img alt="OpenAPI 3.0 and 3.1" src="https://img.shields.io/badge/OpenAPI-3.0%20%7C%203.1-green?style=flat-square">
</p>

`oas-gen` parses an OpenAPI 3.0/3.1 spec (JSON or YAML) once into a normalized,
fully-resolved IR, then renders clients through small per-language generator
crates. Version `0.1.0`. Nothing below claims a number the repo does not measure.

## Why oas-gen

- **Rust speed, no JVM/Python runtime for the generator.** The `oas-gen`
  binary is a single native executable. As a smoke check (not a benchmark),
  generating the bundled DigitalOcean spec (1,015 operations, 3,642 schemas)
  to TypeScript took ~0.5s locally. No head-to-head timing against OpenAPI
  Generator is measured in this repo — see the comparison table.
- **Deterministic, byte-identical output.** Generation is a pure function of
  the spec and options; two runs must produce identical trees. The E2E suite
  asserts this (`generation_is_deterministic`), and `generate --check` fails
  when on-disk output drifts from a fresh generation.
- **Zero- or minimal-dependency clients.** TypeScript output uses the native
  `fetch` API with no runtime dependencies; Python, Go, Java, Ruby, PHP, C#,
  and Swift outputs use only their standard libraries (C#/.NET framework
  types, PHP's cURL extension). Only Rust (`reqwest` + `serde`, rustls) and
  Kotlin (Ktor + kotlinx.serialization) require third-party libraries.
- **Pluggable `Generator` trait.** Each target is a small crate implementing
  `name` / `description` / `default_options` / `generate` over the resolved
  IR. Generators do no IO and never re-parse raw OpenAPI.
- **MiniJinja whole-file template overrides.** Point `--templates` at a
  directory whose files replace generated files at matching relative paths —
  override one file without forking a generator.
- **OpenAPI 3.0 + 3.1, JSON + YAML.** Local `$ref`s only; external refs are
  reported as unsupported.
- **Circular-ref-safe IR.** `$ref`s become definition-index edges, never
  inlined recursively, so self-referential models terminate cleanly.
  `allOf` merges (later member wins, warned), `oneOf`/`anyOf` unions, enums,
  nullable normalization (3.0 `nullable` and 3.1 null types), parameters in
  all locations, request bodies, per-status responses, and security schemes
  are all folded into the IR before any generator runs.
- **Doc comments preserved.** Spec descriptions are carried into generated
  code as native doc comments (sanitized against comment breakout via
  `doc_text`).

## Quick start

Requires a Rust toolchain (`cargo`). Build the release binary, then:

```bash
cargo build --release

./target/release/oas-gen list
./target/release/oas-gen validate -i spec.yaml
./target/release/oas-gen generate -i spec.yaml -g typescript-fetch -o ./out
./target/release/oas-gen generate -i spec.yaml -g rust-reqwest -o ./out --option packageName=my_api
./target/release/oas-gen generate -i spec.yaml -g go -o ./out --templates ./my-templates
```

`validate` parses strictly (duplicate explicit `operationId`s are errors) and
prints warnings plus operation/schema counts. `generate` is non-strict:
duplicate operationIds are suffixed with a warning.

## Targets

Ten generators. Aliases work anywhere a canonical name does
(e.g. `-g go` ≡ `-g go-net-http`).

| Generator | Aliases | Runtime deps in output |
| --- | --- | --- |
| `typescript-fetch` | `ts-fetch`, `typescript` | none (native `fetch`) |
| `rust-reqwest` | `rust` | `reqwest` 0.12 (rustls) + `serde`/`serde_json` |
| `python-urllib` | `py`, `python` | stdlib only (`urllib`) |
| `go-net-http` | `go` | stdlib only (`net/http`) |
| `java-http-client` | `java` | JDK stdlib only (`java.net.http`) |
| `csharp-http-client` | `cs`, `csharp` | `System.Net.Http` + `System.Text.Json` (framework, no third-party) |
| `php-curl` | `php` | cURL extension |
| `ruby-net-http` | `ruby` | stdlib only (`Net::HTTP`) |
| `kotlin-ktor` | `kotlin` | Ktor 3.0.0 + kotlinx.serialization 1.7.0 |
| `swift-urlsession` | `swift` | Foundation only (`URLSession` + `Codable`) |

Every generator accepts `packageName`; `typescript-fetch` and `rust-reqwest`
also accept `packageVersion`. Empty defaults derive from the spec title/version.
Run `generate -g <name> --list-options` for the exact options and defaults.

## How it compares to OpenAPI Generator

An honest, deliberately narrow comparison. Rows marked **not measured** /
**not verified** were not benchmarked or audited in this repo.

| Dimension | oas-gen (this repo) | OpenAPI Generator |
| --- | --- | --- |
| Speed | Native Rust binary; ~0.5s for the DigitalOcean TS smoke gen above | **Not measured** — no head-to-head benchmark in this repo; do not quote a multiplier |
| Output runtime deps | 8/10 stdlib-only, TS zero-dep; Rust/Kotlin third-party | Varies by generator; **not audited here** |
| Determinism | Byte-identical across runs, asserted in E2E; `--check` drift gate | **Not verified** in this repo |
| Templates | Whole-file MiniJinja overrides (`--templates`); custom generators via Rust trait | Full Mustache template packs (upstream feature; **not verified** here) |
| Typing | Typed models/operations per target; compile-gated in E2E where toolchains exist | **Not compared** — no shared typing test suite here |
| Generator count | 10 | Many more upstream (**not counted** here) |

Where oas-gen is genuinely narrower: fewer targets, local `$ref`s only, and
whole-file overrides rather than a full template-pack ecosystem. Where it
aims to win: startup/native-binary simplicity, stdlib-only output, and
reproducible bytes.

## CLI reference

```
oas-gen <COMMAND>

Commands:
  generate  Generate a client from an OpenAPI spec
  list      List registered generators
  validate  Parse/resolve a spec and print diagnostics (strict mode)
```

### `oas-gen generate`

```
Usage: oas-gen generate [OPTIONS]

Options:
  -i, --input <INPUT>          Input spec path (.json/.yaml/.yml)
  -g, --generator <GENERATOR>  Generator name (see `oas-gen list`)
  -o, --output <OUTPUT>        Output directory [default: generated]
      --option <OPTIONS>       Generator option `key=value` (repeatable)
      --templates <TEMPLATES>  Directory of whole-file template overrides (MiniJinja)
      --list-options           Print the generator's options and exit
      --dry-run                Print files that would be written; write nothing
      --check                  Exit 5 if the output directory differs from a fresh generation
      --skip-overwrite         Do not overwrite existing files
  -q, --quiet                  Quiet: suppress per-file output
```

- `--option` also answers to its hidden alias `--additional-properties`.
  Unknown options are errors (exit 5 via the generator's validation).
- `--templates <dir>`: a file under `dir` replaces the generated file at the
  same relative path, rendered as MiniJinja with context
  `{generator, options, schema_version: 1, ir}` and filters `pascalCase`,
  `camelCase`, `snakeCase`, `screamingSnakeCase`, `kebabCase`. Templates that
  match no generated file are ignored with a warning.
- `--dry-run` prints `path<TAB>bytes` per file and writes nothing.
  `--check` writes nothing and exits 5 on any missing/differing file.
  `--skip-overwrite` leaves existing files untouched (reported as skipped).
- Writes are atomic (temp file + rename) and unchanged files are not rewritten.

### `oas-gen list`

Lists canonical names, aliases, and descriptions (`--json` for JSON).

### `oas-gen validate`

`oas-gen validate -i <spec>` — strict parse/resolve; prints warnings to stderr
and `ok: N operations, M schemas, W warnings`.

### Exit codes

| Code | Meaning |
| --- | --- |
| `0` | ok |
| `2` | usage (clap errors, malformed `--option`, missing `--input`) |
| `3` | parse (malformed JSON/YAML, unsupported OpenAPI version) |
| `4` | resolve/IR (unresolved/unsupported `$ref`, circular alias, duplicate operationId in strict mode, invalid spec) |
| `5` | generation (unknown generator, generator/plugin error, IO write failure, `--check` drift) |

## Architecture

Cargo workspace (`edition 2021`, release profile uses thin LTO). Generators
never re-parse specs — separation is enforced by construction:

- **`crates/oas-ir`** — OpenAPI 3.0/3.1 (JSON+YAML) → normalized IR.
  Two-pass builder: registers component schemas up front, then builds bodies
  through a worklist so circular refs become `Ref` edges. Handles `$ref`
  resolution (local fragments only), `allOf` merging, `oneOf`/`anyOf`, enums,
  nullable normalization, parameters in all locations, request bodies,
  per-status responses, and security schemes. Type names are sanitized
  PascalCase and deduplicated (`Name`, `Name_2`, …) here.
- **`crates/oas-plugin`** — the `Generator` trait
  (`name`/`description`/`default_options`/`aliases`/`generate`), the
  `GeneratorRegistry` (aliases included), case-conversion and
  keyword-escaping helpers (`rust_ident`, `ts_type_name`), `doc_text`,
  operation grouping/response/body selection, effective-security lookup, and
  MiniJinja whole-file template overrides.
- **`crates/oas-gen-*`** — one crate per target (10), each a pure
  `Document -> Vec<GeneratedFile>` function in a single `lib.rs`.
- **`crates/oas-cli`** — the `oas-gen` binary (`generate`/`list`/`validate`,
  atomic writes, `--dry-run`/`--check`/`--skip-overwrite`).

```
spec (.json/.yaml)
      |
      v
  oas-ir  parse -> resolve $refs -> normalize (allOf, nullable, dedup)
      |     IR: Document { schemas, operations, security, warnings }
      v
  oas-plugin  Generator trait + Registry + shared helpers
      |
      +-- oas-gen-ts ------+
      +-- oas-gen-rust     |
      +-- oas-gen-py       |   pure Document -> Vec<GeneratedFile>
      +-- ... (10 total) --+
      |
      v
  (--templates whole-file overrides, optional)
      |
      v
  oas-cli  atomic writes / --dry-run / --check
      |
      v
  client output tree
```

## Testing

Tiered E2E suite (`crates/oas-cli/tests/e2e.rs`) runs the real binary against
real-world specs for all ten targets and compiles output wherever the
toolchain exists.

| Tier | Spec | Fixture | Default? |
| --- | --- | --- | --- |
| 1 | Petstore (OpenAPI 3.0 example) | committed (`petstore.yaml` + `petstore.json`) | yes |
| 2 | DigitalOcean (bundled single-file) | committed (`digitalocean.yaml`) | yes |
| 3 | Stripe | fetched by `scripts/fetch-fixtures.sh` (gitignored) | no (`#[ignore]`) |
| 4 | GitHub REST API | fetched by `scripts/fetch-fixtures.sh` (gitignored) | no (`#[ignore]`) |

Compile gates: `tsc --noEmit`, `cargo check`, `py_compile` + import/from_dict
round-trip, `go vet`, `javac`, `dotnet build`, `php -l`. Missing toolchains
skip with a notice unless `OAS_E2E_STRICT=1` or `CI` is set;
`OAS_E2E_CARGO_CHECK=0` skips the slow Rust gates. Tier 3/4 stress runs
`typescript-fetch`, `rust-reqwest`, and `python-urllib` generation (plus the
`tsc` gate). Fixture provenance lives in
[`crates/oas-cli/tests/fixtures/meta.toml`](crates/oas-cli/tests/fixtures/meta.toml).

## Adding a generator

See [docs/adding-a-generator.md](docs/adding-a-generator.md) — a new target
crate, one trait impl, one registration line. About ten minutes once you know
the shape.

## Development

```bash
cargo test            # unit tests + E2E Tier 1 (Petstore) & Tier 2 (DigitalOcean)
cargo clippy -- -D warnings

./scripts/fetch-fixtures.sh
cargo test -p oas-cli --test e2e -- --ignored   # Tier 3 (Stripe) & Tier 4 (GitHub) stress

cargo run -- list
cargo run -- generate -i <spec> -g typescript-fetch --list-options
```

License: MIT (see [`LICENSE`](LICENSE)).

---

Built and battle-tested by the team at [joinzipper.com](https://joinzipper.com).
