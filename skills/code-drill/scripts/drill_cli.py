#!/usr/bin/env python3
"""
Code-Drill Unified CLI for Coding Agents.

Commands:
  search   - Search classes/structs/traits/methods/functions in a target repository (C#, TypeScript, Go, Rust).
  extract  - Extract complete call & concrete-implementation flow graph JSON.
  annotate - Merge Korean summaries, edge notes, and indirect call links into a graph JSON.
  render   - Generate a self-contained interactive .html viewer in <project>/.code-drill/ and open it.
"""

from __future__ import annotations

import argparse
import html
import json
import os
import re
import shutil
import subprocess
import sys
import webbrowser
from datetime import datetime, timezone
from pathlib import Path
from typing import Any


SCRIPT_DIR = Path(__file__).resolve().parent
SKILL_ROOT = SCRIPT_DIR.parent
TEMPLATE_PATH = SKILL_ROOT / "resources" / "viewer-template.html"
CSHARP_PROJ = SCRIPT_DIR / "analyzers" / "csharp" / "CodeDrill.CSharpAnalyzer.csproj"
TS_ANALYZER_DIR = SCRIPT_DIR / "analyzers" / "typescript"
TS_CLI_SCRIPT = TS_ANALYZER_DIR / "cli.mjs"
GO_ANALYZER_DIR = SCRIPT_DIR / "analyzers" / "golang"
RUST_ANALYZER_DIR = SCRIPT_DIR / "analyzers" / "rust"
RUST_CARGO_TOML = RUST_ANALYZER_DIR / "Cargo.toml"

EXCLUDED_SCAN_DIRS = {
    "node_modules", ".git", "bin", "obj", "target", "dist", "build", "out", "vendor",
    ".next", ".nuxt", ".code-drill", ".vs", ".idea", "__pycache__",
}


def ensure_utf8_stdio() -> None:
    for stream_name in ("stdout", "stderr"):
        stream = getattr(sys, stream_name, None)
        if stream is not None and hasattr(stream, "reconfigure"):
            try:
                stream.reconfigure(encoding="utf-8")
            except Exception:
                pass


def find_built_csharp_dll() -> Path | None:
    bin_release = CSHARP_PROJ.parent / "bin" / "Release"
    if bin_release.exists():
        candidates = sorted(bin_release.rglob("CodeDrill.CSharpAnalyzer.dll"))
        if candidates:
            # Check if any .cs file is newer than the built DLL
            dll = candidates[-1]
            dll_mtime = dll.stat().st_mtime
            src_files = list(CSHARP_PROJ.parent.glob("*.cs")) + [CSHARP_PROJ]
            if all(f.stat().st_mtime <= dll_mtime for f in src_files):
                return dll
    return None


def ensure_csharp_analyzer_built() -> Path:
    dll = find_built_csharp_dll()
    if dll is not None:
        return dll

    cmd = ["dotnet", "build", str(CSHARP_PROJ), "-c", "Release", "--nologo", "-v", "quiet"]
    proc = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace")
    if proc.returncode != 0:
        raise RuntimeError(
            f"Failed to build C# Roslyn analyzer:\nSTDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
        )

    dll = find_built_csharp_dll()
    if dll is None:
        # Fallback search without mtime check
        candidates = sorted((CSHARP_PROJ.parent / "bin" / "Release").rglob("CodeDrill.CSharpAnalyzer.dll"))
        if candidates:
            return candidates[-1]
        raise RuntimeError("Build succeeded, but CodeDrill.CSharpAnalyzer.dll was not found.")
    return dll


def run_csharp_analyzer(sub_args: list[str]) -> subprocess.CompletedProcess[str]:
    dll = ensure_csharp_analyzer_built()
    cmd = ["dotnet", str(dll), *sub_args]
    return subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace")


def ensure_typescript_analyzer_ready() -> Path:
    if not TS_CLI_SCRIPT.exists():
        raise FileNotFoundError(f"TypeScript analyzer script not found: {TS_CLI_SCRIPT}")

    ts_pkg = TS_ANALYZER_DIR / "node_modules" / "typescript" / "package.json"
    if ts_pkg.exists():
        return TS_CLI_SCRIPT

    npm_bin = shutil.which("npm") or shutil.which("npm.cmd")
    if not npm_bin:
        raise RuntimeError(
            "npm was not found on PATH. Please install Node.js 18+ to build/run the TypeScript analyzer."
        )

    cmd = [npm_bin, "install", "--prefix", str(TS_ANALYZER_DIR), "--no-audit", "--no-fund"]
    proc = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace")
    if proc.returncode != 0:
        raise RuntimeError(
            f"Failed to install TypeScript analyzer dependencies:\nSTDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
        )
    return TS_CLI_SCRIPT


def run_typescript_analyzer(sub_args: list[str]) -> subprocess.CompletedProcess[str]:
    cli_script = ensure_typescript_analyzer_ready()
    node_bin = shutil.which("node") or shutil.which("node.exe") or "node"
    cmd = [node_bin, str(cli_script), *sub_args]
    return subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace")


def get_go_analyzer_bin_path() -> Path:
    exe_name = "codedrill-go-analyzer.exe" if sys.platform == "win32" else "codedrill-go-analyzer"
    return GO_ANALYZER_DIR / "bin" / exe_name


def find_built_go_binary() -> Path | None:
    bin_path = get_go_analyzer_bin_path()
    if bin_path.exists():
        bin_mtime = bin_path.stat().st_mtime
        src_files = list(GO_ANALYZER_DIR.glob("*.go")) + [GO_ANALYZER_DIR / "go.mod"]
        if all(f.exists() and f.stat().st_mtime <= bin_mtime for f in src_files):
            return bin_path
    return None


def ensure_go_analyzer_built() -> Path:
    built = find_built_go_binary()
    if built is not None:
        return built

    go_bin = shutil.which("go") or shutil.which("go.exe")
    if not go_bin:
        raise RuntimeError(
            "Go toolchain ('go') was not found on PATH. Please install Go 1.22+ to analyze Go repositories."
        )

    out_bin = get_go_analyzer_bin_path()
    out_bin.parent.mkdir(parents=True, exist_ok=True)
    cmd = [go_bin, "build", "-o", str(out_bin), "."]
    proc = subprocess.run(
        cmd,
        cwd=str(GO_ANALYZER_DIR),
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    if proc.returncode != 0:
        raise RuntimeError(
            f"Failed to build Go static analyzer:\nSTDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
        )
    return out_bin


def run_go_analyzer(sub_args: list[str]) -> subprocess.CompletedProcess[str]:
    bin_path = ensure_go_analyzer_built()
    cmd = [str(bin_path), *sub_args]
    return subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace")


def get_rust_analyzer_bin_path() -> Path:
    exe_name = "codedrill-rust-analyzer.exe" if sys.platform == "win32" else "codedrill-rust-analyzer"
    return RUST_ANALYZER_DIR / "target" / "release" / exe_name


def find_built_rust_binary() -> Path | None:
    bin_path = get_rust_analyzer_bin_path()
    if bin_path.exists():
        bin_mtime = bin_path.stat().st_mtime
        src_files = list((RUST_ANALYZER_DIR / "src").glob("*.rs")) + [RUST_CARGO_TOML]
        if all(f.exists() and f.stat().st_mtime <= bin_mtime for f in src_files):
            return bin_path
    return None


def ensure_rust_analyzer_built() -> Path:
    built = find_built_rust_binary()
    if built is not None:
        return built

    cargo_bin = shutil.which("cargo") or shutil.which("cargo.exe")
    if not cargo_bin:
        raise RuntimeError(
            "Rust toolchain ('cargo') was not found on PATH. Please install Rust (rustup) to analyze Rust repositories."
        )

    cmd = [cargo_bin, "build", "--release", "--manifest-path", str(RUST_CARGO_TOML), "--quiet"]
    proc = subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace")
    if proc.returncode != 0:
        raise RuntimeError(
            f"Failed to build Rust static analyzer:\nSTDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
        )
    return get_rust_analyzer_bin_path()


def run_rust_analyzer(sub_args: list[str]) -> subprocess.CompletedProcess[str]:
    bin_path = ensure_rust_analyzer_built()
    cmd = [str(bin_path), *sub_args]
    return subprocess.run(cmd, capture_output=True, text=True, encoding="utf-8", errors="replace")


def normalize_lang(raw_lang: str, root_str: str, entries: list[str] | None = None) -> str:
    cleaned = (raw_lang or "auto").strip().lower()
    if cleaned in ("csharp", "cs", "c#"):
        return "csharp"
    if cleaned in ("typescript", "ts", "tsx"):
        return "typescript"
    if cleaned in ("go", "golang"):
        return "go"
    if cleaned in ("rust", "rs"):
        return "rust"
    if cleaned != "auto":
        return cleaned

    # 1. Check explicit entry file hints (e.g. `src/MainServer.ts:48`, `MainServer.cs:48`, `main.go:42`, `lib.rs:42`)
    for entry in entries or []:
        if "::" not in entry and ":" in entry:
            part = entry.rsplit(":", 1)[0].lower()
        else:
            part = entry.lower()
        if part.endswith((".ts", ".tsx", ".mts", ".cts")):
            return "typescript"
        if part.endswith(".cs"):
            return "csharp"
        if part.endswith(".go"):
            return "go"
        if part.endswith(".rs"):
            return "rust"

    target = Path(root_str).resolve()
    if target.is_file():
        lower_name = target.name.lower()
        if lower_name.endswith((".sln", ".csproj", ".cs")):
            return "csharp"
        if lower_name.endswith((".ts", ".tsx", ".mts", ".cts")) or lower_name.startswith("tsconfig") or lower_name == "package.json":
            return "typescript"
        if lower_name.endswith(".go") or lower_name in ("go.mod", "go.work"):
            return "go"
        if lower_name.endswith(".rs") or lower_name == "cargo.toml":
            return "rust"

    if target.is_dir():
        # Fast top-level project manifest check
        has_top_cs = any(target.glob("*.sln")) or any(target.glob("*.csproj"))
        has_top_ts = (target / "tsconfig.json").exists()
        has_top_go = (target / "go.mod").exists() or (target / "go.work").exists()
        has_top_rs = (target / "Cargo.toml").exists()
        manifest_count = int(has_top_cs) + int(has_top_ts) + int(has_top_go) + int(has_top_rs)
        if manifest_count == 1:
            if has_top_rs:
                return "rust"
            if has_top_go:
                return "go"
            if has_top_ts:
                return "typescript"
            return "csharp"

        # Bounded recursive source file count
        counts = {"csharp": 0, "typescript": 0, "go": 0, "rust": 0}
        scanned_files = 0
        for _dirpath, dirnames, filenames in os.walk(target):
            dirnames[:] = [d for d in dirnames if d not in EXCLUDED_SCAN_DIRS]
            for fn in filenames:
                lower_fn = fn.lower()
                if lower_fn.endswith(".cs"):
                    counts["csharp"] += 1
                elif lower_fn.endswith((".ts", ".tsx", ".mts", ".cts")) and not lower_fn.endswith(".d.ts"):
                    counts["typescript"] += 1
                elif lower_fn.endswith(".go"):
                    counts["go"] += 1
                elif lower_fn.endswith(".rs"):
                    counts["rust"] += 1
                scanned_files += 1
                if scanned_files >= 3000:
                    break
            if scanned_files >= 3000:
                break

        best_lang = max(counts, key=lambda k: counts[k])
        if counts[best_lang] > 0:
            return best_lang

    return "csharp"


def slugify(text: str) -> str:
    cleaned = re.sub(r'[\\/:*?"<>|]+', "-", text.strip())
    cleaned = re.sub(r"\s+", "-", cleaned)
    cleaned = re.sub(r"-{2,}", "-", cleaned).strip("-")
    return cleaned[:80] or "flow"


def rebuild_tree_nodes(graph: dict[str, Any]) -> None:
    """Recompute nodes array from definitions and root symbols after indirect callSites are added."""
    definitions: dict[str, dict[str, Any]] = graph.get("definitions", {})
    old_nodes: list[dict[str, Any]] = graph.get("nodes", [])
    root_node_ids: list[str] = graph.get("metadata", {}).get("rootNodeIds", [])

    # Preserve root symbol order
    root_symbols: list[str] = []
    node_by_id = {n["nodeId"]: n for n in old_nodes}
    for rid in root_node_ids:
        if rid in node_by_id:
            root_symbols.append(node_by_id[rid]["symbolId"])

    if not root_symbols and definitions:
        root_symbols.append(next(iter(definitions.keys())))

    next_seq = 1
    primary_by_symbol: dict[str, str] = {}
    new_nodes: list[dict[str, Any]] = []
    new_root_ids: list[str] = []

    def expand(
        symbol_id: str,
        parent_node_id: str | None,
        via_cs: dict[str, Any] | None,
        impl_idx: int,
        impl_count: int,
        depth: int,
        ancestors: set[str],
    ) -> None:
        nonlocal next_seq
        defn = definitions.get(symbol_id)
        if not defn:
            return

        node_id = f"node_{next_seq}"
        next_seq += 1

        is_cycle = symbol_id in ancestors
        already_seen = symbol_id in primary_by_symbol
        is_dup = already_seen or is_cycle
        first_id = primary_by_symbol.get(symbol_id)
        if not already_seen:
            primary_by_symbol[symbol_id] = node_id

        hl_line = None
        if via_cs and isinstance(via_cs.get("targetMemberLines"), dict):
            hl_line = via_cs["targetMemberLines"].get(symbol_id)

        node_obj: dict[str, Any] = {
            "nodeId": node_id,
            "symbolId": symbol_id,
            "parentNodeId": parent_node_id,
            "viaCallSiteId": via_cs["callSiteId"] if via_cs else None,
            "linkKind": via_cs.get("linkKind", "call") if via_cs else "root",
            "viaLine": via_cs.get("line") if via_cs else None,
            "viaCalleeText": via_cs.get("calleeText") if via_cs else None,
            "highlightLine": hl_line,
            "dispatchKind": via_cs.get("dispatchKind", "direct") if via_cs else "root",
            "declaredSymbol": via_cs.get("declaredSymbol") if via_cs else None,
            "implementationIndex": impl_idx,
            "implementationCount": impl_count,
            "depth": depth,
            "isDuplicate": is_dup,
            "isCycle": is_cycle,
            "primaryNodeId": first_id if is_dup else None,
            "initiallyCollapsed": is_dup,
            "edgeNote": via_cs.get("edgeNote", "") if via_cs else "",
            "childNodeIds": [],
        }
        new_nodes.append(node_obj)

        if parent_node_id is not None:
            for p in new_nodes:
                if p["nodeId"] == parent_node_id:
                    p["childNodeIds"].append(node_id)
                    break
        else:
            new_root_ids.append(node_id)

        if is_dup:
            return

        if defn.get("kind") in ("Class", "Struct", "Enum", "Interface", "Record", "TypeAlias", "Namespace") and depth > 0:
            return

        next_anc = set(ancestors)
        next_anc.add(symbol_id)
        for cs in defn.get("callSites", []):
            link_kind = cs.get("linkKind", "call")
            if link_kind != "call" and depth > 0:
                continue
            if link_kind != "call" and defn.get("kind") not in ("Class", "Struct", "Namespace"):
                continue

            targets = [t for t in cs.get("targetSymbolIds", []) if t in definitions]
            total = len(targets)
            for idx, target_sym in enumerate(targets):
                expand(target_sym, node_id, cs, idx + 1, total, depth + 1, next_anc)

    for rsym in root_symbols:
        expand(rsym, None, None, 1, 1, 0, set())

    graph["nodes"] = new_nodes
    graph.setdefault("metadata", {})["rootNodeIds"] = new_root_ids
    stats = graph["metadata"].setdefault("stats", {})
    stats["definitionCount"] = len(definitions)
    stats["nodeCount"] = len(new_nodes)


def resolve_symbol_key(definitions: dict[str, dict[str, Any]], key_or_short: str) -> list[str]:
    """Match exact symbolId or Type.Method / Method shorthand."""
    if key_or_short in definitions:
        return [key_or_short]

    lowered = key_or_short.strip().lower()
    matched = []
    for sym_id, defn in definitions.items():
        short_pair = f"{defn.get('shortType', '')}.{defn.get('name', '')}".strip(".").lower()
        full_pair = f"{defn.get('containingType', '')}.{defn.get('name', '')}".strip(".").lower()
        name_only = str(defn.get("name", "")).lower()
        if lowered in (short_pair, full_pair) or full_pair.endswith("." + lowered):
            matched.append(sym_id)
        elif lowered == name_only:
            matched.append(sym_id)
    return matched


def apply_annotations(graph: dict[str, Any], overlay: dict[str, Any]) -> dict[str, Any]:
    meta = graph.setdefault("metadata", {})
    if "title" in overlay and overlay["title"]:
        meta["title"] = overlay["title"]
    if "query" in overlay and overlay["query"]:
        meta["query"] = overlay["query"]
    if "summary" in overlay and overlay["summary"]:
        meta["summary"] = overlay["summary"]

    definitions: dict[str, dict[str, Any]] = graph.setdefault("definitions", {})

    # 1. Extra definitions (when agent adds external/manual snippets or non-C# snippets)
    extra_defs = overlay.get("extraDefinitions", {})
    if isinstance(extra_defs, dict):
        for sym_id, def_obj in extra_defs.items():
            def_obj.setdefault("symbolId", sym_id)
            definitions[sym_id] = def_obj

    # 2. Symbol Korean summaries: {"MainServer.SendData": "...", "<symbolId>": "..."}
    summaries = overlay.get("summaries", {})
    if isinstance(summaries, dict):
        for sym_key, summary_text in summaries.items():
            for resolved_id in resolve_symbol_key(definitions, sym_key):
                definitions[resolved_id]["summary"] = summary_text

    # 3. Edge notes: {"MainServer.SendData@110": "...", "<symbolId>#cs_1": "..."}
    edge_notes = overlay.get("edgeNotes", {})
    if isinstance(edge_notes, dict):
        for edge_key, note_text in edge_notes.items():
            if "#" in edge_key:
                sym_part, cs_id = edge_key.split("#", 1)
                for rid in resolve_symbol_key(definitions, sym_part):
                    for cs in definitions[rid].get("callSites", []):
                        if cs.get("callSiteId") == cs_id:
                            cs["edgeNote"] = note_text
            elif "@" in edge_key:
                sym_part, line_str = edge_key.split("@", 1)
                try:
                    line_num = int(line_str)
                except ValueError:
                    continue
                for rid in resolve_symbol_key(definitions, sym_part):
                    for cs in definitions[rid].get("callSites", []):
                        if cs.get("line") == line_num:
                            cs["edgeNote"] = note_text

    # 4. Extra indirect call sites (e.g., message queue / channel / reflection links)
    extra_links = overlay.get("extraLinks", [])
    structure_modified = bool(extra_defs)
    if isinstance(extra_links, list) and extra_links:
        for link in extra_links:
            from_sym_keys = resolve_symbol_key(definitions, link.get("from", ""))
            to_targets: list[str] = []
            for raw_t in link.get("to", []):
                to_targets.extend(resolve_symbol_key(definitions, raw_t))

            if not from_sym_keys or not to_targets:
                continue

            for src_id in from_sym_keys:
                defn = definitions[src_id]
                call_sites = defn.setdefault("callSites", [])
                line = int(link.get("line", defn.get("startLine", 1)))
                rel_line = max(0, line - int(defn.get("startLine", 1)))
                callee_text = link.get("calleeText", "")

                col = int(link.get("column", 1))
                code_lines = defn.get("code", "").split("\n")
                if callee_text and 0 <= rel_line < len(code_lines):
                    idx = code_lines[rel_line].find(callee_text)
                    if idx >= 0:
                        col = idx + 1
                end_col = col + max(1, len(callee_text))

                new_cs = {
                    "callSiteId": f"cs_agent_{len(call_sites) + 1}",
                    "line": line,
                    "relativeLine": rel_line,
                    "column": col,
                    "endColumn": end_col,
                    "calleeText": callee_text or "indirect",
                    "expressionText": link.get("expressionText", callee_text),
                    "declaredSymbol": link.get("declaredSymbol", callee_text),
                    "dispatchKind": link.get("dispatchKind", "indirect"),
                    "targetSymbolIds": list(dict.fromkeys(to_targets)),
                    "edgeNote": link.get("edgeNote", ""),
                }
                call_sites.append(new_cs)
                call_sites.sort(key=lambda c: (c.get("line", 0), c.get("column", 0)))
                structure_modified = True

    if structure_modified or edge_notes:
        rebuild_tree_nodes(graph)

    return graph


def render_html(graph: dict[str, Any], output_html_path: Path, open_browser: bool = True) -> Path:
    if not TEMPLATE_PATH.exists():
        raise FileNotFoundError(f"Viewer template not found: {TEMPLATE_PATH}")

    template_str = TEMPLATE_PATH.read_text(encoding="utf-8")
    page_title = html.escape(graph.get("metadata", {}).get("title") or "Code Drill")

    # Escape '</' inside JSON so embedded </script> in source code can never break the HTML parser
    safe_json = json.dumps(graph, ensure_ascii=False, separators=(",", ":")).replace("</", "<\\/")

    rendered = template_str.replace("{{PAGE_TITLE}}", page_title).replace("{{GRAPH_JSON}}", safe_json)

    output_html_path.parent.mkdir(parents=True, exist_ok=True)
    output_html_path.write_text(rendered, encoding="utf-8")

    if open_browser:
        open_file_in_browser(output_html_path)

    return output_html_path


def open_file_in_browser(html_path: Path) -> None:
    resolved = html_path.resolve()
    try:
        if sys.platform == "win32":
            os.startfile(str(resolved))  # type: ignore[attr-defined]
            return
        elif sys.platform == "darwin":
            subprocess.Popen(["open", str(resolved)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            return
        else:
            subprocess.Popen(["xdg-open", str(resolved)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            return
    except Exception:
        webbrowser.open(resolved.as_uri())


def cmd_search(args: argparse.Namespace) -> int:
    lang = normalize_lang(args.lang, args.root)
    sub = ["search", "--root", args.root, "--query", args.query, "--kind", args.kind, "--limit", str(args.limit)]
    if args.output:
        sub.extend(["--output", args.output])

    if lang == "csharp":
        proc = run_csharp_analyzer(sub)
    elif lang == "typescript":
        proc = run_typescript_analyzer(sub)
    elif lang == "go":
        proc = run_go_analyzer(sub)
    elif lang == "rust":
        proc = run_rust_analyzer(sub)
    else:
        print(f"Static analyzer for '{lang}' is not yet bundled; use agent search + JSON schema.", file=sys.stderr)
        return 1

    if proc.stdout:
        print(proc.stdout, end="")
    if proc.stderr:
        print(proc.stderr, end="", file=sys.stderr)
    return proc.returncode


def cmd_extract(args: argparse.Namespace) -> int:
    lang = normalize_lang(args.lang, args.root, args.entry)
    sub = ["extract", "--root", args.root]
    for e in args.entry:
        sub.extend(["--entry", e])
    if args.title:
        sub.extend(["--title", args.title])
    if args.query:
        sub.extend(["--query", args.query])
    if args.output:
        sub.extend(["--output", args.output])

    if lang == "csharp":
        proc = run_csharp_analyzer(sub)
    elif lang == "typescript":
        proc = run_typescript_analyzer(sub)
    elif lang == "go":
        proc = run_go_analyzer(sub)
    elif lang == "rust":
        proc = run_rust_analyzer(sub)
    else:
        print(f"Static analyzer for '{lang}' is not yet bundled; construct JSON per references/graph-schema.md.", file=sys.stderr)
        return 1

    if proc.stdout:
        print(proc.stdout, end="")
    if proc.stderr:
        print(proc.stderr, end="", file=sys.stderr)
    return proc.returncode


def cmd_annotate(args: argparse.Namespace) -> int:
    graph_path = Path(args.input).resolve()
    overlay_path = Path(args.annotations).resolve()
    out_path = Path(args.output).resolve() if args.output else graph_path

    graph = json.loads(graph_path.read_text(encoding="utf-8"))
    overlay = json.loads(overlay_path.read_text(encoding="utf-8"))
    updated = apply_annotations(graph, overlay)

    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(json.dumps(updated, ensure_ascii=False, indent=2), encoding="utf-8")
    print(f"Annotated graph saved to {out_path}")
    return 0


def cmd_render(args: argparse.Namespace) -> int:
    graph_path = Path(args.input).resolve()
    graph = json.loads(graph_path.read_text(encoding="utf-8"))

    if args.annotations:
        overlay = json.loads(Path(args.annotations).resolve().read_text(encoding="utf-8"))
        graph = apply_annotations(graph, overlay)

    if args.output:
        out_html = Path(args.output).resolve()
    else:
        proj_root = Path(graph.get("metadata", {}).get("projectRoot") or Path.cwd()).resolve()
        title_slug = slugify(graph.get("metadata", {}).get("title") or graph_path.stem)
        timestamp = datetime.now(timezone.utc).astimezone().strftime("%Y%m%d-%H%M%S")
        out_html = proj_root / ".code-drill" / f"{title_slug}-{timestamp}.html"

    rendered_path = render_html(graph, out_html, open_browser=not args.no_open)
    print(f"Generated interactive HTML viewer: {rendered_path}")
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Code-Drill CLI for Coding Agents")
    subparsers = parser.add_subparsers(dest="command", required=True)

    p_search = subparsers.add_parser("search", help="Search classes, structs, traits, methods, and functions in project")
    p_search.add_argument("--root", default=".", help="Target repository, .sln/.csproj, tsconfig.json, go.mod, or Cargo.toml path")
    p_search.add_argument("--lang", default="auto", help="Source language: auto (default), csharp, typescript, go, or rust")
    p_search.add_argument("--query", "-q", default="*", help="Keyword to match type/method/function names")
    p_search.add_argument("--kind", default="all", choices=["all", "method", "class"], help="Symbol kind filter")
    p_search.add_argument("--limit", type=int, default=60, help="Maximum matches")
    p_search.add_argument("--output", "-o", help="Optional output JSON path")
    p_search.set_defaults(func=cmd_search)

    p_extract = subparsers.add_parser("extract", help="Extract flow graph JSON from entry symbol(s)")
    p_extract.add_argument("--root", default=".", help="Target repository, .sln/.csproj, tsconfig.json, go.mod, or Cargo.toml path")
    p_extract.add_argument("--lang", default="auto", help="Source language: auto (default), csharp, typescript, go, or rust")
    p_extract.add_argument("--entry", "-e", action="append", required=True, help="Entry Type.Method, Type::method, func, File:Line, or Type")
    p_extract.add_argument("--title", help="Display title for the flow diagram")
    p_extract.add_argument("--query", help="Original user request string")
    p_extract.add_argument("--output", "-o", required=True, help="Output graph JSON path")
    p_extract.set_defaults(func=cmd_extract)

    p_ann = subparsers.add_parser("annotate", help="Merge Korean summaries and indirect links into graph JSON")
    p_ann.add_argument("--input", "-i", required=True, help="Input graph JSON path")
    p_ann.add_argument("--annotations", "-a", required=True, help="Annotations overlay JSON path")
    p_ann.add_argument("--output", "-o", help="Output graph JSON path (defaults to in-place update)")
    p_ann.set_defaults(func=cmd_annotate)

    p_render = subparsers.add_parser("render", help="Render self-contained interactive HTML viewer")
    p_render.add_argument("--input", "-i", required=True, help="Input graph JSON path")
    p_render.add_argument("--annotations", "-a", help="Optional annotations overlay JSON path to apply before rendering")
    p_render.add_argument("--output", "-o", help="Output .html path (defaults to <projectRoot>/.code-drill/<title>.html)")
    p_render.add_argument("--no-open", action="store_true", help="Do not launch browser automatically")
    p_render.set_defaults(func=cmd_render)

    return parser


def main() -> int:
    ensure_utf8_stdio()
    parser = build_parser()
    args = parser.parse_args()
    return args.func(args)


if __name__ == "__main__":
    raise SystemExit(main())
