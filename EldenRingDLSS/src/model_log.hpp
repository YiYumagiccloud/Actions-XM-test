// SPDX-License-Identifier: MIT
// The NGX hint is a request. Show what the library reports during feature creation where
// available. These log messages are optional diagnostics and may change between releases.
#pragma once

#include <atomic>
#include <string>
#include <string_view>

namespace dlss_models {

inline std::string_view ModeToken(std::string_view name) {
  if (name == "DLAA") return "(DLAA)";
  if (name == "Quality") return "(Quality)";
  if (name == "Balanced") return "(Balanced)";
  if (name == "Performance") return "(Perf)";
  if (name == "Ultra Performance") return "(UltraPerf)";
  if (name == "Ultra Quality") return "(UltraQuality)";
  return {};
}

inline int ReadModel(std::string_view line, bool rr, std::string_view token) {
  if (token.empty() || line.find(token) == line.npos) return 0;
  // SR creation can also emit RR diagnostics for each mode.
  if (line.find(rr ? "NgxRayReconstruction::" : "NgxDltss::") == line.npos) return 0;
  const size_t at = line.rfind("Preset");
  if (at == line.npos) return 0;
  const auto suffix = line.substr(at + 6);
  if (suffix.size() < 2 || (suffix[0] != ' ' && suffix[0] != '_')) return 0;
  if (suffix.size() > 2 && suffix.find_first_not_of(" \t\r\n", 2) != suffix.npos) return 0;
  const int code = suffix[1] - 'A' + 1;
  if (rr ? (code < 4 || code > 6) : ((code != 5 && code != 6) && (code < 10 || code > 13))) return 0;
  return code;
}

// Only one NGX feature is created at a time. Capture the active mode across worker callbacks
// without taking the render thread's mutex. A DRS override wins over an earlier app hint.
struct ModelLog {
  void Begin(bool rr, const char* mode) {
    rr_.store(rr);
    reported_.store(0);
    active_.store(mode);  // points into the static mode table
  }
  void Observe(std::string_view line) {
    const char* mode = active_.load();
    if (!mode) return;
    const int model = ReadModel(line, rr_.load(), ModeToken(mode));
    if (model == 0) return;
    int value = 0;
    if (line.find("DRS Over") != line.npos)
      reported_.store(-model);
    else
      reported_.compare_exchange_strong(value, model);
  }
  int Finish() {
    active_.store(nullptr);
    return reported_.load();
  }

 private:
  std::atomic<const char*> active_{nullptr};
  std::atomic<bool> rr_{false};
  std::atomic<int> reported_{0};
};

inline std::string ModelStatus(bool rr, int setting, int hint, int reported) {
  std::string text = rr ? "RR " : "SR ";
  if (setting == -1) text += "Auto, ";
  text += hint == 0 ? "NVIDIA default" : std::string("requested ") + static_cast<char>('A' + hint - 1);
  if (reported != 0) {
    text += reported < 0 ? ", driver override " : ", NGX reported ";
    text += static_cast<char>('A' + (reported < 0 ? -reported : reported) - 1);
  }
  return text;
}

}  // namespace dlss_models
