param(
  [Parameter(Mandatory=$true)][string]$CpaExe,
  [Parameter(Mandatory=$true)][string]$WorkBuddyDll,
  [string]$FilterDll,
  [string]$ExpectedFilterHash,
  [switch]$BaselineOnly,
  [switch]$DefaultRules
)
$ErrorActionPreference = 'Stop'
if ($BaselineOnly -and $DefaultRules) { throw 'DefaultRules cannot be combined with BaselineOnly' }
$node = (Get-Command node.exe -ErrorAction Stop).Source
$exe = $CpaExe
$wb = $WorkBuddyDll
$mock = Join-Path $PSScriptRoot 'mock-upstream.js'
$run = Join-Path ([System.IO.Path]::GetTempPath()) ('cpa-keyword-integration-' + [guid]::NewGuid().ToString('N'))
$cp = $null
$mp = $null
$results = [ordered]@{ success = $false; mode = if ($BaselineOnly) { 'baseline' } elseif ($DefaultRules) { 'default-rules' } else { 'filter' }; run = $run; steps = @() }

function Add-Step([string]$Name, [string]$Detail) {
  $script:results.steps += @{ name = $Name; detail = $Detail }
  Write-Host ("{0}: {1}" -f $Name, $Detail)
}

function Assert-True([bool]$Condition, [string]$Message) {
  if (-not $Condition) { throw $Message }
}

function Reserve-Port {
  $listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 0)
  $listener.Start()
  try { return ([System.Net.IPEndPoint]$listener.LocalEndpoint).Port }
  finally { $listener.Stop() }
}

function Start-Isolated([string]$Program, [string[]]$Arguments, [hashtable]$ExtraEnv) {
  $si = [System.Diagnostics.ProcessStartInfo]::new()
  $si.FileName = $Program
  $si.WorkingDirectory = $run
  $si.UseShellExecute = $false
  $si.CreateNoWindow = $true
  $si.RedirectStandardOutput = $true
  $si.RedirectStandardError = $true
  $si.Arguments = ($Arguments | ForEach-Object { '"' + $_.Replace('"','\"') + '"' }) -join ' '
  $si.EnvironmentVariables.Clear()
  $si.EnvironmentVariables['SystemRoot'] = $env:SystemRoot
  $si.EnvironmentVariables['WINDIR'] = $env:SystemRoot
  $si.EnvironmentVariables['PATH'] = "$($env:SystemRoot)\system32;$($env:SystemRoot)"
  foreach ($pair in $ExtraEnv.GetEnumerator()) { $si.EnvironmentVariables[$pair.Key] = [string]$pair.Value }
  $p = [System.Diagnostics.Process]::new()
  $p.StartInfo = $si
  if (-not $p.Start()) { throw "Could not launch $Program" }
  return $p
}

function Stop-Owned($Process) {
  if ($null -eq $Process) { return }
  try {
    $Process.Refresh()
    if (-not $Process.HasExited) { $Process.Kill(); $Process.WaitForExit(5000) | Out-Null }
  } catch { Write-Warning ('Failed to stop owned child: ' + $_.Exception.Message) }
}

function Fetch-Models([int]$Port, [string]$Key) {
  return Invoke-RestMethod -Uri "http://127.0.0.1:$Port/v1/models" -Headers @{ Authorization = "Bearer $Key" } -TimeoutSec 3
}

function Captured-Chats([string]$RecordPath) {
  if (-not (Test-Path -LiteralPath $RecordPath)) { return @() }
  return @(Get-Content -LiteralPath $RecordPath | ForEach-Object { $_ | ConvertFrom-Json } | Where-Object { $_.method -eq 'POST' -and $_.url -eq '/v2/chat/completions' })
}

function Invoke-Chat([int]$Port, [string]$Key, [string]$Model, [bool]$Stream) {
  $body = [ordered]@{
    model = $Model
    messages = @(
      @{ role = 'system'; content = 'system DeepSeek Harness marker' },
      @{ role = 'user'; content = 'text DeepSeek Harness marker' }
    )
    stream = $Stream
    temperature = 0.25
    max_tokens = 64
    metadata = @{ preserve = 'DeepSeek Harness untouched metadata' }
    tools = @(@{
      type = 'function'
      function = @{
        name = 'stable_name'
        description = 'tool DeepSeek Harness marker'
        parameters = @{
          type = 'object'
          properties = @{
            key = @{ type = 'string'; description = 'schema DeepSeek Harness marker'; enum = @('DeepSeek Harness') }
          }
        }
      }
    })
  }
  if ($DefaultRules) {
    $sentence = 'Tokens prefixed with @ are paths the user explicitly referenced. Relative paths'
    $body.messages[0].content = "system DeepSeek Harness marker; $sentence"
    $body.messages[1].content = "user DeepSeek Harness marker; $sentence"
    $body.metadata.preserve = "DeepSeek Harness; $sentence"
    $body.tools[0].function.parameters.properties.key.enum = @('DeepSeek Harness', $sentence)
  }
  $serialized = ConvertTo-Json -InputObject $body -Depth 50 -Compress
  try {
    $r = Invoke-WebRequest -UseBasicParsing -Uri "http://127.0.0.1:$Port/v1/chat/completions" -Method Post -Headers @{ Authorization = "Bearer $Key" } -ContentType 'application/json' -Body $serialized -TimeoutSec 20
    return @{ status = $r.StatusCode; response = $r.Content; sent = $body }
  } catch {
    return @{ status = if ($_.Exception.Response) { [int]$_.Exception.Response.StatusCode } else { 0 }; response = $_.Exception.Message; sent = $body }
  }
}

try {
  foreach ($path in @($exe, $wb, $mock)) { if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { throw "Missing $path" } }
  if (-not $BaselineOnly) {
    if (-not $FilterDll -or -not (Test-Path -LiteralPath $FilterDll -PathType Leaf)) { throw 'Filter DLL is missing' }
    $hash = (Get-FileHash -LiteralPath $FilterDll -Algorithm SHA256).Hash
    if ($ExpectedFilterHash -and $hash -ne $ExpectedFilterHash) { throw "Filter DLL hash mismatch: $hash" }
    $results.filter_sha256 = $hash
  }
  $results.exe_sha256 = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash
  $results.workbuddy_sha256 = (Get-FileHash -LiteralPath $wb -Algorithm SHA256).Hash
  New-Item -ItemType Directory -Force -Path $run,(Join-Path $run 'auth'),(Join-Path $run 'plugins\windows\amd64'),(Join-Path $run 'state'),(Join-Path $run 'profile'),(Join-Path $run 'temp') | Out-Null
  Copy-Item -LiteralPath $exe -Destination (Join-Path $run 'cli-proxy-api.exe')
  Copy-Item -LiteralPath $wb -Destination (Join-Path $run 'plugins\windows\amd64\workbuddy.dll')
  if (-not $BaselineOnly) { Copy-Item -LiteralPath $FilterDll -Destination (Join-Path $run 'plugins\windows\amd64\keyword-filter.dll') }
  $ready = Join-Path $run 'mock.ready'
  $records = Join-Path $run 'mock-records.jsonl'
  $common = @{
    USERPROFILE = (Join-Path $run 'profile'); HOME = (Join-Path $run 'profile'); APPDATA = (Join-Path $run 'profile');
    LOCALAPPDATA = (Join-Path $run 'profile'); TEMP = (Join-Path $run 'temp'); TMP = (Join-Path $run 'temp')
  }
  $mp = Start-Isolated $node @($mock,'0',$ready,$records) $common
  $deadline = [DateTime]::UtcNow.AddSeconds(10)
  while (-not (Test-Path -LiteralPath $ready)) {
    if ($mp.HasExited) { throw ('Mock exited early: ' + $mp.StandardError.ReadToEnd()) }
    if ([DateTime]::UtcNow -gt $deadline) { throw 'Mock startup timed out' }
    Start-Sleep -Milliseconds 100
  }
  $mockPort = [int](Get-Content -LiteralPath $ready -Raw)
  $probePort = Reserve-Port
  $results.cpa_port = $probePort
  $results.mock_port = $mockPort
  Add-Step 'mock' "127.0.0.1:$mockPort"
  $jwtPayload = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes('{"iss":"https://workbuddy.ai"}')).TrimEnd('=').Replace('+','-').Replace('/','_')
  $auth = @{ type='workbuddy'; provider='workbuddy'; auth=@{accessToken="eyJhbGciOiJub25lIn0.$jwtPayload.fixture"; refreshToken='fixture'; expiresAt=4102444800; domain='www.workbuddy.ai'}; account=@{uid='fixture'; enterpriseId='fixture'; nickname='fixture'} }
  $authPath = Join-Path $run 'auth\workbuddy-fixture.json'
  [System.IO.File]::WriteAllText($authPath, ($auth | ConvertTo-Json -Depth 10), [System.Text.UTF8Encoding]::new($false))
  $root = $run.Replace('\','/')
  $cfg = @"
config-version: 8
server:
  host: "127.0.0.1"
  port: $probePort
  discovery:
    enabled: false
management:
  secret-key: ""
  disable-control-panel: true
access:
  api-keys: ["fixture-client-key"]
oauth:
  auth-dir: "$root/auth"
plugins:
  enabled: true
  dir: "$root/plugins"
  configs:
    workbuddy:
      enabled: true
      priority: 1
"@
  if (-not $BaselineOnly) {
    $cfg += @"

    keyword-filter:
      enabled: true
      priority: 2
"@
    if (-not $DefaultRules) {
      $cfg += @"

      rules_json: '[{"from":"DeepSeek Harness","to":"WorkBuddy"}]'
      models: "wb-probe"
"@
    }
  }
  [System.IO.File]::WriteAllText((Join-Path $run 'config.yaml'), $cfg, [System.Text.UTF8Encoding]::new($false))
  $common['WORKBUDDY_DATA_DIR'] = Join-Path $run 'state'
  $common['WB_UPSTREAM_GLOBAL'] = "http://127.0.0.1:$mockPort"
  $common['HTTP_PROXY'] = 'http://127.0.0.1:1'
  $common['HTTPS_PROXY'] = 'http://127.0.0.1:1'
  $common['ALL_PROXY'] = 'http://127.0.0.1:1'
  $common['NO_PROXY'] = '127.0.0.1,localhost'
  $common['no_proxy'] = '127.0.0.1,localhost'
  $cp = Start-Isolated (Join-Path $run 'cli-proxy-api.exe') @('-config',(Join-Path $run 'config.yaml'),'-local-model') $common
  $deadline = [DateTime]::UtcNow.AddSeconds(35)
  $models = $null
  while ($null -eq $models) {
    if ($cp.HasExited) { throw ('CPA exited early: ' + $cp.StandardError.ReadToEnd()) }
    if ([DateTime]::UtcNow -gt $deadline) { throw 'CPA/model startup timed out' }
    try {
      $current = Fetch-Models $probePort 'fixture-client-key'
      if (@($current.data | Where-Object { $_.id -eq 'wb-probe' }).Count -gt 0 -and @($current.data | Where-Object { $_.id -eq 'wb-other' }).Count -gt 0) { $models = $current }
    } catch {}
    if ($null -eq $models) { Start-Sleep -Milliseconds 250 }
  }
  Add-Step 'models' 'wb-probe and wb-other available'
  foreach ($model in @('wb-probe','wb-other')) {
    foreach ($stream in @($false,$true)) {
      $before = @(Captured-Chats $records).Count
      $response = Invoke-Chat $probePort 'fixture-client-key' $model $stream
      $chatRecords = @(Captured-Chats $records)
      Assert-True ($chatRecords.Count -gt $before) "No WorkBuddy upstream chat captured for $model stream=$stream; CPA status $($response.status)"
      $capture = $chatRecords[-1]
      $parsed = $capture.body | ConvertFrom-Json
      $case = "$model-stream-$stream"
      $results["chat_$($model.Replace('-','_'))_$stream"] = @{ status=$response.status; upstream=$parsed; response=$response.response }
      Add-Step "chat-$case" "CPA=$($response.status) upstream=$($capture.url)"
      Assert-True ($response.status -eq 200) "CPA status was $($response.status) for $case; $($response.response)"
      Assert-True ($response.response -match 'mock-ok') "Missing mock response in $case"
      if ($DefaultRules) {
        $sentence = 'Tokens prefixed with @ are paths the user explicitly referenced. Relative paths'
        $rewritten = 'Tokens prefixed with @ are paths the user explicitly referenced._Relative paths'
        Assert-True ($parsed.model -ceq $model) "Upstream model changed for $case"
        Assert-True ($parsed.messages[0].role -ceq 'system' -and $parsed.messages[0].content -ceq "system WorkBuddy marker; $rewritten") "Default system replacements absent for $case"
        Assert-True ($parsed.messages[1].role -ceq 'user' -and $parsed.messages[1].content -ceq "user WorkBuddy marker; $rewritten") "Default user replacements absent for $case"
        Assert-True ($parsed.tools[0].function.description -ceq 'tool WorkBuddy marker') "Tool description replacement absent for $case"
        Assert-True ($parsed.tools[0].function.parameters.properties.key.description -ceq 'schema WorkBuddy marker') "Schema description replacement absent for $case"
        Assert-True ($parsed.metadata.preserve -ceq "DeepSeek Harness; $sentence") "Metadata altered for $case"
        Assert-True (@($parsed.tools[0].function.parameters.properties.key.enum).Count -eq 2) "Enum length altered for $case"
        Assert-True ($parsed.tools[0].function.parameters.properties.key.enum[1] -ceq $sentence) "Enum sentence altered for $case"
      } elseif ($BaselineOnly -or $model -eq 'wb-other') {
        Assert-True ($parsed.messages[1].content -eq 'text DeepSeek Harness marker') "Unexpected message replacement for $case"
        Assert-True ($parsed.tools[0].function.description -eq 'tool DeepSeek Harness marker') "Unexpected tool description replacement for $case"
        Assert-True ($parsed.tools[0].function.parameters.properties.key.description -eq 'schema DeepSeek Harness marker') "Unexpected schema description replacement for $case"
      } else {
        Assert-True ($parsed.messages[1].content -eq 'text WorkBuddy marker') "Expected message replacement absent for $case"
        Assert-True ($parsed.messages[0].content -eq 'system WorkBuddy marker') "System replacement absent for $case"
        Assert-True ($parsed.tools[0].function.description -eq 'tool WorkBuddy marker') "Tool description replacement absent for $case"
        Assert-True ($parsed.tools[0].function.parameters.properties.key.description -eq 'schema WorkBuddy marker') "Schema description replacement absent for $case"
      }
      if (-not $DefaultRules) {
        Assert-True ($parsed.metadata.preserve -eq 'DeepSeek Harness untouched metadata') "Metadata altered for $case"
      }
      Assert-True ([double]$parsed.temperature -eq 0.25) "Temperature altered for $case"
      Assert-True ([int]$parsed.max_tokens -eq 64) "max_tokens altered for $case"
      Assert-True ($parsed.tools[0].function.name -eq 'stable_name') "Tool name altered for $case"
      Assert-True ($parsed.tools[0].function.parameters.properties.key.enum[0] -eq 'DeepSeek Harness') "Enum altered for $case"
      Assert-True ($parsed.stream -eq $true) 'WorkBuddy should force upstream streaming'
    }
  }
  $results.success = $true
} catch {
  $results.error = $_.Exception.Message
  Write-Error -Message $_.Exception.Message -ErrorAction Continue
} finally {
  Stop-Owned $cp
  Stop-Owned $mp
  if ($null -ne $cp) {
    $cp.StandardOutput.ReadToEnd() | Set-Content -LiteralPath (Join-Path $run 'cpa.stdout') -Encoding utf8
    $cp.StandardError.ReadToEnd() | Set-Content -LiteralPath (Join-Path $run 'cpa.stderr') -Encoding utf8
  }
  if ($null -ne $mp) {
    $mp.StandardOutput.ReadToEnd() | Set-Content -LiteralPath (Join-Path $run 'mock.stdout') -Encoding utf8
    $mp.StandardError.ReadToEnd() | Set-Content -LiteralPath (Join-Path $run 'mock.stderr') -Encoding utf8
  }
  if (Test-Path -LiteralPath $run) { $results | ConvertTo-Json -Depth 50 | Set-Content -LiteralPath (Join-Path $run 'results.json') -Encoding utf8 }
  Write-Host "Evidence: $run"
}
if (-not $results.success) { exit 1 }
