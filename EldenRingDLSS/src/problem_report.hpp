// The zip a player can attach to a bug report (ini ProblemReport, overlay "Problem report"): report.txt with versions, state and
// settings, the log lines that matter, and the last seconds of light_watch.hpp. This file holds what does not need the
// game: taking personal names out of text, picking log lines, facts about the PC, and writing the zip.
// SPDX-License-Identifier: MIT

#pragma once

#include <windows.h>

#include <dxgi1_4.h>
#include <psapi.h>
#include <wrl/client.h>

#include <algorithm>
#include <filesystem>
#include <fstream>
#include <set>
#include <sstream>
#include <string>
#include <string_view>
#include <vector>

#include <miniz.h>

namespace erdlss::report {

inline std::string Utf8(std::wstring_view text) {
  if (text.empty()) return {};
  const int size = WideCharToMultiByte(CP_UTF8, 0, text.data(), static_cast<int>(text.size()), nullptr, 0, nullptr, nullptr);
  std::string out(static_cast<size_t>(size), '\0');
  WideCharToMultiByte(CP_UTF8, 0, text.data(), static_cast<int>(text.size()), out.data(), size, nullptr, nullptr);
  return out;
}

inline std::wstring Wide(std::string_view text) {
  if (text.empty()) return {};
  const int size = MultiByteToWideChar(CP_UTF8, 0, text.data(), static_cast<int>(text.size()), nullptr, 0);
  std::wstring out(static_cast<size_t>(size), L'\0');
  MultiByteToWideChar(CP_UTF8, 0, text.data(), static_cast<int>(text.size()), out.data(), size);
  return out;
}

// The game's own graphics settings, from its settings file: every value but the resolutions.
inline std::string GameSettings(const std::filesystem::path& file) {
  std::ifstream in(file, std::ios::binary);
  std::string text;
  for (char c = 0; in.get(c);)
    if (c > 0) text += c;  // UTF-16, but the settings are plain ASCII
  std::string out;
  for (size_t close = 0; (close = text.find("</", close)) != std::string::npos; close += 2) {
    const size_t end = text.find('>', close), open = text.rfind('>', close);
    if (end == std::string::npos || open == std::string::npos) break;
    const std::string name = text.substr(close + 2, end - close - 2);
    if (name == "config" || name.rfind("Resolution", 0) == 0) continue;
    out += (out.empty() ? "" : ", ") + name + " " + text.substr(open + 1, close - open - 1);
  }
  return out.empty() ? "not found" : out;
}

inline std::filesystem::path GameSettingsFile() {
  wchar_t folder[MAX_PATH] = {};
  const DWORD size = GetEnvironmentVariableW(L"APPDATA", folder, MAX_PATH);
  return std::filesystem::path(size < MAX_PATH ? folder : L"") / L"EldenRing" / L"GraphicsConfig.xml";
}

// Text that must not leave the PC, and what stands in its place.
struct Secret {
  std::wstring text, instead;
  bool whole_word = false;  // a user name can be a short everyday word
};

inline std::vector<Secret> Secrets() {
  std::vector<Secret> secrets;
  const auto add = [&](const wchar_t* variable, const wchar_t* instead, bool whole_word) {
    wchar_t value[MAX_PATH] = {};
    const DWORD size = GetEnvironmentVariableW(variable, value, MAX_PATH);
    if (size >= 2 && size < MAX_PATH) secrets.push_back({value, instead, whole_word});
  };
  add(L"USERPROFILE", L"<user folder>", false);  // before the user name, which it contains
  add(L"USERNAME", L"<user>", true);
  add(L"COMPUTERNAME", L"<computer>", true);
  return secrets;
}

// Replaces the secrets, whatever their case and whichever way the slashes lean, and the name in any other C:\Users\<name>.
inline std::string Scrub(const std::string& utf8, const std::vector<Secret>& secrets) {
  std::wstring text = Wide(utf8);
  // Windows' own rules: towlower leaves accented letters alone in the C locale.
  const auto lower = [](wchar_t c) {
    return c == L'/' ? L'\\' : static_cast<wchar_t>(reinterpret_cast<uintptr_t>(CharLowerW(reinterpret_cast<LPWSTR>(static_cast<uintptr_t>(c)))));
  };
  const auto same = [&](wchar_t a, wchar_t b) { return lower(a) == lower(b); };
  const auto word = [](wchar_t c) { return IsCharAlphaNumericW(c) || c == L'_'; };
  for (const Secret& s : secrets) {
    if (s.text.empty()) continue;
    size_t from = 0;
    while (from < text.size()) {
      const auto it = std::search(text.begin() + static_cast<ptrdiff_t>(from), text.end(), s.text.begin(), s.text.end(), same);
      if (it == text.end()) break;
      const size_t at = static_cast<size_t>(it - text.begin()), end = at + s.text.size();
      if (s.whole_word && ((at > 0 && word(text[at - 1])) || (end < text.size() && word(text[end])))) {
        from = at + 1;
        continue;
      }
      text.replace(at, s.text.size(), s.instead);
      from = at + s.instead.size();
    }
  }
  const std::wstring_view users = L":\\users\\", hidden = L"<user>";
  for (size_t from = 0; from < text.size();) {
    const auto it = std::search(text.begin() + static_cast<ptrdiff_t>(from), text.end(), users.begin(), users.end(), same);
    if (it == text.end()) break;
    const size_t name = static_cast<size_t>(it - text.begin()) + users.size();
    const size_t end = (std::min)(text.find_first_of(L"\\/\"'\r\n", name), text.size());
    text.replace(name, end - name, hidden);
    from = name + hidden.size();
  }
  return Utf8(text);
}

// The lines of a ReShade log that help: ours, NVIDIA's, add-ons, the start, warnings and errors. Of many, the first and the last.
inline std::string PickLog(std::istream& log, size_t first = 400, size_t last = 800) {
  std::vector<std::string> kept;
  std::string line;
  while (std::getline(log, line)) {
    if (!line.empty() && line.back() == '\r') line.pop_back();
    for (const char* part : {"[ERDLSS]", "NGX", "Streamline", "| ERROR |", "| WARN", "add-on", "Initializing crosire",
                             "swap chain", "DXGI_"})
      if (line.find(part) != std::string::npos) {
        kept.push_back(line);
        break;
      }
  }
  std::string out;
  for (size_t i = 0; i < kept.size(); ++i) {
    if (kept.size() > first + last && i == first) {
      const size_t skipped = kept.size() - first - last;
      out += "... " + std::to_string(skipped) + " lines left out ...\n";
      i += skipped;
    }
    out += kept[i] + "\n";
  }
  return out;
}

inline std::filesystem::path ModulePath(HMODULE module) {
  wchar_t path[2048] = {};
  const DWORD size = GetModuleFileNameW(module, path, static_cast<DWORD>(std::size(path)));
  return size == 0 || size >= std::size(path) ? std::filesystem::path() : std::filesystem::path(path);
}

inline std::string FileVersion(const std::filesystem::path& path) {
  DWORD unused = 0;
  const DWORD size = GetFileVersionInfoSizeW(path.c_str(), &unused);
  std::vector<uint8_t> data(size);
  VS_FIXEDFILEINFO* info = nullptr;
  UINT length = 0;
  if (size == 0 || !GetFileVersionInfoW(path.c_str(), 0, size, data.data()) ||
      !VerQueryValueW(data.data(), L"\\", reinterpret_cast<void**>(&info), &length) || info == nullptr)
    return "unknown";
  std::ostringstream out;
  out << HIWORD(info->dwFileVersionMS) << '.' << LOWORD(info->dwFileVersionMS) << '.' << HIWORD(info->dwFileVersionLS) << '.'
      << LOWORD(info->dwFileVersionLS);
  return out.str();
}

// Windows, memory and the game's graphics card.
inline std::string System(LUID adapter_luid) {
  std::ostringstream out;
  using RtlGetVersionFn = LONG(WINAPI*)(OSVERSIONINFOW*);
  OSVERSIONINFOW os = {sizeof(os)};
  if (const HMODULE ntdll = GetModuleHandleW(L"ntdll.dll")) {
    if (const auto get = reinterpret_cast<RtlGetVersionFn>(GetProcAddress(ntdll, "RtlGetVersion"))) get(&os);
    out << "Windows: " << os.dwMajorVersion << '.' << os.dwMinorVersion << '.' << os.dwBuildNumber
        << (GetProcAddress(ntdll, "wine_get_version") != nullptr ? " (Wine or Proton)" : "") << "\n";
  }
  MEMORYSTATUSEX memory = {sizeof(memory)};
  if (GlobalMemoryStatusEx(&memory))
    out << "Memory: " << (memory.ullAvailPhys >> 20) << " MB free of " << (memory.ullTotalPhys >> 20) << " MB\n";
  Microsoft::WRL::ComPtr<IDXGIFactory4> factory;
  Microsoft::WRL::ComPtr<IDXGIAdapter3> adapter;
  if (SUCCEEDED(CreateDXGIFactory1(IID_PPV_ARGS(&factory))) &&
      SUCCEEDED(factory->EnumAdapterByLuid(adapter_luid, IID_PPV_ARGS(&adapter)))) {
    DXGI_ADAPTER_DESC desc = {};
    LARGE_INTEGER driver = {};
    DXGI_QUERY_VIDEO_MEMORY_INFO video = {};
    adapter->GetDesc(&desc);
    out << "Graphics card: " << Utf8(desc.Description);
    if (SUCCEEDED(adapter->CheckInterfaceSupport(__uuidof(IDXGIDevice), &driver)))
      out << ", driver " << HIWORD(driver.HighPart) << '.' << LOWORD(driver.HighPart) << '.' << HIWORD(driver.LowPart) << '.'
          << LOWORD(driver.LowPart);
    if (SUCCEEDED(adapter->QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &video)))
      out << ", video memory " << (video.CurrentUsage >> 20) << " MB used of a budget of " << (video.Budget >> 20) << " MB";
    out << "\n";
  }
  return out.str();
}

// File names (no folders) of the loaded DLLs that are not part of Windows: other mods, overlays and capture tools.
inline std::string LoadedFiles() {
  wchar_t windows[MAX_PATH] = {};
  GetWindowsDirectoryW(windows, MAX_PATH);
  const size_t length = std::wcslen(windows);
  std::vector<HMODULE> modules(1024);
  DWORD needed = 0;
  if (!EnumProcessModules(GetCurrentProcess(), modules.data(), static_cast<DWORD>(modules.size() * sizeof(HMODULE)), &needed))
    return {};
  modules.resize((std::min)(modules.size(), static_cast<size_t>(needed / sizeof(HMODULE))));
  std::set<std::string> names;
  for (const HMODULE module : modules) {
    const std::filesystem::path path = ModulePath(module);
    if (!path.empty() && _wcsnicmp(path.c_str(), windows, length) != 0) names.insert(Utf8(path.filename().wstring()));
  }
  std::string out;
  for (const std::string& name : names) out += (out.empty() ? "" : ", ") + name;
  return out;
}

struct Entry {
  std::string name;
  std::vector<uint8_t> data;
};

// Writes the zip under another name first, so a half-written report never looks finished.
inline bool WriteZip(const std::filesystem::path& path, const std::vector<Entry>& entries) {
  mz_zip_archive zip = {};
  if (!mz_zip_writer_init_heap(&zip, 0, 0)) return false;
  bool ok = true;
  for (const Entry& e : entries)
    ok = ok && mz_zip_writer_add_mem(&zip, e.name.c_str(), e.data.data(), e.data.size(), MZ_DEFAULT_LEVEL);
  void* data = nullptr;
  size_t size = 0;
  ok = ok && mz_zip_writer_finalize_heap_archive(&zip, &data, &size);
  if (ok) {
    std::error_code ec;
    std::filesystem::create_directories(path.parent_path(), ec);
    std::filesystem::path part = path;
    part += L".part";
    std::ofstream out(part, std::ios::binary | std::ios::trunc);
    out.write(static_cast<const char*>(data), static_cast<std::streamsize>(size));
    out.close();
    ok = !out.fail();
    if (ok) std::filesystem::rename(part, path, ec);
    ok = ok && !ec;
    if (!ok) std::filesystem::remove(part, ec);
  }
  mz_free(data);
  mz_zip_writer_end(&zip);
  return ok;
}

}  // namespace erdlss::report
