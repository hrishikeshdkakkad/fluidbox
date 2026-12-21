"""Run with python3 -m unittest discover -s scripts -p test_queue_boot.py."""

import unittest

from queue_boot import contains_record


class QueueBootTest(unittest.TestCase):
    def test_admission_fields_must_coincide(self):
        expected = {"queueing": True, "max_concurrent_runs": 1, "max_depth": 2}
        self.assertTrue(contains_record([
            "other diagnostic", '{"queueing":true,"max_depth":2,"max_concurrent_runs":1}'
        ], expected))
        self.assertFalse(contains_record([
            '{"queueing":true,"max_concurrent_runs":2,"max_depth":2}',
            '{"queueing":false,"max_concurrent_runs":1,"max_depth":2}',
        ], expected))

    def test_off_requires_an_explicit_boolean(self):
        off = {"queueing": False}
        self.assertTrue(contains_record(['{"queueing":false}'], off))
        self.assertFalse(contains_record(['{}', '{"queueing":0}', '{"queueing":"false"}'], off))

    def test_provider_and_injection_are_typed(self):
        armed = {"provider": "null", "injected_denials": 1}
        self.assertTrue(contains_record(['{"provider":"null","injected_denials":1}'], armed))
        self.assertFalse(contains_record([
            '{"provider":"null","injected_denials":true}',
            '{"provider":"null","injected_denials":0}',
            '{"provider":"docker","injected_denials":1}',
        ], armed))
        self.assertFalse(contains_record(['{"provider":"null"}'], {"provider": "docker"}))
