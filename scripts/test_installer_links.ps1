# Tries the uninstaller's MakerWorld-links fallback (packaging/windows/nudl.iss `LinksOffByHand`) for real, without
# touching an installed nudl or the real `bambustudio` keys: a test build of the installer with its own name, AppId
# and registry keys (HKCU\Software\nudl-iss-test), whose nudl-gui.exe is a stand-in that fails, so the uninstaller
# falls back on doing it by hand. Three cases: another app's key saved (it must come back and nudl's state go; nudl's
# key in today's `--makerworld-link` form), another nudl that still exists (left alone), and a nudl that is gone (its
# key, in the older `"<exe>" "%1"` form, goes).
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts\test_installer_links.ps1
#
# Needs Inno Setup 6 (ISCC.exe on PATH or in %LOCALAPPDATA%\Programs\Inno Setup 6). Prints PASS/FAIL per case and
# exits 1 on a failure.

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$work = Join-Path ([IO.Path]::GetTempPath()) ("nudl-iss-test-" + [Guid]::NewGuid().ToString('N').Substring(0, 8))
$root = 'Software\nudl-iss-test'
$classes = "$root\Classes"
$nudlKey = "$root\nudl"
$hk = 'Registry::HKEY_CURRENT_USER'

$iscc = (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source
if (-not $iscc) { $iscc = Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe' }
if (-not (Test-Path $iscc)) { throw 'Inno Setup 6 not found' }

# The stand-ins: an exe that fails on `--makerworld-links off` (where.exe answers unknown options with exit 2).
$stage = Join-Path $work 'stage'
New-Item -ItemType Directory -Force $stage | Out-Null
foreach ($name in 'nudl-gui.exe', 'nudl.exe', 'nudl-bridge.exe') {
    Copy-Item "$env:SystemRoot\System32\where.exe" (Join-Path $stage $name)
}
Copy-Item (Join-Path $repo 'LICENSE.md'), (Join-Path $repo 'NOTICE') $stage

$out = Join-Path $work 'out'
& $iscc /Qp /DAppVersion=0.0.0-linktest /DVersionNumbers=0.0.0.0 "/DSourceDir=$stage" "/DOutputDir=$out" `
    /DAppName=nudl-linktest '/DAppIdValue={{5E0C2B7A-4F1D-4C8E-9A3B-7D2E6F1A0B9C}' "/DLinkClasses=$classes" `
    /DLinkScheme=bambustudio "/DNudlKey=$nudlKey" /DLinkTest=1 (Join-Path $repo 'packaging\windows\nudl.iss') | Out-Null
if ($LASTEXITCODE -ne 0) { throw "ISCC failed ($LASTEXITCODE)" }
$setup = Get-ChildItem $out -Filter '*-setup.exe' | Select-Object -First 1

function Set-Command($key, $command) {
    New-Item -Force "$hk\$key\shell\open\command" | Out-Null
    Set-ItemProperty "$hk\$key" -Name 'URL Protocol' -Value ''
    Set-ItemProperty "$hk\$key\shell\open\command" -Name '(default)' -Value $command
}

function Get-Command($key) {
    $k = Get-Item "$hk\$key\shell\open\command" -ErrorAction SilentlyContinue
    if ($k) { $k.GetValue('') } else { $null }
}

# Installs, lets `seed` write the keys (it gets the install folder), uninstalls, and gives the log.
function Invoke-Cycle($name, [scriptblock]$seed) {
    Remove-Item -Recurse -Force "$hk\$root" -ErrorAction SilentlyContinue
    $dir = Join-Path $work "app-$name"
    Start-Process $setup.FullName -Wait -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/DIR=$dir", `
        '/MERGETASKS=!openwith,!bridge,!desktopicon', "/LOG=$work\install-$name.log"
    & $seed $dir
    $log = "$work\uninstall-$name.log"
    Start-Process (Join-Path $dir 'unins000.exe') -Wait -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', "/LOG=$log"
    # The uninstaller runs a copy of itself from %TEMP%: wait for it to finish.
    $until = (Get-Date).AddSeconds(60)
    while ((Test-Path (Join-Path $dir 'unins000.exe')) -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 300 }
    Start-Sleep -Seconds 1
    Get-Content $log -ErrorAction SilentlyContinue | Where-Object { $_ -match 'nudl:' }
}

$failed = 0
function Check($case, $what, $ok) {
    if ($ok) { Write-Output "PASS $case`: $what" } else { Write-Output "FAIL $case`: $what"; $script:failed++ }
}

try {
    # 1. OrcaSlicer's key was saved when the option went on; the app's "off" cannot run.
    $orca = '"C:\Orca\orca-slicer.exe" "%1"'
    $log = Invoke-Cycle 'saved' {
        param($dir)
        # Today's form, with the marker.
        Set-Command "$classes\bambustudio" ('"' + (Join-Path $dir 'nudl-gui.exe') + '" --makerworld-link "%1"')
        Set-Command "$nudlKey\MakerWorldLinks\Saved" $orca
        Set-ItemProperty "$hk\$nudlKey\MakerWorldLinks\Saved" -Name '(default)' -Value 'URL:OrcaSlicer'
        New-Item -Force "$hk\$nudlKey\MakerWorldLinks\Saved\DefaultIcon" | Out-Null
        Set-ItemProperty "$hk\$nudlKey\MakerWorldLinks\Saved\DefaultIcon" -Name '(default)' -Value 'orca.ico'
        Set-ItemProperty "$hk\$nudlKey\MakerWorldLinks" -Name 'Enabled' -Value 1 -Type DWord
    }
    $log | ForEach-Object { Write-Output "  log: $_" }
    Check 'saved' 'Orca gets the links back' ((Get-Command "$classes\bambustudio") -eq $orca)
    Check 'saved' 'with its URL Protocol, name and icon' (
        ((Get-Item "$hk\$classes\bambustudio").GetValue('URL Protocol') -eq '') -and
        ((Get-Item "$hk\$classes\bambustudio").GetValue('') -eq 'URL:OrcaSlicer') -and
        ((Get-Item "$hk\$classes\bambustudio\DefaultIcon").GetValue('') -eq 'orca.ico'))
    Check 'saved' 'nudl state (Enabled, Saved) gone' (-not (Test-Path "$hk\$nudlKey\MakerWorldLinks"))
    Check 'saved' 'empty nudl key gone' (-not (Test-Path "$hk\$nudlKey"))

    # 2. Another nudl that exists (a portable copy) has the links: left alone.
    $other = Join-Path $work 'portable\nudl-gui.exe'
    New-Item -ItemType Directory -Force (Split-Path $other) | Out-Null
    Copy-Item "$env:SystemRoot\System32\where.exe" $other
    $otherCommand = '"' + $other + '" "%1"'
    $log = Invoke-Cycle 'other' {
        param($dir)
        Set-Command "$classes\bambustudio" $otherCommand
        Set-ItemProperty (New-Item -Force "$hk\$nudlKey\MakerWorldLinks").PSPath -Name 'Enabled' -Value 1 -Type DWord
    }
    $log | ForEach-Object { Write-Output "  log: $_" }
    Check 'other' 'the other nudl keeps the links' ((Get-Command "$classes\bambustudio") -eq $otherCommand)
    Check 'other' 'and its setting' ((Get-Item "$hk\$nudlKey\MakerWorldLinks" -ErrorAction SilentlyContinue).GetValue('Enabled') -eq 1)

    # 3. A nudl that is gone has them, nothing saved: its key goes.
    $log = Invoke-Cycle 'gone' {
        param($dir)
        # An older nudl's form, without the marker.
        Set-Command "$classes\bambustudio" '"C:\gone-nudl-folder\nudl-gui.exe" "%1"'
        Set-ItemProperty (New-Item -Force "$hk\$nudlKey\MakerWorldLinks").PSPath -Name 'Enabled' -Value 1 -Type DWord
    }
    $log | ForEach-Object { Write-Output "  log: $_" }
    Check 'gone' 'the dead key goes' (-not (Test-Path "$hk\$classes\bambustudio"))
    Check 'gone' 'nudl state goes' (-not (Test-Path "$hk\$nudlKey"))
}
finally {
    Remove-Item -Recurse -Force "$hk\$root" -ErrorAction SilentlyContinue
    Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
}
if ($failed -gt 0) { exit 1 }
