// The 8x8 pattern the game fades things with (docs/recon.md, "Fading by pattern"). Distant grass, trees that turn into flat
// pictures and anything close to the camera are drawn with holes: a pixel stays while the object's strength beats that
// pixel's texel of g_DitherTexture (t38, alpha). The sun shadow hands over between its cascades by the same texture. The game
// binds one texture with the pattern and one with its inverse in turn, frame by frame. While DLSS upscales, these turns keep
// step with the jitter, so every output pixel keeps seeing the same one of the two: combs and slanted lines in far trees, dots
// in far grass. This class gives both textures the same new content for every frame. Each pixel's threshold then runs through
// the whole range, and DLSS averages the holes into the half-transparent look they stand for. With DLSS off the game's
// patterns are put back. The shadow maps read a copy of their own, which stays as it is.
// SPDX-License-Identifier: MIT

#pragma once

#include <d3d12.h>

#include <algorithm>
#include <array>
#include <atomic>
#include <cstdint>
#include <cstring>
#include <mutex>
#include <string>
#include <unordered_map>
#include <utility>

#include "d3d12_util.hpp"
#include "pre_lists.hpp"

namespace erdlss {

class FadePattern {
 public:
  static constexpr uint32_t kRegister = 38, kSide = 8, kTexels = kSide * kSide;
  using Pattern = std::array<uint8_t, kTexels>;

  // The game's two, row by row: the 64 levels from 0 to 255, and the inverse.
  static constexpr Pattern kGame = {
      0,   64,  226, 161, 8,   72,  234, 170, 194, 129, 32,  97,  202, 137, 40,  105, 153, 48,  113, 210, 145, 56,
      121, 218, 89,  242, 178, 16,  80,  250, 186, 24,  230, 165, 12,  76,  238, 174, 4,   68,  36,  101, 206, 141,
      44,  109, 198, 133, 117, 214, 149, 60,  125, 222, 157, 52,  182, 20,  85,  255, 190, 28,  93,  246};
  static constexpr Pattern kInverse = [] {
    Pattern p{};
    for (uint32_t i = 0; i < kTexels; ++i) p[i] = static_cast<uint8_t>(255 - kGame[i]);
    return p;
  }();

  // The pattern of frame `n` while the camera's jitter repeats after `steps` frames. Every threshold moves up by the same share
  // of the range per frame, about 0.42, wraps around, and has gone evenly through the range after two rounds of the jitter.
  // Tried with the real DLSS: with a cycle of its own the pattern beats slowly against the jitter's, and half-faded surfaces
  // flicker up to twice as much.
  static Pattern Moved(uint64_t n, uint32_t steps) {
    const uint32_t period = 2 * steps, advance = 2 * (steps * 42 / 100) + 1;
    const uint32_t offset = static_cast<uint32_t>(n % period) * advance % period * 256 / period;
    Pattern p;
    for (uint32_t i = 0; i < kTexels; ++i) {
      const uint32_t level = (kGame[i] * 63u + 254u) / 255u;  // the game rounds level * 255 / 63 down
      p[i] = static_cast<uint8_t>(level * 4 + 2 + offset);
    }
    return p;
  }

  // Whether `desc` can be the pattern.
  static bool Fits(const D3D12_RESOURCE_DESC& desc) {
    return desc.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D && desc.Width == kSide && desc.Height == kSide &&
           desc.DepthOrArraySize == 1 && desc.MipLevels == 1 && desc.Format == DXGI_FORMAT_A8_UNORM &&
           desc.SampleDesc.Count == 1;
  }

  // One of the two textures is still unknown: draws that read the pattern should offer the one bound to them.
  bool searching() const { return searching_.load(std::memory_order_relaxed); }

  void Offer(ID3D12Resource* texture) {
    std::lock_guard lock(mutex_);
    if (offered_ != nullptr || texture == nullptr || texture == textures_[0] || texture == textures_[1]) return;
    const auto other = others_.find(texture);
    if ((other != others_.end() && frames_ < other->second) || !Fits(texture->GetDesc())) return;
    offered_ = texture;
  }

  // The game destroys `resource`.
  void Forget(ID3D12Resource* resource) {
    std::lock_guard lock(mutex_);
    others_.erase(resource);
    if (resource == offered_) Drop();
    for (ID3D12Resource*& texture : textures_)
      if (resource == texture) texture = nullptr, searching_ = true;
  }

  // The command list with the TAA was submitted: the next list that reads the pattern starts a new frame.
  void EndFrame() {
    ++frames_;
    stale_ = true;
  }

  // Whether `Record` has something to do before a command list that reads the pattern. `steps`: after how many frames the
  // jitter repeats, 0 if the game's patterns should stay. `completed`: PreLists::completed().
  bool Due(uint32_t steps, uint64_t completed) {
    std::lock_guard lock(mutex_);
    if (submission_ != 0 && completed >= submission_) Compare();
    return (steps != 0 && offered_ != nullptr && !copied_) || Stale(steps);
  }

  // Into a list of PreLists: the frame's pattern into the known textures, or their own if they should not move. An offered
  // texture is read back first: only textures that hold one of the game's two patterns are ever changed.
  bool Record(ID3D12GraphicsCommandList* list, int slot, uint32_t steps) {
    std::lock_guard lock(mutex_);
    if (upload_ == nullptr && !Create(list)) return false;
    const bool copy = steps != 0 && offered_ != nullptr && !copied_;
    if (copy) Copy(list, offered_, readback_, 0, false);
    copied_ |= copy;
    const bool write = Stale(steps);
    stale_ = false;  // the frame's other lists see the same pattern as this one
    if (!write) return copy;
    const Pattern moved = steps != 0 ? Moved(frame_, steps) : Pattern{};
    for (size_t i = 0; i < textures_.size(); ++i) {
      if (textures_[i] == nullptr) continue;
      const Pattern& pattern = steps != 0 ? moved : i == 0 ? kGame : kInverse;
      const size_t offset = (static_cast<size_t>(slot) * textures_.size() + i) * kImageBytes;
      for (uint32_t y = 0; y < kSide; ++y) std::memcpy(mapped_ + offset + y * kPitch, pattern.data() + y * kSide, kSide);
      Copy(list, textures_[i], upload_, offset, true);
    }
    moved_ = steps != 0;
    ++frame_;
    return true;
  }

  // The recording above was executed as PreLists' number `submission` (0: it was not executed).
  void Submitted(uint64_t submission) {
    std::lock_guard lock(mutex_);
    if (!copied_ || submission_ != 0) return;
    submission_ = submission;
    copied_ = submission != 0;
  }

  std::string Status() {
    std::lock_guard lock(mutex_);
    const int known = (textures_[0] != nullptr) + (textures_[1] != nullptr);
    std::string text = std::to_string(known) + " of 2 textures found, " + (moved_ ? "moving, " : "the game's own, ") +
                       std::to_string(frame_) + " written";
    if (others_seen_ == 0) return text;
    text += "; " + std::to_string(others_seen_) + " times something else, last";
    for (uint32_t i = 0; i < kSide; ++i) text += " " + std::to_string(other_[i]);
    return text;
  }

  // The GPU must be idle.
  void Shutdown() {
    std::lock_guard lock(mutex_);
    if (mapped_ != nullptr) upload_->Unmap(0, nullptr);
    mapped_ = nullptr;
    Release(upload_);
    Release(readback_);
    Drop();
    textures_ = {};
    others_.clear();
    moved_ = false;
    searching_ = true;
  }

 private:
  static constexpr uint64_t kLookAgain = 300;  // frames until a texture that held something else is read again
  static constexpr uint32_t kPitch = D3D12_TEXTURE_DATA_PITCH_ALIGNMENT, kImageBytes = kSide * kPitch;
  static_assert(kImageBytes % D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT == 0);

  bool Create(ID3D12GraphicsCommandList* list) {
    ID3D12Device* device = nullptr;
    if (FAILED(list->GetDevice(IID_PPV_ARGS(&device)))) return false;
    upload_ = CreateBuffer(device, uint64_t{kImageBytes} * textures_.size() * PreLists::kLists, D3D12_HEAP_TYPE_UPLOAD,
                           D3D12_RESOURCE_STATE_GENERIC_READ);
    readback_ = CreateBuffer(device, kImageBytes, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST);
    Release(device);
    const D3D12_RANGE nothing = {0, 0};
    if (upload_ != nullptr && readback_ != nullptr && SUCCEEDED(upload_->Map(0, &nothing, reinterpret_cast<void**>(&mapped_))))
      return true;
    Release(upload_);
    Release(readback_);
    return false;
  }

  // One image between a texture and the rows of a buffer. The game keeps its textures in the common state, and so does this.
  static void Copy(ID3D12GraphicsCommandList* list, ID3D12Resource* texture, ID3D12Resource* buffer, UINT64 offset, bool write) {
    D3D12_TEXTURE_COPY_LOCATION image = {texture, D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, {}}, rows = {};
    rows.pResource = buffer;
    rows.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
    rows.PlacedFootprint = {offset, {DXGI_FORMAT_A8_UNORM, kSide, kSide, 1, kPitch}};
    D3D12_RESOURCE_BARRIER barrier = Transition(texture, D3D12_RESOURCE_STATE_COMMON,
                                                write ? D3D12_RESOURCE_STATE_COPY_DEST : D3D12_RESOURCE_STATE_COPY_SOURCE);
    list->ResourceBarrier(1, &barrier);
    list->CopyTextureRegion(write ? &image : &rows, 0, 0, 0, write ? &rows : &image, nullptr);
    std::swap(barrier.Transition.StateBefore, barrier.Transition.StateAfter);
    list->ResourceBarrier(1, &barrier);
  }

  // The known textures do not hold what this frame needs yet.
  bool Stale(uint32_t steps) const {
    return stale_ && (steps != 0 || moved_) && (textures_[0] != nullptr || textures_[1] != nullptr);
  }

  // The offered texture was read back. If it holds something else (another texture, or not filled yet), the search goes on.
  void Compare() {
    uint8_t* rows = nullptr;
    Pattern content = {};
    if (SUCCEEDED(readback_->Map(0, nullptr, reinterpret_cast<void**>(&rows)))) {
      for (uint32_t y = 0; y < kSide; ++y) std::memcpy(content.data() + y * kSide, rows + y * kPitch, kSide);
      const D3D12_RANGE nothing = {0, 0};
      readback_->Unmap(0, &nothing);
    }
    ID3D12Resource** const place = content == kGame ? &textures_[0] : content == kInverse ? &textures_[1] : nullptr;
    if (place != nullptr && *place == nullptr) {
      *place = offered_;
    } else {
      others_[offered_] = frames_ + kLookAgain;
      other_ = content;
      ++others_seen_;
    }
    searching_ = textures_[0] == nullptr || textures_[1] == nullptr;
    Drop();
  }

  void Drop() {
    offered_ = nullptr;
    copied_ = false;
    submission_ = 0;
  }

  std::mutex mutex_;
  std::array<ID3D12Resource*, 2> textures_ = {};  // the game's, with its pattern and with the inverse
  ID3D12Resource* offered_ = nullptr;             // bound to a draw, content not known yet
  bool copied_ = false;                           // it was copied for Compare,
  uint64_t submission_ = 0;                       // in this submission (0: not executed yet)
  uint64_t frame_ = 0;                            // patterns written
  bool moved_ = false;                            // the known textures hold one of ours
  std::unordered_map<ID3D12Resource*, uint64_t> others_;  // textures that held something else, and when to look again
  Pattern other_ = {};                                    // what the last of them held
  uint32_t others_seen_ = 0;
  ID3D12Resource *upload_ = nullptr, *readback_ = nullptr;
  uint8_t* mapped_ = nullptr;
  std::atomic<bool> searching_{true}, stale_{true};
  std::atomic<uint64_t> frames_{0};
};

}  // namespace erdlss
