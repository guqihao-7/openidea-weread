//! WeChat Read web API, parsed without talking to the network.
//!
//! The site's login page (`weread.qq.com`, Nuxt) asks `GET /api/auth/getLoginUid`
//! for an id, shows a QR code of `https://weread.qq.com/web/confirm?uid=…`, and
//! long-polls `GET /api/auth/getLoginInfo`. A successful body carries
//! `accessToken` and `webLoginVid`, which the site then sends as `wr_skey` /
//! `wr_vid` (and as the `x-skey` / `x-vid` headers).

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
pub const LOGIN_POLL_MS: u32 = 3_500;
pub const READ_TIMEOUT_MS: u32 = 4_000;
/// Keep chapter payloads inside a single plugin message.
pub const MAX_CHAPTER_CHARS: usize = 400_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub vid: String,
    pub skey: String,
    #[serde(default)]
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Book {
    pub id: String,
    pub title: String,
    pub author: String,
    pub updated: i64,
    pub progress: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chapter {
    pub uid: u32,
    pub title: String,
    pub level: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChapterText {
    pub paragraphs: Vec<String>,
    /// The body is an encrypted layout this reader cannot draw.
    pub encrypted: bool,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoginUpdate {
    Success(Session),
    NeedOtp,
    Expired,
    /// The code the user typed did not match.
    OtpRejected,
    Rejected(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Prefs {
    #[serde(default = "default_font")]
    pub font_size: u32,
    #[serde(default)]
    pub paper: bool,
    #[serde(default)]
    pub disguise: bool,
    #[serde(default = "default_disguise_title")]
    pub disguise_title: String,
}

fn default_font() -> u32 {
    20
}

fn default_disguise_title() -> String {
    "工作记录.docx".into()
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            font_size: default_font(),
            paper: false,
            disguise: false,
            disguise_title: default_disguise_title(),
        }
    }
}

impl Prefs {
    pub fn clamped(mut self) -> Self {
        self.font_size = self.font_size.clamp(15, 32);
        let title = self.disguise_title.trim();
        self.disguise_title = if title.is_empty() {
            default_disguise_title()
        } else {
            title.chars().take(40).collect()
        };
        self
    }
}

pub fn confirm_url(uid: &str) -> Result<String, String> {
    if !valid_uid(uid) {
        return Err("登录编号无效".into());
    }
    Ok(format!("https://weread.qq.com/web/confirm?uid={uid}"))
}

pub fn login_uid_url() -> &'static str {
    "https://weread.qq.com/api/auth/getLoginUid"
}

pub fn login_info_url(uid: &str, otp: Option<&str>) -> Result<String, String> {
    if !valid_uid(uid) {
        return Err("登录编号无效".into());
    }
    let mut url = format!("https://weread.qq.com/api/auth/getLoginInfo?uid={uid}");
    if let Some(otp) = otp.map(str::trim).filter(|s| !s.is_empty()) {
        if !otp.chars().all(|c| c.is_ascii_alphanumeric()) || otp.len() > 12 {
            return Err("验证码格式不正确".into());
        }
        url.push_str("&otp=");
        url.push_str(otp);
    }
    Ok(url)
}

pub fn user_info_url(vid: &str) -> Result<String, String> {
    if !valid_id(vid) {
        return Err("用户编号无效".into());
    }
    Ok(format!("https://weread.qq.com/api/userInfo?userVid={vid}"))
}

pub fn shelf_url() -> &'static str {
    "https://i.weread.qq.com/shelf/sync?synckey=0&teenmode=0&album=1&onlyBookid=0"
}

pub fn chapter_list_url() -> &'static str {
    "https://i.weread.qq.com/book/chapterInfos"
}

pub fn chapter_list_body(book_id: &str) -> Result<String, String> {
    if !valid_id(book_id) {
        return Err("书目编号无效".into());
    }
    Ok(format!(r#"{{"bookIds":["{book_id}"]}}"#))
}

/// Official pages this reader tries, in order. Both are the web app's own reads.
pub fn chapter_content_urls(book_id: &str, uid: u32) -> Result<[String; 2], String> {
    if !valid_id(book_id) || uid == 0 {
        return Err("章节编号无效".into());
    }
    Ok([
        format!("https://weread.qq.com/web/book/chapter/e_{uid}?bookId={book_id}&chapters={uid}"),
        format!("https://i.weread.qq.com/book/chapter/e?bookId={book_id}&chapters={uid}&uid={uid}"),
    ])
}

pub fn reader_url(book_id: &str) -> Result<String, String> {
    if !valid_id(book_id) {
        return Err("书目编号无效".into());
    }
    Ok(format!("https://weread.qq.com/web/reader/{book_id}"))
}

pub fn site_url() -> &'static str {
    "https://weread.qq.com/"
}

fn valid_uid(uid: &str) -> bool {
    let n = uid.len();
    (8..=80).contains(&n) && uid.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

fn valid_id(id: &str) -> bool {
    let n = id.len();
    (1..=64).contains(&n)
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

pub fn anonymous_headers() -> Vec<(String, String)> {
    vec![
        ("User-Agent".into(), USER_AGENT.into()),
        ("Accept".into(), "application/json, text/plain, */*".into()),
        ("Referer".into(), "https://weread.qq.com/".into()),
    ]
}

pub fn auth_headers(session: &Session) -> Vec<(String, String)> {
    let mut headers = anonymous_headers();
    headers.push(("x-vid".into(), session.vid.clone()));
    headers.push(("x-skey".into(), session.skey.clone()));
    headers.push((
        "Cookie".into(),
        format!("wr_vid={}; wr_skey={}", session.vid, session.skey),
    ));
    headers
}

pub fn parse_login_uid(body: &str) -> Result<String, String> {
    let value: Value =
        serde_json::from_str(body).map_err(|_| "登录接口没有返回 JSON".to_string())?;
    let uid = value.get("uid").and_then(Value::as_str).unwrap_or("");
    confirm_url(uid)?;
    Ok(uid.to_string())
}

pub fn parse_login_info(body: &str) -> Result<LoginUpdate, String> {
    let value: Value = serde_json::from_str(body).map_err(|_| "登录结果不是 JSON".to_string())?;
    let succeed = value
        .get("succeed")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let token = value
        .get("accessToken")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let vid = json_id(value.get("webLoginVid")).or_else(|| json_id(value.get("vid")));
    if succeed && !token.is_empty() {
        let Some(vid) = vid.filter(|id| valid_id(id)) else {
            return Err("登录成功但没有用户编号".into());
        };
        return Ok(LoginUpdate::Success(Session {
            vid,
            skey: token.to_string(),
            name: String::new(),
        }));
    }
    let code = value.get("logicCode").and_then(Value::as_str).unwrap_or("");
    Ok(match code {
        "NEED_OTP" => LoginUpdate::NeedOtp,
        "LOGIN_TIMEOUT" | "EXPIRED" | "QR_EXPIRED" => LoginUpdate::Expired,
        "OTP_EXPIRED" => LoginUpdate::Expired,
        "OTP_NOT_MATCH" => LoginUpdate::OtpRejected,
        "" => LoginUpdate::Rejected("登录没有完成".into()),
        other => LoginUpdate::Rejected(format!("登录未完成（{other}）")),
    })
}

pub fn parse_user_name(body: &str) -> Option<String> {
    let value: Value = serde_json::from_str(body).ok()?;
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .or_else(|| value.pointer("/user/name").and_then(Value::as_str))
        .or_else(|| value.get("nickname").and_then(Value::as_str))
        .unwrap_or("")
        .trim();
    if name.is_empty() {
        None
    } else {
        Some(name.chars().take(40).collect())
    }
}

pub fn unauthorized(status: u16, body: &str) -> bool {
    status == 401 || body.contains("用户不存在") || body.contains("LOGIN ERR")
}

pub fn parse_shelf(body: &str) -> Result<Vec<Book>, String> {
    let value: Value = serde_json::from_str(body).map_err(|_| "书架不是 JSON".to_string())?;
    if unauthorized(200, body) && value.get("errcode").is_some() {
        return Err("登录已失效".into());
    }
    let Some(items) = value.get("books").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut books = Vec::new();
    for item in items {
        let book = item.get("book").unwrap_or(item);
        let Some(id) = json_id(book.get("bookId")).filter(|id| valid_id(id)) else {
            continue;
        };
        let title = text_field(book, &["title", "bookTitle"]).unwrap_or_else(|| "未命名".into());
        let author = text_field(book, &["author", "authorName"]).unwrap_or_default();
        let updated = item
            .get("readUpdateTime")
            .or_else(|| book.get("readUpdateTime"))
            .or_else(|| item.get("updateTime"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        books.push(Book {
            id,
            title,
            author,
            updated,
            progress: None,
        });
    }
    if let Some(progress) = value.get("bookProgress").and_then(Value::as_array) {
        for entry in progress {
            let Some(id) = json_id(entry.get("bookId")) else {
                continue;
            };
            let Some(book) = books.iter_mut().find(|book| book.id == id) else {
                continue;
            };
            book.progress = entry
                .get("progress")
                .and_then(Value::as_u64)
                .map(|n| u32::try_from(n).unwrap_or(100).min(100));
        }
    }
    books.sort_by(|a, b| {
        b.updated
            .cmp(&a.updated)
            .then_with(|| a.title.cmp(&b.title))
    });
    books.truncate(500);
    Ok(books)
}

pub fn parse_chapters(body: &str) -> Result<Vec<Chapter>, String> {
    let value: Value = serde_json::from_str(body).map_err(|_| "目录不是 JSON".to_string())?;
    let list = value
        .pointer("/data/0/chapters")
        .or_else(|| value.get("chapters"))
        .or_else(|| value.pointer("/data/chapters"))
        .and_then(Value::as_array);
    let Some(list) = list else {
        if value.get("errcode").is_some() {
            return Err("目录读取失败，登录可能已失效".into());
        }
        return Ok(Vec::new());
    };
    let mut chapters = Vec::new();
    for item in list {
        let Some(uid) = item
            .get("chapterUid")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
        else {
            continue;
        };
        if uid == 0 {
            continue;
        }
        let title =
            text_field(item, &["title", "chapterTitle"]).unwrap_or_else(|| format!("第 {uid} 章"));
        let level = item
            .get("level")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(1);
        chapters.push(Chapter { uid, title, level });
    }
    Ok(chapters)
}

pub fn parse_chapter_body(body: &str) -> Result<ChapterText, String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err("这一章没有正文".into());
    }
    if trimmed.starts_with('<') {
        return Ok(paragraphs_from_html(trimmed));
    }
    let value: Value =
        serde_json::from_str(trimmed).map_err(|_| "章节正文不是可读的文本".to_string())?;
    if value.get("errcode").is_some() && value.get("content").is_none() {
        return Err("章节读取失败，登录可能已失效".into());
    }
    if value.get("encryptKey").is_some()
        || value.get("encrypt").and_then(Value::as_bool) == Some(true)
    {
        return Ok(ChapterText {
            paragraphs: Vec::new(),
            encrypted: true,
            truncated: false,
        });
    }
    let content = value
        .get("content")
        .or_else(|| value.get("text"))
        .unwrap_or(&value);
    Ok(paragraphs_from_content(content))
}

pub fn chapter_markdown(book: &str, author: &str, chapter: &str, paragraphs: &[String]) -> String {
    let mut out = String::new();
    out.push_str("# ");
    out.push_str(book.trim());
    out.push('\n');
    if !author.trim().is_empty() {
        out.push('\n');
        out.push_str(author.trim());
        out.push('\n');
    }
    out.push_str("\n## ");
    out.push_str(chapter.trim());
    out.push_str("\n\n");
    for paragraph in paragraphs {
        out.push_str(paragraph);
        out.push_str("\n\n");
    }
    out
}

pub fn absorb_cookies(session: &mut Session, headers: &[(String, String)]) {
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case("set-cookie") {
            continue;
        }
        let Some((key, raw)) = value
            .split(';')
            .next()
            .and_then(|part| part.split_once('='))
        else {
            continue;
        };
        let key = key.trim();
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        if key == "wr_skey" {
            session.skey = raw.to_string();
        } else if key == "wr_vid" && valid_id(raw) {
            session.vid = raw.to_string();
        }
    }
}

fn paragraphs_from_content(content: &Value) -> ChapterText {
    match content {
        Value::String(text) => {
            if text.trim_start().starts_with('<') {
                paragraphs_from_html(text)
            } else {
                limit_paragraphs(split_plain(text), false)
            }
        }
        Value::Array(items) => {
            let mut parts = Vec::new();
            for item in items {
                if let Some(text) = item.as_str() {
                    parts.extend(split_plain(text));
                } else if let Some(text) = item.get("text").and_then(Value::as_str) {
                    parts.extend(split_plain(text));
                }
            }
            limit_paragraphs(parts, false)
        }
        _ => ChapterText {
            paragraphs: Vec::new(),
            encrypted: false,
            truncated: false,
        },
    }
}

fn paragraphs_from_html(html: &str) -> ChapterText {
    limit_paragraphs(split_plain(&html_to_text(html)), false)
}

fn limit_paragraphs(mut paragraphs: Vec<String>, encrypted: bool) -> ChapterText {
    let mut used = 0;
    let mut truncated = false;
    paragraphs.retain(|paragraph| {
        if truncated {
            return false;
        }
        if used + paragraph.len() > MAX_CHAPTER_CHARS {
            truncated = true;
            return false;
        }
        used += paragraph.len();
        true
    });
    ChapterText {
        paragraphs,
        encrypted,
        truncated,
    }
}

fn split_plain(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn html_to_text(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let bytes = html.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let rest = &lower[i..];
            if rest.starts_with("<script") {
                i = skip_block(&lower, i, "</script>");
                continue;
            }
            if rest.starts_with("<style") {
                i = skip_block(&lower, i, "</style>");
                continue;
            }
            let end = lower[i..]
                .find('>')
                .map(|n| i + n + 1)
                .unwrap_or(html.len());
            let tag = &lower[i..end];
            if tag.starts_with("<br")
                || tag.starts_with("</p")
                || tag.starts_with("</div")
                || tag.starts_with("</h")
                || tag.starts_with("</li")
                || tag.starts_with("<p")
                || tag.starts_with("<img")
            {
                out.push('\n');
            }
            if tag.starts_with("<img") {
                out.push_str("[图片]\n");
            }
            i = end;
            continue;
        }
        let next = html[i..].find('<').map(|n| i + n).unwrap_or(html.len());
        push_decoded(&mut out, &html[i..next]);
        i = next;
    }
    out
}

fn skip_block(lower: &str, from: usize, end_tag: &str) -> usize {
    lower[from + 1..]
        .find(end_tag)
        .map(|n| from + 1 + n + end_tag.len())
        .unwrap_or(lower.len())
}

fn push_decoded(out: &mut String, text: &str) {
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let Some(end) = rest.find(';') else {
            out.push_str(rest);
            return;
        };
        let entity = &rest[1..end];
        let ch = decode_entity(entity);
        if let Some(ch) = ch {
            out.push(ch);
        } else if entity.starts_with('#') {
            // Unknown numeric entity: drop the marker rather than showing the raw code.
        } else {
            out.push('&');
            out.push_str(entity);
            out.push(';');
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
}

fn decode_entity(entity: &str) -> Option<char> {
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" | "#39" => Some('\''),
        "nbsp" => Some(' '),
        _ => decode_numeric(entity),
    }
}

fn decode_numeric(entity: &str) -> Option<char> {
    let digits = entity.strip_prefix('#')?;
    let code = if let Some(hex) = digits
        .strip_prefix('x')
        .or_else(|| digits.strip_prefix('X'))
    {
        u32::from_str_radix(hex, 16).ok()?
    } else {
        digits.parse().ok()?
    };
    char::from_u32(code)
}

fn text_field(value: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(text) = value.get(*key).and_then(Value::as_str) {
            let text = text.trim();
            if !text.is_empty() {
                return Some(text.chars().take(200).collect());
            }
        }
    }
    None
}

fn json_id(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => {
            let text = text.trim();
            if text.is_empty() {
                None
            } else {
                Some(text.to_string())
            }
        }
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirm_url_accepts_the_login_id_only() {
        let uid = "986ce9c3-d314-4d81-a9e5-bdd0547521fb";
        assert_eq!(
            confirm_url(uid).unwrap(),
            "https://weread.qq.com/web/confirm?uid=986ce9c3-d314-4d81-a9e5-bdd0547521fb"
        );
        assert!(confirm_url("javascript:alert(1)").is_err());
        assert!(confirm_url("short").is_err());
        assert!(login_info_url(uid, Some("12 3")).is_err());
        assert_eq!(
            login_info_url(uid, Some("8866")).unwrap(),
            format!("https://weread.qq.com/api/auth/getLoginInfo?uid={uid}&otp=8866")
        );
    }

    #[test]
    fn login_responses_cover_success_otp_and_expiry() {
        assert_eq!(
            parse_login_uid(r#"{"uid":"986ce9c3-d314-4d81-a9e5-bdd0547521fb"}"#)
                .unwrap()
                .len(),
            36
        );
        let session =
            match parse_login_info(r#"{"succeed":true,"accessToken":"skey-1","webLoginVid":4242}"#)
                .unwrap()
            {
                LoginUpdate::Success(session) => session,
                other => panic!("{other:?}"),
            };
        assert_eq!(session.vid, "4242");
        assert_eq!(session.skey, "skey-1");
        assert_eq!(
            parse_login_info(r#"{"succeed":false,"logicCode":"NEED_OTP"}"#).unwrap(),
            LoginUpdate::NeedOtp
        );
        assert_eq!(
            parse_login_info(r#"{"succeed":false,"logicCode":"LOGIN_TIMEOUT"}"#).unwrap(),
            LoginUpdate::Expired
        );
        assert_eq!(
            parse_login_info(r#"{"succeed":false,"logicCode":"OTP_NOT_MATCH"}"#).unwrap(),
            LoginUpdate::OtpRejected
        );
    }

    #[test]
    fn shelf_accepts_flat_and_nested_books_and_sorts_recent_first() {
        let body = r#"{
            "books": [
                {"bookId":"10","title":"较早","author":"甲","readUpdateTime":1},
                {"book":{"bookId":"20","title":"较近","author":"乙"},"readUpdateTime":9}
            ],
            "bookProgress": [{"bookId":"20","progress":42}]
        }"#;
        let books = parse_shelf(body).unwrap();
        assert_eq!(books[0].id, "20");
        assert_eq!(books[0].progress, Some(42));
        assert_eq!(books[1].title, "较早");
    }

    #[test]
    fn chapters_come_from_the_data_envelope() {
        let body = r#"{"data":[{"bookId":"10","chapters":[
            {"chapterUid":1,"title":"序","level":1},
            {"chapterUid":2,"title":"正文","level":2}
        ]}]}"#;
        let chapters = parse_chapters(body).unwrap();
        assert_eq!(chapters.len(), 2);
        assert_eq!(chapters[1].level, 2);
    }

    #[test]
    fn chapter_html_drops_scripts_and_keeps_paragraphs() {
        let text =
            parse_chapter_body("<p>你好</p><script>alert(1)</script><p>世界&amp;你</p><img src=x>")
                .unwrap();
        assert_eq!(
            text.paragraphs,
            vec![
                "你好".to_string(),
                "世界&你".to_string(),
                "[图片]".to_string()
            ]
        );
        assert!(!text.paragraphs.iter().any(|p| p.contains("alert")));
    }

    #[test]
    fn chapter_json_paragraphs_and_encryption_are_distinct() {
        let text =
            parse_chapter_body(r#"{"content":[{"text":"第一段"},{"text":"第二段"}]}"#).unwrap();
        assert_eq!(text.paragraphs.len(), 2);
        let locked = parse_chapter_body(r#"{"encryptKey":"abc","content":"cipher"}"#).unwrap();
        assert!(locked.encrypted);
        assert!(locked.paragraphs.is_empty());
    }

    #[test]
    fn cookies_refresh_the_stored_session() {
        let mut session = Session {
            vid: "1".into(),
            skey: "old".into(),
            name: String::new(),
        };
        absorb_cookies(
            &mut session,
            &[("Set-Cookie".into(), "wr_skey=new; Path=/; HttpOnly".into())],
        );
        assert_eq!(session.skey, "new");
        assert_eq!(session.vid, "1");
    }

    #[test]
    fn reader_urls_stay_on_the_book_id() {
        assert!(
            reader_url("822995")
                .unwrap()
                .ends_with("/web/reader/822995")
        );
        assert!(reader_url("../logout").is_err());
        let md = chapter_markdown("书", "作者", "第一章", &["一段".into()]);
        assert!(md.contains("# 书"));
        assert!(md.contains("## 第一章"));
    }
}
