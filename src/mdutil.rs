//! Markdown helpers: export to HTML and pasting images from the clipboard.

use std::path::Path;

use pulldown_cmark::{html, Options, Parser};

const CSS: &str = "body{font:16px/1.65 system-ui,-apple-system,'Segoe UI',Roboto,sans-serif;max-width:860px;margin:40px auto;padding:0 20px;color:#1d1b20;background:#fffbff}\
h1,h2{border-bottom:1px solid #e0d6dc;padding-bottom:.3em}code{background:#f3eaf0;padding:.15em .4em;border-radius:4px;font-family:ui-monospace,Menlo,Consolas,monospace;font-size:.9em}\
pre{background:#f3eaf0;padding:14px 16px;border-radius:10px;overflow:auto}pre code{background:none;padding:0}blockquote{margin:0;padding:.2em 1em;border-left:4px solid #c9b3c2;color:#5d5560}\
table{border-collapse:collapse}td,th{border:1px solid #d9ccd4;padding:6px 12px}img{max-width:100%}a{color:#8b2f5c}\
@media (prefers-color-scheme:dark){body{color:#e7e0e5;background:#161216}code,pre{background:#2a222a}h1,h2{border-color:#3d343c}blockquote{border-color:#5d4a59;color:#bfb3bb}td,th{border-color:#4a3f48}a{color:#ffb0d0}}";

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// A complete, self-contained HTML page for `markdown`.
pub fn export_html(markdown: &str, title: &str) -> String {
    let opts = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS | Options::ENABLE_FOOTNOTES;
    let mut body = String::new();
    html::push_html(&mut body, Parser::new_ext(markdown, opts));
    format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{}</title>\n<style>{CSS}</style>\n</head>\n<body>\n{body}</body>\n</html>\n",
        escape(title)
    )
}

/// If the clipboard holds an image (and no text), saves it as a PNG in `assets/`
/// next to the Markdown file and returns the `![](...)` link to insert.
pub fn paste_image(md_path: Option<&Path>) -> Result<Option<String>, String> {
    let Ok(mut clip) = arboard::Clipboard::new() else { return Ok(None) };
    if clip.get_text().is_ok_and(|t| !t.trim().is_empty()) {
        return Ok(None);
    }
    let Ok(img) = clip.get_image() else { return Ok(None) };
    let Some(dir) = md_path.and_then(Path::parent) else {
        return Err("Save the Markdown file first, so the image has a place to go".into());
    };
    let assets = dir.join("assets");
    std::fs::create_dir_all(&assets).map_err(|e| e.to_string())?;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let name = format!("pasted-{stamp}.png");
    let rgba = image::RgbaImage::from_raw(img.width as u32, img.height as u32, img.bytes.into_owned())
        .ok_or("The clipboard image has an unexpected format")?;
    rgba.save(assets.join(&name)).map_err(|e| e.to_string())?;
    Ok(Some(format!("![](assets/{name})")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_a_full_page() {
        let h = export_html("# Hi <b>\n\n- [x] done\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n`code`\n", "T & Co");
        assert!(h.starts_with("<!DOCTYPE html>"));
        assert!(h.contains("<title>T &amp; Co</title>"));
        assert!(h.contains("<h1>Hi <b></h1>"), "inline html passes through like any Markdown renderer: {h}");
        assert!(h.contains("<table>") && h.contains("<code>code</code>") && h.contains("checked"));
    }
}
