// Which registers a compiled shader declares, read from its container (DXBC shader model 4 to 5.1, or DXIL). The game's
// descriptor tables have a slot for every register, and a slot the shader does not declare keeps whatever an earlier
// draw left in it: memory that may belong to another pass by now. Anything that edits or records what is bound to a draw
// asks here first.
// SPDX-License-Identifier: MIT

#pragma once

#include <cstddef>
#include <cstdint>
#include <cstring>

namespace erdlss {

// One bit per register of space 0: constant buffers b0-b31, textures and other shader resources t0-t63. `known` is false
// if the container could not be read.
struct ShaderRegisters {
  uint64_t textures = 0;
  uint32_t constants = 0;
  bool known = false;
  bool HasConstants(uint32_t reg) const { return known && reg < 32 && (constants >> reg & 1u) != 0; }
};

namespace shader_registers_detail {

constexpr uint32_t FourCc(const char (&name)[5]) {
  return static_cast<uint32_t>(static_cast<uint8_t>(name[0])) | static_cast<uint32_t>(static_cast<uint8_t>(name[1])) << 8 |
         static_cast<uint32_t>(static_cast<uint8_t>(name[2])) << 16 |
         static_cast<uint32_t>(static_cast<uint8_t>(name[3])) << 24;
}

inline uint32_t Word(const uint8_t* at) {
  uint32_t v;
  std::memcpy(&v, at, 4);
  return v;
}

inline void Add(ShaderRegisters* out, bool constants, uint32_t lower, uint32_t upper) {
  for (uint32_t reg = lower; reg < (constants ? 32u : 64u) && reg <= upper; ++reg)
    if (constants)
      out->constants |= 1u << reg;
    else
      out->textures |= uint64_t{1} << reg;
}

// Shader model 4 to 5.1: the declarations at the top of the token stream. An operand holds the register, or in 5.1 a
// range of registers, and there the declaration's last word is the space.
inline bool ReadTokens(const uint8_t* part, size_t size, ShaderRegisters* out) {
  if (size < 8) return false;
  const size_t words = Word(part + 4);
  if (words < 2 || words > size / 4) return false;
  for (size_t i = 2; i < words;) {
    const uint32_t token = Word(part + 4 * i), op = token & 0x7FF;
    const size_t length = op == 53 ? (i + 1 < words ? Word(part + 4 * (i + 1)) : 0) : token >> 24 & 0x7F;  // 53: custom data
    if (length == 0 || length > words - i) return false;
    const bool constants = op == 89, textures = op == 88 || op == 161 || op == 162;  // typed, raw and structured
    if ((constants || textures) && length >= 3) {
      const uint32_t dimensions = Word(part + 4 * (i + 1)) >> 20 & 3;
      if (dimensions != 3)
        Add(out, constants, Word(part + 4 * (i + 2)), Word(part + 4 * (i + 2)));
      else if (length >= 6 && Word(part + 4 * (i + length - 1)) == 0)
        Add(out, constants, Word(part + 4 * (i + 3)), Word(part + 4 * (i + 4)));
    }
    i += length;
  }
  return true;
}

// DXIL: the resource list of the pipeline state validation part, which D3D12 itself needs.
inline bool ReadValidation(const uint8_t* part, size_t size, ShaderRegisters* out) {
  if (size < 8) return false;
  const size_t info = Word(part);
  if (info > size - 8) return false;
  const size_t count = Word(part + 4 + info);
  if (count == 0) return true;
  size_t at = 8 + info;
  if (at + 4 > size) return false;
  const size_t stride = Word(part + at);
  at += 4;
  if (stride < 16 || stride > 256 || count > (size - at) / stride) return false;
  for (size_t i = 0; i < count; ++i, at += stride) {  // type, space, first and last register
    const uint32_t type = Word(part + at);            // 2: constant buffer; 3 to 5: typed, raw and structured resources
    if (type >= 2 && type <= 5 && Word(part + at + 4) == 0) Add(out, type == 2, Word(part + at + 8), Word(part + at + 12));
  }
  return true;
}

}  // namespace shader_registers_detail

inline ShaderRegisters DeclaredRegisters(const void* code, size_t size) {
  namespace d = shader_registers_detail;
  const auto* bytes = static_cast<const uint8_t*>(code);
  if (bytes == nullptr || size < 32 || d::Word(bytes) != d::FourCc("DXBC")) return {};
  const size_t parts = d::Word(bytes + 28);
  if (parts > 64 || 32 + 4 * parts > size) return {};
  for (size_t i = 0; i < parts; ++i) {
    const size_t at = d::Word(bytes + 32 + 4 * i);
    if (at > size || size - at < 8) return {};
    const uint32_t name = d::Word(bytes + at);
    const size_t length = d::Word(bytes + at + 4);
    if (length > size - at - 8) return {};
    const bool tokens = name == d::FourCc("SHEX") || name == d::FourCc("SHDR");
    if (!tokens && name != d::FourCc("PSV0")) continue;
    ShaderRegisters out;
    out.known = tokens ? d::ReadTokens(bytes + at + 8, length, &out) : d::ReadValidation(bytes + at + 8, length, &out);
    return out.known ? out : ShaderRegisters{};
  }
  return {};
}

}  // namespace erdlss
