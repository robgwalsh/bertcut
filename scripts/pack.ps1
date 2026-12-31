# Builds the Velopack installer locally. Prereqs: the Rust toolchain (rustup reads
# rust-toolchain.toml) and `dotnet tool install -g vpk --version 1.2.161`.
# Output lands in Releases\ (Setup.exe, full/delta packages, portable zip).
# Running it again with a higher version against the same Releases\ dir produces a delta, which
# is how the delta path gets exercised without publishing anything.
param([Parameter(Mandatory)][string]$Version)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent

function Step([scriptblock] $Block) {
    & $Block
    if ($LASTEXITCODE) { exit 1 }
}

# Before the tests, not just before the publish: the ffmpeg-dependent tests skip silently when it
# is absent. A no-op once tools\ffmpeg\.version is there.
Step { & "$root\tools\fetch-ffmpeg.ps1" }

Push-Location $root
try {
    # What CI runs, in the same order. Release, so the tests share their artifacts with the build.
    Step { cargo fmt --all --check }
    Step { cargo clippy --workspace --all-targets --locked -- -D warnings }
    Step { cargo test --workspace --release --locked }
    Step { & "$root\scripts\publish.ps1" -Version $Version }

    Step {
        vpk pack --packId BertCut --packVersion $Version --packDir "$root\publish" `
            --mainExe BertCut.exe --packTitle BertCut --packAuthors 'Rob Walsh' `
            --icon "$root\src\crates\bertcut\app.ico" --outputDir "$root\Releases"
    }
}
finally { Pop-Location }
