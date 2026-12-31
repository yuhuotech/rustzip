// Windows 11 File Explorer IExplorerCommand COM extension for RustZIP.
// Forwards selected local file-system paths to sibling rustzip.exe via CreateProcessW
// without invoking cmd.exe or any shell interpolation.

#include <windows.h>
#include <shlwapi.h>
#include <shobjidl_core.h>

#include <algorithm>
#include <atomic>
#include <cwctype>
#include <string>
#include <vector>

namespace {

// {8C4199D7-7A6E-4D62-A173-74E71B44A901}
constexpr CLSID CLSID_RustZIPRootCommand = {
    0x8c4199d7, 0x7a6e, 0x4d62, {0xa1, 0x73, 0x74, 0xe7, 0x1b, 0x44, 0xa9, 0x01}};

// Subcommand GUIDs
constexpr GUID GUID_CmdCompress = {
    0x8c4199d7, 0x7a6e, 0x4d62, {0xa1, 0x73, 0x74, 0xe7, 0x1b, 0x44, 0xa9, 0x02}};
constexpr GUID GUID_CmdExtractHere = {
    0x8c4199d7, 0x7a6e, 0x4d62, {0xa1, 0x73, 0x74, 0xe7, 0x1b, 0x44, 0xa9, 0x03}};
constexpr GUID GUID_CmdExtractNamed = {
    0x8c4199d7, 0x7a6e, 0x4d62, {0xa1, 0x73, 0x74, 0xe7, 0x1b, 0x44, 0xa9, 0x04}};
constexpr GUID GUID_CmdExtractTo = {
    0x8c4199d7, 0x7a6e, 0x4d62, {0xa1, 0x73, 0x74, 0xe7, 0x1b, 0x44, 0xa9, 0x05}};

std::atomic<long> g_moduleRefs{0};
HMODULE g_moduleHandle = nullptr;

enum class ActionKind {
    Compress,
    ExtractHere,
    ExtractNamed,
    ExtractTo,
};

std::wstring get_sibling_exe_path() {
    std::wstring buf(MAX_PATH, L'\0');
    DWORD len = GetModuleFileNameW(g_moduleHandle, buf.data(), static_cast<DWORD>(buf.size()));
    while (len == buf.size() && buf.size() < 32768) {
        buf.resize(buf.size() * 2);
        len = GetModuleFileNameW(g_moduleHandle, buf.data(), static_cast<DWORD>(buf.size()));
    }
    buf.resize(len);
    size_t slash = buf.find_last_of(L"\\/");
    if (slash == std::wstring::npos) {
        return L"rustzip.exe";
    }
    return buf.substr(0, slash + 1) + L"rustzip.exe";
}

std::wstring quote_win32_arg(const std::wstring& arg) {
    std::wstring out = L"\"";
    size_t backslashes = 0;
    for (wchar_t ch : arg) {
        if (ch == L'\\') {
            backslashes++;
        } else if (ch == L'"') {
            out.append(backslashes * 2 + 1, L'\\');
            out.push_back(L'"');
            backslashes = 0;
        } else {
            out.append(backslashes, L'\\');
            backslashes = 0;
            out.push_back(ch);
        }
    }
    out.append(backslashes * 2, L'\\');
    out.push_back(L'"');
    return out;
}

bool looks_like_archive(const std::wstring& path) {
    std::wstring lower = path;
    std::transform(lower.begin(), lower.end(), lower.begin(), towlower);
    static const wchar_t* kExts[] = {
        L".zip",  L".7z",   L".rar",  L".tar",  L".gz",   L".tgz", L".xz",   L".txz",
        L".zst",  L".tzst", L".bz2",  L".tbz2", L".lz4",  L".iso", L".cab",  L".cpio",
        L".ar",   L".deb",  L".rpm",  L".lha",  L".lzh",  L".xar", L".chm",  L".wim",
        L".dmg",  L".001",
    };
    for (const wchar_t* ext : kExts) {
        std::wstring suffix(ext);
        if (lower.size() >= suffix.size() &&
            lower.compare(lower.size() - suffix.size(), suffix.size(), suffix) == 0) {
            return true;
        }
    }
    return false;
}

std::vector<std::wstring> collect_paths(IShellItemArray* items) {
    std::vector<std::wstring> paths;
    if (!items) {
        return paths;
    }
    DWORD count = 0;
    if (FAILED(items->GetCount(&count))) {
        return paths;
    }
    // Bound argument list to stay within CreateProcessW command-line limits.
    constexpr DWORD kMaxItems = 256;
    count = (std::min)(count, kMaxItems);
    for (DWORD i = 0; i < count; ++i) {
        IShellItem* item = nullptr;
        if (SUCCEEDED(items->GetItemAt(i, &item)) && item) {
            PWSTR raw = nullptr;
            if (SUCCEEDED(item->GetDisplayName(SIGDN_FILESYSPATH, &raw)) && raw) {
                paths.emplace_back(raw);
                CoTaskMemFree(raw);
            }
            item->Release();
        }
    }
    return paths;
}

HRESULT launch_rustzip(ActionKind kind, const std::vector<std::wstring>& paths) {
    if (paths.empty()) {
        return S_OK;
    }
    std::wstring exe = get_sibling_exe_path();
    std::wstring flag;
    switch (kind) {
        case ActionKind::Compress:
            flag = L"--compress";
            break;
        case ActionKind::ExtractHere:
            flag = L"--extract-here";
            break;
        case ActionKind::ExtractNamed:
            flag = L"--extract-named";
            break;
        case ActionKind::ExtractTo:
            flag = L"--extract-to";
            break;
    }
    std::wstring cmdline = quote_win32_arg(exe) + L" " + flag;
    for (const auto& p : paths) {
        std::wstring next = L" " + quote_win32_arg(p);
        if (cmdline.size() + next.size() >= 32000) {
            break;
        }
        cmdline += next;
    }
    STARTUPINFOW si{};
    si.cb = sizeof(si);
    PROCESS_INFORMATION pi{};
    std::vector<wchar_t> mutable_cmd(cmdline.begin(), cmdline.end());
    mutable_cmd.push_back(L'\0');
    if (!CreateProcessW(exe.c_str(), mutable_cmd.data(), nullptr, nullptr, FALSE, 0, nullptr,
                        nullptr, &si, &pi)) {
        return HRESULT_FROM_WIN32(GetLastError());
    }
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
    return S_OK;
}

class RustZIPSubCommand final : public IExplorerCommand {
public:
    RustZIPSubCommand(ActionKind kind, const wchar_t* title, GUID canonical)
        : refs_(1), kind_(kind), title_(title), canonical_(canonical) {
        g_moduleRefs.fetch_add(1, std::memory_order_relaxed);
    }

    ~RustZIPSubCommand() { g_moduleRefs.fetch_sub(1, std::memory_order_relaxed); }

    IFACEMETHODIMP QueryInterface(REFIID riid, void** ppv) override {
        if (!ppv) return E_POINTER;
        if (riid == IID_IUnknown || riid == IID_IExplorerCommand) {
            *ppv = static_cast<IExplorerCommand*>(this);
            AddRef();
            return S_OK;
        }
        *ppv = nullptr;
        return E_NOINTERFACE;
    }

    IFACEMETHODIMP_(ULONG) AddRef() override {
        return static_cast<ULONG>(refs_.fetch_add(1, std::memory_order_relaxed) + 1);
    }

    IFACEMETHODIMP_(ULONG) Release() override {
        long count = refs_.fetch_sub(1, std::memory_order_acq_rel) - 1;
        if (count == 0) delete this;
        return static_cast<ULONG>(count);
    }

    IFACEMETHODIMP GetTitle(IShellItemArray*, PWSTR* name) override {
        return SHStrDupW(title_, name);
    }
    IFACEMETHODIMP GetIcon(IShellItemArray*, PWSTR* icon) override {
        std::wstring spec = get_sibling_exe_path() + L",0";
        return SHStrDupW(spec.c_str(), icon);
    }
    IFACEMETHODIMP GetToolTip(IShellItemArray*, PWSTR* tip) override {
        *tip = nullptr;
        return E_NOTIMPL;
    }
    IFACEMETHODIMP GetCanonicalName(GUID* guid) override {
        *guid = canonical_;
        return S_OK;
    }
    IFACEMETHODIMP GetState(IShellItemArray* items, BOOL, EXPCMDSTATE* state) override {
        auto paths = collect_paths(items);
        if (paths.empty()) {
            *state = ECS_HIDDEN;
            return S_OK;
        }
        if (kind_ == ActionKind::Compress) {
            *state = ECS_ENABLED;
            return S_OK;
        }
        bool any_archive = std::any_of(paths.begin(), paths.end(), looks_like_archive);
        *state = any_archive ? ECS_ENABLED : ECS_HIDDEN;
        return S_OK;
    }
    IFACEMETHODIMP Invoke(IShellItemArray* items, IBindCtx*) override {
        return launch_rustzip(kind_, collect_paths(items));
    }
    IFACEMETHODIMP GetFlags(EXPCMDFLAGS* flags) override {
        *flags = ECF_DEFAULT;
        return S_OK;
    }
    IFACEMETHODIMP EnumSubCommands(IEnumExplorerCommand** enumCommands) override {
        *enumCommands = nullptr;
        return E_NOTIMPL;
    }

private:
    std::atomic<long> refs_;
    ActionKind kind_;
    const wchar_t* title_;
    GUID canonical_;
};

class RustZIPCommandEnum final : public IEnumExplorerCommand {
public:
    RustZIPCommandEnum() : refs_(1), index_(0) {
        g_moduleRefs.fetch_add(1, std::memory_order_relaxed);
        commands_.push_back(new RustZIPSubCommand(ActionKind::Compress, L"Compress with RustZIP...",
                                                  GUID_CmdCompress));
        commands_.push_back(
            new RustZIPSubCommand(ActionKind::ExtractHere, L"Extract here", GUID_CmdExtractHere));
        commands_.push_back(new RustZIPSubCommand(
            ActionKind::ExtractNamed, L"Extract to folder", GUID_CmdExtractNamed));
        commands_.push_back(
            new RustZIPSubCommand(ActionKind::ExtractTo, L"Extract to...", GUID_CmdExtractTo));
    }

    ~RustZIPCommandEnum() {
        for (auto* cmd : commands_) cmd->Release();
        g_moduleRefs.fetch_sub(1, std::memory_order_relaxed);
    }

    IFACEMETHODIMP QueryInterface(REFIID riid, void** ppv) override {
        if (!ppv) return E_POINTER;
        if (riid == IID_IUnknown || riid == IID_IEnumExplorerCommand) {
            *ppv = static_cast<IEnumExplorerCommand*>(this);
            AddRef();
            return S_OK;
        }
        *ppv = nullptr;
        return E_NOINTERFACE;
    }

    IFACEMETHODIMP_(ULONG) AddRef() override {
        return static_cast<ULONG>(refs_.fetch_add(1, std::memory_order_relaxed) + 1);
    }

    IFACEMETHODIMP_(ULONG) Release() override {
        long count = refs_.fetch_sub(1, std::memory_order_acq_rel) - 1;
        if (count == 0) delete this;
        return static_cast<ULONG>(count);
    }

    IFACEMETHODIMP Next(ULONG celt, IExplorerCommand** pUICommand, ULONG* pceltFetched) override {
        ULONG fetched = 0;
        while (fetched < celt && index_ < commands_.size()) {
            pUICommand[fetched] = commands_[index_];
            pUICommand[fetched]->AddRef();
            fetched++;
            index_++;
        }
        if (pceltFetched) *pceltFetched = fetched;
        return fetched == celt ? S_OK : S_FALSE;
    }

    IFACEMETHODIMP Skip(ULONG celt) override {
        index_ = (std::min)(commands_.size(), index_ + static_cast<size_t>(celt));
        return index_ < commands_.size() ? S_OK : S_FALSE;
    }

    IFACEMETHODIMP Reset() override {
        index_ = 0;
        return S_OK;
    }

    IFACEMETHODIMP Clone(IEnumExplorerCommand** ppenum) override {
        *ppenum = new RustZIPCommandEnum();
        return S_OK;
    }

private:
    std::atomic<long> refs_;
    std::vector<IExplorerCommand*> commands_;
    size_t index_;
};

class RustZIPRootCommand final : public IExplorerCommand {
public:
    RustZIPRootCommand() : refs_(1) { g_moduleRefs.fetch_add(1, std::memory_order_relaxed); }
    ~RustZIPRootCommand() { g_moduleRefs.fetch_sub(1, std::memory_order_relaxed); }

    IFACEMETHODIMP QueryInterface(REFIID riid, void** ppv) override {
        if (!ppv) return E_POINTER;
        if (riid == IID_IUnknown || riid == IID_IExplorerCommand) {
            *ppv = static_cast<IExplorerCommand*>(this);
            AddRef();
            return S_OK;
        }
        *ppv = nullptr;
        return E_NOINTERFACE;
    }

    IFACEMETHODIMP_(ULONG) AddRef() override {
        return static_cast<ULONG>(refs_.fetch_add(1, std::memory_order_relaxed) + 1);
    }

    IFACEMETHODIMP_(ULONG) Release() override {
        long count = refs_.fetch_sub(1, std::memory_order_acq_rel) - 1;
        if (count == 0) delete this;
        return static_cast<ULONG>(count);
    }

    IFACEMETHODIMP GetTitle(IShellItemArray*, PWSTR* name) override {
        return SHStrDupW(L"RustZIP", name);
    }
    IFACEMETHODIMP GetIcon(IShellItemArray*, PWSTR* icon) override {
        std::wstring spec = get_sibling_exe_path() + L",0";
        return SHStrDupW(spec.c_str(), icon);
    }
    IFACEMETHODIMP GetToolTip(IShellItemArray*, PWSTR* tip) override {
        *tip = nullptr;
        return E_NOTIMPL;
    }
    IFACEMETHODIMP GetCanonicalName(GUID* guid) override {
        *guid = CLSID_RustZIPRootCommand;
        return S_OK;
    }
    IFACEMETHODIMP GetState(IShellItemArray* items, BOOL, EXPCMDSTATE* state) override {
        *state = collect_paths(items).empty() ? ECS_HIDDEN : ECS_ENABLED;
        return S_OK;
    }
    IFACEMETHODIMP Invoke(IShellItemArray*, IBindCtx*) override { return S_OK; }
    IFACEMETHODIMP GetFlags(EXPCMDFLAGS* flags) override {
        *flags = ECF_HASSUBCOMMANDS;
        return S_OK;
    }
    IFACEMETHODIMP EnumSubCommands(IEnumExplorerCommand** enumCommands) override {
        *enumCommands = new RustZIPCommandEnum();
        return S_OK;
    }

private:
    std::atomic<long> refs_;
};

class RustZIPClassFactory final : public IClassFactory {
public:
    RustZIPClassFactory() : refs_(1) { g_moduleRefs.fetch_add(1, std::memory_order_relaxed); }
    ~RustZIPClassFactory() { g_moduleRefs.fetch_sub(1, std::memory_order_relaxed); }

    IFACEMETHODIMP QueryInterface(REFIID riid, void** ppv) override {
        if (!ppv) return E_POINTER;
        if (riid == IID_IUnknown || riid == IID_IClassFactory) {
            *ppv = static_cast<IClassFactory*>(this);
            AddRef();
            return S_OK;
        }
        *ppv = nullptr;
        return E_NOINTERFACE;
    }

    IFACEMETHODIMP_(ULONG) AddRef() override {
        return static_cast<ULONG>(refs_.fetch_add(1, std::memory_order_relaxed) + 1);
    }

    IFACEMETHODIMP_(ULONG) Release() override {
        long count = refs_.fetch_sub(1, std::memory_order_acq_rel) - 1;
        if (count == 0) delete this;
        return static_cast<ULONG>(count);
    }

    IFACEMETHODIMP CreateInstance(IUnknown* outer, REFIID riid, void** ppv) override {
        if (outer) return CLASS_E_NOAGGREGATION;
        auto* cmd = new RustZIPRootCommand();
        HRESULT hr = cmd->QueryInterface(riid, ppv);
        cmd->Release();
        return hr;
    }

    IFACEMETHODIMP LockServer(BOOL lock) override {
        if (lock) {
            g_moduleRefs.fetch_add(1, std::memory_order_relaxed);
        } else {
            g_moduleRefs.fetch_sub(1, std::memory_order_relaxed);
        }
        return S_OK;
    }

private:
    std::atomic<long> refs_;
};

}  // namespace

BOOL APIENTRY DllMain(HMODULE module, DWORD reason, LPVOID) {
    if (reason == DLL_PROCESS_ATTACH) {
        g_moduleHandle = module;
        DisableThreadLibraryCalls(module);
    }
    return TRUE;
}

extern "C" __declspec(dllexport) HRESULT STDAPICALLTYPE
DllGetClassObject(REFCLSID rclsid, REFIID riid, void** ppv) {
    if (rclsid != CLSID_RustZIPRootCommand) {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    auto* factory = new RustZIPClassFactory();
    HRESULT hr = factory->QueryInterface(riid, ppv);
    factory->Release();
    return hr;
}

extern "C" __declspec(dllexport) HRESULT STDAPICALLTYPE DllCanUnloadNow() {
    return g_moduleRefs.load(std::memory_order_acquire) == 0 ? S_OK : S_FALSE;
}
