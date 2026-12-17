import importlib.util
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent.parent / "scripts" / "extract-xerox-floppy.py"
spec = importlib.util.spec_from_file_location("extract_xerox_floppy", SCRIPT)
xf = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = xf
spec.loader.exec_module(xf)

SECTOR = xf.SECTOR_SIZE
IMAGE_SIZE = 80 * 2 * 18 * SECTOR


def xerox_long_bytes(value):
    return bytes(((value >> 8) & 0xFF, value & 0xFF, (value >> 24) & 0xFF, (value >> 16) & 0xFF))


def xerox_time_bytes(timestamp):
    return xerox_long_bytes(timestamp + xf.XEROX_UNIX_EPOCH_DELTA)


def blank_image(label=b"Test disk"):
    image = bytearray(IMAGE_SIZE)
    psector = 4096
    image[psector : psector + 2] = xf.PSECTOR_SEAL.to_bytes(2, "big")
    image[psector + 5] = 80
    image[psector + 7] = 2
    image[psector + 9] = 18
    image[psector + 10 : psector + 12] = (38).to_bytes(2, "big")
    image[psector + 17] = 2
    image[psector + 43] = len(label)
    image[psector + 44 : psector + 44 + len(label)] = label

    file_list = (38 - 1) * SECTOR
    image[file_list : file_list + 2] = xf.FILE_LIST_SEAL.to_bytes(2, "big")
    image[file_list + 6 : file_list + 8] = (64).to_bytes(2, "big")
    record = file_list + 8
    image[record + 4 : record + 6] = xf.TYPE_FILE_LIST.to_bytes(2, "big")
    image[record + 6 : record + 8] = (38).to_bytes(2, "big")
    image[record + 8 : record + 10] = (2).to_bytes(2, "big")
    return image


def add_file(
    image,
    index,
    page,
    name,
    data,
    *,
    file_type=0,
    huge_start=0,
    huge_pages=None,
    huge_len=None,
):
    page_len = (len(data) + SECTOR - 1) // SECTOR
    if huge_pages is None:
        huge_pages = page_len
    if huge_len is None:
        huge_len = len(data)

    file_list = (38 - 1) * SECTOR
    image[file_list + 4 : file_list + 6] = (index + 2).to_bytes(2, "big")
    record = file_list + 8 + (index + 1) * 10
    image[record + 4 : record + 6] = xf.TYPE_FILE.to_bytes(2, "big")
    image[record + 6 : record + 8] = page.to_bytes(2, "big")
    image[record + 8 : record + 10] = (page_len + 1).to_bytes(2, "big")

    prop = (page - 1) * SECTOR
    image[prop : prop + 2] = xf.PROPERTY_PAGE_SEAL.to_bytes(2, "big")
    image[prop + 6 : prop + 10] = xerox_time_bytes(783993600)
    image[prop + 10 : prop + 14] = xerox_time_bytes(783993600)
    image[prop + 14 : prop + 18] = xerox_long_bytes(page_len)
    image[prop + 18 : prop + 22] = xerox_long_bytes(huge_start)
    image[prop + 22 : prop + 26] = xerox_long_bytes(huge_pages)
    image[prop + 26 : prop + 30] = xerox_long_bytes(huge_len)
    image[prop + 31] = len(name)
    image[prop + 34 : prop + 34 + len(name)] = name
    image[prop + 141] = file_type
    image[prop + SECTOR : prop + SECTOR + len(data)] = data


class ExtractXeroxFloppyTests(unittest.TestCase):
    def extract(self, image, entries=None):
        geometry = xf.detect_geometry(bytes(image), "auto")
        self.assertEqual(geometry.name, "xgv-pc")
        psector = xf.read_psector(bytes(image), geometry.psector_offset)
        found, _ = xf.extract_file_entries(bytes(image), geometry, psector)
        ordinary = [entry for entry in found if entry.entry_type == xf.TYPE_FILE]
        self.assertEqual(len(ordinary), entries if entries is not None else 1)
        return geometry, ordinary

    def test_extracts_file_and_translates_xerox_name(self):
        payload = bytes(range(256)) + b"xyzzy"
        image = blank_image()
        add_file(image, 0, 41, b"<folder>name;ext", payload)
        geometry, entries = self.extract(image)
        with tempfile.TemporaryDirectory() as tmp:
            path, count = xf.extract_one(bytes(image), geometry, entries[0], Path(tmp))
            self.assertEqual(count, len(payload))
            self.assertEqual(path, Path(tmp) / "folder" / "name.ext")
            self.assertEqual(path.read_bytes(), payload)

    def test_text_files_convert_carriage_returns(self):
        image = blank_image()
        add_file(image, 0, 41, b"notes", b"one\rtwo\r\nthree", file_type=1)
        geometry, entries = self.extract(image)
        with tempfile.TemporaryDirectory() as tmp:
            path, _ = xf.extract_one(bytes(image), geometry, entries[0], Path(tmp))
            self.assertEqual(path.read_bytes(), b"one\ntwo\nthree")

    def test_spanned_file_can_be_extracted_out_of_order(self):
        first_data = b"a" * (2 * SECTOR)
        second_data = b"z" * 276
        huge_len = len(first_data) + len(second_data)

        first = blank_image()
        add_file(
            first, 0, 41, b"spanning", first_data,
            huge_start=0, huge_pages=3, huge_len=huge_len,
        )
        second = blank_image()
        add_file(
            second, 0, 41, b"spanning", second_data,
            huge_start=2, huge_pages=3, huge_len=huge_len,
        )

        with tempfile.TemporaryDirectory() as tmp:
            # Deliberately write the tail first.
            for image in (second, first):
                geometry, entries = self.extract(image)
                xf.extract_one(bytes(image), geometry, entries[0], Path(tmp))
            result = Path(tmp, "spanning").read_bytes()
            self.assertEqual(result, first_data + second_data)

    def test_rejects_pc_dos_installation_disk(self):
        image = bytearray(IMAGE_SIZE)
        image[0:3] = b"\xeb\x3c\x90"
        image[3:11] = b"IBM 10.2"
        image[510:512] = b"\x55\xaa"
        with self.assertRaisesRegex(xf.FormatError, "FAT diskette"):
            xf.detect_geometry(bytes(image), "auto")


if __name__ == "__main__":
    unittest.main()
