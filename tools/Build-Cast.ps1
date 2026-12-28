[CmdletBinding()]
param(
    [ValidateSet('Both','Host','Quest')][string]$Platform='Quest',
    [string]$CacheRoot,
    [string]$OutDir='dist',
    [string]$BuildTools='35.0.0',
    [string]$SigningKey,
    [switch]$Emulator,
    [switch]$Offline
)
$ErrorActionPreference='Stop'
# Compatibility entry point. Cast is built into OrbitDesk-Quest.apk.
& "$PSScriptRoot\Build.ps1" -Platform $Platform -CacheRoot $CacheRoot -OutDir $OutDir -BuildTools $BuildTools -SigningKey $SigningKey -Emulator:$Emulator -Offline:$Offline
