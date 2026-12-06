# Writes the winget manifests of a release (package 1nstntKaRma.Choppy) into <Out>\manifests\1\1nstntKaRma\Choppy\<v>,
# the folder layout of microsoft/winget-pkgs. winget downloads the release zip, checks its SHA-256, extracts it and
# runs bin\Choppy.exe --install (build.ps1 -Shell Update, per user, no window); Windows' list of apps tells it the
# installed version (build.ps1 writes Choppy's entry there).
#   .github\winget.ps1 -Version 2.06 -Zip Choppy-v2.06.zip -Out winget
param(
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][string]$Zip,
    [Parameter(Mandatory)][string]$Out,
    [string]$Repo = '1nstntKaRma/Choppy'
)
$ErrorActionPreference = 'Stop'
$id = '1nstntKaRma.Choppy'
$schema = '1.10.0'
$owner = $Repo.Split('/')[0]
$sha = (Get-FileHash -LiteralPath $Zip -Algorithm SHA256).Hash
$url = "https://github.com/$Repo/releases/download/v$Version/Choppy-v$Version.zip"
$dir = Join-Path $Out "manifests\1\$owner\Choppy\$Version"
New-Item -ItemType Directory -Force $dir | Out-Null

function Write-Manifest([string]$Name, [string]$Type, [string]$Body) {
    $text = "# yaml-language-server: `$schema=https://aka.ms/winget-manifest.$Type.$schema.schema.json`n`n" +
        "PackageIdentifier: $id`nPackageVersion: `"$Version`"`n" + $Body.Trim() + "`nManifestType: $Type`nManifestVersion: $schema`n"
    # UTF-8 without a byte order mark, LF
    [IO.File]::WriteAllText((Join-Path $dir $Name), $text.Replace("`r`n", "`n"), (New-Object Text.UTF8Encoding $false))
}

Write-Manifest "$id.yaml" 'version' @"
DefaultLocale: en-US
"@

Write-Manifest "$id.installer.yaml" 'installer' @"
Platform:
- Windows.Desktop
MinimumOSVersion: 10.0.0.0
InstallerType: zip
NestedInstallerType: exe
NestedInstallerFiles:
- RelativeFilePath: bin\Choppy.exe
Scope: user
InstallModes:
- silent
- silentWithProgress
InstallerSwitches:
  Silent: --install
  SilentWithProgress: --install
UpgradeBehavior: install
ProductCode: Choppy
ReleaseDate: $(Get-Date -Format 'yyyy-MM-dd')
AppsAndFeaturesEntries:
- DisplayName: Choppy
  Publisher: $owner
  ProductCode: Choppy
Installers:
- Architecture: x64
  InstallerUrl: $url
  InstallerSha256: $sha
"@

Write-Manifest "$id.locale.en-US.yaml" 'defaultLocale' @"
PackageLocale: en-US
Publisher: $owner
PublisherUrl: https://github.com/$owner
PublisherSupportUrl: https://github.com/$Repo/issues
PackageName: Choppy
PackageUrl: https://github.com/$Repo
License: MIT
LicenseUrl: https://github.com/$Repo/blob/main/LICENSE
ShortDescription: Copies and moves files with everything that matters in one plain, dark window.
Description: |-
  Choppy copies and moves files and shows everything that matters in one dark window: from where to where, how far
  along it is, the speed now and on average, the time elapsed and remaining, and the file in flight. It can take over
  Ctrl+V and drag and drop of files in Explorer, or stay on the right-click menu only. Per user, no administrator
  rights; it updates itself.
Tags:
- copy
- file-copy
- move
- explorer
- file-transfer
ReleaseNotesUrl: https://github.com/$Repo/releases/tag/v$Version
"@

Get-ChildItem $dir | ForEach-Object { $_.FullName }
