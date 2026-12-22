param([string]$Out, [string]$Exe)
# 큰 브라우저 기호는 받지 않는다 — 시스템 DLL 과 우리 앱만.
$cdbDir = 'C:\Program Files (x86)\Windows Kits\10\Debuggers\x64'
Set-Content "$cdbDir\symsrv.ini" "[exclusions]`r`nmsedge.dll.pdb`r`nmsedgewebview2.exe.pdb`r`nEmbeddedBrowserWebView.dll.pdb`r`nmsedge_elf.dll.pdb"
$env:_NT_SYMBOL_PATH = "$Exe;srv*C:\sym*https://msdl.microsoft.com/download/symbols"
foreach ($d in Get-ChildItem "$Out\*.dmp") {
  $n = if ($d.Name -match 'app') { '.reload /f omk-app.exe; ~0kn 80; ~*kn 30' } else { '~0kn 60; ~*kn 25' }
  & "$cdbDir\cdb.exe" -z $d.FullName -c ".lines; $n; q" > "$($d.FullName).txt" 2>&1
  "== $($d.Name)"; Select-String -Path "$($d.FullName).txt" -Pattern '^ *0+ +Id|^\. +0 ' -Context 0, 60 | Select-Object -First 1 | ForEach-Object { $_.Line; $_.Context.PostContext } | ForEach-Object { $_ -replace '[0-9a-f`]{17} [0-9a-f`]{17} ', '' }
  Remove-Item $d.FullName
}
