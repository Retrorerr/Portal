# Run after install_portal_debug.ps1 and before creating an Arch workspace.
# Only the base image and unreleased package are local. Pacman uses Arch
# mirrors for any other modules selected in setup.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateNotNullOrEmpty()][string]$DeviceId,
    [string]$Directory = (Join-Path (Split-Path -Parent $PSScriptRoot) 'target/arch-base')
)
$ErrorActionPreference = 'Stop'

function Invoke-PreviewAdb {
    $result = & adb -s $DeviceId @args
    if ($LASTEXITCODE -ne 0) { throw "ADB failed while staging Portal Debug files." }
    $result
}

$files = @{
    'portal-arch-arm64-2026.12.20.base2.tar.zst' = '0078cb54c42f571ac238e3f29f803b0ad753e8abcde7f912622e789d319bb1db'
    'caelestia-hypr-2.6.0-1-aarch64.pkg.tar.zst' = '86071bb4ce9f186429861d4022d8149ad75c5100d92eefbcbba27436b751e219'
    'portal-preview.db' = 'faeb035b596291212d3127ca513f2399315d05f03bbe0968f4952d7c9cc4bb5c'
}
foreach ($name in $files.Keys) {
    if ((Get-FileHash -LiteralPath (Join-Path $Directory $name) -Algorithm SHA256).Hash -ne $files[$name]) {
        throw "Unexpected contents in $name"
    }
}
$dest = 'files/runtime-images'
Invoke-PreviewAdb shell "run-as app.polarbear mkdir -p $dest"
foreach ($name in $files.Keys) {
    $tmp = '/data/local/tmp/portal-' + [guid]::NewGuid().ToString('N')
    try {
        Invoke-PreviewAdb push (Join-Path $Directory $name) $tmp
        Invoke-PreviewAdb shell "run-as app.polarbear cp $tmp $dest/$name.part"
        $hash = Invoke-PreviewAdb shell "run-as app.polarbear sha256sum $dest/$name.part"
        if (($hash -split ' ')[0] -ne $files[$name]) { throw "Transfer failed for $name" }
        Invoke-PreviewAdb shell "run-as app.polarbear mv $dest/$name.part $dest/$name"
    } finally {
        Invoke-PreviewAdb shell "rm -f $tmp"
    }
}
Write-Host 'Verified the Arch base and native Caelestia package in Portal Debug.'
