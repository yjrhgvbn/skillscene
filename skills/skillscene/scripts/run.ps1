<#
.SYNOPSIS
    SkillScene zero-install bootstrapper for Windows (PowerShell).
.DESCRIPTION
    Executes an already-installed skillscene.exe immediately, or downloads the verified
    official Windows release binary on first run (with automatic retry & GitHub mirror fallback)
    so skills.sh installs work out of the box.
#>
$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$Repo = 'yjrhgvbn/skillscene'
$Target = 'x86_64-pc-windows-msvc'
$DefaultFallbackMirrors = @('https://gh-proxy.com/', 'https://ghfast.top/', 'https://ghproxy.net/')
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

$RawMirror = $env:SKILLSCENE_GITHUB_MIRROR
$DisableMirror = $false
if (-not [string]::IsNullOrWhiteSpace($RawMirror) -and $RawMirror.Trim().ToLowerInvariant() -in @('off', 'none', 'direct')) {
    $DisableMirror = $true
    $RawMirror = ''
}

function Normalize-MirrorList {
    param([string]$Raw)
    $List = New-Object System.Collections.Generic.List[string]
    if ([string]::IsNullOrWhiteSpace($Raw)) { return $List }
    foreach ($Part in ($Raw -split ',')) {
        $Trimmed = $Part.Trim()
        if ([string]::IsNullOrWhiteSpace($Trimmed)) { continue }
        if ($Trimmed.StartsWith('https://') -or $Trimmed.StartsWith('http://')) {
            $Norm = $Trimmed.TrimEnd('/') + '/'
            if (-not $List.Contains($Norm)) { $List.Add($Norm) }
        }
    }
    return $List
}

function Apply-MirrorPrefix {
    param([string]$Candidate, [string]$Url)
    if ($Candidate -eq 'DIRECT') { return $Url }
    return "$Candidate$Url"
}

function Test-ValidTag {
    param([string]$Tag)
    return (-not [string]::IsNullOrWhiteSpace($Tag)) -and ($Tag -match '^v[0-9][^\s/?#<]*$')
}

function Test-ValidSha256 {
    param([string]$Hash)
    return (-not [string]::IsNullOrWhiteSpace($Hash)) -and ($Hash -match '^[0-9a-fA-F]{64}$')
}

function Invoke-DownloadWithRetry {
    param([string]$Uri, [string]$OutFile, [int]$TimeoutSec = 90, [int]$Attempts = 2)
    for ($i = 1; $i -le $Attempts; $i++) {
        try {
            Invoke-WebRequest -Uri $Uri -OutFile $OutFile -UseBasicParsing -TimeoutSec $TimeoutSec
            return $true
        } catch {
            if ($i -lt $Attempts) { Start-Sleep -Seconds 1 }
        }
    }
    return $false
}

function Resolve-TagFromRedirect {
    param([string]$Url)
    try {
        $Req = [System.Net.HttpWebRequest]::Create($Url)
        $Req.Method = 'HEAD'
        $Req.AllowAutoRedirect = $true
        $Req.Timeout = 15000
        $Req.UserAgent = 'skillscene-skill-bootstrap'
        $Resp = $Req.GetResponse()
        try {
            $FinalUri = $Resp.ResponseUri.AbsoluteUri
        } finally {
            $Resp.Close()
        }
        if ($FinalUri -match '/releases/tag/(v[0-9][^/?#]+)') {
            return $Matches[1]
        }
    } catch {
        return $null
    }
    return $null
}

function Parse-ExpectedSha256 {
    param([string]$ChecksumsPath, [string]$ArchiveName)
    foreach ($Line in (Get-Content -Path $ChecksumsPath -ErrorAction SilentlyContinue)) {
        $Parts = $Line.Trim() -split '\s+'
        if ($Parts.Length -ge 2 -and $Parts[1].TrimStart('*') -eq $ArchiveName) {
            $Candidate = $Parts[0].ToLowerInvariant()
            if (Test-ValidSha256 $Candidate) { return $Candidate }
        }
    }
    return $null
}

$UserMirrors = if ($DisableMirror) { New-Object System.Collections.Generic.List[string] } else { Normalize-MirrorList $RawMirror }
$Candidates = New-Object System.Collections.Generic.List[string]
if ($DisableMirror) {
    $Candidates.Add('DIRECT')
} elseif ($UserMirrors.Count -gt 0) {
    foreach ($m in $UserMirrors) { $Candidates.Add($m) }
    $Candidates.Add('DIRECT')
} else {
    $Candidates.Add('DIRECT')
    foreach ($m in $DefaultFallbackMirrors) { $Candidates.Add($m) }
}

$Version = $env:SKILLSCENE_VERSION
if ([string]::IsNullOrWhiteSpace($Version)) {
    $Tag = $null
    foreach ($Cand in $Candidates) {
        if ($Cand -eq 'DIRECT') {
            try {
                $ReleaseApi = "https://api.github.com/repos/$Repo/releases/latest"
                $Release = Invoke-RestMethod -Uri $ReleaseApi -TimeoutSec 15 -Headers @{ 'Accept' = 'application/vnd.github+json'; 'User-Agent' = 'skillscene-skill-bootstrap' }
                if (Test-ValidTag $Release.tag_name) {
                    $Tag = $Release.tag_name
                    break
                }
            } catch {}
            $RedirTag = Resolve-TagFromRedirect "https://github.com/$Repo/releases/latest"
            if (Test-ValidTag $RedirTag) {
                $Tag = $RedirTag
                break
            }
        } else {
            $LatestUrl = Apply-MirrorPrefix $Cand "https://github.com/$Repo/releases/latest"
            $RedirTag = Resolve-TagFromRedirect $LatestUrl
            if (Test-ValidTag $RedirTag) {
                $Tag = $RedirTag
                break
            }
        }
    }
    if (-not (Test-ValidTag $Tag)) {
        throw "Failed to resolve latest release tag from https://github.com/$Repo/releases. Try setting SKILLSCENE_GITHUB_MIRROR=https://gh-proxy.com/."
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
    $DirectChecksumsPath = Join-Path $TempDir 'checksums-direct.txt'
    $ExtractDir = Join-Path $TempDir 'extract'

    [Console]::Error.WriteLine("First run: bootstrapping SkillScene $Tag ($Target) to $BinPath...")

    $DirectExpectedHash = $null
    if ($UserMirrors.Count -eq 0) {
        if (Invoke-DownloadWithRetry -Uri "$BaseUrl/checksums.txt" -OutFile $DirectChecksumsPath -TimeoutSec 15 -Attempts 1) {
            $DirectExpectedHash = Parse-ExpectedSha256 -ChecksumsPath $DirectChecksumsPath -ArchiveName $Archive
        }
    }

    $DownloadOk = $false
    foreach ($Cand in $Candidates) {
        $ArchiveUri = Apply-MirrorPrefix $Cand "$BaseUrl/$Archive"
        $ChecksumsUri = Apply-MirrorPrefix $Cand "$BaseUrl/checksums.txt"
        if ($Cand -ne 'DIRECT') {
            [Console]::Error.WriteLine("  Trying mirror $Cand...")
        }

        if (Test-Path $ArchivePath) { Remove-Item -Path $ArchivePath -Force -ErrorAction SilentlyContinue }
        if (Test-Path $ChecksumsPath) { Remove-Item -Path $ChecksumsPath -Force -ErrorAction SilentlyContinue }

        if (-not (Invoke-DownloadWithRetry -Uri $ArchiveUri -OutFile $ArchivePath -TimeoutSec 90 -Attempts 2)) {
            continue
        }

        $ExpectedHash = $DirectExpectedHash
        if ([string]::IsNullOrWhiteSpace($ExpectedHash)) {
            if (-not (Invoke-DownloadWithRetry -Uri $ChecksumsUri -OutFile $ChecksumsPath -TimeoutSec 20 -Attempts 2)) {
                continue
            }
            $ExpectedHash = Parse-ExpectedSha256 -ChecksumsPath $ChecksumsPath -ArchiveName $Archive
            if ([string]::IsNullOrWhiteSpace($ExpectedHash)) {
                continue
            }
        }

        $ActualHash = (Get-FileHash -Path $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($ActualHash -ne $ExpectedHash) {
            [Console]::Error.WriteLine("  SHA-256 mismatch from $Cand, trying next source...")
            continue
        }

        $DownloadOk = $true
        break
    }

    if (-not $DownloadOk) {
        throw "Failed to download and verify $Archive from all candidate sources. Try setting SKILLSCENE_GITHUB_MIRROR=https://gh-proxy.com/."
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
