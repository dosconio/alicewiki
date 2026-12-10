add_executable(awiki awiki.cpp)

target_compile_features(awiki PRIVATE cxx_std_17)
# Keep the executable in one location across build configurations.
set_target_properties(awiki PROPERTIES
	CXX_EXTENSIONS OFF
	RUNTIME_OUTPUT_DIRECTORY "${PROJECT_SOURCE_DIR}/.build/$<0:>"
)

set(UNISYM_INCLUDE_DIR "$ENV{uincpath}" CACHE PATH "Unisym include directory")
set(UNISYM_LIBRARY "$ENV{ubinpath}/libw64d.lib" CACHE FILEPATH "Unisym MSVC x64 debug library")

if(NOT MSVC OR NOT WIN32 OR NOT CMAKE_SIZEOF_VOID_P EQUAL 8)
	message(FATAL_ERROR "libw64d.lib requires an MSVC x64 Windows target.")
endif()
if(NOT EXISTS "${UNISYM_INCLUDE_DIR}/cpp/unisym")
	message(FATAL_ERROR "Set uincpath or UNISYM_INCLUDE_DIR to the Unisym include directory.")
endif()
if(NOT EXISTS "${UNISYM_LIBRARY}")
	message(FATAL_ERROR "Set ubinpath or UNISYM_LIBRARY to locate libw64d.lib.")
endif()

target_include_directories(awiki PRIVATE "${UNISYM_INCLUDE_DIR}")
target_compile_definitions(awiki PRIVATE _Win64)
target_link_libraries(awiki PRIVATE "${UNISYM_LIBRARY}" kernel32)

# Match the static CRT used by the Unisym library in Debug builds.
set_property(TARGET awiki PROPERTY MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")
