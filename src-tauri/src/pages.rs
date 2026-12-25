//! 窓が自分で出す画面（ふだんの画面は core の `web::handle` が返す）

use crate::TITLE;

pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

const STYLE: &str = r#"
 :root{color-scheme:light}
 body{margin:0;min-height:100vh;display:grid;place-items:center;background:#eef2f0;color:#1d2421;
      font-family:"BIZ UDPGothic","Yu Gothic UI","Meiryo UI",system-ui,sans-serif;line-height:1.75}
 .box{width:min(660px,calc(100vw - 48px));background:#fff;border:1px solid #c9d4cf;border-radius:6px;
      padding:28px 32px;box-shadow:0 6px 20px rgba(16,32,24,.08)}
 h1{margin:0 0 12px;font-size:19px;color:#8a5a00}
 .hint{margin-top:16px;padding:14px;background:#fdf3e1;border-left:4px solid #b07a12;white-space:pre-wrap}
 button{font:inherit;padding:8px 18px;margin-top:16px;cursor:pointer}
"#;

/// ブラウザ版が動いているので、窓は起動しない
pub fn blocked(message: &str, hint: &str) -> String {
    format!(
        r#"<!doctype html><html lang="ja"><head><meta charset="utf-8"><title>{TITLE}</title>
<style>{STYLE}</style></head><body><main class="box">
<h1>{}</h1>
<div class="hint">{}</div>
<button type="button" onclick="try{{window.__TAURI__.core.invoke('close_window')}}catch(e){{}}">閉じる</button>
</main></body></html>"#,
        escape(message),
        escape(hint),
    )
}

const PROGRESS: &str = r#"<!doctype html><html lang="ja"><head><meta charset="utf-8"><title>{{TITLE}}</title><style>
 :root{color-scheme:light}
 body{margin:0;padding:14px 16px;box-sizing:border-box;background:#f4f6f5;color:#1d2421;font-size:13px;line-height:1.5;
      font-family:"BIZ UDPGothic","Yu Gothic UI","Meiryo UI",system-ui,sans-serif}
 #stage{font-weight:700;font-size:15px;margin:0} #stage.ng{color:#b4232a}
 p{margin:4px 0;overflow-wrap:anywhere} .muted{color:#5b6661;font-size:12px}
 progress{width:100%;height:16px}
 button{font:inherit;padding:5px 16px;float:right}
</style></head><body>
<p id="stage">準備中</p><p id="step"></p>
<label for="all">全体</label><progress id="all" max="100" value="0"></progress>
<p id="cur" class="muted"></p><progress id="one" max="100" value="0" aria-label="いまの RNE"></progress>
<p id="time">経過 0 秒</p><p class="muted">{{HINT}}</p>
<button type="button" id="close" disabled>閉じる</button>
<script>
const $ = (i) => document.getElementById(i);
const close = () => { try { window.__TAURI__.core.invoke("close_window"); } catch (e) {} };
$("close").onclick = close;
async function poll() {
  try {
    const s = await (await fetch("/progress")).json();
    $("stage").textContent = s.running ? s.stage : (s.rc === 0 ? "完了" : "失敗");
    $("stage").className = !s.running && s.rc !== 0 ? "ng" : "";
    $("step").textContent = s.result || "";
    $("all").value = !s.running && s.rc === 0 ? 100 : s.overall; $("one").value = s.current; $("cur").textContent = s.text || "";
    $("time").textContent = `経過 ${s.elapsed || 0} 秒`;
    if (!s.running && s.rc !== null) {
      $("close").disabled = false;
      if (s.rc === 0) setTimeout(close, 1500);
      return;
    }
  } catch (e) { /* 次で取り直す */ }
  setTimeout(poll, 200);
}
poll();
</script></body></html>"#;

/// 進捗だけの小窓（`--ui`）
pub fn progress(title: &str, hint: &str) -> String {
    PROGRESS.replace("{{TITLE}}", &escape(title)).replace("{{HINT}}", &escape(hint))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 起動させない画面は理由と閉じるボタン() {
        let html = blocked("ブラウザ版が動いています", "<終了>してから");
        assert!(html.contains("ブラウザ版が動いています") && html.contains("&lt;終了&gt;してから") && html.contains("close_window"));
        assert!(progress("<b>", "ログ: C:\\x").contains("&lt;b&gt;"));
    }
}
