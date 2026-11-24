#!/usr/bin/env bash
set -euo pipefail

TARGET="${1:-all}"
REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SKILL_SOURCE="${REPO_ROOT}/skills/code-drill"

echo "Building CodeDrill C# Roslyn Analyzer..."
dotnet build "${SKILL_SOURCE}/scripts/analyzers/csharp/CodeDrill.CSharpAnalyzer.csproj" -c Release --nologo -v quiet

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
