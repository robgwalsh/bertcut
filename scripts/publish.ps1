# Builds BertCut.exe in release and stages publish\: the executable with ffmpeg\ beside it, which is
# the first place the app looks for its decoder. The workflows, pack.ps1 and install.ps1 -Build all
# stage through here, so what CI packs and what a local install copies are the same directory.
#
# No file carries a version. The one given here is baked into the executable by its build script
# (BERTCUT_VERSION) and is what the title bar shows; pass vpk the same string.
param(
    [Parameter(Mandatory)][string]$Version,
    [string]$Out
)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
if (-not $Out) { $Out = Join-Path $root 'publish' }

# A no-op once tools\ffmpeg\.version is there.
& "$root\tools\fetch-ffmpeg.ps1"
if ($LASTEXITCODE) { exit 1 }

$env:BERTCUT_VERSION = $Version
try {
    cargo build --release --locked -p bertcut --manifest-path "$root\Cargo.toml"
    if ($LASTEXITCODE) { exit 1 }
}
finally { Remove-Item Env:BERTCUT_VERSION }

# Staged from nothing each time: vpk packs the whole directory, so a file left by an earlier build
# would ship. Only the ffmpeg files that changed are rewritten, which keeps install.ps1 -Watch quiet.
New-Item -ItemType Directory -Force "$Out\ffmpeg" | Out-Null
Get-ChildItem $Out -Force | Where-Object Name -ne 'ffmpeg' | Remove-Item -Recurse -Force
Copy-Item "$root\target\release\BertCut.exe" $Out

# ffplay is the one thing in the build that nothing here runs, and it is 18 MB.
$wanted = @(Get-ChildItem "$root\tools\ffmpeg" -File -Force | Where-Object Name -ne 'ffplay.exe')
Get-ChildItem "$Out\ffmpeg" -Force | Where-Object { $_.Name -notin $wanted.Name } | Remove-Item -Recurse -Force
foreach ($file in $wanted) {
    $staged = Join-Path "$Out\ffmpeg" $file.Name
    if (-not (Test-Path $staged) -or (Get-Item $staged -Force).Length -ne $file.Length -or
        (Get-Item $staged -Force).LastWriteTimeUtc -ne $file.LastWriteTimeUtc) {
        Copy-Item $file.FullName $staged -Force
    }
}

# The one failure this script exists to catch, and one that produces no error of its own: a package
# that installs cleanly and cannot decode a frame.
if (-not (Test-Path "$Out\ffmpeg\ffmpeg.exe")) {
    Write-Error "$Out\ffmpeg\ffmpeg.exe is missing - the package would have no decoder in it."
    exit 1
}
Write-Host "Staged BertCut $Version in $Out"
