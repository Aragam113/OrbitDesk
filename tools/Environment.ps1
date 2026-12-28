# Dot-source inside the build and diagnostic scripts. Settings apply to this process.
function Initialize-OrbitEnvironment {
    param([string]$CacheRoot,[switch]$Android)
    if ($CacheRoot) {
        $base=[IO.Path]::GetFullPath($CacheRoot)
        $env:CARGO_HOME=Join-Path $base 'cargo'
        $env:CARGO_TARGET_DIR=Join-Path $base 'target'
        $env:TEMP=Join-Path $base 'tmp'
        $env:TMP=$env:TEMP
        foreach ($p in @($env:CARGO_HOME,$env:CARGO_TARGET_DIR,$env:TEMP)) {
            New-Item -ItemType Directory -Force -Path $p | Out-Null
        }
        $isolated=Join-Path $base 'rustup'
        if (Test-Path -LiteralPath (Join-Path $isolated 'toolchains\1.98.1-x86_64-pc-windows-msvc\bin\rustc.exe')) {
            $env:RUSTUP_HOME=$isolated
            $env:RUSTUP_TOOLCHAIN='1.98.1'
        }
    }
    if (!$env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR=Join-Path $PWD 'target' }
    $env:CARGO_TARGET_DIR=[IO.Path]::GetFullPath($env:CARGO_TARGET_DIR)
    if ($Android) {
        if (!$env:ANDROID_HOME) { $env:ANDROID_HOME=Join-Path $env:LOCALAPPDATA 'Android\Sdk' }
        if (!$env:ANDROID_NDK_HOME) { $env:ANDROID_NDK_HOME=Join-Path $env:ANDROID_HOME 'ndk\27.1.12297006' }
        $bin=Join-Path $env:ANDROID_NDK_HOME 'toolchains\llvm\prebuilt\windows-x86_64\bin'
        $env:CC_aarch64_linux_android=Join-Path $bin 'aarch64-linux-android29-clang.cmd'
        $env:AR_aarch64_linux_android=Join-Path $bin 'llvm-ar.exe'
        $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=Join-Path $bin 'clang.exe'
        $env:CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS='-C link-arg=--target=aarch64-linux-android29 -C link-arg=-Wl,-z,max-page-size=16384'
        if (!(Test-Path -LiteralPath $env:CC_aarch64_linux_android)) { throw "Check ANDROID_NDK_HOME: $bin" }
        $env:PATH="$bin;$env:PATH"
    }
}

function Invoke-OrbitTool {
    param([string]$FileName,[string[]]$Arguments)
    & $FileName @Arguments
    if ($LASTEXITCODE -ne 0) {throw "$FileName failed (exit $LASTEXITCODE)"}
}
