//! `oas-gen` CLI: generate / list / validate.
//!
//! Exit codes: 0 ok, 2 usage (clap), 3 parse, 4 resolve/IR,
//! 5 generation (including unknown generator and `--check` drift).

use clap::{Parser, Subcommand};
use oas_ir::{parse_file, Error as IrError};
use oas_plugin::{
    apply_template_overrides, GeneratedFile, GeneratorRegistry, Options, PluginError,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[derive(Parser, Debug)]
#[command(name = "oas-gen", version, about = "OpenAPI 3.x client generator")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Generate a client from an OpenAPI spec.
    Generate {
        /// Input spec path (.json/.yaml/.yml)
        #[arg(short = 'i', long = "input", required_unless_present = "list_options")]
        input: Option<PathBuf>,
        /// Generator name (see `oas-gen list`)
        #[arg(
            short = 'g',
            long = "generator",
            required_unless_present = "list_options"
        )]
        generator: Option<String>,
        /// Output directory
        #[arg(short = 'o', long = "output", default_value = "generated")]
        output: PathBuf,
        /// Generator option `key=value` (repeatable)
        #[arg(long = "option", alias = "additional-properties")]
        options: Vec<String>,
        /// Directory of whole-file template overrides (MiniJinja)
        #[arg(long = "templates")]
        templates: Option<PathBuf>,
        /// Print the generator's options and exit
        #[arg(long = "list-options")]
        list_options: bool,
        /// Print files that would be written; write nothing
        #[arg(long = "dry-run")]
        dry_run: bool,
        /// Exit 5 if the output directory differs from a fresh generation
        #[arg(long = "check")]
        check: bool,
        /// Do not overwrite existing files
        #[arg(long = "skip-overwrite")]
        skip_overwrite: bool,
        /// Quiet: suppress per-file output
        #[arg(short = 'q', long = "quiet")]
        quiet: bool,
    },
    /// List registered generators.
    List {
        /// Emit JSON
        #[arg(long = "json")]
        json: bool,
    },
    /// Parse/resolve a spec and print diagnostics (strict mode).
    Validate {
        /// Input spec path (.json/.yaml/.yml)
        #[arg(short = 'i', long = "input")]
        input: PathBuf,
    },
}

fn register_builtins() -> GeneratorRegistry {
    let mut registry = GeneratorRegistry::new();
    let _ = registry.register(Box::new(oas_gen_ts::TypescriptFetchGenerator));
    let _ = registry.register(Box::new(oas_gen_rust::RustReqwestGenerator));
    let _ = registry.register(Box::new(oas_gen_py::PythonUrllibGenerator));
    let _ = registry.register(Box::new(oas_gen_go::GoNetHttpGenerator));
    let _ = registry.register(Box::new(oas_gen_java::JavaHttpClientGenerator));
    let _ = registry.register(Box::new(oas_gen_csharp::CSharpHttpClientGenerator));
    let _ = registry.register(Box::new(oas_gen_php::PhpCurlGenerator));
    let _ = registry.register(Box::new(oas_gen_ruby::RubyNetHttpGenerator));
    let _ = registry.register(Box::new(oas_gen_kotlin::KotlinKtorGenerator));
    let _ = registry.register(Box::new(oas_gen_swift::SwiftUrlSessionGenerator));
    registry
}

struct CliError {
    code: u8,
    message: String,
}

impl CliError {
    fn new(code: u8, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
    fn from_ir(err: &IrError) -> Self {
        let code = match err {
            IrError::Parse { .. } | IrError::UnsupportedVersion(_) => 3,
            IrError::UnresolvedRef { .. }
            | IrError::UnsupportedRef { .. }
            | IrError::CircularAlias { .. }
            | IrError::DuplicateOperationId(_)
            | IrError::InvalidSpec { .. } => 4,
        };
        Self::new(code, err.to_string())
    }
    fn from_plugin(err: &PluginError) -> Self {
        Self::new(5, err.to_string())
    }
}

type CliResult<T> = std::result::Result<T, CliError>;

fn parse_options(pairs: &[String]) -> CliResult<Options> {
    let mut values = BTreeMap::new();
    for pair in pairs {
        let Some((k, v)) = pair.split_once('=') else {
            return Err(CliError::new(
                2,
                format!("invalid --option '{pair}' (expected key=value)"),
            ));
        };
        values.insert(k.to_string(), v.to_string());
    }
    Ok(Options { values })
}

fn write_files(
    files: &[GeneratedFile],
    out_dir: &Path,
    skip_overwrite: bool,
    quiet: bool,
) -> CliResult<()> {
    let mut sorted: Vec<&GeneratedFile> = files.iter().collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    let (mut created, mut updated, mut unchanged, mut skipped) = (0, 0, 0, 0);
    for file in sorted {
        let dest = out_dir.join(&file.path);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| CliError::new(5, format!("{}: {e}", parent.display())))?;
        }
        let existing = std::fs::read_to_string(&dest).ok();
        match existing {
            Some(cur) if cur == file.contents => unchanged += 1,
            Some(_) if skip_overwrite => {
                skipped += 1;
                if !quiet {
                    println!("skip (exists) {}", file.path);
                }
            }
            Some(_) => {
                write_atomic(&dest, &file.contents)?;
                updated += 1;
                if !quiet {
                    println!("update {}", file.path);
                }
            }
            None => {
                write_atomic(&dest, &file.contents)?;
                created += 1;
                if !quiet {
                    println!("create {}", file.path);
                }
            }
        }
    }
    if !quiet {
        eprintln!(
            "wrote {created} created, {updated} updated, {unchanged} unchanged, {skipped} skipped"
        );
    }
    Ok(())
}

fn write_atomic(dest: &Path, contents: &str) -> CliResult<()> {
    let tmp = dest.with_extension("tmp-oas-gen");
    std::fs::write(&tmp, contents)
        .map_err(|e| CliError::new(5, format!("{}: {e}", tmp.display())))?;
    std::fs::rename(&tmp, dest)
        .map_err(|e| CliError::new(5, format!("{}: {e}", dest.display())))?;
    Ok(())
}

fn check_files(files: &[GeneratedFile], out_dir: &Path, quiet: bool) -> CliResult<()> {
    let mut drift = Vec::new();
    for file in files {
        let dest = out_dir.join(&file.path);
        match std::fs::read_to_string(&dest) {
            Ok(cur) if cur == file.contents => {}
            Ok(_) => drift.push(format!("differs: {}", file.path)),
            Err(_) => drift.push(format!("missing: {}", file.path)),
        }
    }
    if drift.is_empty() {
        if !quiet {
            println!("check: output is up to date");
        }
        Ok(())
    } else {
        for d in &drift {
            eprintln!("{d}");
        }
        Err(CliError::new(
            5,
            format!("{} file(s) out of date", drift.len()),
        ))
    }
}

fn run() -> CliResult<()> {
    let cli = Cli::parse();
    let registry = register_builtins();
    match cli.command {
        Command::List { json } => {
            let list = registry.list();
            if json {
                let arr: Vec<_> = list
                    .iter()
                    .map(|(name, desc, aliases)| {
                        serde_json::json!({"name": name, "description": desc, "aliases": aliases})
                    })
                    .collect();
                println!("{}", serde_json::to_string_pretty(&arr).unwrap_or_default());
            } else {
                for (name, desc, aliases) in &list {
                    if aliases.is_empty() {
                        println!("{name}\t{desc}");
                    } else {
                        println!("{name} [{}]\t{desc}", aliases.join(", "));
                    }
                }
            }
            Ok(())
        }
        Command::Validate { input } => {
            let doc = parse_file(&input, true).map_err(|e| CliError::from_ir(&e))?;
            for w in &doc.warnings {
                eprintln!("warning: {w}");
            }
            eprintln!(
                "ok: {} operations, {} schemas, {} warnings",
                doc.operations.len(),
                doc.schemas.len(),
                doc.warnings.len()
            );
            Ok(())
        }
        Command::Generate {
            input,
            generator,
            output,
            options,
            templates,
            list_options,
            dry_run,
            check,
            skip_overwrite,
            quiet,
        } => {
            let gen_name = generator.unwrap_or_default();
            let gen = registry.get(&gen_name).ok_or_else(|| {
                let available: Vec<String> =
                    registry.list().iter().map(|(n, _, _)| n.clone()).collect();
                CliError::new(
                    5,
                    format!(
                        "unknown generator '{gen_name}' (available: {})",
                        available.join(", ")
                    ),
                )
            })?;
            let canonical = registry
                .canonical_name(&gen_name)
                .unwrap_or_else(|| gen_name.clone());
            if list_options {
                for spec in gen.default_options() {
                    println!(
                        "{}: {} (default={}) {}",
                        spec.name,
                        spec.ty.describe(),
                        if spec.default.is_empty() {
                            "<spec-derived>"
                        } else {
                            &spec.default
                        },
                        spec.description
                    );
                }
                return Ok(());
            }
            let input = input.ok_or_else(|| CliError::new(2, "missing --input"))?;
            let doc = parse_file(&input, false).map_err(|e| CliError::from_ir(&e))?;
            for w in &doc.warnings {
                eprintln!("warning: {w}");
            }
            let opts = parse_options(&options)?;
            let merged = Options::with_defaults(&gen.default_options()).merged(&opts);
            let mut files = gen
                .generate(&doc, &merged)
                .map_err(|e| CliError::from_plugin(&e))?;
            if let Some(dir) = &templates {
                files = apply_template_overrides(files, dir, &doc, &canonical, &merged)
                    .map_err(|e| CliError::from_plugin(&e))?;
            }
            if dry_run {
                let mut sorted: Vec<&GeneratedFile> = files.iter().collect();
                sorted.sort_by(|a, b| a.path.cmp(&b.path));
                for f in sorted {
                    println!("{}\t{} bytes", f.path, f.contents.len());
                }
                return Ok(());
            }
            if check {
                return check_files(&files, &output, quiet);
            }
            write_files(&files, &output, skip_overwrite, quiet)
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::from(0),
        Err(e) => {
            eprintln!("error: {}", e.message);
            ExitCode::from(e.code)
        }
    }
}
