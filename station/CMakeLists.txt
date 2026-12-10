cmake_minimum_required(VERSION 3.20)

project(AlicewikiStation LANGUAGES CXX)

# Build the WPF frontend with the .NET SDK.
add_subdirectory(kernel)
find_program(DOTNET_EXECUTABLE NAMES dotnet REQUIRED)

add_custom_target(frame ALL
	COMMAND "${DOTNET_EXECUTABLE}" build
		"${PROJECT_SOURCE_DIR}/frame/MainForm/MainForm.csproj"
		--configuration "$<IF:$<BOOL:$<CONFIG>>,$<CONFIG>,Debug>"
		--output "${PROJECT_SOURCE_DIR}/.build"
	COMMENT "Building the WPF frontend"
	VERBATIM
)
