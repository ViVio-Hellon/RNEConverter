//! コマンドの引数

use std::path::PathBuf;

use rneconverter_core::import::Import;

pub const HELP: &str = "\
RNEConverter.exe … RNE → SQLite 変換

  （引数なし）              窓を開く（ポートを使わない）
  --browser                 ブラウザで画面を開く（ポートは毎回 OS が選ぶ。--web も同じ）
  --no-browser              --browser で、ブラウザを自動で開かない
  --status [--text]         動いているかを 1 行で答える（0 = 使える / 2 = 準備中 / 1 = 動いていない）
  --stop [--force]          起動中の画面（窓・ブラウザ版）を終了させる。変換中・未保存なら止めない（--force は中断する）
                            （0 = 止めた / 3 = 止めなかった / 1 = 応答しない・失敗）
  --trial                   試す。本番の設定の写しで動かし、本番の設定と共有フォルダには書かない（ほかの引数と組み合わせられる）
  --launcher-protocol 1     ランチャーから起動した（標準出力に通知を書き、ブラウザもエラーの窓も自分では出さない）
  --run                     画面を出さずにすぐ実行する（コンソール）
  --ui                      すぐ実行し、進捗だけを小さな窓で表示する
  --gui                     窓を開く（引数なしと同じ）
  --only <出力名>           この出力名だけ処理する（--run を兼ねる。複数指定可）
  --extract-mode <方式>     抽出方式を一時的に上書きする（symnavi / tsv_dir）
  --check-config            設定を検証して終了する
  --version  --help

  --to-sqlite               accdb / TSV を SQLite に変換する（移行・検証用）
     --accdb <ファイル> または --tsv <ファイル>   --out <sqlite3>
     --table <表名>（既定: 仕掛）  --key <列,列>  --empty-as-null
     --override <列名=TEXT|INTEGER|REAL>（複数可）  --cscript <パス>
";

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Action {
    Window,
    Web,
    Status,
    Stop,
    Run,
    Ui,
    Check,
    Help,
    Version,
}

pub struct Args {
    pub action: Action,
    pub no_browser: bool,
    /// --status を文で答える
    pub text: bool,
    /// --stop で、処理を中断してよい
    pub force: bool,
    /// --stop で、止めなかった時に強制終了するか訊く（stop.bat が付ける）
    pub ask: bool,
    /// ランチャー管理下
    pub launcher: bool,
    /// 本番の設定の写しで動かす（「試しに起動.bat」）
    pub trial: bool,
    /// 待ち受けるポート（試験用だけ。ふだんは OS が選ぶ）
    pub port: Option<u16>,
    pub only: Vec<String>,
    pub mode: Option<String>,
    pub import: Option<Import>,
}

pub fn parse(argv: &[String]) -> Result<Args, String> {
    let mut on: Vec<&str> = Vec::new();
    let mut vals: Vec<(&str, String)> = Vec::new();
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        let (name, inline) = match a.split_once('=') {
            Some((n, v)) if a.starts_with("--") => (n, Some(v.to_string())),
            _ => (a.as_str(), None),
        };
        match name {
            "--only" | "--extract-mode" | "--accdb" | "--tsv" | "--out" | "--table" | "--key" | "--override" | "--cscript" | "--launcher-protocol" | "--port" => {
                let v = inline.or_else(|| it.next().cloned()).ok_or_else(|| format!("{name} の値がありません"))?;
                vals.push((name, v));
            }
            "--web" | "--browser" | "--no-browser" | "--status" | "--text" | "--stop" | "--force" | "--ask" | "--run" | "--ui" | "--gui" | "--check-config" | "--wait-screen" | "--to-sqlite"
            | "--empty-as-null" | "--version" | "--help" | "-h" | "--trial"
                if inline.is_none() =>
            {
                on.push(name)
            }
            _ => return Err(format!("知らない引数です: {a}")),
        }
    }
    let has = |n: &str| on.contains(&n);
    let all = |n: &str| vals.iter().filter(|v| v.0 == n).map(|v| v.1.clone()).collect::<Vec<_>>();
    let one = |n: &str| all(n).pop();
    let mode = one("--extract-mode");
    if let Some(m) = mode.as_deref().filter(|m| !["symnavi", "tsv_dir"].contains(m)) {
        return Err(format!("--extract-mode は symnavi / tsv_dir のどちらかです: {m}"));
    }
    let import = if has("--to-sqlite") {
        let (accdb, tsv) = (one("--accdb").map(PathBuf::from), one("--tsv").map(PathBuf::from));
        if accdb.is_some() == tsv.is_some() {
            return Err("--accdb と --tsv のどちらか 1 つを指定してください".into());
        }
        let pair = |o: String| o.split_once('=').map(|(c, t)| (c.to_string(), t.to_string())).ok_or(format!("--override は 列名=型 の形で指定してください: {o}"));
        Some(Import {
            accdb,
            tsv,
            table: one("--table").unwrap_or_else(|| "仕掛".into()),
            out: one("--out").ok_or("--out を指定してください")?.into(),
            keys: one("--key").unwrap_or_default().split(',').filter(|k| !k.is_empty()).map(str::to_string).collect(),
            empty_as_null: has("--empty-as-null"),
            overrides: all("--override").into_iter().map(pair).collect::<Result<_, _>>()?,
            cscript: one("--cscript").unwrap_or_else(|| r"C:\Windows\System32\cscript.exe".into()),
        })
    } else {
        None
    };
    let launcher = match one("--launcher-protocol").as_deref() {
        None => false,
        Some("1") => true,
        Some(v) => return Err(format!("--launcher-protocol は 1 だけに対応しています: {v}")),
    };
    let port = one("--port").map(|v| v.parse().map_err(|_| format!("--port の番号が不正です: {v}"))).transpose()?;
    let only = all("--only");
    let action = [
        (has("--help") || has("-h"), Action::Help),
        (has("--version"), Action::Version),
        (has("--status"), Action::Status),
        (has("--stop"), Action::Stop),
        (has("--gui"), Action::Window),
        // --wait-screen は前の版の Start.vbs が付ける（待機画面は exe が自分で返すので、もう意味は無い）
        (has("--web") || has("--browser") || has("--wait-screen"), Action::Web),
        (has("--check-config"), Action::Check),
        (has("--ui"), Action::Ui),
        (has("--run") || !only.is_empty() || mode.is_some(), Action::Run),
        (has("--no-browser"), Action::Web),
    ];
    let action = action.iter().find(|a| a.0).map_or(Action::Window, |a| a.1);
    Ok(Args { action, no_browser: has("--no-browser"), text: has("--text"), force: has("--force"), ask: has("--ask"), launcher, trial: has("--trial"), port, only, mode, import })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Result<Args, String> {
        parse(&s.split_whitespace().map(String::from).collect::<Vec<_>>())
    }

    #[test]
    fn 引数で動きが決まる() {
        for (s, a) in [
            ("", Action::Window), ("--gui", Action::Window), ("--web", Action::Web), ("--no-browser", Action::Web), ("--stop", Action::Stop), ("--status --text", Action::Status),
            ("--run", Action::Run), ("--only A --only=B", Action::Run), ("--extract-mode tsv_dir", Action::Run), ("--ui --only A", Action::Ui),
            ("--check-config", Action::Check), ("--web --run", Action::Web), ("-h", Action::Help),
        ] {
            assert_eq!(p(s).unwrap().action, a, "{s}");
        }
        assert_eq!(p("--only A --only=B").unwrap().only, ["A", "B"]);
        let a = p("--browser --launcher-protocol 1 --port 8").unwrap();
        assert!(a.action == Action::Web && a.launcher && a.port == Some(8));
        assert!(p("--launcher-protocol 1").unwrap().action == Action::Window && p("--web --wait-screen").unwrap().action == Action::Web);
        assert!(p("--trial").unwrap().trial && p("--trial").unwrap().action == Action::Window && !p("").unwrap().trial);
        assert!(p("--stop --force").unwrap().force && p("--stop --ask").unwrap().ask && !p("--stop").unwrap().force);
        for s in ["--launcher-protocol 2", "--port x", "--nai", "--only", "--extract-mode x", "--run=1", "--to-sqlite --out x", "--to-sqlite --tsv a", "--to-sqlite --tsv a --out b --override c"] {
            assert!(p(s).is_err(), "{s}");
        }
        let i = p("--to-sqlite --tsv a --out b --key x,,y --override c=TEXT").unwrap().import.unwrap();
        assert_eq!((i.keys, i.overrides, i.table), (vec!["x".into(), "y".into()], vec![("c".into(), "TEXT".into())], "仕掛".into()));
    }
}
