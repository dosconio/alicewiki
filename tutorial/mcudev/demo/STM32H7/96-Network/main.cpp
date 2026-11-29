// ASCII CPP-ISO11 TAB4 CRLF
/*
	96-Network：DHCP / 静态 IPv4、公共主动发送、ARP、ICMP/UDP 回显及拔插恢复。
	处理 ARP、未分片 IPv4 ping、UDP 5000、TCP 5001 和 HTTP；DHCP 默认开启。
	TCP Server：电脑连接板卡当前地址的 5001 端口，发送的数据会按字节流回显。
	TCP Client：电脑先在 192.168.1.10:5001 监听，按 KEYL 建立连接并发送问候，KEYD 正常关闭。
	KEYR 仍用于主动 UDP。TCP 连接和载荷在堆上，一条服务端连接、一条客户端连接分别运行。
	正常关闭后保留 TIME-WAIT；串口状态 Closed 后才可复用同一例程连接槽。
	HTTP：浏览器访问 http://板卡当前地址/，/status 返回 JSON；测试脚本的目标也须使用当前地址。
	KEYU：HTTP 客户端访问电脑80端口，路径由 NETWORK_DEMO_HTTP_CLIENT_PATH 指定；电脑运行 Test-HTTPServer.ps1 -ServeClientFixtures。
	HTTP 只处理 GET/HEAD，每次响应后关闭；最多4个应用会话和20个包含 TIME-WAIT 的 TCP 连接。
	板级连接参考实验61 HARDWARE/LAN8720/lan8720.c。

	DHCP 模式：把开发板接入提供 DHCP 服务的有线局域网，串口出现 Bound 后按实际地址访问。
	普通电脑直连且仅设置静态 IP 不会提供 DHCP；需要使用静态模式或明确配置 DHCP 服务。
	无服务器时将重试，普通网络业务保持关闭；拔插会清租约并重新获取。
	同一局域网内的电脑对串口 Bound 行中的地址执行 ping，再测试 UDP/TCP/HTTP。
	需要检查续租时，在 DHCP 服务器端配置短租期，观察 Renewing -> Bound；停掉服务器后观察 Rebinding 和租约撤销。
	如用 Wireshark，筛选 udp.port == 67 || udp.port == 68，检查 DISCOVER/OFFER/REQUEST/ACK、续租 ciaddr 和 T1/T2。
	主动 UDP/TCP/HTTP 的电脑地址仍由 peer_ip 和 NETWORK_DEMO_HTTP_CLIENT_HOST 决定；接入新网段后须一并调整，不能把它当 DHCP 服务器地址。
	下面的固定地址测试仅适用于 NETWORK_DEMO_DHCP=0 的静态模式。
	Windows 电脑网线直连开发板：
	1. 网线连接电脑有线网口（或 USB 扩展坞网口）与开发板网口。
	2. 设置 → 网络和 Internet → 以太网 → IP 分配 → 编辑，选择手动并启用 IPv4。
	   本机扩展坞对应“以太网 2 / Realtek USB GbE”，其他电脑以实际网卡名称为准。
	3. 电脑 IP 地址设为 192.168.1.10，子网掩码为 255.255.255.0；
	   如果界面显示子网前缀长度，则填 24。默认网关和 DNS 均留空。
	   开发板保持 192.168.1.96，直连测试无需网络共享或桥接。
	4. 烧录运行后，在电脑终端执行：
	   ping -S 192.168.1.10 -t 192.168.1.96
	   按 Ctrl+C 停止。持续 ping 时拔线再插回，检查是否恢复回复。

	5. UDP 回显测试，在 PowerShell 中执行（UTF-8 文本或任意二进制均可）：
	   $udp = [System.Net.Sockets.UdpClient]::new()
	   $udp.Client.Bind([System.Net.IPEndPoint]::new([System.Net.IPAddress]::Parse("192.168.1.10"), 0))
	   $udp.Client.ReceiveTimeout = 2000
	   $udp.Connect("192.168.1.96", 5000)
	   $data = [System.Text.Encoding]::UTF8.GetBytes("Hello, UniSYM UDP!")
	   [void]$udp.Send($data, $data.Length)
	   $peer = [System.Net.IPEndPoint]::new([System.Net.IPAddress]::Any, 0)
	   $reply = $udp.Receive([ref]$peer)
	   [System.Text.Encoding]::UTF8.GetString($reply)
	   $udp.Dispose()
	   再检查空包、1472 字节数据，以及拔插后重新发送；UDP 本身不保证送达。

	6. 主动发送：电脑先监听 UDP 5000，再按 KEYR；无需先 ping 开发板或向它发包。
	   $listener = [System.Net.Sockets.UdpClient]::new()
	   $listener.Client.Bind([System.Net.IPEndPoint]::new([System.Net.IPAddress]::Parse("192.168.1.10"), 5000))
	   $listener.Client.ReceiveTimeout = 10000
	   $peer = [System.Net.IPEndPoint]::new([System.Net.IPAddress]::Any, 0)
	   [System.Text.Encoding]::UTF8.GetString($listener.Receive([ref]$peer))
	   $listener.Dispose()
	   首次发包由 IPv4Object 主动解析 ARP；串口的 queued 只代表入队，submitted to ETH 才代表链路接收。
	   若监听端被 Windows 防火墙阻止，允许当前网卡的 UDP 5000 入站。
*/
#define _DEBUG
#include <cpp/MCU/ST/STM32H7>
#include <cpp/Device/IIC>
#include <cpp/Device/SysTick>
#include <cpp/Device/Network/ETH.hpp>
#include <cpp/Device/Network/Physical/YT8512.hpp>
#include <cpp/System/Network/Layer/Network/IPv4.hpp>
#include <cpp/System/Network/Layer/Network/IPv4/ICMP.hpp>
#include <cpp/System/Network/Layer/Transport/UDP.hpp>
#include <cpp/System/Network/Layer/Transport/TCP.hpp>
#include <cpp/System/Network/Layer/Application/HTTP.hpp>
#include <cpp/System/Network/Layer/Application/DHCP.hpp>
#include <c/mempool.h>
#include <new>
#include <c/data.h>
#include <c/prochip/CortexM7.h>
#include "../_opendev/RGB-LCD.hpp"
extern "C" char _IDN_BOARD[16] {"STM32H743IIT6"};

using namespace uni;

// Not Advertisement: Openedv Board Parameters used
GPIN& LEDB = GPIOB[0];// DS0
GPIN& LEDR = GPIOB[1];
GPIN& KEYU = GPIOA[0];// Up (WK_UP)
GPIN& KEYL = GPIOC[13];// Left (KEY2)
GPIN& KEYD = GPIOH[2];// Down (KEY1)
GPIN& KEYR = GPIOH[3];// Right (KEY0)

char _buf[64]; String buf(_buf, byteof(_buf));
extern "C" {
char* StrHeap(const char* valit_str) { (void)valit_str; return nullptr; }
char* StrHeapAppendChars(char* dest, char chr, size_t n) { (void)dest; (void)chr; (void)n; return nullptr; }
char* salc(size_t size) { (void)size; return nullptr; }
void outtxt(const char* str, stduint len) { XART1.out(str, len); }
}

// 1 为 DHCP；改为 0 后使用下面的静态地址。DHCP 超时只重试，不静默回退静态地址。
#ifndef NETWORK_DEMO_DHCP
#define NETWORK_DEMO_DHCP 1
#endif
// RFC 5227：初始等待、三次探测及两次地址公告的时间均为毫秒。
#define NETWORK_DEMO_DHCP_PROBE_WAIT_MS 1000ULL
#define NETWORK_DEMO_DHCP_PROBE_MIN_MS 1000ULL
#define NETWORK_DEMO_DHCP_PROBE_MAX_MS 2000ULL
#define NETWORK_DEMO_DHCP_PROBE_COUNT 3U
#define NETWORK_DEMO_DHCP_ANNOUNCE_WAIT_MS 2000ULL
#define NETWORK_DEMO_DHCP_ANNOUNCE_INTERVAL_MS 2000ULL
#define NETWORK_DEMO_DHCP_ANNOUNCE_COUNT 2U
#define NETWORK_DEMO_DHCP_SEND_RETRY_MS 100ULL
#define NETWORK_DEMO_LINK_POLL_MS 250ULL
#define NETWORK_DEMO_STATUS_MS 1000ULL
#define NETWORK_DEMO_KEY_DEBOUNCE_MS 30ULL
#define NETWORK_DEMO_ALIGNMENT_SHIFT 5U
#define NETWORK_DEMO_PEER_PORT 5000U
#define NETWORK_DEMO_TCP_PORT 5001U
#define NETWORK_DEMO_TCP_CLIENT_PORT 5002U
#define NETWORK_DEMO_TCP_BUFFER 1024U
#define NETWORK_DEMO_HTTP_PORT 80U
#define NETWORK_DEMO_HTTP_CLIENT_LOCAL_PORT 5003U
#define NETWORK_DEMO_HTTP_CLIENT_HOST "192.168.1.10"
#ifndef NETWORK_DEMO_HTTP_CLIENT_PATH
#define NETWORK_DEMO_HTTP_CLIENT_PATH "/length"
#endif
#define NETWORK_DEMO_HTTP_ACTIVE 4U
#define NETWORK_DEMO_HTTP_CONNECTIONS 20U
#define NETWORK_DEMO_TCP_CONNECTIONS (2U + NETWORK_DEMO_HTTP_CONNECTIONS)
#define NETWORK_DEMO_HTTP_REQUEST 2048U
#define NETWORK_DEMO_HTTP_HEADER 512U
#define NETWORK_DEMO_HTTP_BODY 1024U
// 使用小于首页正文的暂存区，正常访问即可覆盖分次提交和背压处理。
#define NETWORK_DEMO_HTTP_SEND 128U
#define NETWORK_DEMO_HTTP_HEADER_TIMEOUT_MS 5000ULL
#define NETWORK_DEMO_HTTP_SEND_TIMEOUT_MS 15000ULL
#ifndef NETWORK_DEMO_TCP_DIAGNOSTICS
#define NETWORK_DEMO_TCP_DIAGNOSTICS 1
#endif
#define NETWORK_DEMO_TCP_TRACE_LIMIT 8U

namespace {
	// 按电脑所在网段修改；电脑例如 192.168.1.10/24，板卡地址须避免冲突。
	const Network::IPv4Address static_ip{{192, 168, 1, 96}};
	Network::IPv4Address local_ip{};
	const Network::IPv4Address netmask{{255, 255, 255, 0}};
	// DHCP 运行对象、UDP 暂存区和解析状态均在堆上。
	struct DHCPDemo {
		Network::DHCPClientObject client;
		Network::UDPObject transport{};
		Network::IPv4Address candidate;
		uint64 next_ms;
		uint32 generation, random;
		unsigned probes, announcements, phase;
		Network::DHCPClientState reported;
		bool started;
	};
	DHCPDemo* dhcp = nullptr;
	// 本板实测 P7=1 时 PHY 才应答；与所提供 V1.7 图纸的反相电路不同。
	constexpr bool phy_reset_level = false;

	// 以下地址只属于本例程的 H743 板级布局，公共 PHY 驱动不依赖它们。
	constexpr stduint descriptor_base = 0x30040000;
	constexpr stduint receive_base = 0x30040200;
	constexpr stduint receive_capacity = 1536;
	static_assert(_ETH_RX_DESC_CNT == 4 && _ETH_TX_DESC_CNT == 4, "Update the board descriptor layout");
	static_assert(2 * 4 * sizeof(ETHDescriptor) <= receive_base - descriptor_base, "Descriptor overlap");
	static_assert(receive_base + 4 * receive_capacity <= descriptor_base + 8192, "SRAM3 MPU overflow");
	ETHDescriptor* const receive_descriptors = (ETHDescriptor*)descriptor_base;
	ETHDescriptor* const transmit_descriptors = (ETHDescriptor*)(descriptor_base + 4 * sizeof(ETHDescriptor));
	byte mac_address[6] = {0x02, 0x00, 0x00, 0x00, 0x00, 0x96};
	byte* received_frame = nullptr;
	byte* reply_frame = nullptr;
	constexpr uint16 udp_port = 5000;
	constexpr stduint udp_capacity = 1472, udp_depth = 4;
	constexpr stduint heap_base = 0xC0110000, heap_size = 1024U * 1024U;
	// 分配器本身也放 SDRAM；避开 LCD 的低 1 MiB 和后面的分配区。
	Mempool* const network_heap = (Mempool*)0xC0100000;
	static_assert(800U * 480U * 2U <= 0x100000U, "LCD overlaps allocator");
	static_assert(sizeof(Mempool) <= heap_base - 0xC0100000, "Allocator overlaps heap");
	static_assert(heap_base + heap_size <= 0xC1000000, "Heap exceeds non-cacheable SDRAM");
	Network::UDPDatagramQueue udp_queue;
	Network::UDPObject udp;
	Network::TransportMutablePayloadContext udp_received{};
	Network::TransportPayloadContext udp_reply{};
	// 仅用于定位 TCP 提交失败；通过既有虚接口记录，不向公共库加入串口依赖。
	class DemoIPv4 : public Network::IPv4Object {
	public:
		stdsint SendPacket(const Network::NetworkPacketContext& packet) override {
			const stdsint result = Network::IPv4Object::SendPacket(packet);
#if NETWORK_DEMO_TCP_DIAGNOSTICS
			if (packet.protocol == uint8(Network::IPv4Protocol::TCP) && result <= 0)
				XART1.OutFormat("[TCP-Submit] result=%d src=%u.%u.%u.%u dst=%u.%u.%u.%u bytes=%u ttl=%u id=%u\r\n",
					(int)result, packet.source.octet[0], packet.source.octet[1], packet.source.octet[2], packet.source.octet[3],
					packet.destination.octet[0], packet.destination.octet[1], packet.destination.octet[2], packet.destination.octet[3],
					(unsigned)packet.payload_length, (unsigned)packet.ttl, (unsigned)packet.request_id);
#endif
			return result;
		}
	};
	DemoIPv4 ipv4_network;
	Network::NetworkConfigSnapshot ipv4_config{};
	const Network::IPv4Address peer_ip{{192, 168, 1, 10}};
	Network::NetworkPacketContext active_packet{};
	Network::TransportPayloadContext active_payload{};
	stduint active_request_id = 0;
	uint32 udp_packets = 0, udp_replies = 0, udp_errors = 0;
	Network::MacAddress local_mac{};
	bool mac_restart_pending = false;
	uint32 arp_replies = 0, ping_replies = 0, transmit_failures = 0;

	YT8512_t phy;
	YT8512LinkInfo applied_link{};
	IIC_SOFT expander_bus(GPIOH[5], GPIOH[4], false);
	bool mac_running = false;
	bool link_reported = false;
	stdsint last_phy_error = 0;
	uint32 received_packets = 0;

	bool SendReply(stduint length);

	// SysTick 当前由 32 位毫秒计数驱动；按无符号差值扩展，不能把回绕当时间倒退。
	uint64 NetworkMilliseconds() {
		static uint32 previous = 0;
		static uint64 elapsed_ms = 0;
		const uint32 current = uint32(SysTick::getTick());
		elapsed_ms += uint32(current - previous);
		previous = current;
		return elapsed_ms;
	}

	// 连接对象和回显载荷在堆上；分发由本例程完成，不增加公共 Manager。
	Network::TCPObject** tcp_connections = nullptr;
	byte* tcp_buffers[2] = {};
	stduint tcp_lengths[2] = {}, tcp_offsets[2] = {};
	Network::TCPConnectionState tcp_states[2] = {Network::TCPConnectionState::Closed, Network::TCPConnectionState::Closed};
	Network::TransportError tcp_errors[2] = {};
	bool tcp_greeting_sent = false;
	uint32 tcp_raw_frames = 0, tcp_dispatched = 0, tcp_bad_checksum = 0, tcp_ipv4_rejected = 0;
	uint32 tcp_transmitted = 0, tcp_receive_traces = 0, tcp_transmit_traces = 0;
	uint32 tcp_generation = 0;
	Network::TCPConfig_t tcp_configuration{};

	bool CreateTCP(unsigned index) {
		if (tcp_connections[index]) {
			tcp_connections[index]->~TCPObject();
			network_heap->deallocate(tcp_connections[index]); tcp_connections[index] = nullptr;
		}
		if (index < 2 && !tcp_buffers[index]) tcp_buffers[index] = (byte*)network_heap->allocate(NETWORK_DEMO_TCP_BUFFER, 5);
		if (index < 2 && !tcp_buffers[index]) return false;
		auto* storage = network_heap->allocate(sizeof(Network::TCPObject), 5);
		if (!storage) return false;
		auto* connection = new (storage) Network::TCPObject();
		// 每次新连接改变初始序号；关闭后的 TIME-WAIT 仍由公共状态机保持。
		tcp_configuration.initial_sequence = uint32(NetworkMilliseconds()) + (++tcp_generation << 16);
		if (!connection->Initialize(ipv4_network, *network_heap, tcp_configuration)) {
			connection->~TCPObject(); network_heap->deallocate(connection); return false;
		}
		tcp_connections[index] = connection;
		if (index < 2) tcp_lengths[index] = tcp_offsets[index] = 0;
		return true;
	}

	// HTTP 应用缓冲和 TCP 连接分别回收；关闭后的连接继续接收重传并等待 TIME-WAIT。
	struct HTTPSession {
		Network::HTTPObject http;
		const char* body;
		stduint body_length, body_sent;
		bool response_started, client;
		char generated[NETWORK_DEMO_HTTP_BODY];
	};
	HTTPSession** http_sessions = nullptr;
	byte* http_discard = nullptr;
	uint32 http_accepted = 0, http_rejected = 0, http_responses = 0;
	static const char http_page[] =
		"<!doctype html><html><head><meta charset=\"utf-8\"><title>UniSYM Network</title>"
		"<style>body{font:18px sans-serif;margin:3em;background:#eef5fa;color:#18354b}"
		"a{color:#087cab}pre{padding:1em;background:white}</style></head><body>"
		"<h1>APOLLO STM32H7</h1><p>UniSYM HTTP Server is running.</p>"
		"<p><a href=\"/status\">Network status (JSON)</a></p>"
		"<p>UDP echo: 5000 | TCP echo: 5001</p>"
		"<p>Refresh this page to test a new HTTP connection.</p></body></html>";

	// 所有比较都带长度，请求缓冲无需补零。
	bool HTTPMatch(const char* text, stduint length, const char* expected) {
		if (length != Network::HTTPStringLength(expected)) return false;
		for0(i, length) if (text[i] != expected[i]) return false;
		return true;
	}

	// 只生成一次正文快照，HEAD 也使用同一份正文长度。
	void PrepareHTTPResponse(HTTPSession& session, uint64 now) {
		using namespace Network;
		const auto* request = session.http.getRequest();
		if (!request) return;
		HTTPResponseConfig_t response{};
		if (HTTPMatch(request->path, request->path_length, "/status")) {
			String text(session.generated, sizeof(session.generated));
			text.Format("{\"ip\":\"%u.%u.%u.%u\",\"link_up\":%u,\"uptime_ms_low32\":%u,\"rx\":%u,\"http_responses\":%u}\n",
				local_ip.octet[0], local_ip.octet[1], local_ip.octet[2], local_ip.octet[3],
				ETH1.getLinkState() == LinkState::Up ? 1U : 0U, (unsigned)now, received_packets, http_responses);
			session.body = session.generated; response.content_type = "application/json";
		} else if (HTTPMatch(request->path, request->path_length, "/") ||
			HTTPMatch(request->path, request->path_length, "/index.html")) {
			session.body = http_page;
		} else {
			response.status_code = 404; response.content_type = "text/plain; charset=utf-8"; session.body = "Not Found\n";
		}
		response.content_length = HTTPStringLength(session.body);
		session.body_length = HTTPMatch(request->method, request->method_length, "HEAD") ? 0 : response.content_length;
		session.response_started = session.http.BeginResponse(response);
		XART1.OutFormat("[HTTP] status=%u body=%u\r\n", response.status_code, (unsigned)response.content_length);
	}

	// TCP 与 HTTP 分别推进；HTTP 完成只表示下层已接受响应，TCP 仍需完成关闭。
	void PollHTTP() {
		using namespace Network;
		const uint64 now = NetworkMilliseconds();
		for (unsigned i = 2; i < NETWORK_DEMO_TCP_CONNECTIONS; ++i) {
			auto* connection = tcp_connections[i];
			if (!connection) continue;
			connection->Poll();
			auto*& session = http_sessions[i];
			if (connection->getConnectionState() == TCPConnectionState::Closed) {
				if (session) { session->~HTTPSession(); network_heap->deallocate(session); session = nullptr; }
				connection->~TCPObject(); network_heap->deallocate(connection); tcp_connections[i] = nullptr;
				continue;
			}
			if (!connection->isConnected()) continue;
			if (!session) {
				TransportMutablePayloadContext drain{}; drain.payload = http_discard; drain.capacity = NETWORK_DEMO_TCP_BUFFER;
				(void)connection->Receive(drain);
				continue;
			}
			if (session->http.getState() == HTTPState::Uninitialized) {
				HTTPConfig_t config{};
				config.role = session->client ? HTTPRole::Client : HTTPRole::Server;
				config.request_capacity = NETWORK_DEMO_HTTP_REQUEST;
				config.header_capacity = NETWORK_DEMO_HTTP_HEADER;
				config.send_capacity = NETWORK_DEMO_HTTP_SEND;
				config.header_timeout_ms = NETWORK_DEMO_HTTP_HEADER_TIMEOUT_MS;
				config.response_timeout_ms = NETWORK_DEMO_HTTP_SEND_TIMEOUT_MS;
				if (!session->http.Initialize(*connection, *network_heap, config)) {
					(void)connection->Close();
					session->~HTTPSession(); network_heap->deallocate(session); session = nullptr;
					continue;
				}
				if (session->client) {
					HTTPRequestConfig_t request{};
					request.host = NETWORK_DEMO_HTTP_CLIENT_HOST; request.path = NETWORK_DEMO_HTTP_CLIENT_PATH;
					if (!session->http.BeginRequest(request)) {
						(void)connection->Close();
						session->~HTTPSession(); network_heap->deallocate(session); session = nullptr;
						continue;
					}
				}
			}
			session->http.Poll(now);
			if (session->client) {
				const auto* response = session->http.getResponse();
				if (response && !session->response_started) {
					session->response_started = true;
					XART1.OutFormat("[HTTP Client] status=%u has_length=%u length=%u\r\n",
						response->status.status_code, response->has_content_length ? 1U : 0U, (unsigned)response->content_length);
				}
				ApplicationMutablePayloadContext input{};
				input.payload = http_discard; input.capacity = NETWORK_DEMO_TCP_BUFFER;
				const stdsint count = session->http.Receive(input);
				if (count > 0) {
					session->body_sent += stduint(count);
					XART1.out((const char*)http_discard, stduint(count));
				}
			}
			if (!session->client && session->http.getState() == HTTPState::RequestReady && !session->response_started)
				PrepareHTTPResponse(*session, now);
			if (!session->client && session->response_started && session->http.getState() == HTTPState::SendingResponse) {
				if (session->body_sent < session->body_length) {
					ApplicationPayloadContext output{session->body + session->body_sent, session->body_length - session->body_sent};
					const stdsint accepted = session->http.Send(output);
					if (accepted > 0) session->body_sent += stduint(accepted);
				}
				if (session->body_sent == session->body_length) (void)session->http.FinishResponse();
			}
			const auto state = session->http.getState();
			if (state == HTTPState::Complete || state == HTTPState::Failed) {
				if (state == HTTPState::Complete) {
					++http_responses;
					if (session->client) XART1.OutFormat("\r\n[HTTP Client] complete; body=%u bytes\r\n", (unsigned)session->body_sent);
				}
				else XART1.OutFormat("[HTTP] error=%d\r\n", (int)session->http.getError());
				(void)connection->Close();
				session->~HTTPSession(); network_heap->deallocate(session); session = nullptr;
			}
		}
	}

	// 四个应用上下文可复用，最多保留二十个含关闭阶段的 TCP 连接；满时拒绝而不覆盖旧状态。
	bool AcceptHTTP(const Network::IPv4PacketView& packet, const Network::TCPSegmentView& segment) {
		unsigned active = 0, retained = 0, slot = NETWORK_DEMO_TCP_CONNECTIONS;
		for (unsigned i = 2; i < NETWORK_DEMO_TCP_CONNECTIONS; ++i) {
			if (http_sessions[i]) ++active;
			if (tcp_connections[i]) ++retained;
			if (!tcp_connections[i] && slot == NETWORK_DEMO_TCP_CONNECTIONS) slot = i;
		}
		if (active >= NETWORK_DEMO_HTTP_ACTIVE || slot == NETWORK_DEMO_TCP_CONNECTIONS) {
			++http_rejected; XART1.OutFormat("[HTTP] Busy; active=%u retained=%u rejected=%u\r\n", active, retained, http_rejected); return false;
		}
		auto* storage = network_heap->allocate(sizeof(HTTPSession), NETWORK_TCP_BUFFER_ALIGNMENT_SHIFT);
		if (!storage) return false;
		auto* session = new (storage) HTTPSession{};
		if (!CreateTCP(slot)) { session->~HTTPSession(); network_heap->deallocate(session); return false; }
		http_sessions[slot] = session;
		tcp_connections[slot]->BeginPassiveConnection(local_ip, NETWORK_DEMO_HTTP_PORT, packet.source,
			segment.source_port, segment, tcp_configuration.initial_sequence);
		++http_accepted;
		XART1.OutFormat("[HTTP] Accepted=%u slot=%u\r\n", http_accepted, slot - 2);
		return true;
	}

	// KEYU 使用独立 HTTP 连接槽，不替换 KEYL 的 TCP 问候测试；旧连接继续完成 TIME-WAIT。
	void StartHTTPClient() {
		using namespace Network;
		unsigned active = 0, slot = NETWORK_DEMO_TCP_CONNECTIONS;
		for (unsigned i = 2; i < NETWORK_DEMO_TCP_CONNECTIONS; ++i) {
			if (http_sessions[i]) ++active;
			if (!tcp_connections[i] && slot == NETWORK_DEMO_TCP_CONNECTIONS) slot = i;
		}
		if (active >= NETWORK_DEMO_HTTP_ACTIVE || slot == NETWORK_DEMO_TCP_CONNECTIONS) {
			XART1.OutFormat("[HTTP Client] Busy; wait for connection reclamation\r\n"); return;
		}
		auto* storage = network_heap->allocate(sizeof(HTTPSession), NETWORK_HTTP_BUFFER_ALIGNMENT_SHIFT);
		if (!storage) return;
		auto* session = new (storage) HTTPSession{};
		session->client = true;
		if (!CreateTCP(slot)) { session->~HTTPSession(); network_heap->deallocate(session); return; }
		http_sessions[slot] = session;
		// 不同连接使用不同源端口，避免仍在关闭中的四元组发生重复。
		const uint16 port = uint16(NETWORK_DEMO_HTTP_CLIENT_LOCAL_PORT + slot - 2);
		const stdsint bound = tcp_connections[slot]->Bind({NetworkAddressIPv4(local_ip), port});
		const stdsint result = bound < 0 ? bound : tcp_connections[slot]->Connect({NetworkAddressIPv4(peer_ip), NETWORK_DEMO_HTTP_PORT});
		if (result < 0) {
			tcp_connections[slot]->~TCPObject(); network_heap->deallocate(tcp_connections[slot]); tcp_connections[slot] = nullptr;
			session->~HTTPSession(); network_heap->deallocate(session); http_sessions[slot] = nullptr;
		}
		XART1.OutFormat("[HTTP Client] GET http://%s%s result=%d\r\n",
			NETWORK_DEMO_HTTP_CLIENT_HOST, NETWORK_DEMO_HTTP_CLIENT_PATH, (int)result);
	}

	void ProcessTCP(const Network::IPv4PacketView& packet, const Network::EthernetFrameView& ethernet) {
		using namespace Network;
		TCPSegmentView segment{};
		++tcp_dispatched;
		if (!ParseTCPSegment(packet, segment)) {
			XART1.OutFormat("[TCP-RX] Parse failed; IP payload=%u\r\n", (unsigned)packet.payload_length);
			return;
		}
		if (!ValidateTCPIPv4Checksum(packet, segment)) {
			++tcp_bad_checksum;
			XART1.OutFormat("[TCP-RX] Checksum failed; port=%u flags=%02X\r\n",
				(unsigned)segment.destination_port, (unsigned)segment.flags);
			return;
		}
#if NETWORK_DEMO_TCP_DIAGNOSTICS
		if ((segment.flags & (TCPFlagSYN | TCPFlagFIN)) || tcp_receive_traces++ < NETWORK_DEMO_TCP_TRACE_LIMIT)
			XART1.OutFormat("[TCP-RX] %u.%u.%u.%u:%u -> %u flags=%02X seq=%u ack=%u bytes=%u\r\n",
				packet.source.octet[0], packet.source.octet[1], packet.source.octet[2], packet.source.octet[3],
				(unsigned)segment.source_port, (unsigned)segment.destination_port, (unsigned)segment.flags,
				(unsigned)segment.sequence, (unsigned)segment.acknowledgment, (unsigned)segment.payload_length);
#endif
		for0(i, NETWORK_DEMO_TCP_CONNECTIONS) if (tcp_connections[i]) {
			const auto& endpoints = tcp_connections[i]->getControl().context;
			if (endpoints.local.port == segment.destination_port && endpoints.remote.port == segment.source_port &&
				endpoints.remote.address == packet.source && tcp_connections[i]->getConnectionState() != TCPConnectionState::Closed) {
				const stdsint result = tcp_connections[i]->Input(packet);
				if (result < 0) XART1.OutFormat("[TCP-RX] Input=%d state=%u error=%d\r\n", (int)result,
					(unsigned)tcp_connections[i]->getConnectionState(), (int)tcp_connections[i]->getError());
				return;
			}
		}
		if (segment.flags & TCPFlagRST) return;
		if (segment.destination_port == NETWORK_DEMO_HTTP_PORT && (segment.flags & TCPFlagSYN) &&
			!(segment.flags & TCPFlagACK) && AcceptHTTP(packet, segment)) return;
		if (segment.destination_port != NETWORK_DEMO_TCP_PORT || !(segment.flags & TCPFlagSYN) ||
			(segment.flags & TCPFlagACK) ||
			(tcp_connections[0] && tcp_connections[0]->getConnectionState() != TCPConnectionState::Closed)) {
			// 无匹配连接或服务端槽忙时拒绝连接；复用公共组包函数和已验证的立即应答路径。
			const stduint length = BuildTCPIPv4Reset(reply_frame, receive_capacity, local_mac, ethernet.source,
				local_ip, packet, segment, 0);
			if (length) (void)SendReply(length);
			return;
		}
		if (!CreateTCP(0)) { XART1.OutFormat("[TCP] Server allocation failed\r\n"); return; }
		XART1.OutFormat("[TCP] Passive setup; before=%u header=%u window=%u\r\n",
			(unsigned)tcp_connections[0]->getConnectionState(), (unsigned)segment.header_length, (unsigned)segment.window);
		tcp_connections[0]->BeginPassiveConnection(local_ip, NETWORK_DEMO_TCP_PORT, packet.source,
			segment.source_port, segment, tcp_configuration.initial_sequence);
		const auto& endpoints = tcp_connections[0]->getControl().context;
		XART1.OutFormat("[TCP] Endpoints local=%u.%u.%u.%u:%u remote=%u.%u.%u.%u:%u\r\n",
			endpoints.local.address.octet[0], endpoints.local.address.octet[1], endpoints.local.address.octet[2], endpoints.local.address.octet[3],
			(unsigned)endpoints.local.port, endpoints.remote.address.octet[0], endpoints.remote.address.octet[1],
			endpoints.remote.address.octet[2], endpoints.remote.address.octet[3], (unsigned)endpoints.remote.port);
		XART1.OutFormat("[TCP] Passive setup; after=%u error=%d\r\n",
			(unsigned)tcp_connections[0]->getConnectionState(), (int)tcp_connections[0]->getError());
#if NETWORK_DEMO_TCP_DIAGNOSTICS
		const volatile uint8* sequence_bytes = segment.header->sequence;
		XART1.OutFormat("[TCP] SYN sequence bytes=%02X %02X %02X %02X decoded=%08X\r\n",
			(unsigned)sequence_bytes[0], (unsigned)sequence_bytes[1], (unsigned)sequence_bytes[2], (unsigned)sequence_bytes[3],
			(unsigned)segment.sequence);
		XART1.OutFormat("[TCP] SYN options:");
		for (stduint offset = TCPMinHeaderLength; offset < segment.header_length; ++offset)
			XART1.OutFormat(" %02X", (unsigned)((const uint8*)segment.header)[offset]);
		XART1.OutFormat("\r\n");
#endif
	}

	void StartTCPClient() {
		using namespace Network;
		if (tcp_connections[1] && tcp_connections[1]->getConnectionState() != TCPConnectionState::Closed) return;
		if (!CreateTCP(1)) { XART1.OutFormat("[TCP] Client allocation failed\r\n"); return; }
		tcp_greeting_sent = false;
		tcp_connections[1]->Bind({NetworkAddressIPv4(local_ip), NETWORK_DEMO_TCP_CLIENT_PORT});
		const stdsint status = tcp_connections[1]->Connect({NetworkAddressIPv4(peer_ip), NETWORK_DEMO_TCP_PORT});
		XART1.OutFormat("[TCP] Client connecting to 192.168.1.10:%u result=%d state=%u error=%d\r\n",
			NETWORK_DEMO_TCP_PORT, (int)status, (unsigned)tcp_connections[1]->getConnectionState(), (int)tcp_connections[1]->getError());
	}

	void PollTCP() {
		using namespace Network;
		for0(i, 2) {
			auto* connection = tcp_connections[i];
			if (!connection) continue;
			connection->Poll();
			const auto state = connection->getConnectionState();
			const auto error = connection->getError();
			if (state != tcp_states[i] || error != tcp_errors[i]) {
				tcp_states[i] = state; tcp_errors[i] = error;
				XART1.OutFormat("[TCP] %s state=%u error=%d\r\n", i ? "Client" : "Server", (unsigned)state, (int)connection->getError());
			}
			if (!connection->isConnected()) continue;
			TransportPayloadContext output{}; output.payload = tcp_buffers[i];
			if (i && !tcp_greeting_sent) {
				static const char greeting[] = "Hello from UniSYM TCP!\r\n";
				for0(j, sizeof(greeting) - 1) tcp_buffers[i][j] = greeting[j];
				tcp_lengths[i] = sizeof(greeting) - 1; tcp_offsets[i] = 0; tcp_greeting_sent = true;
			}
			if (tcp_offsets[i] < tcp_lengths[i]) {
				output.payload = tcp_buffers[i] + tcp_offsets[i]; output.payload_length = tcp_lengths[i] - tcp_offsets[i];
				const stdsint accepted = connection->Send(output);
				if (accepted > 0) tcp_offsets[i] += stduint(accepted);
				if (tcp_offsets[i] < tcp_lengths[i]) continue;
			}
			TransportMutablePayloadContext input{};
			input.payload = tcp_buffers[i]; input.capacity = NETWORK_DEMO_TCP_BUFFER;
			const stdsint received = connection->Receive(input);
			if (received > 0) {
				if (!i) { tcp_lengths[i] = stduint(received); tcp_offsets[i] = 0; }
				else { XART1.OutFormat("[TCP] Client received %u bytes: ", (unsigned)received);
					XART1.out((const char*)tcp_buffers[i], stduint(received)); XART1.OutFormat("\r\n"); }
			} else if (!received && connection->isReceiveClosed()) (void)connection->Close();
		}
	}

	void PollTCPKeys(uint64 now) {
		static bool previous[3] = {true, true, true}, stable[3] = {true, true, true};
		static uint64 changed[3] = {};
		const bool level[3] = {bool(KEYL), bool(KEYD), !bool(KEYU)};
		for0(i, 3) {
			if (level[i] != previous[i]) { previous[i] = level[i]; changed[i] = now; }
			if (level[i] == stable[i] || now - changed[i] < NETWORK_DEMO_KEY_DEBOUNCE_MS) continue;
			stable[i] = level[i];
			if (!stable[i]) {
				if (!i) StartTCPClient();
				else if (i == 2) StartHTTPClient();
				else if (tcp_connections[1]) (void)tcp_connections[1]->Close();
			}
		}
	}

	void PacketTransmitted(const Network::NetworkPacketContext& packet, uint64 accepted_ms) {
		if (packet.protocol == uint8(Network::IPv4Protocol::TCP)) {
			++tcp_transmitted;
#if NETWORK_DEMO_TCP_DIAGNOSTICS
			if (packet.payload_length >= Network::TCPMinHeaderLength) {
				const auto* header = (const Network::TCPHeader*)packet.payload;
				if ((header->flags & (Network::TCPFlagSYN | Network::TCPFlagFIN | Network::TCPFlagRST)) ||
					tcp_transmit_traces++ < NETWORK_DEMO_TCP_TRACE_LIMIT)
					XART1.OutFormat("[TCP-TX] accepted id=%u %u -> %u flags=%02X seq=%u ack=%u\r\n",
						(unsigned)packet.request_id, (unsigned)Network::EthernetRead16(header->source_port),
						(unsigned)Network::EthernetRead16(header->destination_port), (unsigned)header->flags,
						(unsigned)Network::TCPRead32(header->sequence), (unsigned)Network::TCPRead32(header->acknowledgment));
			}
#endif
			for0(i, NETWORK_DEMO_TCP_CONNECTIONS) if (tcp_connections[i] && tcp_connections[i]->NotifyTransmit(packet.request_id, accepted_ms)) return;
			return;
		}
		if (packet.protocol != uint8(Network::IPv4Protocol::UDP)) return;
		if (packet.payload_length >= Network::UDPHeaderLength &&
			Network::EthernetRead16(((const Network::UDPHeader*)packet.payload)->source_port) == Network::DHCPClientPort) return;
		if (!packet.request_id) ++udp_replies;
		else XART1.OutFormat("[UDP] Active request=%u submitted to ETH\r\n", (unsigned)packet.request_id);
	}

	void PacketFailed(const Network::NetworkPacketContext& packet, Network::NetworkError error) {
		if (packet.protocol == uint8(Network::IPv4Protocol::UDP) && packet.payload_length >= Network::UDPHeaderLength &&
			Network::EthernetRead16(((const Network::UDPHeader*)packet.payload)->source_port) == Network::DHCPClientPort) {
			XART1.OutFormat("[DHCP] Transmit failed=%d\r\n", (int)error);
			return;
		}
		if (packet.protocol == uint8(Network::IPv4Protocol::TCP)) {
			XART1.OutFormat("[TCP-TX] failed id=%u error=%d\r\n", (unsigned)packet.request_id, (int)error);
			for0(i, NETWORK_DEMO_TCP_CONNECTIONS) if (tcp_connections[i] && tcp_connections[i]->NotifyError(packet.request_id, error)) return;
			return;
		}
		++udp_errors;
		if (error == Network::NetworkError::Failure) {
			++transmit_failures;
			mac_restart_pending = true;
			ETH1.setLinkState(Network::LinkState::Unknown);
		}
		XART1.OutFormat("[IPv4] request=%u failed=%d\r\n", (unsigned)packet.request_id, (int)error);
	}

	bool ProcessIPv4(const Network::EthernetFrameView& ethernet);

	bool InitializeIPv4() {
		tcp_connections = (Network::TCPObject**)network_heap->allocate(
			NETWORK_DEMO_TCP_CONNECTIONS * sizeof(*tcp_connections), NETWORK_TCP_BUFFER_ALIGNMENT_SHIFT);
		http_sessions = (HTTPSession**)network_heap->allocate(
			NETWORK_DEMO_TCP_CONNECTIONS * sizeof(*http_sessions), NETWORK_TCP_BUFFER_ALIGNMENT_SHIFT);
		http_discard = (byte*)network_heap->allocate(NETWORK_DEMO_TCP_BUFFER, NETWORK_TCP_BUFFER_ALIGNMENT_SHIFT);
		if (!tcp_connections || !http_sessions || !http_discard) {
			if (tcp_connections) network_heap->deallocate(tcp_connections);
			if (http_sessions) network_heap->deallocate(http_sessions);
			if (http_discard) network_heap->deallocate(http_discard);
			tcp_connections = nullptr; http_sessions = nullptr; http_discard = nullptr;
			return false;
		}
		for0(i, NETWORK_DEMO_TCP_CONNECTIONS) { tcp_connections[i] = nullptr; http_sessions[i] = nullptr; }
		if (!NETWORK_DEMO_DHCP) local_ip = static_ip;
		ipv4_config.ipv4.address = local_ip;
		if (!NETWORK_DEMO_DHCP) {
			ipv4_config.ipv4.netmask = netmask;
			ipv4_config.ipv4.source = Network::NetworkConfigSource::Static;
		}
		ipv4_network.handler_milliseconds = NetworkMilliseconds;
		ipv4_network.handler_transmit = PacketTransmitted;
		ipv4_network.handler_error = PacketFailed;
		ipv4_network.handler_input = ProcessIPv4;
		return ipv4_network.Initialize(ETH1, ipv4_config, *network_heap);
	}

	// 地址或路由变动时丢弃旧会话，防止使用旧源地址继续发送；单纯续租不拆连接。
	void ClearNetworkSessions() {
		if (active_request_id) ipv4_network.CancelPacket(active_request_id);
		active_request_id = 0;
		udp_queue.Clear();
		if (!tcp_connections || !http_sessions) return;
		for0(i, NETWORK_DEMO_TCP_CONNECTIONS) {
			if (http_sessions[i]) {
				http_sessions[i]->~HTTPSession(); network_heap->deallocate(http_sessions[i]); http_sessions[i] = nullptr;
			}
			if (tcp_connections[i]) {
				tcp_connections[i]->~TCPObject(); network_heap->deallocate(tcp_connections[i]); tcp_connections[i] = nullptr;
			}
		}
		for0(i, 2) {
			tcp_lengths[i] = tcp_offsets[i] = 0;
			tcp_states[i] = Network::TCPConnectionState::Closed;
			tcp_errors[i] = Network::TransportError{};
		}
		tcp_greeting_sent = false;
	}

	void ShowIPv4() {
		buf.Format("IPv4: %u.%u.%u.%u (%s)", local_ip.octet[0], local_ip.octet[1],
			local_ip.octet[2], local_ip.octet[3], NETWORK_DEMO_DHCP ? "DHCP" : "static");
		LTDC[1].DrawRectangle(GrafRect(0, 225, 800, 32, Color::FromRGB888(0xFFFFFF)));
		ltdc_text(10, 230, _buf);
	}

	// 回调均在主循环调用，不能从 ETH 中断调用 DHCP::Input/Poll。
	void ApplyDHCPConfig(const Network::DHCPClientConfig* lease) {
		using namespace Network;
		const bool changed = !lease || !(local_ip == lease->address) ||
			!(ipv4_config.ipv4.netmask == lease->netmask) || !(ipv4_config.ipv4.gateway == lease->router);
		if (changed) ClearNetworkSessions();
		ipv4_config = {};
		ipv4_config.link_up = mac_running;
		if (lease) {
			ipv4_config.ipv4.address = lease->address;
			ipv4_config.ipv4.netmask = lease->netmask;
			ipv4_config.ipv4.gateway = lease->router;
			ipv4_config.ipv4.source = NetworkConfigSource::DHCP;
			ipv4_config.ipv4.dns = lease->dns;
			ipv4_config.ipv4.dns_count = lease->dns_count;
			ipv4_config.ipv4.dns_source = lease->has_dns ? NetworkConfigSource::DHCP : NetworkConfigSource::None;
			for0(i, lease->dns_count) ipv4_config.ipv4.dns_servers[i] = lease->dns_servers[i];
			ipv4_config.ipv4.lease_seconds = lease->lease_time;
			ipv4_config.default_route.gateway = lease->router;
			ipv4_config.default_route.up = !lease->router.isZero();
			ipv4_config.default_route.source = NetworkConfigSource::DHCP;
		}
		const stdsint result = ipv4_network.ApplyConfig(ipv4_config);
		local_ip = result < 0 ? IPv4Address{} : ipv4_config.ipv4.address;
		if (!lease || result < 0) dhcp->phase = 0;
		else if (changed) {
			dhcp->candidate = local_ip; dhcp->phase = 2; dhcp->announcements = 0;
			dhcp->next_ms = NetworkMilliseconds();
		}
		ShowIPv4();
		if (result < 0) XART1.OutFormat("[DHCP] ApplyConfig failed=%d\r\n", (int)result);
		else if (!lease) XART1.OutFormat("[DHCP] Lease withdrawn; ordinary traffic paused\r\n");
		else {
			XART1.OutFormat("[DHCP] Bound %u.%u.%u.%u mask=%u.%u.%u.%u lease=%u seconds\r\n",
				local_ip.octet[0], local_ip.octet[1], local_ip.octet[2], local_ip.octet[3],
				lease->netmask.octet[0], lease->netmask.octet[1], lease->netmask.octet[2], lease->netmask.octet[3],
				(unsigned)lease->lease_time);
			XART1.OutFormat("[DHCP] Gateway=%u.%u.%u.%u DNS=%u.%u.%u.%u server=%u.%u.%u.%u\r\n",
				lease->router.octet[0], lease->router.octet[1], lease->router.octet[2], lease->router.octet[3],
				lease->dns.octet[0], lease->dns.octet[1], lease->dns.octet[2], lease->dns.octet[3],
				lease->server.octet[0], lease->server.octet[1], lease->server.octet[2], lease->server.octet[3]);
		}
	}

	uint32 DHCPRandom() {
		dhcp->random ^= dhcp->random << 13; dhcp->random ^= dhcp->random >> 17; dhcp->random ^= dhcp->random << 5;
		if (!dhcp->random) dhcp->random = Network::DHCPMagicCookie;
		return dhcp->random;
	}

	bool CheckDHCPAddress(const Network::IPv4Address& address) {
		dhcp->candidate = address; dhcp->phase = 1; dhcp->probes = 0;
		dhcp->next_ms = NetworkMilliseconds() + DHCPRandom() % (NETWORK_DEMO_DHCP_PROBE_WAIT_MS + 1);
		XART1.OutFormat("[DHCP] Checking candidate %u.%u.%u.%u\r\n",
			address.octet[0], address.octet[1], address.octet[2], address.octet[3]);
		return true;
	}

	bool InitializeDHCP() {
		if (!NETWORK_DEMO_DHCP) return true;
		static_assert(NETWORK_DEMO_ALIGNMENT_SHIFT >= 5 &&
			NETWORK_DEMO_ALIGNMENT_SHIFT < sizeof(stduint) * 8 &&
			NETWORK_DEMO_DHCP_PROBE_COUNT && NETWORK_DEMO_DHCP_ANNOUNCE_COUNT &&
			NETWORK_DEMO_DHCP_PROBE_MAX_MS >= NETWORK_DEMO_DHCP_PROBE_MIN_MS &&
			NETWORK_DEMO_DHCP_PROBE_MIN_MS && NETWORK_DEMO_DHCP_ANNOUNCE_WAIT_MS &&
			NETWORK_DEMO_DHCP_ANNOUNCE_INTERVAL_MS && NETWORK_DEMO_DHCP_SEND_RETRY_MS,
			"Invalid DHCP ARP timing");
		const stduint alignment = stduint(1) << NETWORK_DEMO_ALIGNMENT_SHIFT;
		const stduint offset = (sizeof(DHCPDemo) + alignment - 1) & ~(alignment - 1);
		void* memory = network_heap->allocate(offset + NETWORK_DHCP_PACKET_CAPACITY + Network::UDPHeaderLength,
			NETWORK_DEMO_ALIGNMENT_SHIFT);
		if (!memory) return false;
		dhcp = new (memory) DHCPDemo{};
		dhcp->random = uint32(NetworkMilliseconds()) ^ Network::DHCPMagicCookie;
		dhcp->transport.setNetwork(&ipv4_network);
		dhcp->transport.setPacketBuffer((byte*)memory + offset, NETWORK_DHCP_PACKET_CAPACITY + Network::UDPHeaderLength);
		dhcp->client.handler_config = ApplyDHCPConfig;
		dhcp->client.handler_check = CheckDHCPAddress;
		const bool ok = dhcp->transport.Bind({Network::NetworkAddressIPv4(Network::IPv4Address{}), Network::DHCPClientPort}) >= 0 &&
			dhcp->client.Initialize(dhcp->transport, *network_heap, local_mac);
		if (!ok) { dhcp->~DHCPDemo(); network_heap->deallocate(dhcp); dhcp = nullptr; }
		return ok;
	}

	void UpdateDHCPLink(bool up) {
		if (!dhcp || up == dhcp->started) return;
		dhcp->started = up;
		if (up) {
			uint32 transaction = DHCPRandom() ^ ++dhcp->generation;
			if (!transaction) transaction = Network::DHCPMagicCookie;
			dhcp->client.Start(transaction, NetworkMilliseconds());
			XART1.OutFormat("[DHCP] Acquisition started; no static fallback\r\n");
		} else {
			dhcp->client.Stop(); dhcp->phase = 0;
			ClearNetworkSessions();
		}
	}

	const char* DHCPStateName(Network::DHCPClientState state) {
		using Network::DHCPClientState;
		switch (state) {
		case DHCPClientState::Init: return "Init";
		case DHCPClientState::Discovering: return "Discovering";
		case DHCPClientState::Offered: return "Offered";
		case DHCPClientState::Requesting: return "Requesting";
		case DHCPClientState::Bound: return "Bound";
		case DHCPClientState::Nak: return "NAK; waiting to restart";
		case DHCPClientState::Checking: return "Checking";
		case DHCPClientState::Renewing: return "Renewing";
		case DHCPClientState::Rebinding: return "Rebinding";
		case DHCPClientState::Declining: return "DECLINE; waiting to restart";
		case DHCPClientState::Releasing: return "Releasing";
		default: return "Retry wait";
		}
	}

	// 非阻塞推进协议及 ARP 探测；发包失败不算作一次有效探测。
	void PollDHCP(uint64 now) {
		if (!dhcp) return;
		dhcp->client.Poll(now);
		const auto state = dhcp->client.getState();
		if (state != dhcp->reported) {
			dhcp->reported = state;
			XART1.OutFormat("[DHCP] %s error=%d\r\n", DHCPStateName(state), (int)dhcp->client.getError());
		}
		if (!mac_running || mac_restart_pending || !dhcp->phase || now < dhcp->next_ms) return;
		if (dhcp->phase == 1) {
			if (state != Network::DHCPClientState::Checking) { dhcp->phase = 0; return; }
			if (dhcp->probes == NETWORK_DEMO_DHCP_PROBE_COUNT) {
				dhcp->client.ConfirmAddress(true);
			} else {
				if (!SendReply(Network::BuildArpEthernetIPv4Request(reply_frame, receive_capacity,
					local_mac, Network::IPv4Address{}, dhcp->candidate))) {
					dhcp->next_ms = now + NETWORK_DEMO_DHCP_SEND_RETRY_MS; return;
				}
				++dhcp->probes;
				dhcp->next_ms = now + (dhcp->probes == NETWORK_DEMO_DHCP_PROBE_COUNT ?
					NETWORK_DEMO_DHCP_ANNOUNCE_WAIT_MS : NETWORK_DEMO_DHCP_PROBE_MIN_MS +
					DHCPRandom() % (NETWORK_DEMO_DHCP_PROBE_MAX_MS - NETWORK_DEMO_DHCP_PROBE_MIN_MS + 1));
				return;
			}
		}
		if (dhcp->phase == 2) {
			if (SendReply(Network::BuildArpEthernetIPv4Request(reply_frame, receive_capacity,
				local_mac, local_ip, local_ip))) {
				if (++dhcp->announcements >= NETWORK_DEMO_DHCP_ANNOUNCE_COUNT) dhcp->phase = 0;
				dhcp->next_ms = now + NETWORK_DEMO_DHCP_ANNOUNCE_INTERVAL_MS;
			} else dhcp->next_ms = now + NETWORK_DEMO_DHCP_SEND_RETRY_MS;
		}
	}

	void SendActiveUDP() {
		static const char text[] = "Hello from UniSYM IPv4!";
		active_payload = {
			{{Network::NetworkAddressIPv4(local_ip), udp_port},
			 {Network::NetworkAddressIPv4(peer_ip), NETWORK_DEMO_PEER_PORT}},
			text, sizeof(text) - 1
		};
		if (udp.BuildPacket(active_packet, active_payload) < 0) return;
		active_request_id = ipv4_network.AllocateRequestID();
		if (!active_request_id) return;
		active_packet.request_id = active_request_id;
		const stdsint result = ipv4_network.SendPacket(active_packet);
		XART1.OutFormat("[UDP] KEYR request=%u queued=%d; peer=192.168.1.10:%u\r\n",
			(unsigned)active_request_id, (int)result, (unsigned)NETWORK_DEMO_PEER_PORT);
	}

	void PollKey(uint64 now_ms) {
		static bool previous = true, stable = true;
		static uint64 changed_ms = 0;
		const bool level = bool(KEYR);
		if (level != previous) { previous = level; changed_ms = now_ms; }
		if (level != stable && now_ms - changed_ms >= NETWORK_DEMO_KEY_DEBOUNCE_MS) {
			stable = level;
			if (!stable) SendActiveUDP();
		}
	}

	bool InitializeBuffers() {
		new (network_heap) Mempool();
		network_heap->enable_auto_expand = false;
		network_heap->Append(Slice{heap_base, heap_size});
		constexpr stduint alignment = stduint(1) << NETWORK_DEMO_ALIGNMENT_SHIFT;
		const stduint entries_bytes = (sizeof(Network::UDPDatagramContext) * udp_depth + alignment - 1) & ~(alignment - 1);
		const stduint transmit_bytes = (udp_capacity + Network::UDPHeaderLength + alignment - 1) & ~(alignment - 1);
		const stduint bytes = entries_bytes + receive_capacity * 2 +
			udp_depth * udp_capacity + transmit_bytes + udp_capacity;
		auto* storage = (byte*)network_heap->allocate(bytes, NETWORK_DEMO_ALIGNMENT_SHIFT);
		if (!storage) return false;
		auto* entries = (Network::UDPDatagramContext*)storage;
		byte* cursor = storage + entries_bytes;
		received_frame = cursor; cursor += receive_capacity;
		reply_frame = cursor; cursor += receive_capacity;
		byte* pending = cursor; cursor += udp_depth * udp_capacity;
		byte* transmit = cursor; cursor += transmit_bytes;
		udp_received.payload = cursor;
		udp_received.capacity = udp_capacity;
		if (!udp_queue.setBuffer(entries, udp_depth, pending, udp_depth * udp_capacity)) {
			network_heap->deallocate(storage);
			return false;
		}
		udp.setNetwork(&ipv4_network);
		udp.setPacketBuffer(transmit, udp_capacity + Network::UDPHeaderLength);
		udp.setReceiveQueue(&udp_queue);
		if (udp.Bind({Network::NetworkAddressIPv4(Network::IPv4Address{}), udp_port}) < 0) {
			udp.setReceiveQueue(nullptr);
			udp_queue.setBuffer(nullptr, 0, nullptr, 0);
			network_heap->deallocate(storage);
			return false;
		}
		XART1.OutFormat("[Memory] SDRAM heap=%08X size=%u; network buffers=%u bytes\r\n",
			(unsigned)heap_base, (unsigned)heap_size, (unsigned)bytes);
		return true;
	}

	void ConfigureMemory() {
		// SDRAM 与 ETH 描述符/接收区使用 Normal 非缓存内存，允许普通非对齐访问。
		Reference_T<uint32> control(0xE000ED94U), region(0xE000ED98U);
		Reference_T<uint32> base(0xE000ED9CU), attributes(0xE000EDA0U);
		__DMB();
		control = 0;
		__DSB();
		region = 0;
		base = 0xC0000000;
		attributes = 1U | (23U << 1) | (1U << 19) | (3U << 24);
		region = 1;
		base = descriptor_base;
		attributes = 1U | (12U << 1) | (1U << 19) | (3U << 24);
		control = 5;
		__DSB();
		__ISB();
	}

	void ShowStatus(const char* text) {
		LTDC[1].DrawRectangle(GrafRect(0, 140, 800, 32, Color::FromRGB888(0xFFFFFF)));
		ltdc_text(10, 145, text);
	}

	void DelayIIC() {
		for (volatile unsigned i = 0; i < 500; ++i) { _ASM volatile("nop"); }
	}

	bool WriteExpander(byte value) {
		expander_bus.SendStart(0x20);
		if (!expander_bus.getError()) static_cast<IIC_t&>(expander_bus).Send(value, true);
		const bool success = !expander_bus.getError();
		expander_bus.SendStop();
		return success;
	}

	bool ReadExpander(byte& value) {
		expander_bus.SendStart();
		static_cast<IIC_t&>(expander_bus).Send(0x41, true);
		if (expander_bus.getError()) { expander_bus.SendStop(); return false; }
		value = expander_bus.ReadByte(true, false);
		expander_bus.SendStop();
		return true;
	}

	bool ResetPHY() {
		expander_bus.func_delay = DelayIIC;
		expander_bus.setMode();
		byte value = 0, readback = 0;
		if (!ReadExpander(value)) return false;
		XART1.OutFormat("[ResetDiag] PCF before=%02X\r\n", (unsigned)value);
		// 按本板实测极性复位；图纸极性不能代替实际读数。
		Reference_T<byte> bits((pureptr_t)&value);
		bits.setof(7, phy_reset_level);
		if (!WriteExpander(value)) return false;
		SysDelay_ms(100);
		if (!ReadExpander(readback)) return false;
		XART1.OutFormat("[ResetDiag] assert write=%02X read=%02X\r\n", (unsigned)value, (unsigned)readback);
		bits.setof(7, !phy_reset_level);
		if (!WriteExpander(value)) return false;
		SysDelay_ms(100);
		if (!ReadExpander(readback)) return false;
		XART1.OutFormat("[ResetDiag] release write=%02X read=%02X\r\n", (unsigned)value, (unsigned)readback);
		return true;
	}

	void ConfigurePins() {
		GPIO_Pin* const pins[] = {
			&GPIOA[1], &GPIOA[2], &GPIOA[7], &GPIOB[11],
			&GPIOC[1], &GPIOC[4], &GPIOC[5], &GPIOG[13], &GPIOG[14],
		};
		for (unsigned i = 0; i < sizeof(pins) / sizeof(pins[0]); ++i) {
			pins[i]->setMode(GPIOMode::OUT_AF_PushPull, GPIOSpeed::Veryhigh);
			// AF 模式不会清除原有上下拉；与参考例程 GPIO_NOPULL 一致。
			pins[i]->getParent()[GPIOReg::PULLS].maset(2 * pins[i]->getID(), 2, 0);
			pins[i]->_set_alternate(11);
		}
	}

	void DumpNetworkConfiguration() {
		GPIO_Pin* const pins[] = {
			&GPIOA[1], &GPIOA[2], &GPIOA[7], &GPIOB[11],
			&GPIOC[1], &GPIOC[4], &GPIOC[5], &GPIOG[13], &GPIOG[14],
		};
		for (GPIO_Pin* pin : pins) {
			const byte number = pin->getID();
			auto& port = pin->getParent();
			XART1.OutFormat("[PinCfg] P%c%u mode=%u AF=%u type=%u speed=%u pull=%u\r\n",
				(int)('A' + port.getID()), (unsigned)number,
				(unsigned)port[GPIOReg::MODER].masof(2 * number, 2),
				(unsigned)pin->getAlternate(), (unsigned)port[GPIOReg::OTYPER].bitof(number),
				(unsigned)port[GPIOReg::SPEED].masof(2 * number, 2),
				(unsigned)port[GPIOReg::PULLS].masof(2 * number, 2));
		}
		XART1.OutFormat("[ClockCfg] CR=%08X CFGR=%08X PLLCKSELR=%08X PLLCFGR=%08X\r\n",
			(uint32)RCC[RCCReg::CR], (uint32)RCC[RCCReg::CFGR],
			(uint32)RCC[RCCReg::PLLCKSELR], (uint32)RCC[RCCReg::PLLCFGR]);
		XART1.OutFormat("[ClockCfg] PLL1DIVR=%08X PLL1FRACR=%08X D1=%08X D2=%08X D3=%08X\r\n",
			(uint32)RCC[RCCReg::PLL1DIVR], (uint32)RCC[RCCReg::PLL1FRACR],
			(uint32)RCC[RCCReg::D1CFGR], (uint32)RCC[RCCReg::D2CFGR], (uint32)RCC[RCCReg::D3CFGR]);
		XART1.OutFormat("[ClockCfg] AHB4ENR=%08X AHB1RSTR=%08X APB4RSTR=%08X\r\n",
			(uint32)RCC[RCCReg::AHB4ENR], (uint32)RCC[RCCReg::AHB1RSTR], (uint32)RCC[RCCReg::APB4RSTR]);
		XART1.OutFormat("[ClockCfg] core=%u HCLK=%u APB1=%u APB2=%u APB3=%u APB4=%u\r\n",
			(unsigned)RCC.Sysclock.getCoreFrequency(), (unsigned)RCC.getFrequencyHCLK(),
			(unsigned)RCC.getFrequencyPCLK1(), (unsigned)RCC.getFrequencyPCLK2(),
			(unsigned)RCC.getFrequencyD1PCLK1(), (unsigned)RCC.getFrequencyD3PCLK1());
	}

	bool ReadPHY(void* context, byte address, byte reg, uint16& value) {
		uint32 raw = 0;
		bool success = static_cast<ETH_t*>(context)->ReadPHYRegister(address, reg, &raw);
		value = (uint16)raw;
		return success;
	}

	bool WritePHY(void* context, byte address, byte reg, uint16 value) {
		return static_cast<ETH_t*>(context)->WritePHYRegister(address, reg, value);
	}

	uint64 TickPHY(void* context) {
		(void)context;
		return SysTick::getTick();
	}

	void DiagnoseMDIO() {
		// DS00002165B 3.5：独立于 MAC 的慢速 SMI 读；仅失败分支临时接管 MDC/MDIO。
		const uint32 pull = GPIOA[GPIOReg::PULLS].masof(4, 2);
		GPIOC[1] = false;
		GPIOC[1].setMode(GPIOMode::OUT_PushPull);
		GPIOA[2].setMode(GPIOMode::OUT_OpenDrain).setPull(true);
		GPIOA[2] = false;
		DelayIIC();
		const bool mdio_low = GPIOA[2];
		GPIOA[2] = true;
		DelayIIC();
		const bool mdio_released = GPIOA[2];
		XART1.OutFormat("[MDIO-Pin] low=%u released=%u (expected 0/1)\r\n",
			(unsigned)mdio_low, (unsigned)mdio_released);
		auto write_bit = [](bool value) {
			GPIOC[1] = false;
			GPIOA[2] = value;
			DelayIIC();
			GPIOC[1] = true;
			DelayIIC();
			GPIOC[1] = false;
		};
		auto read_bit = []() -> bool {
			DelayIIC();
			GPIOC[1] = true;
			DelayIIC();
			GPIOC[1] = false;
			DelayIIC();// 允许 PHY 在下降沿后更新 MDIO，再采样。
			return bool(GPIOA[2]);
		};
		for (byte address = 0; address <= 1; ++address) {
			for (byte reg = 2; reg <= 3; ++reg) {
				GPIOA[2] = true;
				GPIOA[2].setMode(GPIOMode::OUT_OpenDrain).setPull(true);
				for (byte i = 0; i < 32; ++i) write_bit(true);
				const uint16 command = (6U << 10) | (uint16(address) << 5) | reg;
				for (int bit = 13; bit >= 0; --bit) write_bit((command & (1U << bit)) != 0);
				GPIOA[2].setMode(GPIOMode::IN_Pull).setPull(true);
				// 释放 MDIO 后第一个下降沿采到 TA 的0；随后正好读取16位数据。
				const bool acknowledged = !read_bit();
				uint16 value = 0;
				for (byte bit = 0; bit < 16; ++bit) value = uint16((value << 1) | read_bit());
				read_bit(); read_bit();
				XART1.OutFormat("[MDIO-GPIO] addr=%u reg=%u ack=%u value=%04X\r\n",
					(unsigned)address, (unsigned)reg, (unsigned)acknowledged, (unsigned)value);
			}
		}
		ConfigurePins();
		GPIOA[GPIOReg::PULLS].maset(4, 2, pull);
	}

	void DiagnoseResetLevels() {
		byte saved = 0, readback = 0;
		if (!ReadExpander(saved)) {
			XART1.OutFormat("[ResetLevel] Cannot read PCF8574\r\n");
			return;
		}
		// 不预设板级反相电路：仅失败诊断比较两种 P7 电平，最后恢复原值。
		for (int level = 1; level >= 0; --level) {
			byte value = saved;
			Reference_T<byte>((pureptr_t)&value).setof(7, level != 0);
			if (!WriteExpander(value)) {
				XART1.OutFormat("[ResetLevel] P7=%u write failed\r\n", (unsigned)level);
				break;
			}
			SysDelay_ms(100);
			if (!ReadExpander(readback)) {
				XART1.OutFormat("[ResetLevel] P7=%u readback failed\r\n", (unsigned)level);
				break;
			}
			XART1.OutFormat("[ResetLevel] P7=%u PCF=%02X; probing MDIO\r\n", (unsigned)level, (unsigned)readback);
			DiagnoseMDIO();
		}
		if (!WriteExpander(saved)) XART1.OutFormat("[ResetLevel] Restore PCF failed\r\n");
		SysDelay_ms(100);
	}

	bool InitializeMAC() {
		ETHConfig_t config{};
		config.mac_addr = mac_address;
		config.media_interface = ETHInterface::RMII;
		config.rx_desc = receive_descriptors;
		config.tx_desc = transmit_descriptors;
		config.rx_buff_len = receive_capacity;
		if (!ETH1.setMode(config)) {
			XART1.OutFormat("[ETH] Init failed; error=%08X\r\n", ETH1.getError());
			DumpNetworkConfiguration();
			// 仅失败时诊断：区分 MAC 复位等待、接口选择与 PHY 管理口可达性。
			XART1.OutFormat("[ETHDiag] AHB1ENR=%08X APB4ENR=%08X PMCR=%08X DMAMR=%08X\r\n",
				(uint32)RCC[RCCReg::AHB1ENR], (uint32)RCC[RCCReg::APB4ENR],
				(uint32)Reference_T<uint32>((pureptr_t)&SYSCFG->PMCR), (uint32)ETH1[ETHReg::DMAMR]);
			XART1.OutFormat("[ETHDiag] PA_MODER=%08X PA_AFRL=%08X PC_AFRL=%08X PG_AFRH=%08X\r\n",
				(uint32)GPIOA[GPIOReg::MODER], (uint32)GPIOA[GPIOReg::AFRL],
				(uint32)GPIOC[GPIOReg::AFRL], (uint32)GPIOG[GPIOReg::AFRH]);
			// setMode 在复位超时前尚未设置 MDC 分频；先配置分频再尝试管理口读取。
			ETH1.setMDIOClockRange();
			const byte registers[] = {2, 3, 0, 1};
			for (byte reg : registers) {
				uint32 value = 0;
				const bool success = ETH1.ReadPHYRegister(0, reg, &value);
				XART1.OutFormat("[PHYDiag] addr=0 reg=%u ok=%u value=%04X MDIOAR=%08X\r\n",
					(unsigned)reg, (unsigned)success, value, (uint32)ETH1[ETHReg::MACMDIOAR]);
			}
			// 此处额外诊断地址1，不扫描或改变正常配置。
			for (byte reg = 2; reg <= 3; ++reg) {
				uint32 value = 0;
				const bool success = ETH1.ReadPHYRegister(1, reg, &value);
				XART1.OutFormat("[PHYDiag] addr=1 reg=%u ok=%u value=%04X\r\n",
					(unsigned)reg, (unsigned)success, value);
			}
			XART1.OutFormat("[ETHDiag] HCLK=%u\r\n", (unsigned)RCC.getFrequencyHCLK());
			DiagnoseResetLevels();
			ShowStatus("ETH initialization failed");
			return false;
		}
		for (uint32 i = 0; i < _ETH_RX_DESC_CNT; ++i) {
			if (!ETH1.setReceiveBuffer(i, (byte*)(receive_base + i * receive_capacity))) {
				ShowStatus("ETH RX buffer setup failed");
				return false;
			}
		}
		return true;
	}

	bool InitializeNetwork() {
		// 先释放硬件复位并提供 RMII REF_CLK，再等待 MAC 软件复位完成。
		if (!ResetPHY()) {
			XART1.OutFormat("[PHY] PCF8574 reset failed; IIC=%u\r\n", (unsigned)expander_bus.getError());
			ShowStatus("PHY reset failed (PCF8574)");
			return false;
		}
		ConfigurePins();
		if (!InitializeMAC()) return false;
		local_mac = ETH1.getAddress();
		YT8512Config_t phy_config{};
		phy_config.address = 0;// 本板硬件 MDIO 已确认地址0、ID 0000:0128。
		phy_config.io.context = &ETH1;
		phy_config.io.handler_read = ReadPHY;
		phy_config.io.handler_write = WritePHY;
		phy_config.io.handler_tick = TickPHY;
		if (!phy.setMode(phy_config)) {
			const stdsint error = phy.getError();
			uint16 id1 = 0, id2 = 0;
			phy.ReadRegister(2, id1);
			phy.ReadRegister(3, id2);
			XART1.OutFormat("[PHY] Init failed; error=%d ID=%04X:%04X ETH=%08X\r\n",
				(int)error, (unsigned)id1, (unsigned)id2, ETH1.getError());
			ShowStatus("YT8512 initialization failed");
			return false;
		}
		uint16 id1 = 0, id2 = 0;
		if (phy.ReadRegister(2, id1) && phy.ReadRegister(3, id2))
			XART1.OutFormat("[PHY] YT8512 addr=0 ID=%04X:%04X; auto-negotiation started\r\n",
				(unsigned)id1, (unsigned)id2);
		XART1.OutFormat("[ETH] RMII; MAC=02:00:00:00:00:96; RX=%08X; descriptors=%08X\r\n",
			(unsigned)receive_base, (unsigned)descriptor_base);
		return true;
	}

	bool SynchronizeLink(const YT8512LinkInfo& link) {
		udp_queue.Clear();
		if (mac_running) {
			if (!ETH1.Stop()) return false;
			mac_running = false;
		}
		ETH1.setLinkState(Network::LinkState::Unknown);
		ipv4_network.Poll();
		if (link.state == Network::LinkState::Up) {
			// 重新复位 MAC/DMA 并绑定缓冲，丢弃断线期间残留的 OWN 与半帧状态。
			if (!InitializeMAC()) return false;
			static ETHMACConfig_t config{};
			if (!ETH1.getMACConfig(&config)) return false;
			config.speed = link.speed_mbps == 100 ? _ETH_SPEED_100M : _ETH_SPEED_10M;
			config.duplex_mode = link.full_duplex ? _ETH_FULLDUPLEX_MODE : _ETH_HALFDUPLEX_MODE;
			if (!ETH1.setMACConfig(&config) || !ETH1.Start(IOMethod::Loop)) return false;
			mac_running = true;
		}
		ETH1.setLinkState(link.state);
		mac_restart_pending = false;
		return true;
	}

	void PollLink() {
		YT8512LinkInfo link{};
		const bool success = phy.getLinkInfo(link);
		const stdsint error = success ? 0 : phy.getError();
		const bool error_changed = error != last_phy_error;
		if (error_changed) {
			XART1.OutFormat("[PHY] MDIO status=%d ETH=%08X\r\n", (int)error, ETH1.getError());
			last_phy_error = error;
		}
		if (link_reported && !mac_restart_pending && !error_changed && link.state == applied_link.state && link.speed_mbps == applied_link.speed_mbps &&
			link.full_duplex == applied_link.full_duplex) return;
		if (!SynchronizeLink(link)) {
			UpdateDHCPLink(false);
			ETH1.setLinkState(Network::LinkState::Unknown);
			XART1.OutFormat("[ETH] MAC synchronization failed; error=%08X\r\n", ETH1.getError());
			ShowStatus("MAC synchronization failed");
			link_reported = false;
			return;
		}
		UpdateDHCPLink(link.state == Network::LinkState::Up);
		applied_link = link;
		link_reported = true;
		if (link.state == Network::LinkState::Up) {
			buf.Format("Link Up: %u Mbps %s duplex", link.speed_mbps, link.full_duplex ? "full" : "half");
			ShowStatus(_buf);
			XART1.OutFormat("[Link] Up - %u Mbps %s duplex; MAC running\r\n",
				link.speed_mbps, link.full_duplex ? "full" : "half");
		} else {
			const char* text = error ? "PHY read failed" :
				(link.state == Network::LinkState::Down ? "Link Down - connect cable" : "Negotiating / link unresolved");
			ShowStatus(text);
			XART1.OutFormat("[Link] %s\r\n", text);
		}
	}

	bool SameMAC(const Network::MacAddress& a, const Network::MacAddress& b) {
		for (byte i = 0; i < Network::EthernetAddressLength; ++i)
			if (a.octet[i] != b.octet[i]) return false;
		return true;
	}

	bool SendReply(stduint length) {
		if (!length || !mac_running || mac_restart_pending) return false;
		const stdsint result = ETH1.Send({reply_frame, length});
		if (result == (stdsint)length) return true;
		++transmit_failures;
		mac_restart_pending = true;
		ETH1.setLinkState(Network::LinkState::Unknown);
		XART1.OutFormat("[ETH] Reply failed; result=%d error=%08X; MAC restart pending\r\n",
			(int)result, ETH1.getError());
		return false;
	}

	void ProcessUDP(const Network::IPv4PacketView& ipv4) {
		const stdsint accepted = udp.Input(ipv4);
		if (accepted < 0) {
			if (accepted != stdsint(Network::TransportError::NotMatched)) ++udp_errors;
			return;
		}
		++udp_packets;
		const stdsint received = udp.Receive(udp_received);
		if (received < 0) { ++udp_errors; udp_queue.Clear(); return; }
		udp_reply = {udp_received.connection, udp_received.payload, udp_received.payload_length};
		const stdsint sent = udp.Send(udp_reply);
		if (sent != received) {
			++udp_errors;
			XART1.OutFormat("[UDP] Echo enqueue failed=%d bytes=%d\r\n", (int)sent, (int)received);
		}
	}

	bool ProcessIPv4(const Network::EthernetFrameView& ethernet) {
		using namespace Network;
		IPv4PacketView ipv4{};
		if (local_ip.isZero() || !SameMAC(ethernet.destination, local_mac) || !ParseIPv4Packet(ethernet, ipv4) ||
			!(ipv4.destination == local_ip) || ipv4.source.isZero() || ipv4.source.octet[0] >= 224) return false;
		if (ipv4.protocol == uint8(IPv4Protocol::UDP)) { ProcessUDP(ipv4); return true; }
		if (ipv4.protocol == uint8(IPv4Protocol::TCP)) { ProcessTCP(ipv4, ethernet); return true; }
		ICMPv4EchoView echo{};
		if (!ParseICMPv4EchoRequest(ipv4, echo)) return false;
		if (SendReply(BuildICMPv4EchoReply(reply_frame, receive_capacity,
			local_mac, ethernet.source, local_ip, ipv4))) ++ping_replies;
		return true;
	}

	void ProcessFrame(stduint length) {
		Network::EthernetFrameView ethernet{};
		if (!Network::ParseEthernetFrame({received_frame, length}, ethernet)) return;
		if (dhcp && (SameMAC(ethernet.destination, local_mac) || ethernet.destination.isBroadcast()) &&
			!ethernet.source.isZero() && !(ethernet.source.octet[0] & 1U)) {
			if (ethernet.type == uint16(Network::EthernetType::IPv4)) {
				Network::IPv4PacketView packet{};
				Network::UDPDatagramView datagram{};
				if (Network::ParseIPv4Packet(ethernet, packet) && Network::ParseUDPDatagram(packet, datagram) &&
					datagram.source_port == Network::DHCPServerPort && datagram.destination_port == Network::DHCPClientPort) {
					dhcp->client.Input(packet);
					return;
				}
			} else if (ethernet.type == uint16(Network::EthernetType::ARP)) {
				Network::ArpEthernetIPv4View arp{};
				if (Network::ParseArpEthernetIPv4(ethernet, arp) && !SameMAC(arp.sender_hardware, local_mac) &&
					SameMAC(arp.sender_hardware, ethernet.source) &&
					(arp.operation == uint16(Network::ArpOperation::Request) || arp.operation == uint16(Network::ArpOperation::Reply))) {
					const bool probing = dhcp->client.getState() == Network::DHCPClientState::Checking;
					const auto& candidate = probing ? dhcp->candidate : local_ip;
					if (!candidate.isZero() && (arp.sender_protocol == candidate ||
						(probing && arp.sender_protocol.isZero() && arp.target_protocol == candidate))) {
						XART1.OutFormat("[DHCP] ARP address conflict; declining lease\r\n");
						dhcp->client.ConfirmAddress(false);
						dhcp->phase = 0;
						return;
					}
				}
			}
		}
		if (local_ip.isZero()) return;
		const bool raw_tcp = ethernet.type == uint16(Network::EthernetType::IPv4) &&
			ethernet.payload_length >= Network::IPv4MinHeaderLength &&
			((const Network::IPv4Header*)ethernet.payload)->protocol == uint8(Network::IPv4Protocol::TCP);
		if (raw_tcp) ++tcp_raw_frames;
		const stdsint result = ipv4_network.Input(ethernet);
		if (raw_tcp && result <= 0) {
			++tcp_ipv4_rejected;
			XART1.OutFormat("[TCP-RX] IPv4 rejected result=%d\r\n", (int)result);
		}
		if (result > 0 && ethernet.type == uint16(Network::EthernetType::ARP)) {
			Network::ArpEthernetIPv4View arp{};
			if (Network::ParseArpEthernetIPv4(ethernet, arp) && arp.target_protocol == local_ip &&
				arp.operation == uint16(Network::ArpOperation::Request)) ++arp_replies;
		}
	}

	void DrainFrames() {
		if (!mac_running || mac_restart_pending) return;
		// Receive 已复制帧并归还描述符，回复使用独立缓冲；每轮限制预算以继续监测链路。
		for (unsigned i = 0; i < 8; ++i) {
			Network::LinkMutableFrameView frame{received_frame, receive_capacity, 0};
			stdsint result = ETH1.Receive(frame);
			if (result < 0) {
				XART1.OutFormat("[ETH] Receive failed; result=%d error=%08X required=%u\r\n",
					(int)result, ETH1.getError(), (unsigned)frame.length);
				return;
			}
			if (!result) return;
			++received_packets;
			ProcessFrame(frame.length);
			if (mac_restart_pending) return;
		}
	}
}

int main() {
	L1C.enAbleICacheAll();// 首次接入仅开启 I-cache，D-cache 保持关闭。
	NVIC.setPriorityGroup(2);
	if (!RCC.setClock(SysclkSource::HSE)) erro();
	ConfigureMemory();
	LEDB.setMode(GPIOMode::OUT) = true;
	LEDR.setMode(GPIOMode::OUT) = true;
	XART1.setMode(115200);
	XART1.OutFormat("\r\nAPOLLO STM32H7 - 96-Network (YT8512 / RMII)\r\n");
	sdram_init();
	ltdc_init();
	LTDC[1].DrawRectangle(GrafRect(0, 0, 800, 480, Color::FromRGB888(0xFFFFFF)));
	ltdc_text(10, 40, "STM32H7 - 96-Network");
	ltdc_text(10, 80, "YT8512 PHY / RMII / LinkDevice");
	ltdc_text(10, 110, "@ArinaMgk");
	ShowStatus("Initializing PHY and ETH...");
	const bool buffers_ready = InitializeBuffers();
	if (!buffers_ready) {
		ShowStatus("Network buffer allocation failed");
		XART1.OutFormat("[Memory] Network buffer allocation failed\r\n");
	}
	const bool ready = buffers_ready && InitializeNetwork() && InitializeIPv4() && InitializeDHCP();
	ShowIPv4();
	if (NETWORK_DEMO_DHCP) {
		XART1.OutFormat("[IPv4] DHCP; waiting for a lease from the wired network\r\n");
		XART1.OutFormat("[HTTP] Use the acquired IPv4 address after [DHCP] Bound\r\n");
	} else {
		XART1.OutFormat("[IPv4] %u.%u.%u.%u (static); ARP / ICMP / UDP Echo :5000\r\n",
			local_ip.octet[0], local_ip.octet[1], local_ip.octet[2], local_ip.octet[3]);
		XART1.OutFormat("[HTTP] http://%u.%u.%u.%u/ ; GET /status\r\n",
			local_ip.octet[0], local_ip.octet[1], local_ip.octet[2], local_ip.octet[3]);
	}
	if (!ready) XART1.OutFormat("[Init] Network initialization failed\r\n");
	KEYU.setMode(GPIOMode::IN_Pull).setPull(false);
	KEYR.setMode(GPIOMode::IN_Pull).setPull(true);
	KEYL.setMode(GPIOMode::IN_Pull).setPull(true);
	KEYD.setMode(GPIOMode::IN_Pull).setPull(true);
	XART1.OutFormat("[TCP] Server port=%u; KEYL client -> 192.168.1.10:%u; KEYD closes\r\n",
		NETWORK_DEMO_TCP_PORT, NETWORK_DEMO_TCP_PORT);
	LEDR = ready;
	if (ready) PollLink();
	uint64 last_link = NetworkMilliseconds(), last_heartbeat = last_link;
	uint32 last_arp = 0, last_ping = 0, last_failure = 0, last_udp = 0, last_udp_error = 0;
	while (true) {
		uint64 now = NetworkMilliseconds();
		if (ready && now - last_link >= NETWORK_DEMO_LINK_POLL_MS) { last_link = now; PollLink(); }
		if (ready) {
			now = NetworkMilliseconds();
			PollDHCP(now);
			DrainFrames();
			if (!local_ip.isZero()) {
				PollKey(now);
				PollTCPKeys(now);
				PollTCP();
				PollHTTP();
			}
			ipv4_network.Poll();
		}
		if (now - last_heartbeat >= NETWORK_DEMO_STATUS_MS) {
			last_heartbeat = now;
			LEDB.Toggle();
			if (last_arp != arp_replies || last_ping != ping_replies || last_failure != transmit_failures ||
				last_udp != udp_replies || last_udp_error != udp_errors) {
				XART1.OutFormat("[Net] RX=%u ARP replies=%u Echo replies=%u TX failures=%u\r\n",
					received_packets, arp_replies, ping_replies, transmit_failures);
				XART1.OutFormat("[UDP] port=%u RX=%u replies=%u errors=%u drops=%u\r\n",
					(unsigned)udp_port, udp_packets, udp_replies, udp_errors, (unsigned)udp_queue.getDropCount());
				last_arp = arp_replies; last_ping = ping_replies; last_failure = transmit_failures;
				last_udp = udp_replies; last_udp_error = udp_errors;
			}
			if (mac_running) {
				buf.Format("Ping=%u UDP=%u Error=%u TXfail=%u", ping_replies, udp_replies, udp_errors, transmit_failures);
				LTDC[1].DrawRectangle(GrafRect(0, 185, 800, 32, Color::FromRGB888(0xFFFFFF)));
				ltdc_text(10, 190, _buf);
			}
		}
	}
}

void erro(const char* str) {
	(void)str;
	LEDR.setMode(GPIOMode::OUT);
	while (true) {
		LEDR.Toggle();
		for (volatile unsigned i = 0; i < 1000000; ++i) {}
	}
}
