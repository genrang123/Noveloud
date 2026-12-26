<#
.SYNOPSIS
    Run isolated end-to-end real-browser tests for the StoryAudiobook local web UI.

.DESCRIPTION
    Starts ephemeral 127.0.0.1:0 HTTP servers over temporary directories only.
    Never touches a live :8765 instance, Documents\StoryAudiobook, Windows Registry,
    Windows Credential Manager, or external AI/TTS services.

.PARAMETER PythonPath
    Path to the Python executable. Defaults to <repo>\.venv\Scripts\python.exe.

.PARAMETER ChromeBin
    Optional path to chrome.exe or msedge.exe. Also honors $env:CHROME_BIN.

.PARAMETER Filter
    Optional pytest -k expression to run a subset of tests.

.PARAMETER ArtifactDir
    Optional directory for bounded milestone and failure screenshots (outside the repo).

.PARAMETER IncludeHttpRegression
    Also run the Studio, project HTTP, and local voice installer API regressions.
#>
[CmdletBinding()]
param(
    [string]$PythonPath = "",
    [string]$ChromeBin = "",
    [string]$Filter = "",
    [string]$ArtifactDir = "",
    [switch]$IncludeHttpRegression
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot

function Write-Step {
    param([string]$Message)
    Write-Host "[web-e2e] $Message" -ForegroundColor Cyan
}

function Fail-Prereq {
    param([string]$Message)
    Write-Error "[web-e2e] ERROR: $Message"
    exit 1
}

function Resolve-BrowserBinary {
    param([string]$ExplicitPath)

    if (-not [string]::IsNullOrWhiteSpace($ExplicitPath)) {
        if (-not (Test-Path -LiteralPath $ExplicitPath -PathType Leaf)) {
            Fail-Prereq "Specified -ChromeBin does not exist: $ExplicitPath"
        }
        return (Resolve-Path -LiteralPath $ExplicitPath).Path
    }

    if (-not [string]::IsNullOrWhiteSpace($env:CHROME_BIN)) {
        if (-not (Test-Path -LiteralPath $env:CHROME_BIN -PathType Leaf)) {
            Fail-Prereq "CHROME_BIN points to a missing file: $($env:CHROME_BIN)"
        }
        return (Resolve-Path -LiteralPath $env:CHROME_BIN).Path
    }

    $candidates = @(
        "C:\Program Files\Google\Chrome\Application\chrome.exe",
        "C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        "C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        "C:\Program Files\Microsoft\Edge\Application\msedge.exe"
    )
    foreach ($candidate in $candidates) {
        if (Test-Path -LiteralPath $candidate -PathType Leaf) {
            return $candidate
        }
    }

    foreach ($cmdName in @("chrome", "msedge", "chromium")) {
        $cmd = Get-Command $cmdName -ErrorAction SilentlyContinue
        if ($null -ne $cmd -and -not [string]::IsNullOrWhiteSpace($cmd.Source)) {
            return $cmd.Source
        }
    }

    Fail-Prereq "Chrome or Microsoft Edge not found. Install Chrome/Edge or pass -ChromeBin / set CHROME_BIN."
}

# 1. Resolve Python (.venv default)
if ([string]::IsNullOrWhiteSpace($PythonPath)) {
    $PythonPath = Join-Path $RepoRoot ".venv\Scripts\python.exe"
}
if (-not (Test-Path -LiteralPath $PythonPath -PathType Leaf)) {
    Fail-Prereq "Python executable not found at '$PythonPath'. Create .venv or pass -PythonPath."
}
$ResolvedPython = (Resolve-Path -LiteralPath $PythonPath).Path

# Verify Python can import pytest, fastapi, uvicorn, and story_audiobook
& $ResolvedPython -c "import pytest, fastapi, uvicorn, story_audiobook" 2>$null
if ($LASTEXITCODE -ne 0) {
    Fail-Prereq "Python at '$ResolvedPython' cannot import pytest, fastapi, uvicorn, and story_audiobook. Run: $ResolvedPython -m pip install -e .[dev]"
}

# 2. Check Node.js >= 22 and native WebSocket
$nodeCmd = Get-Command node -ErrorAction SilentlyContinue
if ($null -eq $nodeCmd) {
    Fail-Prereq "Node.js >= 22 is required on PATH for native CDP WebSocket E2E checks."
}
$nodeCheckOutput = & $nodeCmd.Source -e "const major = Number(process.versions.node.split('.')[0]); if (major < 22 || typeof WebSocket !== 'function') { process.exit(2); } console.log(process.version);" 2>&1
if ($LASTEXITCODE -ne 0) {
    Fail-Prereq "Node.js v22+ with native WebSocket is required (check output: $nodeCheckOutput)."
}
$nodeVersion = ($nodeCheckOutput | Out-String).Trim()

# 3. Check installed Chrome/Edge
$ResolvedChrome = Resolve-BrowserBinary -ExplicitPath $ChromeBin

Write-Step "RepoRoot: $RepoRoot"
Write-Step "Python:   $ResolvedPython"
Write-Step "Node:     $nodeVersion (native WebSocket OK)"
Write-Step "Browser:  $ResolvedChrome"

# 4. Verify dev build precondition (npm ci / esbuild) for active React source checks and test-only esbuild fixtures.
#    (Development/test only — installed Python wheels serve prebuilt assets offline without Node.js or npm.)
$esbuildCheckOutput = & $nodeCmd.Source -e "const path = require('node:path'); try { console.log(require.resolve('esbuild', { paths: [process.argv[1], path.join(process.argv[1], 'frontend')] })); } catch (err) { console.error(err && err.message ? err.message : String(err)); process.exit(2); }" $RepoRoot 2>&1
if ($LASTEXITCODE -ne 0) {
    Fail-Prereq "Frontend dev dependency 'esbuild' is missing from node_modules (needed for React source checks and test-only esbuild fixtures; not required for installed Python wheel startup). Run 'npm ci' at the repo root."
}
Write-Step "Dev build precondition OK (esbuild resolved from node_modules)."

# 5. Prebuilt frontend assets + active React source & shipped JS syntax checks
$staticAssetsDir = Join-Path $RepoRoot "src\story_audiobook\web\static"
$prebuiltAssets = @(
    (Join-Path $staticAssetsDir "index.html"),
    (Join-Path $staticAssetsDir "studio-react.js"),
    (Join-Path $staticAssetsDir "tailwind.css"),
    (Join-Path $staticAssetsDir "styles.css"),
    (Join-Path $staticAssetsDir "omni-batch.css"),
    (Join-Path $staticAssetsDir "sakuga-feedback.css")
)
foreach ($assetFile in $prebuiltAssets) {
    if (-not (Test-Path -LiteralPath $assetFile -PathType Leaf)) {
        Fail-Prereq "Prebuilt web asset missing: $assetFile. Run 'npm ci && npm run build' at the repo root."
    }
    if ((Get-Item -LiteralPath $assetFile).Length -le 0) {
        Fail-Prereq "Prebuilt web asset is empty: $assetFile. Run 'npm ci && npm run build' at the repo root."
    }
}

$frontendDir = Join-Path $RepoRoot "frontend"
$frontendSrcDir = Join-Path $frontendDir "src"
$frontendScriptsDir = Join-Path $frontendDir "scripts"
if (-not (Test-Path -LiteralPath $frontendSrcDir -PathType Container)) {
    Fail-Prereq "Frontend React source directory missing: $frontendSrcDir"
}
if (-not (Test-Path -LiteralPath $frontendScriptsDir -PathType Container)) {
    Fail-Prereq "Frontend build scripts directory missing: $frontendScriptsDir"
}
$viewsRegistryFile = Join-Path $frontendSrcDir "app\views.js"
if (-not (Test-Path -LiteralPath $viewsRegistryFile -PathType Leaf)) {
    Fail-Prereq "Frontend view registry missing: $viewsRegistryFile"
}

Write-Step "Checking active React/ES module sources, view registry, and build scripts in frontend/ via esbuild..."
$frontendSourceCheckScript = @'
const fs = require("node:fs");
const path = require("node:path");
const repoRoot = process.argv[1] === "-" ? process.argv[2] : process.argv[1];
const frontendDir = path.join(repoRoot, "frontend");
const scanDirs = [
  path.join(frontendDir, "src"),
  path.join(frontendDir, "scripts"),
];
const explicitFiles = [
  path.join(frontendDir, "tailwind.config.cjs"),
];
const requiredRelative = [
  "frontend/src/main.jsx",
  "frontend/src/app/views.js",
  "frontend/scripts/build.mjs",
  "frontend/scripts/build-theme.mjs",
  "frontend/tailwind.config.cjs",
];
const esbuild = require(require.resolve("esbuild", { paths: [repoRoot, frontendDir] }));
const seen = new Set();
const files = [];
function addFile(full) {
  const normalized = path.resolve(full);
  if (seen.has(normalized)) return;
  seen.add(normalized);
  files.push(normalized);
}
function walk(dir) {
  if (!fs.existsSync(dir)) return;
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (entry.name === "node_modules") continue;
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      walk(full);
    } else if (entry.isFile() && /\.(?:jsx|js|mjs|cjs)$/.test(entry.name)) {
      addFile(full);
    }
  }
}
for (const dir of scanDirs) {
  walk(dir);
}
for (const file of explicitFiles) {
  if (fs.existsSync(file) && fs.statSync(file).isFile()) {
    addFile(file);
  }
}
files.sort((a, b) => a.localeCompare(b));
if (files.length === 0) {
  console.error("[web-e2e] No active React/JS source files found under frontend/src or frontend/scripts");
  process.exit(2);
}
const relSet = new Set(files.map((f) => path.relative(repoRoot, f).replace(/\\/g, "/")));
for (const reqRel of requiredRelative) {
  if (!relSet.has(reqRel)) {
    console.error(`[web-e2e] Required frontend file missing from scan: ${reqRel}`);
    process.exit(2);
  }
}
let failed = 0;
for (const file of files) {
  const source = fs.readFileSync(file, "utf8");
  const ext = path.extname(file).toLowerCase();
  const loader = ext === ".jsx" ? "jsx" : "js";
  try {
    esbuild.transformSync(source, {
      loader,
      sourcefile: path.relative(repoRoot, file),
      target: "es2022",
      jsx: "automatic",
    });
  } catch (err) {
    console.error(`[web-e2e] Syntax error in ${path.relative(repoRoot, file)}:\n${err.message}`);
    failed += 1;
  }
}
if (failed > 0) process.exit(1);
console.log(`[web-e2e] Frontend React/ES module syntax OK (${files.length} files).`);
'@
$frontendSourceCheckScript | & $nodeCmd.Source - $RepoRoot
if ($LASTEXITCODE -ne 0) {
    Write-Error "[web-e2e] Active frontend React/ES module syntax check failed."
    exit $LASTEXITCODE
}

$jsFiles = [System.Collections.Generic.List[string]]@(
    (Join-Path $frontendDir "tailwind.config.cjs"),
    (Join-Path $frontendScriptsDir "build.mjs"),
    (Join-Path $frontendScriptsDir "build-theme.mjs"),
    (Join-Path $frontendSrcDir "app\documentTemplate.mjs"),
    (Join-Path $staticAssetsDir "studio-react.js"),
    (Join-Path $staticAssetsDir "button.js"),
    (Join-Path $staticAssetsDir "toast.js"),
    (Join-Path $staticAssetsDir "tabs.js"),
    (Join-Path $staticAssetsDir "progress.js"),
    (Join-Path $staticAssetsDir "components\sakuga-core.js"),
    (Join-Path $staticAssetsDir "components\sakuga-slider.js"),
    (Join-Path $RepoRoot "tests\e2e\cdp_harness.mjs"),
    (Join-Path $RepoRoot "tests\e2e\studio_browser_unit_harness.mjs"),
    (Join-Path $RepoRoot "tests\e2e\sakuga_vfx_check.mjs"),
    (Join-Path $RepoRoot "tests\e2e\sakuga_components_check.mjs"),
    (Join-Path $RepoRoot "tests\e2e\sakuga_progress_check.mjs"),
    (Join-Path $RepoRoot "tests\e2e\sakuga_frame_sheets.mjs"),
    (Join-Path $RepoRoot "tests\e2e\sakuga_visual_acceptance.mjs"),
    (Join-Path $RepoRoot "tests\e2e\web_journeys_check.mjs"),
    (Join-Path $RepoRoot "tests\e2e\reader_and_settings_a11y_check.mjs"),
    (Join-Path $RepoRoot "tests\e2e\merged_export_and_drawers.mjs"),
    (Join-Path $RepoRoot "tests\e2e\tts_install_check.mjs"),
    (Join-Path $RepoRoot "tests\e2e\i18n_check.mjs"),
    (Join-Path $RepoRoot "tests\e2e\omni_preset_check.mjs"),
    (Join-Path $RepoRoot "tests\e2e\omni_batch_check.mjs"),
    (Join-Path $RepoRoot "tests\e2e\settings_voice_preload_check.mjs"),
    (Join-Path $RepoRoot "tests\e2e\settings_two_tab_run_pin_check.mjs"),
    (Join-Path $RepoRoot "tests\e2e\multilingual_workflow_check.mjs"),
    (Join-Path $RepoRoot "tests\e2e\espeak_settings_check.mjs")
)
# Also include any additional web component scripts under static/components/
$componentsDir = Join-Path $staticAssetsDir "components"
if (Test-Path -LiteralPath $componentsDir -PathType Container) {
    foreach ($extraJs in (Get-ChildItem -LiteralPath $componentsDir -Filter "*.js" -File | Sort-Object Name)) {
        if (-not $jsFiles.Contains($extraJs.FullName)) {
            $jsFiles.Add($extraJs.FullName)
        }
    }
}
# Also include any additional non-JSX frontend build/config scripts (.mjs/.cjs) under frontend/src and frontend/scripts
foreach ($scanRoot in @($frontendSrcDir, $frontendScriptsDir)) {
    foreach ($extraFrontendJs in (Get-ChildItem -LiteralPath $scanRoot -Recurse -File | Where-Object { $_.Extension -in @(".mjs", ".cjs") -and $_.FullName -notmatch '(^|[\\/])node_modules([\\/]|$)' } | Sort-Object FullName)) {
        if (-not $jsFiles.Contains($extraFrontendJs.FullName)) {
            $jsFiles.Add($extraFrontendJs.FullName)
        }
    }
}
$e2eDir = Join-Path $RepoRoot "tests\e2e"
if (Test-Path -LiteralPath $e2eDir -PathType Container) {
    foreach ($extraE2e in (Get-ChildItem -LiteralPath $e2eDir -Filter "*.mjs" -File | Sort-Object Name)) {
        if (-not $jsFiles.Contains($extraE2e.FullName)) {
            $jsFiles.Add($extraE2e.FullName)
        }
    }
}
Write-Step "Checking shipped bundle, Sakuga, build, and E2E JavaScript syntax ($($jsFiles.Count) files)..."
foreach ($jsFile in $jsFiles) {
    if (-not (Test-Path -LiteralPath $jsFile -PathType Leaf)) {
        Fail-Prereq "Expected JavaScript file missing: $jsFile"
    }
}
# Parse each file in its own scope, paying Node startup once for the entire batch.
$syntaxChecker = Join-Path $PSScriptRoot "check-web-syntax.mjs"
& $nodeCmd.Source --experimental-vm-modules $syntaxChecker @jsFiles
if ($LASTEXITCODE -ne 0) {
    Write-Error "[web-e2e] JavaScript syntax check failed."
    exit $LASTEXITCODE
}

# 6. Prepare isolated env + temp JUnit report and run pytest from RepoRoot
$junitXml = Join-Path ([IO.Path]::GetTempPath()) ("story-web-e2e-" + [Guid]::NewGuid().ToString("N") + ".xml")
$prevRequireBrowser = $env:STORY_E2E_REQUIRE_BROWSER
$prevChromeBin = $env:CHROME_BIN
$prevArtifactDir = $env:STORY_E2E_ARTIFACT_DIR

$testTargets = @(
    "tests/test_web_e2e.py",
    "tests/test_web_export_and_drawers.py",
    "tests/test_reader_and_settings_a11y.py",
    "tests/test_tts_install_ui.py",
    "tests/test_omni_preset_ui.py",
    "tests/test_omni_batch_ui.py",
    "tests/test_settings_voice_preload.py",
    "tests/test_studio_i18n_e2e.py",
    "tests/test_multilingual_ui.py",
    "tests/test_sakuga_vfx.py",
    "tests/test_sakuga_visual_acceptance.py"
)
if ($IncludeHttpRegression) {
    $testTargets += @(
        "tests/test_web.py",
        "tests/test_web_fastapi_transport.py",
        "tests/test_web_studio.py",
        "tests/test_web_media_pinning.py",
        "tests/test_web_run_recovery.py",
        "tests/test_web_tts_install.py",
        "tests/test_web_i18n.py",
        "tests/test_web_omni_presets.py",
        "tests/test_web_omni_preset_crud.py",
        "tests/test_lazy_voice_catalog.py",
        "tests/test_edition_exports_and_media.py",
        "tests/test_espeak_tts.py"
    )
}

$pytestArgs = @("-m", "pytest", "-v", "-rs", "--junitxml=$junitXml") + $testTargets
if (-not [string]::IsNullOrWhiteSpace($Filter)) {
    $pytestArgs += @("-k", $Filter)
}

$pytestExit = 1
Push-Location $RepoRoot
try {
    $env:STORY_E2E_REQUIRE_BROWSER = "1"
    $env:CHROME_BIN = $ResolvedChrome
    if (-not [string]::IsNullOrWhiteSpace($ArtifactDir)) {
        if (-not (Test-Path -LiteralPath $ArtifactDir)) {
            New-Item -ItemType Directory -Path $ArtifactDir -Force | Out-Null
        }
        $env:STORY_E2E_ARTIFACT_DIR = (Resolve-Path -LiteralPath $ArtifactDir).Path
        Write-Step "Artifacts: $($env:STORY_E2E_ARTIFACT_DIR)"
    }

    Write-Step "Running pytest: $($testTargets -join ' ')"
    & $ResolvedPython @pytestArgs
    $pytestExit = $LASTEXITCODE

    if ($pytestExit -ne 0) {
        Write-Host "[web-e2e] FAILED (pytest exit code $pytestExit)." -ForegroundColor Red
        exit $pytestExit
    }

    if (-not (Test-Path -LiteralPath $junitXml -PathType Leaf)) {
        Write-Error "[web-e2e] Expected JUnit XML report missing: $junitXml"
        exit 1
    }

    [xml]$report = Get-Content -LiteralPath $junitXml -Encoding UTF8
    $suites = @($report.SelectNodes("//testsuite"))
    $totalTests = 0
    $totalFailures = 0
    $totalErrors = 0
    $totalSkipped = 0
    foreach ($suite in $suites) {
        $totalTests += [int]$suite.GetAttribute("tests")
        $totalFailures += [int]$suite.GetAttribute("failures")
        $totalErrors += [int]$suite.GetAttribute("errors")
        $totalSkipped += [int]$suite.GetAttribute("skipped")
    }

    if ($totalTests -le 0) {
        Write-Error "[web-e2e] Zero tests executed (refusing silent pass)."
        exit 1
    }
    if ($totalFailures -gt 0 -or $totalErrors -gt 0) {
        Write-Error "[web-e2e] Test failures detected (failures=$totalFailures, errors=$totalErrors)."
        exit 1
    }
    if ($totalSkipped -gt 0) {
        Write-Error "[web-e2e] $totalSkipped test(s) were skipped (refusing silent skip of browser E2E checks)."
        exit 1
    }

    Write-Step "PASSED: $totalTests test(s), 0 failed, 0 skipped."
}
finally {
    Pop-Location
    if ($null -eq $prevRequireBrowser) {
        Remove-Item Env:STORY_E2E_REQUIRE_BROWSER -ErrorAction SilentlyContinue
    } else {
        $env:STORY_E2E_REQUIRE_BROWSER = $prevRequireBrowser
    }
    if ($null -eq $prevChromeBin) {
        Remove-Item Env:CHROME_BIN -ErrorAction SilentlyContinue
    } else {
        $env:CHROME_BIN = $prevChromeBin
    }
    if ($null -eq $prevArtifactDir) {
        Remove-Item Env:STORY_E2E_ARTIFACT_DIR -ErrorAction SilentlyContinue
    } else {
        $env:STORY_E2E_ARTIFACT_DIR = $prevArtifactDir
    }
    if (Test-Path -LiteralPath $junitXml -PathType Leaf) {
        Remove-Item -LiteralPath $junitXml -Force -ErrorAction SilentlyContinue
    }
}

exit 0
