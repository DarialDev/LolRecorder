# Builds the program and its installer: target\installer\LolRecorder-Setup.exe
param(
    # Extra options for cargo and for the Inno Setup compiler, to try things out.
    [string[]]$Cargo = @(),
    [string[]]$Inno = @(),
    [string]$Output = 'target\installer'
)
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path $PSScriptRoot)

$compiler = @(
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $compiler) { throw 'Inno Setup 6 is missing: winget install JRSoftware.InnoSetup' }

cargo build --release --locked -p lolrec-app @Cargo
if ($LASTEXITCODE) { throw 'The build failed' }

$packages = cargo tree --locked -p lolrec-app -e normal --prefix none --format '{p}' | Sort-Object -Unique
if ($LASTEXITCODE) { throw 'Could not list the dependencies' }
$version = ($packages | Select-String '^lolrec-app v(\S+)').Matches[0].Groups[1].Value

# The licences of everything inside the program travel with it.
$staging = 'target\installer\files'
New-Item -ItemType Directory -Force $staging | Out-Null
Copy-Item target\release\LolRecorder.exe $staging
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { "$env:USERPROFILE\.cargo" }
$text = @((Get-Content -Raw -Encoding UTF8 LICENSE), (Get-Content -Raw -Encoding UTF8 crates\app\icons\LICENSES.md))
foreach ($package in $packages) {
    if ($package -match 'lolrec-' -or $package -notmatch '^(\S+) v(\S+)') { continue }
    $name = "$($Matches[1])-$($Matches[2])"
    $files = @(Get-ChildItem "$cargoHome\registry\src\*\$name\*" -File | Where-Object Name -match '^(licen[sc]e|copying|notice)')
    if (-not $files) { throw "No licence found for $name" }
    foreach ($file in $files) { $text += "$name, $($file.Name)`r`n`r`n" + (Get-Content -Raw -Encoding UTF8 $file.FullName) }
}
[IO.File]::WriteAllText("$PWD\$staging\LICENCIAS.txt", ($text -join ("`r`n" + '=' * 78 + "`r`n`r`n")))

& $compiler /Qp "/DAppVersion=$version" "/DSource=$PWD\$staging" "/O$Output" @Inno installer\LolRecorder.iss
if ($LASTEXITCODE) { throw 'The installer could not be built' }
"$version  $((Get-Item "$Output\LolRecorder-Setup.exe").Length) bytes"
