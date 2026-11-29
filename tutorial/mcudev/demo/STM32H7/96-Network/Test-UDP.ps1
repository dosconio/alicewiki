# Test UDP text, empty datagram, binary data, and optional cable recovery.
param(
	[string]$LocalAddress = '192.168.1.10',
	[string]$BoardAddress = '192.168.1.96',
	[ValidateRange(1,65535)][int]$Port = 5000,
	[ValidateRange(1,2147483647)][int]$TimeoutMs = 3000,
	[switch]$CableTest
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$udp = [System.Net.Sockets.UdpClient]::new()
try {
	$udp.Client.Bind([System.Net.IPEndPoint]::new([System.Net.IPAddress]::Parse($LocalAddress), 0))
	$udp.Client.ReceiveTimeout = $TimeoutMs
	$udp.Client.SendTimeout = $TimeoutMs
	$udp.Connect($BoardAddress, $Port)
	function Test-Echo {
		param([string]$Label, [AllowEmptyCollection()][byte[]]$Payload)
		[void]$udp.Send($Payload, $Payload.Length)
		$peer = [System.Net.IPEndPoint]::new([System.Net.IPAddress]::Any, 0)
		[byte[]]$reply = $udp.Receive([ref]$peer)
		if ($reply.Length -ne $Payload.Length) { throw "$Label length mismatch: $($reply.Length) / $($Payload.Length)." }
		for ($i = 0; $i -lt $Payload.Length; ++$i) {
			if ($reply[$i] -ne $Payload[$i]) { throw "$Label mismatch at byte $i." }
		}
		Write-Host "$Label PASS: $($reply.Length) bytes from $peer"
	}
	Test-Echo 'Text' ([System.Text.Encoding]::UTF8.GetBytes('Hello, UniSYM UDP!'))
	Test-Echo 'Empty datagram' ([byte[]]::new(0))
	$binary = [byte[]]::new(1472)
	for ($i = 0; $i -lt $binary.Length; ++$i) { $binary[$i] = [byte](($i * 37 + 11) -band 255) }
	Test-Echo '1472-byte binary' $binary
	if ($CableTest) {
		[void](Read-Host 'Unplug: wait for Link Down. Reconnect: wait for Link Up. Then press Enter')
		Test-Echo 'Cable recovery' $binary
	}
} finally {
	$udp.Dispose()
}
