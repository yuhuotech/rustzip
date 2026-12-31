# RustZIP Windows 11 Explorer Shell Extension (`IExplorerCommand`)

This directory contains the native Windows 11 File Explorer context menu COM DLL
(`RustZIPShellExt.dll`) and MSIX Sparse Package manifest (`AppxManifest.xml`) so
RustZIP appears directly in the top-level Windows 11 context menu (without clicking
"Show more options").

## Commands Exposed

- **RustZIP** (cascading top-level menu)
  - **Compress with RustZIP…** (`rustzip.exe --compress <paths...>`)
  - **Extract here** (`rustzip.exe --extract-here <archive>`) — shown when archive(s) are selected
  - **Extract to `<name>/`** (`rustzip.exe --extract-named <archive>`) — shown when archive(s) are selected
  - **Extract to…** (`rustzip.exe --extract-to <archive>`) — shown when archive(s) are selected

All selected items from `IShellItemArray` are passed to `rustzip.exe` via `CreateProcessW`
without shell interpolation (`cmd.exe` is never invoked). When RustZIP is already running,
`rustzip.exe` forwards the request over its local per-user named pipe
(`rz-platform::single_instance`) and exits immediately.

## Build Requirements (Windows Only)

- Windows 10/11 SDK (10.0.22000.0 or newer)
- Visual Studio 2022 / MSVC C++20 toolchain + CMake 3.24+
- Code-signing certificate matching `Identity/@Publisher` in `AppxManifest.xml`

```powershell
cmake -S apps/shell-ext/windows -B build/shell-ext-win64 -A x64
cmake --build build/shell-ext-win64 --config Release
```

## Sparse MSIX Registration (Windows 11)

1. Copy `RustZIPShellExt.dll` beside `rustzip.exe` in the installation directory.
2. Package `AppxManifest.xml` into a sparse `.msix` with `makeappx.exe pack /nv /d . /p RustZIP-ShellExt.msix` and sign it with `signtool.exe`.
3. Register the sparse package pointing at the installation directory:

```powershell
Add-AppxPackage -Path RustZIP-ShellExt.msix -ExternalLocation "$env:LOCALAPPDATA\Programs\RustZIP"
```

> **Verification boundary**: This COM DLL and sparse MSIX package require a real Windows 11
> MSVC/SDK environment and a trusted code-signing certificate for compilation, registration,
> and Explorer menu verification; they cannot be compiled or executed on macOS.
