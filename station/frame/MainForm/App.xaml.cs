using System.ComponentModel;
using System.IO;
using System.IO.Pipes;
using System.Text;
using System.Threading;
using System.Windows;

namespace Alicewiki.Frame
{
	public enum ConnectionState
	{
		Waiting,
		Ready
	}

	/// <summary>
	/// Interaction logic for App.xaml
	/// </summary>
	public partial class App : Application, INotifyPropertyChanged
	{
		private readonly CancellationTokenSource lifetime = new();
		private MainForm mainForm = null!;
		private WaitForm waitForm = null!;
		private NamedPipeClientStream? activePipe;
		private bool stopping;

		public ConnectionState State { get; private set; } = ConnectionState.Waiting;
		public string StatusText => State == ConnectionState.Ready ? "就绪" : "等待";
		public string WaitingDetail { get; private set; } = "正在连接 kernel…";
		public event PropertyChangedEventHandler? PropertyChanged;

		protected override void OnStartup(StartupEventArgs e)
		{
			base.OnStartup(e);
			mainForm = new MainForm { DataContext = this };
			waitForm = new WaitForm { DataContext = this };
			MainWindow = mainForm;
			mainForm.Closed += (_, _) => RequestExit();
			waitForm.Closed += (_, _) => RequestExit();
			SetState(ConnectionState.Waiting, "正在连接 kernel…");
			_ = MaintainConnectionAsync();
		}

		private void RequestExit()
		{
			if (stopping)
				return;
			stopping = true;
			lifetime.Cancel();
			activePipe?.Dispose();
			Shutdown();
		}

		protected override void OnExit(ExitEventArgs e)
		{
			stopping = true;
			lifetime.Cancel();
			activePipe?.Dispose();
			base.OnExit(e);
		}

		private void SetState(ConnectionState state, string detail)
		{
			if (stopping)
				return;
			State = state;
			WaitingDetail = detail;
			PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(nameof(State)));
			PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(nameof(StatusText)));
			PropertyChanged?.Invoke(this, new PropertyChangedEventArgs(nameof(WaitingDetail)));
			if (state == ConnectionState.Ready)
			{
				waitForm.Hide();
				mainForm.IsEnabled = true;
				if (!mainForm.IsVisible)
					mainForm.Show();
				if (waitForm.Owner == null)
				{
					waitForm.Owner = mainForm;
					waitForm.ShowInTaskbar = false;
					waitForm.WindowStartupLocation = WindowStartupLocation.CenterOwner;
				}
			}
			else
			{
				mainForm.IsEnabled = false;
				if (!waitForm.IsVisible)
					waitForm.Show();
			}
		}

		private async Task MaintainConnectionAsync()
		{
			CancellationToken token = lifetime.Token;
			try
			{
				while (!token.IsCancellationRequested)
				{
					long attemptStarted = Environment.TickCount64;
					using (var pipe = new NamedPipeClientStream(".", "AlicewikiStation",
						PipeDirection.InOut, PipeOptions.Asynchronous))
					{
						activePipe = pipe;
						try
						{
							await pipe.ConnectAsync(1000, token);
							SetState(ConnectionState.Waiting, "已连接，正在进行双向握手…");
							await HandshakeAsync(pipe, token);
							SetState(ConnectionState.Ready, "");
							while (!token.IsCancellationRequested)
							{
								await Task.Delay(1000, token);
								using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
								deadline.CancelAfter(3000);
								await WriteCommandAsync(pipe, "PING\n", deadline.Token);
								await ExpectCommandAsync(pipe, "PONG", deadline.Token);
							}
						}
						catch (Exception error) when (error is IOException or TimeoutException
							or UnauthorizedAccessException or OperationCanceledException or ObjectDisposedException)
						{
							if (token.IsCancellationRequested)
								return;
							string reason = error is OperationCanceledException ? "握手或心跳超时" : error.Message;
							SetState(ConnectionState.Waiting, $"{reason}\n正在等待 kernel，稍后重试…");
						}
						finally
						{
							activePipe = null;
						}
					}
					int retryDelay = (int)Math.Max(0, 1000 - (Environment.TickCount64 - attemptStarted));
					await Task.Delay(retryDelay, token);
				}
			}
			catch (OperationCanceledException) when (token.IsCancellationRequested)
			{
				// Application shutdown cancels pending connection and heartbeat operations.
			}
		}

		private static async Task HandshakeAsync(NamedPipeClientStream pipe, CancellationToken token)
		{
			using var deadline = CancellationTokenSource.CreateLinkedTokenSource(token);
			deadline.CancelAfter(3000);
			await WriteCommandAsync(pipe, "PING\n", deadline.Token);
			await ExpectCommandAsync(pipe, "PONG", deadline.Token);
			await ExpectCommandAsync(pipe, "PING", deadline.Token);
			await WriteCommandAsync(pipe, "PONG\n", deadline.Token);
		}

		private static async Task WriteCommandAsync(NamedPipeClientStream pipe, string command, CancellationToken token)
		{
			byte[] bytes = Encoding.UTF8.GetBytes(command);
			await pipe.WriteAsync(bytes.AsMemory(), token);
		}

		private static async Task ExpectCommandAsync(NamedPipeClientStream pipe, string expected, CancellationToken token)
		{
			byte[] message = new byte[256];
			for (int length = 0; length < message.Length; ++length)
			{
				// One reader consumes only this command, preserving the next command in the pipe.
				int received = await pipe.ReadAsync(message.AsMemory(length, 1), token);
				if (received == 0)
					throw new EndOfStreamException("kernel 已断开连接。");
				if (message[length] == (byte)'\n')
				{
					string command = Encoding.UTF8.GetString(message, 0, length);
					if (command != expected)
						throw new IOException("kernel 返回了非预期的协议消息。");
					return;
				}
			}
			throw new IOException("kernel 消息超过 256 字节。");
		}
	}
}
