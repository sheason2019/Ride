# Runs Ride with hot reload. Press r to reload, R to restart, q to quit.
$env:PATH = "$env:USERPROFILE\flutter347\flutter\bin;$env:PATH"
Set-Location $PSScriptRoot
flutter run -d windows
