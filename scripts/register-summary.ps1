# Run as the current interactive Windows user after extracting the signed-off package.
# Never edits the report policy or opens a chat, database or credential file.
param([Parameter(Mandatory)][ValidatePattern('^[0-9a-fA-F]{64}$')][string]$ExpectedHash)
$ErrorActionPreference='Stop'
$base = Split-Path -Parent $PSScriptRoot
$taskName='狸狸通讯社-工作总结'
$version=((Select-String -LiteralPath (Join-Path $base 'Cargo.toml') -Pattern '^version = "([0-9.]+)"$').Matches[0]).Groups[1].Value
$exe=Join-Path $base "dist\狸狸通讯社-$version-正式版\狸狸通讯社.exe"
if((Get-FileHash -LiteralPath $exe).Hash -ne $ExpectedHash){throw '正式包校验不通过'}
if((Get-TimeZone).Id -ne 'China Standard Time'){throw '请在北京时间环境中注册计划任务'}
$user=[Security.Principal.WindowsIdentity]::GetCurrent().Name
$existing=Get-ScheduledTask -TaskPath '\' | Where-Object TaskName -eq $taskName
if($existing){throw '同名计划任务已存在，请先核对，不覆盖'}
$action=New-ScheduledTaskAction -Execute $exe -Argument '--summary-tick' -WorkingDirectory (Split-Path -Parent $exe)
$triggers=foreach($at in '08:00','08:30','09:00','09:30','10:00'){
    New-ScheduledTaskTrigger -Daily -At ([datetime]::Today.Add([TimeSpan]::Parse($at)))
}
$principal=New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Limited
$settings=New-ScheduledTaskSettingsSet -MultipleInstances IgnoreNew -StartWhenAvailable -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Minutes 1)
$desc='按北京时间检查到期的工作总结。仅通知当前用户运行中的狸狸通讯社，不唤醒电脑。关闭自动总结后不再提交材料。'
Register-ScheduledTask -TaskName $taskName -TaskPath '\' -Action $action -Trigger $triggers -Principal $principal -Settings $settings -Description $desc -ErrorAction Stop | Out-Null
$task=Get-ScheduledTask -TaskName $taskName -TaskPath '\'
if($task.Actions.Count -ne 1 -or $task.Actions[0].Execute -ne $exe -or $task.Actions[0].Arguments -ne '--summary-tick' -or $task.Triggers.Count -ne 5 -or $task.Principal.RunLevel -ne 'Limited' -or $task.Settings.WakeToRun){throw '任务回读不符'}
$task | Select-Object TaskName,State
$task.Triggers | Select-Object -ExpandProperty StartBoundary
