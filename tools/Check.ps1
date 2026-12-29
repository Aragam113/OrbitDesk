[CmdletBinding()]
param([string]$CacheRoot,[switch]$SkipQuest,[switch]$Shaders,[switch]$Media,[string]$OpenVrHeader)
$ErrorActionPreference='Stop'
. "$PSScriptRoot\Environment.ps1"
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    Initialize-OrbitEnvironment -CacheRoot $CacheRoot -Android:(!$SkipQuest)
    Invoke-OrbitTool cargo @('fmt','--all','--','--check')
    Invoke-OrbitTool cargo @('clippy','--workspace','--all-targets','--locked','--','-D','warnings')
    Invoke-OrbitTool cargo @('test','--workspace','--lib','--bins','--locked')
    # These click tests change a process-wide UI preference. Run each in its
    # own test binary, separate from the default English layout checks.
    Invoke-OrbitTool cargo @('test','--locked','-p','orbit-host','-p','orbit-quest','--lib','--bins','language_toggle','--','--ignored','--test-threads=1')
    if (!$SkipQuest) {
        Invoke-OrbitTool cargo @('clippy','--locked','-p','orbit-cast','--lib','--target','aarch64-linux-android','--','-D','warnings')
        Invoke-OrbitTool cargo @('clippy','--locked','-p','orbit-quest','--target','aarch64-linux-android','--','-D','warnings')
    }
    if ($Shaders) {
        Invoke-OrbitTool python @('tools/check_shaders.py','--driver','gles_angle')
        Invoke-OrbitTool cargo @('test','--locked','-p','orbit-quest','--lib','gpu_tests::stereo','--','--ignored','--nocapture')
    }
    if ($Media) {
        Invoke-OrbitTool cargo @('test','--locked','--release','-p','orbit-host','--bins','server::tests::full_size_video','--','--ignored','--nocapture')
    }
    if ($OpenVrHeader) { & "$PSScriptRoot\Check-OpenVR.ps1" -Header $OpenVrHeader }
} finally {Pop-Location}
