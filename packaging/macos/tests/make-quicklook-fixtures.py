#!/usr/bin/env python3
import struct
import sys
import zipfile
from pathlib import Path

base, zip64, malformed, oversized, multi_disk, bad_zip64, encrypted, gbk_zip = map(
    Path, sys.argv[1:]
)
with zipfile.ZipFile(base, "w") as archive:
    archive.writestr("readme.txt", "preview only")
    archive.writestr("資料/數據.csv", "x,y\n1,2")
    archive.writestr("unsafe <tag> & name.txt", "<script>not rendered</script>")

raw = base.read_bytes()
eocd = raw.rfind(b"PK\x05\x06")
if eocd < 0:
    raise SystemExit("failed to find ZIP end record")
count = struct.unpack_from("<H", raw, eocd + 10)[0]
central_size = struct.unpack_from("<I", raw, eocd + 12)[0]
central_offset = struct.unpack_from("<I", raw, eocd + 16)[0]
zip64_record = struct.pack(
    "<IQHHIIQQQQ",
    0x06064B50,
    44,
    45,
    45,
    0,
    0,
    count,
    count,
    central_size,
    central_offset,
)
locator = struct.pack("<IIQI", 0x07064B50, 0, eocd, 1)
legacy_eocd = bytearray(raw[eocd:])
struct.pack_into("<HHII", legacy_eocd, 8, 0xFFFF, 0xFFFF, 0xFFFFFFFF, 0xFFFFFFFF)
zip64.write_bytes(raw[:eocd] + zip64_record + locator + legacy_eocd)

damaged = bytearray(raw)
damaged[central_offset : central_offset + 4] = b"BAD!"
malformed.write_bytes(damaged)

large_metadata = bytearray(raw)
struct.pack_into("<I", large_metadata, eocd + 12, 16 * 1024 * 1024 + 1)
oversized.write_bytes(large_metadata)

multiple_disk = bytearray(raw)
struct.pack_into("<H", multiple_disk, eocd + 4, 1)
multi_disk.write_bytes(multiple_disk)

bad_record = bytearray(zip64.read_bytes())
zip64_eocd = bad_record.rfind(b"PK\x06\x06")
if zip64_eocd < 0:
    raise SystemExit("failed to find ZIP64 end record")
struct.pack_into("<Q", bad_record, zip64_eocd + 4, 1 << 40)
bad_zip64.write_bytes(bad_record)

encrypted_entry = bytearray(raw)
name_start = central_offset + 46
if encrypted_entry[name_start : name_start + len(b"readme.txt")] != b"readme.txt":
    raise SystemExit("expected the first central-directory entry to be readme.txt")
flags = struct.unpack_from("<H", encrypted_entry, central_offset + 8)[0]
struct.pack_into("<H", encrypted_entry, central_offset + 8, flags | 1)
encrypted.write_bytes(encrypted_entry)

# Build a legacy Windows-style GBK ZIP without the UTF-8 flag bit (bit 11 = 0).
def write_raw_zip(dest: Path, raw_entries: list[tuple[bytes, bytes]]) -> None:
    local_parts = bytearray()
    central_parts = bytearray()
    for raw_name, payload in raw_entries:
        offset = len(local_parts)
        crc = zipfile.zlib.crc32(payload) & 0xFFFFFFFF
        local_parts += struct.pack(
            "<IHHHHHIIIHH",
            0x04034B50,
            20,
            0,
            0,
            0,
            0,
            crc,
            len(payload),
            len(payload),
            len(raw_name),
            0,
        )
        local_parts += raw_name + payload
        central_parts += struct.pack(
            "<IHHHHHHIIIHHHHHII",
            0x02014B50,
            20,
            20,
            0,
            0,
            0,
            0,
            crc,
            len(payload),
            len(payload),
            len(raw_name),
            0,
            0,
            0,
            0,
            0,
            offset,
        )
        central_parts += raw_name
    eocd_rec = struct.pack(
        "<IHHHHIIH",
        0x06054B50,
        0,
        0,
        len(raw_entries),
        len(raw_entries),
        len(central_parts),
        len(local_parts),
        0,
    )
    dest.write_bytes(bytes(local_parts + central_parts + eocd_rec))

write_raw_zip(
    gbk_zip,
    [
        ("中文目录/测试报告.txt".encode("gbk"), b"gbk payload"),
        ("中文目录/财务明细.csv".encode("gbk"), b"a,b\n1,2"),
    ],
)
