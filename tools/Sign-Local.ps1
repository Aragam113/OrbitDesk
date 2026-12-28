# Dot-source after Environment.ps1. The signing identity stays in the user profile.
function Invoke-OrbitSigning {
    param([string]$SigningKey,[string]$sign,[string]$unsigned,[string]$signed)
    # Sideload identity for this Windows user only. Never copy a key or a
    # password into the source archive, APK staging area, or command line.
    if (!$SigningKey) { $SigningKey=Join-Path $env:LOCALAPPDATA 'OrbitDesk\keys\quest-local.jks' }
    $SigningKey=[IO.Path]::GetFullPath($SigningKey)
    $protected="$SigningKey.dpapi"
    if ((Test-Path -LiteralPath $SigningKey) -and !(Test-Path -LiteralPath $protected)) {
        throw 'Missing matching .dpapi file. Keep the existing key intact and select an OrbitDesk local key.'
    }
    if (!(Test-Path -LiteralPath $protected)) {
        New-Item -ItemType Directory -Force -Path (Split-Path -Parent $SigningKey) | Out-Null
        $rng=[Security.Cryptography.RandomNumberGenerator]::Create()
        $random=New-Object 'byte[]' 32
        try { $rng.GetBytes($random) } finally { $rng.Dispose() }
        $password=ConvertTo-SecureString -String ([Convert]::ToBase64String($random)) -AsPlainText -Force
        [Array]::Clear($random,0,$random.Length)
        ConvertFrom-SecureString -SecureString $password | Set-Content -LiteralPath $protected -Encoding Ascii -NoNewline
        $password.Dispose()
    }
    $password=ConvertTo-SecureString -String (Get-Content -LiteralPath $protected -Raw)
    $prior=$env:ORBIT_KEYSTORE_LOCAL
    try {
        $env:ORBIT_KEYSTORE_LOCAL=[System.Net.NetworkCredential]::new('orbit-local',$password).Password
        if (!(Test-Path -LiteralPath $SigningKey)) {
            Invoke-OrbitTool 'keytool.exe' @('-genkeypair','-keystore',$SigningKey,'-storetype','PKCS12','-storepass:env','ORBIT_KEYSTORE_LOCAL','-keypass:env','ORBIT_KEYSTORE_LOCAL','-alias','orbit-local','-keyalg','RSA','-keysize','3072','-validity','10000','-dname','CN=OrbitDesk Local')
        }
        Invoke-OrbitTool $sign @('sign','--ks',$SigningKey,'--ks-key-alias','orbit-local','--ks-pass','env:ORBIT_KEYSTORE_LOCAL','--key-pass','env:ORBIT_KEYSTORE_LOCAL','--v4-signing-enabled','false','--out',$signed,$unsigned)
    } finally {
        $env:ORBIT_KEYSTORE_LOCAL=$prior
        $password.Dispose()
    }
}
