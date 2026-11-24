#!/usr/bin/env node
import fs from "node:fs";
import path from "node:path";
import { loadWorkspace } from "./workspace.mjs";
import { SymbolResolver } from "./resolver.mjs";
import { CallExtractor } from "./extractor.mjs";

function printUsage() {
  console.log(`CodeDrill TypeScript Analyzer (TypeScript Compiler API)
Usage:
  search  --root <dir|tsconfig.json|file.ts> [--query <keyword>] [--kind all|method|class] [--limit 60] [--output <file.json>]
  extract --root <dir|tsconfig.json|file.ts> --entry <Class.method|file.ts:Line|func|Class> [--entry ...] [--title <str>] [--query <str>] [--output <file.json>]`);
}

function requireValue(args, indexRef) {
  if (indexRef.i + 1 >= args.length) {
    throw new Error(`Missing value after '${args[indexRef.i]}'.`);
  }
  indexRef.i += 1;
  return args[indexRef.i];
}

function writeOutput(jsonText, outputPath) {
  if (outputPath && outputPath.trim()) {
    const full = path.resolve(outputPath);
    fs.mkdirSync(path.dirname(full), { recursive: true });
    fs.writeFileSync(full, jsonText, "utf8");
    console.log(`Wrote output to ${full}`);
  } else {
    console.log(jsonText);
  }
}

async function runSearch(args) {
  let root = process.cwd();
  let query = "*";
  let kind = "all";
  let limit = 60;
  let outputPath = null;

  for (const ref = { i: 0 }; ref.i < args.length; ref.i++) {
    switch (args[ref.i]) {
      case "--root":
      case "--target":
        root = requireValue(args, ref);
        break;
      case "--query":
      case "-q":
        query = requireValue(args, ref);
        break;
      case "--kind":
        kind = requireValue(args, ref).toLowerCase();
        break;
      case "--limit":
        limit = parseInt(requireValue(args, ref), 10) || 60;
        break;
      case "--output":
      case "-o":
        outputPath = requireValue(args, ref);
        break;
    }
  }

  const ctx = await loadWorkspace(root);
  const resolver = new SymbolResolver(ctx);
  const extractor = new CallExtractor(ctx, resolver);
  const response = extractor.searchSymbols(query, kind, limit);

  writeOutput(JSON.stringify(response, null, 2), outputPath);
  return 0;
}

async function runExtract(args) {
  let root = process.cwd();
  const entries = [];
  let title = null;
  let userQuery = null;
  let outputPath = null;

  for (const ref = { i: 0 }; ref.i < args.length; ref.i++) {
    switch (args[ref.i]) {
      case "--root":
      case "--target":
        root = requireValue(args, ref);
        break;
      case "--entry":
      case "-e":
        entries.push(requireValue(args, ref));
        break;
      case "--title":
        title = requireValue(args, ref);
        break;
      case "--query":
        userQuery = requireValue(args, ref);
        break;
      case "--output":
      case "-o":
        outputPath = requireValue(args, ref);
        break;
    }
  }

  if (entries.length === 0) {
    console.error("At least one '--entry <Class.method | file.ts:Line | func | Class>' argument is required.");
    return 1;
  }

  const ctx = await loadWorkspace(root);
  const resolver = new SymbolResolver(ctx);
  const extractor = new CallExtractor(ctx, resolver);
  const graph = extractor.extractFlowGraph(entries, title, userQuery);

  writeOutput(JSON.stringify(graph, null, 2), outputPath);
  return 0;
}

async function main() {
  const args = process.argv.slice(2);
  if (args.length === 0 || ["-h", "--help", "help"].includes(args[0])) {
    printUsage();
    return 0;
  }

  try {
    const cmd = args[0].toLowerCase();
    if (cmd === "search") return await runSearch(args.slice(1));
    if (cmd === "extract") return await runExtract(args.slice(1));
    console.error(`Unknown command '${cmd}'. Expected 'search' or 'extract'.`);
    return 1;
  } catch (err) {
    console.error(`[CodeDrill.TypeScriptAnalyzer Error] ${err?.message || err}`);
    return 1;
  }
}

main().then((code) => {
  process.exitCode = code;
});
