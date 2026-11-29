# The board is the TCP server. No board key is needed.
param(
	[string]$LocalAddress = '192.168.1.10',
	[string]$BoardAddress = '192.168.1.96',
	[ValidateRange(1,65535)][int]$Port = 5001,
	[ValidateRange(1,2147483647)][int]$TimeoutMs = 5000,
	[switch]$LargeData
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$tcp = [System.Net.Sockets.TcpClient]::new(
	[System.Net.IPEndPoint]::new([System.Net.IPAddress]::Parse($LocalAddress), 0))
try {
	$attempt = $tcp.ConnectAsync($BoardAddress, $Port)
	if (!$attempt.Wait($TimeoutMs)) { throw "TCP connect timed out after $TimeoutMs ms." }
	Write-Host "TCP connected: $($tcp.Client.LocalEndPoint) -> $($tcp.Client.RemoteEndPoint)"
	$stream = $tcp.GetStream()
	$stream.ReadTimeout = $TimeoutMs
	$stream.WriteTimeout = $TimeoutMs
	function Test-Echo {
		param([string]$Label, [byte[]]$Payload)
		$stream.Write($Payload, 0, $Payload.Length)
		$reply = [byte[]]::new($Payload.Length)
		$total = 0
		# TCP is a byte stream; accumulate partial reads.
		while ($total -lt $reply.Length) {
			$n = $stream.Read($reply, $total, $reply.Length - $total)
			if ($n -eq 0) { throw "$Label peer closed after $total bytes." }
			$total += $n
		}
		for ($i = 0; $i -lt $Payload.Length; ++$i) {
			if ($reply[$i] -ne $Payload[$i]) { throw "$Label mismatch at byte $i." }
		}
		Write-Host "$Label PASS: $total bytes"
	}
	Test-Echo 'Hello echo' ([System.Text.Encoding]::UTF8.GetBytes('Hello'))
	if ($LargeData) {
		$binary = [byte[]]::new(16384)
		for ($i = 0; $i -lt $binary.Length; ++$i) { $binary[$i] = [byte](($i * 37 + 11) -band 255) }
		Test-Echo '16-KiB binary echo' $binary
	}
} finally {
	$tcp.Dispose()
}
