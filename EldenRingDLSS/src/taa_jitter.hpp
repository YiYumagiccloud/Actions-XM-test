// The camera's jitter while DLSS runs (docs/recon.md, "Stage 3, round 4" and "The order of the jitter"). The game jitters
// through the first 8 points of the Halton(2, 3) series, enough for its TAA and for DLAA. While DLSS upscales, so few leave
// a dot pattern on static detail, and a cycle longer than the DLSS model's memory makes thin distant detail shimmer in step
// with it. So the add-on brings its own positions (ChooseJitter in addon.cpp).
//
// The position is Halton(counter + 1) - 0.5 of the TAA filter's counter (+0x124), which goes up by one at every TAA and
// starts again at the cycle length (+0x64). The filter (GXBS::GXAntiAliasingFilter) copies its settings from the area's
// graphics parameters every frame (0x141AD8F90) unless its byte +0x8 is set. So the add-on sets that byte and a cycle of
// 2048 points, and writes the counter after every TAA. Afterwards it clears the byte, and the game's settings apply again.
// The filters are found in the heaps by their vtable, which the add-on looks up through the game's RTTI because game
// updates move it (0x142F242B8 in 2.7.1.0, 0x142F26558 in 2.7.2.0). Several exist; one is in use (TAA mode, enabled).
// SPDX-License-Identifier: MIT

#pragma once

#include <atomic>
#include <cstdint>
#include <mutex>
#include <span>
#include <string>
#include <thread>
#include <vector>

namespace erdlss {

// Point `index` (from 1) of the Halton series with this base, from 0 to 1.
float Halton(uint32_t index, uint32_t base);

// Positions for the camera, one per frame, as numbers in the game's series (from 1): the points closest to the places wanted,
// all within 0.02 render pixels. CheckJitterSets in tests/regressions.cpp has the recipes.
namespace jitter_sets {
// On slanted lines: no two of the twelve share a row or a column, and at 50% every output pixel holds three.
inline constexpr uint32_t kSlanted12[] = {1328, 1786, 1711, 738, 1145, 71, 1041, 556, 1668, 211, 1454, 813};
// Even grids, columns x rows. The camera changes halves sideways every frame and goes down row by row.
inline constexpr uint32_t kGrid4x4[] = {516,  901,  70,   455, 1144, 1285, 1670, 327,
                                        1528, 1913, 1542, 379, 644,  1785, 1594, 1159};
inline constexpr uint32_t kGrid6x3[] = {552, 553,  770,  579, 1174, 1175, 40,   41,   66,
                                        67,  662, 1335, 1256, 201, 1660, 1661, 1254, 1255};
inline constexpr uint32_t kGrid6x4[] = {840,  1225, 1852, 131,  1974, 1495, 232,  617, 1218, 253, 1366, 1751,
                                        1576, 25,   1346, 1731, 982,  151,  1832, 489, 1468, 637, 374,  1623};
}  // namespace jitter_sets

// An offset of the camera in render pixels.
struct JitterOffset {
  float x = 0, y = 0;
};

// The offset DLSS is told for a frame. What the picture was really drawn with shows only at submission, in the last scene list
// before the TAA's. While the TAA is recorded there are three sources, the best first:
// - The TAA filter's counter. It has always been right, so it is used as soon as the filter is found.
// - The order of the game's own eight positions: the one the last frame was drawn with tells the next. For the second or less
//   between the first frame after loading and the end of the search for the filter.
// - The constants of the latest scene draw. They come from another command list and are a frame old whenever the TAA's list is
//   recorded first: 2-3% of the frames at a site of grace, two in three in the first seconds after loading. Presets M and L
//   then show the whole world jumping. So they are used only for the very first frame, or once a game update has changed the
//   counter's meaning: when it was wrong and they were right for `kDoubts` frames.
class JitterCheck {
 public:
  static constexpr int kDoubts = 60;
  // One TAA, kept with its command list until that is submitted.
  struct Frame {
    uint32_t width = 0, height = 0;         // the size rendered; 0: no TAA
    uint64_t taa = 0;                       // which TAA, from 1
    bool counted = false, ordered = false;  // the counter was known; told by the order of the game's positions
    JitterOffset counter, constants, told;
  };
  // While the TAA is recorded. `counter` is null as long as the filter is not known.
  Frame Record(const JitterOffset* counter, const JitterOffset& constants, uint32_t width, uint32_t height);
  // As lists are submitted: one with scene draws (their constants' offset, in NDC), and one with a TAA.
  void SubmitScene(float ndc_x, float ndc_y);
  void SubmitTaa(const Frame& frame, uint64_t number);
  // How often DLSS was told the right offset, and how often each source had it.
  std::string status() const;
  std::vector<std::string> samples() const;  // the first frames told a wrong one
  void Reset();                              // the counts

 private:
  struct Counts {
    uint64_t right = 0, wrong = 0;
  };
  mutable std::mutex mutex_;
  float scene_x_ = 0, scene_y_ = 0;  // of the last scene list submitted since the last TAA
  bool scene_ = false;
  uint64_t taas_ = 0, drawn_taa_ = 0;  // recorded so far, and the last one whose offset is known: `drawn_`
  JitterOffset drawn_;
  int doubts_ = 0;
  Counts told_, counter_, order_, constants_;
  uint64_t unread_ = 0;
  std::vector<std::string> samples_;
};

class TaaJitter {
 public:
  static constexpr uint32_t kSeries = 2047;   // the highest number a position can have
  static constexpr uint32_t kGameSteps = 8;  // the game's own positions: the first ones of the series, in order

  ~TaaJitter();
  // Once per frame while the counter is wanted: looks for the TAA filters in the background as long as none is in use. The game
  // makes the one it uses while the world loads, a few seconds before the first frame, so this starts with the game: every
  // second at first, later every five, and faster again once a frame had to do without. True when one came into use.
  bool Find();
  // Once per frame: the camera goes through these positions, again and again, or with none through the game's own.
  void Apply(std::span<const uint32_t> numbers);
  // At the TAA, once the counter has been read for this frame: chooses the next frame's position.
  void Advance();
  // After how many TAAs the jitter repeats.
  uint32_t steps() const { return steps_.load(std::memory_order_relaxed); }
  std::string status() const;
  // While the TAA is recorded: the offset this frame was drawn with, by the first filter's counter. False until one is found.
  bool ReadOffset(JitterOffset* offset) const;
  // The filter class's vtable in a mapped eldenring.exe image (the running game's, or a file mapped as an image by
  // the regression checks), or 0 unless its RTTI names exactly one.
  static uintptr_t FindVtable(const uint8_t* module);
  // The objects with this vtable that look like filters, in use or not, and how many bytes that took. Reads only pages that
  // are in memory: the game reserves far more than it uses, and Windows backs a page with real memory at the first read.
  // Reading them all made the game 8 GB larger (up to 0.4.5).
  static std::vector<uintptr_t> FindObjects(uintptr_t vtable, uint64_t* read);

 private:
  void Search();
  static bool IsTaaFilter(uintptr_t filter, uintptr_t vtable);

  mutable std::mutex mutex_;
  std::vector<uintptr_t> filters_;  // found by the last search, in use or not
  std::thread search_;
  std::atomic<bool> searching_{false};
  bool held_ = false;  // the filters' settings are held
  std::vector<uint32_t> numbers_;  // the positions to go through
  size_t step_ = 0;
  std::atomic<uint32_t> steps_{kGameSteps};
  std::atomic<uint32_t> searches_{0};
  uint64_t searched_ = 0;                   // when the last search ended (GetTickCount64), how long it took and what it read
  uint32_t search_ms_ = 0, search_mb_ = 0;
  static constexpr int kHurry = 20;
  int hurry_ = kHurry;                      // searches left at the short interval
  mutable std::atomic<bool> missed_{false};  // a frame was drawn without a filter in use
  bool missed_before_ = false, in_use_ = false;
  uintptr_t vtable_ = 0;            // written by the first search
  bool vtable_searched_ = false;
};

}  // namespace erdlss
