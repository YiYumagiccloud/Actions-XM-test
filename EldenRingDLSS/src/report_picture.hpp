// Records a 64x36 brightness picture of each finished scene (the DLSS output) while a problem report is kept, so a flash or a
// flip can be found in it and set against the lighting passes. Nothing is created until the first Record.
// SPDX-License-Identifier: MIT

#pragma once

#include <windows.h>

#include <d3d12.h>
#include <wrl/client.h>

#include <cstdint>
#include <cstring>
#include <mutex>
#include <vector>

#include "kReportPictureCs.h"

namespace erdlss {

class ReportPicture {
 public:
  static constexpr uint32_t kWidth = 64, kHeight = 36, kBytes = kWidth * kHeight;

  // `scene` is in the unordered-access state and is left there. Changes the list's descriptor heap, compute root signature
  // and pipeline: the caller restores them, as after NGX.
  bool Record(ID3D12GraphicsCommandList* list, ID3D12Resource* scene, uint64_t frame) {
    std::lock_guard lock(mutex_);
    if (failed_ || list == nullptr || scene == nullptr) return false;
    const D3D12_RESOURCE_DESC desc = scene->GetDesc();
    const DXGI_FORMAT format = ViewFormat(desc.Format);
    if (format == DXGI_FORMAT_UNKNOWN) return false;
    if (pipeline_ == nullptr && !Create(list)) {
      Release();
      failed_ = true;
      return false;
    }
    Slot& slot = slots_[next_];
    const uint32_t index = next_;
    next_ = (next_ + 1) % kSlots;

    D3D12_SHADER_RESOURCE_VIEW_DESC view = {};
    view.Format = format;
    view.ViewDimension = D3D12_SRV_DIMENSION_TEXTURE2D;
    view.Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING;
    view.Texture2D.MipLevels = 1;
    D3D12_CPU_DESCRIPTOR_HANDLE cpu = heap_->GetCPUDescriptorHandleForHeapStart();
    D3D12_GPU_DESCRIPTOR_HANDLE gpu = heap_->GetGPUDescriptorHandleForHeapStart();
    cpu.ptr += static_cast<SIZE_T>(index) * step_;
    gpu.ptr += static_cast<UINT64>(index) * step_;
    device_->CreateShaderResourceView(scene, &view, cpu);

    Transition(list, scene, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
    ID3D12DescriptorHeap* const heaps[] = {heap_.Get()};
    list->SetDescriptorHeaps(1, heaps);
    list->SetComputeRootSignature(root_.Get());
    list->SetPipelineState(pipeline_.Get());
    const uint32_t size[2] = {static_cast<uint32_t>(desc.Width), desc.Height};
    list->SetComputeRoot32BitConstants(0, 2, size, 0);
    list->SetComputeRootDescriptorTable(1, gpu);
    list->SetComputeRootUnorderedAccessView(2, tiles_->GetGPUVirtualAddress() + index * kStride);
    list->Dispatch(2, 9, 1);
    Transition(list, scene, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    Transition(list, tiles_.Get(), D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
    list->CopyBufferRegion(readback_.Get(), index * kStride, tiles_.Get(), index * kStride, kBytes);
    Transition(list, tiles_.Get(), D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    slot = {frame, true};
    return true;
  }

  // Calls take(frame, bytes) for the pictures the GPU has finished: those at least kLate frames old.
  template <class Take>
  void Collect(uint64_t frame, Take take) {
    std::lock_guard lock(mutex_);
    if (mapped_ == nullptr) return;
    for (uint32_t i = 0; i < kSlots; ++i) {
      const uint32_t index = (next_ + i) % kSlots;  // oldest first
      Slot& slot = slots_[index];
      if (!slot.used || frame < slot.frame + kLate) continue;
      slot.used = false;
      take(slot.frame, mapped_ + index * kStride);
    }
  }

  // The GPU has to be idle.
  void Shutdown() {
    std::lock_guard lock(mutex_);
    Release();
    failed_ = false;
  }

  bool failed() const { return failed_; }

  // How a colour texture is read; unknown for the others.
  static DXGI_FORMAT ViewFormat(DXGI_FORMAT format) {
    switch (format) {
      case DXGI_FORMAT_R11G11B10_FLOAT:
      case DXGI_FORMAT_R16G16B16A16_FLOAT:
      case DXGI_FORMAT_R10G10B10A2_UNORM:
      case DXGI_FORMAT_R8G8B8A8_UNORM: return format;
      case DXGI_FORMAT_R16G16B16A16_TYPELESS: return DXGI_FORMAT_R16G16B16A16_FLOAT;
      case DXGI_FORMAT_R10G10B10A2_TYPELESS: return DXGI_FORMAT_R10G10B10A2_UNORM;
      case DXGI_FORMAT_R8G8B8A8_TYPELESS: return DXGI_FORMAT_R8G8B8A8_UNORM;
      default: return DXGI_FORMAT_UNKNOWN;
    }
  }

 private:
  static constexpr uint32_t kSlots = 12, kLate = 6;
  static constexpr uint64_t kStride = 2560;  // kBytes, rounded up to 256

  struct Slot {
    uint64_t frame = 0;
    bool used = false;
  };

  static void Transition(ID3D12GraphicsCommandList* list, ID3D12Resource* resource, D3D12_RESOURCE_STATES before,
                         D3D12_RESOURCE_STATES after) {
    D3D12_RESOURCE_BARRIER barrier = {};
    barrier.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    barrier.Transition = {resource, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, before, after};
    list->ResourceBarrier(1, &barrier);
  }

  bool Buffer(D3D12_HEAP_TYPE type, D3D12_RESOURCE_FLAGS flags, D3D12_RESOURCE_STATES state, ID3D12Resource** out) {
    D3D12_HEAP_PROPERTIES heap = {};
    heap.Type = type;
    D3D12_RESOURCE_DESC desc = {};
    desc.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    desc.Width = kSlots * kStride;
    desc.Height = desc.DepthOrArraySize = desc.MipLevels = 1;
    desc.SampleDesc.Count = 1;
    desc.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    desc.Flags = flags;
    return SUCCEEDED(device_->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, &desc, state, nullptr, IID_PPV_ARGS(out)));
  }

  bool Create(ID3D12GraphicsCommandList* list) {
    if (FAILED(list->GetDevice(IID_PPV_ARGS(&device_)))) return false;
    D3D12_DESCRIPTOR_RANGE range = {D3D12_DESCRIPTOR_RANGE_TYPE_SRV, 1, 0, 0, 0};
    D3D12_ROOT_PARAMETER params[3] = {};
    params[0].ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS;
    params[0].Constants = {0, 0, 2};
    params[1].ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE;
    params[1].DescriptorTable = {1, &range};
    params[2].ParameterType = D3D12_ROOT_PARAMETER_TYPE_UAV;
    const D3D12_ROOT_SIGNATURE_DESC signature = {3, params, 0, nullptr, D3D12_ROOT_SIGNATURE_FLAG_NONE};
    Microsoft::WRL::ComPtr<ID3DBlob> blob;
    if (FAILED(D3D12SerializeRootSignature(&signature, D3D_ROOT_SIGNATURE_VERSION_1, &blob, nullptr)) ||
        FAILED(device_->CreateRootSignature(0, blob->GetBufferPointer(), blob->GetBufferSize(), IID_PPV_ARGS(&root_))))
      return false;
    D3D12_DESCRIPTOR_HEAP_DESC heap = {D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV, kSlots,
                                       D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE, 0};
    if (FAILED(device_->CreateDescriptorHeap(&heap, IID_PPV_ARGS(&heap_)))) return false;
    step_ = device_->GetDescriptorHandleIncrementSize(heap.Type);
    void* mapped = nullptr;
    if (!Buffer(D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                &tiles_) ||
        !Buffer(D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_FLAG_NONE, D3D12_RESOURCE_STATE_COPY_DEST, &readback_) ||
        FAILED(readback_->Map(0, nullptr, &mapped)))
      return false;
    mapped_ = static_cast<const uint8_t*>(mapped);
    D3D12_COMPUTE_PIPELINE_STATE_DESC pipeline = {};
    pipeline.pRootSignature = root_.Get();
    pipeline.CS = {kReportPictureCs, sizeof(kReportPictureCs)};
    return SUCCEEDED(device_->CreateComputePipelineState(&pipeline, IID_PPV_ARGS(&pipeline_)));
  }

  void Release() {
    mapped_ = nullptr;
    pipeline_.Reset();
    root_.Reset();
    heap_.Reset();
    tiles_.Reset();
    readback_.Reset();
    device_.Reset();
    for (Slot& slot : slots_) slot = {};
    next_ = 0;
  }

  std::mutex mutex_;
  Microsoft::WRL::ComPtr<ID3D12Device> device_;
  Microsoft::WRL::ComPtr<ID3D12RootSignature> root_;
  Microsoft::WRL::ComPtr<ID3D12PipelineState> pipeline_;
  Microsoft::WRL::ComPtr<ID3D12DescriptorHeap> heap_;
  Microsoft::WRL::ComPtr<ID3D12Resource> tiles_, readback_;
  const uint8_t* mapped_ = nullptr;
  Slot slots_[kSlots];
  uint32_t next_ = 0, step_ = 0;
  bool failed_ = false;
};

}  // namespace erdlss
