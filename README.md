# oas-gen (api-factory)

A fast, extensible OpenAPI 3.x client generator CLI in Rust, modeled
after OpenAPI Generator. Specs are parsed once into a normalized,
fully-resolved IR; small per-language generator crates render clients
from that IR through a pluggable trait.

## Quick start

```bash
cargo build --release

./target/release/oas-gen list
./target/release/oas-gen validate -i spec.yaml
./target/release/oas-gen generate -i spec.yaml -g typescript-fetch -o ./out
./target/release/oas-gen generate -i spec.yaml -g rust-reqwest -o ./out --option packageName=my_api
./target/release/oas-gen generate -i spec.yaml -g go -o ./out --templates ./my-templates
```

Exit codes: `0` ok · `2` usage · `3` parse · `4` resolve/IR · `5` generation.

Whole-file template overrides: `--templates <dir>` renders the file at
each matching relative output path as a MiniJinja template with context
`{generator, options, schema_version: 1, ir}` and filters `pascalCase`,
`camelCase`, `snakeCase`, `screamingSnakeCase`, `kebabCase`. Try
`--list-options` on `generate` to see a generator's options.

## Targets

| Generator | Target | Runtime deps in output |
| --- | --- | --- |
| `typescript-fetch` | TypeScript | none (fetch) |
| `rust-reqwest` | Rust | reqwest + serde (rustls) |
| `python-urllib` | Python | stdlib only |
| `go-net-http` | Go | stdlib only |
| `java-http-client` | Java | JDK stdlib only |
| `csharp-http-client` | C# | System.Net.Http + System.Text.Json |
| `php-curl` | PHP | cURL extension |
| `ruby-net-http` | Ruby | stdlib only |
| `kotlin-ktor` | Kotlin | Ktor + kotlinx.serialization (multiplatform-ready) |
| `swift-urlsession` | Swift | Foundation only |

## Architecture

Cargo workspace; clear separation so generators never re-parse specs:

- **`crates/oas-ir`** — OpenAPI 3.0/3.1 (JSON+YAML) → normalized IR.
  Handles `$ref` resolution including circular references (definition
  edges, never inlined), `allOf` merging (later member wins on
  conflicts, warned), `oneOf`/`anyOf` unions, enums, nullable
  normalization (3.0 `nullable` and 3.1 null types), parameters in all
  locations, request bodies, per-status responses, and security
  schemes. Identifier sanitization/deduplication happens here.
- **`crates/oas-plugin`** — the `Generator` trait
  (`name`/`description`/`default_options`/`generate`), the
  `GeneratorRegistry` (aliases included), case-conversion and
  keyword-escaping helpers, operation grouping/response selection,
  and MiniJinja whole-file template overrides.
- **`crates/oas-gen-*`** — one crate per target (~10), each a pure
  `Document -> Vec<GeneratedFile>` function.
- **`crates/oas-cli`** — the `oas-gen` binary (`generate`/`list`/
  `validate`, atomic writes, `--dry-run`, `--check`,
  `--skip-overwrite`).

Generated code is deterministic (byte-identical across runs) and
carries spec descriptions as native doc comments.

## Testing

```bash
cargo test            # unit tests + E2E Tier 1 (Petstore) & Tier 2 (DigitalOcean)
cargo clippy -- -D warnings

./scripts/fetch-fixtures.sh
cargo test -p oas-cli --test e2e -- --ignored   # Tier 3 (Stripe) & Tier 4 (GitHub) stress
```

The E2E suite generates clients for all ten targets from real-world
specs (`crates/oas-cli/tests/fixtures/`, provenance in `meta.toml`) and
compiles the output wherever the toolchain exists (`tsc`, `cargo check`,
`py_compile`, `go vet`, `javac`, `dotnet build`, `php -l`). Gaps are
skipped with a notice unless `OAS_E2E_STRICT=1`/`CI` is set;
`OAS_E2E_CARGO_CHECK=0` skips the slow Rust compile gates.

## Adding a language

See [docs/adding-a-generator.md](docs/adding-a-generator.md) — new
target in about ten minutes.
