// Do not change this area
#include <stdio.h>// include MSVC definitions at first
#include <stdint.h>// include MSVC definitions at first
#include <limits.h>// include MSVC definitions at first
#include <cpp/unisym>
// END: Do not change this area

#include <c/consio.h>

#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
// Isolate the Windows SDK byte type from Unisym's byte definition.
#pragma push_macro("byte")
#undef byte
#define byte Win32Byte
#include <windows.h>
#undef byte
#pragma pop_macro("byte")

namespace
{
	constexpr wchar_t PipeName[] = LR"(\\.\pipe\AlicewikiStation)";
	constexpr DWORD MaxMessageBytes = 256;

	void LogPipeError(const char* operation, DWORD error)
	{
		fprintf(stderr, "%s failed: Win32 error %lu.\n", operation, error);
	}

	bool WriteReply(HANDLE pipe, const char* reply, DWORD length)
	{
		DWORD offset = 0;
		while (offset < length)
		{
			DWORD written = 0;
			if (!WriteFile(pipe, reply + offset, length - offset, &written, nullptr))
			{
				const DWORD error = GetLastError();
				if (error != ERROR_BROKEN_PIPE && error != ERROR_NO_DATA)
					LogPipeError("WriteFile", error);
				return false;
			}
			if (written == 0)
			{
				fputs("WriteFile made no progress.\n", stderr);
				return false;
			}
			offset += written;
		}
		return true;
	}

	void ServeClient(HANDLE pipe)
	{
		char message[MaxMessageBytes];
		DWORD length = 0;
		bool waitingForPong = false;
		bool ready = false;
		for (;;)
		{
			char input[MaxMessageBytes];
			DWORD received = 0;
			if (!ReadFile(pipe, input, sizeof(input), &received, nullptr))
			{
				const DWORD error = GetLastError();
				if (error != ERROR_BROKEN_PIPE && error != ERROR_NO_DATA)
					LogPipeError("ReadFile", error);
				return;
			}
			if (received == 0)
				return;

			// Byte-stream reads may split a command or contain several commands.
			for (DWORD index = 0; index < received; ++index)
			{
				message[length++] = input[index];
				if (input[index] == '\n')
				{
					const bool ping = length == 5 && message[0] == 'P' && message[1] == 'I'
						&& message[2] == 'N' && message[3] == 'G';
					const bool pongReceived = length == 5 && message[0] == 'P' && message[1] == 'O'
						&& message[2] == 'N' && message[3] == 'G';
					constexpr char pong[] = "PONG\n";
					constexpr char kernelPing[] = "PING\n";
					constexpr char unknown[] = "ERROR unknown-command\n";
					if (waitingForPong)
					{
						if (!pongReceived)
						{
							fputs("Expected PONG during the handshake; disconnecting.\n", stderr);
							return;
						}
						waitingForPong = false;
						ready = true;
						puts("Bidirectional pipe handshake completed.");
						fflush(stdout);
					}
					else if (ping)
					{
						if (!WriteReply(pipe, pong, sizeof(pong) - 1))
							return;
						if (!ready)
						{
							// The client must also answer a server-initiated ping before the session is ready.
							if (!WriteReply(pipe, kernelPing, sizeof(kernelPing) - 1))
								return;
							waitingForPong = true;
						}
					}
					else
					{
						if (!WriteReply(pipe, unknown, sizeof(unknown) - 1) || !ready)
							return;
					}
					length = 0;
				}
				else if (length == MaxMessageBytes)
				{
					fputs("Pipe command exceeds 256 bytes including newline; disconnecting.\n", stderr);
					return;
				}
			}
		}
	}
}

int main()
{
	constexpr char message[] = "Alicewiki Workstation kernel started.\n";
	// Exercise a library symbol to verify the Unisym link.
	outtxt(message, sizeof(message) - 1);

	// Win32 contract: https://learn.microsoft.com/windows/win32/api/namedpipeapi/nf-namedpipeapi-createnamedpipew
	HANDLE pipe = CreateNamedPipeW(PipeName, PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
		PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
		1, MaxMessageBytes, MaxMessageBytes, 0, nullptr);
	if (pipe == INVALID_HANDLE_VALUE)
	{
		LogPipeError("CreateNamedPipeW", GetLastError());
		return 1;
	}

	for (;;)
	{
		puts("Waiting for a client on \\\\.\\pipe\\AlicewikiStation ...");
		fflush(stdout);
		if (!ConnectNamedPipe(pipe, nullptr))
		{
			const DWORD error = GetLastError();
			// Win32 contract: https://learn.microsoft.com/windows/win32/api/namedpipeapi/nf-namedpipeapi-connectnamedpipe
			if (error != ERROR_PIPE_CONNECTED)
			{
				LogPipeError("ConnectNamedPipe", error);
				CloseHandle(pipe);
				return 1;
			}
		}

		puts("Pipe client connected.");
		fflush(stdout);
		ServeClient(pipe);
		if (!DisconnectNamedPipe(pipe))
		{
			const DWORD error = GetLastError();
			if (error != ERROR_PIPE_NOT_CONNECTED)
			{
				LogPipeError("DisconnectNamedPipe", error);
				CloseHandle(pipe);
				return 1;
			}
		}
		puts("Pipe client disconnected.");
	}
}
