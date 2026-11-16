"""Counter-probes for the OTA image size gate."""
import importlib.util
import pathlib
import tempfile
import unittest

spec = importlib.util.spec_from_file_location(
    "check_image_size", pathlib.Path(__file__).with_name("check-image-size.py"))
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)

TABLE = """# comment
nvs, data, nvs, 0x9000, 0x6000,
ota_0, app, ota_0, 0x20000, 0x800000,
ota_1, app, ota_1, 0x820000, 0x700000,
storage, data, fat, 0x1020000, 0xfe0000,
"""


class BudgetTests(unittest.TestCase):
    def table(self, text):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        path = pathlib.Path(directory.name) / "p.csv"
        path.write_text(text)
        return path

    def test_budget_is_smallest_ota_slot(self):
        budget, sizes = check.slot_budget(self.table(TABLE))
        self.assertEqual(budget, 0x700000)
        self.assertEqual(sizes, {"ota_0": 0x800000, "ota_1": 0x700000})

    def test_missing_slots_fail(self):
        with self.assertRaises(SystemExit):
            check.slot_budget(self.table("nvs, data, nvs, 0x9000, 0x6000,\n"))

    def test_repository_table_parses(self):
        budget, _ = check.slot_budget(check.ROOT / check.DEFAULT_TABLE)
        self.assertEqual(budget, 0xF00000)

    def test_repository_layout_has_aligned_nonoverlapping_partitions_within_32_mib(self):
        import csv
        lines = [line for line in (check.ROOT / check.DEFAULT_TABLE).read_text().splitlines()
                 if line.strip() and not line.lstrip().startswith("#")]
        partitions = {}
        previous_end = 0x9000
        for row in csv.reader(lines):
            name, kind, subtype, offset, size = [cell.strip() for cell in row[:5]]
            offset, size = check.parse_number(offset), check.parse_number(size)
            self.assertGreaterEqual(offset, previous_end, name)
            self.assertEqual(offset % (0x10000 if kind == "app" else 0x1000), 0, name)
            self.assertEqual(size % 0x1000, 0, name)
            previous_end = offset + size
            partitions[name] = (offset, size)
        self.assertEqual(partitions["ota_0"], (0x20000, 15 * 1024 * 1024))
        self.assertEqual(partitions["ota_1"][0], sum(partitions["ota_0"]))
        self.assertEqual(partitions["reserve"][0], sum(partitions["ota_1"]))
        self.assertEqual(previous_end, 32 * 1024 * 1024)
        self.assertEqual(partitions["nvs"], (0x9000, 64 * 1024))

    def test_repository_table_uses_subtype_names_espflash_can_parse(self):
        # espflash save-image panics on a numeric subtype such as 0x40, which broke the
        # factory image of the release tool.
        for line in (check.ROOT / check.DEFAULT_TABLE).read_text().splitlines():
            if line.strip() and not line.lstrip().startswith("#"):
                subtype = line.split(",")[2].strip()
                self.assertFalse(subtype.lower().startswith("0x") or subtype.isdigit(), line)

    def test_limits(self):
        self.assertTrue(check.evaluate(100, 100)[0])
        self.assertFalse(check.evaluate(101, 100)[0])
        self.assertEqual(check.evaluate(90, 100)[1], 10)


if __name__ == "__main__":
    unittest.main()
