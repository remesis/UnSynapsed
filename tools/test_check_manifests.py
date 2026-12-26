"""Run with python -IB -m unittest discover -s tools."""

import json
import tempfile
import unittest
from pathlib import Path

from check_manifests import changes, scan


class ManifestCheck(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        (self.root / "catalog.tsv").write_text(
            "0010\t0010\tMain\n0011\t0011\tMain\n0020\t0020\tShared\n", encoding="utf-8"
        )
        (self.root / "leds.tsv").write_text("0010.1\tframe\t6\t22\n", encoding="utf-8")
        self.dump("dashboard/AvailableDevices.json", [
            {"productId": 16, "dongleId": [32]}, {"productId": 17, "dongleId": 32},
        ])
        self.guide = {"latestFirmwareInfo": {"guide": "same"}, "editionId": [0, 128]}
        for model in (16, 17):
            self.dump(f"products/{model}/mw/manifest.json", self.guide)
        self.layout = {"VID": 0x1532, "PID": 16, "EID": 128, "Layout": 1,
                       "DeviceMaxRow": 6, "DeviceMaxCol": 22}
        self.doc = {"vendorId": 0x1532, "productId": 16, "ledConfig": {"ledConfig_128_1": self.layout}}
        self.product = "products/16/mw/lighting-manifests/DeviceManifest_16_128.json"
        self.legacy = "lighting-engine/manifest/DeviceManifest_16_128.json"

    def dump(self, name, obj):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(obj), encoding="utf-8")
        return path

    def check(self):
        return scan(self.root, self.root)

    def test_shared_receiver_and_guide_are_different_findings(self):
        _, review, counts = self.check()
        self.assertEqual(counts, (2, 3, 0))
        self.assertEqual(review, ["Shared firmware guide for 0010, 0011"])
        self.dump("dashboard/AvailableDevices.json", [{"productId": 16, "bleId": 17}])
        self.assertIn("0011 check catalog ownership for 0010", self.check()[1])

    def test_file_for_another_pid_cannot_fall_back_to_a_matching_legacy_file(self):
        self.dump(self.legacy, self.doc)
        self.dump(self.product, dict(self.doc, productId=17))
        data, review, _ = self.check()
        self.assertEqual(data["0010/0010.128"], {"identity": [0x1532, 17]})
        self.assertIn("0010/0010.128 lighting file identifies 1532:0011", review)

    def test_layout_changes_without_a_version_bump(self):
        self.dump(self.legacy, self.doc)
        old, _, _ = self.check()
        self.layout["DeviceMaxRow"] = 7
        self.dump(self.product, self.doc)
        new, review, _ = self.check()
        self.assertEqual(list(changes(old, new)), ["~ 0010/0010.128 ledConfig_128_1"])
        self.assertTrue(any("frame dimensions" in line for line in review))

    def test_nested_layout_can_disagree_with_an_otherwise_valid_file(self):
        self.layout.update(PID=17, Layout=2)
        self.dump(self.product, self.doc)
        _, review, _ = self.check()
        self.assertIn("0010/0010.128 check embedded layout identity", review)
        self.assertIn("0010/0010.128 check edition or layout aliases", review)

    def test_firmware_and_resource_changes_are_separate(self):
        old, _, _ = self.check()
        self.guide["latestFirmwareInfo"]["version"] = "2"
        self.guide["resourceManifest"] = {"resources": [{"sha256": "a" * 64, "url": "ignored", "size": 8}]}
        self.dump("products/16/mw/manifest.json", self.guide)
        self.assertEqual(list(changes(old, self.check()[0])), ["~ 0010 firmware, resources"])

    def test_untrusted_product_paths_and_conflicting_fields_fail_closed(self):
        for bad in (True, "../32", 0, -1, 65536):
            with self.assertRaises(ValueError):
                self.dump("dashboard/AvailableDevices.json", [{"productId": bad}])
                self.check()
        path = self.dump("dashboard/AvailableDevices.json", [])
        path.write_text('[{"productId":16,"productId":17}]', encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "invalid JSON"):
            self.check()
