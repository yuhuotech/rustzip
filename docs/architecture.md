# 技术架构

## 1. 分层

```
┌────────────────────────────────────────────────────┐
│ 表现层  GUI │ CLI │ Shell 扩展(各平台原生)              │
├────────────────────────────────────────────────────┤
│ 应用服务层  rz-app:任务队列、事件总线、哈希、比较、设置、密码库、更新、统计 │
├────────────────────────────────────────────────────┤
│ 引擎层  rz-engine:流水线、调度、内存预算、安全策略           │
├────────────────────────────────────────────────────┤
│ 格式层  rz-formats:统一 Archive trait,各格式后端          │
├────────────────────────────────────────────────────┤
│ 编解码层  rz-codecs / rz-crypto:压缩算法、加密、校验        │
├────────────────────────────────────────────────────┤
│ 平台层  rz-platform:文件系统、权限、符号链接、ADS、xattr    │
└────────────────────────────────────────────────────┘
```

依赖方向只能自上而下。下层不得依赖上层。GUI 和 CLI 只通过 `rz-app` 使用核心能力,不直接调用格式层。CLI 的同步命令门面也由 `rz-app::cli` 提供，内部统一委托引擎和格式层。

## 2. Workspace 结构

```
rustzip/
├─ crates/
│  ├─ rz-core        # 错误类型、Archive/Entry trait、进度与取消 token
│  ├─ rz-codecs      # 压缩算法封装(统一 Encoder/Decoder 接口)
│  ├─ rz-formats     # zip / 7z / tar / rar(读) / libarchive 兜底
│  ├─ rz-engine      # 并行流水线、解压安全检查、增量更新
│  ├─ rz-crypto      # AES、KDF、校验和
│  ├─ rz-vfs         # 把压缩包抽象为虚拟文件系统(浏览、预览、挂载)
│  ├─ rz-platform    # 平台差异(Win/mac/Linux)
│  ├─ rz-app         # 任务队列、设置、密码库、更新、统计,GUI 与 CLI 共用
│  └─ rz-ffi         # libarchive 等 C 库绑定
├─ apps/
│  ├─ cli            # rz 命令
│  ├─ gui            # 桌面应用
│  ├─ pdf-renderer   # 隔离的 PDF 首屏渲染子进程
│  ├─ updater        # 独立签名更新事务、平台安装交接与启动回执
│  └─ shell-ext/     # windows(COM) / macos(Finder Sync + Quick Look) / linux(Nautilus、Dolphin)
├─ docs/             # 产品、架构、技术规范、UI 规范、决策记录
├─ benches/          # 性能基准
└─ fuzz/             # 模糊测试
```

## 3. 格式后端:三层兜底

1. **纯 Rust 原生,读写**:zip、tar 系、gz、xz、zst、bz2、lz4、7z。基于 `zip`、`tar`、`flate2`(zlib-rs 后端)、`zstd`、`liblzma`、`lz4_flex`、`sevenz-rust2` 等 crate；LZ4 单文件流和 tar.lz4 容器使用标准 LZ4 Frame 格式。性能关键路径(7z 固实块、多线程 LZMA2)自己做调度,不直接套用单线程接口。
2. **绑定成熟 C 库,只读**:RAR 用可选 `rar` feature 下的 UnRAR；逐块回调由 `rz-ffi` 封装并按操作预算限量写出。ISO 9660、CAB、CPIO、AR、LHA/LZH、XAR 和 RPM 用 libarchive。只注册实际验收的格式及必要的内置滤镜，不启用 libarchive 的 RAR、ZIP 或 7z 解码器，也不调用外部解压命令。
3. **纯 Rust 专用只读后端**:CHM 通过 MIT `libchm` 的本地补丁版读取；`rz-formats::chm_fmt` 用 64 KiB caller buffer 流式读取，并在 LZX block 边界检查取消。目录元数据、reset table 和压缩 block 都有硬上限，详情见[第三阶段评估](phase-3-format-assessment.md)。
4. **格式嗅探**:按魔数识别,不按扩展名;支持嵌套识别。WIM、DMG 和 NSIS 接入受限只读 reader；NSIS 仅在 PE overlay 中找到有效 FirstHeader 时识别，普通 PE / `.exe` 不作推断。新增 reader 必须先通过许可证、流式读取、取消、资源上限与独立样本验收。

统一接口(草案):

```rust
trait ArchiveReader {
    fn entries(&self) -> Box<dyn Iterator<Item = Result<Entry>> + '_>;
    fn open(&self, entry: &Entry) -> Result<Box<dyn Read + Send>>;
    fn capabilities(&self) -> Caps; // random_access / solid / encrypted / writable
}
trait ArchiveWriter { /* add / finish / 增量更新 */ }
```

`Caps` 让引擎知道某种格式能否随机访问,据此选择并行策略。

## 4. 性能设计

- **并行模型**:Rayon 加有界 channel 组成流水线:`读盘 → 分块 → 压缩/解压 → 校验 → 写盘`。
  - zip 有中央目录,按文件并行。
  - 7z 固实块之间并行,块内用 LZMA2 多块切分并行。
  - tar 系用分块并行(如 `zstd` 多线程)。
- **I/O**:大文件用 mmap 或带预读的缓冲;小文件批量合并以减少系统调用;Linux 可选 io_uring,Windows 可选 overlapped I/O。
- **内存预算**:全局内存上限,字典大小和线程数联动,避免 OOM。
- **算法与硬件加速**:CRC 用 SIMD(`crc32fast`);zip 压缩优先 zlib-rs 或 libdeflate;校验可选 BLAKE3。
- 文件与包内条目的 CRC32 / SHA-256 / BLAKE3 由 `rz-app::hash` 按 256 KiB 块流式计算；一次读取可同时更新多种算法，并共享任务取消和进度事件，同时提供 `matches_expected_hex` 期望值比对。
- 压缩包对比由 `rz-app::compare` 提供：路径、类型与符号链接目标先按条目元数据对齐，只为同路径、同大小的普通文件流式计算 BLAKE3，并支持对小型变更文本条目做有界行级 diff（`diff_text_lines`）；读取使用调用方的压缩比、总输出、取消和进度设置。结果只保留相对路径和差异，不解压到磁盘、不写入绝对路径。
- 7z LZMA2 支持显式字典和最大固实块大小；格式层根据字典、输入块缓存和线程数估算工作集，先降低并行度并约束分块。自动字典在预算内下调，显式字典超预算则拒绝创建。
- 7z 解压在多个独立固实块上并行调度，每块保持顺序解码；目前只对 COPY、LZMA2 和 AES 编码组合估算每个工作线程的字典和开销，默认使用 256 MiB 工作预算。字典超预算或遇到未估算编码时回退顺序解码；预算是并行调度估算，不是对整个进程的硬内存限制。
- bzip2 压缩将输入分为最多 900,000 字节的块，独立压缩成标准 bzip2 流后按输入顺序拼接；工作线程和在途块数量受 `CreateOptions::memory_budget` 估算约束，预算不足时使用单线程编码。读取通过 MIT `pbz2` 并行扫描和解码 block；线程和在途块按内存预算估算限制，不足时使用 `MultiBzDecoder`。
- 多线程 `.gz` / `.tar.gz` 使用有界 worker 对输入块分别编码为标准 gzip member，再按原顺序写出；单线程或低预算回退 flate2 单流 Deflate。ZIP 小文件跨条目并行；大于阈值的未加密条目按 900,000 字节分块 Deflate，使用有界匿名临时文件，再由 `zip` crate 合并已压缩数据。线程数和队列块数按内存预算估算，见 D39、D41。
- ZIP 编辑对符合条件的单卷、无密码添加、新建目录、移动、删除、重命名、注释修改和文件写回，在同目录 reflink 暂存副本中只写变更条目的 local records 并重建 central directory；未改动条目保留原 local records。reflink 或 append 失败时回退 raw-copy；密码变更/移除及多格式修改经受限暂存重打包。所有路径都在完整校验后原子替换，遵守 D11；直接改写原文件仍未实现，见 D42、D53。
- RAR 后端在解码前检查压缩比，再通过 UnRAR 数据回调逐块写入私有临时文件，硬限制为当前条目的声明大小与剩余操作总预算；未选条目不写临时盘，回调可取消。单条目 `open` 使用最多 64 MiB 且受操作总量限制的内存缓冲；GUI 预览在调用前再将图片限制为 8 MiB、文本限制为 64 KiB，不创建临时文件。默认构建仍关闭 RAR，见 D38。
- **零拷贝与流式**:内部不整体缓冲文件;格式转换和云读取全程流式。
- **大目录**:压缩包浏览惰性加载加虚拟列表,百万级条目不卡。
- **基准**:`benches/` 对标 7-Zip、`tar | zstd`,CI 里做性能回归检测。

## 5. 安全设计

WIM / DMG / NSIS 的原生 reader 位于 `rz-formats`，GUI / CLI 仍只经应用层使用。WIM 按资源分块读取并验证 SHA-1；DMG 按 UDIF 块和 HFS / APFS 元数据读取；NSIS 固实流使用有硬磁盘配额的匿名暂存文件，非固实条目直接流式解码。三者都有元数据、路径、取消和输出预算，不调用安装器或挂载镜像；支持边界见 D54–D64。

APFS 的 decmpfs 数据按原文 64 KiB 分块读取和解码，目录、extent 与扩展属性集合由本地 `apfs-core` 补丁限额；支持类型和样本验证范围见 D65。

- **防 Zip Slip**:禁止 `../`、绝对路径、盘符、符号链接逃逸;规范化 Windows 保留名。
- **防压缩炸弹**:限制压缩比、总解压大小、嵌套深度,超限时提示用户。
- **模糊测试**:所有解析器对不可信输入做 `cargo-fuzz`。
- **平台属性**:权限位、安全相对 symlink（`SymlinkPolicy`: `Skip` / `Preserve` / `Follow`，默认保留严格落在根目录内的相对链接并拒绝逃逸目标）、`OriginTag` 来源标记继承（macOS `com.apple.quarantine` xattr 与 Windows `:Zone.Identifier` NTFS ADS，由 `rz-platform` 封装并传播至解压出的普通文件）。
- **密码**:内存中短暂保留并用 `zeroize` 清除;持久化走系统钥匙串。`rz-app::passwords` 记录 O(1) 压缩包快速内容指纹（`v1:b3s:<size>:<blake3>`）与非敏感本地索引 `vault_meta.json`（仅存指纹、时间戳与删除墓碑，Unix `0600` 权限，不含明文密码）；`rz-app::vault_crypto` 提供 PBKDF2-HMAC-SHA256 + 域分离密钥 + AES-256-CBC + Encrypt-then-MAC HMAC-SHA256 的 `.rzvault` 端到端加密格式与幂等双向合并；`rz-app::vault_sync` 定义 `VaultSyncBackend` / `SyncSecretStore` trait，`rz-services::webdav` 复用 `ureq + rustls` 实现 HTTPS-only WebDAV 传输，WebDAV 密码与加密同步主口令隔离存入系统钥匙串服务 `RustZIP-Sync`，绝不写入 `settings.json`（见 D74）。
- **多媒体预览**:PDF 和 MP4 / M4V / MOV H.264 首帧均由一次性 helper 解析；两者最多读入 16 MiB，helper 共享 256 MiB live heap / 512 MiB 累计分配与 10 秒时限，像素最多 16,777,216、PNG 最多 8 MiB，并在 GUI 校验输出。MP4 解析前还有有限深度 / 数量的 box-tree 范围预检和 sample-table 一致性检查；`rust_h264` 0.5.0 的 vendor 安全补丁会在 intra 4×4 / 8×8 / 16×16 luma block 写入前检查 frame plane 边界。音频使用纯 Rust Symphonia 解码，限 8 MiB 源数据、18,000,000 个 PCM 样本 / 3 分钟，在独立后台 worker 播放并可于切换条目时取消。详见 D30、D50、D51 和 D52。

## 6. GUI 技术

- **首选:GPUI Kit**(`longbridge/gpui-kit`,基于 Zed 的 GPUI,Apache-2.0)。纯 Rust、GPU 渲染、与引擎同进程,自带虚拟化表格、Dock 面板、AccessKit 无障碍。
- **备选:Slint**,软件渲染兜底更好、输入法风险更低,但授权需走 Royalty-Free 并署名。
- **选型状态:待验证。** 必须在 M0 通过三项验证才能定案,见 `decisions.md`。
- GUI 与引擎通过 `rz-app` 的事件流通信;进度事件批量合并推送,避免高频刷新。

## 7. 平台集成

应用内更新由 `rz-app::update` 下载验签、`update_package` 受限解包、`update_install` 管理安装记录和事务、`update_runtime` 处理独立 helper 与启动回执；OS 进程、授权、权限、链接及持久改名封装于 `rz-platform::update`。`apps/updater` 仅为命令行入口；macOS 保留包内签名 Swift helper，通过同一启动回执协议与 GUI 通信。详细状态见 `cross-platform-auto-update-design.md`。

- **单实例 IPC**:`rz-platform::single_instance`（由 `rz-app::single_instance` 对外暴露）提供跨平台本地单实例通信——Unix 使用用户私有 `0700` 目录内的 `0600` Unix domain socket，Windows 使用 `PIPE_REJECT_REMOTE_CLIENTS` 的当前用户命名管道；GUI 对短时间内突发的多文件 `--compress` 请求做 250ms 防抖合并，避免多选右键打开多个窗口。
- **Windows**:Inno Setup 安装脚本注册打开方式及右键“压缩 / 解压到此处 / 解压到同名文件夹 / 解压到…”；`apps/shell-ext/windows/` 提供 Win11 新式右键菜单 `IExplorerCommand` COM DLL 与 MSIX 稀疏包清单（需在 Windows 11 MSVC/SDK 与代码签名环境下编译验收）。长路径使用 `\\?\` 前缀。
- **macOS**:Finder Sync 扩展通过本地 `rustzip://` 动作 URL 调用宿主 GUI;Quick Look ZIP 目录扩展通过原生 `NSTableView` 只读有限中央目录、自动探测非 UTF-8 编码并限制元数据;安装包把非系统 dylib 放入 `Contents/Frameworks` 并以宿主 Developer ID 签名,发布校验拒绝 Homebrew / MacPorts 的绝对加载路径;签名和公证;拖到 Dock 图标压缩。
- **Linux**:Nautilus 用户级 Scripts 子菜单、Dolphin ServiceMenu、Nemo actions、`.desktop` MIME 关联;分发脚本包含 `build-tarball.sh`、`build-deb.sh`（Debian `.deb`）与 `build-appimage.sh`（AppImage）。
- 文件名编码、路径分隔符、大小写敏感性统一在 `rz-platform` 处理。

## 8. 转换与恢复

- `rz-app::tasks::JobSpec::Transform`：共享队列调度、暂停/取消/进度、密码重试及恢复报告，GUI 通过应用层使用。
- `rz-engine::transform`：ZIP / tar / 7z 文件内容流式转换，保留文件名、目录及可用属性；路径、冲突名、压缩比、总量、深度和元数据预算检查。单文件流后端先测量大小再读取，测量受 `set_read_control` 的取消与大小限制约束；可选 RAR 仍沿用 unRAR 的逐条临时文件。修复逐条用匿名临时文件校验，失败条目不进入新包。输出在目标目录生成临时文件，整体校验通过后 `persist_noclobber` 发布。
- `rz-formats::recovery`：ZIP 正常目录逐条读取及本地头扫描；7z 按独立块恢复，某一块失败不阻止尝试后续块。格式层不写解压路径，也不决定界面。
- ZIP / 7z 分卷由引擎在同目录临时空间切分并校验；卷集完整发布前拒绝覆盖任一已有卷。ZIP 采用标准 `.z01`…`.zip` 磁盘字段，7z 使用连续 `.7z.001` 体积段。格式层在完整卷集可用时提供组合读取器。
- 收藏保存在 `Settings::favorites`；GUI 设置保存移入后台并串行执行，过期快照不覆盖较新状态。密码明文不进入设置，仍使用 `SecretStore` 与 `rz-services` 的系统钥匙串实现。

## 9. 常用位置与目录双视图

- `rz-platform::user_directories` 通过 `dirs` 读取平台标准目录（Windows Known Folders、Linux XDG、macOS 标准目录）。
- `rz-app::locations` 合并系统目录、MRU 和旧收藏，规范化实际路径去重，过滤隐藏入口。`Settings` 保存 `recent_locations`（最多 20）、`hidden_locations`、`folder_view`，从旧 `recent` 回填，只有成功打开才更新历史；全部本地存储，不发送到统计服务。
- GUI `locations` 模块在后台获取位置和元数据，以虚拟化列表或按行虚拟化网格呈现；两视图共享项目身份、排序和选择，页面重载使用代次校验，设置异步持久化。文件夹视图复用相同布局，GUI 不直接调用平台目录 API。

## 10. 官网与统计服务

- 独立目录 `web/` 使用 Next.js / TypeScript,部署在 Vercel;它不进入 Cargo workspace,也不被 Rust 核心依赖。
- `POST /api/v1/telemetry` 接收 `rz-app::stats::Report` 的固定 7 个字段,仅允许 `activate` 和 `heartbeat`;严格拒绝未知字段。
- 服务端用 HMAC-SHA-256 转换安装 UUID 后保存。Postgres 只保留摘要、首次 / 最近上报时间、最近环境信息和按日去重的活跃记录;不存原始 UUID、文件数据或请求 IP。
- `GET /api/health` 检查服务和数据库连通性。自动更新继续使用 GitHub Release 的签名 `update.json`,不复制到 Vercel。
- 本地 `next dev` 默认使用被 Git 忽略的 SQLite 文件;Vercel Preview / Production 使用 Neon Postgres。运行环境选择放在 `web/src/lib/db/`,SQLite 与 Postgres 分别维护 Drizzle schema 和迁移,细节见 `web/README.md`。
- Vercel build 先校验 `DATABASE_URL`、`DATABASE_URL_UNPOOLED`、`TELEMETRY_HASH_SECRET`,再幂等执行 Postgres migrations;失败时终止部署,避免线上 API 缺表。
