//! 外枠が自分で出す画面。**Python がまだ居ない / 居なくなった / 起動させない**ときだけ使う。
//! ふだんの画面は Python が返す（ブラウザ版と同じ画面）。

use crate::bridge::Failure;

pub const TITLE: &str = "RNE Converter";

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

const STYLE: &str = r#"
 :root{color-scheme:light}
 body{margin:0;min-height:100vh;display:grid;place-items:center;background:#eef2f0;color:#1d2421;
      font-family:"BIZ UDPGothic","Yu Gothic UI","Meiryo UI",system-ui,sans-serif;line-height:1.75}
 .box{width:min(660px,calc(100vw - 48px));background:#fff;border:1px solid #c9d4cf;border-radius:6px;
      padding:28px 32px;box-shadow:0 6px 20px rgba(16,32,24,.08)}
 h1{margin:0 0 12px;font-size:19px}
 h1.ng{color:#b4232a} h1.warn{color:#8a5a00}
 .hint{margin-top:16px;padding:14px;background:#fdf3e1;border-left:4px solid #b07a12;white-space:pre-wrap}
 .hint.ng{background:#fdeaea;border-left-color:#b4232a}
 dt{color:#5b6661;font-size:13px;margin-top:14px}
 code,pre{font-family:"BIZ UDGothic",Consolas,monospace;font-size:12px;background:rgba(0,0,0,.05);
          padding:2px 5px;border-radius:2px;word-break:break-all}
 pre{padding:10px;max-height:16em;overflow:auto;white-space:pre-wrap}
 button{font:inherit;padding:8px 18px;margin-top:16px;margin-right:8px;cursor:pointer}
 .bar{height:4px;background:#d5e4df;border-radius:2px;overflow:hidden;margin-top:14px}
 .bar i{display:block;height:100%;width:30%;background:#0f6b5c;animation:go 1.2s ease-in-out infinite}
 @keyframes go{0%{margin-left:-30%}100%{margin-left:100%}}
 @media (prefers-reduced-motion:reduce){.bar i{animation:none;width:100%}}
"#;

/// 窓を閉じるボタン（`close_window` を呼ぶ。呼べなければ何もしない）
const CLOSE_BUTTON: &str = r#"<button type="button" onclick="try{window.__TAURI__.core.invoke('close_window')}catch(e){}">閉じる</button>"#;

/// Python が「受け付け始めた」と言う前に出す画面。1 秒ごとに読み直し、受け付けが始まれば業務画面へ移る。
pub fn starting() -> String {
    format!(
        r#"<!doctype html><html lang="ja"><head><meta charset="utf-8">
<meta http-equiv="refresh" content="1"><title>{TITLE}</title><style>{STYLE}</style></head>
<body><main class="box"><h1>RNE Converter を起動しています…</h1><p>しばらくお待ちください。</p>
<div class="bar"><i></i></div></main></body></html>"#
    )
}

/// ブラウザ版が動いているので、デスクトップ版は起動しない。
pub fn blocked(message: &str, hint: &str) -> String {
    format!(
        r#"<!doctype html><html lang="ja"><head><meta charset="utf-8"><title>{TITLE}</title>
<style>{STYLE}</style></head><body><main class="box">
<h1 class="warn">{message}</h1>
<div class="hint">{hint}</div>
{CLOSE_BUTTON}
</main></body></html>"#,
        message = escape(message),
        hint = escape(hint),
    )
}

/// 起動できなかった / 途中で止まった。**次に何をすればよいか**まで出す。
pub fn failure(failure: Option<&Failure>, python: &str, stderr: &[String], log_hint: &str) -> String {
    let (message, hint, log_dir) = match failure {
        Some(f) => (f.message.clone(), f.hint.clone(), f.log_dir.clone()),
        None => (
            "ツールの処理（Python）が止まりました".to_string(),
            "窓を閉じて、もう一度開いてください。続けて起きるときは、下の「最後の出力」とログを担当に送ってください。\n\
             急ぐときは、ブラウザ版（Start.vbs）でも同じ作業ができます。"
                .to_string(),
            String::new(),
        ),
    };
    let log_dir = if log_dir.is_empty() { log_hint.to_string() } else { log_dir };
    let tail = stderr.iter().rev().take(25).rev().cloned().collect::<Vec<_>>().join("\n");
    format!(
        r#"<!doctype html><html lang="ja"><head><meta charset="utf-8"><title>起動できませんでした</title>
<style>{STYLE}</style></head><body><main class="box">
<h1 class="ng">起動できませんでした</h1>
<p>{message}</p>
{hint}
<dt>ログの場所</dt><p><code>{log_dir}</code></p>
<dt>使った Python</dt><p><code>{python}</code></p>
{tail}
{CLOSE_BUTTON}
</main></body></html>"#,
        message = escape(&message),
        hint = if hint.is_empty() { String::new() } else { format!(r#"<div class="hint ng">{}</div>"#, escape(&hint)) },
        log_dir = escape(if log_dir.is_empty() { "（分かりません）" } else { &log_dir }),
        python = escape(if python.is_empty() { "（見つかっていません）" } else { python }),
        tail = if tail.is_empty() { String::new() } else { format!("<dt>最後の出力</dt><pre>{}</pre>", escape(&tail)) },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 理由と次の一手と出力が出て_タグは無害化される() {
        let f = Failure { message: "<b>だめ</b>".into(), hint: "python_path.txt".into(), log_dir: "C:\\logs".into() };
        let html = failure(Some(&f), "python.exe", &["Traceback <x>".into()], "");
        assert!(html.contains("&lt;b&gt;だめ&lt;/b&gt;"));
        assert!(html.contains("python_path.txt"));
        assert!(html.contains("C:\\logs"));
        assert!(html.contains("Traceback &lt;x&gt;"));
        assert!(html.contains("python.exe"));
    }

    #[test]
    fn 理由が無ければ止まったと言う() {
        let html = failure(None, "", &[], "D:\\ログ");
        assert!(html.contains("止まりました"));
        assert!(html.contains("D:\\ログ"));
        assert!(html.contains("見つかっていません"));
        assert!(html.contains("Start.vbs"));
    }

    #[test]
    fn 起動させない画面は理由と閉じるボタン() {
        let html = blocked("ブラウザ版が動いています", "<終了>してから");
        assert!(html.contains("ブラウザ版が動いています"));
        assert!(html.contains("&lt;終了&gt;してから"));
        assert!(html.contains("close_window"));
    }
}
