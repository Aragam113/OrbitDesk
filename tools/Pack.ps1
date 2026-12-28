[CmdletBinding()]
param([string]$Destination,[switch]$SourceOnly)
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
$root=(Get-Item -LiteralPath (Split-Path -Parent $PSScriptRoot)).FullName
if (!$Destination) {$Destination=Join-Path $root 'dist\packages'}
$Destination=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Destination)
New-Item -ItemType Directory -Force -Path $Destination | Out-Null
$manual=@('README.md','README.ru.md','LICENSE','CONTRIBUTING.md','SECURITY.md','CHANGELOG.md')
$include=$manual+@('Cargo.toml','Cargo.lock','.gitignore','.gitattributes',
    '.github/ISSUE_TEMPLATE/bug_report.yml','.github/ISSUE_TEMPLATE/feature_request.yml','.github/pull_request_template.md')
foreach ($dir in 'android','crates','docs','tools'){
    foreach ($item in (Get-ChildItem -LiteralPath (Join-Path $root $dir) -File -Recurse)){
        $inputJson=$dir -eq 'crates' -and $item.DirectoryName -eq (Join-Path $root 'crates\driver\package\resources\input') -and $item.Name -in @('hand_profile.json','hand_remap.json','hand_maestro.json','hand_dashboard.json','hand_legacy.json')
        if (!$inputJson -and $item.Extension -notin @('.rs','.java','.cpp','.h','.vrdrivermanifest','.vrsettings','.toml','.xml','.frag','.vert','.png','.md','.txt','.ps1','.py','.c')){continue}
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint){throw 'Links cannot be archived'}
        $include+=$item.FullName.Substring($root.Length+1).Replace('\','/')
    }
}
if (Test-Path -LiteralPath (Join-Path $root '.git')) {
    # Keep ad-hoc fixtures, notes and generated files out of a source release.
    $tracked=@(& git -C $root -c core.quotepath=false ls-files --cached)
    if ($LASTEXITCODE -ne 0) {throw 'Cannot inspect tracked paths'}
    $difference=@(Compare-Object -ReferenceObject $tracked -DifferenceObject $include -CaseSensitive)
    if ($difference.Count) {throw "Git and source archive file lists differ. Check: $($difference.InputObject -join ', ')"}
}
function Write-OrbitBundle {
    param([string]$FileName,[string[]]$Entries)
    $path=Join-Path $Destination $FileName
    $temporary="$path.$([Guid]::NewGuid().ToString('N')).tmp"
    $zip=[IO.Compression.ZipFile]::Open($temporary,[IO.Compression.ZipArchiveMode]::Create)
    try{
        foreach ($item in ($Entries | Sort-Object -Unique)){
            if ($item -match '(?i)\.\.|\.jks|\.dpapi|\.keystore|\.pfx|\.p12|\.pem|\.key|\.env(?:\.|$)|^/|^\\|:'){throw "Unexpected archive entry: $item"}
            $full=Join-Path $root $item
            if (!(Test-Path -LiteralPath $full -PathType Leaf)){throw "Missing file: $item"}
            if ((Get-Item -Force -LiteralPath $full).Attributes -band [IO.FileAttributes]::ReparsePoint){throw "Link in archive: $item"}
            [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip,$full,"OrbitDesk/$item",[IO.Compression.CompressionLevel]::Optimal) | Out-Null
        }
    }finally{$zip.Dispose()}
    $reader=[IO.Compression.ZipFile]::OpenRead($temporary)
    try{
        if ($reader.Entries.Count -ne $Entries.Count){throw 'Entry count mismatch'}
        foreach($item in $Entries){
            $entry=$reader.GetEntry("OrbitDesk/$item")
            $original=(Get-FileHash -LiteralPath (Join-Path $root $item) -Algorithm SHA256).Hash
            $stream=$entry.Open()
            try { $actual=(Get-FileHash -InputStream $stream -Algorithm SHA256).Hash }
            finally {$stream.Dispose()}
            if ($actual -ne $original){throw "Checksum mismatch: $item"}
        }
    }finally{$reader.Dispose()}
    Move-Item -LiteralPath $temporary -Destination $path -Force
    Get-Item -LiteralPath $path | Select-Object Name,Length,@{n='Files';e={$Entries.Count}}
}
$match=Select-String -LiteralPath (Join-Path $root 'Cargo.toml') -Pattern '^version\s*=\s*"([0-9.]+)"$'
$version=$match.Matches[0].Groups[1].Value
if ($version -notmatch '^\d+\.\d+\.\d+$') {throw 'Bad version'}
if (!$SourceOnly -and [IO.Path]::GetFullPath($Destination).TrimEnd('\','/') -eq (Join-Path $root 'dist')) {
    throw 'Select a separate package directory to keep the two checksum manifests distinct.'
}
$sourceZip="OrbitDesk-$version-source.zip"
Write-OrbitBundle $sourceZip $include
if (!$SourceOnly) {
    $apkPath=Join-Path $root 'dist\OrbitDesk-Quest.apk'
    $apkDigest=(Get-FileHash -LiteralPath $apkPath -Algorithm SHA256).Hash
    $launcher=[IO.File]::ReadAllBytes((Join-Path $root 'dist\OrbitDesk.exe'))
    if (![Text.Encoding]::ASCII.GetString($launcher).Contains($apkDigest)) {
        throw 'This launcher does not match the APK. Run Build-Public.ps1 first.'
    }
    $app=[IO.Compression.ZipFile]::OpenRead($apkPath)
    try {
        foreach ($notice in 'LICENSE','docs/THIRD-PARTY.txt') {
            $entry=$app.GetEntry('assets/licenses/'+[IO.Path]::GetFileName($notice))
            if (!$entry) {throw "Missing notice in APK: $notice"}
            $stream=$entry.Open()
            try {$actual=(Get-FileHash -InputStream $stream -Algorithm SHA256).Hash}
            finally {$stream.Dispose()}
            if ($actual -ne (Get-FileHash -LiteralPath (Join-Path $root $notice) -Algorithm SHA256).Hash) {
                throw "Outdated notice in APK: $notice"
            }
        }
    } finally {$app.Dispose()}
    $binaries=@('dist/OrbitDesk.exe','dist/OrbitDesk-Quest.apk','dist/orbitdesk/bin/win64/driver_orbitdesk.dll','dist/orbitdesk/driver.vrdrivermanifest','dist/orbitdesk/resources/settings/default.vrsettings','dist/orbitdesk/OPENVR-LICENSE.txt')
    foreach($inputName in 'hand_profile.json','hand_remap.json','hand_maestro.json','hand_dashboard.json','hand_legacy.json'){$binaries+="dist/orbitdesk/resources/input/$inputName"}
    $sums=foreach ($item in $binaries){
        $sha=(Get-FileHash -LiteralPath (Join-Path $root $item) -Algorithm SHA256).Hash.ToLowerInvariant()
        "$sha  $($item.Substring(5))"
    }
    $sums | Set-Content -LiteralPath (Join-Path $root 'dist\SHA256SUMS.txt') -Encoding ascii
    Write-OrbitBundle "OrbitDesk-$version.zip" ($include+$binaries+@('dist/SHA256SUMS.txt'))
    $guides=@($include | Where-Object {$_ -like 'docs/*'})
    $windowsZip="OrbitDesk-$version-Windows.zip"
    Write-OrbitBundle $windowsZip ($binaries+$guides+$manual+@('dist/SHA256SUMS.txt','tools/Install-Quest.ps1','tools/Measure-Hands.ps1'))
    $apk='OrbitDesk-Quest.apk'
    Copy-Item -LiteralPath (Join-Path $root "dist\$apk") -Destination (Join-Path $Destination $apk) -Force
    $files=@($windowsZip,$apk,$sourceZip)
    $downloads=foreach ($file in $files) {
        $digest=(Get-FileHash -LiteralPath (Join-Path $Destination $file) -Algorithm SHA256).Hash.ToLowerInvariant()
        "$digest  $file"
    }
    $downloads | Set-Content -LiteralPath (Join-Path $Destination 'SHA256SUMS.txt') -Encoding ascii
}
