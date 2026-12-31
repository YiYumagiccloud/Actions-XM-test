// Stracker's Loader (Rust) —— MSVC ABI 兼容层
//
// 原版 loader.h 中 LOG 的定义为：
//   namespace loader {
//     enum LogLevel { DEBUG = 0, INFO = 1, WARN = 2, ERR = 3 };
//     class __declspec(dllexport) LOG {
//       std::stringstream stream;   // MSVC x64 下 sizeof == 0xF8
//       LogLevel logLevel;          // 偏移 +0xF8
//       ...
//     };
//   }
//
// 插件通过 loader.lib 链接到构造函数 ??0LOG@loader@@QEAA@W4LogLevel@1@@Z
// 与析构函数 ??1LOG@loader@@QEAA@XZ，并在 operator<< 中直接访问 stream
// 成员（MSVC 内联模板）。因此必须由 MSVC 自身构造真实的 std::stringstream，
// 否则插件执行 LOG(INFO) << "..." 会访问非法虚表/流缓冲而崩溃。
//
// 本文件仅实现这 2 个 ABI 符号，日志格式化/输出仍由 Rust 侧负责。

#include <sstream>
#include <string>

extern "C" void loader_rust_log(int level, const char* message);

namespace loader {

enum LogLevel {
    DEBUG = 0,
    INFO = 1,
    WARN = 2,
    ERR = 3
};

class __declspec(dllexport) LOG {
private:
    std::stringstream stream;
    LogLevel logLevel;
    LOG(const LOG&) = delete;
    LOG& operator=(const LOG&) = delete;

public:
    LOG(LogLevel level);
    ~LOG();
};

LOG::LOG(LogLevel level) : stream(), logLevel(level) {}

LOG::~LOG() {
    const std::string text = stream.str();
    if (!text.empty()) {
        loader_rust_log(static_cast<int>(logLevel), text.c_str());
    }
}

} // namespace loader
