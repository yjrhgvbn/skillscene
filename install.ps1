<#
.SYNOPSIS
    SkillScene zero-compile installer for Windows (x86_64).
.DESCRIPTION
    Downloads the prebuilt Windows x86_64 archive and checksums.txt from GitHub Releases,
    verifies SHA-256, and runs `skillscene.exe bridge install --with-meta-skill --promote-meta-skill`.
.EXAMPLE
    irm https://raw.githubusercontent.com/yjrhgvbn/skillscene/main/install.ps1 | iex
#>
param(
    [string]$Version = $env:SKILLSCENE_VERSION,
    [switch]$NoMetaSkill
)

$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$Repo = 'yjrhgvbn/skillscene'
$Target = 'x86_64-pc-windows-msvc'

if ($env:SKILLSCENE_NO_META_SKILL -in @('1', 'true', 'TRUE', 'yes')) {
    $NoMetaSkill = $true
}

if ([string]::IsNullOrWhiteSpace($Version)) {
    $ReleaseApi = "https://api.github.com/repos/$Repo/releases/latest"
    Write-Host "Resolving latest SkillScene release from $Repo..."
    $Release = Invoke-RestMethod -Uri $ReleaseApi -Headers @{ 'Accept' = 'application/vnd.github+json'; 'User-Agent' = 'skillscene-installer' }
    $Tag = $Release.tag_name
    if ([string]::IsNullOrWhiteSpace($Tag)) {
        throw "Failed to resolve latest release tag from $ReleaseApi"
    }
} else {
    $Trimmed = $Version.Trim()
    if ($Trimmed.StartsWith('v')) {
        $Tag = $Trimmed
    } else {
        $Tag = "v$Trimmed"
    }
}

$Archive = "skillscene-$Tag-$Target.zip"
$BaseUrl = "https://github.com/$Repo/releases/download/$Tag"
$TempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("skillscene-install-" + [Guid]::NewGuid().ToString('N'))

New-Item -ItemType Directory -Path $TempDir -Force | Out-Null

try {
    $ArchivePath = Join-Path $TempDir $Archive
    $ChecksumsPath = Join-Path $TempDir 'checksums.txt'
    $ExtractDir = Join-Path $TempDir 'extract'

    Write-Host "Installing SkillScene $Tag ($Target)..."
    Write-Host "  Downloading $Archive..."
    Invoke-WebRequest -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath -UseBasicParsing
    Invoke-WebRequest -Uri "$BaseUrl/checksums.txt" -OutFile $ChecksumsPath -UseBasicParsing

    $ExpectedHash = $null
    foreach ($Line in (Get-Content -Path $ChecksumsPath)) {
        $TrimLine = $Line.Trim()
        if ([string]::IsNullOrWhiteSpace($TrimLine)) { continue }
        $Parts = $TrimLine -split '\s+'
        if ($Parts.Length -ge 2) {
            $FileName = $Parts[1].TrimStart('*')
            if ($FileName -eq $Archive) {
                $ExpectedHash = $Parts[0].ToLowerInvariant()
                break
            }
        }
    }

    if ([string]::IsNullOrWhiteSpace($ExpectedHash)) {
        throw "Checksum entry for '$Archive' not found in checksums.txt."
    }

    $ActualHash = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($ActualHash -ne $ExpectedHash) {
        throw "SHA-256 mismatch for $Archive! Expected: $ExpectedHash, Actual: $ActualHash"
    }
    Write-Host "  SHA-256 verified ($ActualHash)."

    Expand-Archive -Path $ArchivePath -DestinationPath $ExtractDir -Force
    $ExtractedExe = Join-Path $ExtractDir 'skillscene.exe'
    if (-not (Test-Path -Path $ExtractedExe -PathType Leaf)) {
        throw "Archive did not contain expected 'skillscene.exe'."
    }

    if ($NoMetaSkill) {
        Write-Host "  Installing CLI bridge (-NoMetaSkill)..."
        & $ExtractedExe bridge install
    } else {
        Write-Host "  Installing CLI bridge and bundled manage-skillscene Meta-Skill..."
        & $ExtractedExe bridge install --with-meta-skill --promote-meta-skill
    }

    if ($LASTEXITCODE -ne 0) {
        throw "skillscene bridge install exited with code $LASTEXITCODE"
    }

    $InstallHome = if (-not [string]::IsNullOrWhiteSpace($env:SKILLSCENE_HOME)) {
        $env:SKILLSCENE_HOME
    } else {
        Join-Path $HOME '.skillscene'
    }
    $BinDir = Join-Path $InstallHome 'bin'
    $InstalledExe = Join-Path $BinDir 'skillscene.exe'

    Write-Host ""
    Write-Host "SkillScene $Tag installed successfully!"
    Write-Host "  Binary: $InstalledExe"

    $UserPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    $PathEntries = if ($UserPath) { $UserPath -split ';' | ForEach-Object { $_.Trim().TrimEnd('\') } } else { @() }
    $NormalizedBin = $BinDir.TrimEnd('\')

    if ($PathEntries -notcontains $NormalizedBin) {
        Write-Host ""
        Write-Host "Note: '$BinDir' is not yet in your User PATH."
        Write-Host "Run the following command once to add it permanently (then reopen PowerShell):"
        Write-Host ""
        Write-Host "  [Environment]::SetEnvironmentVariable('Path', [Environment]::GetEnvironmentVariable('Path', 'User') + ';$BinDir', 'User')"
        Write-Host ""
        Write-Host "Or launch the local Web UI right now:"
        Write-Host "  & `"$InstalledExe`" ui"
    } else {
        Write-Host ""
        Write-Host "Next steps:"
        Write-Host "  skillscene ui          # Launch the local Web UI (http://127.0.0.1:17320)"
        Write-Host "  skillscene status      # Inspect current skills and tool budgets"
    }
} finally {
    if (Test-Path -Path $TempDir) {
        Remove-Item -Path $TempDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
