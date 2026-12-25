//! Excel 97-2003（.xls、BIFF8）を読む。Excel も ACE も使わない。
//!
//! SymNavi の [Save(…)] は、形式に何を指定しても Excel 97-2003 で保存することがある（実機で確認）。
//!
//! 読むのは 1 枚のシート（既定 Page1。無ければ先頭）の値だけ。対応するセル:
//!   文字（LABELSST、LABEL、RSTRING）、数値（NUMBER、RK、MULRK）、数式の結果（FORMULA + STRING）、真偽・エラー（BOOLERR）。
//! 日付の表示形式のセルは `YYYY-MM-DD HH:MM:SS`（時刻が 0 なら `YYYY-MM-DD`）。
//! 整数は `12`、小数は有効 15 桁の文字にする（Excel で表示される値に近い）。
//!
//! 入れ物（OLE 複合ファイル）と BIFF8 のレコードは Microsoft の [MS-CFB] / [MS-XLS] による。

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::Path;

use crate::error::{Error, Kind, OnPath, Result};
use crate::pyfmt::{g15, strip};
use crate::transform::text::write_tsv;

const OLE_MAGIC: &[u8] = b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1";
const ENDOFCHAIN: u32 = 0xFFFF_FFFE;

#[track_caller]
fn bad(msg: impl Into<String>) -> Error {
    Error::new(Kind::XlsFormat, msg)
}

pub fn is_xls(path: &Path) -> bool {
    let mut head = [0u8; 8];
    std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut head)).is_ok() && head == OLE_MAGIC
}

#[track_caller]
fn bytes<const N: usize>(d: &[u8], off: usize) -> Result<[u8; N]> {
    d.get(off..off + N).map(|s| s.try_into().unwrap()).ok_or_else(|| bad("ファイルが途中で終わっています"))
}
#[track_caller]
fn u16_at(d: &[u8], off: usize) -> Result<u16> {
    bytes(d, off).map(u16::from_le_bytes)
}
#[track_caller]
fn u32_at(d: &[u8], off: usize) -> Result<u32> {
    bytes(d, off).map(u32::from_le_bytes)
}
#[track_caller]
fn f64_at(d: &[u8], off: usize) -> Result<f64> {
    bytes(d, off).map(f64::from_le_bytes)
}

fn u32s(d: &[u8]) -> Vec<u32> {
    d.as_chunks().0.iter().map(|c| u32::from_le_bytes(*c)).collect()
}

fn utf16(d: &[u8]) -> Result<String> {
    String::from_utf16(&d.as_chunks().0.iter().map(|c| u16::from_le_bytes(*c)).collect::<Vec<_>>()).map_err(|_| bad("文字が壊れています"))
}

fn latin1(d: &[u8]) -> String {
    d.iter().map(|b| *b as char).collect()
}

// ---------------- OLE 複合ファイル ----------------
struct Ole<'a> {
    data: &'a [u8],
    ssize: usize,
    fat: Vec<u32>,
}

impl Ole<'_> {
    fn sector(&self, sid: u32) -> &[u8] {
        let off = (sid as usize + 1) * self.ssize;
        self.data.get(off..(off + self.ssize).min(self.data.len())).unwrap_or(&[])
    }

    fn read(&self, start: u32) -> Result<Vec<u8>> {
        let limit = self.data.len() / self.ssize + 1;
        Ok(chain(start, &self.fat, limit)?.into_iter().flat_map(|s| self.sector(s).iter().copied()).collect())
    }
}

fn chain(start: u32, table: &[u32], limit: usize) -> Result<Vec<u32>> {
    let (mut out, mut s) = (Vec::new(), start);
    while s < ENDOFCHAIN && out.len() < limit {
        out.push(s);
        s = *table.get(s as usize).ok_or_else(|| bad("ファイルが壊れています（セクタの鎖）"))?;
    }
    Ok(out)
}

fn ole_stream(data: &[u8], names: &[&str]) -> Result<Vec<u8>> {
    if !data.starts_with(OLE_MAGIC) {
        return Err(bad("Excel 97-2003 のファイルではありません"));
    }
    let (ss, ms) = (u16_at(data, 0x1E)?, u16_at(data, 0x20)?);
    if !(7..=16).contains(&ss) || ms > ss {
        return Err(bad("ファイルが壊れています（セクタの大きさ）"));
    }
    let (ssize, msize) = (1usize << ss, 1usize << ms);
    let (n_fat, first_dir) = (u32_at(data, 0x2C)?, u32_at(data, 0x30)?);
    let (mini_cutoff, first_minifat, n_minifat) = (u32_at(data, 0x38)?, u32_at(data, 0x3C)?, u32_at(data, 0x40)?);
    let (first_difat, n_difat) = (u32_at(data, 0x44)?, u32_at(data, 0x48)?);
    let mut ole = Ole { data, ssize, fat: Vec::new() };

    // DIFAT（FAT のセクタ番号の一覧）
    let mut difat = u32s(data.get(0x4C..0x200).ok_or_else(|| bad("ファイルが途中で終わっています"))?);
    let mut sid = first_difat;
    for _ in 0..n_difat {
        if sid >= ENDOFCHAIN {
            break;
        }
        let mut vals = u32s(ole.sector(sid));
        let Some(next) = vals.pop() else { break };
        difat.extend(vals);
        sid = next;
    }
    ole.fat = difat.iter().take(n_fat as usize).filter(|s| **s < ENDOFCHAIN).flat_map(|s| u32s(ole.sector(*s))).collect();

    // ディレクトリ
    let dir = ole.read(first_dir)?;
    let entries: Vec<(String, u8, u32, u32)> = dir
        .as_chunks::<128>()
        .0
        .iter()
        .map(|e| {
            let len = (u16::from_le_bytes([e[0x40], e[0x41]]) as usize).saturating_sub(2).min(64);
            let at = |o: usize| u32::from_le_bytes(e[o..o + 4].try_into().unwrap());
            (utf16(&e[..len]).unwrap_or_default(), e[0x42], at(0x74), at(0x78))
        })
        .collect();
    let root = entries.first().ok_or_else(|| bad("ファイルが壊れています（ディレクトリが空）"))?;
    let (_, _, start, size) = entries
        .iter()
        .find(|e| e.1 == 2 && names.contains(&e.0.as_str()))
        .ok_or_else(|| bad("Excel のブックが入っていません（Workbook が見つかりません）"))?;
    let mut out = if *size >= mini_cutoff {
        ole.read(*start)?
    } else {
        // 小さいストリームはミニストリームの中にある
        let mini = ole.read(root.2)?;
        let table = if n_minifat > 0 { u32s(&ole.read(first_minifat)?) } else { Vec::new() };
        chain(*start, &table, table.len() + 1)?
            .into_iter()
            .flat_map(|s| {
                let off = s as usize * msize;
                mini.get(off..(off + msize).min(mini.len())).unwrap_or(&[]).to_vec()
            })
            .collect()
    };
    out.truncate(*size as usize);
    Ok(out)
}

// ---------------- BIFF8 ----------------
/// SST が CONTINUE レコードにまたがる時の読み手。文字の途中で次の塊に移る時は、
/// 塊の先頭 1 バイトが「その先の文字が 2 バイトか」を表す（[MS-XLS] 2.5.293）。
struct Segments<'a> {
    parts: Vec<&'a [u8]>,
    i: usize,
    pos: usize,
}

impl Segments<'_> {
    fn cut() -> Error {
        bad("文字列の表が途中で終わっています")
    }

    fn take(&mut self, mut n: usize) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        while n > 0 {
            while self.parts.get(self.i).is_some_and(|p| self.pos >= p.len()) {
                self.i += 1;
                self.pos = 0;
            }
            let p = self.parts.get(self.i).ok_or_else(Self::cut)?;
            let k = n.min(p.len() - self.pos);
            out.extend_from_slice(&p[self.pos..self.pos + k]);
            self.pos += k;
            n -= k;
        }
        Ok(out)
    }

    fn chars(&mut self, mut cch: usize, mut high: bool) -> Result<String> {
        let mut out = String::new();
        while cch > 0 {
            // 文字が今の塊の終わりちょうどから始まる時も、次の塊の先頭には文字幅の 1 バイトがある
            let p = *self.parts.get(self.i).ok_or_else(Self::cut)?;
            let width = if high { 2 } else { 1 };
            let avail = p.len().saturating_sub(self.pos) / width;
            if avail == 0 {
                self.i += 1;
                high = self.parts.get(self.i).and_then(|p| p.first()).ok_or_else(Self::cut)? & 1 == 1;
                self.pos = 1;
                continue;
            }
            let n = cch.min(avail);
            let raw = &p[self.pos..self.pos + n * width];
            out.push_str(&if high { utf16(raw)? } else { latin1(raw) });
            self.pos += n * width;
            cch -= n;
        }
        Ok(out)
    }
}

/// 長さ（1 または 2 バイト）+ 印 1 バイト + 文字
fn unicode_string(d: &[u8], off: usize, len_bytes: usize) -> Result<String> {
    let cut = || bad("文字列が途中で終わっています");
    let cch = if len_bytes == 1 { *d.get(off).ok_or_else(cut)? as usize } else { u16_at(d, off)? as usize };
    let off = off + len_bytes;
    let high = d.get(off).ok_or_else(cut)? & 1 == 1;
    let start = off + 1;
    let raw = &d[start.min(d.len())..(start + cch * if high { 2 } else { 1 }).min(d.len())];
    Ok(if high { utf16(raw)? } else { latin1(raw) })
}

fn parse_sst(parts: Vec<&[u8]>) -> Result<Vec<String>> {
    let mut seg = Segments { parts, i: 0, pos: 0 };
    let unique = u32_at(&seg.take(8)?, 4)?;
    let mut out = Vec::new();
    for _ in 0..unique {
        let head = seg.take(3)?;
        let (cch, flags) = (u16_at(&head, 0)? as usize, head[2]);
        let runs = if flags & 0x08 != 0 { u16_at(&seg.take(2)?, 0)? as usize } else { 0 };
        let ext = if flags & 0x04 != 0 { u32_at(&seg.take(4)?, 0)? as usize } else { 0 };
        out.push(seg.chars(cch, flags & 1 == 1)?);
        seg.take(4 * runs + ext)?;
    }
    Ok(out)
}

fn rk(v: u32) -> f64 {
    let val = if v & 2 != 0 { ((v as i32) >> 2) as f64 } else { f64::from_bits(((v & 0xFFFF_FFFC) as u64) << 32) };
    if v & 1 != 0 { val / 100.0 } else { val }
}

fn is_date_format(fmt: &str) -> bool {
    if fmt.contains("General") {
        return false;
    }
    // 引用・エスケープ・[色] を除いて y m d h s があるか
    let mut it = fmt.chars();
    while let Some(c) = it.next() {
        let close = match c {
            '"' => '"',
            '[' => ']',
            '\\' => {
                it.next();
                continue;
            }
            _ if "ymdhsYMDHS".contains(c) => return true,
            _ => continue,
        };
        // 閉じていなければ、そこからは普通の文字とみなす
        if it.as_str().contains(close) {
            it.by_ref().find(|x| *x == close);
        }
    }
    false
}

fn excel_date(v: f64) -> String {
    let base = chrono::NaiveDate::from_ymd_opt(1899, 12, 30).unwrap().and_hms_opt(0, 0, 0).unwrap();
    let micros = (v * 86_400_000_000.0).round_ties_even() as i64;
    let d = base + chrono::Duration::seconds((micros + 500_000).div_euclid(1_000_000));
    let whole = (v - v.round_ties_even()).abs() < 1e-9;
    d.format(if whole { "%Y-%m-%d" } else { "%Y-%m-%d %H:%M:%S" }).to_string()
}

fn num_text(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 { (v as i64).to_string() } else { g15(v) }
}

/// (読んだシート名, 行)。短い行は空文字で埋める
pub fn read_xls(path: &Path, sheet: &str) -> Result<(String, Vec<Vec<String>>)> {
    let data = std::fs::read(path).on(path)?;
    let wb = ole_stream(&data, &["Workbook", "Book"])?;
    // 1 周目: ブック全体（シートの場所、共有文字列、表示形式）
    let mut records: Vec<(usize, u16, &[u8])> = Vec::new();
    let mut pos = 0;
    while pos + 4 <= wb.len() {
        let (rid, ln) = (u16_at(&wb, pos)?, u16_at(&wb, pos + 2)? as usize);
        records.push((pos, rid, &wb[pos + 4..(pos + 4 + ln).min(wb.len())]));
        pos += 4 + ln;
    }
    let mut sheets: Vec<(String, usize)> = Vec::new();
    let mut sst = Vec::new();
    let mut formats: HashMap<u16, String> = HashMap::new();
    let mut xf_fmt: Vec<u16> = Vec::new();
    let mut i = 0;
    while i < records.len() {
        let (_, rid, d) = records[i];
        match rid {
            0x0085 if d.get(5) == Some(&0) => sheets.push((unicode_string(d, 6, 1)?, u32_at(d, 0)? as usize)), // ワークシート
            0x00FC => {
                // SST（後ろに CONTINUE が続くことがある）
                let mut parts = vec![d];
                while records.get(i + 1).is_some_and(|r| r.1 == 0x003C) {
                    i += 1;
                    parts.push(records[i].2);
                }
                sst = parse_sst(parts)?;
            }
            0x041E => {
                formats.insert(u16_at(d, 0)?, unicode_string(d, 2, 2)?);
            }
            0x00E0 => xf_fmt.push(u16_at(d, 2)?),
            0x000A => break, // ブック全体の部分の終わり
            _ => {}
        }
        i += 1;
    }
    let chosen = sheets
        .iter()
        .find(|s| s.0 == sheet)
        .or_else(|| sheets.iter().find(|s| s.0.to_lowercase() == sheet.to_lowercase()))
        .or_else(|| sheets.first())
        .ok_or_else(|| bad("ワークシートがありません"))?;

    let date_xf: Vec<bool> = xf_fmt
        .iter()
        .map(|f| matches!(f, 14..=22 | 45..=47) || formats.get(f).is_some_and(|s| is_date_format(s)))
        .collect();
    let num = |xf: u16, v: f64| {
        if date_xf.get(xf as usize) == Some(&true) && (0.0..2_958_466.0).contains(&v) { excel_date(v) } else { num_text(v) }
    };

    // 2 周目: 選んだシートのセル
    let start = records.iter().position(|r| r.0 == chosen.1).ok_or_else(|| bad("シートの場所が分かりません"))?;
    let mut cells: BTreeMap<(u16, u16), String> = BTreeMap::new();
    let mut pending: Option<(u16, u16)> = None;
    let yes_no = |v: u8| if v != 0 { "TRUE" } else { "FALSE" }.to_string();
    for &(_, rid, d) in &records[start + 1..] {
        match rid {
            0x000A => break,
            0x00FD => {
                let at = (u16_at(d, 0)?, u16_at(d, 2)?);
                cells.insert(at, sst.get(u32_at(d, 6)? as usize).cloned().unwrap_or_default());
            }
            0x0203 => {
                cells.insert((u16_at(d, 0)?, u16_at(d, 2)?), num(u16_at(d, 4)?, f64_at(d, 6)?));
            }
            0x027E => {
                cells.insert((u16_at(d, 0)?, u16_at(d, 2)?), num(u16_at(d, 4)?, rk(u32_at(d, 6)?)));
            }
            0x00BD => {
                let (r, c0) = (u16_at(d, 0)?, u16_at(d, 2)?);
                for k in 0..d.len().saturating_sub(6) / 6 {
                    cells.insert((r, c0 + k as u16), num(u16_at(d, 4 + 6 * k)?, rk(u32_at(d, 6 + 6 * k)?)));
                }
            }
            0x0204 | 0x00D6 => {
                cells.insert((u16_at(d, 0)?, u16_at(d, 2)?), unicode_string(d, 6, 2)?);
            }
            0x0006 => {
                // FORMULA（結果だけ使う）
                let at = (u16_at(d, 0)?, u16_at(d, 2)?);
                let res: [u8; 8] = bytes(d, 6)?;
                if res[6..] == [0xff, 0xff] {
                    match res[0] {
                        0 => pending = Some(at), // 文字の結果は次の STRING に入っている
                        1 => {
                            cells.insert(at, yes_no(res[2]));
                        }
                        _ => {
                            cells.insert(at, String::new());
                        }
                    }
                } else {
                    cells.insert(at, num(u16_at(d, 4)?, f64::from_le_bytes(res)));
                }
            }
            0x0207 => {
                if let Some(at) = pending.take() {
                    cells.insert(at, unicode_string(d, 0, 2)?);
                }
            }
            0x0205 => {
                let [val, err] = bytes(d, 6)?;
                cells.insert((u16_at(d, 0)?, u16_at(d, 2)?), if err != 0 { String::new() } else { yes_no(val) });
            }
            _ => {}
        }
    }
    let n_rows = cells.keys().map(|k| k.0 as usize + 1).max().unwrap_or(0);
    let n_cols = cells.keys().map(|k| k.1 as usize + 1).max().unwrap_or(0);
    let mut rows = vec![vec![String::new(); n_cols]; n_rows];
    for ((r, c), v) in cells {
        rows[r as usize][c as usize] = v;
    }
    Ok((chosen.0.clone(), rows))
}

/// xls の 1 シートを、後段の TSV（UTF-8、1 行目が列名）にする。戻り値は (データ行数, 列数, シート名)
pub fn xls_to_tsv(src: &Path, dst: &Path, sheet: &str) -> Result<(usize, usize, String)> {
    let (name, mut rows) = read_xls(src, sheet)?;
    rows.retain(|r| r.iter().any(|c| !strip(c).is_empty()));
    if rows.is_empty() {
        return Err(bad(format!("シート「{name}」にデータがありません")));
    }
    write_tsv(dst, &rows)?;
    Ok((rows.len() - 1, rows[0].len(), name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 日付と数の書き方() {
        assert_eq!(excel_date(45000.0), "2023-03-15");
        assert_eq!(excel_date(45000.5), "2023-03-15 12:00:00");
        assert_eq!(excel_date(45000.0 + 1.0 / 86400.0), "2023-03-15 00:00:01");
        assert_eq!(num_text(12.0), "12");
        assert_eq!(num_text(0.1 + 0.2), "0.3");
        assert_eq!(rk(0x3FF0_0000), 1.0);
        assert_eq!(rk((-5i32 << 2) as u32 | 2), -5.0);
        assert_eq!(rk((1234 << 2) | 3), 12.34);
        assert!(is_date_format("yyyy/mm/dd") && is_date_format("[Red]h:mm"));
        assert!(!is_date_format("#,##0\"days\"") && !is_date_format("General") && !is_date_format("0.00\\d"));
    }
}
