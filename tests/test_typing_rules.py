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


class LongNumberTest(unittest.TestCase):
    def test_long_digit_codes_stay_text(self):
        from app.transform.typing_rules import infer_type
        self.assertEqual(infer_type(["12345678901234567890", "1"]), "TEXT")   # 20 桁の番号
        self.assertEqual(infer_type(["123456789012345", "1"]), "INTEGER")    # 15 桁までは数値
        self.assertEqual(infer_type(["1234567890.1234567", "1.5"]), "TEXT")

    def test_forced_integer_that_does_not_fit_is_kept_as_text(self):
        from app.transform.typing_rules import convert_value
        self.assertEqual(convert_value("99999999999999999999", "INTEGER", False), "99999999999999999999")


if __name__ == "__main__":
    unittest.main()
