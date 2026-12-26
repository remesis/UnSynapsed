"""Offline catalog compatibility tests. Run python -m unittest website.test_build."""
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from website import build


class DisplayTests(unittest.TestCase):
    def test_keyboard_pairing_requires_an_explicit_receiver_capability(self):
        receiver = dict(pairing_receiver=True)
        self.assertEqual(build.pairing_features(receiver), ["Mouse pairing"])
        self.assertEqual(build.pairing_features(dict(receiver, keyboard_pairing=False)),
                         ["Mouse pairing"])
        self.assertEqual(build.pairing_features(dict(receiver, keyboard_pairing=True)),
                         ["Mouse pairing", "Keyboard pairing"])
        self.assertEqual(build.pairing_features(dict(pairing_receiver=False, keyboard_pairing=True)), [])

    def test_display_stands_retain_the_usb_address_from_the_native_audit(self):
        for pid in ["0F12", "0F28"]:
            connection = dict(pid=pid, transport="Main", wifi=False, hue_bridge=False,
                              connection=f"Display · DDC/CI and USB lighting: 1532:{pid}")
            kind = build.transport(connection)
            self.assertEqual(kind, "Display")
            self.assertEqual(build.usb_alias(connection, kind), "1532:" + pid)

    def test_raptor_input_ids_are_never_usb_routes(self):
        for address in ["RZR1402 · USB-C", "USB 1532:1402"]:
            connection = dict(pid="1402", connection=address, transport="Monitor",
                              wifi=False, hue_bridge=False)
            self.assertEqual(build.transport(connection), "Display")
            self.assertIsNone(build.usb_alias(connection, "Display"))
        self.assertEqual(build.transport(dict(connection="USB 1532:0F12", transport="Main",
                                              wifi=False, hue_bridge=False)), "USB")
        self.assertEqual(build.usb_alias(dict(pid="030A", transport="Main",
                                             connection="USB 26CE:01A2"), "USB"), "26CE:01A2")

    def test_components_cannot_claim_a_connection_or_another_product(self):
        for ids in [["0D03"], ["0D01", "0D01"], ["0d01"], ["1532:0D02"]]:
            with self.subTest(ids=ids), self.assertRaises(ValueError):
                build.check_components([dict(paths=[dict(components=ids)])], ["0D03"])
        build.check_components([dict(paths=[dict(components=["0D01", "0D02"])])], ["0D03"])

    def test_input_tests_are_separate_from_desktop_mappings(self):
        test = "USB ID · Optional input test"
        pad = dict(transport="Other", reports=test, input_test=True,
                   has_controls=False, desktop_inputs=[])
        self.assertEqual(build.extra_route("0900", False, test, pad)["access"], "read")
        with self.assertRaises(ValueError):
            build.extra_route("0900", False, "Identification only", pad)
        desc = "Local assignments only"
        board = dict(transport="Other", reports=desc, input_test=False,
                     has_controls=True, desktop_inputs=["KEY_W", "KEY_F1"])
        path = build.extra_route("011E", False, desc, board)
        self.assertEqual((path["access"], path["desktop"]), ("controls", 2))
        self.assertEqual(build.extra_route("011E", False, desc, None)["features"], [desc])

    def test_legacy_mode_ids_share_a_model_without_sharing_an_input_test(self):
        name = "Wolverine V2 Pro"
        rows, lines, records = [], [], []
        for pid, test in [("100B", True), ("1010", False)]:
            rows.append([pid, "100B", "Other", "Gamepad", name])
            connection = "USB 1532:" + pid
            desc = "USB ID · Optional input test" if test else "Identification only"
            lines.append(f"{connection:26}  100B  {'Other':10} {'Gamepad':12} {name:44} {desc} · 0 inputs")
            records.append(dict(pid=pid, transport="Other", connection=connection, reports=desc,
                                input_test=test, has_controls=False, desktop_inputs=[]))
        doc = dict(platform="windows", products=0, models=[], additional_connections=records)
        with TemporaryDirectory() as tmp:
            source = Path(tmp)
            (source / "windows.json").write_text(json.dumps(doc), encoding="utf8")
            listing = source / "windows.txt"
            listing.write_text("\n".join(lines), encoding="utf8")
            models = build.load(source, "windows", rows, set(), {})
            self.assertEqual([(m["id"], m["paths"][0]["access"]) for m in models],
                             [("100B", "read"), ("1010", "id")])
            listing.write_text("\n".join(lines).replace("1532:1010", "1532:100B"), encoding="utf8")
            with self.assertRaises(ValueError):
                build.load(source, "windows", rows, set(), {})

            # Earlier releases have no structured records for legacy IDs.
            del doc["additional_connections"]
            (source / "windows.json").write_text(json.dumps(doc), encoding="utf8")
            listing.write_text(lines[0], encoding="utf8")
            self.assertEqual(build.load(source, "windows", rows[:1], set(), {})[0]["id"], "100B")
