# Run before pressing board KEYR. Close other local UDP 5000 listeners.
param(
	[string]$LocalAddress = '192.168.1.10',
	[ValidateRange(1,65535)][int]$Port = 5000,
	[ValidateRange(1,2147483647)][int]$TimeoutMs = 60000
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$udp = [System.Net.Sockets.UdpClient]::new()
try {
	$udp.Client.Bind([System.Net.IPEndPoint]::new([System.Net.IPAddress]::Parse($LocalAddress), $Port))
	$udp.Client.ReceiveTimeout = $TimeoutMs
	Write-Host "UDP listening on $($LocalAddress):$Port. Press board KEYR."
	$peer = [System.Net.IPEndPoint]::new([System.Net.IPAddress]::Any, 0)
	[byte[]]$reply = $udp.Receive([ref]$peer)
	$text = [System.Text.Encoding]::UTF8.GetString($reply)
	if ($text -ne 'Hello from UniSYM IPv4!') { throw "Unexpected payload from $($peer): $text" }
	Write-Host "Active UDP PASS: $($reply.Length) bytes from $peer"
	Write-Host $text
} finally {
	$udp.Dispose()
}
