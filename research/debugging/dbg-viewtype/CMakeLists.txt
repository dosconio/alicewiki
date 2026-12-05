cmake_minimum_required(VERSION 3.16)
project(dbg-viewtype)

set(UBIN_PATH "$ENV{ubinpath}")
set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

add_executable(dbg-viewtype dbg-viewtype.cpp)
target_include_directories(dbg-viewtype PRIVATE "$ENV{uincpath}")
target_compile_definitions(dbg-viewtype PRIVATE _Linux64)
if(UBIN_PATH)
    target_link_directories(dbg-viewtype PRIVATE ${UBIN_PATH})
endif()
target_link_libraries(dbg-viewtype PRIVATE l64d)
