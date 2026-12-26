# Only for finding out: opens the program, removes it right away, and says what is left and when.
param([string]$Exe)
$ErrorActionPreference = "Stop"
$dir = "$env:ProgramFiles\Rawafed\data"; $mine = "$env:LOCALAPPDATA\Rawafed"
if (-not (Get-Process explorer -ErrorAction SilentlyContinue)) { Start-Process explorer; Start-Sleep 5 }
function Open {
  $script:p = Start-Process $Exe -PassThru
  for ($i = 0; $i -lt 300 -and -not (Test-Path "$dir\window.txt"); $i++) { Start-Sleep -Milliseconds 100 }
  $script:base, $key = (Get-Content "$dir\window.txt" -TotalCount 1).Trim() -split '/#'
  $script:h = @{ "x-key" = $key }
}
$bad = 0
foreach ($wait in 0, 0, 0, 0, 200, 200, 400, 400, 700, 700, 1200, 1200, 2500, 6000) {
  Open; Start-Sleep 6
  Invoke-RestMethod "$base/api/quit" -Headers $h -Method Post -ContentType "application/json" -Body "{}" | Out-Null
  $p.WaitForExit(15000) | Out-Null; Start-Sleep 3
  Open; Start-Sleep -Milliseconds $wait
  $t = [Diagnostics.Stopwatch]::StartNew()
  Invoke-RestMethod "$base/api/remove" -Headers $h -Method Post -ContentType "application/json" -Body "{}" | Out-Null
  $p.WaitForExit(20000) | Out-Null
  $w = @(Get-Process Rawafed -ErrorAction SilentlyContinue)
  "--- wait $wait ms: ended at $($t.ElapsedMilliseconds), windows: $(($w | ForEach-Object { "$($_.Id) handle=$($_.MainWindowHandle) closed=$($_.CloseMainWindow())" }) -join '; ')"
  $was = $null
  while ($t.ElapsedMilliseconds -lt 25000) {
    $now = "folder=$(Test-Path $mine) files=$(@(Get-ChildItem $mine -Recurse -File -ErrorAction SilentlyContinue).Count) window=$(@(Get-Process Rawafed -ErrorAction SilentlyContinue).Count) view=$(@(Get-Process msedgewebview2 -ErrorAction SilentlyContinue).Count) cleaners=$(@(Get-Process cmd -ErrorAction SilentlyContinue).Count)"
    if ($now -ne $was) { "  $($t.ElapsedMilliseconds) $now"; $was = $now }
    if (-not (Test-Path $mine) -and -not (Get-Process Rawafed, cmd, msedgewebview2 -ErrorAction SilentlyContinue)) { break }
    Start-Sleep -Milliseconds 100
  }
  if (Test-Path $mine) {
    $bad++; "  LEFT:"; Get-ChildItem $mine -Recurse -ErrorAction SilentlyContinue | Select-Object -First 12 | ForEach-Object { "    $($_.FullName) $($_.Length)" }
    Get-CimInstance Win32_Process | Where-Object { $_.Name -match "rawafed|msedge" } | ForEach-Object { "    $($_.ProcessId) $("$($_.CommandLine)" -replace '#\w+', '#key')" } | Select-Object -First 6
    Get-Process Rawafed, msedgewebview2, msedge -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep 2; Remove-Item $mine -Recurse -Force -ErrorAction SilentlyContinue
  }
}
"left behind in $bad of 14"
