# Checks that repacks still on disk decode exactly, without installing and without timing: for
# each repack folder, its codecs are prepared from its setup.exe (as `arc-unpack install` does,
# into the same cache), then `arc-unpack test` decodes every FreeArc archive in the folder, one at
# a time, and checks every file's CRC (FitGirl's CRC-32; archives that unarc.dll decodes are
# checked by unarc.dll itself). Nothing is written but the codec cache. No administrator rights:
# an archive whose codecs need them is skipped and the codecs are named.
#
#   .\bench\golden.ps1 'D:\Downloads\Game A [FitGirl Repack]','D:\Downloads\Game B [FitGirl Repack]'
#   .\bench\golden.ps1 ... -Exe target\release\arc-unpack.exe -Only 'fg-0[1-3]'
#
# Which check when:
#   bench\golden.ps1                 after changing how archives decode (stages, LZMA, 4x4, the
#                                    splitters, the codec and unarc hosts): every file of every
#                                    archive, in minutes, on the repacks still downloaded. It does
#                                    not run the install script, so it misses what that changes
#                                    (post-processing, files from setup.exe, where files go).
#   compare.ps1 -SkipOriginal        after changing the install path, and before a release: a full
#                                    install (administrator), every installed file's MD5 compared
#                                    with the manifest of the original installer's install (below).
#   compare.ps1                      a repack with no manifest yet: runs the original installer
#                                    too, records its manifest, and times both.
#   arc-unpack test <archives> -c    one archive with a codecs.toml at hand (what this script runs).
#   cargo test ... unarc -- --ignored  synthetic archives against FitGirl's unarc.dll, no downloads
#                                    (README: Build).
#
# A failed archive is checked against the repack's MD5 list, which tells a damaged download from
# a decoding problem. Codec programs that come in one of the repack's own archives (install
# extracts those into the codec cache first) are there only after one install of that repack.
# Exit code: 0 when every archive was checked and passed; 1 when any failed; 2 when none failed
# but some were skipped or nothing was checked (run it elevated to check those).
param(
    [Parameter(Mandatory = $true, Position = 0)][string[]]$Repacks,
    # Default: ..\dist\arc-unpack.exe.
    [string]$Exe,
    # Where `arc-unpack install` keeps prepared codecs (its --cache-dir).
    [string]$CacheDir = (Join-Path $env:LOCALAPPDATA 'arc-unpack'),
    # compare.ps1's manifests of the original installers' installs. Default: results\manifests.
    [string]$Manifests,
    # Only archives whose file name matches this regex.
    [string]$Only,
    # Blocks decoded at once (arc-unpack test --jobs; its default when 0).
    [int]$Jobs = 0
)
$ErrorActionPreference = 'Continue'
# (The defaults that need the script's folder are set here: run as `powershell -File`, Windows
# PowerShell 5.1 leaves $PSScriptRoot empty in this script's param defaults.)
if (-not $Exe) { $Exe = Join-Path $PSScriptRoot '..\dist\arc-unpack.exe' }
if (-not $Manifests) { $Manifests = Join-Path $PSScriptRoot 'results\manifests' }
$Exe = (Resolve-Path $Exe).Path
$elevated = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
Write-Host "arc-unpack: $Exe ($((& $Exe --version) -replace '^arc-unpack\s+', ''))$(if (-not $elevated) { ', not elevated' })"

function Test-FreeArc($path) {
    try {
        $f = [IO.File]::OpenRead($path)
        try { $b = New-Object byte[] 4; ($f.Read($b, 0, 4) -eq 4) -and $b[0] -eq 0x41 -and $b[1] -eq 0x72 -and $b[2] -eq 0x43 -and $b[3] -eq 1 } finally { $f.Close() }
    } catch { $false }
}

# The repack's installer: setup.exe, or (older repacks) setup-multi6.exe and the like.
function Get-SetupExe($repack) {
    $plain = Join-Path $repack 'setup.exe'
    if (Test-Path -LiteralPath $plain) { return $plain }
    $other = Get-ChildItem -LiteralPath $repack -Filter 'setup*.exe' -File | Sort-Object Name | Select-Object -First 1
    if ($other) { $other.FullName }
}

# The codecs.toml `install` prepares from this setup.exe (install.rs prepare_codecs: keyed by the
# first 12 hex digits of the installer's SHA-1), prepared by a dry run of the arc-unpack being
# tested. Every time, even when the cache has it: on a prepared cache, install still applies
# memlimit's make_safe again and rewrites codecs.toml from arc.ini, and testing the cached toml as
# it is would test what an older arc-unpack made of arc.ini (the user's cache had tomls from
# 2026-11-24, before d142f42, 891047d and e118544 changed the conversion). Cheap once prepared.
function Get-Codecs($repack, $setup) {
    $key = (Get-FileHash -Algorithm SHA1 -LiteralPath $setup).Hash.ToLower().Substring(0, 12)
    $root = Join-Path $CacheDir "codecs\$key"
    $toml = Join-Path $root 'codecs.toml'
    # (The target is only used for the free-space check: nothing is created there.)
    $target = Join-Path ([IO.Path]::GetTempPath()) 'arc-unpack-golden-target'
    $out = @(& $Exe install $repack $target --no-script --dry-run --no-elevate --cache-dir $CacheDir 2>&1 | ForEach-Object { "$_" })
    # A dry run that stops at the free-space check (the whole game against the temp drive) has
    # prepared the codecs already: without the install script, they come first. Any other
    # failure may have stopped before them, so a toml still there may be an old one.
    $prepared = $LASTEXITCODE -eq 0 -or @($out -match 'not enough space on the target drive').Count -gt 0
    if (-not $prepared -or -not (Test-Path -LiteralPath (Join-Path $root '.ready')) -or -not (Test-Path -LiteralPath $toml)) {
        return @{ error = "couldn't prepare its codecs: $(($out | Where-Object { $_ -match '\S' } | Select-Object -Last 3) -join ' | ')" }
    }
    @{ toml = $toml; root = $root }
}

# name -> MD5, from the repack's MD5 list (a .md5 file in the folder or in a subfolder).
function Read-Md5List($repack) {
    $list = @(Get-ChildItem -LiteralPath $repack -Filter '*.md5' -File -Recurse -Depth 1 -ErrorAction SilentlyContinue) | Select-Object -First 1
    $m = @{}
    if ($list) {
        foreach ($l in Get-Content -LiteralPath $list.FullName) {
            if ($l -match '^\s*([0-9a-fA-F]{32})\s+\*?(.+?)\s*$') { $m[(Split-Path $Matches[2] -Leaf).ToLower()] = $Matches[1].ToLower() }
        }
    }
    $m
}

$passed = 0; $failed = 0; $skipped = 0
foreach ($repack in $Repacks) {
    $repack = (Resolve-Path -LiteralPath $repack).Path
    $folder = Split-Path $repack -Leaf
    Write-Host "`n$folder"
    $setup = Get-SetupExe $repack
    if (-not $setup) { Write-Host '  no installer (setup.exe): skipped'; $skipped++; continue }
    $codecs = Get-Codecs $repack $setup
    if ($codecs.error) { Write-Host "  $($codecs.error)"; $failed++; continue }
    Write-Host "  codecs: $($codecs.root)"
    $md5 = $null
    $archives = @(Get-ChildItem -LiteralPath $repack -File | Where-Object { (-not $Only -or $_.Name -match $Only) -and (Test-FreeArc $_.FullName) } | Sort-Object Name)
    if ($archives.Count -eq 0) { Write-Host '  no FreeArc archives'; continue }
    $width = ($archives | ForEach-Object { $_.Name.Length } | Measure-Object -Maximum).Maximum
    foreach ($a in $archives) {
        $testArgs = @('test', $a.FullName, '-c', $codecs.toml)
        if ($Jobs -gt 0) { $testArgs += @('--jobs', $Jobs) }
        $out = @(& $Exe @testArgs 2>&1 | ForEach-Object { "$_" })
        $code = $LASTEXITCODE
        $summary = $out | Where-Object { $_ -match '^\d+ files CRC OK' } | Select-Object -Last 1
        # (Its time is left out: this isn't a benchmark.)
        if ($summary) { $summary = $summary -replace ' in \d+s \([^)]*\)$', '' }
        $admin = $out | Where-Object { $_ -match 'need administrator rights[^:]*:\s*(.+?)\. Run arc-unpack' } | Select-Object -First 1
        $label = $a.Name.PadRight($width)
        if ($code -eq 0 -and $summary -notmatch 'not CRC-checked') {
            Write-Host "  $label  ok       $summary"; $passed++
        } elseif ($code -eq 0) {
            Write-Host "  $label  UNCHECKED  $summary"; $failed++
        } elseif ($admin -and -not $elevated) {
            $null = $admin -match 'need administrator rights[^:]*:\s*(.+?)\. Run arc-unpack'
            Write-Host "  $label  skipped  its codecs need administrator rights: $($Matches[1])"; $skipped++
        } else {
            Write-Host "  $label  FAILED   (exit $code)"; $failed++
            foreach ($l in $out | Where-Object { $_ -match '\S' } | Select-Object -Last 12) { Write-Host "      $l" }
            if ($null -eq $md5) { $md5 = Read-Md5List $repack }
            $want = $md5[$a.Name.ToLower()]
            if ($want) {
                $got = (Get-FileHash -Algorithm MD5 -LiteralPath $a.FullName).Hash.ToLower()
                if ($got -eq $want) { Write-Host '      the archive matches the repack''s MD5 list: a decoding problem' }
                else { Write-Host '      the archive does NOT match the repack''s MD5 list: the download is damaged' }
            }
        }
    }
    $safe = ($folder -replace '[^\w\-]+', '_').Trim('_')
    $manifest = Join-Path $Manifests "$safe.original.tsv"
    if (Test-Path -LiteralPath $manifest) {
        $n = @([IO.File]::ReadAllLines($manifest)).Count
        Write-Host "  manifest of the original installer's install: $manifest ($n files); compare.ps1 -SkipOriginal checks a full install against it"
    } else {
        Write-Host "  no manifest of the original installer's install in $Manifests (compare.ps1 without -SkipOriginal records one)"
    }
}
Write-Host "`n$passed archives ok, $failed failed, $skipped skipped"
# (Explicitly: otherwise the script's exit code is the last arc-unpack's.) A skipped archive
# wasn't checked, so a run with skips isn't a pass: most FitGirl repacks use cls-srep.dll, which
# needs administrator rights, and a non-elevated run then checks nothing (Hades, 2026-11-29: 9
# of 9 skipped).
if ($failed -gt 0) { exit 1 }
if ($passed -eq 0) { Write-Host 'nothing was checked'; exit 2 }
if ($skipped -gt 0) { Write-Host "not all checked: $skipped skipped"; exit 2 }
exit 0
