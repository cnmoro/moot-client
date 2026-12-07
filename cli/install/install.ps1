# Moot CLI installer (Windows). Usage: irm {{BASE}}/install.ps1 | iex; moot join '<link>'
# Downloads moot.exe, checks it against SHA256SUMS and puts it in ~/.moot/bin. No admin rights needed.
# Source: https://github.com/cnmoro/moot-client
$ErrorActionPreference = 'Stop'
$MootBase = '{{BASE}}'
$MootHome = if ($env:MOOT_HOME) { $env:MOOT_HOME } else { Join-Path $HOME '.moot' }
$MootDir = Join-Path $MootHome 'bin'
New-Item -ItemType Directory -Force -Path $MootDir | Out-Null
if (-not [Environment]::Is64BitOperatingSystem) { throw 'moot: 32-bit Windows is not supported' }
$target = 'moot-windows-x64.exe'
$sums = (Invoke-WebRequest -UseBasicParsing "$MootBase/dl/SHA256SUMS").Content
if ($sums -is [byte[]]) { $sums = [Text.Encoding]::UTF8.GetString($sums) }
$line = ($sums -split "`n") | Where-Object { $_ -match ("\s" + [regex]::Escape($target) + "\s*$") } | Select-Object -First 1
if (-not $line) { throw "moot: binary $target is not available on this server" }
$expected = ($line -split '\s+')[0].ToLower()
$exe = Join-Path $MootDir 'moot.exe'
$have = if (Test-Path $exe) { (Get-FileHash $exe -Algorithm SHA256).Hash.ToLower() } else { '' }
if ($have -ne $expected) {
  $tmp = "$exe.download"
  Invoke-WebRequest -UseBasicParsing "$MootBase/dl/$target" -OutFile $tmp
  if ((Get-FileHash $tmp -Algorithm SHA256).Hash.ToLower() -ne $expected) { Remove-Item $tmp; throw 'moot: checksum mismatch' }
  Move-Item -Force $tmp $exe
}
Write-Host "moot installed at $exe (use this path in the next commands)"
function global:moot { & $exe @args }
