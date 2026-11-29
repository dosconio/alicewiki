# Run the entire file so finally stays attached to try. The computer is the server.
param(
	[string]$LocalAddress = '192.168.1.10',
	[ValidateRange(1,65535)][int]$Port = 5001,
	[ValidateRange(1,2147483647)][int]$ConnectTimeoutMs = 60000,
	[ValidateRange(1,2147483647)][int]$IoTimeoutMs = 60000,
	[ValidateRange(1,2147483647)][int]$PollIntervalMs = 100
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Parse($LocalAddress), $Port)
$client = $null
$reader = $null
try {
	$listener.Start()
	Write-Host "TCP listening on $($LocalAddress):$Port. Press board KEYL."
	$watch = [System.Diagnostics.Stopwatch]::StartNew()
	while (!$listener.Pending()) {
		if ($watch.ElapsedMilliseconds -ge $ConnectTimeoutMs) { throw 'Timed out waiting for board KEYL connection.' }
		Start-Sleep -Milliseconds $PollIntervalMs
	}
	$client = $listener.AcceptTcpClient()
	Write-Host "Board connected: $($client.Client.RemoteEndPoint)"
	$stream = $client.GetStream()
	$stream.ReadTimeout = $IoTimeoutMs
	$stream.WriteTimeout = $IoTimeoutMs
	$reader = [System.IO.StreamReader]::new($stream, [System.Text.Encoding]::UTF8, $false, 1024, $true)
	$greeting = $reader.ReadLine()
	if ($greeting -ne 'Hello from UniSYM TCP!') { throw "Unexpected greeting: $greeting" }
	Write-Host "Greeting PASS: $greeting"
	$data = [System.Text.Encoding]::ASCII.GetBytes('Hello')
	$stream.Write($data, 0, $data.Length)
	Write-Host 'Sent Hello. Check board serial output for these five bytes.'
	Write-Host "Press board KEYD within $IoTimeoutMs ms to test orderly close."
	$remaining = $reader.ReadLine()
	if ($null -ne $remaining) { throw "Unexpected additional data: $remaining" }
	Write-Host 'Orderly close PASS. Wait for board Closed before another KEYL attempt.'
} finally {
	if ($reader) { $reader.Dispose() }
	if ($client) { $client.Dispose() }
	$listener.Stop()
}
