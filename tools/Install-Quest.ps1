[CmdletBinding(SupportsShouldProcess=$true)]
param(
    [string]$Apk,
    [switch]$Cast,
    [string]$AndroidSdk,
    [string]$BuildTools='35.0.0',
    [switch]$Launch
)
# USB only. No uninstall, downgrade, remote ADB, root or permission grants.
$ErrorActionPreference='Stop'
$package='local.orbitdesk.quest'
if(!$Apk){$Apk=Join-Path $PSScriptRoot '..\dist\OrbitDesk-Quest.apk'}
if (!$AndroidSdk) { $AndroidSdk=$env:ANDROID_HOME }
if (!$AndroidSdk) { $AndroidSdk=Join-Path $env:LOCALAPPDATA 'Android\Sdk' }
$adb=Join-Path $AndroidSdk 'platform-tools\adb.exe'
$aapt=Join-Path $AndroidSdk "build-tools\$BuildTools\aapt2.exe"
$sign=Join-Path $AndroidSdk "build-tools\$BuildTools\apksigner.bat"
foreach ($path in @($adb,$aapt,$sign,$Apk)) {
    if (!(Test-Path -LiteralPath $path -PathType Leaf)){throw "Not found: $path"}
}
$Apk=(Resolve-Path -LiteralPath $Apk).Path
& $sign verify $Apk
if ($LASTEXITCODE) {throw 'APK signature verification failed'}
$info=& $aapt dump badging $Apk
if ($LASTEXITCODE -or !($info -match "native-code: 'arm64-v8a'")){throw 'Wrong Android ABI'}
$identity=$info | Where-Object {$_ -like 'package:*'} | Select-Object -First 1
if ($identity -notmatch "^package: name='$([Regex]::Escape($package))' versionCode='([0-9]+)'"){throw "Expected $package"}
$version=[int]$Matches[1]
if (!($info -match "^launchable-activity: name='local\.orbitdesk\.cast\.Panel'")){throw 'Use the unified OrbitDesk APK'}
$serial=(& $adb -d get-serialno | Out-String).Trim()
if ($LASTEXITCODE -or $serial -notmatch '^[A-Za-z0-9_-]+$') {
    throw 'Connect a single Quest by USB and allow debugging in the headset.'
}
function Invoke-OrbitAdb {
    param([string[]]$Arguments)
    & $adb -s $serial @Arguments
    if ($LASTEXITCODE) {throw 'ADB failed. Check USB and debugging authorization. Existing app was not removed.'}
}
$model=(Invoke-OrbitAdb @('shell','getprop','ro.product.model') | Out-String).Trim()
$abi=(Invoke-OrbitAdb @('shell','getprop','ro.product.cpu.abilist') | Out-String).Trim()
$api=(Invoke-OrbitAdb @('shell','getprop','ro.build.version.sdk') | Out-String).Trim()
if ($model -notmatch '(?i)\bQuest\b' -or ($abi -split ',') -notcontains 'arm64-v8a' -or [int]$api -lt 29) {
    throw "Unsupported device: $model (Android API $api, $abi)"
}
Write-Output "$model / Android API $api / OrbitDesk build $version"
if ($PSCmdlet.ShouldProcess($model,"Install or update $package using ADB over USB")) {
    $out=Invoke-OrbitAdb @('install','-r',$Apk)
    if (!($out -match '^Success')) {throw 'No success response from Package Manager'}
    $check=Invoke-OrbitAdb @('shell','dumpsys','package',$package)
    if (!($check -match "\bversionCode=$version\b")){throw 'Package version mismatch'}
    Write-Output 'Installed and verified.'
    if ($Launch) {
        $launchArgs=@('shell','am','start','-a','android.intent.action.MAIN','-c','android.intent.category.LAUNCHER','-n','local.orbitdesk.quest/local.orbitdesk.cast.Panel')
        if ($Cast) {$launchArgs+=@('--ez','showCast','true')}
        Invoke-OrbitAdb $launchArgs
    }
}
