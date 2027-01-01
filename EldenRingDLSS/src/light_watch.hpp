// Development recorder (dev remote "lightwatch <name>|stop"): for light that drops out of a part of the scene for a few
// frames. Writes shots/lightwatch_<name>.bin: for every frame its time and camera, and in submission order each named
// pass (draws and dispatches of pipelines with a shader name), with the constants the lighting passes were bound to. The
// constants are read when the draw is recorded, again when its command list is submitted, and once more at the frame's end,
// so values overwritten in between show: before the submission the game may have changed them itself, after it the GPU may
// have read either. A light missing from a frame was left out by the game; the same lights with other values were not.
// tools/light_watch.py reads the file.
// With ProblemReport in the ini or the overlay it instead keeps the last seconds in memory, for a problem report
// (problem_report.hpp). 1 is the players' compact form: the constants that place and colour a light or an environment-map
// zone, and only counts for every other pass. 2 keeps everything (tools/flash_watch/README.md). Both have a brightness
// picture of each frame (report_picture.hpp) and small ones of the light and shadow it was made of (report_light.hpp), and
// name the textures each of those lighting passes read.
// All forms also hold what is drawn into each shadow map, every pipeline the game creates, with the time the driver took
// and the time the add-on's own copies took, and what DLSS and Frame Generation did in each frame (FrameFacts).
// SPDX-License-Identifier: MIT

#pragma once

#include <windows.h>

#include <algorithm>
#include <atomic>
#include <cstdint>
#include <cstring>
#include <deque>
#include <filesystem>
#include <fstream>
#include <map>
#include <memory>
#include <mutex>
#include <string>
#include <string_view>
#include <unordered_map>
#include <utility>
#include <vector>

namespace erdlss {

// The constants bound to one register of a lighting draw.
struct LightConstants {
  static constexpr uint8_t kVertex = 0x80;  // added to the register for the vertex shader's
  uint64_t buffer = 0, offset = 0;
  uint8_t reg = 0;
  std::vector<uint8_t> recorded, submitted;  // submitted: empty when it could not be read again
};

// One named draw or dispatch, kept with its command list until that is submitted. The game's material draws have no pass
// name: those into a depth target alone (shadow maps, the depth prepass) are kept as one per target, `count` draws of
// `instances` triangles together.
struct LightDraw {
  std::string name;
  uint64_t frame = 0;  // when it was recorded
  uint32_t count = 0, instances = 0;
  std::vector<LightConstants> constants;
  std::vector<std::pair<uint8_t, uint64_t>> textures;  // of a lighting pass: each register it reads, and what is bound there
  uint32_t draws = 1;
};

// What a frame is recorded with besides its passes.
struct FrameFacts {
  enum : uint32_t {
    kDlss = 1,         // DLSS replaced the game's TAA
    kDlssReset = 2,    // and started its history anew
    kRr = 4,           // as Ray Reconstruction
    kFgScene = 8,      // Frame Generation got the frame's camera, depth and motion
    kFgUi = 16,        // and its image without the UI
    kFgAsked = 32,     // generated frames were asked for at the present before
  };
  float camera[3] = {}, exposure = 0, pre_exposure = 0;
  uint32_t state = 0;
  uint16_t width = 0, height = 0;  // the size the scene was rendered at
};
static_assert(sizeof(FrameFacts) == 28);

class LightWatch {
 public:
  static constexpr uint32_t kConstantBytes = 576;       // of each buffer: all of a zone's
  static constexpr uint64_t kMaxBytes = 2ull << 30;     // the recording ends there
  static constexpr uint64_t kMaxRingBytes = 768ull << 20;
  using Part = std::shared_ptr<const std::vector<uint8_t>>;

  // The lights, the local environment-map regions that give an area its surrounding light, the shadows and the AO.
  static bool IsLight(std::string_view name) {
    for (const std::string_view part : {"Light", "EnvMap", "Shadow", "ScreenSpaceAO"})
      if (name.find(part) != std::string_view::npos) return true;
    return false;
  }

  // How many bytes of a pass's constant buffer the compact form keeps. In recordings of 1.17.2, b1 holds a light (position,
  // colour), b3 a zone (its matrix, the inverse, its size and soft edge, and at 416 how far it has blended from one time of day
  // to the next), and b0 the same blend of a zone's cube.
  static uint32_t CompactBytes(std::string_view name, uint32_t reg) {
    if (name.find("LightAcc") != std::string_view::npos || name.find("LocalLight") != std::string_view::npos)
      return reg == 1 ? 208 : 0;
    if (name.find("CubeToCubeLerp") != std::string_view::npos) return reg == 0 ? 16 : 0;
    return reg == 3 && name.find("EnvMapRegion[") != std::string_view::npos ? 420 : 0;
  }
  static bool Compact(std::string_view name) {
    return CompactBytes(name, 0) != 0 || CompactBytes(name, 1) != 0 || CompactBytes(name, 3) != 0;
  }

  bool active() const { return active_.load(std::memory_order_relaxed); }
  bool compact() const { return compact_.load(std::memory_order_relaxed); }

  bool Start(const std::filesystem::path& path) {
    std::lock_guard lock(mutex_);
    Close();
    std::error_code ec;
    std::filesystem::create_directories(path.parent_path(), ec);
    file_.open(path, std::ios::binary | std::ios::trunc);
    if (!file_) return false;
    Reset();
    pending_ = Mark();
    active_ = true;
    return true;
  }

  // Keeps the last `seconds` in memory instead of writing a file.
  void StartRing(double seconds, bool compact = false) {
    std::lock_guard lock(mutex_);
    Close();
    Reset();
    ring_seconds_ = seconds;
    compact_ = compact;
    active_ = seconds > 0;
  }

  // What the ring holds now, as the parts of a file for WriteParts (which may run on another thread).
  std::vector<Part> RingParts() {
    std::lock_guard lock(mutex_);
    if (ring_.empty()) return {};
    std::vector<uint8_t> head = Mark();
    pending_.swap(head);  // the names are stored once, before the frames
    for (const auto& [name, id] : names_) PutName(name, id);
    pending_.swap(head);
    std::vector<Part> parts{std::make_shared<const std::vector<uint8_t>>(std::move(head))};
    for (const auto& [time, part] : ring_) parts.push_back(part);
    return parts;
  }

  // The parts as one file in memory.
  static std::vector<uint8_t> Join(const std::vector<Part>& parts) {
    size_t size = 0;
    for (const Part& p : parts) size += p->size();
    std::vector<uint8_t> out;
    out.reserve(size);
    for (const Part& p : parts) out.insert(out.end(), p->begin(), p->end());
    return out;
  }

  static bool WriteParts(const std::filesystem::path& path, const std::vector<Part>& parts) {
    if (parts.empty()) return false;
    std::error_code ec;
    std::filesystem::create_directories(path.parent_path(), ec);
    std::ofstream out(path, std::ios::binary | std::ios::trunc);
    for (const Part& p : parts)
      out.write(reinterpret_cast<const char*>(p->data()), static_cast<std::streamsize>(p->size()));
    out.close();
    return !out.fail();
  }

  // The game created a pipeline: when it was done, the driver's time (below 0: not known) and the add-on's.
  void Pipeline(const std::string& name, double qpc_seconds, float driver_ms, float own_ms) {
    std::lock_guard lock(mutex_);
    if (!active_) return;
    const uint32_t id = NameId(name);
    Put('P');
    Put(id);
    Put(qpc_seconds);
    Put(driver_ms);
    Put(own_ms);
  }

  // A brightness picture of an earlier frame.
  void Picture(uint64_t frame, const uint8_t* tiles, uint16_t width, uint16_t height) {
    std::lock_guard lock(mutex_);
    if (!active_) return;
    Put('V');
    Put(frame);
    Put(width);
    Put(height);
    Bytes(tiles, static_cast<size_t>(width) * height);
  }

  // The small pictures of an earlier frame's light and shadow (report_light.hpp), side by side; bit n of `cells`: the nth
  // was drawn.
  void Parts(uint64_t frame, const uint8_t* tiles, uint16_t width, uint16_t height, uint8_t cells) {
    std::lock_guard lock(mutex_);
    if (!active_) return;
    Put('W');
    Put(frame);
    Put(width);
    Put(height);
    Put(cells);
    Bytes(tiles, static_cast<size_t>(width) * height);
  }

  std::string Stop() {
    std::lock_guard lock(mutex_);
    Close();
    return StatusLocked();
  }

  std::string Status() {
    std::lock_guard lock(mutex_);
    return StatusLocked();
  }

  // A command list was submitted: its draws, with `submitted` filled in.
  void Submit(const std::vector<LightDraw>& draws, uint64_t frame) {
    std::lock_guard lock(mutex_);
    if (!active_) return;
    if (!compact_) Put('S');  // the list's border; the draws after it are the list's
    for (const LightDraw& d : draws) {
      const uint32_t id = NameId(d.name);
      if (compact_ && d.constants.empty()) {
        auto& [count, instances] = counts_[id];
        count += d.draws;
        instances += (std::max)(d.instances, 1u);
        ++draws_;
        continue;
      }
      Put('D');
      Put(id);
      Put(static_cast<uint32_t>(frame - d.frame));
      Put(d.count);
      Put(d.instances);
      Put(static_cast<uint8_t>(d.textures.size()));
      for (const auto& [reg, texture] : d.textures) {
        Put(reg);
        Put(texture);
      }
      const uint16_t nth = passes_[id]++;
      Put(static_cast<uint8_t>(d.constants.size()));
      for (const LightConstants& c : d.constants) {
        // 0 the same at submission, 1 changed, 2 not readable again
        const uint8_t state = c.submitted.size() != c.recorded.size() ? 2 : c.submitted == c.recorded ? 0 : 1;
        Put(c.reg);
        Put(state);
        Put(static_cast<uint16_t>(c.recorded.size()));
        Bytes(c.recorded.data(), c.recorded.size());
        if (state == 1) {
          ++changed_;
          Bytes(c.submitted.data(), c.submitted.size());
        }
        if (state != 2 && submitted_.size() < 4096) submitted_.push_back({id, nth, c});
      }
      ++draws_;
    }
  }

  // The frame's end: compares the constants of its lighting passes once more. The GPU may still have to run them, so what
  // was written over them since the submission may be what it reads. `read(buffer, offset, bytes)` fills the bytes and
  // returns false if it cannot.
  template <typename Read>
  void Recheck(Read read) {
    std::lock_guard lock(mutex_);
    std::vector<uint8_t> now;
    for (const Submitted& s : submitted_) {
      now.resize(s.constants.submitted.size());
      if (!read(s.constants.buffer, s.constants.offset, now) || now == s.constants.submitted) continue;
      ++overwritten_;
      Put('X');
      Put(s.name);
      Put(s.nth);
      Put(s.constants.reg);
      Put(static_cast<uint16_t>(now.size()));
      Bytes(now.data(), now.size());
    }
    submitted_.clear();
  }

  // A buffer is about to be destroyed: Recheck must not read it.
  void Forget(uint64_t buffer) {
    if (!active()) return;
    std::lock_guard lock(mutex_);
    std::erase_if(submitted_, [buffer](const Submitted& s) { return s.constants.buffer == buffer; });
  }

  // The frame ends: `qpc_seconds` is the clock flash_watch uses.
  void EndFrame(uint64_t frame, double qpc_seconds, const FrameFacts& facts) {
    std::lock_guard lock(mutex_);
    if (!active_) return;
    for (const auto& [id, n] : counts_) {
      Put('C');
      Put(id);
      Put(n.first);
      Put(n.second);
    }
    counts_.clear();
    passes_.clear();
    Put('F');
    Put(frame);
    Put(qpc_seconds);
    Put(facts);
    ++frames_;
    if (ring_seconds_ > 0) {
      const size_t size = pending_.size();
      ring_.emplace_back(qpc_seconds, std::make_shared<const std::vector<uint8_t>>(std::move(pending_)));
      ring_bytes_ += size;
      while (ring_.front().first < qpc_seconds - ring_seconds_ || ring_bytes_ > kMaxRingBytes) {
        ring_bytes_ -= ring_.front().second->size();
        ring_.pop_front();
      }
      pending_ = {};
      pending_.reserve(size + size / 4);
      return;
    }
    file_.write(reinterpret_cast<const char*>(pending_.data()), static_cast<std::streamsize>(pending_.size()));
    written_ += pending_.size();
    pending_.clear();
    if (frames_ % 60 == 0) file_.flush();  // the game may be closed without a stop
    if (!file_ || written_ > kMaxBytes) Close();
  }

 private:
  template <typename T>
  void Put(const T& value) {
    Bytes(&value, sizeof(value));
  }
  void Bytes(const void* data, size_t size) {
    const auto* p = static_cast<const uint8_t*>(data);
    pending_.insert(pending_.end(), p, p + size);
  }
  uint32_t NameId(const std::string& name) {
    const auto [it, added] = names_.try_emplace(name, static_cast<uint32_t>(names_.size()));
    if (added && ring_seconds_ <= 0) PutName(name, it->second);
    return it->second;
  }
  void PutName(const std::string& name, uint32_t id) {
    Put('N');
    Put(id);
    Put(static_cast<uint32_t>(name.size()));
    Bytes(name.data(), name.size());
  }
  static std::vector<uint8_t> Mark() { return {'L', 'W', 'T', '5'}; }
  void Reset() {
    names_.clear();
    written_ = frames_ = draws_ = changed_ = overwritten_ = 0;
  }
  void Close() {
    active_ = false;
    if (file_.is_open()) file_.close();
    file_.clear();
    pending_.clear();
    ring_.clear();
    ring_bytes_ = 0;
    ring_seconds_ = 0;
    compact_ = false;
    counts_.clear();
    passes_.clear();
    submitted_.clear();
  }
  std::string StatusLocked() const {
    return std::string(active_ ? "recording" : "stopped") + ", " + std::to_string(frames_) + " frames, " +
           std::to_string(draws_) + " passes, " + std::to_string(changed_) + " constants changed before submission, " +
           std::to_string(overwritten_) + " after it, " +
           std::to_string((ring_seconds_ > 0 ? ring_bytes_ : written_) >> 20) +
           (ring_seconds_ > 0 ? " MB in memory, " + std::to_string(ring_.size()) + " frames" : " MB");
  }

  std::mutex mutex_;
  std::atomic<bool> active_{false}, compact_{false};
  std::ofstream file_;
  std::vector<uint8_t> pending_;
  std::unordered_map<std::string, uint32_t> names_;
  uint64_t written_ = 0, frames_ = 0, draws_ = 0, changed_ = 0, overwritten_ = 0;
  double ring_seconds_ = 0;  // above 0: kept in memory
  std::deque<std::pair<double, Part>> ring_;
  uint64_t ring_bytes_ = 0;
  std::map<uint32_t, std::pair<uint32_t, uint32_t>> counts_;  // compact: draws and instances of this frame
  std::map<uint32_t, uint16_t> passes_;                       // lighting passes of this frame, by name
  struct Submitted {
    uint32_t name = 0;
    uint16_t nth = 0;  // of the frame's passes with this name
    LightConstants constants;
  };
  std::vector<Submitted> submitted_;  // this frame's, for Recheck
};

}  // namespace erdlss
