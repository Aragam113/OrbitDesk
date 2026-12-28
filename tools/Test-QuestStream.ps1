# Run in a new PowerShell process. Transfers only a generated stereo texture.
# No camera, microphone, desktop capture, pairing state, games or SteamVR.
[CmdletBinding()]
param(
    [string]$CacheRoot,
    [ValidateSet('hevc','avc')][string]$Codec='hevc',
    [ValidateRange(20,300)][int]$Mbps=240,
    [ValidateRange(1,8)][int]$Blocks=6,
    [switch]$Fixed,
    [switch]$InterruptDecoder
)
$ErrorActionPreference='Stop'
. "$PSScriptRoot\Environment.ps1"
function Invoke-StreamLabQuest {
    & $adb -s $serial @args
    if($LASTEXITCODE){throw "Quest ADB failed ($LASTEXITCODE)"}
}
function Test-StreamLabIdle {
    if((Get-Process vrserver -ErrorAction SilentlyContinue) -or
       (Invoke-StreamLabQuest shell dumpsys media_projection | Select-String 'local\.orbitdesk') -or
       (Invoke-StreamLabQuest shell dumpsys activity services local.orbitdesk.quest | Select-String 'isForeground=true') -or
       (Invoke-StreamLabQuest shell dumpsys activity activities | Select-String 'topResumedActivity=.+local\.orbitdesk\.quest')){
        throw 'Close SteamVR and the active OrbitDesk session before this test.'
    }
}
if($Codec -eq 'hevc' -and $Mbps -gt 240){throw 'Maximum HEVC rate is 240 Mbps'}
Push-Location (Split-Path -Parent $PSScriptRoot)
$created=$false
try {
    Initialize-OrbitEnvironment -CacheRoot $CacheRoot -Android
    $adb=Join-Path $env:ANDROID_HOME 'platform-tools\adb.exe'
    $serial=(& $adb -d get-serialno | Out-String).Trim()
    if($LASTEXITCODE -or $serial -notmatch '^[A-Za-z0-9_-]+$'){throw 'Connect exactly one authorized Quest over USB.'}
    if((Invoke-StreamLabQuest shell getprop ro.product.model | Out-String) -notmatch '\bQuest\b'){throw 'Expected Quest'}
    Test-StreamLabIdle
    Invoke-OrbitTool cargo @('build','--locked','--release','--target','aarch64-linux-android','-p','orbit-quest','--example','stream_lab','--features','stream-lab')
    $arm=Join-Path $env:CARGO_TARGET_DIR 'aarch64-linux-android\release\examples\stream_lab'
    $artifacts=& cargo test --locked --release -p orbit-host --bin orbit-host --no-run --message-format=json
    if($LASTEXITCODE){throw 'Building Rust test failed'}
    $bin=@($artifacts | ForEach-Object {$_ | ConvertFrom-Json} |
        Where-Object {$_.reason -eq 'compiler-artifact' -and $_.target.name -eq 'orbit-host' -and $_.profile.test -and $_.executable} |
        Select-Object -ExpandProperty executable)
    if($bin.Count -ne 1 -or !(Test-Path -LiteralPath $arm) -or !(Test-Path -LiteralPath $bin[0])){throw 'Missing lab targets'}
    Test-StreamLabIdle
    $status=Invoke-StreamLabQuest shell ip -4 -o addr show dev wlan0 |Out-String
    if($status -notmatch 'inet\s+([0-9.]+)/(\d+)'){throw 'No Quest Wi-Fi address'}
    $ip=$matches[1]
    $bits=[int]$matches[2]
    if($ip -notmatch '^(192\.168\.|10\.|172\.(1[6-9]|2\d|3[0-1])\.)' -or $bits -lt 8){throw 'Expected a private IPv4 LAN'}
    $q=[ipaddress]::Parse($ip).GetAddressBytes()
    $pc=@(Get-NetIPAddress -AddressFamily IPv4 -AddressState Preferred | Where-Object {
        $p=([ipaddress]::Parse($_.IPAddress)).GetAddressBytes()
        $same=$_.PrefixLength -eq $bits
        for($i=0;$same -and $i -lt $bits;$i++){
            $same=(($p[$i -shr 3] -bxor $q[$i -shr 3]) -band (128 -shr ($i%8))) -eq 0
        }
        $same
    })
    if($pc.Count -ne 1){throw 'Expected a single matching LAN interface'}
    $nonce=[guid]::NewGuid().ToString('N')
    $remote="/data/local/tmp/orbitdesk-$nonce"
    $folder=Join-Path $env:TEMP "orbitdesk-$nonce"
    [void](New-Item -ItemType Directory -Path $folder)
    Invoke-StreamLabQuest shell mkdir -m 700 $remote
    $created=$true
    Invoke-StreamLabQuest push $arm "$remote/stream_lab"
    Invoke-StreamLabQuest shell chmod 700 "$remote/stream_lab"
    $params=@('-s',$serial,'shell')
    if($InterruptDecoder){$params+='ORBIT_LAB_RESET=1'}
    $params+=@("$remote/stream_lab",$ip,$pc[0].IPAddress)
    $reader=Start-Process -FilePath $adb -ArgumentList $params -WindowStyle Hidden -PassThru -RedirectStandardOutput "$folder\usb.log" -RedirectStandardError "$folder\quest.err"
    $env:ORBIT_LAB_DER=$null
    for($i=0;$i -lt 100 -and !$reader.HasExited;$i++){
        $line=Get-Content -LiteralPath "$folder\usb.log" | Where-Object {$_ -like 'READY *'} | Select-Object -First 1
        if($line -match '^READY (\d+) ([0-9a-f]{200,4096})$'){
            $env:ORBIT_LAB_PORT=$matches[1]
            $env:ORBIT_LAB_DER=$matches[2]
            break
        }
        Start-Sleep -Milliseconds 80
    }
    if(!$env:ORBIT_LAB_DER){throw "Quest lab startup failed. See $folder\quest.err"}
    $env:ORBIT_LAB_PEER=$ip
    $env:ORBIT_LAB_LIVE=$Codec.ToLowerInvariant()
    $env:ORBIT_LAB_MBPS=[string]$Mbps
    $env:ORBIT_LAB_LOOPS=[string]$Blocks
    $env:ORBIT_LAB_FIXED=if($Fixed){'1'}else{$null}
    $params=@('--exact','pcvr::stress::quest_link','--ignored','--nocapture','--test-threads=1')
    $hostJob=Start-Process -FilePath $bin[0] -ArgumentList $params -WindowStyle Hidden -PassThru -Wait -RedirectStandardOutput "$folder\host.log" -RedirectStandardError "$folder\host.err"
    [void]$reader.WaitForExit(5500)
    Get-Content -LiteralPath "$folder\host.log"
    Write-Output "Logs in $folder"
    if($hostJob.ExitCode -or !$reader.HasExited -or $reader.ExitCode -or !(Select-String -Quiet -Pattern '^QUEST submitted=' -LiteralPath "$folder\host.log")){
        Get-Content -LiteralPath "$folder\host.err","$folder\quest.err" -Tail 10
        throw 'Stream lab failed'
    }
    if($InterruptDecoder -and !(Select-String -Quiet -Pattern 'restarts=1 ' -LiteralPath "$folder\host.log")){throw 'Expected one decoder restart'}
} finally {
    if($created -and $remote -match '^/data/local/tmp/orbitdesk-[a-f0-9]{32}$'){
        & $adb -s $serial shell rm -f "$remote/stream_lab"
        & $adb -s $serial shell rmdir $remote
    }
    $env:ORBIT_LAB_DER=$null
    $env:ORBIT_LAB_PEER=$null
    Pop-Location
}
