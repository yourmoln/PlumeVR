[CmdletBinding()]
param([switch]$Regenerate)

$ErrorActionPreference = 'Stop'
$work = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../../..'))
$source = Join-Path $work 'ALVR'
$scratch = Join-Path $work 'profile-dev'
$pinned = 'a9f6542fa507a841f40ab4f3fcb531427cd02550'
$head = git --no-optional-locks -C $source rev-parse HEAD
if ($LASTEXITCODE -ne 0 -or $head -cne $pinned) {
    throw "Expected ALVR v20.14.1 at commit $pinned"
}
git --no-optional-locks -C $source diff --quiet --ignore-submodules=none HEAD -- Cargo.toml Cargo.lock alvr/session alvr/common alvr/system_info alvr/events alvr/filesystem alvr/packets alvr/server_io alvr/server_core/src/bitrate.rs openvr
if ($LASTEXITCODE -ne 0 -or !(Test-Path -LiteralPath (Join-Path $source 'openvr/headers/openvr_driver.h'))) {
    throw 'Expected unmodified ALVR sources and the pinned OpenVR submodule'
}

# Keep the upstream lockfile, all reference sources and the production dependency
# graph untouched. Cargo prunes the copied lockfile to the verifier dependencies.
New-Item -ItemType Directory -Force -Path $scratch | Out-Null
$manifest = Join-Path $scratch 'Cargo.toml'
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'official.toml') -Destination $manifest
Copy-Item -LiteralPath (Join-Path $source 'Cargo.lock') -Destination (Join-Path $scratch 'Cargo.lock')
$options = @('run', '--manifest-path', $manifest, '--offline', '--release',
             '--target-dir', (Join-Path $scratch 'target'), '--jobs', '2')
$writeArgs = @()
if ($Regenerate) { $writeArgs = @('--', '--write') }
cargo @options --bin snapshot @writeArgs
if ($LASTEXITCODE -ne 0) { throw 'ALVR release snapshot check failed' }
cargo @options --locked --features verify --bin verify
if ($LASTEXITCODE -ne 0) { throw 'ALVR compatibility checks failed' }
