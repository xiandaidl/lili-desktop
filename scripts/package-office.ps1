# Run from a Windows x64 Rust/MSVC development shell with PowerShell 7.
param([string] $BuildManifest = 'Cargo.toml', [switch] $Candidate)
$ErrorActionPreference='Stop'
Push-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
try {
$version = ((Select-String -Path Cargo.toml -Pattern '^version = "([0-9.]+)"$').Matches[0]).Groups[1].Value
$guide="docs/版本/狸狸通讯社-$version.md"
if(!(Test-Path -LiteralPath $guide -PathType Leaf)){throw "缺少当前版本使用说明 $guide"}
if(Test-Path -LiteralPath '.git'){
    git ls-files --error-unmatch -- $guide *> $null
    if($LASTEXITCODE -ne 0){throw "当前版本使用说明尚未纳入 Git $guide"}
}
$dest=Join-Path $PWD.Path "dist/狸狸通讯社-$version-正式版"
if ($Candidate) {
    $dest=Join-Path $PWD.Path "out/验收/$version/狸狸通讯社-$version-正式版"
}
if((Test-Path $dest) -or (Test-Path "$dest.zip")){throw '版本已存在，请先保留旧包并改用新版本号'}
if((Get-FileHash -LiteralPath $BuildManifest).Hash -ne (Get-FileHash -LiteralPath 'Cargo.toml').Hash){throw '候选程序版本不符'}
cargo build --manifest-path $BuildManifest --locked --release --bin shanhe-preview --features production --target-dir target/production
if($LASTEXITCODE -ne 0){throw '生产构建失败'}
$source='美术资源/小狸/灵动岛-v03-黑底/岛仔双眼'
$island=Join-Path $dest 'island-v02'
New-Item -ItemType Directory -Path $island -Force |Out-Null
Copy-Item -LiteralPath "$source/motion.json" -Destination $island
$motion=Get-Content -LiteralPath "$source/motion.json" -Raw|ConvertFrom-Json
foreach($size in 'PNG-32','PNG-48'){
    $folder=Join-Path $island $size
    New-Item -ItemType Directory -Path $folder|Out-Null
    foreach($frame in $motion.frames){
        if($frame -notmatch '^[A-Za-z0-9_-]+$'){throw '动作表帧名无效'}
        Copy-Item -LiteralPath "$source/$size/$frame.png" -Destination $folder
    }
}
$assets=Join-Path $dest 'office-v05'
$knit=Join-Path $assets 'knit'
New-Item -ItemType Directory -Path $knit -Force|Out-Null
$base='美术资源/桌面方案/B-小狸编辑部'
foreach($f in 'idle.png','typing.png','wave.png'){
    Copy-Item -LiteralPath "$base-v04/制作底稿/$f" -Destination $assets
    Copy-Item -LiteralPath "$base-v06/针织衫/$f" -Destination $knit
}
Copy-Item -LiteralPath "$base-v04/动作素材/blink.png" -Destination $assets
foreach($f in 'approval-base.png','tasks-title.png'){
    Copy-Item -LiteralPath "$base-v05/原色校正/$f" -Destination $assets
}
$meta=Get-Content -Raw -LiteralPath "$base-v05/原色校正/coordinates.json"|ConvertFrom-Json
$meta.layers=@($meta.layers|Where-Object {$_ -notin 'tasks-base.png','approval-title.png'})
$meta.approval|Add-Member -NotePropertyName title -NotePropertyValue '小狸工作台' -Force
$meta.tasks=[ordered]@{renderer='Direct2D';origin=@(1050,103);size=@(620,580);rotation_degrees=-9}
[IO.File]::WriteAllText((Join-Path $assets 'coordinates.json'),($meta|ConvertTo-Json -Depth 8))
Copy-Item -LiteralPath 'target/production/release/shanhe-preview.exe' -Destination (Join-Path $dest '狸狸通讯社.exe')
Copy-Item -LiteralPath $guide -Destination (Join-Path $dest '使用说明.md')
Copy-Item -LiteralPath 'src/floating/DAOZAI-LICENSE.txt' -Destination $dest
Copy-Item -LiteralPath 'LICENSE' -Destination (Join-Path $dest 'LICENSE.txt')
Copy-Item -LiteralPath 'THIRD_PARTY_NOTICES.md' -Destination $dest
$all=Get-ChildItem -LiteralPath $dest -Recurse -File -Force
if($all.Count -ne 62 -or ($all|Where-Object {$_.Extension -notin '.exe','.md','.png','.json','.txt'})){throw '分发清单不匹配'}
[IO.Compression.ZipFile]::CreateFromDirectory($dest,"$dest.zip",[IO.Compression.CompressionLevel]::Fastest,$true)
$z=[IO.Compression.ZipFile]::OpenRead("$dest.zip")
try {
if($z.Entries.Count -ne $all.Count){throw 'ZIP 数量不符'}
foreach($f in $all){
$entry=$z.GetEntry($f.FullName.Substring((Split-Path $dest).Length+1).Replace('\','/'))
$s=$entry.Open()
try {if((Get-FileHash -InputStream $s).Hash -ne (Get-FileHash -LiteralPath $f.FullName).Hash){throw 'ZIP 校验失败'}}finally{$s.Dispose()}
}
"Verified=$($z.Entries.Count)"
}finally{$z.Dispose()}
} finally { Pop-Location }
