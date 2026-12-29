[CmdletBinding()]
param(
    [ValidateSet('Both','Host','Quest','Launcher')][string]$Platform='Both',
    [string]$CacheRoot,
    [string]$OutDir='dist',
    [string]$BuildTools='35.0.0',
    [string]$SigningKey,
    [string]$QuestHash,
    [switch]$Emulator,
    [switch]$Offline
)
# Intentionally does not run the program, install anything, edit firewall rules,
# start Steam or connect to a headset.
$ErrorActionPreference='Stop'
. "$PSScriptRoot\Environment.ps1"
. "$PSScriptRoot\Sign-Local.ps1"
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    Initialize-OrbitEnvironment -CacheRoot $CacheRoot -Android:($Platform -in @('Both','Quest'))
    $dist=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir)
    New-Item -ItemType Directory -Force -Path $dist | Out-Null
    $cargoArgs=@('build','--release','--locked')
    if ($Offline) {$cargoArgs+='--offline'}
    function Build-OrbitHost([string]$ApkHash='') {
        $oldSha=$env:ORBIT_QUEST_SHA256
        try {
            # Host-only builds do not trust a stale APK left in dist.
            $env:ORBIT_QUEST_SHA256=$ApkHash
            Invoke-OrbitTool cargo ($cargoArgs + @('-p','orbit-host','--target','x86_64-pc-windows-msvc'))
            $exe=Join-Path $env:CARGO_TARGET_DIR 'x86_64-pc-windows-msvc\release\orbit-host.exe'
            Copy-Item -LiteralPath $exe -Destination (Join-Path $dist 'OrbitDesk.exe') -Force
            if ($Platform -ne 'Launcher') {& "$PSScriptRoot\Build-Driver.ps1" -OutDir $dist -CacheRoot $CacheRoot -Offline:$Offline}
            Write-Output "Ready: $dist\OrbitDesk.exe"
        } finally { $env:ORBIT_QUEST_SHA256=$oldSha }
    }
    if ($Emulator -and $Platform -ne 'Quest') {throw 'Use -Platform Quest for emulator builds'}
    if ($Platform -eq 'Host') {Build-OrbitHost;return}
    if ($Platform -eq 'Launcher') {
        if ($QuestHash -notmatch '^[0-9a-fA-F]{64}$' -or
            (Get-FileHash -LiteralPath (Join-Path $dist 'OrbitDesk-Quest.apk') -Algorithm SHA256).Hash -ne $QuestHash) {
            throw 'Pass -QuestHash with the trusted SHA256 of the unified APK, or use -Platform Both.'
        }
        Build-OrbitHost -ApkHash $QuestHash.ToUpperInvariant()
        return
    }
    $sdk=Join-Path $env:ANDROID_HOME "build-tools\$BuildTools"
    $androidJar=Join-Path $env:ANDROID_HOME 'platforms\android-35\android.jar'
    $aapt=Join-Path $sdk 'aapt2.exe'
    $align=Join-Path $sdk 'zipalign.exe'
    $sign=Join-Path $sdk 'apksigner.bat'
    $readelf=Join-Path $env:ANDROID_NDK_HOME 'toolchains\llvm\prebuilt\windows-x86_64\bin\llvm-readelf.exe'
    foreach ($t in @($androidJar,$aapt,$align,$sign,$readelf)) {
        if (!(Test-Path -LiteralPath $t -PathType Leaf)) { throw "Missing $t" }
    }
    $d8=Join-Path $sdk 'd8.bat'
    $ndkBin=Join-Path $env:ANDROID_NDK_HOME 'toolchains\llvm\prebuilt\windows-x86_64\bin'
    $abi='arm64-v8a'; $target='aarch64-linux-android'; $name='OrbitDesk-Quest.apk'
    if($Emulator){
        $abi='x86_64'; $target='x86_64-linux-android'; $name='OrbitDesk-Quest-emulator.apk'
        $env:CC_x86_64_linux_android=Join-Path $ndkBin 'x86_64-linux-android29-clang.cmd'
        $env:AR_x86_64_linux_android=Join-Path $ndkBin 'llvm-ar.exe'
        $env:CARGO_TARGET_X86_64_LINUX_ANDROID_LINKER=Join-Path $ndkBin 'clang.exe'
        $env:CARGO_TARGET_X86_64_LINUX_ANDROID_RUSTFLAGS='-C link-arg=--target=x86_64-linux-android29 -C link-arg=-Wl,-z,max-page-size=16384'
    }
    $stage=Join-Path $env:CARGO_TARGET_DIR 'pack-quest'
    New-Item -ItemType Directory -Force -Path $stage | Out-Null
    $version='1.1.63'
    $file="openxr_loader_for_android-$version.aar"
    $aar=Join-Path $stage $file
    if (!(Test-Path -LiteralPath $aar)) {
        if ($Offline) {throw "Offline: missing $aar"}
        $uri="https://repo.maven.apache.org/maven2/org/khronos/openxr/openxr_loader_for_android/$version/$file"
        Invoke-WebRequest -UseBasicParsing -Uri $uri -OutFile $aar
    }
    $expected='622419D2F6741C3443A3BEB4779AF0764318EDD01830DE967F24C741EBCDED73'
    if ((Get-FileHash -LiteralPath $aar -Algorithm SHA256).Hash -ne $expected) {throw "Unrecognized Khronos AAR: $aar"}
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $reader=[IO.Compression.ZipFile]::OpenRead($aar)
    $stage=Join-Path $env:CARGO_TARGET_DIR ('pack-unified\'+[Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Force -Path $stage | Out-Null
    $loader=Join-Path $stage 'libopenxr_loader.so'
    try {
        $entry=$reader.GetEntry("jni/$abi/libopenxr_loader.so")
        if (!$entry) {throw "Missing OpenXR loader for $abi"}
        [IO.Compression.ZipFileExtensions]::ExtractToFile($entry,$loader,$true)
    } finally { $reader.Dispose() }
    Invoke-OrbitTool cargo ($cargoArgs + @('-p','orbit-quest','-p','orbit-cast','--lib','--target',$target))
    $app=Join-Path $env:CARGO_TARGET_DIR "$target\release\liborbit_quest.so"
    $cast=Join-Path $env:CARGO_TARGET_DIR "$target\release\liborbit_cast.so"
    $exports=& $readelf --dyn-syms --wide $app
    if ($LASTEXITCODE -ne 0 -or !($exports -match '\bANativeActivity_onCreate\b')) {throw 'Missing NativeActivity entry point'}
    $exports=& $readelf --dyn-syms --wide $cast
    if ($LASTEXITCODE -or @($exports -match '\bJava_local_orbitdesk_cast_Bridge_').Count -ne 11 -or !($exports -match '\bJava_local_orbitdesk_cast_Bridge_language\b')) {throw 'Missing Cast JNI functions'}
    $classes=Join-Path $stage 'classes'
    $dex=Join-Path $stage 'dex'
    New-Item -ItemType Directory -Force -Path $classes,$dex|Out-Null
    $sources=@(Get-ChildItem -LiteralPath 'android\src','android\cast\src' -Filter '*.java' -File |ForEach-Object {$_.FullName})
    Invoke-OrbitTool 'javac.exe' (@('-encoding','UTF-8','--release','8','-classpath',$androidJar,'-d',$classes)+$sources)
    $jar=Join-Path $stage 'orbitdesk.jar'
    Invoke-OrbitTool 'jar.exe' @('cf',$jar,'-C',$classes,'.')
    Invoke-OrbitTool $d8 @('--release','--min-api','29','--lib',$androidJar,'--output',$dex,$jar)
    $res=Join-Path $stage 'resources.zip'
    $package=Join-Path $stage 'resources.apk'
    $unsigned=Join-Path $stage 'aligned.apk'
    Invoke-OrbitTool $aapt @('compile','--dir','android/res','-o',$res)
    Invoke-OrbitTool $aapt @('link','-o',$package,'-I',$androidJar,'--manifest','android/AndroidManifest.xml',$res)
    $apk=[IO.Compression.ZipFile]::Open($package,[IO.Compression.ZipArchiveMode]::Update)
    try {
        [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($apk,(Join-Path $dex 'classes.dex'),'classes.dex') | Out-Null
        # A standalone APK must carry the same notices as the Windows bundle.
        foreach ($notice in 'LICENSE','docs\THIRD-PARTY.txt') {
            $source=(Resolve-Path -LiteralPath $notice).Path
            $entry='assets/licenses/'+[IO.Path]::GetFileName($source)
            [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($apk,$source,$entry,[IO.Compression.CompressionLevel]::Optimal) | Out-Null
        }
        foreach ($native in @($app,$cast,$loader)) {
            $libPath="lib/$abi/"+[IO.Path]::GetFileName($native)
            [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($apk,$native,$libPath,[IO.Compression.CompressionLevel]::Optimal) | Out-Null
        }
    } finally { $apk.Dispose() }
    Invoke-OrbitTool $align @('-P','16','-f','4',$package,$unsigned)
    $signed=Join-Path $stage $name
    Invoke-OrbitSigning $SigningKey $sign $unsigned $signed
    Invoke-OrbitTool $sign @('verify','--verbose',$signed)
    Invoke-OrbitTool $align @('-c','-P','16','4',$signed)
    $meta=& $aapt dump badging $signed
    if ($LASTEXITCODE -or !($meta -match "^package: name='local\.orbitdesk\.quest'") -or
        !($meta -match "native-code: '$abi'") -or @($meta -match "^launchable-activity:").Count -ne 1 -or
        !($meta -match "^launchable-activity: name='local\.orbitdesk\.cast\.Panel'")) {throw 'Wrong package, ABI or launcher'}
    $tree=& $aapt dump xmltree $signed --file AndroidManifest.xml
    if ($LASTEXITCODE -or @($tree -match 'android.intent.category.LAUNCHER').Count -ne 1 -or
        @($tree -match 'android:process.*":cast"').Count -ne 2 -or
        !($tree -match 'local.orbitdesk.cast.CastService') -or !($tree -match '\.Immersive') -or
        !($tree -match 'com.oculus.intent.category.VR_HOME_LAUNCHER') -or
        !($tree -match 'com.oculus.intent.category.OVERLAY_LAUNCHER')) {throw 'Invalid hybrid application manifest'}
    Copy-Item -LiteralPath $signed -Destination (Join-Path $dist $name) -Force
    Write-Output "Ready: $dist\$name"
    if ($Platform -eq 'Both') {
        Build-OrbitHost -ApkHash (Get-FileHash -LiteralPath $signed -Algorithm SHA256).Hash
    }
} finally {Pop-Location}
