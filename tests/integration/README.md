# Windows integration test

This test runs a copied CLIProxyAPI v8.0.16 executable, a copied WorkBuddy DLL, and optionally a copied keyword-filter DLL in a fresh temporary directory. It uses fake credentials and a local mock service; it does not read or modify the installed CPA configuration or account files. The mock records request bodies and redacts authentication headers. CPA and mock child processes are stopped when the test finishes.

Requirements: Windows x64, Windows PowerShell 5.1 or later, Node.js on PATH, CLIProxyAPI v8.0.16 Windows executable, matching WorkBuddy Windows x64 DLL, and the keyword-filter Windows x64 DLL. This test uses only generated fixtures. For stronger network isolation, also run it behind an OS-level outbound firewall: proxy environment settings only cover clients that honor them. The test sets an invalid HTTP(S) proxy for background network activity and bypasses it for localhost.

Run both the baseline and filtered cases from this directory, replacing paths and the final DLL hash:

```powershell
$exe = 'C:\path\to\cli-proxy-api.exe'
$workbuddy = 'C:\path\to\workbuddy.dll'
$filter = 'C:\path\to\cpa_keyword_filter.dll'
$hash = '<SHA256 of filter DLL>'
.\run-integration.ps1 -CpaExe $exe -WorkBuddyDll $workbuddy -BaselineOnly
if ($LASTEXITCODE -ne 0) { throw 'Baseline failed' }
.\run-integration.ps1 -CpaExe $exe -WorkBuddyDll $workbuddy -FilterDll $filter -ExpectedFilterHash $hash
if ($LASTEXITCODE -ne 0) { throw 'Filter integration test failed' }
```

The mock binds loopback on an OS-selected port, supplies two models, and serves a fixed SSE response. CPA receives a separate free loopback port; since CPA cannot inherit the reserved port, a small bind race remains. A collision causes the test to fail and can be retried. No running instance is restarted or modified. Each run prints its temporary evidence directory, including generated fixtures, `results.json`, redacted `mock-records.jsonl`, and logs. Do not include these generated artifacts in a release archive.

The baseline expects both models to be unchanged. The filtered run configures `DeepSeek Harness` -> `WorkBuddy` for `wb-probe` only, exercising streaming and non-streaming client requests for both `wb-probe` and `wb-other`. It checks successful CPA responses and the actual body received at the mock WorkBuddy endpoint. For the selected model, system/user text, tool description, and nested schema description change; `enum`, metadata, tool name, temperature, and token limit stay intact. The other model remains unchanged. WorkBuddy forces upstream streaming in both cases.

To test a DLL that includes the two built-in default rules, run the following separately with the same variables. `-DefaultRules` requires `-FilterDll` and cannot be combined with `-BaselineOnly`.

```powershell
.\run-integration.ps1 -CpaExe $exe -WorkBuddyDll $workbuddy -FilterDll $filter -ExpectedFilterHash $hash -DefaultRules
if ($LASTEXITCODE -ne 0) { throw 'Default rules integration test failed' }
```

This mode configures only `enabled` and `priority` for `keyword-filter`: it omits `rules_json`, `rules`, and `models`. For both mock models and both client stream settings, it asserts that the mock receives `DeepSeek Harness` as `WorkBuddy` and `Tokens prefixed with @ are paths the user explicitly referenced. Relative paths` as `Tokens prefixed with @ are paths the user explicitly referenced._Relative paths` in system and user text. It also checks tool and nested schema descriptions, while metadata and enum entries containing the original rule targets, the tool name, temperature, and token limit remain intact. The test reports `mode: default-rules` in `results.json`.

These checks cover the listed fields and formats, not every possible request field or protocol. Unknown-format behavior requires its own targeted test. A passing Windows integration run does not validate a Linux release binary.
