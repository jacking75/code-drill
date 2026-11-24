param(
    [ValidateSet("all", "antigravity", "claude", "codex", "workspace")]
    [string]$Target = "all",

    [string]$WorkspacePath = "",

    [switch]$CopyInsteadOfLink
)

$ErrorActionPreference = "Stop"
$RepoRoot = Split-Path -Parent $MyInvocation.MyCommand.Path
$SkillSource = Join-Path $RepoRoot "skills\code-drill"

if (-not (Test-Path $SkillSource)) {
    throw "Skill source folder not found: $SkillSource"
}

function Install-SkillToDir([string]$DestParent, [string]$Label) {
    if (-not (Test-Path $DestParent)) {
        New-Item -ItemType Directory -Path $DestParent -Force | Out-Null
    }
    $DestSkill = Join-Path $DestParent "code-drill"
    if (Test-Path $DestSkill) {
        Remove-Item -Path $DestSkill -Recurse -Force
    }

    if ($CopyInsteadOfLink) {
        Copy-Item -Path $SkillSource -Destination $DestSkill -Recurse -Force
        Write-Host "[OK] Copied code-drill skill to $Label -> $DestSkill" -ForegroundColor Green
    } else {
        New-Item -ItemType Junction -Path $DestSkill -Target $SkillSource | Out-Null
        Write-Host "[OK] Linked (Junction) code-drill skill to $Label -> $DestSkill" -ForegroundColor Green
    }
}

# Pre-build C# analyzer once so first invocation is instant
Write-Host "Building CodeDrill C# Roslyn Analyzer..." -ForegroundColor Cyan
$Csproj = Join-Path $SkillSource "scripts\analyzers\csharp\CodeDrill.CSharpAnalyzer.csproj"
dotnet build $Csproj -c Release --nologo -v quiet
if ($LASTEXITCODE -ne 0) {
    throw "Failed to build CodeDrill.CSharpAnalyzer.csproj"
}

$UserHome = $env:USERPROFILE

if ($Target -in @("all", "antigravity")) {
    Install-SkillToDir (Join-Path $UserHome ".gemini\config\skills") "Antigravity Global"
}

if ($Target -in @("all", "claude")) {
    Install-SkillToDir (Join-Path $UserHome ".claude\skills") "Claude Code Global"
}

if ($Target -in @("all", "codex")) {
    Install-SkillToDir (Join-Path $UserHome ".codex\skills") "Codex CLI Global"
}

if ($Target -eq "workspace") {
    if ([string]::IsNullOrWhiteSpace($WorkspacePath)) {
        throw "Please specify -WorkspacePath <path> when using -Target workspace."
    }
    Install-SkillToDir (Join-Path $WorkspacePath ".agents\skills") "Workspace (.agents/skills)"
}

Write-Host "`ncode-drill 설치가 완료되었습니다!" -ForegroundColor Cyan
