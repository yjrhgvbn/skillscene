<#
.SYNOPSIS
    SkillScene zero-install bootstrapper for Windows (PowerShell).
.DESCRIPTION
    Executes an already-installed skillscene.exe immediately, or downloads the verified
    official Windows release binary on first run so skills.sh installs work out of the box.
#>
$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$Repo = 'yjrhgvbn/skillscene'
$Target = 'x86_64-pc-windows-msvc'
$InstallHome = if (-not [string]::IsNullOrWhiteSpace($env:SKILLSCENE_HOME)) {
    $env:SKILLSCENE_HOME
} else {
    Join-Path $HOME '.skillscene'
}
$BinPath = Join-Path (Join-Path $InstallHome 'bin') 'skillscene.exe'

# Fast path: use local installed binary if available
if (Test-Path -Path $BinPath -PathType Leaf) {
    & $BinPath @args
    exit $LASTEXITCODE
}
$Cmd = Get-Command 'skillscene' -ErrorAction SilentlyContinue
if ($Cmd) {
    & $Cmd.Source @args
    exit $LASTEXITCODE
}

$Version = $env:SKILLSCENE_VERSION
if ([string]::IsNullOrWhiteSpace($Version)) {
    $ReleaseApi = "https://api.github.com/repos/$Repo/releases/latest"
    $Release = Invoke-RestMethod -Uri $ReleaseApi -Headers @{ 'Accept' = 'application/vnd.github+json'; 'User-Agent' = 'skillscene-skill-bootstrap' }
    $Tag = $Release.tag_name
    if ([string]::IsNullOrWhiteSpace($Tag)) {
        throw "Failed to resolve latest release tag from $ReleaseApi"
    }
} else {
    $Trimmed = $Version.Trim()
    $Tag = if ($Trimmed.StartsWith('v')) { $Trimmed } else { "v$Trimmed" }
}

$Archive = "skillscene-$Tag-$Target.zip"
$BaseUrl = "https://github.com/$Repo/releases/download/$Tag"
$TempDir = Join-Path ([System.IO.Path]::GetTempPath()) ("skillscene-bootstrap-" + [Guid]::NewGuid().ToString('N'))

New-Item -ItemType Directory -Path $TempDir -Force | Out-Null
try {
    $ArchivePath = Join-Path $TempDir $Archive
    $ChecksumsPath = Join-Path $TempDir 'checksums.txt'
    $ExtractDir = Join-Path $TempDir 'extract'

    [Console]::Error.WriteLine("First run: bootstrapping SkillScene $Tag ($Target) to $BinPath...")
    Invoke-WebRequest -Uri "$BaseUrl/$Archive" -OutFile $ArchivePath -UseBasicParsing
    Invoke-WebRequest -Uri "$BaseUrl/checksums.txt" -OutFile $ChecksumsPath -UseBasicParsing

    $ExpectedHash = $null
    foreach ($Line in (Get-Content -Path $ChecksumsPath)) {
        $Parts = $Line.Trim() -split '\s+'
        if ($Parts.Length -ge 2 -and $Parts[1].TrimStart('*') -eq $Archive) {
            $ExpectedHash = $Parts[0].ToLowerInvariant()
            break
        }
    }
    if ([string]::IsNullOrWhiteSpace($ExpectedHash)) {
        throw "Checksum entry for '$Archive' not found in checksums.txt."
    }

    $ActualHash = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($ActualHash -ne $ExpectedHash) {
        throw "SHA-256 mismatch for $Archive!"
    }

    Expand-Archive -Path $ArchivePath -DestinationPath $ExtractDir -Force
    $ExtractedExe = Join-Path $ExtractDir 'skillscene.exe'
    if (-not (Test-Path -Path $ExtractedExe -PathType Leaf)) {
        throw "Archive did not contain 'skillscene.exe'."
    }

    & $ExtractedExe init --no-skill --no-sync *> $null
    if ($LASTEXITCODE -ne 0) {
        & $ExtractedExe bridge install *> $null
    }
} finally {
    if (Test-Path -Path $TempDir) {
        Remove-Item -Path $TempDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}

& $BinPath @args
exit $LASTEXITCODE
