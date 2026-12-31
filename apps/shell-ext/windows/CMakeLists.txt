cmake_minimum_required(VERSION 3.24)
project(RustZIPShellExt LANGUAGES CXX)

if(NOT WIN32)
  message(FATAL_ERROR "RustZIPShellExt can only be built on Windows.")
endif()

add_library(RustZIPShellExt SHARED
  explorer_command.cpp
)

set_target_properties(RustZIPShellExt PROPERTIES
  CXX_STANDARD 20
  CXX_STANDARD_REQUIRED ON
  WINDOWS_EXPORT_ALL_SYMBOLS OFF
)

target_compile_definitions(RustZIPShellExt PRIVATE
  UNICODE
  _UNICODE
  WIN32_LEAN_AND_MEAN
  NOMINMAX
)

target_link_libraries(RustZIPShellExt PRIVATE
  ole32
  shell32
  shlwapi
)
