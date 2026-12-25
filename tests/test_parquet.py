"""Parquet の書き出し。標準ライブラリだけの小さな読み手で読み戻して確かめる。"""
import gzip
import struct
import tempfile
import unittest
from pathlib import Path

from app.store.parquet_writer import write_parquet


class _Thrift:
    def __init__(self, data, pos=0):
        self.d, self.p = data, pos

    def varint(self):
        n = shift = 0
        while True:
            b = self.d[self.p]
            self.p += 1
            n |= (b & 0x7F) << shift
            shift += 7
            if b < 0x80:
                return n

    def value(self, kind):
        if kind in (5, 6):
            n = self.varint()
            return (n >> 1) ^ -(n & 1)
        if kind == 8:
            n = self.varint()
            self.p += n
            return self.d[self.p - n:self.p]
        if kind == 9:
            head = self.d[self.p]
            self.p += 1
            n = self.varint() if head >> 4 == 15 else head >> 4
            return [self.value(head & 15) for _ in range(n)]
        out, number = {}, 0
        while True:
            head = self.d[self.p]
            self.p += 1
            if head == 0:
                return out
            number += head >> 4
            out[number] = self.value(head & 15)


def read_parquet(path):
    d = Path(path).read_bytes()
    assert d[:4] == d[-4:] == b"PAR1"
    size = struct.unpack("<I", d[-8:-4])[0]
    foot = _Thrift(d, len(d) - 8 - size).value(12)
    schema = [(c[4].decode(), c[1]) for c in foot[2][1:]]
    cols = {name: [] for name, _ in schema}
    for group in foot[4]:
        for (name, ptype), chunk in zip(schema, group[1]):
            t = _Thrift(d, chunk[3][9])
            page = t.value(12)
            raw = gzip.decompress(d[t.p:t.p + page[3]])
            assert len(raw) == page[2]
            pos = 4 + struct.unpack_from("<I", raw)[0]
            lv = _Thrift(raw, 4)
            while lv.p < pos:
                n = lv.varint() >> 1
                present = raw[lv.p]
                lv.p += 1
                for _ in range(n):
                    if not present:
                        cols[name].append(None)
                    elif ptype == 6:
                        size = struct.unpack_from("<I", raw, pos)[0]
                        cols[name].append(raw[pos + 4:pos + 4 + size].decode())
                        pos += 4 + size
                    else:
                        cols[name].append(struct.unpack_from("<q" if ptype == 2 else "<d", raw, pos)[0])
                        pos += 8
                if lv.p >= 4 + struct.unpack_from("<I", raw)[0]:
                    break
            assert pos == len(raw)
    meta = {k[1].decode(): k[2].decode() for k in foot.get(5, [])}
    return dict(schema), cols, foot[3], meta


class ParquetTest(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.path = Path(self.tmp.name) / "a.parquet"
        self.addCleanup(self.tmp.cleanup)

    def write(self, types, rows, **kw):
        write_parquet(self.path, list(types), types, rows, **kw)
        return read_parquet(self.path)

    def test_types_blanks_and_meta(self):
        types = {"ﾛｯﾄ番号": "TEXT", "数量": "INTEGER", "板厚": "REAL"}
        rows = [("0012", 5, 1.5), ("", "", ""), ("①髙", -2 ** 63, -0.25), (None, None, None)]
        schema, cols, n, meta = self.write(types, rows, meta={"source_rne": "仕掛.RNE"})
        self.assertEqual(schema, {"ﾛｯﾄ番号": 6, "数量": 2, "板厚": 5})
        self.assertEqual(cols, {"ﾛｯﾄ番号": ["0012", "", "①髙", None], "数量": [5, None, -2 ** 63, None],
                                "板厚": [1.5, None, -0.25, None]})
        self.assertEqual((n, meta), (4, {"source_rne": "仕掛.RNE"}))

    def test_forced_type_with_other_values_is_not_lost(self):
        types = {"a": "INTEGER", "b": "INTEGER", "c": "INTEGER"}
        schema, cols, _, _ = self.write(types, [(1, 1, 2 ** 60 + 1), ("1.5/1M", 2.5, 0.5)])
        self.assertEqual(schema, {"a": 6, "b": 5, "c": 6})
        self.assertEqual(cols, {"a": ["1", "1.5/1M"], "b": [1.0, 2.5], "c": [str(2 ** 60 + 1), "0.5"]})

    def test_empty_many_columns_and_row_groups(self):
        types = {f"c{i}": "INTEGER" for i in range(40)}
        self.assertEqual(self.write(types, [])[2], 0)
        rows = [tuple(r * 40 + i for i in range(40)) for r in range(25)]
        _, cols, n, _ = self.write(types, rows, row_group_rows=10)
        self.assertEqual(n, 25)
        self.assertEqual(list(zip(*cols.values())), rows)


if __name__ == "__main__":
    unittest.main()
