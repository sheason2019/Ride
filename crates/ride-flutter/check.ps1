# The client's checks, in the order a failure is cheapest to read: formatting,
# then the analyzer, then the widget and unit tests.
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

dart format --output=none --set-exit-if-changed lib test
if ($LASTEXITCODE -ne 0) {
    Write-Host 'Formatting differs: run `dart format lib test`.' -ForegroundColor Red
    exit $LASTEXITCODE
}

flutter analyze
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

flutter test
exit $LASTEXITCODE
