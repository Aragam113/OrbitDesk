[CmdletBinding()]
param([string]$OutDir='dist',[string]$CacheRoot,[switch]$Offline)
$ErrorActionPreference='Stop'
. "$PSScriptRoot\Environment.ps1"
$root=Split-Path -Parent $PSScriptRoot
$dist=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir)
Push-Location $root
try {
    Initialize-OrbitEnvironment -CacheRoot $CacheRoot
    $argsCargo=@('build','--release','--locked','-p','orbit-driver','--target','x86_64-pc-windows-msvc')
    if ($Offline) {$argsCargo+='--offline'}
    Invoke-OrbitTool cargo $argsCargo
    $dll=Join-Path $env:CARGO_TARGET_DIR 'x86_64-pc-windows-msvc\release\driver_orbitdesk.dll'
    $dest=Join-Path $dist 'orbitdesk'
    $bin=Join-Path $dest 'bin\win64'
    $settings=Join-Path $dest 'resources\settings'
    New-Item -Path $bin,$settings -ItemType Directory -Force | Out-Null
    $file=Join-Path $bin 'driver_orbitdesk.dll'
    if (!(Test-Path -LiteralPath $file) -or (Get-FileHash -LiteralPath $dll).Hash -ne (Get-FileHash -LiteralPath $file).Hash) {
        Copy-Item -LiteralPath $dll -Destination $file -Force
    }
    Copy-Item -LiteralPath 'crates\driver\package\driver.vrdrivermanifest' -Destination $dest -Force
    Copy-Item -LiteralPath 'crates\driver\package\resources\settings\default.vrsettings' -Destination $settings -Force
    Copy-Item -LiteralPath 'crates\driver\sdk\OPENVR-LICENSE.txt' -Destination $dest -Force
    $inputDir=Join-Path $dest 'resources\input'
    New-Item -Path $inputDir -ItemType Directory -Force|Out-Null
    foreach($name in 'hand_profile.json','hand_remap.json','hand_maestro.json','hand_dashboard.json','hand_legacy.json'){
        $src=Join-Path 'crates\driver\package\resources\input' $name
        $null=Get-Content -LiteralPath $src -Raw | ConvertFrom-Json
        Copy-Item -LiteralPath $src -Destination $inputDir -Force
    }
    Write-Output "Ready: $file"
} finally {Pop-Location}
