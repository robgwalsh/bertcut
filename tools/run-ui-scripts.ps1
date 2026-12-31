# Runs every tools\ui\*.bcs through the harness and says which failed. The harness has no window, so
# nothing appears on screen and nothing takes the keyboard; a run is silent too.
#
# Not part of CI: several scripts assert on real-clock playback, which a loaded runner can miss.
# Run it before a release and after any change to the interface.
param(
    [string]$Script,                 # one script's name (smoke, zoom, ...) instead of all of them
    [switch]$NoBuild
)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent

if (-not $NoBuild) {
    cargo build -p bc-harness --manifest-path "$root\Cargo.toml"
    if ($LASTEXITCODE) { exit 1 }
}
$harness = "$root\target\debug\bertcut-harness.exe"

$scripts = @(Get-ChildItem "$root\tools\ui" -Filter '*.bcs' | Sort-Object Name)
if ($Script) { $scripts = @($scripts | Where-Object BaseName -eq $Script) }
if (-not $scripts) { Write-Error "No script named '$Script' in tools\ui."; exit 64 }

$failed = @()
foreach ($s in $scripts) {
    $output = & $harness --script $s.FullName 2>&1
    $code = $LASTEXITCODE
    '{0,-16} {1}' -f $s.BaseName, $(if ($code) { "FAILED ($code)" } else { 'ok' })
    if ($code) {
        $failed += $s.BaseName
        $output | Where-Object { $_ -notmatch '^(OK|SHOT|STATE|#) ' } | ForEach-Object { "    $_" }
    }
}

if ($failed) { Write-Host "`n$($failed.Count) of $($scripts.Count) failed: $($failed -join ', ')"; exit 1 }
Write-Host "`nAll $($scripts.Count) passed."
