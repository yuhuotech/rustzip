; Inno Setup script for RustZIP. Build with:
;   iscc /DAppVersion=<workspace-version> /DSourceExe=..\..\target\release\rustzip.exe /DOutDir=..\..\dist packaging\windows\rustzip.iss
;
; It installs per user (no administrator rights), registers "Open with RustZIP" for the
; archive types, and adds Compress / Extract here to the Explorer right-click menu.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef SourceExe
  #define SourceExe "..\..\target\release\rustzip.exe"
#endif
#ifndef PdfRendererExe
  #define PdfRendererExe "..\..\target\release\rz-pdf-renderer.exe"
#endif
#ifndef VideoRendererExe
  #define VideoRendererExe "..\..\target\release\rz-video-renderer.exe"
#endif
#ifndef UpdaterExe
  #define UpdaterExe "..\..\target\release\rz-updater.exe"
#endif
#ifndef LayoutFile
  #define LayoutFile "..\..\target\release\update-layout.json"
#endif
#ifndef OutDir
  #define OutDir "..\..\dist"
#endif
#define VcpkgRoot GetEnv("VCPKG_INSTALLATION_ROOT")
#ifndef VcpkgShare
  #if VcpkgRoot == ""
    #error Set VCPKG_INSTALLATION_ROOT or pass /DVcpkgShare with the x64-windows-static-md share directory.
  #endif
  #define VcpkgShare VcpkgRoot + "\installed\x64-windows-static-md\share"
#endif

[Setup]
AppId={{6F2A5B1E-3C0D-4E0B-9B8A-5D1F7A9C2E41}
AppName=RustZIP
AppVersion={#AppVersion}
AppPublisher=RustZIP
AppPublisherURL=https://github.com/yuhuotech/rustzip
DefaultDirName={autopf}\RustZIP
DefaultGroupName=RustZIP
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
OutputDir={#OutDir}
OutputBaseFilename=RustZIP-{#AppVersion}-windows-x86_64
SetupIconFile=..\icons\rustzip.ico
UninstallDisplayIcon={app}\rustzip.exe
Compression=lzma2
SolidCompression=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
WizardStyle=modern
ChangesAssociations=yes

[Languages]
; MIT translation pinned from kira-96/Inno-Setup-Chinese-Simplified-Translation.
Name: "chinesesimplified"; MessagesFile: "ChineseSimplified.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "contextmenu"; Description: "在资源管理器右键菜单中添加“用 RustZIP 压缩”、“解压到此处”、“解压到同名文件夹”和“解压到…”"; GroupDescription: "系统集成:"
Name: "openwith"; Description: "在“打开方式”中显示 RustZIP(不会改变默认程序)"; GroupDescription: "系统集成:"
Name: "desktopicon"; Description: "创建桌面快捷方式"; GroupDescription: "快捷方式:"; Flags: unchecked

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PdfRendererExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#VideoRendererExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#UpdaterExe}"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#LayoutFile}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\licenses\pbz2.txt"; DestDir: "{app}\licenses"; DestName: "pbz2.txt"; Flags: ignoreversion
Source: "..\licenses\updater.txt"; DestDir: "{app}\licenses"; DestName: "updater.txt"; Flags: ignoreversion
Source: "..\licenses\pbz2-notice.txt"; DestDir: "{app}\licenses"; DestName: "pbz2-notice.txt"; Flags: ignoreversion
Source: "{#VcpkgShare}\zlib\copyright"; DestDir: "{app}\licenses"; DestName: "zlib.txt"; Flags: ignoreversion
Source: "{#VcpkgShare}\bzip2\copyright"; DestDir: "{app}\licenses"; DestName: "bzip2.txt"; Flags: ignoreversion
Source: "{#VcpkgShare}\liblzma\copyright"; DestDir: "{app}\licenses"; DestName: "liblzma.txt"; Flags: ignoreversion
Source: "{#VcpkgShare}\zstd\copyright"; DestDir: "{app}\licenses"; DestName: "zstd.txt"; Flags: ignoreversion
Source: "{#VcpkgShare}\lz4\copyright"; DestDir: "{app}\licenses"; DestName: "lz4.txt"; Flags: ignoreversion
Source: "{#VcpkgShare}\openssl\copyright"; DestDir: "{app}\licenses"; DestName: "openssl.txt"; Flags: ignoreversion
Source: "..\licenses\libchm.txt"; DestDir: "{app}\licenses"; DestName: "libchm.txt"; Flags: ignoreversion
Source: "..\licenses\format-readers.txt"; DestDir: "{app}\licenses"; DestName: "format-readers.txt"; Flags: ignoreversion
Source: "..\licenses\pdf-renderer.txt"; DestDir: "{app}\licenses"; DestName: "pdf-renderer.txt"; Flags: ignoreversion
Source: "..\licenses\audio-playback.txt"; DestDir: "{app}\licenses"; DestName: "audio-playback.txt"; Flags: ignoreversion
Source: "..\licenses\rodio-mit.txt"; DestDir: "{app}\licenses"; DestName: "rodio-mit.txt"; Flags: ignoreversion
Source: "..\licenses\rodio-apache-2.0.txt"; DestDir: "{app}\licenses"; DestName: "rodio-apache-2.0.txt"; Flags: ignoreversion
Source: "..\licenses\cpal-apache-2.0.txt"; DestDir: "{app}\licenses"; DestName: "cpal-apache-2.0.txt"; Flags: ignoreversion
Source: "..\licenses\symphonia-mpl-2.0.txt"; DestDir: "{app}\licenses"; DestName: "symphonia-mpl-2.0.txt"; Flags: ignoreversion
Source: "..\licenses\video-preview.txt"; DestDir: "{app}\licenses"; DestName: "video-preview.txt"; Flags: ignoreversion
Source: "..\licenses\reflink-copy-mit.txt"; DestDir: "{app}\licenses"; DestName: "reflink-copy-mit.txt"; Flags: ignoreversion
Source: "..\licenses\mp4-mit.txt"; DestDir: "{app}\licenses"; DestName: "mp4-mit.txt"; Flags: ignoreversion
Source: "..\licenses\rust-h264-mit.txt"; DestDir: "{app}\licenses"; DestName: "rust-h264-mit.txt"; Flags: ignoreversion
Source: "..\licenses\rust-h264-apache-2.0.txt"; DestDir: "{app}\licenses"; DestName: "rust-h264-apache-2.0.txt"; Flags: ignoreversion
Source: "..\licenses\inno-chinese-translation.txt"; DestDir: "{app}\licenses"; Flags: ignoreversion
#ifdef RarEnabled
Source: "..\licenses\unrar.txt"; DestDir: "{app}"; DestName: "unrar-license.txt"; Flags: ignoreversion
#endif

[Icons]
Name: "{group}\RustZIP"; Filename: "{app}\rustzip.exe"
Name: "{autodesktop}\RustZIP"; Filename: "{app}\rustzip.exe"; Tasks: desktopicon

[Registry]
Root: HKA; Subkey: "Software\Yuhuo\RustZIP"; ValueType: string; ValueName: "InstallDir"; ValueData: "{app}"; Flags: uninsdeletekey
; The program itself, so Windows can list it under "Open with".
Root: HKCU; Subkey: "Software\Classes\Applications\rustzip.exe\shell\open\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" ""%1"""; Tasks: openwith; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Applications\rustzip.exe"; ValueType: string; ValueName: "FriendlyAppName"; ValueData: "RustZIP"; Tasks: openwith; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\.7z\OpenWithProgids"; ValueType: string; ValueName: "RustZIP.Archive"; ValueData: ""; Tasks: openwith; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.zip\OpenWithProgids"; ValueType: string; ValueName: "RustZIP.Archive"; ValueData: ""; Tasks: openwith; Flags: uninsdeletevalue
#ifdef RarEnabled
Root: HKCU; Subkey: "Software\Classes\.rar\OpenWithProgids"; ValueType: string; ValueName: "RustZIP.Archive"; ValueData: ""; Tasks: openwith; Flags: uninsdeletevalue
#endif
Root: HKCU; Subkey: "Software\Classes\.tar\OpenWithProgids"; ValueType: string; ValueName: "RustZIP.Archive"; ValueData: ""; Tasks: openwith; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.gz\OpenWithProgids"; ValueType: string; ValueName: "RustZIP.Archive"; ValueData: ""; Tasks: openwith; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.tgz\OpenWithProgids"; ValueType: string; ValueName: "RustZIP.Archive"; ValueData: ""; Tasks: openwith; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.xz\OpenWithProgids"; ValueType: string; ValueName: "RustZIP.Archive"; ValueData: ""; Tasks: openwith; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.txz\OpenWithProgids"; ValueType: string; ValueName: "RustZIP.Archive"; ValueData: ""; Tasks: openwith; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.zst\OpenWithProgids"; ValueType: string; ValueName: "RustZIP.Archive"; ValueData: ""; Tasks: openwith; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.tzst\OpenWithProgids"; ValueType: string; ValueName: "RustZIP.Archive"; ValueData: ""; Tasks: openwith; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.bz2\OpenWithProgids"; ValueType: string; ValueName: "RustZIP.Archive"; ValueData: ""; Tasks: openwith; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.tbz2\OpenWithProgids"; ValueType: string; ValueName: "RustZIP.Archive"; ValueData: ""; Tasks: openwith; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.lz4\OpenWithProgids"; ValueType: string; ValueName: "RustZIP.Archive"; ValueData: ""; Tasks: openwith; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.iso\OpenWithProgids"; ValueType: string; ValueName: "RustZIP.Archive"; ValueData: ""; Tasks: openwith; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.cab\OpenWithProgids"; ValueType: string; ValueName: "RustZIP.Archive"; ValueData: ""; Tasks: openwith; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.cpio\OpenWithProgids"; ValueType: string; ValueName: "RustZIP.Archive"; ValueData: ""; Tasks: openwith; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.ar\OpenWithProgids"; ValueType: string; ValueName: "RustZIP.Archive"; ValueData: ""; Tasks: openwith; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.deb\OpenWithProgids"; ValueType: string; ValueName: "RustZIP.Archive"; ValueData: ""; Tasks: openwith; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.rpm\OpenWithProgids"; ValueType: string; ValueName: "RustZIP.Archive"; ValueData: ""; Tasks: openwith; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.lha\OpenWithProgids"; ValueType: string; ValueName: "RustZIP.Archive"; ValueData: ""; Tasks: openwith; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.lzh\OpenWithProgids"; ValueType: string; ValueName: "RustZIP.Archive"; ValueData: ""; Tasks: openwith; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.xar\OpenWithProgids"; ValueType: string; ValueName: "RustZIP.Archive"; ValueData: ""; Tasks: openwith; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.chm\OpenWithProgids"; ValueType: string; ValueName: "RustZIP.Archive"; ValueData: ""; Tasks: openwith; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.wim\OpenWithProgids"; ValueType: string; ValueName: "RustZIP.Archive"; ValueData: ""; Tasks: openwith; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\.dmg\OpenWithProgids"; ValueType: string; ValueName: "RustZIP.Archive"; ValueData: ""; Tasks: openwith; Flags: uninsdeletevalue
Root: HKCU; Subkey: "Software\Classes\RustZIP.Archive"; ValueType: string; ValueData: "压缩文件"; Tasks: openwith; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\RustZIP.Archive\DefaultIcon"; ValueType: string; ValueData: "{app}\rustzip.exe,0"; Tasks: openwith
Root: HKCU; Subkey: "Software\Classes\RustZIP.Archive\shell\open\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" ""%1"""; Tasks: openwith

; Right-click on any file or folder: compress it.
Root: HKCU; Subkey: "Software\Classes\*\shell\RustZIP.Compress"; ValueType: string; ValueData: "用 RustZIP 压缩"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\*\shell\RustZIP.Compress"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\rustzip.exe,0"; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\*\shell\RustZIP.Compress\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --compress ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\Directory\shell\RustZIP.Compress"; ValueType: string; ValueData: "用 RustZIP 压缩"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Directory\shell\RustZIP.Compress"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\rustzip.exe,0"; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\Directory\shell\RustZIP.Compress\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --compress ""%1"""; Tasks: contextmenu

; Right-click on an archive: extract here, extract to named folder, or extract to chosen folder.
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.zip\shell\RustZIP.Extract"; ValueType: string; ValueData: "用 RustZIP 解压到此处"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.zip\shell\RustZIP.Extract\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-here ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.zip\shell\RustZIP.ExtractNamed"; ValueType: string; ValueData: "用 RustZIP 解压到同名文件夹"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.zip\shell\RustZIP.ExtractNamed\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-named ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.zip\shell\RustZIP.ExtractTo"; ValueType: string; ValueData: "用 RustZIP 解压到…"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.zip\shell\RustZIP.ExtractTo\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-to ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.7z\shell\RustZIP.Extract"; ValueType: string; ValueData: "用 RustZIP 解压到此处"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.7z\shell\RustZIP.Extract\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-here ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.7z\shell\RustZIP.ExtractNamed"; ValueType: string; ValueData: "用 RustZIP 解压到同名文件夹"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.7z\shell\RustZIP.ExtractNamed\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-named ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.7z\shell\RustZIP.ExtractTo"; ValueType: string; ValueData: "用 RustZIP 解压到…"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.7z\shell\RustZIP.ExtractTo\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-to ""%1"""; Tasks: contextmenu
#ifdef RarEnabled
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.rar\shell\RustZIP.Extract"; ValueType: string; ValueData: "用 RustZIP 解压到此处"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.rar\shell\RustZIP.Extract\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-here ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.rar\shell\RustZIP.ExtractNamed"; ValueType: string; ValueData: "用 RustZIP 解压到同名文件夹"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.rar\shell\RustZIP.ExtractNamed\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-named ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.rar\shell\RustZIP.ExtractTo"; ValueType: string; ValueData: "用 RustZIP 解压到…"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.rar\shell\RustZIP.ExtractTo\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-to ""%1"""; Tasks: contextmenu
#endif
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.tar\shell\RustZIP.Extract"; ValueType: string; ValueData: "用 RustZIP 解压到此处"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.tar\shell\RustZIP.Extract\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-here ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.tar\shell\RustZIP.ExtractNamed"; ValueType: string; ValueData: "用 RustZIP 解压到同名文件夹"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.tar\shell\RustZIP.ExtractNamed\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-named ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.tar\shell\RustZIP.ExtractTo"; ValueType: string; ValueData: "用 RustZIP 解压到…"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.tar\shell\RustZIP.ExtractTo\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-to ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.gz\shell\RustZIP.Extract"; ValueType: string; ValueData: "用 RustZIP 解压到此处"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.gz\shell\RustZIP.Extract\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-here ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.gz\shell\RustZIP.ExtractNamed"; ValueType: string; ValueData: "用 RustZIP 解压到同名文件夹"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.gz\shell\RustZIP.ExtractNamed\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-named ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.gz\shell\RustZIP.ExtractTo"; ValueType: string; ValueData: "用 RustZIP 解压到…"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.gz\shell\RustZIP.ExtractTo\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-to ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.tgz\shell\RustZIP.Extract"; ValueType: string; ValueData: "用 RustZIP 解压到此处"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.tgz\shell\RustZIP.Extract\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-here ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.tgz\shell\RustZIP.ExtractNamed"; ValueType: string; ValueData: "用 RustZIP 解压到同名文件夹"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.tgz\shell\RustZIP.ExtractNamed\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-named ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.tgz\shell\RustZIP.ExtractTo"; ValueType: string; ValueData: "用 RustZIP 解压到…"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.tgz\shell\RustZIP.ExtractTo\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-to ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.xz\shell\RustZIP.Extract"; ValueType: string; ValueData: "用 RustZIP 解压到此处"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.xz\shell\RustZIP.Extract\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-here ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.xz\shell\RustZIP.ExtractNamed"; ValueType: string; ValueData: "用 RustZIP 解压到同名文件夹"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.xz\shell\RustZIP.ExtractNamed\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-named ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.xz\shell\RustZIP.ExtractTo"; ValueType: string; ValueData: "用 RustZIP 解压到…"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.xz\shell\RustZIP.ExtractTo\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-to ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.txz\shell\RustZIP.Extract"; ValueType: string; ValueData: "用 RustZIP 解压到此处"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.txz\shell\RustZIP.Extract\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-here ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.txz\shell\RustZIP.ExtractNamed"; ValueType: string; ValueData: "用 RustZIP 解压到同名文件夹"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.txz\shell\RustZIP.ExtractNamed\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-named ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.txz\shell\RustZIP.ExtractTo"; ValueType: string; ValueData: "用 RustZIP 解压到…"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.txz\shell\RustZIP.ExtractTo\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-to ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.zst\shell\RustZIP.Extract"; ValueType: string; ValueData: "用 RustZIP 解压到此处"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.zst\shell\RustZIP.Extract\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-here ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.zst\shell\RustZIP.ExtractNamed"; ValueType: string; ValueData: "用 RustZIP 解压到同名文件夹"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.zst\shell\RustZIP.ExtractNamed\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-named ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.zst\shell\RustZIP.ExtractTo"; ValueType: string; ValueData: "用 RustZIP 解压到…"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.zst\shell\RustZIP.ExtractTo\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-to ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.tzst\shell\RustZIP.Extract"; ValueType: string; ValueData: "用 RustZIP 解压到此处"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.tzst\shell\RustZIP.Extract\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-here ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.tzst\shell\RustZIP.ExtractNamed"; ValueType: string; ValueData: "用 RustZIP 解压到同名文件夹"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.tzst\shell\RustZIP.ExtractNamed\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-named ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.tzst\shell\RustZIP.ExtractTo"; ValueType: string; ValueData: "用 RustZIP 解压到…"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.tzst\shell\RustZIP.ExtractTo\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-to ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.bz2\shell\RustZIP.Extract"; ValueType: string; ValueData: "用 RustZIP 解压到此处"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.bz2\shell\RustZIP.Extract\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-here ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.bz2\shell\RustZIP.ExtractNamed"; ValueType: string; ValueData: "用 RustZIP 解压到同名文件夹"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.bz2\shell\RustZIP.ExtractNamed\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-named ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.bz2\shell\RustZIP.ExtractTo"; ValueType: string; ValueData: "用 RustZIP 解压到…"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.bz2\shell\RustZIP.ExtractTo\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-to ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.tbz2\shell\RustZIP.Extract"; ValueType: string; ValueData: "用 RustZIP 解压到此处"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.tbz2\shell\RustZIP.Extract\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-here ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.tbz2\shell\RustZIP.ExtractNamed"; ValueType: string; ValueData: "用 RustZIP 解压到同名文件夹"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.tbz2\shell\RustZIP.ExtractNamed\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-named ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.tbz2\shell\RustZIP.ExtractTo"; ValueType: string; ValueData: "用 RustZIP 解压到…"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.tbz2\shell\RustZIP.ExtractTo\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-to ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.lz4\shell\RustZIP.Extract"; ValueType: string; ValueData: "用 RustZIP 解压到此处"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.lz4\shell\RustZIP.Extract\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-here ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.lz4\shell\RustZIP.ExtractNamed"; ValueType: string; ValueData: "用 RustZIP 解压到同名文件夹"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.lz4\shell\RustZIP.ExtractNamed\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-named ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.lz4\shell\RustZIP.ExtractTo"; ValueType: string; ValueData: "用 RustZIP 解压到…"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.lz4\shell\RustZIP.ExtractTo\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-to ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.iso\shell\RustZIP.Extract"; ValueType: string; ValueData: "用 RustZIP 解压到此处"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.iso\shell\RustZIP.Extract\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-here ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.iso\shell\RustZIP.ExtractNamed"; ValueType: string; ValueData: "用 RustZIP 解压到同名文件夹"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.iso\shell\RustZIP.ExtractNamed\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-named ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.iso\shell\RustZIP.ExtractTo"; ValueType: string; ValueData: "用 RustZIP 解压到…"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.iso\shell\RustZIP.ExtractTo\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-to ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.cab\shell\RustZIP.Extract"; ValueType: string; ValueData: "用 RustZIP 解压到此处"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.cab\shell\RustZIP.Extract\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-here ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.cab\shell\RustZIP.ExtractNamed"; ValueType: string; ValueData: "用 RustZIP 解压到同名文件夹"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.cab\shell\RustZIP.ExtractNamed\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-named ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.cab\shell\RustZIP.ExtractTo"; ValueType: string; ValueData: "用 RustZIP 解压到…"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.cab\shell\RustZIP.ExtractTo\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-to ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.cpio\shell\RustZIP.Extract"; ValueType: string; ValueData: "用 RustZIP 解压到此处"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.cpio\shell\RustZIP.Extract\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-here ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.cpio\shell\RustZIP.ExtractNamed"; ValueType: string; ValueData: "用 RustZIP 解压到同名文件夹"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.cpio\shell\RustZIP.ExtractNamed\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-named ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.cpio\shell\RustZIP.ExtractTo"; ValueType: string; ValueData: "用 RustZIP 解压到…"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.cpio\shell\RustZIP.ExtractTo\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-to ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.ar\shell\RustZIP.Extract"; ValueType: string; ValueData: "用 RustZIP 解压到此处"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.ar\shell\RustZIP.Extract\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-here ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.ar\shell\RustZIP.ExtractNamed"; ValueType: string; ValueData: "用 RustZIP 解压到同名文件夹"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.ar\shell\RustZIP.ExtractNamed\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-named ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.ar\shell\RustZIP.ExtractTo"; ValueType: string; ValueData: "用 RustZIP 解压到…"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.ar\shell\RustZIP.ExtractTo\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-to ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.deb\shell\RustZIP.Extract"; ValueType: string; ValueData: "用 RustZIP 解压到此处"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.deb\shell\RustZIP.Extract\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-here ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.deb\shell\RustZIP.ExtractNamed"; ValueType: string; ValueData: "用 RustZIP 解压到同名文件夹"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.deb\shell\RustZIP.ExtractNamed\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-named ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.deb\shell\RustZIP.ExtractTo"; ValueType: string; ValueData: "用 RustZIP 解压到…"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.deb\shell\RustZIP.ExtractTo\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-to ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.rpm\shell\RustZIP.Extract"; ValueType: string; ValueData: "用 RustZIP 解压到此处"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.rpm\shell\RustZIP.Extract\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-here ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.rpm\shell\RustZIP.ExtractNamed"; ValueType: string; ValueData: "用 RustZIP 解压到同名文件夹"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.rpm\shell\RustZIP.ExtractNamed\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-named ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.rpm\shell\RustZIP.ExtractTo"; ValueType: string; ValueData: "用 RustZIP 解压到…"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.rpm\shell\RustZIP.ExtractTo\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-to ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.lha\shell\RustZIP.Extract"; ValueType: string; ValueData: "用 RustZIP 解压到此处"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.lha\shell\RustZIP.Extract\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-here ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.lha\shell\RustZIP.ExtractNamed"; ValueType: string; ValueData: "用 RustZIP 解压到同名文件夹"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.lha\shell\RustZIP.ExtractNamed\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-named ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.lha\shell\RustZIP.ExtractTo"; ValueType: string; ValueData: "用 RustZIP 解压到…"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.lha\shell\RustZIP.ExtractTo\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-to ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.lzh\shell\RustZIP.Extract"; ValueType: string; ValueData: "用 RustZIP 解压到此处"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.lzh\shell\RustZIP.Extract\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-here ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.lzh\shell\RustZIP.ExtractNamed"; ValueType: string; ValueData: "用 RustZIP 解压到同名文件夹"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.lzh\shell\RustZIP.ExtractNamed\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-named ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.lzh\shell\RustZIP.ExtractTo"; ValueType: string; ValueData: "用 RustZIP 解压到…"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.lzh\shell\RustZIP.ExtractTo\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-to ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.xar\shell\RustZIP.Extract"; ValueType: string; ValueData: "用 RustZIP 解压到此处"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.xar\shell\RustZIP.Extract\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-here ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.xar\shell\RustZIP.ExtractNamed"; ValueType: string; ValueData: "用 RustZIP 解压到同名文件夹"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.xar\shell\RustZIP.ExtractNamed\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-named ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.xar\shell\RustZIP.ExtractTo"; ValueType: string; ValueData: "用 RustZIP 解压到…"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.xar\shell\RustZIP.ExtractTo\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-to ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.chm\shell\RustZIP.Extract"; ValueType: string; ValueData: "用 RustZIP 解压到此处"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.chm\shell\RustZIP.Extract\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-here ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.chm\shell\RustZIP.ExtractNamed"; ValueType: string; ValueData: "用 RustZIP 解压到同名文件夹"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.chm\shell\RustZIP.ExtractNamed\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-named ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.chm\shell\RustZIP.ExtractTo"; ValueType: string; ValueData: "用 RustZIP 解压到…"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.chm\shell\RustZIP.ExtractTo\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-to ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.wim\shell\RustZIP.Extract"; ValueType: string; ValueData: "用 RustZIP 解压到此处"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.wim\shell\RustZIP.Extract\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-here ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.wim\shell\RustZIP.ExtractNamed"; ValueType: string; ValueData: "用 RustZIP 解压到同名文件夹"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.wim\shell\RustZIP.ExtractNamed\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-named ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.wim\shell\RustZIP.ExtractTo"; ValueType: string; ValueData: "用 RustZIP 解压到…"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.wim\shell\RustZIP.ExtractTo\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-to ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.dmg\shell\RustZIP.Extract"; ValueType: string; ValueData: "用 RustZIP 解压到此处"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.dmg\shell\RustZIP.Extract\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-here ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.dmg\shell\RustZIP.ExtractNamed"; ValueType: string; ValueData: "用 RustZIP 解压到同名文件夹"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.dmg\shell\RustZIP.ExtractNamed\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-named ""%1"""; Tasks: contextmenu
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.dmg\shell\RustZIP.ExtractTo"; ValueType: string; ValueData: "用 RustZIP 解压到…"; Tasks: contextmenu; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\SystemFileAssociations\.dmg\shell\RustZIP.ExtractTo\command"; ValueType: string; ValueData: """{app}\rustzip.exe"" --extract-to ""%1"""; Tasks: contextmenu

[Run]
Filename: "{app}\rustzip.exe"; Description: "启动 RustZIP"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: files; Name: "{app}\rustzip-install.json"

[Code]
function JsonString(Value: String): String;
begin
  StringChangeEx(Value, '\', '\\', True);
  StringChangeEx(Value, '"', '\"', True);
  Result := '"' + Value + '"';
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  MachineValue: String;
  RecordValue: String;
  RecordLines: TArrayOfString;
begin
  if CurStep = ssPostInstall then
  begin
    if IsAdminInstallMode then MachineValue := 'true' else MachineValue := 'false';
    RecordValue := '{"schema":1,"kind":"windows","root":' + JsonString(ExpandConstant('{app}')) + ',"machine":' + MachineValue + '}';
    SetArrayLength(RecordLines, 1);
    RecordLines[0] := RecordValue;
    if not SaveStringsToUTF8FileWithoutBOM(ExpandConstant('{app}\rustzip-install.json'), RecordLines, False) then
      RaiseException('Could not record the RustZIP installation.');
  end;
end;
