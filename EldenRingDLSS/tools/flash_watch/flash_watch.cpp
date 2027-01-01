// Records every frame the primary display shows as a 120x67 thumbnail, to find one-frame flashes (generated frames
// included). The image is reduced on the GPU, so the recording keeps up at 240 Hz and 4K.
//
//   flash_watch <out.bin> <seconds>
//   flash_watch --moments <folder> <seconds> [process.exe]
//
// The second form keeps the last seconds in memory while the process (eldenring.exe) runs. Each time the add-on has saved
// its own part (ProblemReport=2 in its ini, F8) it writes moment_<time>_screen.bin and .start, then beeps.
//
// Output: "FLSH", width, height, count (u32 each), then per frame: present time in seconds (f64), frames the display
// showed since the last record (u32, above 1 means some were missed), padding (u32), width*height BGRA pixels.
// analyze.py reads it.
#include <d3d11.h>
#include <dxgi1_6.h>
#include <windows.h>
#include <tlhelp32.h>
#include <wrl/client.h>

#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <deque>
#include <memory>
#include <string>
#include <thread>
#include <vector>

using Microsoft::WRL::ComPtr;

namespace {

constexpr UINT kMip = 5;

[[noreturn]] void Fail(const char* what, HRESULT hr) {
  std::fprintf(stderr, "%s failed: 0x%08lx\n", what, static_cast<unsigned long>(hr));
  std::exit(1);
}

void Check(HRESULT hr, const char* what) {
  if (FAILED(hr)) Fail(what, hr);
}

struct Pending {
  ComPtr<ID3D11Texture2D> staging;
  double time;
  uint32_t shown;
};

using Record = std::shared_ptr<const std::vector<uint8_t>>;  // one frame as it is stored

bool Save(const std::string& path, UINT width, UINT height, const std::deque<Record>& records) {
  std::FILE* file = nullptr;
  if (fopen_s(&file, path.c_str(), "wb") != 0 || file == nullptr) return false;
  const uint32_t header[3] = {width, height, static_cast<uint32_t>(records.size())};
  bool ok = std::fwrite("FLSH", 1, 4, file) == 4 && std::fwrite(header, 4, 3, file) == 3;
  for (const Record& r : records) ok = ok && std::fwrite(r->data(), 1, r->size(), file) == r->size();
  return std::fclose(file) == 0 && ok;
}

bool Running(const char* process) {
  const HANDLE snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
  if (snapshot == INVALID_HANDLE_VALUE) return true;
  PROCESSENTRY32 entry = {sizeof(entry)};
  bool found = false;
  for (BOOL more = Process32First(snapshot, &entry); more && !found; more = Process32Next(snapshot, &entry))
    found = _stricmp(entry.szExeFile, process) == 0;
  CloseHandle(snapshot);
  return found;
}

}  // namespace

int main(int argc, char** argv) {
  const bool moments = argc >= 4 && std::strcmp(argv[1], "--moments") == 0;
  if (moments ? argc > 5 : argc != 3) {
    std::fprintf(stderr, "flash_watch <out.bin> <seconds>\nflash_watch --moments <folder> <seconds> [process.exe]\n");
    return 1;
  }
  const double seconds = std::atof(argv[moments ? 3 : 2]);
  const char* const process = argc == 5 ? argv[4] : "eldenring.exe";
  if (seconds <= 0 || seconds > 120) {
    std::fprintf(stderr, "1 to 120 seconds\n");
    return 1;
  }
  SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
  SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);

  ComPtr<ID3D11Device> device;
  ComPtr<ID3D11DeviceContext> context;
  Check(D3D11CreateDevice(nullptr, D3D_DRIVER_TYPE_HARDWARE, nullptr, 0, nullptr, 0, D3D11_SDK_VERSION, &device, nullptr,
                          &context),
        "D3D11CreateDevice");
  ComPtr<IDXGIDevice> dxgi;
  Check(device.As(&dxgi), "IDXGIDevice");
  dxgi->SetGPUThreadPriority(7);  // a refusal only costs missed frames, which are counted
  ComPtr<IDXGIAdapter> adapter;
  Check(dxgi->GetAdapter(&adapter), "GetAdapter");
  ComPtr<IDXGIOutput> output;
  Check(adapter->EnumOutputs(0, &output), "EnumOutputs");
  ComPtr<IDXGIOutput1> output1;
  Check(output.As(&output1), "IDXGIOutput1");
  ComPtr<IDXGIOutputDuplication> duplication;
  // The game changes the display mode while it starts, so moments wait for the screen to come back.
  const auto connect = [&] {
    duplication.Reset();
    HRESULT hr = output1->DuplicateOutput(device.Get(), &duplication);
    for (int i = 0; moments && FAILED(hr) && i < 240; ++i) {
      Sleep(250);
      hr = output1->DuplicateOutput(device.Get(), &duplication);
    }
    Check(hr, "DuplicateOutput");
  };
  connect();
  const HANDLE save = moments ? CreateEventW(nullptr, FALSE, FALSE, L"Local\\ERDLSS_Moment") : nullptr;
  if (moments && save == nullptr) Fail("CreateEvent", HRESULT_FROM_WIN32(GetLastError()));
  bool seen = false;       // the process has been running
  double next_look = 0;    // for the process

  LARGE_INTEGER frequency, now;
  QueryPerformanceFrequency(&frequency);
  QueryPerformanceCounter(&now);
  const double start = static_cast<double>(now.QuadPart) / frequency.QuadPart;
  std::printf("start %.6f\n", start);  // the clock of the add-on's "lightwatch"
  const auto elapsed = [&] {
    QueryPerformanceCounter(&now);
    return static_cast<double>(now.QuadPart) / frequency.QuadPart - start;
  };

  ComPtr<ID3D11Texture2D> reduced;
  ComPtr<ID3D11ShaderResourceView> view;
  D3D11_TEXTURE2D_DESC small_desc = {};
  std::vector<ComPtr<ID3D11Texture2D>> free_list;
  std::deque<Pending> pending;
  std::deque<Record> records;
  std::deque<double> times;

  const auto drain = [&](size_t keep) {
    while (pending.size() > keep) {
      Pending& p = pending.front();
      D3D11_MAPPED_SUBRESOURCE map;
      Check(context->Map(p.staging.Get(), 0, D3D11_MAP_READ, 0, &map), "Map");
      const size_t row = small_desc.Width * 4;
      std::vector<uint8_t> record(16 + row * small_desc.Height);  // the padding stays 0
      std::memcpy(&record[0], &p.time, 8);
      std::memcpy(&record[8], &p.shown, 4);
      for (UINT y = 0; y < small_desc.Height; ++y)
        std::memcpy(&record[16 + y * row], static_cast<const uint8_t*>(map.pData) + y * map.RowPitch, row);
      records.push_back(std::make_shared<const std::vector<uint8_t>>(std::move(record)));
      times.push_back(p.time);
      while (moments && times.front() < times.back() - seconds) records.pop_front(), times.pop_front();
      context->Unmap(p.staging.Get(), 0);
      free_list.push_back(std::move(p.staging));
      pending.pop_front();
    }
  };

  while (moments || elapsed() < seconds) {
    if (moments && elapsed() >= next_look) {
      next_look = elapsed() + 2;
      const bool running = Running(process);
      if (!running && (seen || elapsed() > 120)) break;
      seen = seen || running;
    }
    if (moments && WaitForSingleObject(save, 0) == WAIT_OBJECT_0) {
      drain(0);
      SYSTEMTIME t;
      GetLocalTime(&t);
      char name[40];
      std::snprintf(name, sizeof(name), "\\moment_%02u%02u%02u_screen", t.wHour, t.wMinute, t.wSecond);
      std::thread([records, start, path = std::string(argv[2]) + name, w = small_desc.Width, h = small_desc.Height] {
        bool ok = !records.empty() && Save(path + ".bin", w, h, records);
        std::FILE* file = nullptr;
        if (ok && fopen_s(&file, (path + ".start").c_str(), "w") == 0) {
          std::fprintf(file, "start %.6f\n", start);
          std::fclose(file);
        } else {
          ok = false;
        }
        MessageBeep(ok ? MB_OK : MB_ICONHAND);
        std::printf("%s: %zu frames\n", ok ? path.c_str() : "NOT saved", records.size());
        std::fflush(stdout);
      }).detach();
    }
    DXGI_OUTDUPL_FRAME_INFO info;
    ComPtr<IDXGIResource> resource;
    const HRESULT hr = duplication->AcquireNextFrame(50, &info, &resource);
    if (hr == DXGI_ERROR_WAIT_TIMEOUT) continue;
    if (hr == DXGI_ERROR_ACCESS_LOST && moments) {
      drain(0);
      records.clear();
      times.clear();
      reduced.Reset();
      view.Reset();
      free_list.clear();
      connect();
      continue;
    }
    if (hr == DXGI_ERROR_ACCESS_LOST) {
      std::fprintf(stderr, "The display mode changed at %.2f s; stopped there.\n", elapsed());
      break;
    }
    Check(hr, "AcquireNextFrame");
    if (info.LastPresentTime.QuadPart == 0) {  // only the mouse moved
      duplication->ReleaseFrame();
      continue;
    }
    ComPtr<ID3D11Texture2D> frame;
    Check(resource.As(&frame), "frame texture");
    if (!reduced) {
      D3D11_TEXTURE2D_DESC desc;
      frame->GetDesc(&desc);
      desc.MipLevels = kMip + 1;
      desc.BindFlags = D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE;
      desc.MiscFlags = D3D11_RESOURCE_MISC_GENERATE_MIPS;
      desc.Usage = D3D11_USAGE_DEFAULT;
      desc.CPUAccessFlags = 0;
      Check(device->CreateTexture2D(&desc, nullptr, &reduced), "CreateTexture2D");
      Check(device->CreateShaderResourceView(reduced.Get(), nullptr, &view), "CreateShaderResourceView");
      small_desc = desc;
      small_desc.Width = desc.Width >> kMip;
      small_desc.Height = desc.Height >> kMip;
      small_desc.MipLevels = 1;
      small_desc.BindFlags = 0;
      small_desc.MiscFlags = 0;
      small_desc.Usage = D3D11_USAGE_STAGING;
      small_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
    }
    context->CopySubresourceRegion(reduced.Get(), 0, 0, 0, 0, frame.Get(), 0, nullptr);
    duplication->ReleaseFrame();
    context->GenerateMips(view.Get());
    Pending p;
    if (free_list.empty()) {
      Check(device->CreateTexture2D(&small_desc, nullptr, &p.staging), "staging texture");
    } else {
      p.staging = std::move(free_list.back());
      free_list.pop_back();
    }
    context->CopySubresourceRegion(p.staging.Get(), 0, 0, 0, 0, reduced.Get(), kMip, nullptr);
    context->Flush();
    p.time = static_cast<double>(info.LastPresentTime.QuadPart) / frequency.QuadPart - start;
    p.shown = info.AccumulatedFrames;
    pending.push_back(std::move(p));
    drain(6);
  }
  if (moments) {
    Sleep(1500);  // a save may still be writing
    return 0;
  }
  drain(0);
  if (!Save(argv[1], small_desc.Width, small_desc.Height, records)) {
    std::fprintf(stderr, "Could not write %s\n", argv[1]);
    return 1;
  }
  std::printf("%zu frames\n", records.size());
  return 0;
}
