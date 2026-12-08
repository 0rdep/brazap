//! The browser page that asks the user to approve an OAuth client. It uses the
//! same bundled catalogs as the desktop UI and leaves the actual decision to
//! the native window through `brazap/mcp_clients`.

use crate::{i18n, mcp::Scopes};

use super::escape_html;

pub(super) fn page(language: &str, id: &str, name: &str, requested: Scopes) -> String {
    let lang = i18n::language(language);
    let text = |key: &str| escape_html(&i18n::tr(lang, key));
    let name = escape_html(name);
    let send = if requested.send {
        format!("<li>{}</li>", text("Send messages and change chats"))
    } else {
        String::new()
    };
    let waiting = i18n::tr(lang, "Waiting for approval…");
    format!(
        r#"<!doctype html>
<html lang="{lang}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>{title} {name} · Brazap</title>
<style>
:root{{color-scheme:dark}}
*{{box-sizing:border-box}}
body{{margin:0;min-height:100vh;display:grid;place-items:center;padding:24px;background:radial-gradient(circle at 20% 0%,#173128 0,#0b0f14 45%,#080a0e 100%);color:#e8edf4;font:15px/1.5 system-ui,-apple-system,"Segoe UI",sans-serif}}
.card{{width:min(520px,100%);padding:32px;border:1px solid #ffffff1a;border-radius:24px;background:#11161dc9;box-shadow:0 24px 80px #0009;backdrop-filter:blur(20px)}}
.brand{{font-size:13px;font-weight:600;letter-spacing:.14em;text-transform:uppercase;color:#72e0b0}}
h1{{margin:12px 0 10px;font-size:24px;line-height:1.25}}
p{{margin:0 0 16px;color:#b9c4d2}}
ul{{margin:8px 0 22px;padding:0;list-style:none;display:grid;gap:8px}}
li{{padding:11px 14px;border-radius:12px;background:#ffffff0a;border:1px solid #ffffff10}}
li::before{{content:"✓";color:#72e0b0;margin-right:10px}}
.status{{display:flex;align-items:center;gap:10px;padding:12px 14px;border-radius:12px;background:#ffffff08;color:#d9e2ee}}
.dot{{width:9px;height:9px;border-radius:50%;background:#72e0b0;animation:pulse 1.4s ease-in-out infinite}}
@keyframes pulse{{50%{{opacity:.25;transform:scale(.8)}}}}
.hint{{margin:16px 0 0;font-size:12px;color:#8592a3}}
.error .dot{{background:#ff8a8a;animation:none}}
</style>
</head>
<body>
<main class="card">
<div class="brand">Brazap</div>
<h1>{heading} {name}</h1>
<p>{intro}</p>
<ul><li>{read}</li>{send}</ul>
<div class="status" id="status"><span class="dot"></span><span id="text">{waiting}</span></div>
<p class="hint">{hint}</p>
</main>
<script>
const id={id_json};
const labels={{approved:{approved_json},denied:{denied_json},expired:{expired_json},waiting:{waiting_json}}};
const status=document.getElementById('status');
const text=document.getElementById('text');
async function poll(){{
  try{{
    const response=await fetch('/oauth/authorize/pending/'+encodeURIComponent(id),{{cache:'no-store',headers:{{'accept':'application/json'}}}});
    if(!response.ok) throw new Error('status');
    const value=await response.json();
    if(value.status==='approved'||value.status==='denied'){{
      text.textContent=value.status==='approved'?labels.approved:labels.denied;
      if(value.redirect){{location.replace(value.redirect);return;}}
      status.classList.add('error');
      return;
    }}
    if(value.status==='expired'||value.status==='unknown'){{
      text.textContent=labels.expired;
      status.classList.add('error');
      return;
    }}
    text.textContent=labels.waiting;
    setTimeout(poll,1000);
  }}catch(_error){{
    setTimeout(poll,2000);
  }}
}}
poll();
</script>
</body>
</html>"#,
        lang = lang,
        title = text("Authorize"),
        heading = text("Approve in Brazap"),
        intro = text(
            "An AI agent wants to connect to your WhatsApp account through Brazap. Brazap is waiting for your approval in the app."
        ),
        read = text("Read your chats and messages"),
        send = send,
        waiting = escape_html(&waiting),
        hint = text("Keep Brazap open. You can close this tab after your agent opens."),
        id_json = js_string(id),
        approved_json = js_string(&i18n::tr(lang, "Approved. Returning to your agent…")),
        denied_json = js_string(&i18n::tr(lang, "The request was denied.")),
        expired_json = js_string(&i18n::tr(
            lang,
            "This request expired. Start the connection again from your agent.",
        )),
        waiting_json = js_string(&waiting),
    )
}

/// JSON that is safe inside an inline `<script>` block.
fn js_string(value: &str) -> String {
    serde_json::to_string(value)
        .unwrap_or_else(|_| "\"\"".into())
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}
