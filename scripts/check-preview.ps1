# Build and test the isolated preview. Do not activate it as a desktop wallpaper.
$ErrorActionPreference='Stop'
$root=Split-Path $PSScriptRoot -Parent
$tools=Join-Path $root 'out\toolchain'
$oldPath=$env:Path
$oldLib=$env:LIB
$oldCargo=$env:CARGO_HOME
$oldLinker=$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER
Push-Location -LiteralPath $root
try {
    $options=@('--release','--locked')
    if (Test-Path -LiteralPath "$tools\rust\bin\rustc.exe"){
        $where=Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Microsoft Visual Studio\Installer\vswhere.exe'
        $vs=& $where -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
        if (-not $vs) {
            $vs=Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Microsoft Visual Studio\2019\BuildTools'
        }
        $vc=(Get-ChildItem -LiteralPath "$vs\VC\Tools\MSVC" -Directory | Sort-Object Name -Descending | Select-Object -First 1).FullName
        $env:Path="$tools\rust\bin;$vc\bin\Hostx64\x64;$oldPath"
        $env:LIB="$vc\lib\x64;$tools\sdk\c\um\x64;$tools\sdk\c\ucrt\x64"
        $env:CARGO_HOME="$tools\registry"
        $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER="$vc\bin\Hostx64\x64\link.exe"
        $options+='--offline'
    }
    & cargo test --manifest-path archive/Cargo.toml --features demo --target-dir target/archive @options
    if ($LASTEXITCODE -ne 0){throw "archive tests failed"}
    foreach($action in 'test','build'){
        # Report shutdown and WeChat consent tests exercise process-wide state.
        if ($action -eq 'test') {
            & cargo test --target-dir target @options -- --test-threads=1
        } else {
            & cargo build --target-dir target @options
        }
        if ($LASTEXITCODE -ne 0){throw "cargo $action failed"}
    }
    $exe=(Resolve-Path -LiteralPath 'target\release\shanhe-preview.exe').Path
    $work=(New-Item -ItemType Directory -Path "out\checks\$([guid]::NewGuid().ToString('N'))").FullName
    foreach ($argsList in @('--office --check-actor', '--check-island')) {
        $p=Start-Process -FilePath $exe -ArgumentList $argsList -WorkingDirectory $work -WindowStyle Hidden -PassThru
        if (-not $p.WaitForExit(90000)) { throw "Preview timed out in $work" }
        if ($p.ExitCode -ne 0) { throw "$argsList failed in $work" }
    }
    # --check-island validates its hidden window lifecycle and exits nonzero
    # on failure. Only the retired study renderer exported island-frames.png.
    foreach ($file in 'out/office-v05/idle.png','out/office-v05/empty.png','out/office-v05/typing.png','out/office-v05/wave.png','out/office-v05/unknown.png') {
        if (!(Test-Path -LiteralPath "$work/$file" -PathType Leaf) -or (Get-Item -LiteralPath "$work/$file").Length -eq 0) {
            throw "Missing or empty preview $file in $work"
        }
    }
    Write-Output "PASS. Office and island checks. Output $work"
} finally {
    Pop-Location
    $env:Path=$oldPath
    $env:LIB=$oldLib
    $env:CARGO_HOME=$oldCargo
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER=$oldLinker
}
