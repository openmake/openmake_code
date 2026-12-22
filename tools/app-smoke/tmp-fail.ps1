param([int]$AppPid, [string]$Out, [string]$Tag, [string]$Mode)
$ErrorActionPreference = 'Continue'
$now = Get-Date
$ps = Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe' or Name='omk-app.exe'"
$t0 = ($ps | Where-Object ProcessId -eq $AppPid).CreationDate
"PROC $Mode now=+$([Math]::Round(($now - $t0).TotalSeconds, 1))s"
foreach ($p in ($ps | Sort-Object CreationDate)) {
  $type = if ($p.CommandLine -match '--type=(\S+)') { $Matches[1] } else { '' }
  $sub = if ($p.CommandLine -match '--utility-sub-type=(\S+)') { $Matches[1] } else { '' }
  "PROC   +$([Math]::Round(($p.CreationDate - $t0).TotalSeconds, 2))s $($p.ProcessId)<-$($p.ParentProcessId) $($p.Name) $type $sub cpu=$([Math]::Round(($p.KernelModeTime + $p.UserModeTime) / 1e7, 2))s read=$([Math]::Round($p.ReadTransferCount / 1MB, 1))MB threads=$($p.ThreadCount)"
}
if ($Mode -eq 'stall') {
  "PROC busiest: " + ((Get-Process | Sort-Object CPU -Descending | Select-Object -First 8 | ForEach-Object { "$($_.Name)=$([Math]::Round($_.CPU))s" }) -join ' ')
  Get-Counter '\Processor(_Total)\% Processor Time', '\PhysicalDisk(_Total)\Current Disk Queue Length', '\PhysicalDisk(_Total)\Disk Bytes/sec' -SampleInterval 1 -MaxSamples 1 | ForEach-Object { $_.CounterSamples | ForEach-Object { "PROC $($_.Path.Split('\')[-1]) = $([Math]::Round($_.CookedValue, 1))" } }
  $browser = ($ps | Where-Object { $_.ParentProcessId -eq $AppPid -and $_.Name -eq 'msedgewebview2.exe' } | Select-Object -First 1).ProcessId
  Get-NetTCPConnection -ErrorAction SilentlyContinue | Where-Object { $_.OwningProcess -in $AppPid, $browser } | ForEach-Object { "PROC tcp $($_.OwningProcess) $($_.RemoteAddress):$($_.RemotePort) $($_.State)" }
  rundll32.exe C:\Windows\System32\comsvcs.dll, MiniDump $AppPid "$Out\$Tag-app.dmp" full | Out-Null
  if ($browser) { rundll32.exe C:\Windows\System32\comsvcs.dll, MiniDump $browser "$Out\$Tag-browser.dmp" full | Out-Null }
  Start-Sleep 4
  Get-ChildItem $Out | ForEach-Object { "PROC file $($_.Name) $($_.Length)" }
}
