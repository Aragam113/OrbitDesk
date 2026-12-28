# Read-only counts from OrbitDesk's own ODV7 driver status. No OpenXR or
# SteamVR initialization, network, headset access, raw poses or disk writes.
[CmdletBinding()]
param([ValidateRange(1,120)][int]$Seconds=20)
$ErrorActionPreference='Stop'
$reader=$null
$view=$null
try {
    try {
        $reader=[System.IO.MemoryMappedFiles.MemoryMappedFile]::OpenExisting(
            'Local\OrbitDesk.OpenVR.7',[System.IO.MemoryMappedFiles.MemoryMappedFileRights]::Read)
    } catch [System.IO.FileNotFoundException] {
        throw 'Open OrbitDesk in SteamVR mode first.'
    }
    # See crates/pcvr/src/ipc.rs. Only map the header, sequence and feedback
    # (6 header words + 1 version word + 15 DriverInput words).
    $view=$reader.CreateViewAccessor(0,88,[System.IO.MemoryMappedFiles.MemoryMappedFileAccess]::Read)
    $magic=[BitConverter]::ToUInt32([Text.Encoding]::ASCII.GetBytes('ODV7'),0)
    if($view.ReadUInt32(0) -ne $magic){throw 'Unknown OrbitDesk driver format.'}
    $epoch=$view.ReadUInt32(4)
    if($epoch -eq 0 -or $epoch -ne $view.ReadUInt32(8)){throw 'Start or resume the SteamVR stream first.'}
    $previousVersion=[long]-1
    $previousSequence=[long]-1
    $begin=[long]-1
    $end=[long]-1
    $total=0
    $both=0
    $counts=[int[,]]::new(2,5)
    $wasHand=@($false,$false)
    $losses=@(0,0)
    $gaps=@(-1L,-1L)
    $longest=@(0L,0L)
    $low=@(101,101,101,101,101,101,101,101,101,101)
    $high=@(0,0,0,0,0,0,0,0,0,0)
    $buf=[uint32[]]::new(15)
    $clock=[Diagnostics.Stopwatch]::StartNew()
    while($clock.Elapsed.TotalSeconds -lt $Seconds) {
        [Threading.Thread]::Sleep(4)
        if($view.ReadUInt32(4) -ne $epoch){break}
        if($view.ReadUInt32(8) -ne $epoch){
            $wasHand=@($false,$false)
            $gaps=@(-1L,-1L)
            continue
        }
        $version=$view.ReadUInt32(24)
        if($version -eq 0 -or ($version -band 1) -or $previousVersion -eq $version){continue}
        if($view.ReadArray(28,$buf,0,15) -ne 15){continue}
        # Ignore torn, stale, malformed, duplicate or previous-session data.
        if($view.ReadUInt32(24) -ne $version -or $view.ReadUInt32(8) -ne $epoch){continue}
        if($buf[0] -ne $epoch -or $buf[2] -eq $previousSequence -or $buf[3] -gt 4 -or $buf[9] -gt 4){continue}
        $age=([long][Environment]::TickCount-[long]$buf[1]) -band 4294967295L
        if($age -gt 240){continue}
        $previousVersion=$version
        $previousSequence=$buf[2]
        $ms=$clock.ElapsedMilliseconds
        if($begin -lt 0){$begin=$ms}
        $end=$ms
        $total++
        for($side=0;$side -lt 2;$side++){
            $src=[int]$buf[3+6*$side]
            $counts[$side,$src]++
            $visible=$src -in @(2,3)
            if($wasHand[$side] -and $src -in @(0,4)){
                $losses[$side]++
                $gaps[$side]=$ms
            }
            if($src -eq 1){$gaps[$side]=-1L}
            $wasHand[$side]=$visible
            if(!$visible){continue}
            if($gaps[$side] -ge 0){
                $longest[$side]=[Math]::Max($longest[$side],$ms-$gaps[$side])
                $gaps[$side]=-1L
            }
            for($i=0;$i -lt 5;$i++){
                $n=$side*5+$i
                $bend=[int]$buf[4+6*$side+$i]
                if($bend -gt 100){continue}
                if($bend -lt $low[$n]){$low[$n]=$bend}
                if($bend -gt $high[$n]){$high[$n]=$bend}
            }
        }
        if($wasHand[0] -and $wasHand[1]){$both++}
    }
    if(!$total){throw 'No fresh acknowledgements from the OrbitDesk SteamVR driver.'}
    for($i=0;$i -lt 2;$i++){
        $moved=0
        for($j=$i*5;$j -lt ($i+1)*5;$j++){
            if($high[$j]-$low[$j] -ge 14){$moved++}
        }
        [PSCustomObject]@{
            Side=@('Left','Right')[$i]
            SampleSpanMs=$end-$begin
            Observed=$total
            BothHands=$both
            Missing=$counts[$i,0]
            Touch=$counts[$i,1]
            NativeHand=$counts[$i,2]
            EmulatedHand=$counts[$i,3]
            Rejected=$counts[$i,4]
            Losses=$losses[$i]
            LongestCompletedGapMs=$longest[$i]
            UnfinishedGap=$gaps[$i] -ge 0
            FingersMoved=$moved
        }
    }
} finally {
    if($view){$view.Dispose()}
    if($reader){$reader.Dispose()}
}
