# Run in a PowerShell session before the Rust compatibility tests. All generated
# files live in a new directory below native/target. No WebApp setup is invoked.
[CmdletBinding()]
param([string]$Python = 'python.exe')
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$native = Split-Path -Parent $PSScriptRoot
$repo = Split-Path -Parent $native
$reference = '55aa0d307c3bf592dbbb3df3cd47d69acf43315a'
$pythonExe = (Get-Command $Python -CommandType Application | Select-Object -First 1).Source
$git = (Get-Command git.exe -CommandType Application | Select-Object -First 1).Source
& $git -C $repo --no-replace-objects cat-file -e "$reference^{commit}"
if ($LASTEXITCODE -ne 0) {
    throw 'The pinned WebApp snapshot is missing. Restore the archive branch as described in native/WEBAPP-CUTOVER.md.'
}
$root = Join-Path $native ('target/reference-' + [guid]::NewGuid().ToString('N'))
[void](New-Item -ItemType Directory -Path $root)
$archive = Join-Path $root 'python-reference.zip'
$paths = @('src/story_audiobook/__init__.py', 'src/story_audiobook/errors.py',
    'src/story_audiobook/json_types.py', 'src/story_audiobook/chat',
    'src/story_audiobook/pipeline', 'src/story_audiobook/projects',
    'src/story_audiobook/speech', 'tests/test_prompt_wire.py')
& $git -C $repo --no-replace-objects archive --format=zip "--output=$archive" $reference -- @paths
if ($LASTEXITCODE -ne 0) { throw 'Could not export the Python compatibility reference.' }
Add-Type -AssemblyName System.IO.Compression.FileSystem
[IO.Compression.ZipFile]::ExtractToDirectory($archive, $root)
$venv = Join-Path $root 'python'
& $pythonExe -I -m venv --without-pip $venv
if ($LASTEXITCODE -ne 0) { throw 'Could not create an isolated Python environment.' }
$interpreter = Join-Path $venv 'Scripts/python.exe'
$demo = Join-Path $root 'demo'
$script = Join-Path $native 'tools/make_demo.py'
$generate = @'
from pathlib import Path
from importlib.util import find_spec
import runpy, sys
src = Path(sys.argv.pop(1))
sys.path.insert(0, str(src))
import story_audiobook
if not Path(story_audiobook.__file__).samefile(src / 'story_audiobook/__init__.py') or find_spec('story_audiobook.web'):
    raise RuntimeError('Unexpected Python package in the reference environment')
sys.argv.pop(0)
runpy.run_path(sys.argv[0], run_name='__main__')
'@
& $interpreter -I -B -X utf8 -c $generate (Join-Path $root 'src') $script $demo
if ($LASTEXITCODE -ne 0 -or !(Test-Path -LiteralPath (Join-Path $demo 'expected.json'))) {
    throw 'Could not generate the test library. Check Python and FFmpeg availability.'
}
$env:READER_REFERENCE_ROOT = $root
$env:READER_REFERENCE_PYTHON = $interpreter
$env:READER_DEMO = $demo
Write-Output "Reference ready for this session in $root"
