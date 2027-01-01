// SPDX-License-Identifier: MIT

#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include "taa_jitter.hpp"

#include <windows.h>

#include <emmintrin.h>
#include <psapi.h>

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <iterator>
#include <string_view>
#include <utility>

namespace erdlss {
namespace {

constexpr std::string_view kFilterType = ".?AVGXAntiAliasingFilter@GXBS@@";  // MSVC RTTI name
constexpr uint32_t kHold = 0x8;      // byte: the per-frame settings copy is skipped while set
constexpr uint32_t kEnabled = 0x9;   // byte
constexpr uint32_t kMode = 0xC;      // int: 4 = TAA
constexpr uint32_t kDoubled = 0x10;   // byte: each position held for two frames (counter / 2)
constexpr uint32_t kPhases = 0x64;    // int: jitter cycle length
constexpr uint32_t kCounter = 0x124;  // int: position in the cycle (the jitter is Halton(counter + 1) - 0.5)
constexpr uint32_t kSeriesEnd = TaaJitter::kSeries + 1;
constexpr size_t kMaxFilters = 64;

bool GuardedCopy(void* dst, const void* src, size_t size) {
  __try {
    std::memcpy(dst, src, size);
    return true;
  } __except (EXCEPTION_EXECUTE_HANDLER) {
    return false;
  }
}

// Positions of `value` in these whole pages, guarded against the memory going away meanwhile.
size_t ScanPages(uintptr_t begin, size_t size, uint64_t value, uintptr_t* out, size_t max) {
  size_t found = 0;
  const __m128i wanted = _mm_set1_epi64x(static_cast<long long>(value));
  __try {
    for (uintptr_t at = begin; at < begin + size && found < max; at += 64) {
      const auto* const line = reinterpret_cast<const __m128i*>(at);
      const __m128i equal = _mm_or_si128(
          _mm_or_si128(_mm_cmpeq_epi32(line[0], wanted), _mm_cmpeq_epi32(line[1], wanted)),
          _mm_or_si128(_mm_cmpeq_epi32(line[2], wanted), _mm_cmpeq_epi32(line[3], wanted)));
      if ((_mm_movemask_epi8(equal) & 0x0F0F) == 0) continue;  // the lower half of none of the eight words
      const auto* const words = reinterpret_cast<const uint64_t*>(at);
      for (int i = 0; i < 8 && found < max; ++i)
        if (words[i] == value) out[found++] = reinterpret_cast<uintptr_t>(words + i);
    }
  } __except (EXCEPTION_EXECUTE_HANDLER) {
  }
  return found;
}

template <typename T>
bool Read(uintptr_t at, T* value) {
  return GuardedCopy(value, reinterpret_cast<const void*>(at), sizeof(T));
}

template <typename T>
void Write(uintptr_t at, T value) {
  GuardedCopy(reinterpret_cast<void*>(at), &value, sizeof(T));
}

// The offset at position `number` (from 1) of the game's series.
JitterOffset Position(uint32_t number) { return {Halton(number, 2) - 0.5f, Halton(number, 3) - 0.5f}; }

bool Same(const JitterOffset& a, const JitterOffset& b) {
  return std::fabs(a.x - b.x) < 0.002f && std::fabs(a.y - b.y) < 0.002f;
}

// Where the camera is `steps` frames after `offset` when the game goes through its own positions. False for any other offset.
bool FollowGame(const JitterOffset& offset, uint64_t steps, JitterOffset* next) {
  for (uint32_t i = 0; i < TaaJitter::kGameSteps; ++i) {
    if (!Same(offset, Position(i + 1))) continue;
    *next = Position(static_cast<uint32_t>((i + steps) % TaaJitter::kGameSteps) + 1);
    return true;
  }
  return false;
}

}  // namespace

float Halton(uint32_t index, uint32_t base) {
  float f = 1.0f, r = 0.0f;
  while (index > 0) {
    f /= static_cast<float>(base);
    r += f * static_cast<float>(index % base);
    index /= base;
  }
  return r;
}

JitterCheck::Frame JitterCheck::Record(const JitterOffset* counter, const JitterOffset& constants, uint32_t width,
                                       uint32_t height) {
  std::lock_guard lock(mutex_);
  Frame frame{.width = width, .height = height, .taa = ++taas_, .counted = counter != nullptr, .constants = constants,
              .told = constants};
  if (counter != nullptr) {
    frame.counter = *counter;
    if (doubts_ < kDoubts) frame.told = *counter;
  } else if (drawn_taa_ != 0) {
    frame.ordered = FollowGame(drawn_, frame.taa - drawn_taa_, &frame.told);
  }
  return frame;
}

void JitterCheck::SubmitScene(float ndc_x, float ndc_y) {
  std::lock_guard lock(mutex_);
  scene_x_ = ndc_x;
  scene_y_ = ndc_y;
  scene_ = true;
}

void JitterCheck::SubmitTaa(const Frame& frame, uint64_t number) {
  std::lock_guard lock(mutex_);
  if (frame.width == 0 || !std::exchange(scene_, false)) return;
  const JitterOffset drawn{scene_x_ * 0.5f * frame.width, -scene_y_ * 0.5f * frame.height};
  drawn_ = drawn;
  drawn_taa_ = frame.taa;
  const auto count = [&drawn](const JitterOffset& offset, Counts& counts) {
    const bool right = Same(offset, drawn);
    ++(right ? counts.right : counts.wrong);
    return right;
  };
  const bool constants = count(frame.constants, constants_);
  if (!frame.counted)
    ++unread_;
  else if (count(frame.counter, counter_))
    doubts_ = 0;
  else if (constants)
    ++doubts_;
  if (frame.ordered) count(frame.told, order_);
  if (count(frame.told, told_) || samples_.size() >= 8) return;
  char text[200];
  std::snprintf(text, sizeof(text),
                "frame %llu: told %+.4f %+.4f, drawn with %+.4f %+.4f, counter %+.4f %+.4f%s, constants %+.4f %+.4f",
                static_cast<unsigned long long>(number), frame.told.x, frame.told.y, drawn.x, drawn.y, frame.counter.x,
                frame.counter.y, frame.counted ? "" : " (not known)", frame.constants.x, frame.constants.y);
  samples_.push_back(text);
}

std::string JitterCheck::status() const {
  std::lock_guard lock(mutex_);
  const auto text = [](const Counts& counts) {
    return std::to_string(counts.right) + " right, " + std::to_string(counts.wrong) + " wrong";
  };
  return text(told_) + " (the filter's counter " + text(counter_) + ", not known " + std::to_string(unread_) +
         ", then the game's order " + text(order_) + "; the scene constants " + text(constants_) + ")" +
         (doubts_ >= kDoubts ? "; the counter is NOT TRUSTED" : "");
}

std::vector<std::string> JitterCheck::samples() const {
  std::lock_guard lock(mutex_);
  return samples_;
}

void JitterCheck::Reset() {
  std::lock_guard lock(mutex_);
  told_ = counter_ = order_ = constants_ = {};
  unread_ = 0;
  samples_.clear();
}

TaaJitter::~TaaJitter() {
  if (search_.joinable()) search_.detach();  // never wait at process exit
}

uintptr_t TaaJitter::FindVtable(const uint8_t* module) {
  // MSVC x64 RTTI: the type descriptor (type_info vtable, spare, decorated name) is in .data, the complete object
  // locator (signature 1, offset of this vtable in the object, cd offset, then the type descriptor, the class
  // hierarchy and itself as image offsets) in .rdata, and each vtable's slot -1 points to its locator.
  const auto* const dos = reinterpret_cast<const IMAGE_DOS_HEADER*>(module);
  const auto* const nt = reinterpret_cast<const IMAGE_NT_HEADERS*>(module + dos->e_lfanew);
  std::vector<std::string_view> sections;  // initialized data
  const IMAGE_SECTION_HEADER* section = IMAGE_FIRST_SECTION(nt);
  for (WORD s = 0; s < nt->FileHeader.NumberOfSections; ++s, ++section)
    if ((section->Characteristics & (IMAGE_SCN_CNT_INITIALIZED_DATA | IMAGE_SCN_MEM_EXECUTE)) ==
        IMAGE_SCN_CNT_INITIALIZED_DATA)
      sections.emplace_back(reinterpret_cast<const char*>(module + section->VirtualAddress),
                            std::min<size_t>(section->Misc.VirtualSize, section->SizeOfRawData));
  const auto base = reinterpret_cast<uintptr_t>(module);
  const std::string name = std::string(kFilterType) + '\0';
  uintptr_t vtable = 0;
  int vtables = 0;
  for (const std::string_view names : sections) {
    for (size_t at = names.find(name); at != std::string_view::npos; at = names.find(name, at + 1)) {
      const auto descriptor = static_cast<uint32_t>(reinterpret_cast<uintptr_t>(names.data() + at) - 16 - base);
      for (const std::string_view locators : sections) {
        for (size_t i = 0; i + 24 <= locators.size(); i += 4) {
          uint32_t col[6];
          std::memcpy(&col[3], locators.data() + i + 12, 4);
          if (col[3] != descriptor) continue;
          std::memcpy(col, locators.data() + i, sizeof(col));
          const auto self = static_cast<uint32_t>(reinterpret_cast<uintptr_t>(locators.data() + i) - base);
          if (col[0] != 1 || col[1] != 0 || col[5] != self) continue;
          // Slot -1 holds the locator's address: relocated in the game, as linked in a file mapped as an image.
          for (const std::string_view slots : sections) {
            for (size_t k = 0; k + 16 <= slots.size(); k += 8) {
              uint64_t slot;
              std::memcpy(&slot, slots.data() + k, sizeof(slot));
              if (slot == base + self || slot == nt->OptionalHeader.ImageBase + self) {
                vtable = reinterpret_cast<uintptr_t>(slots.data() + k + 8);
                ++vtables;
              }
            }
          }
        }
      }
    }
  }
  return vtables == 1 ? vtable : 0;
}

bool TaaJitter::IsTaaFilter(uintptr_t filter, uintptr_t vtable) {
  uintptr_t vt = 0;
  int32_t mode = 0;
  uint8_t enabled = 0;
  return Read(filter, &vt) && vt == vtable && Read(filter + kMode, &mode) && mode == 4 &&
         Read(filter + kEnabled, &enabled) && enabled == 1;
}

std::vector<uintptr_t> TaaJitter::FindObjects(uintptr_t vtable, uint64_t* read) {
  std::vector<uintptr_t> found;
  *read = 0;
  constexpr size_t kPage = 4096;
  std::vector<PSAPI_WORKING_SET_EX_INFORMATION> pages(4096);
  uintptr_t hits[kMaxFilters];
  // A value in place of the vtable is not enough: this search leaves copies of it on its own stack.
  const auto is_filter = [](uintptr_t f) {
    uint32_t mode = 0, phases = 0;
    uint8_t hold = 0, enabled = 0, doubled = 0;
    return Read(f + kMode, &mode) && mode <= 8 && Read(f + kPhases, &phases) && phases >= 1 && phases <= kSeriesEnd &&
           Read(f + kHold, &hold) && hold <= 1 && Read(f + kEnabled, &enabled) && enabled <= 1 &&
           Read(f + kDoubled, &doubled) && doubled <= 1;
  };
  const auto scan = [&](uintptr_t begin, size_t size) {
    for (const uintptr_t end = begin + size; begin < end;) {
      const size_t count = std::min(pages.size(), (end - begin) / kPage);
      for (size_t i = 0; i < count; ++i) pages[i] = {reinterpret_cast<void*>(begin + i * kPage), {}};
      const bool known =
          QueryWorkingSetEx(GetCurrentProcess(), pages.data(), static_cast<DWORD>(count * sizeof(pages[0]))) != 0;
      for (size_t i = 0; i < count; ++i) {
        const size_t first = i;
        while (i < count && (!known || pages[i].VirtualAttributes.Valid)) ++i;
        if (i == first) continue;
        *read += (i - first) * kPage;
        const size_t n = ScanPages(begin + first * kPage, (i - first) * kPage, vtable, hits, kMaxFilters);
        std::copy_if(hits, hits + n, std::back_inserter(found), is_filter);
      }
      begin += count * kPage;
    }
  };
  MEMORY_BASIC_INFORMATION mbi;
  uintptr_t at = 0x10000;
  while (found.size() < kMaxFilters && VirtualQuery(reinterpret_cast<const void*>(at), &mbi, sizeof(mbi)) != 0) {
    const auto base = reinterpret_cast<uintptr_t>(mbi.BaseAddress);
    // The game's heaps: committed private read-write memory, no guard pages or uncached (GPU upload) memory.
    if (mbi.State == MEM_COMMIT && mbi.Type == MEM_PRIVATE && (mbi.Protect & 0xFF) == PAGE_READWRITE &&
        (mbi.Protect & (PAGE_GUARD | PAGE_NOCACHE | PAGE_WRITECOMBINE)) == 0)
      scan(base, mbi.RegionSize);
    if (base + mbi.RegionSize <= at) break;
    at = base + mbi.RegionSize;
  }
  return found;
}

void TaaJitter::Search() {
  const uint64_t start = GetTickCount64();
  if (!vtable_searched_) {  // only the search thread writes these, and one search runs at a time
    const uintptr_t vtable = FindVtable(reinterpret_cast<const uint8_t*>(GetModuleHandleW(nullptr)));
    std::lock_guard lock(mutex_);
    vtable_ = vtable;
    vtable_searched_ = true;
  }
  uint64_t read = 0;
  std::vector<uintptr_t> found;
  if (vtable_ != 0) found = FindObjects(vtable_, &read);
  std::lock_guard lock(mutex_);
  filters_ = std::move(found);
  searched_ = GetTickCount64();
  search_ms_ = static_cast<uint32_t>(searched_ - start);
  search_mb_ = static_cast<uint32_t>(read >> 20);
  ++searches_;
  if (hurry_ > 0) --hurry_;
  searching_ = false;
}

bool TaaJitter::Find() {
  std::lock_guard lock(mutex_);
  if (std::ranges::any_of(filters_, [this](uintptr_t f) { return IsTaaFilter(f, vtable_); })) {
    hurry_ = kHurry;
    missed_ = false;
    return !std::exchange(in_use_, true);
  }
  in_use_ = false;
  if (missed_ && !std::exchange(missed_before_, true)) hurry_ = kHurry;
  if (!missed_) missed_before_ = false;
  if ((vtable_searched_ && vtable_ == 0) || searching_) return false;
  if (searches_ > 0 && GetTickCount64() - searched_ < (hurry_ > 0 ? 1000u : 5000u)) return false;
  searching_ = true;
  if (search_.joinable()) search_.join();
  search_ = std::thread([this] {
    SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    Search();
  });
  return false;
}

void TaaJitter::Apply(std::span<const uint32_t> numbers) {
  std::lock_guard lock(mutex_);
  if (!std::ranges::equal(numbers, numbers_)) {
    numbers_.assign(numbers.begin(), numbers.end());
    step_ = 0;
  }
  if (numbers_.empty()) {
    if (!held_) return;
    for (const uintptr_t f : filters_)
      if (IsTaaFilter(f, vtable_)) Write<uint8_t>(f + kHold, 0);
    held_ = false;
    steps_ = kGameSteps;
    return;
  }
  bool any = false;
  for (const uintptr_t f : filters_) {
    if (!IsTaaFilter(f, vtable_)) continue;
    // The hold first, so the per-frame copy cannot put the game's cycle back in between.
    Write<uint8_t>(f + kHold, 1);
    Write(f + kPhases, kSeriesEnd);
    any = true;
  }
  held_ = held_ || any;
  if (held_) steps_ = static_cast<uint32_t>(numbers_.size());
}

void TaaJitter::Advance() {
  std::lock_guard lock(mutex_);
  if (!held_) return;
  step_ = (step_ + 1) % numbers_.size();
  for (const uintptr_t f : filters_) {
    uint8_t doubled = 0;
    if (IsTaaFilter(f, vtable_) && Read(f + kDoubled, &doubled))
      Write(f + kCounter, (numbers_[step_] - 1) << (doubled != 0 ? 1 : 0));
  }
}

bool TaaJitter::ReadOffset(JitterOffset* offset) const {
  std::lock_guard lock(mutex_);
  for (const uintptr_t f : filters_) {
    uint32_t counter = 0, phases = 0;
    uint8_t doubled = 0;
    if (!IsTaaFilter(f, vtable_)) continue;
    if (!Read(f + kCounter, &counter) || !Read(f + kPhases, &phases) || !Read(f + kDoubled, &doubled)) return false;
    if (phases == 0 || phases > kSeriesEnd) return false;
    // The counter has already moved on by one when the TAA is recorded.
    const uint32_t cycle = doubled != 0 ? phases * 2 : phases;
    const uint32_t number = ((counter % cycle + cycle - 1) % cycle >> (doubled != 0 ? 1 : 0)) + 1;
    *offset = Position(number);
    return true;
  }
  missed_ = true;
  return false;
}

std::string TaaJitter::status() const {
  std::lock_guard lock(mutex_);
  if (vtable_searched_ && vtable_ == 0)
    return "the TAA filter class is not in the game's RTTI (game version?): the game's 8 jitter positions";
  char vtable[48] = "";
  if (vtable_ != 0)
    std::snprintf(vtable, sizeof(vtable), " (vtable +0x%llX)",
                  static_cast<unsigned long long>(vtable_ - reinterpret_cast<uintptr_t>(GetModuleHandleW(nullptr))));
  const std::string jitter = held_ ? std::to_string(numbers_.size()) + " jitter positions" : "the game's 8 jitter positions";
  const auto used = std::ranges::count_if(filters_, [this](uintptr_t f) { return IsTaaFilter(f, vtable_); });
  return std::to_string(filters_.size()) + " TAA filter(s), " + std::to_string(used) + " in use, after " +
         std::to_string(searches_) + " search(es), the last over " + std::to_string(search_mb_) + " MB in " +
         std::to_string(search_ms_) + " ms" + vtable + ", " + jitter + (searching_ ? ", searching" : "");
}

}  // namespace erdlss
