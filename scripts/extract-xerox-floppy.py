#!/usr/bin/env python3
"""Extract files from Xerox floppy images.

This is a Python port of Darrel Van Buer's extractXeroxFloppy.c, extended
for XGV-PC 1.44 MB 3.5" floppy images.  XGV-PC images use 512-byte sectors
throughout, so Xerox's one-based logical page numbers map directly to
``(page - 1) * 512`` byte offsets.  The legacy mixed-density track-zero
layout produced by the original DMK raw images is also supported.

Original: https://bitsavers.org/bits/Xerox/8010/extractXeroxFloppy.zip
"""

from __future__ import annotations

import argparse
import os
import re
import sys
from dataclasses import dataclass
from datetime import datetime, timezone
from pathlib import Path

SECTOR_SIZE = 512
PSECTOR_SEAL = 0xC30C
FILE_LIST_SEAL = 0xB2CB
PROPERTY_PAGE_SEAL = 0xAAAA
TYPE_FILE_LIST = 0x0806
TYPE_FILE = 0x0804
TYPE_DIRECTORY = 0x0801
XEROX_UNIX_EPOCH_DELTA = 2177452800


class FormatError(ValueError):
    pass


@dataclass
class Geometry:
    name: str
    psector_offset: int
    tracks: int
    heads: int
    sectors: int
    fudge: int

    def page_offset(self, page: int) -> int:
        if self.name == "xgv-pc":
            return (page - 1) * SECTOR_SIZE
        return page * SECTOR_SIZE - self.fudge


@dataclass
class FileEntry:
    index: int
    entry_type: int
    page: int
    allocated_pages: int


def xerox_long(data: bytes) -> int:
    """Decode a Xerox long integer: low 16-bit word first, each big-endian."""
    if len(data) != 4:
        raise ValueError("xerox_long requires exactly four bytes")
    return (data[0] << 8) + data[1] + (data[2] << 24) + (data[3] << 16)


def xerox_time(data: bytes) -> int:
    return xerox_long(data) - XEROX_UNIX_EPOCH_DELTA


def fmt_time(timestamp: int) -> str:
    try:
        return datetime.fromtimestamp(timestamp, timezone.utc).strftime("%Y-%m-%d %H:%M:%S UTC")
    except (OverflowError, OSError, ValueError):
        return f"Xerox time {timestamp + XEROX_UNIX_EPOCH_DELTA}"


def read_psector(image: bytes, offset: int) -> bytes | None:
    sector = image[offset : offset + 128]
    if len(sector) == 128 and int.from_bytes(sector[0:2], "big") == PSECTOR_SEAL:
        return sector
    return None


def detect_geometry(image: bytes, requested: str) -> Geometry:
    candidates: list[tuple[str, int]] = []
    if requested in ("auto", "xgv-pc"):
        candidates.append(("xgv-pc", 4096))
    if requested in ("auto", "legacy"):
        candidates.append(("legacy", 1024))

    for kind, offset in candidates:
        psector = read_psector(image, offset)
        if psector is None:
            continue
        tracks = psector[5]
        heads = psector[7]
        sectors = psector[9]
        if heads != 2:
            raise FormatError(f"not a two-sided Xerox floppy image (heads={heads})")
        if kind == "xgv-pc":
            if sectors != 18:
                raise FormatError(f"XGV-PC image has {sectors} sectors/track, expected 18")
            return Geometry(kind, offset, tracks, heads, sectors, SECTOR_SIZE)
        if sectors == 15:
            sectors_t0 = 26  # 8-inch 1.2 MB
        elif sectors == 9:
            sectors_t0 = 16  # 5.25-inch 360 kB
        else:
            raise FormatError(f"unsupported legacy format with {sectors} sectors/track")
        fudge = 1024 * sectors - 384 * sectors_t0 + SECTOR_SIZE
        return Geometry(kind, offset, tracks, heads, sectors, fudge)

    if requested == "xgv-pc":
        raise FormatError("missing XGV-PC psector9 seal at byte 4096")
    if requested == "legacy":
        raise FormatError("missing legacy psector9 seal at byte 1024")
    if len(image) >= SECTOR_SIZE and image[0] in (0xE9, 0xEB) and image[510:512] == b"\x55\xaa":
        raise FormatError("PC DOS/OS/2 FAT diskette, not a Xerox floppy filesystem")
    raise FormatError("missing psector9 seal; not a recognized Xerox floppy image")


def extract_file_entries(image: bytes, geometry: Geometry, psector: bytes) -> tuple[list[FileEntry], bytes]:
    file_list_page = int.from_bytes(psector[10:12], "big")
    file_list_pages = psector[17]
    if file_list_pages == 0:
        raise FormatError("psector9 says the file list is zero pages long")

    offset = geometry.page_offset(file_list_page)
    size = file_list_pages * SECTOR_SIZE
    file_list = image[offset : offset + size]
    if len(file_list) != size:
        raise FormatError("incomplete file list read")
    if int.from_bytes(file_list[0:2], "big") != FILE_LIST_SEAL:
        raise FormatError("file-list seal is wrong")

    num_files = int.from_bytes(file_list[4:6], "big")
    max_files = int.from_bytes(file_list[6:8], "big")
    if num_files > max_files or 8 + num_files * 10 > len(file_list):
        raise FormatError(f"implausible file count {num_files} (max {max_files})")

    entries = []
    for index in range(num_files):
        record = file_list[8 + index * 10 : 18 + index * 10]
        entries.append(
            FileEntry(
                index=index,
                entry_type=int.from_bytes(record[4:6], "big"),
                page=int.from_bytes(record[6:8], "big"),
                allocated_pages=int.from_bytes(record[8:10], "big"),
            )
        )
    return entries, file_list


def output_components(raw_name: bytes) -> list[str]:
    """Convert Xerox separators to safe relative path components."""
    name = raw_name.decode("latin-1").replace(";", ".").replace("<", "")
    # Xerox uses '>' as a directory terminator; accept native separators too.
    pieces = re.split(r"[>/\\]+", name)
    safe: list[str] = []
    for piece in pieces:
        piece = piece.strip("\x00")
        if not piece or piece in (".", ".."):
            continue
        piece = piece.replace("\x00", "_")
        if os.name == "nt":
            piece = re.sub(r'[:"|?*\x00-\x1f]', "_", piece).rstrip(" .") or "_"
            if piece.split(".", 1)[0].upper() in {
                "CON", "PRN", "AUX", "NUL",
                *(f"COM{n}" for n in range(1, 10)),
                *(f"LPT{n}" for n in range(1, 10)),
            }:
                piece = "_" + piece
        safe.append(piece)
    if not safe:
        safe = ["unnamed"]
    return safe


def describe_file(image: bytes, geometry: Geometry, entry: FileEntry) -> dict:
    offset = geometry.page_offset(entry.page)
    page = image[offset : offset + SECTOR_SIZE]
    if len(page) != SECTOR_SIZE:
        raise FormatError(f"short property-list page at page {entry.page}")
    seal = int.from_bytes(page[0:2], "big")
    if seal != PROPERTY_PAGE_SEAL:
        raise FormatError(f"property-list page {entry.page} has seal {seal:#06x}, expected {PROPERTY_PAGE_SEAL:#06x}")

    name_len = page[31]
    if 34 + name_len > SECTOR_SIZE:
        raise FormatError(f"file name at page {entry.page} is too long")
    raw_name = page[34 : 34 + name_len]

    return {
        "name_bytes": raw_name,
        "created": xerox_time(page[6:10]),
        "written": xerox_time(page[10:14]),
        "page_len": xerox_long(page[14:18]),
        "huge_start": xerox_long(page[18:22]),
        "huge_pages": xerox_long(page[22:26]),
        "huge_len": xerox_long(page[26:30]),
        "file_type": page[141],
        "data_offset": offset + SECTOR_SIZE,
    }


def extract_one(image: bytes, geometry: Geometry, entry: FileEntry, output_dir: Path) -> tuple[Path, int]:
    info = describe_file(image, geometry, entry)
    components = output_components(info["name_bytes"])
    path = output_dir.joinpath(*components)
    path.parent.mkdir(parents=True, exist_ok=True)

    page_len = info["page_len"]
    huge_start = info["huge_start"]
    huge_pages = info["huge_pages"]
    huge_len = info["huge_len"]
    if huge_start + page_len < huge_pages:
        count = page_len * SECTOR_SIZE
    else:
        count = huge_len - huge_start * SECTOR_SIZE
    if count < 0:
        raise FormatError(f"{path.name}: negative file length")

    start = info["data_offset"]
    end = start + count
    if end > len(image):
        raise FormatError(f"{path.name}: file extends beyond end of image")
    data = image[start:end]
    if info["file_type"] == 1:
        data = data.replace(b"\r\n", b"\n").replace(b"\r", b"\n")

    spanning_disk = huge_pages > page_len
    # Write each chunk at its logical position.  Unlike append mode, this is
    # idempotent and works even when the disks are extracted out of order.
    mode = "r+b" if path.exists() else "wb"
    with path.open(mode) as output:
        output.seek(huge_start * SECTOR_SIZE)
        output.write(data)
        if not spanning_disk:
            output.truncate()

    try:
        os.utime(path, (info["written"], info["written"]))
    except (OverflowError, OSError, ValueError):
        pass
    return path, count


def list_one(image: bytes, geometry: Geometry, entry: FileEntry) -> tuple[str, int, int]:
    info = describe_file(image, geometry, entry)
    name = info["name_bytes"].decode("latin-1", errors="replace")
    return name, info["huge_len"], info["created"]


def run(args: argparse.Namespace) -> int:
    try:
        image_path = Path(args.image)
        image = image_path.read_bytes()
        geometry = detect_geometry(image, args.format)
        psector = read_psector(image, geometry.psector_offset)
        assert psector is not None

        label_len = min(psector[43], 84)
        label = psector[44 : 44 + label_len].decode("latin-1", errors="replace").rstrip()
        entries, _ = extract_file_entries(image, geometry, psector)
    except (OSError, FormatError) as exc:
        print(f"extract_xerox_floppy: {exc}", file=sys.stderr)
        return 2

    expected_size = geometry.tracks * geometry.heads * geometry.sectors * SECTOR_SIZE
    print(f"Disk {label}")
    print(
        f"Format {geometry.name}: {geometry.tracks} tracks, {geometry.heads} heads, "
        f"{geometry.sectors} sectors/track"
    )
    if geometry.name == "xgv-pc" and len(image) != expected_size:
        print(
            f"warning: image is {len(image)} bytes; expected {expected_size} bytes",
            file=sys.stderr,
        )

    ordinary = 0
    print(" Length Created                    Filename")
    for entry in entries:
        if entry.entry_type == TYPE_FILE_LIST:
            continue
        if entry.entry_type == TYPE_FILE:
            ordinary += 1
            try:
                name, length, created = list_one(image, geometry, entry)
                print(f"{length:7d} {fmt_time(created):24s} {name}")
                if not args.list_only:
                    path, count = extract_one(image, geometry, entry, Path(args.output_dir))
                    if args.verbose:
                        print(f"        wrote {count} bytes to {path}")
            except (FormatError, OSError) as exc:
                print(f"extract_xerox_floppy: {exc}", file=sys.stderr)
                return 3
        elif entry.entry_type == 0:
            if args.verbose:
                print(f"free space: {entry.allocated_pages} pages at page {entry.page}")
        elif entry.entry_type == TYPE_DIRECTORY:
            print(f"directory: {entry.allocated_pages} pages at page {entry.page}")
        else:
            print(f"entry type {entry.entry_type:#06x}: {entry.allocated_pages} pages at page {entry.page}")

    print(f"{ordinary} files")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Extract files from Xerox floppy images, including XGV-PC 1.44 MB diskettes."
    )
    parser.add_argument("image", help="raw floppy image (.img/.raw)")
    parser.add_argument(
        "-l",
        "--ls",
        dest="list_only",
        action="store_true",
        help="list files without extracting them",
    )
    parser.add_argument(
        "-o",
        "--output-dir",
        default=".",
        help="directory into which files are extracted (default: current directory)",
    )
    parser.add_argument(
        "--format",
        choices=("auto", "xgv-pc", "legacy"),
        default="auto",
        help="image layout to use (default: auto)",
    )
    parser.add_argument("-v", "--verbose", action="store_true", help="print extraction details")
    return run(parser.parse_args())


if __name__ == "__main__":
    raise SystemExit(main())
