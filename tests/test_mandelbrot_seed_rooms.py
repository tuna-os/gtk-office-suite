"""The room mix mandelbrot/tests/e2e/seed_rooms.py seeds (#3505)."""

import importlib.util
import pathlib
import unittest

SCRIPT = pathlib.Path(__file__).parent.parent / "mandelbrot" / "tests" / "e2e" / "seed_rooms.py"
SPEC = importlib.util.spec_from_file_location("seed_rooms", SCRIPT)
seed_rooms = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(seed_rooms)


class Plan(unittest.TestCase):
    def test_a_tenth_are_direct_a_few_encrypted_and_one_is_left_for_the_ready_room(self):
        kinds = seed_rooms.plan(2400)
        self.assertEqual(len(kinds), 2399)
        self.assertEqual(kinds.count("direct"), 240)
        self.assertEqual(kinds.count("encrypted"), seed_rooms.ENCRYPTED_ROOMS)

    def test_tiny_accounts_have_no_negative_counts(self):
        self.assertEqual(seed_rooms.plan(0), [])
        self.assertEqual(seed_rooms.plan(2), ["encrypted"])


if __name__ == "__main__":
    unittest.main()
