//! The relay's few HTML pages. No scripts; every value is escaped.

use crate::auth::Account;
use crate::http::{escape_html as e, percent_encode};

fn page(title: &str, body: &str) -> String {
    format!(
        r#"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>{t} - smurg</title>
<style>
body{{font-family:system-ui,-apple-system,sans-serif;max-width:34rem;margin:3rem auto;padding:0 1rem;line-height:1.5;color:#1d1d1f;background:#fff}}
@media (prefers-color-scheme:dark){{body{{color:#eee;background:#151515}}input{{background:#222;color:#eee}}}}
h1{{font-size:1.4rem}}code,.code{{font-family:ui-monospace,monospace}}.code{{font-size:1.6rem;letter-spacing:.1em}}
input{{font-size:1rem;padding:.4rem;margin:.2rem 0}}button{{font-size:1rem;padding:.4rem 1rem;margin:.4rem .4rem 0 0}}
.err{{color:#c62828}}.muted{{opacity:.7}}
</style></head><body>
<h1>{t}</h1>
{body}
</body></html>"#,
        t = e(title),
    )
}

/// A page with a title and one paragraph.
pub fn message(title: &str, text: &str) -> String {
    page(title, &format!("<p>{}</p>", e(text)))
}

/// `/join/<id>`: the invite link was opened in a browser.
pub fn join(workspace: &str) -> String {
    page(
        "A smurg invite link",
        &format!(
            "<p>This is an invitation to the smurg workspace <code>{}</code>.</p>\
             <p>To join with a computer, copy the whole address from the address bar \
             (including the part after <code>#</code>) and run:</p>\
             <p><code>smurg join '&lt;link&gt;' &lt;folder&gt;</code></p>\
             <p class=\"muted\">The secret part of the link never reaches this server.</p>",
            e(workspace)
        ),
    )
}

/// The login choice in front of `/device` (Google and/or the dev form). `notice` (a language and the
/// privacy policy's address) says that the relay keeps the email address of who logs in here.
pub fn login(
    return_to: &str,
    google: bool,
    dev: bool,
    error: Option<&str>,
    notice: Option<(&str, &str)>,
) -> String {
    // A whole address is the web app's; a path is a page here, for a computer that logs in.
    let mut body = String::from(match return_to.starts_with('/') {
        true => "<p>Log in to connect smurg on your computer.</p>",
        false => "",
    });
    if let Some(err) = error {
        body.push_str(&format!("<p class=\"err\">{}</p>", e(err)));
    }
    if google {
        body.push_str(&format!(
            "<p><a href=\"/auth/login?return_to={}{}\">Log in with Google</a></p>",
            e(&percent_encode(return_to)),
            if notice.is_some() { "&amp;notice=1" } else { "" }
        ));
    }
    if dev {
        body.push_str(&format!(
            "<form method=\"post\" action=\"/auth/dev\"><p><b>Dev login</b> (this relay runs with DEV_LOGIN)</p>\
             <input type=\"hidden\" name=\"return_to\" value=\"{}\">\
             <label>Name<br><input name=\"name\" required maxlength=\"64\"></label><br>\
             <label>Email<br><input name=\"email\" type=\"email\" required maxlength=\"120\"></label><br>\
             <button type=\"submit\">Log in</button></form>",
            e(return_to)
        ));
    }
    if !google && !dev {
        body.push_str("<p class=\"err\">No login is configured on this relay.</p>");
    }
    if let Some((language, privacy)) = notice {
        body.push_str(&match language {
            "zh-TW" => format!(
                "<p lang=\"zh-Hant-TW\">登入即同意<a href=\"{}\">隱私權政策</a>。我們會保存你的 email，\
                 用來寄送帳號通知和產品消息；產品消息可以隨時退訂。</p>",
                e(privacy)
            ),
            _ => format!(
                "<p>By logging in you agree to the <a href=\"{}\">privacy policy</a>. We keep your email \
                 address to write to you about your account and with product news. You can unsubscribe from \
                 the news at any time.</p>",
                e(privacy)
            ),
        });
    }
    page("Log in to smurg", &body)
}

fn account_line(a: &Account) -> String {
    if a.email.is_empty() {
        format!("<p class=\"muted\">Logged in as {}.</p>", e(&a.name))
    } else {
        format!(
            "<p class=\"muted\">Logged in as {} ({}).</p>",
            e(&a.name),
            e(&a.email)
        )
    }
}

/// The form asking for the code the device shows.
pub fn code_form(account: &Account, error: Option<&str>, typed: &str) -> String {
    let mut body = account_line(account);
    if let Some(err) = error {
        body.push_str(&format!("<p class=\"err\">{}</p>", e(err)));
    }
    body.push_str(&format!(
        "<form method=\"get\" action=\"/device\"><label>The code that smurg shows in the terminal of your computer<br>\
         <input name=\"code\" value=\"{}\" autocomplete=\"off\" maxlength=\"16\" required></label><br>\
         <button type=\"submit\">Continue</button></form>",
        e(typed)
    ));
    page("Connect a device", &body)
}

/// The confirmation screen for one pending login.
pub fn confirm(
    account: &Account,
    user_code: &str,
    normalized: &str,
    ip: Option<&str>,
    minutes_ago: u64,
) -> String {
    let mut body = account_line(account);
    body.push_str(&format!(
        "<p>smurg on a computer asks to use your account. Allow it only if smurg in the terminal of your own computer shows this code:</p>\
         <p class=\"code\">{}</p>\
         <p class=\"muted\">Started {} minute(s) ago from {}.</p>\
         <form method=\"post\" action=\"/device\">\
         <input type=\"hidden\" name=\"code\" value=\"{}\">\
         <input type=\"hidden\" name=\"account\" value=\"{}\">\
         <button type=\"submit\" name=\"decision\" value=\"allow\">Allow</button>\
         <button type=\"submit\" name=\"decision\" value=\"deny\">Deny</button></form>\
         <p class=\"muted\">If you did not start this, press Deny.</p>",
        e(user_code),
        minutes_ago,
        e(ip.unwrap_or("an unknown address")),
        e(normalized),
        e(account.user.as_str()),
    ));
    page("Allow this device?", &body)
}
