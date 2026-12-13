<#
.SYNOPSIS
Insert permanent GitHub attachment URLs into the documentation without committing image binaries.
.PARAMETER Manifest
JSON object mapping overview, agentterm-dark, midnight, dracula, nord, light and theme-picker to uploaded URLs.
#>
[CmdletBinding()]
param([Parameter(Mandatory=$true)][string]$Manifest)
$ErrorActionPreference='Stop'
$root=Split-Path $PSScriptRoot -Parent
$assets=Get-Content -LiteralPath $Manifest -Raw | ConvertFrom-Json
$ids=@('overview','agentterm-dark','midnight','dracula','nord','light','theme-picker')
$urls=@{}
foreach($id in $ids){
 $url=[string]$assets.$id
 if($url -notmatch '^https://github\.com/(user-attachments/assets/[0-9a-fA-F-]+|HarryLexvb/AgentTerm/assets/[0-9]+/[0-9a-fA-F-]+)$'){
  throw "Missing or unsupported permanent GitHub attachment URL for '$id'. Nothing was written."
 }
 $urls[$id]=$url
}
$utf8=New-Object System.Text.UTF8Encoding($false)
foreach($relative in @('README.md','docs/VISUAL_TOUR.md')){
 $file=Join-Path $root $relative
 $text=[IO.File]::ReadAllText($file)
 foreach($id in $ids){
  $pattern='(?s)<!-- screenshot: '+[regex]::Escape($id)+' -->(?:\s*<!-- asset:start -->.*?<!-- asset:end -->)?'
  $block="<!-- screenshot: $id -->`n`n<!-- asset:start -->`n![AgentTerm - $id]($($urls[$id]))`n<!-- asset:end -->"
  $text=[regex]::Replace($text,$pattern,[System.Text.RegularExpressions.MatchEvaluator]{param($match) $block})
 }
 [IO.File]::WriteAllText($file,$text,$utf8)
}
Write-Output 'Screenshot URLs updated. No images uploaded and no image files added to source.'
