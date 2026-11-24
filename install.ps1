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

# Pre-build C# analyzer if dotnet SDK is installed
if (Get-Command dotnet -ErrorAction SilentlyContinue) {
    Write-Host "Building CodeDrill C# Roslyn Analyzer..." -ForegroundColor Cyan
    $Csproj = Join-Path $SkillSource "scripts\analyzers\csharp\CodeDrill.CSharpAnalyzer.csproj"
    dotnet build $Csproj -c Release --nologo -v quiet
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to build CodeDrill.CSharpAnalyzer.csproj"
    }
} else {
    Write-Host "[Skip] dotnet SDK not found; C# analyzer will build when dotnet is installed." -ForegroundColor Yellow
}

# Pre-install TypeScript analyzer dependencies if npm is installed
if (Get-Command npm -ErrorAction SilentlyContinue) {
    Write-Host "Installing CodeDrill TypeScript Analyzer dependencies..." -ForegroundColor Cyan
    $TsAnalyzerDir = Join-Path $SkillSource "scripts\analyzers\typescript"
    npm install --prefix $TsAnalyzerDir --no-audit --no-fund --silent
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to install TypeScript analyzer dependencies"
    }
} else {
    Write-Host "[Skip] npm not found; TypeScript analyzer dependencies will install when Node.js is available." -ForegroundColor Yellow
}

# Pre-build Go analyzer native binary if Go toolchain is installed
if (Get-Command go -ErrorAction SilentlyContinue) {
    Write-Host "Building CodeDrill Go Static Analyzer..." -ForegroundColor Cyan
    $GoAnalyzerDir = Join-Path $SkillSource "scripts\analyzers\golang"
    $GoOutBin = Join-Path $GoAnalyzerDir "bin\codedrill-go-analyzer.exe"
    Push-Location $GoAnalyzerDir
    try {
        go build -o $GoOutBin .
        if ($LASTEXITCODE -ne 0) {
            throw "Failed to build CodeDrill Go analyzer"
        }
    } finally {
        Pop-Location
    }
} else {
    Write-Host "[Skip] go toolchain not found; Go analyzer will build when Go is installed." -ForegroundColor Yellow
}

# Pre-build Rust analyzer release binary if Cargo toolchain is installed
if (Get-Command cargo -ErrorAction SilentlyContinue) {
    Write-Host "Building CodeDrill Rust Static Analyzer..." -ForegroundColor Cyan
    $RustManifest = Join-Path $SkillSource "scripts\analyzers\rust\Cargo.toml"
    cargo build --release --manifest-path $RustManifest --quiet
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to build CodeDrill Rust analyzer"
    }
} else {
    Write-Host "[Skip] cargo toolchain not found; Rust analyzer will build when Rust is installed." -ForegroundColor Yellow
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
