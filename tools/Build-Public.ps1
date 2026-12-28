# Windows release build. This command never contacts GitHub or installs the app.
[CmdletBinding()]
param(
    [string]$CacheRoot,
    [string]$SigningKey,
    [string]$OutDir='dist',
    [string]$BuildTools='35.0.0',
    [switch]$Offline
)
$ErrorActionPreference='Stop'
. "$PSScriptRoot\Environment.ps1"
$oldFlags=$env:CARGO_ENCODED_RUSTFLAGS
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    Initialize-OrbitEnvironment -CacheRoot $CacheRoot -Android
    $flags=@()
    if($oldFlags){$flags+=($oldFlags -split [char]31)}
    elseif ($env:RUSTFLAGS) {$flags+=($env:RUSTFLAGS -split '\s+' | Where-Object {$_})}
    # Longest matching prefix last. Use Cargo's argument separator so a
    # space in the profile or repo name never becomes a second argument.
    $redactions=@(
        @($env:USERPROFILE,'/home/build'),
        @($CacheRoot,'/build'),
        @($env:CARGO_HOME,'/cargo'),
        @($env:RUSTUP_HOME,'/rustup'),
        @($env:ANDROID_NDK_HOME,'/ndk'),
        @($PWD.Path,'/orbitdesk'),
        @($env:CARGO_TARGET_DIR,'/target')
    )
    foreach($pair in $redactions) {
        if(!$pair[0]){continue}
        $path=[IO.Path]::GetFullPath($pair[0]).TrimEnd('\','/')
        if($path.Length -lt 4){continue}
        foreach($variant in @($path,$path.Replace('\','/')) | Select-Object -Unique){
            $flags+="--remap-path-prefix=$variant=$($pair[1])"
        }
    }
    $options=@{CacheRoot=$CacheRoot;Offline=$Offline;OutDir=$OutDir}
    # Encoded flags override target-specific flags. Preserve the NDK
    # linker target and 16 KiB page alignment explicitly.
    $env:CARGO_ENCODED_RUSTFLAGS=($flags+@('-C','link-arg=--target=aarch64-linux-android29','-C','link-arg=-Wl,-z,max-page-size=16384')) -join [char]31
    & "$PSScriptRoot\Build.ps1" @options -Platform Quest -SigningKey $SigningKey -BuildTools $BuildTools
    $apk=Join-Path $OutDir 'OrbitDesk-Quest.apk'
    $expected=(Get-FileHash -LiteralPath $apk -Algorithm SHA256).Hash
    $env:CARGO_ENCODED_RUSTFLAGS=$flags -join [char]31
    & "$PSScriptRoot\Build.ps1" @options -Platform Launcher -QuestHash $expected
    & "$PSScriptRoot\Build-Driver.ps1" @options
    Write-Output "Launcher bound to signed APK SHA256 $expected"
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS=$oldFlags
    Pop-Location
}
