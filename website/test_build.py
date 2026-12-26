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
