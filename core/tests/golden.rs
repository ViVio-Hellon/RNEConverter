//! 移行前の Python 版が出した結果（tests/golden/*.json.gz）と、同じ入力から作った結果を突き合わせる。
//! CSV はバイト単位で、値は型まで同じこと。Parquet は圧縮の実装が違うので、読み戻した中身（型・値・付けた情報）で比べる。入力は、いろいろな値をでたらめに並べた表と、本物・自動生成の xls。

use std::io::Read;
use std::path::PathBuf;

use rneconverter_core::pyfmt::repr_float;
use rneconverter_core::store::{csv_writer, parquet_check, parquet_writer};
use rneconverter_core::transform::{tsv_reader, typing_rules, typing_rules::Cell, xls_reader};
use serde_json::{json, Value};

fn golden(name: &str) -> Vec<Value> {
    let raw = std::fs::read(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(name)).unwrap();
    let mut text = String::new();
    flate2::read::GzDecoder::new(&raw[..]).read_to_string(&mut text).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn unhex(v: &Value) -> Vec<u8> {
    let s = v.as_str().unwrap();
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("rne_golden_{name}_{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn show(c: &Cell) -> Value {
    match c {
        Cell::Null => Value::Null,
        Cell::Int(i) => json!(["int", i.to_string()]),
        Cell::Real(f) => json!(["float", repr_float(*f)]),
        Cell::Text(s) => json!(["str", s]),
    }
}

#[test]
fn 型と値と_csv_と_parquet_が移行前と同じ() {
    let d = dir("conv");
    let cases = golden("convert.json.gz");
    assert_eq!(cases.len(), 10);
    for (n, c) in cases.iter().enumerate() {
        let f = d.join("a.tsv");
        std::fs::write(&f, c["tsv"].as_str().unwrap()).unwrap();
        let (cols, rows) = tsv_reader::read_tsv(&f).unwrap();
        let types = typing_rules::infer_types(&cols, &rows, &[]).unwrap();
        let cells = typing_rules::convert_rows(&rows, &types, c["null"].as_bool().unwrap());
        assert_eq!(json!(cols), c["columns"], "{n}");
        assert_eq!(json!(types.iter().map(|t| t.name()).collect::<Vec<_>>()), c["types"], "{n}");
        let want = c["rows"].as_array().unwrap();
        assert_eq!(cells.len(), want.len(), "{n}");
        for (i, (a, b)) in cells.iter().zip(want).enumerate() {
            assert_eq!(&json!(a.iter().map(show).collect::<Vec<_>>()), b, "{n} の {i} 行目");
        }
        for (key, enc) in [("csv_cp932", csv_writer::Encoding::Cp932), ("csv_utf-8-sig", csv_writer::Encoding::Utf8Bom)] {
            let p = d.join("a.csv");
            csv_writer::write_csv(&p, &cols, &cells, enc).unwrap();
            assert!(std::fs::read(&p).unwrap() == unhex(&c[key]), "{n} {key}");
        }
        let p = d.join("a.parquet");
        parquet_writer::write_parquet(&p, &cols, &types, &cells, &[("source_rne".into(), "A.RNE".into())], "仕掛").unwrap();
        let old = d.join("old.parquet");
        std::fs::write(&old, unhex(&c["parquet"])).unwrap();
        let (a, b) = (parquet_check::read_parquet(&p).unwrap(), parquet_check::read_parquet(&old).unwrap());
        assert_eq!((&a.schema, a.rows, &a.meta), (&b.schema, b.rows, &b.meta), "{n}");
        assert_eq!(format!("{:?}", a.columns), format!("{:?}", b.columns), "{n}"); // NaN や -0.0 も区別する
        parquet_check::check_parquet(&old, &cols, &types, &cells, None).unwrap();
    }
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn xls_の読み方が移行前と同じ() {
    let d = dir("xls");
    let mut ok = 0;
    for c in golden("xls.json.gz") {
        let name = c["name"].as_str().unwrap();
        let (src, dst) = (d.join(name), d.join("x.tsv"));
        std::fs::write(&src, unhex(&c["xls"])).unwrap();
        match xls_reader::xls_to_tsv(&src, &dst, "Page1") {
            Ok((rows, cols, sheet)) => {
                assert_eq!(json!([rows, cols, sheet]), c["result"], "{name}");
                assert_eq!(std::fs::read_to_string(&dst).unwrap(), c["tsv"].as_str().unwrap(), "{name}");
                ok += 1;
            }
            Err(e) => assert!(c["result"].is_null(), "{name}: {e}"), // 途中で切れたファイルは、どちらも読まない
        }
    }
    assert_eq!(ok, 10);
    std::fs::remove_dir_all(d).unwrap();
}
