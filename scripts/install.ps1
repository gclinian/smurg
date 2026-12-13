# Installs the `smurg` command on Windows. One line, in PowerShell:
#
#   irm https://smurg.ai/install.ps1 | iex
#
# What it does:
#   1. finds the newest release (the address GitHub redirects `releases/latest` to), or takes SMURG_VERSION;
#   2. downloads that release's `smurg-X.Y.Z-windows-x64.zip` and its `SHA256SUMS`, and stops unless the file's
#      SHA-256 is the one listed (no entry or another sum: nothing is installed);
#   3. runs the downloaded `smurg version` and stops unless it answers with that version;
#   4. puts it at <dir>\smurg.exe, and adds <dir> to your PATH (the one of your account, not the computer's)
#      when it is not on it.
# It writes <dir>\smurg.exe, the PATH of your account and a temporary folder, nothing else: no administrator
# rights, no package, no service. It contacts the release address and nothing else.
#
# Settings (environment variables; in PowerShell: `$env:SMURG_VERSION = '0.9.1'` before the line):
#   SMURG_VERSION       the version to install, X.Y.Z (default: the newest release)
#   SMURG_INSTALL_DIR   where `smurg.exe` goes (default: %USERPROFILE%\.local\bin)
#   SMURG_NO_PATH       set to leave the PATH of your account as it is
#   SMURG_UPDATE        set by `smurg update` to the version that runs: nothing is installed unless the release
#                       is newer, and the closing lines for a first install are left out
#   SMURG_UPDATE_CHECK  with SMURG_UPDATE: only say whether a newer release exists
#   SMURG_RELEASES      the address of the releases (default: https://github.com/gclinian/smurg/releases); another
#                       address must hold the same files at `download/vX.Y.Z/<file>` and redirect `latest` to
#                       `tag/vX.Y.Z`
#
# Only the command is installed. On Linux and macOS the line is `curl -fsSL https://smurg.ai/install.sh | sh`.
#
# Written for Windows PowerShell 5.1 (the one every Windows 10 and 11 has) and PowerShell 7. Everything runs
# from the last lines, so a download that the network cut short runs nothing. The lines it prints are the ones
# of install.sh: `smurg update` reads them.

$SmurgReleasesDefault = 'https://github.com/gclinian/smurg/releases'
# 0.9.1 is the first release with a file for Windows.
$SmurgFirst = @(0, 9, 1)

function Install-Smurg {
  $ErrorActionPreference = 'Stop'
  # The progress display of Windows PowerShell makes a download many times slower.
  $ProgressPreference = 'SilentlyContinue'

  function Say([string]$Line) { Write-Host $Line }
  # Runs a program and gives the first line it prints, or nothing when it does not run or fails. (Under
  # 'Stop', Windows PowerShell would end this script at a program's first line of error output.)
  function First-Line([string]$Program, [string[]]$Arguments) {
    $ErrorActionPreference = 'Continue'
    try { $lines = @(& $Program @Arguments 2>$null) } catch { return $null }
    if ($LASTEXITCODE -ne 0 -or $lines.Count -eq 0) { return $null }
    return "$($lines[0])".Trim()
  }
  # Runs a program without showing what it prints and gives its exit code (-1 when it does not run).
  function Exit-Code([string]$Program, [string[]]$Arguments) {
    $ErrorActionPreference = 'Continue'
    try { & $Program @Arguments *> $null } catch { return -1 }
    return $LASTEXITCODE
  }
  function Is-Version([string]$Text) { return $Text -match '^[0-9]+\.[0-9]+\.[0-9]+$' }
  # True when version $A is above version $B (both X.Y.Z).
  function Is-Newer([string]$A, [string]$B) {
    $x = $A.Split('.') | ForEach-Object { [int]$_ }
    $y = $B.Split('.') | ForEach-Object { [int]$_ }
    for ($i = 0; $i -lt 3; $i++) {
      if ($x[$i] -gt $y[$i]) { return $true }
      if ($x[$i] -lt $y[$i]) { return $false }
    }
    return $false
  }

  $releases = $env:SMURG_RELEASES
  if (-not $releases) { $releases = $SmurgReleasesDefault }
  $releases = $releases.TrimEnd('/')
  $secure = $releases.StartsWith('https://')
  if ($secure) {
    # Windows PowerShell may still start with TLS 1.0.
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
  }
  # https only, unless the releases address itself is another kind (a test).
  function Check-Address([string]$Url) {
    if ($secure -and -not $Url.StartsWith('https://')) { throw "$Url is not an https address" }
  }
  function Fetch([string]$Url, [string]$File) {
    Check-Address $Url
    Invoke-WebRequest -UseBasicParsing -Uri $Url -OutFile $File
  }
  # The address a request for $Url ends at, after every redirect.
  function Final-Address([string]$Url) {
    Check-Address $Url
    $response = Invoke-WebRequest -UseBasicParsing -Uri $Url -Method Head
    $base = $response.BaseResponse
    # Windows PowerShell and PowerShell 7 keep it in different places.
    if ($base.PSObject.Properties['ResponseUri'] -and $base.ResponseUri) { return $base.ResponseUri.AbsoluteUri }
    return $base.RequestMessage.RequestUri.AbsoluteUri
  }

  $dir = $env:SMURG_INSTALL_DIR
  if (-not $dir) {
    if (-not $env:USERPROFILE) { throw 'USERPROFILE is not set: name the folder with SMURG_INSTALL_DIR' }
    $dir = Join-Path $env:USERPROFILE '.local\bin'
  }
  if (-not [IO.Path]::IsPathRooted($dir) -or $dir -notmatch '^([A-Za-z]:[\\/]|\\\\)') {
    throw "SMURG_INSTALL_DIR must be a full path (it is `"$dir`")"
  }
  $dir = $dir.TrimEnd('\', '/')

  # The processor of the computer (a 32-bit PowerShell on a 64-bit Windows names it in the second variable).
  $machine = $env:PROCESSOR_ARCHITEW6432
  if (-not $machine) { $machine = $env:PROCESSOR_ARCHITECTURE }
  switch ($machine) {
    'AMD64' { }
    # Windows on ARM runs x86-64 programs.
    'ARM64' { }
    default { throw "there is no smurg for this processor ($machine): the build is for 64-bit Windows" }
  }
  $target = 'windows-x64'

  $version = $env:SMURG_VERSION
  if ($version) {
    if ($version.StartsWith('v')) { $version = $version.Substring(1) }
    if (-not (Is-Version $version)) { throw "SMURG_VERSION must be like 0.9.1 (it is `"$version`")" }
  } else {
    try { $latest = Final-Address "$releases/latest" }
    catch { throw "the newest release could not be found at $releases/latest ($($_.Exception.Message))" }
    if ($latest -notmatch '/tag/v([^/]+)$') { throw "the newest release could not be read from `"$latest`"" }
    $version = $Matches[1]
    if (-not (Is-Version $version)) { throw "the newest release has no plain version (`"$version`")" }
  }
  $first = $SmurgFirst -join '.'
  if (Is-Newer $first $version) { throw "smurg has files for Windows from $first on, not for $version" }

  # `smurg update`: only a newer release is installed.
  $update = $env:SMURG_UPDATE
  if ($update) {
    if (-not (Is-Version $update)) { throw "SMURG_UPDATE must be like 0.9.1 (it is `"$update`")" }
    if (-not $env:SMURG_VERSION -and -not (Is-Newer $version $update)) {
      Say "Up to date: smurg $update (the newest release is $version)"
      return
    }
    if ($env:SMURG_UPDATE_CHECK) {
      Say "Available: smurg $version (this is $update). To install it: smurg update"
      return
    }
  }

  $name = "smurg-$version-$target"
  $work = Join-Path ([IO.Path]::GetTempPath()) ("smurg-install-" + [Guid]::NewGuid().ToString('N'))
  New-Item -ItemType Directory -Path $work | Out-Null
  try {
    Say "Downloading smurg $version for $target..."
    $zip = Join-Path $work "$name.zip"
    $sums = Join-Path $work 'SHA256SUMS'
    try { Fetch "$releases/download/v$version/$name.zip" $zip }
    catch { throw "$name.zip could not be downloaded from $releases/download/v$version/ ($($_.Exception.Message))" }
    try { Fetch "$releases/download/v$version/SHA256SUMS" $sums }
    catch { throw "SHA256SUMS could not be downloaded from $releases/download/v$version/ ($($_.Exception.Message))" }

    $listed = $null
    foreach ($line in [IO.File]::ReadAllLines($sums)) {
      $parts = $line.Trim() -split '\s+', 2
      if ($parts.Count -eq 2 -and $parts[1].TrimStart('*') -eq "$name.zip") { $listed = $parts[0].ToLowerInvariant(); break }
    }
    if (-not $listed) { throw "SHA256SUMS of $version does not list $name.zip: nothing was installed" }
    $found = (Get-FileHash -Algorithm SHA256 -LiteralPath $zip).Hash.ToLowerInvariant()
    if ($found -ne $listed) {
      throw "the checksum of $name.zip is $found, but SHA256SUMS lists $listed`: nothing was installed"
    }

    try { Expand-Archive -LiteralPath $zip -DestinationPath $work -Force }
    catch { throw "$name.zip could not be unpacked ($($_.Exception.Message))" }
    $new = Join-Path $work "$name\smurg.exe"
    if (-not (Test-Path -LiteralPath $new -PathType Leaf)) { throw "$name.zip has no $name\smurg.exe" }

    # The downloaded program must run here and be the version asked for.
    $said = First-Line $new @('version')
    if (-not $said) {
      throw 'this build of smurg does not run on this computer: nothing was installed'
    }
    if ($said -ne "smurg $version" -and -not $said.StartsWith("smurg $version ")) {
      throw "the downloaded program says `"$said`", not smurg $version`: nothing was installed"
    }

    try { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
    catch { throw "the folder $dir could not be made" }
    $exe = Join-Path $dir 'smurg.exe'
    $had = Test-Path -LiteralPath $exe
    # What an earlier install set aside (a program that still ran then).
    Get-ChildItem -LiteralPath $dir -Filter 'smurg.exe.*.old' -ErrorAction SilentlyContinue |
      ForEach-Object { Remove-Item -LiteralPath $_.FullName -Force -ErrorAction SilentlyContinue }
    # A copy beside the old one, then renames: Windows does not let a file that runs be written or replaced,
    # but it lets it be renamed. The old file is set aside (a daemon that runs it is not disturbed) and removed
    # now when nothing runs it, else by the next install.
    $part = Join-Path $dir (".smurg.$PID.part")
    try { Copy-Item -LiteralPath $new -Destination $part -Force }
    catch { throw "$dir is not writable" }
    $old = $null
    if ($had) {
      $old = Join-Path $dir ("smurg.exe." + [Guid]::NewGuid().ToString('N').Substring(0, 8) + ".old")
      try { Move-Item -LiteralPath $exe -Destination $old -Force }
      catch {
        Remove-Item -LiteralPath $part -Force -ErrorAction SilentlyContinue
        throw "$exe could not be replaced ($($_.Exception.Message))"
      }
    }
    try { Move-Item -LiteralPath $part -Destination $exe -Force }
    catch {
      if ($old) { Move-Item -LiteralPath $old -Destination $exe -Force -ErrorAction SilentlyContinue }
      Remove-Item -LiteralPath $part -Force -ErrorAction SilentlyContinue
      throw "$exe could not be replaced ($($_.Exception.Message))"
    }
    if ($old) { Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue }

    Say "Installed: $exe ($said)"
    # `smurg update` says the rest itself: it knows the daemon and its sessions.
    if ($update) { return }

    $agent = [bool]$env:CLAUDECODE
    # `smurg status` answers 0 only when a daemon runs (3 when none does).
    if ($had) {
      if ((Exit-Code $exe @('status')) -eq 0) {
        Say ''
        if ($agent) {
          Say 'A smurg daemon is running. It stays the version it was started as. Ask your user before'
          Say 'restarting it: smurg setup says how.'
        } else {
          Say 'A smurg daemon is running. It stays the version it was started as. To use this one, stop it'
          Say '(smurg stop: its sessions end) and start it again.'
        }
      }
    }

    # The PATH of this account, as the registry holds it (names like %USERPROFILE% stay names).
    $same = { param($a, $b) $a.TrimEnd('\', '/') -ieq $b.TrimEnd('\', '/') }
    $key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
    $kept = "$($key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames))"
    $onAccount = $false
    foreach ($entry in $kept.Split(';')) {
      if ($entry -and (& $same ([Environment]::ExpandEnvironmentVariables($entry)) $dir)) { $onAccount = $true }
    }
    $onNow = $false
    foreach ($entry in "$env:Path".Split(';')) {
      if ($entry -and (& $same $entry $dir)) { $onNow = $true }
    }
    if (-not $onAccount -and -not $onNow -and $env:SMURG_NO_PATH) {
      Say ''
      Say "$dir is not on your PATH: use the full path $exe, or add the folder to your PATH."
    } elseif (-not $onAccount -and -not $onNow) {
      $value = if ($kept) { $kept.TrimEnd(';') + ';' + $dir } else { $dir }
      $key.SetValue('Path', $value, [Microsoft.Win32.RegistryValueKind]::ExpandString)
      # Programs that run are told about a change by a message that this call sends (the name is of no use).
      [Environment]::SetEnvironmentVariable('SMURG_PATH_CHANGED', $null, 'User')
      $env:Path = "$env:Path".TrimEnd(';') + ';' + $dir
      Say ''
      Say "Added to the PATH of your account: $dir"
      Say 'A terminal that is open now does not see it: open a new one, or use the full path'
      Say "$exe until then."
    } elseif (-not $onNow) {
      $env:Path = "$env:Path".TrimEnd(';') + ';' + $dir
    }
    $key.Close()
    $firstFound = Get-Command smurg -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($firstFound -and -not (& $same (Split-Path -Parent $firstFound.Source) $dir)) {
      Say ''
      Say "Another smurg comes first on your PATH: $($firstFound.Source)"
    }

    Say ''
    if ($agent) {
      Say "Next (for an agent): run $exe setup and do what its Next line says;"
      Say "run it again after each step. The guide: $exe skills get smurg --reference references/setup.md"
    } else {
      Say "Next: $exe setup   (it starts smurg, logs this computer in and says what is left)"
      Say 'Or paste the install line into your agent: it runs smurg setup for you.'
    }
    Say 'The guide: https://github.com/gclinian/smurg#readme'
  } finally {
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
  }
}

# `smurg update` and a run from a file end with an exit code; pasted into a terminal (`irm ... | iex`) the
# script must not end that terminal.
if ($env:SMURG_UPDATE -or $PSCommandPath) {
  try {
    # What `smurg update` reads is UTF-8, whatever the console's code page is. (Without a console
    # there is nothing to set.)
    try { [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false } catch { }
    Install-Smurg
    exit 0
  } catch {
    [Console]::Error.WriteLine("smurg install: $($_.Exception.Message)")
    exit 1
  }
} else {
  try { Install-Smurg } catch { throw "smurg install: $($_.Exception.Message)" }
}
