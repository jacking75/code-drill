mod extractor;
mod models;
mod resolver;
mod workspace;

use extractor::CallExtractor;
use resolver::SymbolResolver;
use std::fs;
use std::path::PathBuf;
use workspace::WorkspaceContext;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() || matches!(args[0].as_str(), "-h" | "--help" | "help") {
        print_usage();
        return;
    }

    let result = match args[0].to_lowercase().as_str() {
        "search" => run_search(&args[1..]),
        "extract" => run_extract(&args[1..]),
        other => Err(format!(
            "Unknown command '{}'. Expected 'search' or 'extract'.",
            other
        )),
    };

    if let Err(err) = result {
        eprintln!("[CodeDrill.RustAnalyzer Error] {}", err);
        std::process::exit(1);
    }
}

fn run_search(args: &[String]) -> Result<(), String> {
    let mut root = std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .to_string_lossy()
        .to_string();
    let mut query = "*".to_string();
    let mut kind = "all".to_string();
    let mut limit: usize = 60;
    let mut output: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--root" | "--target" => root = require_val(args, &mut i)?,
            "--query" | "-q" => query = require_val(args, &mut i)?,
            "--kind" => kind = require_val(args, &mut i)?.to_lowercase(),
            "--limit" => {
                limit = require_val(args, &mut i)?
                    .parse::<usize>()
                    .unwrap_or(60)
            }
            "--output" | "-o" => output = Some(require_val(args, &mut i)?),
            _ => {}
        }
        i += 1;
    }

    let ctx = WorkspaceContext::load(&root, false)?;
    let resolver = SymbolResolver::new(&ctx);
    let extractor = CallExtractor::new(&ctx, &resolver);
    let resp = extractor.search_symbols(&query, &kind, limit);

    let json = serde_json::to_string_pretty(&resp).map_err(|e| e.to_string())?;
    write_output(&json, output.as_deref())
}

fn run_extract(args: &[String]) -> Result<(), String> {
    let mut root = std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .to_string_lossy()
        .to_string();
    let mut entries: Vec<String> = Vec::new();
    let mut title: Option<String> = None;
    let mut user_query: Option<String> = None;
    let mut output: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--root" | "--target" => root = require_val(args, &mut i)?,
            "--entry" | "-e" => entries.push(require_val(args, &mut i)?),
            "--title" => title = Some(require_val(args, &mut i)?),
            "--query" => user_query = Some(require_val(args, &mut i)?),
            "--output" | "-o" => output = Some(require_val(args, &mut i)?),
            _ => {}
        }
        i += 1;
    }

    if entries.is_empty() {
        return Err(
            "At least one '--entry <Struct::method | func | file.rs:Line | Struct>' argument is required."
                .to_string(),
        );
    }

    let include_tests = entries.iter().any(|e| e.to_lowercase().contains("test"));
    let ctx = WorkspaceContext::load(&root, include_tests)?;
    let resolver = SymbolResolver::new(&ctx);
    let extractor = CallExtractor::new(&ctx, &resolver);
    let graph = extractor.extract_flow_graph(&entries, title.as_deref(), user_query.as_deref())?;

    let json = serde_json::to_string_pretty(&graph).map_err(|e| e.to_string())?;
    write_output(&json, output.as_deref())
}

fn write_output(content: &str, output_path: Option<&str>) -> Result<(), String> {
    if let Some(p) = output_path.filter(|s| !s.trim().is_empty()) {
        let out_path = PathBuf::from(p);
        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        fs::write(&out_path, content).map_err(|e| e.to_string())?;
        let abs = fs::canonicalize(&out_path).unwrap_or(out_path);
        println!("Wrote output to {}", abs.display());
    } else {
        println!("{}", content);
    }
    Ok(())
}

fn require_val(args: &[String], idx: &mut usize) -> Result<String, String> {
    if *idx + 1 >= args.len() {
        return Err(format!("Missing value after '{}'.", args[*idx]));
    }
    *idx += 1;
    Ok(args[*idx].clone())
}

fn print_usage() {
    println!(
        "CodeDrill Rust Analyzer (syn AST + trait/channel/closure resolver)
Usage:
  search  --root <dir|Cargo.toml|file.rs> [--query <keyword>] [--kind all|method|class] [--limit 60] [--output <file.json>]
  extract --root <dir|Cargo.toml|file.rs> --entry <Type::method|func|file.rs:Line|Type> [--entry ...] [--title <str>] [--query <str>] [--output <file.json>]"
    );
}
