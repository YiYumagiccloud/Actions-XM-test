// Optional DLSS-RR responsivity mask. The wind resolve writes visibility at the
// allocation size of the motion buffer. RR consumes a signed render-size hint.
// SPDX-License-Identifier: MIT
#pragma once

#include <reshade.hpp>
#include "kFoliageCs.h"

namespace erdlss::foliage {
using namespace reshade::api;

struct Hint {
  pipeline_layout layout = {};
  pipeline filter = {};
  resource coverage = {}, hint = {};
  resource_view rtv = {}, mask = {}, hint_view = {};
  uint32_t width = 0, height = 0, hint_w = 0, hint_h = 0;
  bool failed = false;

  template <class Retire>
  void ReleaseHint(device* dev, Retire retire) {
    if (hint_view != 0) dev->destroy_resource_view(hint_view);
    if (hint != 0) retire(hint);
    hint = {};
    hint_view = {};
    hint_w = hint_h = 0;
  }

  // push_descriptors copies CPU descriptors. Retire their backing resources with
  // the associated NGX output so a resize cannot free textures still in flight.
  template <class Retire>
  void ReleaseTextures(device* dev, Retire retire) {
    ReleaseHint(dev, retire);
    if (rtv != 0) dev->destroy_resource_view(rtv);
    if (mask != 0) dev->destroy_resource_view(mask);
    if (coverage != 0) retire(coverage);
    rtv = mask = {};
    coverage = {};
    width = height = 0;
  }

  void Shutdown(device* dev) {
    ReleaseTextures(dev, [dev](resource r) { dev->destroy_resource(r); });
    if (filter != 0) dev->destroy_pipeline(filter);
    if (layout != 0) dev->destroy_pipeline_layout(layout);
    *this = {};
  }

  bool Init(device* dev, uint32_t w, uint32_t h) {
    const pipeline_layout_param params[] = {
        constant_range{0, 0, 0, 3, shader_stage::compute},
        descriptor_range{0, 0, 0, 3, shader_stage::compute, 1, descriptor_type::texture_shader_resource_view},
        descriptor_range{0, 0, 0, 1, shader_stage::compute, 1, descriptor_type::texture_unordered_access_view},
    };
    shader_desc cs = {};
    cs.code = kFoliageCs;
    cs.code_size = sizeof(kFoliageCs);
    const pipeline_subobject shader = {pipeline_subobject_type::compute_shader, 1, &cs};
    if (filter == 0 && (!dev->create_pipeline_layout(3, params, &layout) ||
                        !dev->create_pipeline(layout, 1, &shader, &filter)))
      return false;
    constexpr auto srv = resource_usage::shader_resource;
    constexpr auto rt = resource_usage::render_target;
    const auto view = resource_view_desc(format::r8_unorm);
    if (!dev->create_resource(resource_desc(w, h, 1, 1, format::r8_unorm, 1, memory_heap::default_, rt | srv),
                              nullptr, rt, &coverage) ||
        !dev->create_resource_view(coverage, rt, view, &rtv) ||
        !dev->create_resource_view(coverage, srv, view, &mask))
      return false;
    dev->set_resource_name(coverage, "EldenRingDLSS wind coverage");
    width = w;
    height = h;
    return true;
  }

  template <class Retire>
  bool EnsureHint(device* dev, uint32_t w, uint32_t h, Retire retire) {
    if (failed || !w || !h || w > width || h > height) return false;
    if (hint_view != 0 && hint_w == w && hint_h == h) return true;
    ReleaseHint(dev, retire);
    constexpr auto uav = resource_usage::unordered_access;
    const resource_desc desc(w, h, 1, 1, format::r16_float, 1, memory_heap::default_,
                             uav | resource_usage::shader_resource | resource_usage::copy_source);
    if (!dev->create_resource(desc, nullptr, uav, &hint) ||
        !dev->create_resource_view(hint, uav, resource_view_desc(format::r16_float), &hint_view)) {
      failed = true;
      reshade::log::message(reshade::log::level::warning,
                            "Could not allocate the RR responsivity mask. Continuing without it.");
      return false;
    }
    dev->set_resource_name(hint, "EldenRingDLSS RR responsivity");
    hint_w = w;
    hint_h = h;
    return true;
  }

  // Requires a successful resolve on this same list. Return the mask to UAV after NGX.
  bool Record(command_list* cmd, resource motion, resource stencil, float strength) const {
    if (!stencil.handle || !motion.handle || !hint_view.handle || !mask.handle || !(strength > 0 && strength <= 1))
      return false;
    auto* dev = cmd->get_device();
    const auto md = dev->get_resource_desc(motion);
    const auto sd = dev->get_resource_desc(stencil);
    if (md.texture.width != width || md.texture.height != height || md.texture.format != format::r16g16_float ||
        sd.texture.width != width || sd.texture.height != height || format_to_typeless(sd.texture.format) != format::r8_typeless)
      return false;
    constexpr auto srv = resource_usage::shader_resource;
    constexpr auto rt = resource_usage::render_target;
    resource_view views[] = {mask, {}, {}};
    if (!dev->create_resource_view(motion, srv, resource_view_desc(format::r16g16_float), &views[1])) return false;
    if (!dev->create_resource_view(stencil, srv, resource_view_desc(format::r8_uint), &views[2])) {
      dev->destroy_resource_view(views[1]);
      return false;
    }
    const struct {
      uint32_t w, h;
      float strength;
    } constants = {hint_w, hint_h, strength};
    cmd->barrier(coverage, rt, srv);
    cmd->bind_pipeline(pipeline_stage::all_compute, filter);
    cmd->push_constants(shader_stage::compute, layout, 0, 0, 3, &constants);
    cmd->push_descriptors(shader_stage::compute, layout, 1,
                          descriptor_table_update{{}, 0, 0, 3, descriptor_type::texture_shader_resource_view, views});
    cmd->push_descriptors(shader_stage::compute, layout, 2,
                          descriptor_table_update{{}, 0, 0, 1, descriptor_type::texture_unordered_access_view, &hint_view});
    cmd->dispatch((hint_w + 7) / 8, (hint_h + 7) / 8, 1);
    cmd->barrier(coverage, srv, rt);
    cmd->barrier(hint, resource_usage::unordered_access, srv);
    dev->destroy_resource_view(views[1]);
    dev->destroy_resource_view(views[2]);
    return true;
  }
};
}  // namespace erdlss::foliage
