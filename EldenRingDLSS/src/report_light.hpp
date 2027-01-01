// Small pictures of what the game's lighting passes read while a problem report is kept: when the light of a scene flips, they
// show whether the shadows, the light of the environment-map zones or the sun and lamps did. Nothing is created until the
// first Record.
// SPDX-License-Identifier: MIT

#pragma once

#include <windows.h>

#include <d3d12.h>
#include <wrl/client.h>

#include <algorithm>
#include <climits>
#include <cstdint>
#include <cstring>
#include <mutex>

#include "d3d12_util.hpp"
#include "kReportLightPs.h"
#include "kReportLightVs.h"
#include "report_picture.hpp"

namespace erdlss {

class ReportLight {
 public:
  static constexpr uint32_t kCells = 8, kCellWidth = 32, kHeight = 18, kWidth = kCells * kCellWidth, kBytes = kWidth * kHeight;

  // A texture as one of the frame's pictures: its brightness, or the channels `weights` asks for.
  struct Source {
    ID3D12Resource* texture = nullptr;
    uint32_t cell = 0;
    float weights[4] = {0.2126f, 0.7152f, 0.0722f, 0};
  };

  // Pixel shaders can read the textures already; the scene covers their first `width` x `height` pixels. Changes the list's
  // descriptor heap, graphics root signature, pipeline, targets, viewport, scissor and topology: the caller restores them.
  bool Record(ID3D12GraphicsCommandList* list, const Source* sources, uint32_t count, uint32_t width, uint32_t height,
              uint64_t frame) {
    std::lock_guard lock(mutex_);
    if (failed_ || list == nullptr || count == 0 || width == 0 || height == 0) return false;
    if (pipeline_ == nullptr && !Create(list)) {
      Release();
      failed_ = true;
      return false;
    }
    // The passes of a frame share a slot.
    uint32_t index = 0;
    while (index < kSlots && (slots_[index].cells == 0 || slots_[index].frame != frame)) ++index;
    if (index == kSlots) {
      index = next_;
      next_ = (next_ + 1) % kSlots;
      slots_[index] = {frame, 0};
    }

    list->SetDescriptorHeaps(1, heap_.GetAddressOf());
    list->SetGraphicsRootSignature(root_.Get());
    list->SetPipelineState(pipeline_.Get());
    list->IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
    const D3D12_CPU_DESCRIPTOR_HANDLE target = targets_->GetCPUDescriptorHandleForHeapStart();
    list->OMSetRenderTargets(1, &target, FALSE, nullptr);
    uint32_t drawn = 0;
    for (const Source* s = sources; s != sources + count; ++s) {
      const D3D12_RESOURCE_DESC desc = s->texture->GetDesc();
      D3D12_SHADER_RESOURCE_VIEW_DESC view = {};
      view.Format = ReportPicture::ViewFormat(desc.Format);
      if (view.Format == DXGI_FORMAT_UNKNOWN || desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D ||
          desc.DepthOrArraySize != 1 || desc.SampleDesc.Count != 1 || s->cell >= kCells)
        continue;
      view.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2D;
      view.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
      view.Texture2D.MipLevels = 1;
      D3D12_CPU_DESCRIPTOR_HANDLE cpu = heap_->GetCPUDescriptorHandleForHeapStart();
      D3D12_GPU_DESCRIPTOR_HANDLE gpu = heap_->GetGPUDescriptorHandleForHeapStart();
      cpu.ptr += static_cast<SIZE_T>(index * kCells + s->cell) * step_;
      gpu.ptr += static_cast<UINT64>(index * kCells + s->cell) * step_;
      device_->CreateShaderResourceView(s->texture, &view, cpu);

      const D3D12_RECT part = Part(index, s->cell);
      const D3D12_VIEWPORT viewport = {static_cast<float>(part.left), static_cast<float>(part.top), kCellWidth, kHeight, 0, 1};
      const float params[8] = {s->weights[0], s->weights[1], s->weights[2], s->weights[3],
                               static_cast<float>((std::min<uint64_t>)(width, desc.Width)),
                               static_cast<float>((std::min)(height, desc.Height)), viewport.TopLeftX, viewport.TopLeftY};
      list->RSSetViewports(1, &viewport);
      list->RSSetScissorRects(1, &part);
      list->SetGraphicsRoot32BitConstants(0, 8, params, 0);
      list->SetGraphicsRootDescriptorTable(1, gpu);
      list->DrawInstanced(3, 1, 0, 0);
      drawn |= 1u << s->cell;
    }
    if (drawn != 0) {
      D3D12_RESOURCE_BARRIER barrier =
          Transition(atlas_.Get(), D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE);
      list->ResourceBarrier(1, &barrier);
      D3D12_TEXTURE_COPY_LOCATION from = {atlas_.Get(), D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX, {}}, to = {};
      to.pResource = readback_.Get();
      to.Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT;
      to.PlacedFootprint = {index * uint64_t{kBytes}, {DXGI_FORMAT_R8_UNORM, kWidth, kHeight, 1, kWidth}};
      for (uint32_t cell = 0; cell < kCells; ++cell) {
        if ((drawn & 1u << cell) == 0) continue;
        const D3D12_RECT part = Part(index, cell);
        const D3D12_BOX box = {static_cast<UINT>(part.left), static_cast<UINT>(part.top), 0,
                               static_cast<UINT>(part.right), static_cast<UINT>(part.bottom), 1};
        list->CopyTextureRegion(&to, cell * kCellWidth, 0, 0, &from, &box);
      }
      std::swap(barrier.Transition.StateBefore, barrier.Transition.StateAfter);
      list->ResourceBarrier(1, &barrier);
      slots_[index].cells |= drawn;
    }
    return true;
  }

  // Calls take(frame, bytes, cells) for the frames the GPU has finished, those at least kLate frames old: kCells pictures side
  // by side, of which those with their bit set in `cells` were drawn. The others are 0.
  template <class Take>
  void Collect(uint64_t frame, Take take) {
    std::lock_guard lock(mutex_);
    if (mapped_ == nullptr) return;
    for (uint32_t i = 0; i < kSlots; ++i) {
      const uint32_t index = (next_ + i) % kSlots;  // oldest first
      Slot& slot = slots_[index];
      if (slot.cells == 0 || frame < slot.frame + kLate) continue;
      uint8_t bytes[kBytes] = {};
      for (uint32_t row = 0; row < kHeight * kCells; ++row)
        if ((slot.cells & 1u << row % kCells) != 0)
          std::memcpy(bytes + row * kCellWidth, mapped_ + index * kBytes + row * kCellWidth, kCellWidth);
      take(slot.frame, bytes, static_cast<uint8_t>(slot.cells));
      slot.cells = 0;
    }
  }

  // The GPU has to be idle.
  void Shutdown() {
    std::lock_guard lock(mutex_);
    Release();
    failed_ = false;
  }

  bool failed() const { return failed_; }

 private:
  static constexpr uint32_t kSlots = 12, kLate = 6;
  static_assert(kWidth % D3D12_TEXTURE_DATA_PITCH_ALIGNMENT == 0 && kBytes % D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT == 0);

  struct Slot {
    uint64_t frame = 0;
    uint32_t cells = 0;  // drawn and not taken yet
  };

  static D3D12_RECT Part(uint32_t index, uint32_t cell) {
    return {static_cast<LONG>(cell * kCellWidth), static_cast<LONG>(index * kHeight),
            static_cast<LONG>((cell + 1) * kCellWidth), static_cast<LONG>((index + 1) * kHeight)};
  }

  bool Create(ID3D12GraphicsCommandList* list) {
    if (FAILED(list->GetDevice(IID_PPV_ARGS(&device_)))) return false;
    const D3D12_DESCRIPTOR_RANGE range = {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 1, 0, 0, 0};
    D3D12_ROOT_PARAMETER params[2] = {};
    params[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
    params[0].Constants = {0, 0, 8};
    params[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
    params[1].DescriptorTable = {1, &range};
    params[0].ShaderVisibility = params[1].ShaderVisibility = D3D12_SHADER_VISIBILITY_PIXEL;
    root_.Attach(CreateRootSignature(device_.Get(), {2, params, 0, nullptr, D3D12_ROOT_SIGNATURE_FLAG_NONE}));
    atlas_.Attach(CreateRenderTarget(device_.Get(), kWidth, kHeight * kSlots, DXGI_FORMAT_R8_UNORM));
    readback_.Attach(CreateBuffer(device_.Get(), uint64_t{kBytes} * kSlots, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST));
    if (root_ == nullptr || atlas_ == nullptr || readback_ == nullptr) return false;
    D3D12_DESCRIPTOR_HEAP_DESC heap = {D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, kSlots * kCells,
                                       D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, 0};
    if (FAILED(device_->CreateDescriptorHeap(&heap, IID_PPV_ARGS(&heap_)))) return false;
    step_ = device_->GetDescriptorHandleIncrementSize(heap.Type);
    heap = {D3D12_DESCRIPTOR_HEAP_TYPE_RTV, 1, D3D12_DESCRIPTOR_HEAP_FLAG_NONE, 0};
    if (FAILED(device_->CreateDescriptorHeap(&heap, IID_PPV_ARGS(&targets_)))) return false;
    device_->CreateRenderTargetView(atlas_.Get(), nullptr, targets_->GetCPUDescriptorHandleForHeapStart());
    void* mapped = nullptr;
    if (FAILED(readback_->Map(0, nullptr, &mapped))) return false;
    mapped_ = static_cast<const uint8_t*>(mapped);
    D3D12_GRAPHICS_PIPELINE_STATE_DESC pipeline = {};
    pipeline.pRootSignature = root_.Get();
    pipeline.VS = {kReportLightVs, sizeof(kReportLightVs)};
    pipeline.PS = {kReportLightPs, sizeof(kReportLightPs)};
    pipeline.SampleMask = UINT_MAX;
    pipeline.RasterizerState.FillMode = D3D12_FILL_MODE_SOLID;
    pipeline.RasterizerState.CullMode = D3D12_CULL_MODE_NONE;
    pipeline.RasterizerState.DepthClipEnable = TRUE;
    pipeline.PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE;
    pipeline.SampleDesc.Count = 1;
    pipeline.NumRenderTargets = 1;
    pipeline.RTVFormats[0] = DXGI_FORMAT_R8_UNORM;
    pipeline.BlendState.RenderTarget[0].RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL;
    return SUCCEEDED(device_->CreateGraphicsPipelineState(&pipeline, IID_PPV_ARGS(&pipeline_)));
  }

  void Release() {
    mapped_ = nullptr;
    pipeline_.Reset();
    root_.Reset();
    heap_.Reset();
    targets_.Reset();
    atlas_.Reset();
    readback_.Reset();
    device_.Reset();
    for (Slot& slot : slots_) slot = {};
    next_ = 0;
  }

  std::mutex mutex_;
  Microsoft::WRL::ComPtr<ID3D12Device> device_;
  Microsoft::WRL::ComPtr<ID3D12RootSignature> root_;
  Microsoft::WRL::ComPtr<ID3D12PipelineState> pipeline_;
  Microsoft::WRL::ComPtr<ID3D12DescriptorHeap> heap_, targets_;
  Microsoft::WRL::ComPtr<ID3D12Resource> atlas_, readback_;
  const uint8_t* mapped_ = nullptr;
  Slot slots_[kSlots];
  uint32_t next_ = 0, step_ = 0;
  bool failed_ = false;
};

}  // namespace erdlss
