# Verify offsets, without launching SteamVR. Run from PowerShell with a Valve 2.15.6 header.
param([Parameter(Mandatory)][string]$Header)
$ErrorActionPreference='Stop'
$text=[IO.File]::ReadAllText((Resolve-Path -LiteralPath $Header).Path)
function Test-Table([string]$Name,[string]$Version,[hashtable]$Positions) {
    if (!$text.Contains($Version)) {throw "Wrong OpenVR interface for $Name"}
    $body=[regex]::Match($text,"struct VR_${Name}_FnTable\s*\{([^}]+)\}")
    if (!$body.Success) {throw "Missing table $Name"}
    $entries=$body.Groups[1].Value.Split(';')
    foreach($slot in $Positions.Keys){
        $label=$Positions[$slot]
        if (!$entries[$slot].Contains("*$label)")) {throw "Check $Name slot $slot ($label)"}
        Write-Output "OK $Name [$slot] $label"
    }
}
Test-Table 'IVRSystem' 'IVRSystem_026' @{
    1='GetProjectionMatrix';2='GetProjectionRaw';5='GetEyeToHeadTransform';12='GetDeviceToAbsoluteTrackingPose'
    14='GetRawZeroPoseToStandingAbsoluteTrackingPose';28='GetStringTrackedDeviceProperty'
    42='IsInputAvailable';47='AcknowledgeQuit_Exiting';50='SetSDKVersion'
}
Test-Table 'IVRCompositor' 'IVRCompositor_029' @{2='WaitGetPoses';6='Submit';9='PostPresentHandoff'}
Test-Table 'IVRApplications' 'IVRApplications_008' @{30='GetCurrentSceneProcessId'}
Test-Table 'IVRInput' 'IVRInput_011' @{
    0='SetActionManifestPath';1='GetActionSetHandle';2='GetActionHandle';3='GetInputSourceHandle';4='UpdateActionState'
    5='GetDigitalActionData';7='GetPoseActionDataRelativeToNow';9='GetSkeletalActionData';14='GetBoneCount';17='GetSkeletalReferenceTransforms';18='GetSkeletalTrackingLevel';19='GetSkeletalBoneData'
    20='GetSkeletalSummaryData';26='GetOriginTrackedDeviceInfo'
}
Test-Table 'IVROverlay' 'IVROverlay_028' @{
    1='CreateOverlay';20='SetOverlaySortOrder';33='SetOverlayTransformAbsolute';43='ShowOverlay'
    3='DestroyOverlay';11='SetOverlayFlag';22='SetOverlayWidthInMeters';45='IsOverlayVisible'
    48='PollNextOverlayEvent';50='SetOverlayInputMethod';52='SetOverlayMouseScale';62='SetOverlayRaw';67='CreateDashboardOverlay';68='IsDashboardVisible'
}
