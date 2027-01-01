# Real installers on a Windows runner, one at a time.
param([string]$Since)
$ErrorActionPreference = 'Stop'
$work = Join-Path $env:RUNNER_TEMP 'work'
New-Item -ItemType Directory -Force $work | Out-Null
Set-Location $work
$script:bad = 0

function Changes([string[]]$arguments) {
  $json = & $Since @arguments --json --no-save | Out-String | ConvertFrom-Json
  # Defender updates itself whenever it likes, also in the middle of this test, and since is right to say so.
  @($json.changes | ForEach-Object { "$($_.source)/$($_.name)" } | Where-Object { $_ -notin 'updates/Defender definitions', 'startup/KslD' } | Sort-Object)
}
function Mark([string]$name) { Start-Sleep 2; Set-Content "$work\$name" 'x'; Start-Sleep 2 }
function Expect([string]$title, [string[]]$want, [string[]]$arguments) {
  $got = Changes $arguments
  if (($got -join ' ') -eq (($want | Sort-Object) -join ' ')) { Write-Host "ok   ${title}: $want" }
  else {
    Write-Host "FAIL ${title}: expected [$want] got [$got]"
    & $Since @arguments --all --why --no-save
    $script:bad = 1
  }
}

Write-Host '-- since 30d'
& $Since 30d --no-save
Write-Host '-- timings'
& $Since yesterday --no-save --timings | Out-Null

# A program with DLLs next to it, first in PATH.
$from = 'C:\Strawberry\c\bin'
New-Item -ItemType Directory -Force "$work\bin" | Out-Null
Copy-Item "$from\openssl.exe", "$from\libssl*.dll", "$from\libcrypto*.dll" "$work\bin"
Rename-Item "$work\bin\openssl.exe" 'fetch.exe'
Get-ChildItem "$work\bin" | Select-Object -ExpandProperty Name
$env:PATH = "$work\bin;$env:PATH"

Mark 'start1'
Expect 'nothing yet' @() @('.\start1')
& $Since .\start1 | Out-Null

npm install -g --silent cowsay | Out-Null
Expect 'npm install -g' @('npm/cowsay') @('.\start1')
Expect 'since cowsay' @('npm/cowsay') @('.\start1', 'cowsay')
Write-Host '-- since .\start1 cowsay'; & $Since .\start1 cowsay --no-save

Mark 'start2'
$dll = Get-Item "$work\bin\libcrypto*.dll" | Select-Object -First 1
$bytes = [IO.File]::ReadAllBytes($dll.FullName)
[IO.File]::WriteAllBytes($dll.FullName, $bytes)
Write-Host '-- since .\start2 fetch'; & $Since .\start2 fetch --no-save
Expect 'a changed DLL' @("file/$($dll.Name)") @('.\start2', 'fetch')

Mark 'start3'
choco install -y --no-progress fzf | Out-Null
Write-Host '-- choco'; & $Since .\start3 --no-save --why
Expect 'choco install' @('chocolatey/fzf') @('.\start3')
Expect 'since fzf' @('chocolatey/fzf') @('.\start3', 'fzf')

Mark 'start4'
Add-Content "$HOME\.gitconfig" "[alias]`n`tst = status"
[Environment]::SetEnvironmentVariable('SINCE_TEST_TOKEN', 'hunter2hunter2', 'User')
[Environment]::SetEnvironmentVariable('Path', [Environment]::GetEnvironmentVariable('Path', 'User') + ";$work\bin", 'User')
Write-Host '-- config, PATH and variables'; & $Since .\start4 --no-save --all --why
$text = & $Since .\start4 --no-save --all --why | Out-String
if ($text -match 'hunter2') { Write-Host 'FAIL a secret from the registry'; $script:bad = 1 }
if ($text -notmatch '\.gitconfig') { Write-Host 'FAIL .gitconfig is missing'; $script:bad = 1 }
if ($text -notmatch 'PATH') { Write-Host 'FAIL PATH is missing'; $script:bad = 1 }

# An installer that writes to the uninstall list.
Mark 'start5'
$setup = "$work\7z.msi"
Invoke-WebRequest 'https://www.7-zip.org/a/7z2501-x64.msi' -OutFile $setup
Start-Process msiexec -ArgumentList "/i `"$setup`" /qn INSTALLDIR=`"$work\7z`"" -Wait
Write-Host '-- msi'; & $Since .\start5 --no-save --why
$text = & $Since .\start5 --no-save | Out-String
if ($text -notmatch '7-Zip') { Write-Host 'FAIL the MSI is missing'; $script:bad = 1 }

# Scoop, in its own folder.
Mark 'start6'
$env:SCOOP = "$work\scoop"
Invoke-RestMethod https://get.scoop.sh -OutFile "$work\scoop.ps1"
& "$work\scoop.ps1" -RunAsAdmin -ScoopDir $env:SCOOP | Out-Null
$env:PATH = "$env:SCOOP\shims;$env:PATH"
scoop install ripgrep | Out-Null
Mark 'start7'
scoop install fd | Out-Null
Write-Host '-- scoop'; & $Since .\start7 --no-save --why
Expect 'scoop install' @('scoop/fd') @('.\start7')
Expect 'since fd' @('scoop/fd') @('.\start7', 'fd')
Write-Host '-- since .\start6 rg'; & $Since .\start6 rg --no-save

& $Since yesterday --no-save --timings | Out-Null
exit $script:bad
