"""Offline catalog compatibility tests. Run python -m unittest website.test_build."""
import unittest

from website import build


class DisplayTests(unittest.TestCase):
    def test_raptor_input_ids_are_never_usb_routes(self):
        for address in ["RZR1402 · USB-C", "USB 1532:1402"]:
            connection = dict(connection=address, transport="Monitor", wifi=False, hue_bridge=False)
            self.assertEqual(build.transport(connection), "Display")
        self.assertEqual(build.transport(dict(connection="USB 1532:0F12", transport="Main",
                                              wifi=False, hue_bridge=False)), "USB")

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
