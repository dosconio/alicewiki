using System.IO;
using System.IO.Ports;
using System.Net.Sockets;
using System.Text;
using System.Globalization;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Documents;
using System.Windows.Media;
using System.Windows.Threading;

namespace Alicewiki.Frame
{
	/// <summary>
	/// Interaction logic for MainWindow.xaml
	/// </summary>
	public partial class MainForm : Window
	{
		private const string SystemTab = "系统消息";
		private const int SerialReadTimeoutMilliseconds = 250;
		private const int TerminalRefreshMilliseconds = 50;
		private const int HistoryLineLimit = 2000;
		private const int HistoryCharacterLimit = 65536;
		private const int LineCharacterLimit = 2048;
		private const int EscapeSequenceLimit = 128;
		private const int TerminalBrushCacheLimit = 512;
		private readonly record struct TextStyle(uint Foreground, uint Background, bool Bold = false, bool Underline = false, bool Inverse = false);
		private readonly record struct Cell(char Character, TextStyle Style);
		private sealed class TerminalLine
		{
			public List<Cell> Cells { get; } = [];
			public Paragraph Paragraph { get; } = new() { Margin = new Thickness(0), LineHeight = 20 };
			public bool Dirty = true;
		}

		// ECMA-48 controls retain state across reads. Reference: https://learn.microsoft.com/windows/console/console-virtual-terminal-sequences
		private sealed class TerminalBuffer
		{
			private static readonly uint[] palette = [0x192330, 0xE66B74, 0x78D39B, 0xEAC27B, 0x7BA7EF, 0xCE91DF, 0x72D7DE, 0xDBE7EF, 0x697D92, 0xFF8993, 0x9AF1B7, 0xFFE29B, 0xA2C4FF, 0xEBB5FF, 0x9CF3F7, 0xFFFFFF];
			public List<TerminalLine> Lines { get; } = [new()];
			public bool Changed = true;
			private TextStyle style = new(0xDBE7EF, 0x192330);
			private readonly StringBuilder escape = new();
			private enum ParserState { Text, Escape, Csi, String, StringEscape, Charset, DiscardCsi }
			private ParserState state;
			private int row;
			private int column;
			private int characters;

			public void Clear()
			{
				Lines.Clear();
				Lines.Add(new());
				row = column = characters = 0;
				state = ParserState.Text;
				escape.Clear();
				style = new(0xDBE7EF, 0x192330);
				Changed = true;
			}

			public void Append(ReadOnlySpan<char> text)
			{
				foreach (char c in text)
				{
					if (state == ParserState.Escape)
					{
						state = c switch
						{
							'[' => ParserState.Csi,
							']' or 'P' or '^' or '_' => ParserState.String,
							'(' or ')' => ParserState.Charset,
							_ => ParserState.Text
						};
						continue;
					}
					if (state == ParserState.Csi)
					{
						if (c is >= '@' and <= '~')
						{
							ApplyControl(c);
							escape.Clear();
							state = ParserState.Text;
						}
						else if (escape.Length < EscapeSequenceLimit) escape.Append(c);
						else
						{
							escape.Clear();
							state = ParserState.DiscardCsi;
						}
						continue;
					}
					// Consume unsupported string controls without accumulating their payload.
					if (state is ParserState.String or ParserState.StringEscape)
					{
						if (c == '\a' || (state == ParserState.StringEscape && c == '\\'))
							state = ParserState.Text;
						else
							state = c == '\x1b' ? ParserState.StringEscape : ParserState.String;
						continue;
					}
					if (state == ParserState.Charset)
					{
						state = ParserState.Text;
						continue;
					}
					if (state == ParserState.DiscardCsi)
					{
						if (c is >= '@' and <= '~') state = ParserState.Text;
						continue;
					}
					switch (c)
					{
						case '\x1b': state = ParserState.Escape; break;
						case '\r': column = 0; break;
						case '\n': row++; column = 0; EnsureRow(); break;
						case '\b': column = Math.Max(0, column - 1); break;
						case '\t':
							int end = Math.Min(LineCharacterLimit, (column / 8 + 1) * 8);
							while (column < end) Write(' ');
							break;
						default: if (!char.IsControl(c)) Write(c); break;
					}
				}
				Trim();
				Changed = true;
			}

			private void EnsureRow()
			{
				while (Lines.Count <= row) Lines.Add(new());
				Trim();
			}

			private void Trim()
			{
				while (Lines.Count > 1 && (Lines.Count > HistoryLineLimit || characters > HistoryCharacterLimit))
				{
					characters -= Lines[0].Cells.Count;
					Lines.RemoveAt(0);
					row = Math.Max(0, row - 1);
				}
			}

			private void Write(char c)
			{
				if (column >= LineCharacterLimit)
				{
					row++;
					column = 0;
					EnsureRow();
				}
				var line = Lines[row];
				while (line.Cells.Count <= column)
				{
					line.Cells.Add(new Cell(' ', style));
					characters++;
				}
				line.Cells[column++] = new Cell(c, style);
				line.Dirty = true;
				Trim();
			}

			private void EraseLine(int mode)
			{
				var line = Lines[row];
				int start = mode == 0 ? Math.Min(column, line.Cells.Count) : 0;
				int end = mode == 1 ? Math.Min(column + 1, line.Cells.Count) : line.Cells.Count;
				for (int i = start; i < end; i++) line.Cells[i] = new Cell(' ', style);
				line.Dirty = true;
			}

			private void ApplyControl(char command)
			{
				string sequence = escape.ToString();
				if (sequence.Any(c => !char.IsAsciiDigit(c) && c != ';')) return;
				int[] values = sequence.Split(';').Select(value => int.TryParse(value, out int n) ? Math.Min(n, HistoryLineLimit) : 0).ToArray();
				int n = Math.Max(1, values[0]);
				switch (command)
				{
					case 'm': ApplyStyle(values); break;
					case 'A': row = Math.Max(0, row - n); break;
					case 'B': row = Math.Min(Lines.Count - 1, row + n); break;
					case 'C': column = Math.Min(LineCharacterLimit - 1, column + n); break;
					case 'D': column = Math.Max(0, column - n); break;
					case 'G': column = Math.Min(LineCharacterLimit - 1, n - 1); break;
					case 'H':
					case 'f':
						row = Math.Min(Lines.Count - 1, n - 1);
						column = Math.Min(LineCharacterLimit - 1, values.Length > 1 ? Math.Max(1, values[1]) - 1 : 0);
						break;
					case 'K': EraseLine(values[0]); break;
					case 'J':
						if (values[0] is 2 or 3)
						{
							Lines.Clear();
							Lines.Add(new());
							row = column = characters = 0;
						}
						else if (values[0] == 0)
						{
							EraseLine(0);
							for (int i = Lines.Count - 1; i > row; i--)
							{
								characters -= Lines[i].Cells.Count;
								Lines.RemoveAt(i);
							}
						}
						break;
				}
			}

			private static uint ExtendedColor(int index)
			{
				index = Math.Clamp(index, 0, 255);
				if (index < 16) return palette[index];
				if (index >= 232)
				{
					uint gray = (uint)(8 + (index - 232) * 10);
					return gray * 0x010101;
				}
				int cube = index - 16;
				static uint Level(int value) => (uint)(value == 0 ? 0 : 55 + value * 40);
				return (Level(cube / 36) << 16) | (Level(cube / 6 % 6) << 8) | Level(cube % 6);
			}

			private void ApplyStyle(int[] values)
			{
				for (int i = 0; i < values.Length; i++)
				{
					int n = values[i];
					switch (n)
					{
						case 0: style = new(0xDBE7EF, 0x192330); break;
						case 1: style = style with { Bold = true }; break;
						case 22: style = style with { Bold = false }; break;
						case 4: style = style with { Underline = true }; break;
						case 24: style = style with { Underline = false }; break;
						case 7: style = style with { Inverse = true }; break;
						case 27: style = style with { Inverse = false }; break;
						case 39: style = style with { Foreground = 0xDBE7EF }; break;
						case 49: style = style with { Background = 0x192330 }; break;
						case >= 30 and <= 37: style = style with { Foreground = palette[n - 30] }; break;
						case >= 40 and <= 47: style = style with { Background = palette[n - 40] }; break;
						case >= 90 and <= 97: style = style with { Foreground = palette[n - 90 + 8] }; break;
						case >= 100 and <= 107: style = style with { Background = palette[n - 100 + 8] }; break;
						case 38:
						case 48:
							uint color;
							if (i + 2 < values.Length && values[i + 1] == 5)
							{
								color = ExtendedColor(values[i + 2]);
								i += 2;
							}
							else if (i + 4 < values.Length && values[i + 1] == 2)
							{
								color = ((uint)Math.Clamp(values[i + 2], 0, 255) << 16) | ((uint)Math.Clamp(values[i + 3], 0, 255) << 8) | (uint)Math.Clamp(values[i + 4], 0, 255);
								i += 4;
							}
							else break;
							style = n == 38 ? style with { Foreground = color } : style with { Background = color };
							break;
					}
				}
			}
		}
		private enum Link { Offline, Handshake, Distributed, Raw, Closing, Failed }
		private enum ConnectionMode { Ordinary, Linked }
		private sealed class Device(string name, bool serial)
		{
			public string Name { get; } = name;
			public bool Serial { get; } = serial;
			public bool Present = true;
			public Link State;
			public int Generation;
			public long SentBytes;
			public long ReceivedBytes;
			public Stream? Stream;
			public IDisposable? Transport;
			public CancellationTokenSource? Lifetime;
			public bool Writing;
			public Task<int>? PendingRead;
			public Task ClosingTask = Task.CompletedTask;
			public ConnectionMode Mode;
			public int Ending;
			public string Draft = "";
			public string ActiveTab = "";
			public Dictionary<string, TerminalBuffer> Terminals { get; } = [];
			public List<string> Events { get; } = [];
			public string[] Parameters { get; } = ["115200", "8", "无", "1", "无"];
			public string Description => (Serial ? "串口" : "TCP") + " · " + (!Present ? "设备已移除" : State switch
			{
				Link.Handshake => "正在打开",
				Link.Closing => "正在断开",
				Link.Distributed => "分布式就绪",
				Link.Raw => "普通 I/O",
				Link.Failed => "连接失败",
				_ => "未连接"
			});
		}

		private readonly List<Device> devices = [];
		private readonly List<ComboBox> settings = [];
		private Device? current;
		private bool rendering = true;
		private readonly DispatcherTimer terminalTimer;
		private TerminalBuffer? displayedTerminal;
		private bool scrollQueued;
		private readonly Dictionary<uint, SolidColorBrush> terminalBrushes = [];

		private SolidColorBrush TerminalBrush(uint rgb)
		{
			if (terminalBrushes.TryGetValue(rgb, out var brush)) return brush;
			brush = new SolidColorBrush(Color.FromRgb((byte)(rgb >> 16), (byte)(rgb >> 8), (byte)rgb));
			brush.Freeze();
			if (terminalBrushes.Count >= TerminalBrushCacheLimit) terminalBrushes.Clear();
			terminalBrushes[rgb] = brush;
			return brush;
		}

		public MainForm()
		{
			InitializeComponent();
			terminalTimer = new DispatcherTimer(DispatcherPriority.Background) { Interval = TimeSpan.FromMilliseconds(TerminalRefreshMilliseconds) };
			terminalTimer.Tick += (_, _) =>
			{
				if (current != null && current.Terminals.TryGetValue(current.ActiveTab, out var terminal) && terminal.Changed)
					RenderPage();
			};
			terminalTimer.Start();
			KindFilter.ItemsSource = new[] { "全部连接", "串口", "TCP" };
			KindFilter.SelectedIndex = 0;
			ConnectionModeBox.ItemsSource = new[] { "普通串口", "联结串口" };
			Ending.ItemsSource = new[] { "LF", "CRLF", "无换行" };
			AddSetting("波特率", ["9600", "19200", "38400", "57600", "115200", "230400", "460800", "921600"]);
			AddSetting("数据位", ["5", "6", "7", "8"]);
			AddSetting("校验位", ["无", "奇", "偶"]);
			AddSetting("停止位", ["1", "1.5", "2"]);
			AddSetting("流控", ["无", "RTS/CTS", "XON/XOFF"]);
			devices.Add(new Device("127.0.0.1:4552", false));
			rendering = false;
			_ = RefreshPortsAsync();
		}

		private void AddSetting(string label, string[] values)
		{
			int index = settings.Count;
			SerialFields.Children.Add(new TextBlock { Text = label });
			var box = new ComboBox { ItemsSource = values };
			box.SelectionChanged += (_, _) =>
			{
				if (!rendering && current != null && box.SelectedItem is string value)
					current.Parameters[index] = value;
			};
			settings.Add(box);
			SerialFields.Children.Add(box);
		}

		private async Task RefreshPortsAsync()
		{
			try
			{
				var names = new SortedSet<string>(SerialPort.GetPortNames(), StringComparer.OrdinalIgnoreCase);
				foreach (var device in devices.Where(d => d.Serial).ToArray())
				{
					device.Present = names.Contains(device.Name);
					if (!device.Present && device.State != Link.Offline)
						await CloseDeviceAsync(device, "串口已移除");
				}
				foreach (string name in names)
					if (!devices.Any(d => d.Serial && d.Name.Equals(name, StringComparison.OrdinalIgnoreCase)))
						devices.Add(new Device(name, true));
			}
			catch (Exception ex) when (ex is UnauthorizedAccessException or System.Security.SecurityException or System.IO.IOException)
			{
				MessageBox.Show("读取串口列表失败：" + ex.Message);
			}
			UpdateList();
		}

		private async void RefreshClick(object sender, RoutedEventArgs e) => await RefreshPortsAsync();
		private void FilterChanged(object sender, RoutedEventArgs e)
		{
			if (!rendering) UpdateList();
		}

		private void SaveDraft()
		{
			if (current == null) return;
			current.Draft = Command.Text;
			current.Ending = Math.Max(0, Ending.SelectedIndex);
		}

		private void UpdateList(Device? preferred = null)
		{
			SaveDraft();
			rendering = true;
			var rows = devices.Where(d => d.Present && (KindFilter.SelectedIndex != 1 || d.Serial)
				&& (KindFilter.SelectedIndex != 2 || !d.Serial)
				&& d.Name.Contains(Search.Text.Trim(), StringComparison.OrdinalIgnoreCase))
				.OrderByDescending(d => d.Serial).ThenBy(d => d.Name).ToList();
			DeviceList.ItemsSource = rows;
			current = rows.Contains(preferred ?? current!) ? preferred ?? current : rows.FirstOrDefault();
			DeviceList.SelectedItem = current;
			Render();
		}

		private void DeviceChanged(object sender, SelectionChangedEventArgs e)
		{
			if (rendering) return;
			SaveDraft();
			current = DeviceList.SelectedItem as Device;
			Render();
		}

		private void AddTcp(object sender, RoutedEventArgs e)
		{
			string input = Address.Text.Trim();
			int split = input.LastIndexOf(':');
			string host = split > 0 ? input[..split] : "";
			if (Uri.CheckHostName(host) == UriHostNameType.Unknown ||
				(host.Contains(':') && !(host.StartsWith('[') && host.EndsWith(']'))) ||
				!ushort.TryParse(input[(split + 1)..], NumberStyles.None, CultureInfo.InvariantCulture, out var port) || port == 0)
			{
				MessageBox.Show(this, "请输入主机名或 IP 地址及端口，例如 127.0.0.1:4552。");
				return;
			}
			string endpoint = $"{host}:{port}";
			var target = devices.Find(d => !d.Serial && d.Name.Equals(endpoint, StringComparison.OrdinalIgnoreCase));
			if (target == null) devices.Add(target = new Device(endpoint, false));
			rendering = true;
			KindFilter.SelectedIndex = 0;
			Search.Clear();
			UpdateList(target);
		}

		private static void Record(Device device, string text)
		{
			device.Events.Add($"{DateTime.Now:HH:mm:ss}  {text}");
			if (device.Events.Count > 3) device.Events.RemoveAt(0);
		}

		private Task CloseDeviceAsync(Device device, string reason)
		{
			if (device.State == Link.Closing) return device.ClosingTask;
			device.Generation++;
			device.State = Link.Closing;
			var lifetime = device.Lifetime;
			var transport = device.Transport;
			var pendingRead = device.PendingRead;
			lifetime?.Cancel();
			device.Lifetime = null;
			device.Stream = null;
			device.Transport = null;
			device.PendingRead = null;
			device.Writing = false;
			device.Terminals.Clear();
			device.ActiveTab = "";
			device.ClosingTask = FinishCloseAsync(device, transport, lifetime, pendingRead, reason);
			if (IsLoaded) Render();
			return device.ClosingTask;
		}

		private async Task FinishCloseAsync(Device device, IDisposable? transport,
			CancellationTokenSource? lifetime, Task<int>? pendingRead, string reason)
		{
			try
			{
				// Let the finite read finish before disposing its port.
				if (pendingRead != null)
				{
					try { await pendingRead; }
					catch (Exception error) when (error is OperationCanceledException or IOException or InvalidOperationException)
					{
						// A completed shutdown read must not become a connection failure.
					}
				}
				await Task.Run(() => transport?.Dispose());
			}
			catch (Exception error) when (error is IOException or InvalidOperationException or UnauthorizedAccessException)
			{
				Record(device, $"释放端口失败（0x{error.HResult:X8}）：{error.Message}");
			}
			finally
			{
				lifetime?.Dispose();
				device.State = Link.Offline;
				Record(device, reason);
			}
		}

		private async void ConnectClick(object sender, RoutedEventArgs e)
		{
			if (current is not Device device || device.State == Link.Closing) return;
			SaveDraft();
			if (device.State is Link.Handshake or Link.Distributed or Link.Raw)
			{
				await CloseDeviceAsync(device, "连接已关闭");
				UpdateList(device);
				return;
			}
			if (device.Mode == ConnectionMode.Linked)
			{
				const string detail = "联接串口的握手协议尚未接入，请先约定与下位机一致的握手报文和应答。";
				Record(device, detail);
				UpdateList(device);
				MessageBox.Show(this, detail, "联接串口", MessageBoxButton.OK, MessageBoxImage.Information);
				return;
			}
			device.SentBytes = device.ReceivedBytes = 0;
			int generation = ++device.Generation;
			device.State = Link.Handshake;
			Record(device, "正在打开 " + device.Name);
			UpdateList(device);
			await RunConnection(device, generation);
		}

		protected override void OnClosed(EventArgs e)
		{
			terminalTimer.Stop();
			foreach (var device in devices) _ = CloseDeviceAsync(device, "窗口已关闭");
			base.OnClosed(e);
		}

		private async Task RunConnection(Device device, int generation)
		{
			device.Lifetime = new CancellationTokenSource();
			var token = device.Lifetime.Token;
			try
			{
				Stream stream;
				if (device.Serial)
				{
					var config = device.Parameters;
					var port = new SerialPort(device.Name, int.Parse(config[0]),
						config[2] switch { "奇" => Parity.Odd, "偶" => Parity.Even, _ => Parity.None },
						int.Parse(config[1]), config[3] switch { "2" => StopBits.Two, "1.5" => StopBits.OnePointFive, _ => StopBits.One });
					try
					{
						// CH340 can abort infinite-timeout reads. Use finite synchronous reads on a worker.
						// Compatibility report: https://github.com/dotnet/runtime/issues/113296
						port.ReadTimeout = SerialReadTimeoutMilliseconds;
						port.Handshake = config[4] switch { "RTS/CTS" => Handshake.RequestToSend, "XON/XOFF" => Handshake.XOnXOff, _ => Handshake.None };
						await Task.Run(port.Open, token);
						token.ThrowIfCancellationRequested();
						stream = port.BaseStream;
					}
					catch
					{
						port.Dispose();
						throw;
					}
					device.Transport = port;
				}
				else
				{
					var tcp = new TcpClient();
					device.Transport = tcp;
					int split = device.Name.LastIndexOf(':');
					await tcp.ConnectAsync(device.Name[..split].Trim('[', ']'), int.Parse(device.Name[(split + 1)..]), token);
					token.ThrowIfCancellationRequested();
					stream = tcp.GetStream();
				}
				device.Stream = stream;
				device.State = Link.Raw;
				device.ActiveTab = "终端";
				device.Terminals["终端"] = new TerminalBuffer();
				Record(device, "链路已打开，进入普通 I/O");
				UpdateList();
				var decoder = Encoding.UTF8.GetDecoder();
				byte[] bytes = new byte[4096];
				char[] chars = new char[Encoding.UTF8.GetMaxCharCount(bytes.Length)];
				while (!token.IsCancellationRequested)
				{
					var read = device.Transport is SerialPort serial
						? ReadSerialAsync(serial, bytes, token)
						: stream.ReadAsync(bytes.AsMemory(), token).AsTask();
					device.PendingRead = read;
					int count = await read;
					if (device.Generation != generation || token.IsCancellationRequested) return;
					device.PendingRead = null;
					if (count == 0)
					{
						if (device.Serial) continue;
						throw new EndOfStreamException("对端已关闭连接");
					}
					device.ReceivedBytes += count;
					int length = decoder.GetChars(bytes, 0, count, chars, 0);
					device.Terminals["终端"].Append(chars.AsSpan(0, length));
					await System.Windows.Threading.Dispatcher.Yield(System.Windows.Threading.DispatcherPriority.Background);
				}
			}
			catch (Exception ex) when (ex is IOException or SocketException or InvalidOperationException or UnauthorizedAccessException or ArgumentException or OperationCanceledException)
			{
				if (device.Generation == generation) await FailConnectionAsync(device, ex);
			}
		}

		private static Task<int> ReadSerialAsync(SerialPort port, byte[] buffer, CancellationToken token)
		{
			return Task.Run(() =>
			{
				try
				{
					return port.Read(buffer, 0, buffer.Length);
				}
				catch (TimeoutException)
				{
					// An idle serial port stays connected when its finite read times out.
					return 0;
				}
			}, token);
		}

		private async Task FailConnectionAsync(Device device, Exception error)
		{
			string operation = device.State == Link.Handshake ? "打开失败" : device.Writing ? "发送失败" : "接收失败";
			await CloseDeviceAsync(device, $"{operation}（0x{error.HResult:X8}）：{error.Message}");
			device.State = Link.Failed;
			UpdateList();
		}

		private void ConnectionModeChanged(object sender, SelectionChangedEventArgs e)
		{
			if (!rendering && current != null)
				current.Mode = ConnectionModeBox.SelectedIndex == 1 ? ConnectionMode.Linked : ConnectionMode.Ordinary;
		}

		private void Render()
		{
			rendering = true;
			var d = current;
			bool editable = d?.State is Link.Offline or Link.Failed;
			Transport.Text = d?.Serial == true ? "串口连接" : d == null ? "" : "TCP 连接";
			TitleText.Text = d?.Name ?? "未选择设备";
			Connect.IsEnabled = d != null && d.State != Link.Closing;
			Connect.Content = d?.State == Link.Handshake ? "取消" : editable || d == null ? "连接" : "断开";
			StatusLine.Text = d?.Description ?? "刷新串口列表或添加 TCP 地址";
			SerialFields.Visibility = d?.Serial == true ? Visibility.Visible : Visibility.Collapsed;
			EndpointText.Text = d?.Serial == false ? d.Name : "";
			SerialFields.IsEnabled = ConnectionModeBox.IsEnabled = editable;
			for (int i = 0; i < settings.Count; i++) settings[i].SelectedItem = d?.Parameters[i];
			ConnectionModeBox.SelectedIndex = d == null ? -1 : d.Mode == ConnectionMode.Linked ? 1 : 0;
			Events.Text = d == null ? "" : string.Join("\n", d.Events);
			Command.Text = d?.Draft ?? "";
			Ending.SelectedIndex = d?.Ending ?? 0;
			var tabs = d?.Terminals.Keys.ToList() ?? new List<string>();
			if (d?.State == Link.Distributed) tabs.Add(SystemTab);
			Tabs.ItemsSource = tabs;
			Tabs.SelectedItem = d?.ActiveTab;
			OpenLog.Visibility = d?.State == Link.Distributed && !tabs.Contains("日志") ? Visibility.Visible : Visibility.Collapsed;
			NewShell.Visibility = d?.State == Link.Distributed ? Visibility.Visible : Visibility.Collapsed;
			RenderPage();
			rendering = false;
		}

		private void TabChanged(object sender, SelectionChangedEventArgs e)
		{
			if (rendering || current == null || Tabs.SelectedItem is not string tab) return;
			current.ActiveTab = tab;
			RenderPage();
		}

		private void RenderPage()
		{
			var d = current;
			TerminalBuffer? buffer = null;
			bool terminal = d != null && d.Terminals.TryGetValue(d.ActiveTab, out buffer);
			Command.IsEnabled = d?.Writing != true;
			bool metrics = d?.ActiveTab == SystemTab;
			Metrics.Visibility = metrics ? Visibility.Visible : Visibility.Collapsed;
			Display.Visibility = metrics ? Visibility.Collapsed : Visibility.Visible;
			TerminalBar.Visibility = terminal ? Visibility.Visible : Visibility.Collapsed;
			Counters.Text = $"RX  {d?.ReceivedBytes ?? 0} B    TX  {d?.SentBytes ?? 0} B";
			SendBar.Visibility = terminal && d?.ActiveTab != "日志" ? Visibility.Visible : Visibility.Collapsed;
			if (terminal) RenderTerminal(buffer!);
			else
			{
				displayedTerminal = null;
				Display.Document.Blocks.Clear();
				Display.Document.Blocks.Add(new Paragraph(new Run(StatusLine.Text)));
			}
		}

		private void RenderTerminal(TerminalBuffer terminal)
		{
			double offset = Display.VerticalOffset;
			Display.BeginChange();
			try
			{
				if (displayedTerminal != terminal)
				{
					Display.Document.Blocks.Clear();
					displayedTerminal = terminal;
				}
				Block? next = Display.Document.Blocks.FirstBlock;
				foreach (var line in terminal.Lines)
				{
					if (line.Paragraph.Parent == null)
					{
						if (next == null) Display.Document.Blocks.Add(line.Paragraph);
						else Display.Document.Blocks.InsertBefore(next, line.Paragraph);
					}
					else
					{
						while (next != null && next != line.Paragraph)
						{
							var removed = next;
								next = next.NextBlock;
								Display.Document.Blocks.Remove(removed);
							}
					}
					next = line.Paragraph.NextBlock;
					if (!line.Dirty) continue;
					line.Paragraph.Inlines.Clear();
					for (int start = 0; start < line.Cells.Count;)
					{
						int end = start + 1;
						var style = line.Cells[start].Style;
						while (end < line.Cells.Count && line.Cells[end].Style == style) end++;
						var text = new StringBuilder(end - start);
						for (int i = start; i < end; i++) text.Append(line.Cells[i].Character);
						line.Paragraph.Inlines.Add(new Run(text.ToString())
						{
							Foreground = TerminalBrush(style.Inverse ? style.Background : style.Foreground),
							Background = TerminalBrush(style.Inverse ? style.Foreground : style.Background),
							FontWeight = style.Bold ? FontWeights.Bold : FontWeights.Normal,
							TextDecorations = style.Underline ? TextDecorations.Underline : null
						});
						start = end;
					}
					line.Dirty = false;
				}
				// Drop erased tail rows as well as the oldest history rows.
				while (next != null)
				{
					var removed = next;
					next = next.NextBlock;
					Display.Document.Blocks.Remove(removed);
				}
			}
			finally { Display.EndChange(); }
			terminal.Changed = false;
			if (AutoScroll.IsChecked == true) QueueScroll();
			else Display.ScrollToVerticalOffset(offset);
		}

		private void QueueScroll()
		{
			if (scrollQueued) return;
			scrollQueued = true;
			Dispatcher.BeginInvoke(DispatcherPriority.Loaded, new Action(() =>
			{
				scrollQueued = false;
				if (AutoScroll.IsChecked == true) Display.ScrollToEnd();
			}));
		}

		private void AutoScrollChanged(object sender, RoutedEventArgs e)
		{
			if (IsLoaded && AutoScroll.IsChecked == true) QueueScroll();
		}

		private void ClearDisplay(object sender, RoutedEventArgs e)
		{
			if (current == null || !current.Terminals.ContainsKey(current.ActiveTab)) return;
			current.Terminals[current.ActiveTab].Clear();
			RenderPage();
		}

		private void ShowLog(object sender, RoutedEventArgs e)
		{
			if (current?.State != Link.Distributed) return;
			SaveDraft();
			current.ActiveTab = "日志";
			current.Terminals.TryAdd("日志", new TerminalBuffer());
			Render();
		}

		private void CreateShell(object sender, RoutedEventArgs e)
		{
			if (current?.State != Link.Distributed) return;
			SaveDraft();
			current.ActiveTab = $"shell{current.Terminals.Keys.Count(key => key.StartsWith("shell"))}";
			current.Terminals.Add(current.ActiveTab, new TerminalBuffer());
			Record(current, current.ActiveTab + " 已创建");
			Render();
		}

		private void SendClick(object sender, RoutedEventArgs e) => Send();
		private void CommandKeyDown(object sender, KeyEventArgs e)
		{
			if (e.Key != Key.Enter) return;
			e.Handled = true;
			Send();
		}

		private async void Send()
		{
			if (current?.State != Link.Raw || current.Stream == null || !current.Terminals.ContainsKey(current.ActiveTab)) return;
			string ending = Ending.SelectedIndex switch { 0 => "\n", 1 => "\r\n", _ => "" };
			var device = current;
			if (device.Writing) return;
			int generation = device.Generation;
			string text = Command.Text + ending;
			byte[] bytes = Encoding.UTF8.GetBytes(text);
			if (device.Stream is Stream stream)
			{
				device.Writing = true;
				Command.IsEnabled = false;
				try
				{
					await stream.WriteAsync(bytes.AsMemory(), device.Lifetime!.Token);
				}
				catch (Exception ex) when (ex is IOException or InvalidOperationException or OperationCanceledException or SocketException)
				{
					if (generation == device.Generation) await FailConnectionAsync(device, ex);
					return;
				}
				if (generation != device.Generation) return;
				device.Writing = false;
			}
			device.SentBytes += bytes.Length;
			device.Draft = "";
			if (current != device) return;
			Command.Clear();
			RenderPage();
		}
	}
}
