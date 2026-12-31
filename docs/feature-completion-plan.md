# RustZIP 功能补齐完整开发计划

本计划基于 2026-11-24 全仓功能 Review 结果制定，目标是把规划文档与对标 7-Zip / 现代跨平台压缩软件的缺失能力分阶段、端到端补齐，并在每个阶段完成后更新本文件的进展、实测命令与限制边界。

> 原则：不覆盖工作区已有未提交修改；遵循 `AGENTS.md` 与 `docs/decisions.md`（新增或调整核心边界时同步补充决策记录）；库代码禁止可恢复错误使用 `unwrap`/`expect`/`panic!`；默认零新增重量级外部依赖；不以静态阅读冒充运行时验证。

## 总体阶段与进展总览

| 阶段 | 主题 | 状态 | 核心交付 | 验证状态 |
|---|---|---|---|---|
| 阶段 1 | 核心模型修复、安全符号链接、CRC32 校验与安全属性继承 | 已完成 | 7z 加密标记修复、`Entry` 扩展元数据（`link_target`/`method`/`crc32`）、归档注释与固实元信息；安全符号链接全链路（打包/解压/转换/对比）；CRC32 文件哈希与包内单文件哈希；macOS Quarantine / Windows MOTW 继承 | 已通过（Rust 1.96.0：全工作区 clippy 0 告警，核心 6 crate 396 项测试通过；2 项回环端口测试待非沙箱验收） |
| 阶段 2 | 压缩能力升级、过滤规则、校验后删源与包内编辑增强 | 已完成 | 压缩后校验并删除源文件；Glob 包含/排除过滤；ZIP(Zstd/Bzip2/Deflate/Store) 与 7z(LZMA2/Zstd/Bzip2/Deflate + 文件名加密开关) 选项；ZIP `Edit::Add` 增量快路径；包内新建空文件夹、移动条目、改/清密码、归档注释编辑 | 已通过（Rust 1.96.0：全工作区 clippy 0 告警；`rz-core` 9、`rz-formats` 51、`roundtrip` 32、`modify` 22、`edit_failures` 5 全部通过；`zip_edit` 8 MiB 基准 0.015 s vs 0.163 s） |
| 阶段 3 | 分卷扩展与 macOS Quick Look 编码修复 | 已完成 | 7-Zip 风格 `.zip.001` 与通用 `.tar.*.001` 分卷识别与读取；macOS Quick Look 非 UTF-8 编码探测（支持 GBK / Shift-JIS / EUC-KR / Big5 回退）与 Swift smoke 回归 | 已通过（Rust 1.96.0：全工作区 clippy 0 告警；分卷往返与缺卷测试通过；`packaging/macos/test-quicklook.sh` 实测通过含 GBK 中文 ZIP 样本） |
| 阶段 4 | CLI (`rz`) 全面对齐与增强 | 已完成 | `rz x` 选择性解压、`rz e` 平铺解压、`--smart`、`-i`/`-x` 过滤、`rz u`/`d`/`rn`/`mkdir` 包内编辑、`--version`、`--portable`、`--verify`、`--delete-sources`、`-m` 算法、`--no-encrypt-headers`、`--comment`、`rz l -v`/`--json`、`rz h -a crc32`、`rz c`/`r -v` 分卷输出、`--stdout` | 已通过（Rust 1.96.0：全工作区 clippy 0 告警；`rz` 单元 4、CLI 集成 27、`transform` 12 全部通过） |
| 阶段 5 | GUI 设置、压缩表单、浏览树、预览浮层、对比与更新完善 | 已完成 | 设置页暴露默认格式/级别/线程/符号链接/炸弹上限/查重开关；新建压缩支持选输出目录、增删源文件、单文件/纯 tar、算法/加密头/排除规则/校验后移入回收站/查重开关/体积预估；手动检查更新与关于/许可证页；目录树侧栏；空格放大预览浮层 + 多页 PDF + 文本多编码与扩展白名单 + 音频暂停与进度条；对比支持磁盘选文件、文本行级 diff 与差异提取；多选文件与目录拖出；多选批量分别解压；全部 10 种语言资源同步 | 已通过（Rust 1.96.0：全工作区 clippy 0 告警；`rz-app` preview 7 + compare 9、`rz-pdf-renderer` 5、`rustzip-gui` 31 单元 + 14 打包 + 75 UI 集成测试全部通过） |
| 阶段 6 | 跨平台单实例 IPC、系统集成补强与最终验收 | 已完成 | `rz-platform::single_instance` 跨平台单实例 IPC（Unix `0700/0600` 域套接字 + Windows 本地命名管道）与 GUI 启动转发及 250ms 多文件压缩防抖合并；`Launch` 新增 `--extract-named` / `--extract-to`；`packaging/windows/rustzip.iss` 补齐右键解压菜单；`apps/shell-ext/windows/` Win11 `IExplorerCommand` COM 扩展与 MSIX 稀疏包工程；Linux `.deb` / AppImage 打包脚本；全工作区 fmt / clippy / test / Quick Look / bench 验收与文档同步 | 已通过（Rust 1.96.0：`cargo fmt --check` 0 差异；默认与 `--all-features` 全工作区 clippy 0 告警；`--all-features` 共 597 项通过、0 失败；Quick Look 冒烟通过；`zip_edit` / `throughput` 基准无回归；Windows/Linux/正式签名需目标机验收） |

---

## 分阶段详细任务清单

### 阶段 1：核心模型修复、安全符号链接、CRC32 校验与安全属性继承

- [x] **1.1 修复 7z 加密标记并补齐归档/条目元信息**
  - 修复 `crates/rz-formats/src/sevenz_fmt.rs` 将 `Entry.encrypted` 硬编码为 `false` 的 bug（按块 coder 中的 `ID_AES256_SHA256` 及头加密状态正确标注）。
  - 在 `crates/rz-core/src/lib.rs` 为 `Entry` 扩展 `link_target: Option<String>`、`method: Option<String>`、`crc32: Option<u32>`，为 `ArchiveReader` 增加默认方法 `archive_comment(&self) -> Option<String>` 与 `is_solid(&self) -> bool`。
  - 在 ZIP / 7z / tar / RAR / libarchive 等读取器中填充可获取的字段（如 ZIP 的压缩方法、CRC32、注释、symlink 目标；7z 的方法名、CRC32、固实与加密状态；tar/libarchive 的 symlink 目标）。
- [x] **1.2 安全符号链接（Symlink）全链路支持**
  - 在 `rz-core` 新增 `SymlinkPolicy`（`Skip` / `Preserve` / `Follow`，默认策略与安全边界写入 `docs/decisions.md` D72）。
  - `ArchiveWriter` 新增 `add_symlink(&mut self, entry: &NewEntry, target: &str)`，在 ZIP / tar / 7z 写入器中实现，`compress.rs` 按策略处理符号链接（支持跳过、安全保留相对链接、或跟随链接打包并防目录循环）。
  - `extract.rs` 增加安全的符号链接还原（延迟至所有普通文件与目录落盘后创建，仅允许规范化后严格落在解压根目录内部的相对链接，外部逃逸链接按策略跳过），并通过 `rz-platform::create_symlink` 封装跨平台创建。
  - `transform.rs` 支持保留安全符号链接；`compare.rs` 支持直接比较两个符号链接的 `link_target`（不再统一标 `NotCompared`）。
- [x] **1.3 CRC32 校验与包内条目哈希**
  - 在 `crates/rz-app/src/hash.rs` 新增 `HashAlgorithm::Crc32`（使用工作区已有 `crc32fast`），并新增 `hash_archive_entry`、`matches_expected_hex` 与 `JobSpec::HashEntry` 支持对压缩包内单个普通文件按流式有界缓冲计算 CRC32 / SHA-256 / BLAKE3。
- [x] **1.4 平台安全属性继承（Quarantine / MOTW）**
  - 在 `crates/rz-platform` 封装 `OriginTag`、`read_origin_tag(archive)` 与 `apply_origin_tag(extracted_file, tag)`：
    - macOS 读取源归档的 `com.apple.quarantine` xattr 并写入解压出的普通文件（`XATTR_NOFOLLOW` + `// SAFETY:` 注释）；
    - Windows 读取源归档的 `:Zone.Identifier` NTFS ADS 并写入解压出的普通文件（纯标准库，零 `unsafe`）；
    - 解压流程（`extract.rs` / `tasks.rs` / `cli.rs`）传递来源标记。
- [x] **1.5 阶段 1 回归测试与文档更新**
  - 已通过 Rust 1.96.0 全工作区 `cargo clippy --workspace --all-targets --all-features -- -D warnings`，以及 `rz-core`(6)、`rz-platform`(6，含 macOS quarantine 往返)、`rz-ffi`(4)、`rz-formats`(92，含 7z 加密/方法/CRC32 回归)、`rz-engine`(117，含安全符号链接往返与循环跟随防护)、`rz-app`(171，含 CRC32/包内哈希与 symlink 对比) 合计 396 项测试；Windows MOTW 运行时待 Windows 真机验证。

---

### 阶段 2：压缩能力升级、过滤规则、校验后删源与包内编辑增强

- [x] **2.1 压缩后校验并删除源文件**
  - `CreateOptions` 新增 `verify_after_create: bool` 与 `delete_sources_after_verify: bool`（启用删源时强制先完整读取校验归档及分卷，确认条目数与字节数完整并发布成功后才按实际打包列表删源，且目录仅在为空时删除，绝不误删被过滤文件；校验失败或取消绝不删除源文件）。
- [x] **2.2 包含 / 排除过滤规则（Glob）**
  - 在 `crates/rz-core/src/glob.rs` 实现零依赖 glob 匹配器（支持 `*`、`?`、`**`、路径/目录剪枝与排除优先）。
  - 接入 `CreateOptions::exclude_patterns` / `include_patterns` 与 `ExtractOptions::exclude_patterns` / `include_patterns` 及 `flatten` 平铺提取。
- [x] **2.3 压缩算法与加密细项扩展**
  - `CreateOptions` 新增 `method: CompressionMethodChoice`（ZIP 支持 `Store`/`Deflate`/`Bzip2`/`Zstd`；7z 支持 `Store`/`Lzma2`/`Deflate`/`Bzip2`/`Zstd`）、`encrypt_headers: bool`（默认 `true`，7z 可关闭文件名加密）及 `archive_comment: Option<String>`（ZIP 注释）。
- [x] **2.4 ZIP 增量添加快路径 & 包内编辑增强**
  - 在 `crates/rz-formats/src/zip_edit.rs` 与 `crates/rz-app/src/modify.rs` 将 `Edit::Add`、`Edit::Mkdir`、`Edit::Move`、`Edit::SetComment` 接入 ZIP 增量复制/reflink 快路径（未改条目零重压），并新增 `Edit::ChangePassword`。
- [x] **2.5 阶段 2 回归测试、基准与文档更新**
  - 已通过 Rust 1.96.0 全工作区 clippy 0 告警、核心测试与 `RZ_BENCH_MB=8 cargo bench -p rz-app --bench zip_edit`（`staged-incremental` 0.015 s vs `full-repack` 0.163 s）。

---

### 阶段 3：分卷扩展与 macOS Quick Look 编码修复

- [x] **3.1 `.zip.001` 与通用 `.tar.*.001` 分卷支持**
  - 扩展 `crates/rz-formats/src/volumes.rs`、`codec.rs`、`zip_fmt.rs`、`tar_fmt.rs` 与 `lib.rs`：
    - 支持 7-Zip 风格字节切分 `.zip.001 / .zip.002 …`（`ZipReader::new_raw_volumes`，自动探测连续卷集与缺卷报错，支持并行 `reopen`）；
    - 支持 `.tar.001` / `.tar.gz.001` / `.tar.xz.001` / `.tar.zst.001` / `.tar.bz2.001` / `.tar.lz4.001`（含 `.tgz/.txz/.tzst/.tbz2`）分卷流式读取；`modify.rs` 显式拒绝原地编辑分卷。
- [x] **3.2 macOS Quick Look 非 UTF-8 编码探测**
  - 升级 `packaging/macos/quicklook-preview.swift` 的 `safeName` 与归档级采样探测（UTF-8 优先，按系统语言与 `NSString.stringEncoding` 回退 GB18030/GBK、Shift-JIS、EUC-KR、Big5、Windows-1252、macOSRoman）；补齐 `make-quicklook-fixtures.py` / `quicklook-smoke.swift` / `test-quicklook.sh` 的 GBK 中文样本回归。
- [x] **3.3 阶段 3 验证与文档更新**
  - 已通过全工作区 clippy 0 告警、`numbered_zip_and_tar_volumes_open_extract_and_report_missing_parts`、`zip_and_sevenz_volumes_round_trip_and_reject_missing_parts` 与 `packaging/macos/test-quicklook.sh`。

---

### 阶段 4：CLI (`rz`) 全面对齐与增强

- [x] **4.1 解压与过滤增强**
  - `rz x <archive> [entry-or-glob...]` 支持选择性路径与 glob 解压；
  - 新增 `rz e <archive> [entry-or-glob...]` 平铺解压（忽略目录层级并自动去重命名）；
  - 新增 `--smart` 智能解压、`-i <pattern>` / `-x <pattern>` 包含与排除过滤、`--stdout` / `-so` 流式输出到标准输出、`--symlinks skip|preserve|follow` 策略参数。
- [x] **4.2 包内编辑命令**
  - 新增 `rz u <archive> <path>... [--into dir]`（向已有包追加/更新）；
  - 新增 `rz d <archive> <entry>...`（从已有包删除条目）；
  - 新增 `rz rn <archive> <old> <new>`（重命名条目）；
  - 新增 `rz mkdir <archive> <dir>`（新建包内目录）。
- [x] **4.3 参数与输出完善**
  - 新增 `--version` / `-V`；
  - `rz a` 新增 `--portable`、`--delete-sources`、`--verify`、`-m <method>`、`--no-encrypt-headers`、`--comment <text>`、`-i`/`-x`、`--symlinks`；
  - `rz l` 新增 `-v`/`--verbose`（压缩后大小、方法、CRC32、修改时间、链接目标、注释、固实标记）与 `--json`（通过 `rz-app` 序列化结构化 JSON）；
  - `rz h` 支持 `-a crc32|sha256|blake3`（默认打印三者）；
  - `rz c` / `rz r` 支持 `-v <size>` 分卷输出（ZIP/7z）及 `-m`/`--portable`/`--no-encrypt-headers`/`--comment`。
- [x] **4.4 CLI 集成测试补全**（`apps/cli/tests/cli.rs` 27 项集成测试 + 4 项单元测试全通过）

---

### 阶段 5：GUI 设置、压缩表单、浏览树、预览浮层、对比与更新完善

- [x] **5.1 设置页与手动更新/关于页**
  - 设置页“压缩与解压”暴露：默认格式、默认压缩级别、默认线程数、压缩前重复文件检查开关、符号链接处理策略；
  - 设置页“隐私与安全”暴露：压缩炸弹安全上限（最大压缩比、检查门槛 MiB、单次最大总大小 GiB）；
  - 设置页“更新”新增：当前版本显示、“立即检查更新”按钮（含检查中/已是最新/发现新版本/失败状态反馈）、查看更新日志与直接触发安装，以及“关于 RustZIP / 第三方许可证”对话框。
- [x] **5.2 新建压缩面板升级**
  - 支持选择输出目录（默认仍为源文件目录，可点击更改）；
  - 支持展示已选项目并继续添加文件/文件夹或移除待压项；
  - 格式补齐 `.tar` 及单文件 `.gz/.xz/.zst/.bz2/.lz4`（单文件选择时可用）；
  - 折叠“高级选项”含：压缩算法、线程数、7z 字典/固实块、分卷大小、7z 加密文件名开关、排除规则输入、ZIP 注释；
  - 新增“本次跳过重复文件检查”、“完成后校验并移入回收站”（先完整读取校验归档，再将源文件移入系统回收站，带确认框）开关，以及后台异步统计的源数据与预计输出体积。
- [x] **5.3 浏览、包内编辑与多选拖出升级**
  - 压缩包浏览页新增可切换的**目录树侧面板**（工具栏按钮与列表视图联动）；
  - 右键菜单与工具栏“更多”菜单补齐：包内新建文件夹、移动到文件夹、计算条目校验和（含 CRC32/SHA-256/BLAKE3 与期望值实时比对弹窗）、查看/编辑 ZIP 归档注释、修改/移除 ZIP/7z 归档密码（改密完成后自动更新内存密码并重载）；
  - 状态栏与详情栏补齐：7z 加密标记、算法/固实/注释、条目 CRC32 / 方法 / 链接目标；
  - 从压缩包向外拖出支持**多选普通文件及文件夹**（受统一解压预算与临时目录清理约束）；
  - 最近打开与文件夹页支持多选压缩包“分别解压到各自文件夹”。
- [x] **5.4 内置预览增强**
  - 新增**放大预览浮层**（空格键或点击预览区呼出）：支持大图、全文滚动文本、多页 PDF 上下翻页、视频首帧大图；
  - `apps/pdf-renderer` 增加 `--page <N>` 与 `--with-page-count` 协议，支持多页翻页渲染（沿用 256 MiB / 512 MiB / 10 秒安全硬上限）；
  - 文本预览复用 `chardetng` + `encoding_rs` 自动识别非 UTF-8 编码（GBK / Shift-JIS / EUC-KR / Big5 / UTF-16 BOM），扩展纯文本后缀白名单（含 `.ini`/`.conf`/`.tsx`/`.jsx`/`.vue`/`.kt`/`.swift`/`.lua`/`.bat`/`.ps1`/`Makefile`/`Dockerfile` 等；按既有安全不变量继续拒绝 `.html`）；
  - `apps/gui/src/audio_preview.rs` 增加**暂停/继续、进度条与播放时长**显示。
- [x] **5.5 压缩包对比增强**
  - GUI 对比菜单始终可用并增加“选择其他压缩包文件…”（不再局限于已打开标签页）；
  - 对比结果浮层支持点击变更的小文本文件查看行级文本 diff，以及一键提取差异文件到指定目录。
- [x] **5.6 10 种语言资源同步与 GUI 回归测试**
  - 同步更新 `apps/gui/resources/tools.tsv` 及全部 8 份 `apps/gui/resources/locales/*.tsv`（64 个新增键），`every_localized_catalog_covers_all_resources_and_keeps_placeholders` 与 75 项 UI 集成测试全部通过。

---

### 阶段 6：跨平台单实例 IPC、系统集成补强与最终验收

- [x] **6.1 跨平台单实例 IPC**
  - 在 `crates/rz-platform/src/single_instance.rs` 实现跨进程单实例传输层并经 `rz-app::single_instance` 暴露（Unix 采用 `0700` 用户私有目录内的 `0600` Unix domain socket + 非阻塞轮询退出 + 过期 socket 自动回收；Windows 采用 `PIPE_REJECT_REMOTE_CLIENTS` + `FILE_FLAG_FIRST_PIPE_INSTANCE` 命名管道；零新增外部依赖）。
  - `apps/gui/src/launch.rs` 新增 `--extract-named`、`--extract-to` 及有界 IPC 编解码协议；`apps/gui/src/main.rs` 与 `apps/gui/src/lib.rs` 接入二次启动转发及 250ms 多文件 `--compress` 突发请求防抖合并。
- [x] **6.2 系统集成与打包脚本补强**
  - 更新 `packaging/windows/rustzip.iss`：为全部归档扩展名补齐“用 RustZIP 解压到同名文件夹”（`--extract-named`）与“用 RustZIP 解压到…”（`--extract-to`），并保持 `.rar` 仅在 `#ifdef RarEnabled` 下注册；同步更新 `apps/gui/tests/packaging.rs` 校验。
  - 新增 `apps/shell-ext/windows/`（`explorer_command.cpp`、`CMakeLists.txt`、`AppxManifest.xml`、`README.md`），提供 Windows 11 顶级右键菜单 `IExplorerCommand` COM DLL 与 MSIX 稀疏包清单。
  - 新增 `packaging/linux/build-deb.sh` 与 `packaging/linux/build-appimage.sh`（已通过 `bash -n` 语法校验与 `packaging.rs` 静态一致性测试）。
- [x] **6.3 全面统一验收与进展封板**
  - Rust 1.96.0 实测通过：`cargo fmt --all -- --check` 零差异；默认与 `--all-features` 双配置 `cargo clippy --workspace --all-targets -- -D warnings` 零告警；默认配置全工作区测试全通过、`--all-features` 共 597 项通过（0 失败；含实机非沙箱通过的 2 项 `rz-platform::single_instance` Unix socket 测试；仅跳过 6 项沙箱禁用的既有本地回环 TCP/HTTP 测试与 3 项既有 `#[ignore]` 测试）；`packaging/macos/test-quicklook.sh` 通过；`RZ_BENCH_MB=8` `zip_edit`（`staged-incremental` 0.015 s vs `full-repack` 0.174 s）与 `throughput`（15 线程 ZIP 压缩 311 MB/s、解压 1691 MB/s，64 MiB 大条目并行 Deflate 最高 670 MiB/s）无性能回归。
  - 已同步更新 `docs/product.md`、`docs/architecture.md`、`docs/ui-spec.md`。
  - **外部环境边界（macOS 本机无法运行时验证，需对应目标环境验收）**：
    - Windows：NTFS `:Zone.Identifier` MOTW 继承、命名管道单实例 IPC、Inno Setup 安装器实装、`apps/shell-ext/windows/` MSVC 编译及 Win11 MSIX 稀疏包签名注册；
    - Linux：`build-deb.sh`（`dpkg-deb`）与 `build-appimage.sh`（`appimagetool`）实际出包与桌面环境安装验证；
    - macOS 正式发布：Developer ID 正式代码签名与 Apple 公证（Notarization）。

---

## 阶段进展日志

- **2026-11-24**：完成全仓功能 Review 并创建本开发计划，补充 `docs/decisions.md` 决策 D72/D73，完成阶段 1 编码。
- **2026-11-28**：阶段 1 全部通过 Rust 1.96.0 `cargo clippy --workspace --all-targets --all-features -- -D warnings` 及核心 6 crate 396 项测试（0 失败；仅跳过 2 项依赖回环端口的 `update_runtime` 测试与 2 项需非 root 权限的既有 ignored 测试）；进入阶段 2 开发。
- **2026-11-28（阶段 2 完成）**：完成 Glob 过滤、校验后删源、ZIP/7z 多算法与 7z 不加密文件名选项、ZIP 归档注释、ZIP `Edit::Add/Mkdir/Move/SetComment` 增量快路径及 `Edit::ChangePassword`；通过全工作区 clippy 0 告警、全部单元测试/集成测试与 `zip_edit` 8 MiB 基准（0.015 s vs 0.163 s）；进入阶段 3 开发。
- **2026-11-28（阶段 3 完成）**：完成 `.zip.001` 与 `.tar.*.001` 分卷读取及缺卷校验、macOS Quick Look 归档级非 UTF-8 编码探测与 GBK 中文样本回归；通过全工作区 clippy、分卷测试与 `packaging/macos/test-quicklook.sh`；进入阶段 4 开发。
- **2026-11-28（阶段 4 完成）**：完成 `rz` CLI 全面补齐（`--version`、`rz x` 选择性/`--smart`/`--stdout`/`-i`/`-x`/`--symlinks`、`rz e` 平铺、`rz u/d/rn/mkdir`、`rz a` 扩展参数、`rz l -v/--json`、`rz h -a crc32`、`rz c/r -v` 分卷输出）；通过全工作区 clippy、CLI 4 单元 + 27 集成测试与 `transform` 12 测试；进入阶段 5 开发。
- **2026-11-28（阶段 5 完成）**：完成 GUI 设置页/手动更新/关于页、压缩弹窗全套增强、目录树侧栏、包内新建/移动/注释/改密/条目校验比对弹窗、多选文件与文件夹拖出、最近/文件夹多选批量解压、空格放大预览与多页 PDF/非 UTF-8 文本/音频暂停进度条、对比选文件/行级文本 diff/差异提取，以及 10 种语言 64 个新键同步；通过全工作区 clippy 0 告警、`rz-app`（preview 7 + compare 9）、`rz-pdf-renderer`（5）与 `rustzip-gui`（31 单元 + 14 打包 + 75 UI 集成）全部测试；进入阶段 6 开发。
- **2026-11-29（阶段 6 完成 & 全计划封板）**：完成跨平台单实例 IPC（含 Unix socket 实测通过）与 250ms 多文件压缩合并、`packaging/windows/rustzip.iss` 右键菜单补齐、`apps/shell-ext/windows/` Win11 `IExplorerCommand` 工程、Linux `.deb`/`AppImage` 打包脚本；完成 Rust 1.96.0 全工作区 fmt/clippy/双配置测试（597 项通过、0 失败）/Quick Look/性能基准验收并同步 `docs/product.md`、`docs/architecture.md`、`docs/ui-spec.md`。
