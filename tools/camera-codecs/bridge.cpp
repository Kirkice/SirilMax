// SPDX-License-Identifier: GPL-3.0-or-later
// FFI over LibRaw and libheif only. No Siril engine code is linked.
#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <memory>
#include <new>
#include <libraw/libraw.h>
#include <heif.h>

namespace {
constexpr uint64_t max_pixels = 64ULL * 1024 * 1024;
struct Image {
    uint32_t width, height, stride, components;
    const uint8_t* data;
    uint64_t length;
    int64_t timestamp;
    float shutter, focal, aperture, iso, sensor_width;
    uint32_t raw_visible_width;
    char instrument[68], bayer[68];
};
struct Decoder {
    Image image{};
    libraw_data_t* raw = nullptr;
    heif_image* decoded = nullptr;
    ~Decoder() {
        if (decoded) heif_image_release(decoded);
        if (raw) libraw_close(raw);
    }
};

int raw_open(Decoder& owner, uint8_t* bytes, size_t length) {
    auto* raw = owner.raw = libraw_init(0);
    if (!raw) return 1;
    if (libraw_open_buffer(raw, bytes, length)) return 2;
    const auto count = uint64_t(raw->sizes.raw_width) * raw->sizes.raw_height;
    if (!count || count > max_pixels || libraw_unpack(raw)) return 2;
    auto& s = raw->rawdata.sizes;
    if (!raw->rawdata.raw_image || raw->rawdata.ioparams.fuji_width) return 3;
    auto& v = owner.image;
    v.width = raw->sizes.iwidth;
    v.height = raw->sizes.iheight;
    if (!v.width || !v.height || v.width + s.left_margin > raw->sizes.raw_width ||
        v.height + s.top_margin > raw->sizes.raw_height) return 3;
    v.stride = uint32_t(raw->sizes.raw_width) * 2;
    v.components = 1;
    auto offset = uint64_t(s.top_margin) * v.stride + uint64_t(s.left_margin) * 2;
    // Use the unpacked mosaic before any black subtraction or demosaicing.
    v.length = uint64_t(v.height - 1) * v.stride + 2ULL * v.width;
    if (offset + v.length > 2 * count || (s.raw_pitch && s.raw_pitch != v.stride)) return 3;
    v.data = reinterpret_cast<const uint8_t*>(raw->rawdata.raw_image) + offset;
    v.raw_visible_width = raw->sizes.width;
    v.timestamp = raw->other.timestamp;
    v.shutter = raw->other.shutter;
    v.focal = raw->other.focal_len;
    v.aperture = raw->other.aperture;
    v.iso = raw->other.iso_speed;
    std::snprintf(v.instrument, sizeof(v.instrument), "%s %s", raw->idata.make, raw->idata.model);
    switch (raw->lens.makernotes.CameraFormat) {
        case LIBRAW_FORMAT_APSC: v.sensor_width = !_strnicmp(raw->idata.make, "Canon", 5) ? 22.3f : 23.6f; break;
        case LIBRAW_FORMAT_FF: v.sensor_width = !_strnicmp(raw->idata.make, "Sony", 4) ? 35.6f : 36.0f; break;
        case LIBRAW_FORMAT_FT: v.sensor_width = 17.3f; break;
        case LIBRAW_FORMAT_APSH: v.sensor_width = 28.7f; break;
        case LIBRAW_FORMAT_1INCH: v.sensor_width = 13.2f; break;
        case LIBRAW_FORMAT_MF: v.sensor_width = 44.0f; break;
        default: break;
    }
    auto f = raw->idata.filters;
    if (f == 1) return 3; // Cannot represent a 16x16 mosaic in BAYERPAT.
    if (f) {
        int cols = f == 9 ? 6 : 2;
        int rows = f == 9 ? 6 : ((f ^ (f >> 16)) & 0xffff) ? 8 : ((f ^ (f >> 8)) & 0xff) ? 4 : 2;
        for (int y = 0; y < rows; ++y)
            for (int x = 0; x < cols; ++x) {
                int c = libraw_COLOR(raw, y, x);
                if (c < 0 || c > 3 || !raw->idata.cdesc[c]) return 3;
                v.bayer[y * cols + x] = raw->idata.cdesc[c];
            }
    }
    return 0;
}

int heif_open(Decoder& owner, const uint8_t* bytes, size_t length) {
    std::unique_ptr<heif_context, decltype(&heif_context_free)> ctx(heif_context_alloc(), heif_context_free);
    if (!ctx) return 1;
    heif_context_set_maximum_image_size_limit(ctx.get(), 16384);
    if (heif_context_read_from_memory_without_copy(ctx.get(), bytes, length, nullptr).code) return 2;
    heif_item_id id;
    if (heif_context_get_primary_image_ID(ctx.get(), &id).code) return 2;
    if (!heif_context_is_top_level_image_ID(ctx.get(), id) &&
        heif_context_get_list_of_top_level_image_IDs(ctx.get(), &id, 1) != 1) return 2;
    heif_image_handle* ptr = nullptr;
    if (heif_context_get_image_handle(ctx.get(), id, &ptr).code) return 2;
    std::unique_ptr<heif_image_handle, decltype(&heif_image_handle_release)> handle(ptr, heif_image_handle_release);
    int w = heif_image_handle_get_width(ptr), h = heif_image_handle_get_height(ptr);
    if (w < 1 || h < 1 || uint64_t(w) * h > max_pixels / 3) return 3;
    bool alpha = heif_image_handle_has_alpha_channel(ptr);
    if (heif_decode_image(ptr, &owner.decoded, heif_colorspace_RGB,
                          alpha ? heif_chroma_interleaved_RGBA : heif_chroma_interleaved_RGB, nullptr).code) return 2;
    auto& v = owner.image;
    int stride;
    v.data = heif_image_get_plane_readonly(owner.decoded, heif_channel_interleaved, &stride);
    w = heif_image_get_width(owner.decoded, heif_channel_interleaved);
    h = heif_image_get_height(owner.decoded, heif_channel_interleaved);
    if (!v.data || w < 1 || h < 1 || stride < int(alpha ? 4 : 3) * int64_t(w)) return 3;
    v.width = w; v.height = h; v.stride = stride; v.components = alpha ? 4 : 3;
    v.length = uint64_t(h) * stride;
    return 0;
}
}

extern "C" __declspec(dllexport) uint32_t siril_codec_abi() { return 0x534d0001; }
extern "C" __declspec(dllexport) int siril_codec_open(
        uint32_t kind, uint8_t* bytes, size_t length, Image* image, void** handle) {
    try {
        std::unique_ptr<Decoder> decoder(new Decoder());
        int status = kind == 1 ? raw_open(*decoder, bytes, length) : kind == 2 ? heif_open(*decoder, bytes, length) : 3;
        if (status) return status;
        *image = decoder->image;
        *handle = decoder.release();
        return 0;
    } catch (...) { return 1; }
}
extern "C" __declspec(dllexport) void siril_codec_close(void* handle) { delete static_cast<Decoder*>(handle); }
