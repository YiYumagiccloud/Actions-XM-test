#include <windows.h>

#include <array>
#include <atomic>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <mutex>
#include <string>
#include <vector>

namespace
{
    std::atomic_bool g_started{ false };
    HMODULE g_hModule = nullptr;
    HANDLE g_logFile = INVALID_HANDLE_VALUE;
    std::mutex g_logMutex;

    // 16 字节完整指令边界（从 AOB 命中 +3 处开始）：
    //   cmovns ecx,eax (3) + comiss xmm0,[rbx+0x2470] (7) + mov [rbx+0x2374],ecx (6)
    // 用 16 字节绝对跳转 jmp [rip+0]; <addr> 覆盖，彻底摆脱 ±2GB 代码洞穴限制。
    constexpr size_t kPatchOffset = 3;
    constexpr size_t kPatchLength = 16;
    constexpr size_t kCaveSize = 0x1000;

    // 主 hook 特征码（20 字节）：
    //   xorps xmm0,xmm0 | cmovns ecx,eax | comiss xmm0,[rbx+0x2470] | mov [rbx+0x2374],ecx | jb
    // 覆盖 AOB 命中 +3 起的 16 字节；末字节 0x72 = jb 仅作校验，不被覆盖。
    constexpr std::array<int, 20> kPattern = { {
        0x0F, 0x57, 0xC0,
        0x0F, 0x49, 0xC8,
        0x0F, 0x2F, 0x83, 0x70, 0x24, 0x00, 0x00,
        0x89, 0x8B, 0x74, 0x23, 0x00, 0x00,
        0x72
    } };

    // 取消一解二解重置电锯时间：偏移 +6 处为 mov [rbx+0x2470],eax（6 字节 NOP）
    // 新版 19 字节：在原 12 字节后锚定 mov rsi,[rsp+0x30]
    constexpr std::array<int, 19> kResetTimePattern = { {
        0x8B, 0x86, 0x20, 0x0E, 0x00, 0x00,
        0x89, 0x83, 0x70, 0x24, 0x00, 0x00,
        0x48, 0x8B, 0x74, 0x24, 0x30
    } };

    // 兼容旧版/其他变体的 12 字节回退特征码
    constexpr std::array<int, 12> kResetTimePatternFallback = { {
        0x8B, 0x86, 0x20, 0x0E, 0x00, 0x00,
        0x89, 0x83, 0x70, 0x24, 0x00, 0x00
    } };

    // 临时提升页保护，析构时无条件恢复（避免失败分支漏还原）
    class ScopedProtect
    {
    public:
        ScopedProtect(void* address, size_t size, DWORD protect = PAGE_EXECUTE_READWRITE)
            : m_address(address), m_size(size),
              m_ok(VirtualProtect(address, size, protect, &m_oldProtect) != FALSE)
        {
        }

        ~ScopedProtect()
        {
            if (m_ok)
            {
                DWORD ignored = 0;
                VirtualProtect(m_address, m_size, m_oldProtect, &ignored);
            }
        }

        bool ok() const { return m_ok; }
        ScopedProtect(const ScopedProtect&) = delete;
        ScopedProtect& operator=(const ScopedProtect&) = delete;

    private:
        void* m_address;
        size_t m_size;
        DWORD m_oldProtect = 0;
        bool m_ok = false;
    };

    // 初始化日志文件路径：无条件拼到 DLL 所在目录，避免无分隔符时截断 DLL 自身
    void InitLogFile()
    {
        wchar_t path[MAX_PATH] = {};
        GetModuleFileNameW(g_hModule, path, MAX_PATH);
        std::wstring logPath(path);

        const size_t pos = logPath.find_last_of(L"\\/");
        logPath = (pos != std::wstring::npos ? logPath.substr(0, pos + 1) : std::wstring()) + L"ChainsawPhial.log";

        g_logFile = CreateFileW(
            logPath.c_str(),
            GENERIC_WRITE,
            FILE_SHARE_READ,
            nullptr,
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            nullptr);
    }

    // 写入日志文件（UTF-8）
    void Log(const wchar_t* message)
    {
        if (!message || g_logFile == INVALID_HANDLE_VALUE)
            return;

        SYSTEMTIME now{};
        GetLocalTime(&now);

        wchar_t line[768]{};
        const int length = swprintf_s(
            line,
            sizeof(line) / sizeof(line[0]),
            L"[ %02u:%02u:%02u ] %s",
            static_cast<unsigned>(now.wHour),
            static_cast<unsigned>(now.wMinute),
            static_cast<unsigned>(now.wSecond),
            message);

        if (length <= 0)
            return;

        const int utf8Length = WideCharToMultiByte(CP_UTF8, 0, line, length, nullptr, 0, nullptr, nullptr);
        if (utf8Length <= 0)
            return;

        std::vector<char> utf8Line(static_cast<size_t>(utf8Length));
        WideCharToMultiByte(CP_UTF8, 0, line, length, utf8Line.data(), utf8Length, nullptr, nullptr);

        std::lock_guard<std::mutex> lock(g_logMutex);
        if (g_logFile == INVALID_HANDLE_VALUE)
            return;
        DWORD written = 0;
        WriteFile(g_logFile, utf8Line.data(), static_cast<DWORD>(utf8Line.size()), &written, nullptr);
    }

    void LogException(DWORD code)
    {
        wchar_t msg[128];
        swprintf_s(msg, L"[Chainsaw Phial] SEH exception 0x%08X, retrying...\r\n", code);
        Log(msg);
    }

    // 在指定模块 .text 段扫描特征码；-1 为通配。返回首个命中地址，0 表示未找到。
    // outMatches 可选：返回总命中数，便于发现特征码不唯一。
    uintptr_t ScanPattern(
        const int* pattern,
        size_t patternLen,
        HMODULE module = nullptr,
        size_t* outMatches = nullptr)
    {
        if (outMatches)
            *outMatches = 0;
        if (!pattern || patternLen == 0)
            return 0;

        // 主模块比写死进程名更抗加载器差异
        if (!module)
            module = GetModuleHandleW(nullptr);
        if (!module)
            return 0;

        const uintptr_t moduleBase = reinterpret_cast<uintptr_t>(module);
        const auto* dosHeader = reinterpret_cast<const IMAGE_DOS_HEADER*>(moduleBase);
        if (dosHeader->e_magic != IMAGE_DOS_SIGNATURE || dosHeader->e_lfanew <= 0)
            return 0;

        const auto* ntHeaders = reinterpret_cast<const IMAGE_NT_HEADERS*>(
            moduleBase + static_cast<uintptr_t>(dosHeader->e_lfanew));
        if (ntHeaders->Signature != IMAGE_NT_SIGNATURE)
            return 0;

        const auto* sections = IMAGE_FIRST_SECTION(ntHeaders);
        uintptr_t firstHit = 0;
        size_t matches = 0;

        for (WORD i = 0; i < ntHeaders->FileHeader.NumberOfSections; ++i)
        {
            const auto& section = sections[i];
            if (std::memcmp(section.Name, ".text", 5) != 0)
                continue;

            const size_t textSize = static_cast<size_t>(section.Misc.VirtualSize);
            if (textSize < patternLen)
                continue;

            const uint8_t* text = reinterpret_cast<const uint8_t*>(moduleBase + section.VirtualAddress);
            const uint8_t* textEnd = text + textSize - patternLen + 1;
            const uint8_t firstByte = static_cast<uint8_t>(pattern[0]);

            for (const uint8_t* q = text; q < textEnd; )
            {
                q = static_cast<const uint8_t*>(std::memchr(q, firstByte, static_cast<size_t>(textEnd - q)));
                if (!q)
                    break;

                bool found = true;
                for (size_t j = 1; j < patternLen; ++j)
                {
                    if (pattern[j] != -1 && q[j] != static_cast<uint8_t>(pattern[j]))
                    {
                        found = false;
                        break;
                    }
                }

                if (found)
                {
                    ++matches;
                    if (!firstHit)
                        firstHit = reinterpret_cast<uintptr_t>(q);
                }
                ++q;
            }
            break;
        }

        if (outMatches)
            *outMatches = matches;
        return firstHit;
    }

    // 在 target 处写入 x64 绝对跳转：jmp qword ptr [rip+0]; <8 字节 dest 地址>，补齐至 16 字节
    bool WriteAbsJmp(uintptr_t target, uintptr_t dest)
    {
        uint8_t patch[kPatchLength] = {
            0xFF, 0x25, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x90, 0x90
        };

        const uint64_t destAddr = static_cast<uint64_t>(dest);
        std::memcpy(&patch[6], &destAddr, sizeof(destAddr));

        uint8_t backup[kPatchLength];
        std::memcpy(backup, reinterpret_cast<const void*>(target), sizeof(backup));

        {
            ScopedProtect prot(reinterpret_cast<void*>(target), sizeof(patch));
            if (!prot.ok())
            {
                Log(L"[Chainsaw Phial] VirtualProtect failed at hook target.\r\n");
                return false;
            }
            std::memcpy(reinterpret_cast<void*>(target), patch, sizeof(patch));
        }

        // 写回校验：不一致则回滚原字节
        if (std::memcmp(reinterpret_cast<const void*>(target), patch, sizeof(patch)) != 0)
        {
            ScopedProtect prot(reinterpret_cast<void*>(target), sizeof(patch));
            if (prot.ok())
                std::memcpy(reinterpret_cast<void*>(target), backup, sizeof(backup));
            Log(L"[Chainsaw Phial] Patch verification failed, rolled back.\r\n");
            return false;
        }

        FlushInstructionCache(GetCurrentProcess(), reinterpret_cast<LPCVOID>(target), sizeof(patch));
        return true;
    }

    bool SetupHook()
    {
        size_t matches = 0;
        const uintptr_t hitAddr = ScanPattern(kPattern.data(), kPattern.size(), nullptr, &matches);
        if (!hitAddr)
        {
            Log(L"[Chainsaw Phial] AOB1 not found.\r\n");
            return false;
        }
        const uintptr_t scanAddr = hitAddr + kPatchOffset;
        if (matches > 1)
        {
            wchar_t msg[128];
            swprintf_s(msg, L"[Chainsaw Phial] Warning: AOB1 matched %zu times, using first.\r\n", matches);
            Log(msg);
        }

        // 任意地址均可，无需寻找 ±2GB 内的代码洞穴
        void* cave = VirtualAlloc(nullptr, kCaveSize, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE);
        if (!cave)
        {
            Log(L"[Chainsaw Phial] VirtualAlloc for cave failed.\r\n");
            return false;
        }

        // 逐字节保留原有 cave 语义，末尾 8 字节填 returnAddr (= scanAddr + 16，即 jb)
        uint8_t code[] = {
            0x0F, 0x49, 0xC8,                       // cmovns ecx,eax           （重放原指令）
            0x0F, 0x2F, 0x83, 0x70, 0x24, 0x00, 0x00, // comiss xmm0,[rbx+0x2470] （重放原指令，EFLAGS）
            0xF3, 0x0F, 0x10, 0x8B, 0x70, 0x24, 0x00, 0x00, // movss xmm1,[rbx+0x2470]
            0x0F, 0x57, 0xD2,                       // xorps xmm2,xmm2
            0x0F, 0x2F, 0xCA,                       // comiss xmm1,xmm2
            0x77, 0x06,                             // ja +6（[rbx+0x2470] > 0 则跳过写入）
            0x89, 0x8B, 0x74, 0x23, 0x00, 0x00,     // mov [rbx+0x2374],ecx
            0x0F, 0x57, 0xC0,                       // xorps xmm0,xmm0          （恢复 EFLAGS 给返回后的 jb）
            0x0F, 0x2F, 0x83, 0x70, 0x24, 0x00, 0x00, // comiss xmm0,[rbx+0x2470]
            0xFF, 0x25, 0x00, 0x00, 0x00, 0x00,     // jmp qword ptr [rip+0]
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00 // returnAddr
        };
        static_assert(sizeof(code) == 56, "Unexpected cave code size");

        const uint64_t returnAddr = static_cast<uint64_t>(scanAddr + kPatchLength);
        std::memcpy(&code[sizeof(code) - 8], &returnAddr, sizeof(returnAddr));

        std::memcpy(cave, code, sizeof(code));
        FlushInstructionCache(GetCurrentProcess(), cave, sizeof(code));

        if (!WriteAbsJmp(scanAddr, reinterpret_cast<uintptr_t>(cave)))
        {
            VirtualFree(cave, 0, MEM_RELEASE);
            return false;
        }

        wchar_t msg[256];
        swprintf_s(msg,
            L"[Chainsaw Phial] 16-byte abs jmp at %p -> cave %p, return %p\r\n",
            reinterpret_cast<void*>(scanAddr), cave, reinterpret_cast<void*>(scanAddr + kPatchLength));
        Log(msg);
        return true;
    }

    // 取消一解二解重置电锯时间（NOP 6 字节 mov [rbx+0x2470],eax）
    bool SetupResetTimePatch()
    {
        uintptr_t baseAddr = ScanPattern(kResetTimePattern.data(), kResetTimePattern.size());
        size_t patchOffset = 6;

        if (!baseAddr)
        {
            baseAddr = ScanPattern(kResetTimePatternFallback.data(), kResetTimePatternFallback.size());
            patchOffset = 6;
        }
        if (!baseAddr)
        {
            Log(L"[Chainsaw Phial] AOB2 not found (both variants).\r\n");
            return false;
        }

        const uintptr_t target = baseAddr + patchOffset;
        {
            ScopedProtect prot(reinterpret_cast<void*>(target), 6);
            if (!prot.ok())
            {
                Log(L"[Chainsaw Phial] VirtualProtect failed at reset timer.\r\n");
                return false;
            }
            constexpr uint8_t nops[6] = { 0x90, 0x90, 0x90, 0x90, 0x90, 0x90 };
            std::memcpy(reinterpret_cast<void*>(target), nops, sizeof(nops));
        }

        FlushInstructionCache(GetCurrentProcess(), reinterpret_cast<LPCVOID>(target), 6);

        wchar_t msg[128];
        swprintf_s(msg, L"[Chainsaw Phial] Reset timer patched at: %p\r\n", reinterpret_cast<void*>(target));
        Log(msg);
        return true;
    }

    // SEH 必须放在不含任何需要展开的 C++ 对象的独立函数里，否则 MSVC 报 C2712。
    // 本函数只操作 bool 引用，不声明 std::string / std::lock_guard / RAII 对象。
    // 严格门控：AOB1 主 hook 成功后才允许安装 AOB2，避免只打一半补丁导致行为异常。
    void TryInstallPatches(bool& hookDone, bool& resetDone)
    {
        __try
        {
            if (!hookDone)
                hookDone = SetupHook();

            if (hookDone && !resetDone)
                resetDone = SetupResetTimePatch();
        }
        __except (EXCEPTION_EXECUTE_HANDLER)
        {
            LogException(GetExceptionCode());
        }
    }

    void ThreadLoop()
    {
        InitLogFile();

        Log(L"[Chainsaw Phial] DLL loaded; worker thread started.\r\n");
        Log(L"[Chainsaw Phial] Scanning for AOB and installing patches...\r\n");

        constexpr DWORD kTotalWaitMs = 60000;
        constexpr DWORD kStepMs = 500;

        bool hookDone = false;
        bool resetDone = false;

        // 两处补丁串行门控：AOB1 未成功前绝不修改 AOB2；AOB1 成功后重试 AOB2 直到成功或超时
        for (DWORD waited = 0; waited < kTotalWaitMs && !(hookDone && resetDone); waited += kStepMs)
        {
            TryInstallPatches(hookDone, resetDone);

            if (hookDone && resetDone)
                break;

            Sleep(kStepMs);
        }

        if (hookDone && resetDone)
            Log(L"[Chainsaw Phial] All patches applied successfully.\r\n");
        else if (!hookDone)
            Log(L"[Chainsaw Phial] AOB1 failed; AOB2 skipped, no patches applied.\r\n");
        else
            Log(L"[Chainsaw Phial] AOB1 applied but AOB2 failed.\r\n");

        // 在工作线程内关闭日志，避免 DllMain DETACH 与 WriteFile 竞态
        if (g_logFile != INVALID_HANDLE_VALUE)
        {
            std::lock_guard<std::mutex> lock(g_logMutex);
            CloseHandle(g_logFile);
            g_logFile = INVALID_HANDLE_VALUE;
        }

        g_started.store(false, std::memory_order_release);
    }
} // namespace

__declspec(dllexport) bool Load()
{
    bool expected = false;
    if (!g_started.compare_exchange_strong(
            expected,
            true,
            std::memory_order_acq_rel))
    {
        return true;
    }

    HANDLE thread = CreateThread(
        nullptr,
        0,
        [](LPVOID) -> DWORD
        {
            ThreadLoop();
            return 0;
        },
        nullptr,
        0,
        nullptr);

    if (!thread)
    {
        g_started.store(false, std::memory_order_release);
        return false;
    }

    CloseHandle(thread);
    return true;
}

BOOL APIENTRY DllMain(
    HMODULE hModule,
    DWORD reason,
    LPVOID)
{
    if (reason == DLL_PROCESS_ATTACH)
    {
        g_hModule = hModule;
        DisableThreadLibraryCalls(hModule);
        Load();
    }
    // 日志句柄由工作线程自行关闭，DETACH 不触碰，避免 loader lock 下的竞态
    return TRUE;
}
