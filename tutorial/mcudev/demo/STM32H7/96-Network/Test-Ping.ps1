# Stop continuous ping with Ctrl+C.
param(
	[string]$LocalAddress = '192.168.1.10',
	[string]$BoardAddress = '192.168.1.96',
	[ValidateRange(1,65535)][int]$Count = 4,
	[switch]$Continuous
)
$ErrorActionPreference = 'Stop'
if ($Continuous) {
	& ping.exe -S $LocalAddress -t $BoardAddress
} else {
	& ping.exe -S $LocalAddress -n $Count $BoardAddress
}
if ($LASTEXITCODE -ne 0) { throw "ping failed (exit code $LASTEXITCODE)." }
