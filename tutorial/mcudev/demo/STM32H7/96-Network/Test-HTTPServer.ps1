# 测试前重置开发板，避免此前的 TIME-WAIT 占满有限连接槽。
param([string]$BoardAddress = "192.168.1.96", [string]$LocalAddress = "192.168.1.10", [switch]$CableTest, [switch]$ServeClientFixtures, [string]$FixturePath = "")
$ErrorActionPreference = "Stop"
$crlf = [string][char]13 + [char]10

# 供 HTTPObject 客户端验证使用：同一文件可在电脑端提供分段头部、chunked 和异常响应。
if ($ServeClientFixtures) {
	$listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Parse($LocalAddress), 80)
	$listener.Start()
	Write-Host "HTTP fixtures listening on $LocalAddress port 80; Ctrl+C stops."
	Write-Host "Paths: /length (10000 bytes), /chunked (ABCDEFGH), /eof (EOF body), /empty, /interim, /early, /conflict"
	try {
		while ($true) {
			$client = $listener.AcceptTcpClient()
			try {
				$stream = $client.GetStream()
				$stream.ReadTimeout = 10000
				$stream.WriteTimeout = 10000
				$request = [System.Text.StringBuilder]::new()
				while ($request.Length -lt 2048 -and -not $request.ToString().EndsWith($crlf + $crlf)) {
					$byte = $stream.ReadByte()
					if ($byte -lt 0) { break }
					[void]$request.Append([char]$byte)
				}
				$parts = $request.ToString().Split(' ')
				$path = if ($parts.Length -ge 2) { $parts[1] } else { "/" }
				if ($FixturePath) { $path = $FixturePath }
				$body = "ABCDEFGH"
				$header = "HTTP/1.1 200 OK" + $crlf + "Connection: close" + $crlf
				switch ($path) {
					"/length" { $body = '0123456789' * 1000; $header += "Content-Length: 10000" + $crlf }
					"/chunked" {
						$header += "Transfer-Encoding: chunked" + $crlf
						$body = "3;name=value" + $crlf + "ABC" + $crlf + "5" + $crlf + "DEFGH" + $crlf + "0" + $crlf + "X-Trailer: done" + $crlf + $crlf
					}
					"/eof" { $body = "EOF body" }
					"/empty" { $body = ""; $header += "Content-Length: 0" + $crlf }
					"/interim" { $header = "HTTP/1.1 100 Continue" + $crlf + $crlf + $header; $header += "Content-Length: 8" + $crlf }
					"/early" { $body = "short"; $header += "Content-Length: 100" + $crlf }
					"/conflict" { $header += "Content-Length: 8" + $crlf + "Transfer-Encoding: chunked" + $crlf }
					default { $header += "Content-Length: 8" + $crlf }
				}
				$bytes = [System.Text.Encoding]::ASCII.GetBytes($header + $crlf)
				# 故意将头字段拆成多次写入，接收端不能依赖一次 Receive 收全头部。
				for ($offset = 0; $offset -lt $bytes.Length; $offset += 7) {
					$stream.Write($bytes, $offset, [Math]::Min(7, $bytes.Length - $offset))
					Start-Sleep -Milliseconds 5
				}
				if ($parts[0] -ne "HEAD") {
					$bytes = [System.Text.Encoding]::ASCII.GetBytes($body)
					for ($offset = 0; $offset -lt $bytes.Length; $offset += 31) {
						$stream.Write($bytes, $offset, [Math]::Min(31, $bytes.Length - $offset))
					}
				}
				Write-Host "Served $path; /early and /conflict must be rejected by the client."
			} catch { Write-Warning $_ } finally { $client.Dispose() }
		}
	} finally { $listener.Stop() }
	return
}

function Invoke-RawHTTP {
	param([string]$Request, [switch]$Split)
	$client = $null
	$memory = $null
	try {
		$client = [System.Net.Sockets.TcpClient]::new()
		$client.Client.Bind([System.Net.IPEndPoint]::new([System.Net.IPAddress]::Parse($LocalAddress), 0))
		$pending = $client.BeginConnect($BoardAddress, 80, $null, $null)
		if (-not $pending.AsyncWaitHandle.WaitOne(5000)) { throw "HTTP connect timeout" }
		$client.EndConnect($pending)
		$stream = $client.GetStream()
		$stream.ReadTimeout = 12000
		$stream.WriteTimeout = 5000
		$bytes = [System.Text.Encoding]::ASCII.GetBytes($Request)
		if ($Split -and $bytes.Length -gt 2) {
			$stream.Write($bytes, 0, $bytes.Length - 1)
			Start-Sleep -Milliseconds 100
			$stream.Write($bytes, $bytes.Length - 1, 1)
		} elseif ($bytes.Length) { $stream.Write($bytes, 0, $bytes.Length) }
		$memory = [System.IO.MemoryStream]::new()
		$buffer = [byte[]]::new(1024)
		while (($count = $stream.Read($buffer, 0, $buffer.Length)) -gt 0) {
			$memory.Write($buffer, 0, $count)
			if ($memory.Length -gt 65536) { throw "Unexpected response size" }
		}
		$text = [System.Text.Encoding]::UTF8.GetString($memory.ToArray())
		$boundary = $text.IndexOf($crlf + $crlf)
		if ($boundary -lt 0) { throw "Incomplete HTTP header" }
		$header = $text.Substring(0, $boundary)
		if ($header -notmatch '^HTTP/1\.[01] ([0-9]{3}) ') { throw "Invalid status line" }
		$status = [int]$Matches[1]
		if ($header -notmatch '(?im)^Content-Length: ([0-9]+)\r?$') { throw "Missing Content-Length" }
		$length = [long]$Matches[1]
		$body = $text.Substring($boundary + 4)
		if ($Request -notmatch '^HEAD ' -and [System.Text.Encoding]::UTF8.GetByteCount($body) -ne $length) { throw "Body length mismatch" }
		[PSCustomObject]@{ Status = $status; Header = $header; Body = $body; Length = $length }
	} finally {
		if ($memory) { $memory.Dispose() }
		if ($client) { $client.Dispose() }
	}
}
function Assert-Status {
	param([string]$Name, [string]$Request, [int]$Status, [switch]$Split)
	$result = Invoke-RawHTTP -Request $Request -Split:$Split
	if ($result.Status -ne $Status) { throw "$Name expected=$Status actual=$($result.Status)" }
	Write-Host "$Name PASS ($Status)"
	return $result
}
$hostLine = "Host: $BoardAddress" + $crlf
$get = "GET / HTTP/1.1" + $crlf + $hostLine + $crlf
$result = Assert-Status "GET /" $get 200
if ($result.Body -notmatch 'UniSYM HTTP Server') { throw "Unexpected page" }
$result = Assert-Status "HEAD /" ("HEAD / HTTP/1.1" + $crlf + $hostLine + $crlf) 200
if ($result.Body.Length -ne 0 -or $result.Length -eq 0) { throw "Invalid HEAD response" }
$result = Assert-Status "GET /status" ("GET /status HTTP/1.1" + $crlf + $hostLine + $crlf) 200
$null = $result.Body | ConvertFrom-Json
$null = Assert-Status "Fragmented header" $get 200 -Split
$null = Assert-Status "404" ("GET /missing HTTP/1.1" + $crlf + $hostLine + $crlf) 404
$result = Assert-Status "405" ("POST / HTTP/1.1" + $crlf + $hostLine + "Content-Length: 0" + $crlf + $crlf) 405
if ($result.Header -notmatch 'Allow: GET, HEAD') { throw "Missing Allow header" }
$null = Assert-Status "Missing Host" ("GET / HTTP/1.1" + $crlf + $crlf) 400
$null = Assert-Status "Duplicate Host" ("GET / HTTP/1.1" + $crlf + $hostLine + $hostLine + $crlf) 400
$null = Assert-Status "Oversized header" ("GET / HTTP/1.1" + $crlf + $hostLine + "X-Test: " + ('x' * 2200) + $crlf + $crlf) 431
$null = Assert-Status "HTTP/1.0" ("GET / HTTP/1.0" + $crlf + $crlf) 200
$result = Assert-Status "HEAD 404" ("HEAD /missing HTTP/1.1" + $crlf + $hostLine + $crlf) 404
if ($result.Body.Length -ne 0) { throw "HEAD error response contains body" }
$null = Assert-Status "Request body rejected" ("GET / HTTP/1.1" + $crlf + $hostLine + "Content-Length: 1" + $crlf + $crlf + "x") 413
$null = Assert-Status "Length overflow" ("GET / HTTP/1.1" + $crlf + $hostLine + "Content-Length: 999999999999999999999999" + $crlf + $crlf) 400
$null = Assert-Status "Ambiguous framing" ("GET / HTTP/1.1" + $crlf + $hostLine + "Content-Length: 0" + $crlf + "Transfer-Encoding: chunked" + $crlf + $crlf) 400
$null = Assert-Status "Header timeout" "" 408
1..3 | ForEach-Object { $null = Assert-Status "Refresh $_" $get 200 }
if ($CableTest) {
	$null = Read-Host "拔线，等串口 Link Down 后插回；Link Up 后按回车"
	$null = Assert-Status "Cable recovery" $get 200
}
Write-Host "HTTP tests PASS"
