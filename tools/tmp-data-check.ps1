# (임시) 옛 앱과 새 앱이 어느 폴더의 설정을 읽는지 접속으로 가린다. 다음 커밋에서 뺀다.
$ErrorActionPreference = 'Stop'
$old = (Get-Item old/*.exe).FullName; $new = (Get-Item new/OpenMake-Companion-Setup-*.exe).FullName
$real = "$env:APPDATA\openmake-companion-desktop"; $named = "$env:APPDATA\OpenMake Companion"
New-Item -ItemType Directory -Force C:\work, $real, $named | Out-Null
$i = 0; foreach ($d in $real, $named) { $i++
  Set-Content "$d\settings.json" "{`"server`":`"http://127.0.0.1:1808$i`",`"folders`":[`"C:\\work`"],`"browserEnabled`":false}" -NoNewline
  Set-Content "$d\device-id" "device-$i" -NoNewline }
Set-Content srv.cjs @'
const http = require('node:http'), fs = require('node:fs');
for (const p of [18081, 18082]) { const s = http.createServer((q, r) => { fs.appendFileSync('hits.txt', `${p} ${q.url}\n`); r.writeHead(404); r.end(); });
  s.on('upgrade', (q, k) => { fs.appendFileSync('hits.txt', `${p} WS ${q.url}\n`); k.end('HTTP/1.1 503 x\r\n\r\n'); }); s.listen(p, '127.0.0.1'); }
'@
$srv = Start-Process -PassThru -NoNewWindow node srv.cjs; Start-Sleep 2
function Hits($what) { "$what → " + ((Get-Content hits.txt -ErrorAction SilentlyContinue | Group-Object | ForEach-Object { "$($_.Name) x$($_.Count)" }) -join ' | '); Remove-Item hits.txt -ErrorAction SilentlyContinue }
function Files { foreach ($d in $real, $named) { "  $(Split-Path -Leaf $d): " + ((Get-ChildItem $d -File | Where-Object Name -in 'settings.json', 'device-id' | ForEach-Object { "$($_.Name)=$((Get-FileHash $_.FullName).Hash.Substring(0, 8))" }) -join ' ') } }
function Go($exe, $a) { $p = Start-Process -PassThru $exe -ArgumentList $a; $null = $p.Handle; if (-not $p.WaitForExit(90000)) { throw "멈춤 $exe $a" }; "$(Split-Path -Leaf $exe) $a → $($p.ExitCode)" }
$env:OMK_DESKTOP_API_KEY = 'omk_live_check'; $env:OMK_COMPANION_API_KEY = 'omk_live_check'
$oldExe = "$env:LOCALAPPDATA\Programs\OpenMake Companion\OpenMake Companion.exe"; $newExe = "$env:LOCALAPPDATA\OpenMake Code\OpenMake Code.exe"
'심은 것'; Files
Go $old '/S /currentuser'; Start-Process $oldExe; Start-Sleep 12; Hits '옛 앱의 접속'; Files
Go $new '/S'; "옛 앱 남음: $(Test-Path $oldExe)"; '새 앱을 깐 뒤'; Files; Hits '설치 중 접속'
$n = Start-Process -PassThru $newExe; Start-Sleep 12; Hits '새 앱의 접속'; Stop-Process $n -Force; Files
Go "$env:LOCALAPPDATA\OpenMake Code\uninstall.exe" '/S'; Start-Sleep 4; '새 앱을 지운 뒤'; Files
Go $old '/S /currentuser'; Remove-Item hits.txt -ErrorAction SilentlyContinue; Start-Process $oldExe; Start-Sleep 12; Hits '되돌린 옛 앱의 접속'; Files
Get-Process 'OpenMake Companion' | Stop-Process -Force; Stop-Process $srv
