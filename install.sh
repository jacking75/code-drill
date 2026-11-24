#!/usr/bin/env bash
set -euo pipefail

TARGET="${1:-all}"
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SKILL_SOURCE="${REPO_ROOT}/skills/code-drill"

if command -v dotnet >/dev/null 2>&1; then
  echo "Building CodeDrill C# Roslyn Analyzer..."
  dotnet build "${SKILL_SOURCE}/scripts/analyzers/csharp/CodeDrill.CSharpAnalyzer.csproj" -c Release --nologo -v quiet
else
  echo "[Skip] dotnet SDK not found; C# analyzer will build when dotnet is installed."
fi

if command -v npm >/dev/null 2>&1; then
  echo "Installing CodeDrill TypeScript Analyzer dependencies..."
  npm install --prefix "${SKILL_SOURCE}/scripts/analyzers/typescript" --no-audit --no-fund --silent
else
  echo "[Skip] npm not found; TypeScript analyzer dependencies will install when Node.js is available."
fi

if command -v go >/dev/null 2>&1; then
  echo "Building CodeDrill Go Static Analyzer..."
  (cd "${SKILL_SOURCE}/scripts/analyzers/golang" && mkdir -p bin && go build -o "bin/codedrill-go-analyzer" .)
else
  echo "[Skip] go toolchain not found; Go analyzer will build when Go is installed."
fi

if command -v cargo >/dev/null 2>&1; then
  echo "Building CodeDrill Rust Static Analyzer..."
  cargo build --release --manifest-path "${SKILL_SOURCE}/scripts/analyzers/rust/Cargo.toml" --quiet
else
  echo "[Skip] cargo toolchain not found; Rust analyzer will build when Rust is installed."
fi

install_skill() {
  local dest_parent="$1"
  local label="$2"
  mkdir -p "${dest_parent}"
  rm -rf "${dest_parent}/code-drill"
  ln -s "${SKILL_SOURCE}" "${dest_parent}/code-drill"
  echo "[OK] Linked code-drill skill to ${label} -> ${dest_parent}/code-drill"
}

if [[ "${TARGET}" == "all" || "${TARGET}" == "antigravity" ]]; then
  install_skill "${HOME}/.gemini/config/skills" "Antigravity Global"
fi

if [[ "${TARGET}" == "all" || "${TARGET}" == "claude" ]]; then
  install_skill "${HOME}/.claude/skills" "Claude Code Global"
fi

if [[ "${TARGET}" == "all" || "${TARGET}" == "codex" ]]; then
  install_skill "${HOME}/.codex/skills" "Codex CLI Global"
fi

echo "code-drill 설치가 완료되었습니다!"
