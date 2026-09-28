import unittest

from app.transform.typing_rules import INTEGER, REAL, TEXT, convert_rows, has_leading_zero, infer_type, infer_types


class TypingRulesTest(unittest.TestCase):
    def test_leading_zero(self):
        self.assertTrue(has_leading_zero("04082921"))
        self.assertTrue(has_leading_zero("00"))
        self.assertFalse(has_leading_zero("0"))
        self.assertFalse(has_leading_zero("0.5"))
        self.assertFalse(has_leading_zero("123"))

    def test_infer(self):
        self.assertEqual(infer_type(["2026-09-30 00:00:00", ""]), TEXT)
        self.assertEqual(infer_type(["0", "2", "1000"]), INTEGER)
        self.assertEqual(infer_type(["0.99", "2", "123.99545"]), REAL)
        self.assertEqual(infer_type(["04082921", "54033683"]), TEXT)   # 先頭ゼロ
        self.assertEqual(infer_type(["1.5/1M", "2.0"]), TEXT)          # 記号入り
        self.assertEqual(infer_type(["", ""]), TEXT)                    # 全行空
        self.assertEqual(infer_type(["-3", "5"]), INTEGER)

    def test_infer_types_with_override(self):
        cols = ["a", "b"]
        rows = [["1", "x"], ["2", "y"]]
        t = infer_types(cols, rows, {"a": "text"})
        self.assertEqual(t, {"a": TEXT, "b": TEXT})
        with self.assertRaises(ValueError):
            infer_types(cols, rows, {"a": "DATE"})

    def test_convert(self):
        cols = ["n", "r", "t", "d"]
        rows = [["1", "0.5", "04", ""], ["", "", "", "2026-01-01 00:00:00"]]
        types = infer_types(cols, rows)
        self.assertEqual(types, {"n": INTEGER, "r": REAL, "t": TEXT, "d": TEXT})
        out = convert_rows(cols, rows, types, empty_as_null=False)
        self.assertEqual(out[0], (1, 0.5, "04", ""))
        self.assertEqual(out[1], ("", "", "", "2026-01-01 00:00:00"))
        out2 = convert_rows(cols, rows, types, empty_as_null=True)
        self.assertEqual(out2[1], (None, None, None, "2026-01-01 00:00:00"))


if __name__ == "__main__":
    unittest.main()
