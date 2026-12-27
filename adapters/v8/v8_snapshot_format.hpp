#ifndef GJS_V8_SNAPSHOT_FORMAT_HPP_
#define GJS_V8_SNAPSHOT_FORMAT_HPP_

#include <v8.h>

#include <cstddef>
#include <cstdint>
#include <cstring>
#include <string_view>
#include <vector>

namespace gjs_v8_snapshot {

constexpr char kMagic[8] = {'G', 'J', 'S', 'V', '8', 'S', 'N', '1'};
constexpr uint32_t kFormatVersion = 1u;
constexpr size_t kHeaderFixedBytes = 8u + 4u + 4u + 4u + 4u;  // 24 bytes

// Null-terminated external reference table shared by snapshot creation and
// isolate deserialization. Pure-JS snapshots require no native external refs.
inline constexpr intptr_t kExternalReferences[1] = {0};

inline uint32_t current_abi_flags() noexcept {
    uint32_t flags = 0u;
#ifdef V8_COMPRESS_POINTERS
    flags |= (1u << 0);
#endif
#ifdef V8_ENABLE_SANDBOX
    flags |= (1u << 1);
#endif
#ifdef V8_31BIT_SMIS_ON_64BIT_ARCH
    flags |= (1u << 2);
#endif
    flags |= (static_cast<uint32_t>(sizeof(void*)) & 0xFFu) << 8;
    return flags;
}

inline void write_le32(uint8_t* dst, uint32_t v) noexcept {
    dst[0] = static_cast<uint8_t>(v & 0xFFu);
    dst[1] = static_cast<uint8_t>((v >> 8) & 0xFFu);
    dst[2] = static_cast<uint8_t>((v >> 16) & 0xFFu);
    dst[3] = static_cast<uint8_t>((v >> 24) & 0xFFu);
}

inline uint32_t read_le32(const uint8_t* src) noexcept {
    return static_cast<uint32_t>(src[0]) |
           (static_cast<uint32_t>(src[1]) << 8) |
           (static_cast<uint32_t>(src[2]) << 16) |
           (static_cast<uint32_t>(src[3]) << 24);
}

enum class DecodeStatus {
    kOk = 0,
    kTooSmall,
    kBadMagic,
    kBadFormatVersion,
    kAbiMismatch,
    kVersionMismatch,
    kSizeMismatch,
};

struct SnapshotSlice {
    const char* data = nullptr;
    size_t size = 0;
};

// Pure encoder: packs magic + format version + ABI flags + V8::GetVersion() + raw blob.
inline std::vector<uint8_t> encode_container(std::string_view v8_version,
                                             uint32_t abi_flags,
                                             const char* raw_data,
                                             size_t raw_size) {
    const uint32_t ver_len = static_cast<uint32_t>(v8_version.size());
    const uint32_t blob_len = static_cast<uint32_t>(raw_size);

    std::vector<uint8_t> out;
    out.resize(kHeaderFixedBytes + ver_len + blob_len);

    std::memcpy(out.data(), kMagic, sizeof(kMagic));
    write_le32(out.data() + 8, kFormatVersion);
    write_le32(out.data() + 12, abi_flags);
    write_le32(out.data() + 16, ver_len);
    write_le32(out.data() + 20, blob_len);

    if (ver_len > 0) {
        std::memcpy(out.data() + kHeaderFixedBytes, v8_version.data(), ver_len);
    }
    if (blob_len > 0 && raw_data != nullptr) {
        std::memcpy(out.data() + kHeaderFixedBytes + ver_len, raw_data, blob_len);
    }
    return out;
}

// Pure decoder/validator: validates header, ABI flags, exact V8::GetVersion(), and bounds.
inline DecodeStatus decode_container(const uint8_t* bytes,
                                     size_t len,
                                     std::string_view expected_v8_version,
                                     uint32_t expected_abi_flags,
                                     SnapshotSlice* out_slice) noexcept {
    if (!bytes || !out_slice || len < kHeaderFixedBytes) {
        return DecodeStatus::kTooSmall;
    }
    if (std::memcmp(bytes, kMagic, sizeof(kMagic)) != 0) {
        return DecodeStatus::kBadMagic;
    }
    const uint32_t fmt_ver = read_le32(bytes + 8);
    if (fmt_ver != kFormatVersion) {
        return DecodeStatus::kBadFormatVersion;
    }
    const uint32_t abi_flags = read_le32(bytes + 12);
    if (abi_flags != expected_abi_flags) {
        return DecodeStatus::kAbiMismatch;
    }
    const uint32_t ver_len = read_le32(bytes + 16);
    const uint32_t blob_len = read_le32(bytes + 20);
    if (blob_len == 0 || kHeaderFixedBytes + static_cast<size_t>(ver_len) +
                             static_cast<size_t>(blob_len) != len) {
        return DecodeStatus::kSizeMismatch;
    }
    std::string_view stored_version(
        reinterpret_cast<const char*>(bytes + kHeaderFixedBytes), ver_len);
    if (stored_version != expected_v8_version) {
        return DecodeStatus::kVersionMismatch;
    }

    out_slice->data =
        reinterpret_cast<const char*>(bytes + kHeaderFixedBytes + ver_len);
    out_slice->size = blob_len;
    return DecodeStatus::kOk;
}

}  // namespace gjs_v8_snapshot

#endif  // GJS_V8_SNAPSHOT_FORMAT_HPP_
