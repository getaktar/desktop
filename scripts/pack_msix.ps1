<#
.SYNOPSIS
Packages Aktar as an MSIX for the Microsoft Store.

.DESCRIPTION
Puts the release build of aktar.exe, the logos in packaging/msix/Assets, the
widget icon and screenshots in packaging/msix/Widgets, the widgets' names in
17 languages (from src/locales), and
packaging/msix/AppxManifest.xml (filled in from packaging/msix/identity.json
and the version in src-tauri/tauri.conf.json) into
src-tauri/target/msix/Aktar_<version>_x64.msix.

The package is left unsigned: the Store signs it when it's submitted. To
install it on this PC first, pass -SignForTesting, which signs it with a
self-signed certificate made for the purpose (see the instructions printed
at the end).

Needs the Windows SDK (makeappx, makepri, signtool), which comes with the
Visual Studio Build Tools' C++ workload and is on GitHub's Windows runners.

.EXAMPLE
pwsh scripts/pack_msix.ps1 -Build
Builds the release exe (no NSIS installer, with scripts/build.ps1, which
keeps the build machine's paths out of it) and packages it.

.EXAMPLE
pwsh scripts/pack_msix.ps1 -SignForTesting
Packages an exe built earlier and signs it for a local install.
#>
[CmdletBinding()]
param(
    # Runs `scripts/build.ps1 --no-bundle` first.
    [switch]$Build,
    # Signs with a self-signed certificate so the package installs locally.
    [switch]$SignForTesting,
    [string]$ExePath,
    [string]$OutDir
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not $ExePath) { $ExePath = Join-Path $root 'src-tauri\target\release\aktar.exe' }
if (-not $OutDir) { $OutDir = Join-Path $root 'src-tauri\target\msix' }
$packaging = Join-Path $root 'packaging\msix'

function Find-SdkTool([string]$name) {
    $kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
    $tool = Get-ChildItem $kits -Directory -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -match '^10\.' } |
        Sort-Object { [version]$_.Name } -Descending |
        ForEach-Object { Join-Path $_.FullName "x64\$name" } |
        Where-Object { Test-Path $_ } |
        Select-Object -First 1
    if (-not $tool) { throw "$name not found. Install the Windows SDK (Visual Studio Build Tools, C++ workload)." }
    $tool
}

function Invoke-Tool([string]$tool, [string[]]$arguments) {
    & $tool @arguments | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "$(Split-Path -Leaf $tool) failed with exit code $LASTEXITCODE" }
}

if ($Build) {
    & (Join-Path $PSScriptRoot 'build.ps1') --no-bundle
}
if (-not (Test-Path $ExePath)) { throw "No build at $ExePath. Run with -Build, or scripts/build.ps1 first." }
# Whatever built it, nothing goes into a package with the build machine's
# user name in it.
& (Join-Path $PSScriptRoot 'check_binary.ps1') -Path $ExePath

# The Store wants four-part versions ending in .0: 0.1.1 -> 0.1.1.0.
$config = Get-Content (Join-Path $root 'src-tauri\tauri.conf.json') -Raw -Encoding UTF8 | ConvertFrom-Json
$version = "$($config.version -replace '[-+].*$', '').0"
$identity = Get-Content (Join-Path $packaging 'identity.json') -Raw -Encoding UTF8 | ConvertFrom-Json

function ConvertTo-XmlText([string]$text) { [System.Security.SecurityElement]::Escape($text) }

# Staging: exactly what goes into the package.
$stage = Join-Path $OutDir 'stage'
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Force $stage | Out-Null
Copy-Item $ExePath (Join-Path $stage 'aktar.exe')
Copy-Item (Join-Path $packaging 'Assets') (Join-Path $stage 'Assets') -Recurse
# The Widgets Board's icon and screenshots (the widget extension in the
# manifest).
Copy-Item (Join-Path $packaging 'Widgets') (Join-Path $stage 'Widgets') -Recurse

# The widgets' names and descriptions, which the manifest takes from
# ms-resource:, in each language the package declares: Strings\<language>\
# Resources.resw, from the app's own translations (src/locales).
$widgetStrings = [ordered]@{
    'WidgetRecentUploadsName' = 'Recent Uploads'
    'WidgetRecentUploadsDescription' = 'Your latest uploads. Click one to copy its link.'
    'WidgetQuickUploadName' = 'Quick Upload'
    'WidgetQuickUploadDescription' = 'Upload the clipboard, capture the screen or record it.'
    'WidgetStorageName' = 'Storage'
    'WidgetStorageDescription' = 'Files and bytes uploaded this month per destination, with the estimated cost.'
}
$localeFiles = [ordered]@{
    'en-US' = 'en'; 'tr-TR' = 'tr'; 'de-DE' = 'de'; 'fr-FR' = 'fr'; 'es-ES' = 'es'; 'pt-BR' = 'pt-BR'
    'ja-JP' = 'ja'; 'zh-Hans' = 'zh-Hans'; 'zh-Hant' = 'zh-Hant'; 'ko-KR' = 'ko'; 'it-IT' = 'it'; 'nl-NL' = 'nl'
    'pl-PL' = 'pl'; 'ru-RU' = 'ru'; 'uk-UA' = 'uk'; 'id-ID' = 'id'; 'vi-VN' = 'vi'
}
foreach ($language in $localeFiles.Keys) {
    # Read key by key: Windows PowerShell's ConvertFrom-Json can't load the
    # tables, whose keys differ only in case ("API Key", "API key").
    $table = Get-Content (Join-Path $root "src\locales\$($localeFiles[$language]).json") -Raw -Encoding UTF8
    $lines = @(
        '<?xml version="1.0" encoding="utf-8"?>'
        '<root>'
        '  <resheader name="resmimetype"><value>text/microsoft-resx</value></resheader>'
        '  <resheader name="version"><value>2.0</value></resheader>'
        '  <resheader name="reader"><value>System.Resources.ResXResourceReader, System.Windows.Forms, Version=4.0.0.0, Culture=neutral, PublicKeyToken=b77a5c561934e089</value></resheader>'
        '  <resheader name="writer"><value>System.Resources.ResXResourceWriter, System.Windows.Forms, Version=4.0.0.0, Culture=neutral, PublicKeyToken=b77a5c561934e089</value></resheader>'
    )
    foreach ($name in $widgetStrings.Keys) {
        $key = $widgetStrings[$name]
        $found = [regex]::Match($table, '"' + [regex]::Escape($key) + '"\s*:\s*("(?:[^"\\]|\\.)*")')
        $value = if ($found.Success) { $found.Groups[1].Value | ConvertFrom-Json } else { $key }
        $lines += "  <data name=`"$name`" xml:space=`"preserve`"><value>$(ConvertTo-XmlText $value)</value></data>"
    }
    $lines += '</root>'
    $folder = Join-Path $stage "Strings\$language"
    New-Item -ItemType Directory -Force $folder | Out-Null
    [IO.File]::WriteAllText((Join-Path $folder 'Resources.resw'), ($lines -join "`r`n"), (New-Object Text.UTF8Encoding $false))
}
$manifest = Get-Content (Join-Path $packaging 'AppxManifest.xml') -Raw -Encoding UTF8
$values = [ordered]@{
    '{{IDENTITY_NAME}}' = ConvertTo-XmlText $identity.name
    '{{PUBLISHER}}' = ConvertTo-XmlText $identity.publisher
    '{{PUBLISHER_DISPLAY_NAME}}' = ConvertTo-XmlText $identity.publisherDisplayName
    '{{VERSION}}' = $version
}
foreach ($placeholder in $values.Keys) { $manifest = $manifest.Replace($placeholder, $values[$placeholder]) }
[IO.File]::WriteAllText((Join-Path $stage 'AppxManifest.xml'), $manifest, (New-Object Text.UTF8Encoding $false))

# resources.pri lets Windows pick the logo for each size and display scale,
# and the widgets' names for the display language.
$makepri = Find-SdkTool 'makepri.exe'
$priConfig = Join-Path $OutDir 'priconfig.xml'
Invoke-Tool $makepri @('createconfig', '/cf', $priConfig, '/dq', 'en-US', '/pv', '10.0.0', '/o')
# One resources.pri with every language and scale in it. The default config
# splits them into resources.language-*.pri and resources.scale-*.pri for
# resource packages in a bundle, which a single .msix never loads: the
# widgets' names would only be there in English.
$priXml = [xml](Get-Content $priConfig -Raw -Encoding UTF8)
$priPackaging = $priXml.resources.SelectSingleNode('packaging')
if ($priPackaging) { [void]$priXml.resources.RemoveChild($priPackaging) }
$priXml.Save($priConfig)
Invoke-Tool $makepri @('new', '/pr', $stage, '/cf', $priConfig, '/mn', (Join-Path $stage 'AppxManifest.xml'), '/of', (Join-Path $stage 'resources.pri'), '/o')

$package = Join-Path $OutDir "Aktar_${version}_x64.msix"
Invoke-Tool (Find-SdkTool 'makeappx.exe') @('pack', '/d', $stage, '/p', $package, '/o')

if ($SignForTesting) {
    # The certificate's subject has to match the manifest's Publisher.
    $certificate = Get-ChildItem Cert:\CurrentUser\My |
        Where-Object { $_.Subject -eq $identity.publisher -and $_.FriendlyName -eq 'Aktar MSIX test signing' } |
        Select-Object -First 1
    if (-not $certificate) {
        $certificate = New-SelfSignedCertificate -Type Custom -Subject $identity.publisher `
            -KeyUsage DigitalSignature -FriendlyName 'Aktar MSIX test signing' `
            -CertStoreLocation Cert:\CurrentUser\My `
            -TextExtension @('2.5.29.37={text}1.3.6.1.5.5.7.3.3', '2.5.29.19={text}')
    }
    Invoke-Tool (Find-SdkTool 'signtool.exe') @('sign', '/fd', 'SHA256', '/sha1', $certificate.Thumbprint, $package)
    $cer = Join-Path $OutDir 'Aktar-test-signing.cer'
    Export-Certificate -Cert $certificate -FilePath $cer | Out-Null
    Write-Host ''
    Write-Host 'To install it on this PC, trust the test certificate once (as administrator):'
    Write-Host "  Import-Certificate -FilePath `"$cer`" -CertStoreLocation Cert:\LocalMachine\TrustedPeople"
    Write-Host 'then open the .msix, or run:'
    Write-Host "  Add-AppxPackage `"$package`""
}

Write-Host ''
Write-Host "Package: $package"
