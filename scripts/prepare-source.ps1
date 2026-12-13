<#
.SYNOPSIS
Create a reviewed source archive from an explicit public-file selection. Does not initialize Git or upload anything.
#>
[CmdletBinding()]
param([string]$OutputDir='')
$ErrorActionPreference='Stop'
$root=[IO.Path]::GetFullPath((Split-Path $PSScriptRoot -Parent))
if(-not $OutputDir){$OutputDir=Join-Path $root 'artifacts/publication'}
$OutputDir=[IO.Path]::GetFullPath($OutputDir)
New-Item -ItemType Directory -Force -Path $OutputDir | Out-Null
$rootFiles=@('README.md','LICENSE','Cargo.toml','Cargo.lock','CHANGELOG.md','CONTRIBUTING.md','SECURITY.md','CODE_OF_CONDUCT.md','THIRD_PARTY_NOTICES.txt','deny.toml','rustfmt.toml','.gitignore','.gitattributes','.editorconfig')
$publicDocs=@('README.md','ARCHITECTURE.md','SECURITY.md','INTEGRATIONS.md','CONFIGURATION.md','DEVELOPMENT.md','INSTALLATION.md','USER_GUIDE.md','COMPATIBILITY.md','DEPENDENCIES.md','VISUAL_TOUR.md','BULK_DELETE.md')
$skipDirs=@('.git','.claude','.codex','target','node_modules','artifacts','__pycache__','.venv','.idea','.vscode')
$files=New-Object 'System.Collections.Generic.List[string]'
function Add-PublicTree([string]$dir){
 foreach($entry in Get-ChildItem -LiteralPath $dir -Force){
  if($entry.Attributes -band [IO.FileAttributes]::ReparsePoint){throw "Refusing linked publication input: $($entry.FullName)"}
  if($entry.PSIsContainer){if($skipDirs -notcontains $entry.Name){Add-PublicTree $entry.FullName};continue}
  if($entry.Name -match '^(CLAUDE|AGENTS|GEMINI)\.md$|^\.env($|\.)|^\.mcp\.json$|^\.claude\.json$|copilot-instructions\.md$'){continue}
  if($entry.Extension -match '^\.(exe|pdb|db|sqlite|sqlite3|log|zip|pem|key|pyc)$'){continue}
  $files.Add($entry.FullName)
 }
}
foreach($name in $rootFiles){$path=Join-Path $root $name;if(-not(Test-Path -LiteralPath $path -PathType Leaf)){throw "Missing publication file: $name"};$files.Add($path)}
foreach($name in $publicDocs){$path=Join-Path $root "docs/$name";if(-not(Test-Path -LiteralPath $path -PathType Leaf)){throw "Missing documentation: $name"};$files.Add($path)}
foreach($dir in @('src','tests','examples','scripts','.github','tools')){Add-PublicTree (Join-Path $root $dir)}
$metadata=[IO.File]::ReadAllText((Join-Path $root 'Cargo.toml'))
if($metadata -notmatch '(?m)^license\s*=\s*"MIT"\s*$'){throw 'Expected declared MIT license'}
$version=[regex]::Match($metadata,'(?m)^version\s*=\s*"([^"]+)"').Groups[1].Value
$archive=Join-Path $OutputDir "AgentTerm-source-$version.zip"
if(Test-Path -LiteralPath $archive){throw "Archive already exists; choose a fresh output directory: $archive"}
$manifest=@()
$badAttribution='(?im)^(?:Co-Authored|Generated)-By:'
foreach($file in ($files | Sort-Object -Unique)){
 $relative=$file.Substring($root.Length+1).Replace('\','/')
 if($relative -match '(^|/)(\.claude|\.codex|CLAUDE\.md|AGENTS\.md|GEMINI\.md|artifacts|target)(/|$)'){throw "Private publication input: $relative"}
 if([IO.Path]::GetExtension($file) -match '^\.(md|rs|ps1|toml|txt|yml|yaml)$'){
  $text=[IO.File]::ReadAllText($file)
  if($text -match $badAttribution){throw "Review development attribution in: $relative"}
  if($text -match '(?i)C:[\\/]Users[\\/]harry(?:[\\/])'){throw "Review machine-private path in: $relative"}
  if($text -match '-----BEGIN (?:RSA |EC |OPENSSH )?PRIVATE KEY-----|gh[pousr]_[A-Za-z0-9]{36,}|AKIA[0-9A-Z]{16}'){throw "Potential credential in: $relative"}
 }
 $manifest+=[pscustomobject]@{path=$relative;bytes=(Get-Item -LiteralPath $file).Length;sha256=(Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash}
}
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zip=[IO.Compression.ZipFile]::Open($archive,[IO.Compression.ZipArchiveMode]::Create)
try {foreach($row in $manifest){[void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($zip,(Join-Path $root $row.path),$row.path,[IO.Compression.CompressionLevel]::Optimal)}} finally {$zip.Dispose()}
$utf8=New-Object System.Text.UTF8Encoding($false)
[IO.File]::WriteAllText((Join-Path $OutputDir 'source-manifest.json'),(ConvertTo-Json -InputObject $manifest -Depth 4),$utf8)
Write-Output "Prepared $($manifest.Count) public files: $archive"
Write-Output 'No Git history, private instructions, local data, image binaries or uploads were included.'
