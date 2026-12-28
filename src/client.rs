//! WeChat Read web API client helpers and pure parsers (no direct network I/O).
//!
//! Handles:
//! - QR login (`getLoginUid` / `getLoginInfo`), Cookie import, and `/web/login/renewal`
//! - Shelf sync (`books`, `archive` groups, `bookProgress`)
//! - Chapter catalog (`data[0].updated` and legacy `chapters` envelopes)
//! - Chapter content (`book/info` + signed `e_0..e_3` / `t_0..t_1` shards + fallback HTML/JSON)
//! - Cloud reading progress (`getProgress`)
//! - Bookstore search (`search/global`) and add-to-shelf (`shelf/add`)
//! - Book highlights & thoughts (`bookmarklist`, `review/list`) and Markdown export

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::{Host, Url};

use crate::crypto::{calc_hash, encode_uri_component, sign_payload};

pub const USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
pub const LOGIN_POLL_MS: u32 = 3_500;
pub const READ_TIMEOUT_MS: u32 = 6_000;
/// Keep chapter payloads inside a single plugin message.
pub const MAX_CHAPTER_CHARS: usize = 400_000;

const SHARD_PS: &str = "a2b325707a19e580g0186a2";
const SHARD_PC: &str = "430321207a19e581g013ab0";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub vid: String,
    pub skey: String,
    #[serde(default)]
    pub name: String,
    /// Full WeChat Read cookie jar (`wr_rt`, `wr_gid`, `wr_localvid`, etc.).
    #[serde(default)]
    pub cookies: BTreeMap<String, String>,
}

impl Session {
    /// Parses a browser `Cookie` header string (or `wr_vid=...; wr_skey=...`) into a [`Session`].
    pub fn from_cookie_string(raw: &str) -> Result<Self, String> {
        let cleaned = raw.trim();
        let cleaned = cleaned
            .strip_prefix("Cookie:")
            .or_else(|| cleaned.strip_prefix("cookie:"))
            .unwrap_or(cleaned)
            .trim();
        if cleaned.is_empty() {
            return Err("请粘贴从浏览器复制的微信读书 Cookie".into());
        }

        let mut cookies = BTreeMap::new();
        for piece in cleaned.split([';', '\n', '\r']) {
            let piece = piece.trim();
            if piece.is_empty() {
                continue;
            }
            let Some((k, v)) = piece.split_once('=') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim();
            if key.is_empty()
                || val.is_empty()
                || !valid_cookie_token(key)
                || !valid_cookie_value(val)
            {
                continue;
            }
            cookies.insert(key.to_string(), val.to_string());
        }

        let vid = cookies
            .get("wr_vid")
            .cloned()
            .filter(|id| valid_id(id))
            .ok_or_else(|| "Cookie 中缺少有效的 wr_vid，请复制完整的微信读书 Cookie".to_string())?;
        let skey = cookies
            .get("wr_skey")
            .cloned()
            .filter(|v| !v.is_empty())
            .ok_or_else(|| "Cookie 中缺少 wr_skey，请先在浏览器登录微信读书后再复制".to_string())?;
        let name = cookies
            .get("wr_name")
            .cloned()
            .unwrap_or_default()
            .chars()
            .take(40)
            .collect();

        Ok(Self {
            vid,
            skey,
            name,
            cookies,
        })
    }

    pub fn has_refresh_token(&self) -> bool {
        self.cookies
            .get("wr_rt")
            .is_some_and(|rt| !rt.trim().is_empty())
    }

    pub fn cookie_header(&self) -> String {
        let mut merged = self.cookies.clone();
        merged.insert("wr_vid".into(), self.vid.clone());
        merged.insert("wr_skey".into(), self.skey.clone());
        merged
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// Minimal cookie header for image fetches on allowlisted WeChat Read origins:
    /// omits the long-lived `wr_rt` refresh token so image endpoints never see it.
    pub fn image_cookie_header(&self) -> String {
        let mut merged = self.cookies.clone();
        merged.remove("wr_rt");
        merged.insert("wr_vid".into(), self.vid.clone());
        merged.insert("wr_skey".into(), self.skey.clone());
        merged
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Book {
    pub id: String,
    pub title: String,
    pub author: String,
    pub updated: i64,
    pub progress: Option<u32>,
    #[serde(default)]
    pub finished: bool,
    #[serde(default)]
    pub cloud_chapter_uid: Option<u32>,
    #[serde(default)]
    pub format: Option<String>,
    #[serde(default)]
    pub category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShelfArchive {
    pub name: String,
    pub book_ids: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShelfData {
    pub books: Vec<Book>,
    pub archives: Vec<ShelfArchive>,
    pub last_read_book_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Chapter {
    pub uid: u32,
    pub title: String,
    pub level: u32,
    #[serde(default)]
    pub idx: u32,
    /// Article `reviewId` when the book is a WeChat Official Account (`MP_WXS_*`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_id: Option<String>,
    /// Unix timestamp in seconds when the article was published (MP articles).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publish_time: Option<i64>,
    /// Optional original WeChat MP article URL (`https://mp.weixin.qq.com/s/...`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MpArticlePage {
    pub articles: Vec<Chapter>,
    pub next_offset: usize,
    pub has_more: bool,
    pub source: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InlinePart {
    /// One of `"text"` or `"footnote"`.
    pub kind: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterBlock {
    /// One of `"heading"`, `"subheading"`, `"quote"`, `"code"`, `"divider"`, `"list-item"`, `"image"`, `"text"`.
    pub kind: String,
    pub text: String,
    /// Inline segments when a paragraph contains embedded footnotes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<InlinePart>,
    /// Remote image URL (`https://...`) when `kind == "image"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub src: Option<String>,
    /// Optional image caption / alt text when `kind == "image"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
}

impl ChapterBlock {
    pub fn plain(kind: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            text: text.into(),
            parts: Vec::new(),
            src: None,
            alt: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterText {
    pub paragraphs: Vec<String>,
    #[serde(default)]
    pub blocks: Vec<ChapterBlock>,
    /// The body is an encrypted/paid layout this reader cannot draw.
    pub encrypted: bool,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BookInfo {
    pub format: Option<String>,
    pub title: Option<String>,
    pub author: Option<String>,
    pub intro: Option<String>,
    pub auth_error: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloudProgress {
    pub chapter_uid: Option<u32>,
    pub chapter_idx: Option<u32>,
    pub progress: Option<u32>,
    pub update_time: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoreBook {
    pub id: String,
    pub title: String,
    pub author: String,
    pub intro: String,
    pub category: String,
    pub rating: Option<String>,
    pub rating_title: Option<String>,
    pub reading_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rank: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchPage {
    pub books: Vec<StoreBook>,
    pub total_count: usize,
    pub has_more: bool,
    pub next_max_idx: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BookNote {
    pub chapter_uid: u32,
    pub chapter_title: String,
    /// `"highlight"`, `"thought"`, or `"summary"`.
    pub kind: String,
    pub mark_text: String,
    pub content: String,
    pub create_time: i64,
    pub range_start: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterThought {
    pub author: String,
    pub mark_text: String,
    pub content: String,
    pub likes: u64,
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
    /// `"serif"` or `"sans"`.
    #[serde(default = "default_font_family")]
    pub font_family: String,
    #[serde(default = "default_line_height")]
    pub line_height: String,
    /// `"auto"`, `"paper"`, `"green"`, or `"dark"`.
    #[serde(default)]
    pub theme: String,
    /// Legacy boolean kept for backward compatibility with 0.1.0 storage.
    #[serde(default)]
    pub paper: bool,
    #[serde(default = "default_true")]
    pub indent: bool,
    /// Report chapter reading progress back to WeChat Read cloud.
    #[serde(default = "default_true")]
    pub sync_progress: bool,
    /// `"all"`, `"books"`, `"mp"`, `"archive"`, or `"status"`.
    #[serde(default = "default_shelf_group")]
    pub shelf_group: String,
    /// `"recent"`, `"progress"`, or `"title"`.
    #[serde(default = "default_shelf_sort")]
    pub shelf_sort: String,
}

fn default_font() -> u32 {
    18
}

fn default_font_family() -> String {
    "serif".into()
}

fn default_line_height() -> String {
    "normal".into()
}

fn default_true() -> bool {
    true
}

fn default_shelf_group() -> String {
    "all".into()
}

fn default_shelf_sort() -> String {
    "recent".into()
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            font_size: default_font(),
            font_family: default_font_family(),
            line_height: default_line_height(),
            theme: "auto".into(),
            paper: false,
            indent: true,
            sync_progress: true,
            shelf_group: default_shelf_group(),
            shelf_sort: default_shelf_sort(),
        }
    }
}

impl Prefs {
    pub fn clamped(mut self) -> Self {
        self.font_size = self.font_size.clamp(14, 32);
        self.font_family = match self.font_family.as_str() {
            "serif" | "sans" => self.font_family,
            _ => default_font_family(),
        };
        self.line_height = match self.line_height.as_str() {
            "compact" | "normal" | "loose" => self.line_height,
            _ => default_line_height(),
        };
        self.theme = match self.theme.as_str() {
            "auto" | "paper" | "green" | "dark" => self.theme,
            _ if self.paper => "paper".into(),
            _ => "auto".into(),
        };
        self.paper = self.theme == "paper";
        self.shelf_group = match self.shelf_group.as_str() {
            "all" | "books" | "mp" | "archive" | "status" => self.shelf_group,
            _ => default_shelf_group(),
        };
        self.shelf_sort = match self.shelf_sort.as_str() {
            "recent" | "progress" | "title" => self.shelf_sort,
            _ => default_shelf_sort(),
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

pub fn renewal_url() -> &'static str {
    "https://weread.qq.com/web/login/renewal"
}

pub fn renewal_body() -> String {
    json!({"rq": encode_uri_component("https://weread.qq.com/")}).to_string()
}

pub fn user_info_urls(vid: &str) -> Result<[String; 2], String> {
    if !valid_id(vid) {
        return Err("用户编号无效".into());
    }
    Ok([
        format!("https://weread.qq.com/web/user?userVid={vid}"),
        format!("https://weread.qq.com/api/userInfo?userVid={vid}"),
    ])
}

pub fn shelf_urls() -> [&'static str; 2] {
    [
        "https://weread.qq.com/web/shelf/sync",
        "https://i.weread.qq.com/shelf/sync?synckey=0&teenmode=0&album=1&onlyBookid=0",
    ]
}

pub fn shelf_add_url() -> &'static str {
    "https://weread.qq.com/web/shelf/add"
}

pub fn shelf_add_body(book_id: &str) -> Result<String, String> {
    if !valid_id(book_id) {
        return Err("书目编号无效".into());
    }
    Ok(json!({"bookIds": [book_id]}).to_string())
}

pub fn chapter_list_urls() -> [&'static str; 3] {
    [
        "https://weread.qq.com/web/book/chapterInfos",
        "https://weread.qq.com/web/book/publicchapterInfos",
        "https://i.weread.qq.com/book/chapterInfos",
    ]
}

pub fn chapter_list_body(book_id: &str) -> Result<String, String> {
    if !valid_id(book_id) {
        return Err("书目编号无效".into());
    }
    Ok(json!({
        "bookIds": [book_id],
        "synckeys": [0],
        "teenmode": 0
    })
    .to_string())
}

pub fn book_info_url(book_id: &str) -> Result<String, String> {
    if !valid_id(book_id) {
        return Err("书目编号无效".into());
    }
    Ok(format!("https://weread.qq.com/web/book/info?bookId={book_id}"))
}

pub fn book_progress_url(book_id: &str) -> Result<String, String> {
    if !valid_id(book_id) {
        return Err("书目编号无效".into());
    }
    Ok(format!(
        "https://weread.qq.com/web/book/getProgress?bookId={book_id}"
    ))
}

pub fn chapter_shard_url(shard: &str) -> String {
    format!("https://weread.qq.com/web/book/chapter/{shard}")
}

/// Builds the signed JSON body for WeChat Read's `/web/book/chapter/{e_0..e_3|t_0..t_1}` endpoints.
pub fn chapter_shard_body(
    book_id: &str,
    uid: u32,
    st: u8,
    now_secs: u64,
    rand_n: u32,
) -> Result<String, String> {
    if !valid_id(book_id) || uid == 0 {
        return Err("章节编号无效".into());
    }
    let b = calc_hash(book_id);
    let c = calc_hash(&uid.to_string());
    let r = u64::from(rand_n % 10_000).pow(2);
    let fields = vec![
        ("b", b.clone()),
        ("c", c.clone()),
        ("ct", now_secs.to_string()),
        ("pc", SHARD_PC.to_string()),
        ("ps", SHARD_PS.to_string()),
        ("r", r.to_string()),
        ("st", st.to_string()),
    ];
    let s = sign_payload(&fields);
    Ok(json!({
        "b": b,
        "c": c,
        "r": r,
        "st": st,
        "ct": now_secs,
        "ps": SHARD_PS,
        "pc": SHARD_PC,
        "s": s,
    })
    .to_string())
}

/// Legacy chapter endpoints kept as fallback for custom/mock servers or non-sharded responses.
pub fn legacy_chapter_urls(book_id: &str, uid: u32) -> Result<[String; 2], String> {
    if !valid_id(book_id) || uid == 0 {
        return Err("章节编号无效".into());
    }
    Ok([
        format!("https://weread.qq.com/web/book/chapter/e_{uid}?bookId={book_id}&chapters={uid}"),
        format!("https://i.weread.qq.com/book/chapter/e?bookId={book_id}&chapters={uid}&uid={uid}"),
    ])
}

pub fn search_books_url(keyword: &str, max_idx: usize, count: usize) -> Result<String, String> {
    let trimmed = keyword.trim();
    if trimmed.is_empty() {
        return Err("请输入书名或作者关键词".into());
    }
    let encoded = encode_uri_component(trimmed);
    let count = count.clamp(1, 40);
    Ok(format!(
        "https://weread.qq.com/web/search/global?keyword={encoded}&maxIdx={max_idx}&fragmentSize=120&count={count}"
    ))
}

pub fn bookmark_list_urls(book_id: &str) -> Result<[String; 2], String> {
    if !valid_id(book_id) {
        return Err("书目编号无效".into());
    }
    Ok([
        format!("https://weread.qq.com/web/book/bookmarklist?bookId={book_id}"),
        format!("https://i.weread.qq.com/book/bookmarklist?bookId={book_id}"),
    ])
}

pub fn review_list_urls(book_id: &str) -> Result<[String; 2], String> {
    if !valid_id(book_id) {
        return Err("书目编号无效".into());
    }
    Ok([
        format!(
            "https://weread.qq.com/web/review/list?bookId={book_id}&listType=11&mine=1&synckey=0"
        ),
        format!("https://i.weread.qq.com/review/list?bookId={book_id}&listType=11&mine=1&synckey=0"),
    ])
}

pub fn chapter_thoughts_url(book_id: &str, uid: u32) -> Result<String, String> {
    if !valid_id(book_id) || uid == 0 {
        return Err("章节编号无效".into());
    }
    Ok(format!(
        "https://weread.qq.com/web/review/list?bookId={book_id}&chapterUid={uid}&listType=11&maxIdx=0&count=20&synckey=0"
    ))
}

pub fn category_page_url(category_id: &str) -> Result<String, String> {
    let trimmed = category_id.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err("榜单编号无效".into());
    }
    Ok(format!("https://weread.qq.com/web/category/{trimmed}"))
}

pub fn report_progress_url() -> &'static str {
    "https://weread.qq.com/web/book/read"
}

pub fn report_progress_body(
    book_id: &str,
    uid: u32,
    chapter_idx: u32,
    now_secs: u64,
    rand_n: u32,
) -> Result<String, String> {
    if !valid_id(book_id) || uid == 0 {
        return Err("章节编号无效".into());
    }
    let b = calc_hash(book_id);
    let c = calc_hash(&uid.to_string());
    let ts = now_secs.saturating_mul(1000);
    let rn = rand_n % 1000;
    let fields = vec![
        ("appId", "wereader.openidea".to_string()),
        ("b", b.clone()),
        ("c", c.clone()),
        ("ci", chapter_idx.to_string()),
        ("co", "0".to_string()),
        ("ct", now_secs.to_string()),
        ("pc", SHARD_PC.to_string()),
        ("pr", "0".to_string()),
        ("ps", SHARD_PS.to_string()),
        ("rn", rn.to_string()),
        ("rt", "5".to_string()),
        ("sm", String::new()),
        ("ts", ts.to_string()),
    ];
    let s = sign_payload(&fields);
    Ok(json!({
        "appId": "wereader.openidea",
        "b": b,
        "c": c,
        "ci": chapter_idx,
        "co": 0,
        "sm": "",
        "pr": 0,
        "rt": 5,
        "ts": ts,
        "rn": rn,
        "ps": SHARD_PS,
        "pc": SHARD_PC,
        "ct": now_secs,
        "s": s,
    })
    .to_string())
}

/// Returns true when `book_id` represents a WeChat Official Account (`MP_WXS_*`).
pub fn is_mp_book(book_id: &str) -> bool {
    book_id.starts_with("MP_WXS_")
}

/// Returns true when `book_id` represents a user-imported book or document (`CB_*`).
pub fn is_imported_book(book_id: &str) -> bool {
    book_id.starts_with("CB_")
}

/// Endpoint that resolves a signed COS download URL for user-imported raw PDFs.
pub fn cos_pdf_download_url(book_id: &str) -> Result<String, String> {
    if !valid_id(book_id) {
        return Err("书目编号无效".into());
    }
    Ok(format!(
        "https://res.weread.qq.com/cos/download?getUrl=1&bookId={}",
        encode_uri_component(book_id)
    ))
}

/// Direct COS PDF download endpoint fallback (without `getUrl=1`).
pub fn cos_pdf_direct_url(book_id: &str) -> Result<String, String> {
    if !valid_id(book_id) {
        return Err("书目编号无效".into());
    }
    Ok(format!(
        "https://res.weread.qq.com/cos/download?bookId={}",
        encode_uri_component(book_id)
    ))
}

/// Extracts and strictly validates a canonical HTTPS download URL from
/// `https://res.weread.qq.com/cos/download?getUrl=1&bookId=...`.
///
/// Reuses [`parse_image_url`] so backslashes, userinfo (`@`), non-default ports,
/// IP literals, and `localhost` are always rejected.
pub fn parse_cos_download_url(body: &str) -> Option<Url> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        for ptr in [
            "/url",
            "/downloadUrl",
            "/download_url",
            "/data/url",
            "/data/downloadUrl",
            "/data/download_url",
        ] {
            if let Some(raw) = value.pointer(ptr).and_then(Value::as_str)
                && let Some(parsed) = parse_image_url(raw)
            {
                return Some(parsed);
            }
        }
        if let Some(raw) = value.as_str() {
            return parse_image_url(raw);
        }
        return None;
    }
    parse_image_url(trimmed)
}

/// Returns true if the leading bytes contain a valid `%PDF-` header.
pub fn is_pdf_bytes(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(1024)];
    head.windows(5).any(|w| w == b"%PDF-")
}

pub fn mp_cover_url(book_id: &str) -> Result<String, String> {
    if !valid_id(book_id) {
        return Err("公众号编号无效".into());
    }
    Ok(format!(
        "https://weread.qq.com/api/mp/cover?bookId={}",
        encode_uri_component(book_id)
    ))
}

/// Tier 1 paginated web API for Official Account (`MP_WXS_*`) articles.
/// Note: `offset` counts broadcast groups (`reviews.len()`), not flattened sub-articles.
pub fn mp_articles_url(book_id: &str, offset: usize) -> Result<String, String> {
    if !valid_id(book_id) {
        return Err("公众号编号无效".into());
    }
    Ok(format!(
        "https://weread.qq.com/web/mp/articles?bookId={}&offset={offset}",
        encode_uri_component(book_id)
    ))
}

/// Tier 2 paginated mobile/client API for Official Account (`MP_WXS_*`) articles.
/// Page 1 (`offset == 0`) uses `synckey=0` with no `offset` to match official client behavior
/// and avoid `-2041` validation errors.
pub fn mp_chapters_url(
    book_id: &str,
    offset: usize,
    count: usize,
    with_synckey: bool,
) -> Result<String, String> {
    if !valid_id(book_id) {
        return Err("公众号编号无效".into());
    }
    let encoded = encode_uri_component(book_id);
    let count = count.clamp(1, 30);
    if offset == 0 {
        Ok(format!(
            "https://i.weread.qq.com/mp/chapters?bookId={encoded}&count={count}&synckey=0"
        ))
    } else if with_synckey {
        Ok(format!(
            "https://i.weread.qq.com/mp/chapters?bookId={encoded}&count={count}&offset={offset}&synckey=0"
        ))
    } else {
        Ok(format!(
            "https://i.weread.qq.com/mp/chapters?bookId={encoded}&count={count}&offset={offset}"
        ))
    }
}

/// Validates that an external article URL points strictly to WeChat's `https://mp.weixin.qq.com/s...`
/// with no backslashes, no userinfo, and standard HTTPS port.
pub fn validate_external_article_url(raw: &str) -> Option<String> {
    let parsed = parse_image_url(raw)?;
    if parsed.host_str() != Some("mp.weixin.qq.com") {
        return None;
    }
    if !parsed.path().starts_with("/s") {
        return None;
    }
    Some(parsed.into())
}

pub fn mp_content_url(review_id: &str) -> Result<String, String> {
    let trimmed = review_id.trim();
    if trimmed.is_empty()
        || trimmed.len() > 256
        || trimmed
            .bytes()
            .any(|b| b < 0x21 || b == 0x7f || b == b'#' || b == b'?')
    {
        return Err("公众号文章编号无效".into());
    }
    Ok(format!(
        "https://weread.qq.com/web/mp/content?reviewId={}",
        encode_uri_component(trimmed)
    ))
}

/// Real WeChat Read web reader URL using the hashed book slug.
/// Official Accounts (`MP_WXS_*`) open the WeChat Read web shelf directly because
/// cold navigation to `/web/mp/reader/<hash>` renders a blank SPA page.
pub fn reader_url(book_id: &str) -> Result<String, String> {
    if !valid_id(book_id) {
        return Err("书目编号无效".into());
    }
    if is_mp_book(book_id) {
        Ok("https://weread.qq.com/web/shelf".into())
    } else {
        let hash = calc_hash(book_id);
        Ok(format!("https://weread.qq.com/web/reader/{hash}"))
    }
}

pub fn site_url() -> &'static str {
    "https://weread.qq.com/"
}

fn valid_uid(uid: &str) -> bool {
    let n = uid.len();
    (8..=80).contains(&n) && uid.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

pub fn valid_id(id: &str) -> bool {
    let n = id.len();
    (1..=64).contains(&n)
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn valid_cookie_token(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 64
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn valid_cookie_value(val: &str) -> bool {
    !val.is_empty()
        && val.len() <= 2048
        && val
            .bytes()
            .all(|b| b >= 0x20 && b != 0x7f && b != b';')
}

pub fn anonymous_headers() -> Vec<(String, String)> {
    vec![
        ("User-Agent".into(), USER_AGENT.into()),
        ("Accept".into(), "application/json, text/plain, */*".into()),
        ("Referer".into(), "https://weread.qq.com/".into()),
        ("Origin".into(), "https://weread.qq.com".into()),
    ]
}

pub fn auth_headers(session: &Session) -> Vec<(String, String)> {
    let mut headers = anonymous_headers();
    headers.push(("x-vid".into(), session.vid.clone()));
    headers.push(("x-skey".into(), session.skey.clone()));
    headers.push(("Cookie".into(), session.cookie_header()));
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
        let mut cookies = BTreeMap::new();
        cookies.insert("wr_vid".into(), vid.clone());
        cookies.insert("wr_skey".into(), token.to_string());
        if let Some(rt) = value
            .get("refreshToken")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && valid_cookie_value(s))
        {
            cookies.insert("wr_rt".into(), rt.to_string());
        }
        return Ok(LoginUpdate::Success(Session {
            vid,
            skey: token.to_string(),
            name: String::new(),
            cookies,
        }));
    }
    let code = value.get("logicCode").and_then(Value::as_str).unwrap_or("");
    Ok(match code {
        "NEED_OTP" => LoginUpdate::NeedOtp,
        "LOGIN_TIMEOUT" | "EXPIRED" | "QR_EXPIRED" | "OTP_EXPIRED" => LoginUpdate::Expired,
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

/// Extracts WeChat Read's auth error code (`-2010`, `-2012`, `-2013`, `-12013`) if present.
pub fn auth_error_code(body: &str) -> Option<i64> {
    let value: Value = serde_json::from_str(body).ok()?;
    let code = value
        .get("errcode")
        .or_else(|| value.get("errCode"))
        .and_then(Value::as_i64)?;
    if matches!(code, -2010 | -2012 | -2013 | -12013) {
        Some(code)
    } else {
        None
    }
}

pub fn is_renewal_dead(body: &str) -> bool {
    matches!(auth_error_code(body), Some(-2013 | -12013))
}

pub fn renewal_succeeded(status: u16, body: &str) -> bool {
    if !(200..300).contains(&status) {
        return false;
    }
    serde_json::from_str::<Value>(body).ok().is_some_and(|v| {
        v.get("succ").and_then(Value::as_i64) == Some(1)
            || v.get("succ").and_then(Value::as_str) == Some("1")
    })
}

/// Detects WeChat Read risk-control / rate-limit codes (`-2041`, `-2014`) that
/// must NOT be mistaken for an expired login session.
pub fn risk_control_error(body: &str) -> Option<&'static str> {
    let value: Value = serde_json::from_str(body).ok()?;
    let code = value
        .get("errcode")
        .or_else(|| value.get("errCode"))
        .and_then(Value::as_i64)?;
    match code {
        -2041 => Some(
            "微信读书限制了当前账号的公众号接口访问（-2041，登录态仍有效）：请在手机微信读书 App 打开任意公众号阅读一篇文章（或在浏览器书架打开完成验证），等待片刻后再试，无需重新扫码",
        ),
        -2014 => Some("请求过于频繁（-2014），请稍候几分钟后再试"),
        _ => None,
    }
}

pub fn unauthorized(status: u16, body: &str) -> bool {
    if risk_control_error(body).is_some() {
        return false;
    }
    if status == 401 {
        return true;
    }
    if body.contains("用户不存在") || body.contains("LOGIN ERR") {
        return true;
    }
    if let Some(code) = auth_error_code(body) {
        // Guard against false positives if a 200 payload still carries real data.
        if status >= 400 {
            return true;
        }
        if let Ok(value) = serde_json::from_str::<Value>(body) {
            let has_payload = value.get("books").is_some()
                || value.get("data").is_some()
                || value.get("format").is_some()
                || value.get("name").is_some();
            return !has_payload && matches!(code, -2010 | -2012 | -2013 | -12013);
        }
    }
    false
}

pub fn parse_shelf(body: &str) -> Result<ShelfData, String> {
    let value: Value = serde_json::from_str(body).map_err(|_| "书架不是 JSON".to_string())?;
    if unauthorized(200, body) {
        return Err("登录已失效".into());
    }
    let Some(items) = value.get("books").and_then(Value::as_array) else {
        return Ok(ShelfData {
            books: Vec::new(),
            archives: Vec::new(),
            last_read_book_id: None,
        });
    };

    let mut books = Vec::new();
    for item in items {
        let book = item.get("book").unwrap_or(item);
        let Some(id) = json_id(book.get("bookId")).filter(|id| valid_id(id)) else {
            continue;
        };
        let title = text_field(book, &["title", "bookTitle"]).unwrap_or_else(|| "未命名".into());
        let author = text_field(book, &["author", "authorName"]).unwrap_or_default();
        let category = text_field(book, &["category"]).unwrap_or_default();
        let format = text_field(book, &["format"]).map(|f| f.to_ascii_lowercase());
        let updated = item
            .get("readUpdateTime")
            .or_else(|| book.get("readUpdateTime"))
            .or_else(|| item.get("updateTime"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let progress = book
            .get("progress")
            .and_then(Value::as_u64)
            .map(|n| u32::try_from(n).unwrap_or(100).min(100));
        let finished = book
            .get("finished")
            .and_then(Value::as_bool)
            .or_else(|| book.get("finishReading").and_then(Value::as_u64).map(|n| n != 0))
            .unwrap_or(false);
        let cover = book
            .get("cover")
            .and_then(Value::as_str)
            .and_then(normalize_image_url);
        books.push(Book {
            id,
            title,
            author,
            updated,
            progress,
            finished,
            cloud_chapter_uid: None,
            format,
            category,
            cover,
        });
    }

    let mut last_read_book_id: Option<String> = None;
    let mut max_progress_time: i64 = -1;

    if let Some(progress_list) = value.get("bookProgress").and_then(Value::as_array) {
        for entry in progress_list {
            let Some(id) = json_id(entry.get("bookId")) else {
                continue;
            };
            let p_time = entry.get("updateTime").and_then(Value::as_i64).unwrap_or(0);
            if p_time > max_progress_time {
                max_progress_time = p_time;
                last_read_book_id = Some(id.clone());
            }
            let Some(book) = books.iter_mut().find(|book| book.id == id) else {
                continue;
            };
            if let Some(p) = entry
                .get("progress")
                .and_then(Value::as_u64)
                .map(|n| u32::try_from(n).unwrap_or(100).min(100))
            {
                book.progress = Some(p);
                if p >= 100 {
                    book.finished = true;
                }
            }
            if entry.get("finished").and_then(Value::as_bool) == Some(true) {
                book.finished = true;
            }
            if let Some(uid) = entry
                .get("chapterUid")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .filter(|&u| u > 0)
            {
                book.cloud_chapter_uid = Some(uid);
            }
            if p_time > book.updated {
                book.updated = p_time;
            }
        }
    }

    let mut archives = Vec::new();
    if let Some(raw_archives) = value.get("archive").and_then(Value::as_array) {
        for entry in raw_archives {
            let Some(ids_val) = entry.get("bookIds").and_then(Value::as_array) else {
                continue;
            };
            let name = text_field(entry, &["name"]).unwrap_or_else(|| "未命名分组".into());
            let book_ids: Vec<String> = ids_val
                .iter()
                .filter_map(|v| json_id(Some(v)))
                .filter(|id| valid_id(id))
                .collect();
            if !book_ids.is_empty() {
                archives.push(ShelfArchive { name, book_ids });
            }
        }
    }

    books.sort_by(|a, b| {
        b.updated
            .cmp(&a.updated)
            .then_with(|| a.title.cmp(&b.title))
    });
    books.truncate(500);
    Ok(ShelfData {
        books,
        archives,
        last_read_book_id,
    })
}

fn u32_field(item: &Value, keys: &[&str]) -> Option<u32> {
    for key in keys {
        let Some(val) = item.get(*key) else {
            continue;
        };
        if let Some(n) = val.as_u64().and_then(|n| u32::try_from(n).ok()) {
            return Some(n);
        }
        if let Some(s) = val.as_str()
            && let Ok(n) = s.trim().parse::<u32>()
        {
            return Some(n);
        }
    }
    None
}

fn parse_chapter_array(list: &[Value]) -> Vec<Chapter> {
    let mut chapters = Vec::new();
    for (position, item) in list.iter().enumerate() {
        let Some(uid) = u32_field(item, &["chapterUid", "uid"]) else {
            continue;
        };
        if uid == 0 {
            continue;
        }
        let title =
            text_field(item, &["title", "chapterTitle"]).unwrap_or_else(|| format!("第 {uid} 章"));
        let level = u32_field(item, &["level"]).unwrap_or(1).clamp(1, 6);
        let idx = u32_field(item, &["chapterIdx", "idx"]).unwrap_or((position + 1) as u32);
        chapters.push(Chapter {
            uid,
            title,
            level,
            idx,
            review_id: None,
            publish_time: None,
            doc_url: None,
        });
    }
    chapters
}

pub fn parse_chapters(body: &str) -> Result<Vec<Chapter>, String> {
    let value: Value = serde_json::from_str(body).map_err(|_| "目录不是 JSON".to_string())?;
    let list = value
        .pointer("/data/0/updated")
        .or_else(|| value.pointer("/data/0/chapters"))
        .or_else(|| value.pointer("/data/0/chapterInfos"))
        .or_else(|| value.get("updated"))
        .or_else(|| value.get("chapters"))
        .or_else(|| value.get("chapterInfos"))
        .or_else(|| value.pointer("/data/updated"))
        .or_else(|| value.pointer("/data/chapters"))
        .or_else(|| value.pointer("/data/chapterInfos"))
        .or_else(|| value.pointer("/reader/chapterInfos"))
        .and_then(Value::as_array);
    let Some(list) = list else {
        if let Some(code) = value
            .get("errcode")
            .or_else(|| value.get("errCode"))
            .and_then(Value::as_i64)
            && code != 0
        {
            return Err("目录读取失败，登录可能已失效".into());
        }
        return Ok(Vec::new());
    };

    Ok(parse_chapter_array(list))
}

/// Fallback parser for `https://weread.qq.com/web/reader/<hash>` SSR HTML.
///
/// User-imported books (`CB_*`) and single-article uploads may return an empty
/// `/web/book/chapterInfos` list while still embedding `reader.chapterInfos` or
/// `reader.currentChapter` (plus `reader.bookInfo.format`) inside
/// `window.__INITIAL_STATE__`.
pub fn parse_reader_page_chapters(html: &str) -> (Vec<Chapter>, Option<String>) {
    let Some(json_str) = extract_initial_state_json(html) else {
        return (Vec::new(), None);
    };
    let Ok(state) = serde_json::from_str::<Value>(json_str) else {
        return (Vec::new(), None);
    };

    let format = state
        .pointer("/reader/bookInfo/format")
        .or_else(|| state.pointer("/book/bookInfo/format"))
        .or_else(|| state.pointer("/bookInfo/format"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| matches!(s.as_str(), "epub" | "pdf" | "txt"));

    for ptr in [
        "/reader/chapterInfos",
        "/reader/chapters",
        "/chapterInfos",
        "/book/chapterInfos",
    ] {
        if let Some(list) = state.pointer(ptr).and_then(Value::as_array) {
            let chapters = parse_chapter_array(list);
            if !chapters.is_empty() {
                return (chapters, format);
            }
        }
    }

    // Single-chapter fallback from reader.currentChapter / reader.chapterInfo.
    for ptr in ["/reader/currentChapter", "/reader/chapterInfo"] {
        if let Some(item) = state.pointer(ptr)
            && let Some(uid) = u32_field(item, &["chapterUid", "uid"])
            && uid > 0
        {
            let title = text_field(item, &["title", "chapterTitle"])
                .or_else(|| {
                    state
                        .pointer("/reader/bookInfo/title")
                        .and_then(Value::as_str)
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or_else(|| "正文".to_string());
            let idx = u32_field(item, &["chapterIdx", "idx"]).unwrap_or(1);
            return (
                vec![Chapter {
                    uid,
                    title,
                    level: 1,
                    idx,
                    review_id: None,
                    publish_time: None,
                    doc_url: None,
                }],
                format,
            );
        }
    }

    (Vec::new(), format)
}

#[derive(Default)]
struct RawMpEntry {
    review_id: String,
    title: String,
    publish_time: Option<i64>,
    doc_url: Option<String>,
}

fn normalize_unix_secs(raw: i64) -> Option<i64> {
    if raw <= 0 {
        None
    } else if raw > 10_000_000_000 {
        Some(raw / 1000)
    } else {
        Some(raw)
    }
}

fn extract_mp_timestamp(node: &Value, fallback: Option<i64>) -> Option<i64> {
    let mp_info = node.get("mpInfo");
    for source in [Some(node), mp_info].into_iter().flatten() {
        for key in [
            "createTime",
            "publishTime",
            "updateTime",
            "create_time",
            "publish_time",
        ] {
            if let Some(ts) = source.get(key).and_then(Value::as_i64).and_then(normalize_unix_secs) {
                return Some(ts);
            }
        }
    }
    fallback
}

fn extract_mp_doc_url(node: &Value) -> Option<String> {
    let mp_info = node.get("mpInfo");
    for source in [mp_info, Some(node)].into_iter().flatten() {
        for key in ["doc_url", "docUrl", "articleUrl", "url"] {
            if let Some(raw) = source.get(key).and_then(Value::as_str)
                && let Some(valid) = validate_external_article_url(raw)
            {
                return Some(valid);
            }
        }
        for key in ["originalId", "original_id"] {
            if let Some(raw) = source.get(key).and_then(Value::as_str).map(str::trim)
                && raw.len() == 22
                && !raw.starts_with("WR")
                && raw
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'~' | b'-' | b'_'))
            {
                let short = raw.replace('~', "_");
                if let Some(valid) =
                    validate_external_article_url(&format!("https://mp.weixin.qq.com/s/{short}"))
                {
                    return Some(valid);
                }
            }
        }
    }
    None
}

fn extract_mp_entry(node: &Value, fallback_time: Option<i64>) -> Option<RawMpEntry> {
    let inner = node.get("review").unwrap_or(node);
    let rid = inner
        .get("reviewId")
        .or_else(|| inner.get("review_id"))
        .or_else(|| node.get("reviewId"))
        .or_else(|| node.get("review_id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let mp_info = inner.get("mpInfo").or_else(|| node.get("mpInfo"));
    let title = mp_info
        .and_then(|m| text_field(m, &["title", "name"]))
        .or_else(|| text_field(inner, &["title", "articleTitle", "abstract"]))
        .or_else(|| text_field(node, &["title", "articleTitle", "abstract"]))
        .unwrap_or_default();
    let publish_time = extract_mp_timestamp(inner, extract_mp_timestamp(node, fallback_time));
    let doc_url = extract_mp_doc_url(inner).or_else(|| extract_mp_doc_url(node));
    Some(RawMpEntry {
        review_id: rid,
        title,
        publish_time,
        doc_url,
    })
}

fn entries_to_chapters(entries: Vec<RawMpEntry>) -> Vec<Chapter> {
    let mut seen = std::collections::BTreeSet::new();
    let mut chapters = Vec::new();
    for entry in entries {
        if !seen.insert(entry.review_id.clone()) {
            continue;
        }
        let uid = (chapters.len() + 1) as u32;
        chapters.push(Chapter {
            uid,
            title: if entry.title.is_empty() {
                format!("公众号文章 #{uid}")
            } else {
                entry.title
            },
            level: 1,
            idx: uid,
            review_id: Some(entry.review_id),
            publish_time: entry.publish_time,
            doc_url: entry.doc_url,
        });
    }
    chapters
}

/// Parses Tier 1 paginated response from `GET /web/mp/articles?bookId=...&offset=...`.
/// Flattens every broadcast's `subReviews[]` and advances `next_offset` by the number of
/// top-level broadcast groups (`reviews.len()`).
pub fn parse_mp_web_articles(body: &str, offset: usize) -> Result<MpArticlePage, String> {
    if let Some(msg) = risk_control_error(body) {
        return Err(msg.to_string());
    }
    let value: Value =
        serde_json::from_str(body).map_err(|_| "公众号文章列表不是 JSON".to_string())?;
    let reviews = value.get("reviews").and_then(Value::as_array);
    let Some(reviews) = reviews else {
        if let Some(code) = value
            .get("errcode")
            .or_else(|| value.get("errCode"))
            .and_then(Value::as_i64)
            && code != 0
        {
            return Err(format!("公众号文章列表接口返回错误（{code}）"));
        }
        return Ok(MpArticlePage {
            articles: Vec::new(),
            next_offset: offset,
            has_more: false,
            source: "web-articles",
        });
    };

    let group_count = reviews.len();
    let mut entries = Vec::new();
    for grp in reviews {
        let grp_time = extract_mp_timestamp(grp, None);
        let mut found_in_sub = false;
        if let Some(subs) = grp.get("subReviews").and_then(Value::as_array) {
            for sub in subs {
                if let Some(entry) = extract_mp_entry(sub, grp_time) {
                    entries.push(entry);
                    found_in_sub = true;
                }
            }
        }
        if !found_in_sub && let Some(entry) = extract_mp_entry(grp, grp_time) {
            entries.push(entry);
        }
    }

    let articles = entries_to_chapters(entries);
    let has_more_flag = value.get("hasMore").and_then(Value::as_i64);
    let has_more = group_count > 0 && has_more_flag != Some(0);
    let step = if group_count > 0 {
        group_count.max(20)
    } else {
        0
    };

    Ok(MpArticlePage {
        articles,
        next_offset: offset.saturating_add(step),
        has_more,
        source: "web-articles",
    })
}

/// Parses Tier 2 paginated response from `GET https://i.weread.qq.com/mp/chapters?...`.
pub fn parse_mp_mobile_chapters(
    body: &str,
    offset: usize,
    count: usize,
) -> Result<MpArticlePage, String> {
    if let Some(msg) = risk_control_error(body) {
        return Err(msg.to_string());
    }
    let value: Value =
        serde_json::from_str(body).map_err(|_| "公众号历史文章不是 JSON".to_string())?;
    let data = value.get("data").and_then(Value::as_array);
    let Some(data) = data else {
        if let Some(code) = value
            .get("errcode")
            .or_else(|| value.get("errCode"))
            .and_then(Value::as_i64)
            && code != 0
        {
            return Err(format!("公众号历史文章接口返回错误（{code}）"));
        }
        return Ok(MpArticlePage {
            articles: Vec::new(),
            next_offset: offset,
            has_more: false,
            source: "mobile-chapters",
        });
    };

    let raw_count = data.len();
    let mut entries = Vec::new();
    for item in data {
        if let Some(entry) = extract_mp_entry(item, None) {
            entries.push(entry);
        }
    }
    let articles = entries_to_chapters(entries);
    let has_more = match value.get("hasMore").and_then(Value::as_i64) {
        Some(0) => false,
        Some(_) => raw_count > 0,
        None => raw_count >= count.saturating_sub(5).max(1),
    };

    Ok(MpArticlePage {
        articles,
        next_offset: offset.saturating_add(raw_count),
        has_more,
        source: "mobile-chapters",
    })
}

/// Parses WeChat Read Official Account (`MP_WXS_*`) article metadata from `/api/mp/cover`
/// or nested envelopes into reader `Chapter` entries carrying `reviewId`.
pub fn parse_mp_cover(body: &str) -> Result<Vec<Chapter>, String> {
    if let Some(msg) = risk_control_error(body) {
        return Err(msg.to_string());
    }
    let value: Value = serde_json::from_str(body).map_err(|_| "公众号文章信息不是 JSON".to_string())?;
    let mut collected: Vec<RawMpEntry> = Vec::new();
    collect_mp_entries(&value, None, &mut collected);
    Ok(entries_to_chapters(collected))
}

fn collect_mp_entries(value: &Value, fallback_time: Option<i64>, out: &mut Vec<RawMpEntry>) {
    match value {
        Value::Array(items) => {
            for item in items {
                collect_mp_entries(item, fallback_time, out);
            }
        }
        Value::Object(map) => {
            let local_time = extract_mp_timestamp(value, fallback_time);
            if let Some(entry) = extract_mp_entry(value, local_time) {
                out.push(entry);
            }
            for key in [
                "data",
                "reviews",
                "articles",
                "items",
                "subReviews",
                "review",
                "article",
                "cover",
                "mpInfo",
            ] {
                if let Some(child) = map.get(key) {
                    collect_mp_entries(child, local_time, out);
                }
            }
        }
        _ => {}
    }
}

/// Parses HTML returned by `GET /web/mp/content?reviewId=...`, preferring the
/// `#js_content` / `.rich_media_content` container when present.
pub fn parse_mp_article_html(body: &str) -> Result<ChapterText, String> {
    if let Some(msg) = risk_control_error(body) {
        return Err(msg.to_string());
    }
    let trimmed = body.trim();
    if trimmed.starts_with('{')
        && let Ok(val) = serde_json::from_str::<Value>(trimmed)
    {
        if let Some(html) = val
            .get("content")
            .or_else(|| val.get("html"))
            .or_else(|| val.get("data"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            return parse_mp_article_html(html);
        }
        return Err("公众号正文接口未返回文章内容".into());
    }

    let focused = extract_div_by_marker(body, "id=\"js_content\"")
        .or_else(|| extract_div_by_marker(body, "id='js_content'"))
        .or_else(|| extract_div_by_marker(body, "rich_media_content"))
        .unwrap_or(body);
    parse_chapter_body(focused)
}

fn extract_div_by_marker<'a>(html: &'a str, marker: &str) -> Option<&'a str> {
    let lower = html.to_ascii_lowercase();
    let hit = lower.find(marker)?;
    let tag_start = lower[..hit].rfind("<div")?;
    let content_start = lower[hit..].find('>')? + hit + 1;
    let mut depth: usize = 1;
    let mut pos = content_start;
    let bytes = lower.as_bytes();
    while pos < bytes.len() {
        let Some(rel) = lower[pos..].find('<') else {
            break;
        };
        let i = pos + rel;
        let rest = &lower[i..];
        if rest.starts_with("<div")
            && rest
                .as_bytes()
                .get(4)
                .is_none_or(|b| b.is_ascii_whitespace() || *b == b'>')
        {
            depth += 1;
            pos = i + 4;
        } else if rest.starts_with("</div") {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(&html[tag_start..i]);
            }
            pos = i + 5;
        } else {
            pos = i + 1;
        }
    }
    Some(&html[tag_start..])
}

pub fn parse_book_info(body: &str) -> BookInfo {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return BookInfo {
            format: None,
            title: None,
            author: None,
            intro: None,
            auth_error: None,
        };
    };
    let auth_error = value
        .get("errCode")
        .or_else(|| value.get("errcode"))
        .and_then(Value::as_i64)
        .filter(|c| matches!(c, -2010 | -2012 | -2013 | -12013));
    let format = text_field(&value, &["format"]).map(|f| f.to_ascii_lowercase());
    let title = text_field(&value, &["title"]);
    let author = text_field(&value, &["author"]);
    let intro = value
        .get("intro")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(600).collect());
    BookInfo {
        format,
        title,
        author,
        intro,
        auth_error,
    }
}

pub fn parse_book_progress(body: &str) -> Option<CloudProgress> {
    let value: Value = serde_json::from_str(body).ok()?;
    let book = value.get("book").unwrap_or(&value);
    let chapter_uid = book
        .get("chapterUid")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&u| u > 0);
    let chapter_idx = book
        .get("chapterIdx")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok());
    let progress = book
        .get("progress")
        .and_then(Value::as_u64)
        .map(|n| u32::try_from(n).unwrap_or(100).min(100));
    let update_time = book
        .get("updateTime")
        .or_else(|| book.get("readUpdateTime"))
        .and_then(Value::as_i64);
    if chapter_uid.is_none() && progress.is_none() {
        return None;
    }
    Some(CloudProgress {
        chapter_uid,
        chapter_idx,
        progress,
        update_time,
    })
}

pub fn parse_chapter_body(body: &str) -> Result<ChapterText, String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err("这一章没有正文".into());
    }
    let maybe_unescaped = decode_entity_escaped_html(trimmed);
    let candidate = maybe_unescaped.trim();
    if candidate.starts_with('<') {
        return Ok(blocks_from_html(candidate));
    }
    let value: Value =
        serde_json::from_str(trimmed).map_err(|_| "章节正文不是可读的文本".to_string())?;
    if let Some(code) = value
        .get("errcode")
        .or_else(|| value.get("errCode"))
        .and_then(Value::as_i64)
        && code != 0
        && value.get("content").is_none()
    {
        return Err("章节读取失败，登录可能已失效".into());
    }
    if value.get("encryptKey").is_some()
        || value.get("encrypt").and_then(Value::as_bool) == Some(true)
    {
        return Ok(ChapterText {
            paragraphs: Vec::new(),
            blocks: Vec::new(),
            encrypted: true,
            truncated: false,
        });
    }
    let content = value
        .get("content")
        .or_else(|| value.get("text"))
        .or_else(|| value.pointer("/chapter/content"))
        .unwrap_or(&value);
    Ok(blocks_from_content(content))
}

/// Converts decoded plain text (from `t_0 + t_1`) into a [`ChapterText`].
pub fn parse_plain_chapter(text: &str) -> ChapterText {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return ChapterText {
            paragraphs: Vec::new(),
            blocks: Vec::new(),
            encrypted: false,
            truncated: false,
        };
    }
    let maybe_html = decode_entity_escaped_html(trimmed);
    if maybe_html.trim_start().starts_with('<') {
        return blocks_from_html(maybe_html.trim());
    }
    let blocks = split_plain(trimmed)
        .into_iter()
        .map(|p| ChapterBlock::plain("text", p))
        .collect();
    limit_blocks(blocks, false)
}

fn normalize_store_book(info: &Value, outer: &Value) -> Option<StoreBook> {
    let id = json_id(info.get("bookId")).filter(|id| valid_id(id))?;
    let title = text_field(info, &["title", "bookTitle"]).unwrap_or_else(|| "未命名".into());
    let author = text_field(info, &["author", "authorName"]).unwrap_or_default();
    let intro = info
        .get("intro")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .chars()
        .take(400)
        .collect();
    let category = text_field(info, &["category"]).unwrap_or_default();
    let rating = info
        .get("newRating")
        .and_then(Value::as_u64)
        .filter(|&r| r > 0)
        .map(|r| format!("{:.1}%", (r as f64) / 10.0));
    let rating_title = info
        .pointer("/newRatingDetail/title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let reading_count = outer
        .get("readingCount")
        .or_else(|| info.get("readingCount"))
        .and_then(Value::as_u64);
    let cover = info
        .get("cover")
        .and_then(Value::as_str)
        .and_then(normalize_image_url);
    let rank = outer
        .get("searchIdx")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&r| r > 0);
    Some(StoreBook {
        id,
        title,
        author,
        intro,
        category,
        rating,
        rating_title,
        reading_count,
        cover,
        rank,
    })
}

pub fn parse_search_results(body: &str, max_idx: usize) -> Result<SearchPage, String> {
    let value: Value = serde_json::from_str(body).map_err(|_| "搜索结果不是 JSON".to_string())?;
    let raw_list = value
        .get("books")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut books = Vec::new();
    for item in &raw_list {
        let info = item.get("bookInfo").unwrap_or(item);
        if let Some(book) = normalize_store_book(info, item) {
            books.push(book);
        }
    }
    let total_count = value
        .get("totalCount")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or(books.len());
    let has_more = !books.is_empty()
        && (value.get("hasMore").and_then(Value::as_i64) == Some(1)
            || value.get("hasMore").and_then(Value::as_bool) == Some(true));
    let next_max_idx = max_idx + books.len();
    Ok(SearchPage {
        books,
        total_count,
        has_more,
        next_max_idx,
    })
}

/// Parses `window.__INITIAL_STATE__.categoryStoreModule.categoryBookList` from
/// `https://weread.qq.com/web/category/<id>`.
pub fn parse_category_books(html: &str) -> Result<Vec<StoreBook>, String> {
    let json_str =
        extract_initial_state_json(html).ok_or_else(|| "未能解析榜单页面数据".to_string())?;
    let state: Value =
        serde_json::from_str(json_str).map_err(|_| "榜单页面数据格式异常".to_string())?;
    let list = state
        .pointer("/categoryStoreModule/categoryBookList")
        .and_then(Value::as_array)
        .ok_or_else(|| "榜单暂无数据".to_string())?;
    let mut books = Vec::new();
    for item in list {
        let info = item.get("bookInfo").unwrap_or(item);
        if let Some(book) = normalize_store_book(info, item) {
            books.push(book);
        }
    }
    Ok(books)
}

fn extract_initial_state_json(html: &str) -> Option<&str> {
    let marker = "window.__INITIAL_STATE__=";
    let at = html.find(marker)?;
    let start_rel = html[at + marker.len()..].find('{')?;
    let start = at + marker.len() + start_rel;
    let bytes = html.as_bytes();
    let mut depth: usize = 0;
    let mut in_string = false;
    let mut quote: u8 = 0;
    let mut escaped = false;
    for (offset, &b) in bytes[start..].iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == quote {
                in_string = false;
            }
            continue;
        }
        if b == b'"' || b == b'\'' {
            in_string = true;
            quote = b;
            continue;
        }
        if b == b'{' {
            depth += 1;
        } else if b == b'}' {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(&html[start..=start + offset]);
            }
        }
    }
    None
}

/// Parses community thoughts for a chapter from `/web/review/list?listType=11`.
pub fn parse_chapter_thoughts(body: &str) -> Vec<ChapterThought> {
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return Vec::new();
    };
    let Some(reviews) = value.get("reviews").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in reviews {
        let r = entry.get("review").unwrap_or(entry);
        let content = r
            .get("content")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        let mark_text = r
            .get("abstract")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if content.is_empty() {
            continue;
        }
        let author = r
            .pointer("/user/name")
            .or_else(|| entry.pointer("/user/name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("书友")
            .chars()
            .take(30)
            .collect();
        let likes = entry
            .get("likesCount")
            .or_else(|| r.get("likesCount"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        out.push(ChapterThought {
            author,
            mark_text: mark_text.chars().take(240).collect(),
            content: content.chars().take(600).collect(),
            likes,
        });
    }
    out
}

pub fn parse_notes(
    bookmarks_body: Option<&str>,
    reviews_body: Option<&str>,
    chapters: &[Chapter],
) -> Vec<BookNote> {
    let chapter_titles: HashMap<u32, (usize, String)> = chapters
        .iter()
        .enumerate()
        .map(|(idx, ch)| (ch.uid, (idx, ch.title.clone())))
        .collect();

    let mut notes = Vec::new();

    if let Some(body) = bookmarks_body
        && let Ok(value) = serde_json::from_str::<Value>(body)
        && let Some(updated) = value.get("updated").and_then(Value::as_array)
    {
        for item in updated {
            let mark_text = item
                .get("markText")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if mark_text.is_empty() {
                continue;
            }
            let chapter_uid = item
                .get("chapterUid")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0);
            let chapter_title = item
                .get("chapterName")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| chapter_titles.get(&chapter_uid).map(|(_, t)| t.clone()))
                .unwrap_or_else(|| {
                    if chapter_uid > 0 {
                        format!("第 {chapter_uid} 章")
                    } else {
                        "未分章".into()
                    }
                });
            let create_time = item.get("createTime").and_then(Value::as_i64).unwrap_or(0);
            let range_start = parse_range_start(item.get("range").and_then(Value::as_str));
            notes.push(BookNote {
                chapter_uid,
                chapter_title,
                kind: "highlight".into(),
                mark_text: mark_text.to_string(),
                content: String::new(),
                create_time,
                range_start,
            });
        }
    }

    if let Some(body) = reviews_body
        && let Ok(value) = serde_json::from_str::<Value>(body)
        && let Some(reviews) = value.get("reviews").and_then(Value::as_array)
    {
        for entry in reviews {
            let r = entry.get("review").unwrap_or(entry);
            let content = r
                .get("content")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let mark_text = r
                .get("abstract")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if content.is_empty() && mark_text.is_empty() {
                continue;
            }
            let review_type = r.get("type").and_then(Value::as_i64).unwrap_or(1);
            let kind = if review_type == 4 {
                "summary"
            } else {
                "thought"
            };
            let chapter_uid = r
                .get("chapterUid")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0);
            let chapter_title = r
                .get("chapterName")
                .or_else(|| r.get("chapterTitle"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| chapter_titles.get(&chapter_uid).map(|(_, t)| t.clone()))
                .unwrap_or_else(|| {
                    if kind == "summary" {
                        "全书点评".into()
                    } else if chapter_uid > 0 {
                        format!("第 {chapter_uid} 章")
                    } else {
                        "未分章".into()
                    }
                });
            let create_time = r.get("createTime").and_then(Value::as_i64).unwrap_or(0);
            let range_start = parse_range_start(r.get("range").and_then(Value::as_str));
            notes.push(BookNote {
                chapter_uid,
                chapter_title,
                kind: kind.into(),
                mark_text: mark_text.to_string(),
                content: content.to_string(),
                create_time,
                range_start,
            });
        }
    }

    notes.sort_by(|a, b| {
        let ord_a = if a.kind == "summary" {
            0usize
        } else {
            chapter_titles
                .get(&a.chapter_uid)
                .map(|(i, _)| i + 1)
                .unwrap_or(usize::MAX)
        };
        let ord_b = if b.kind == "summary" {
            0usize
        } else {
            chapter_titles
                .get(&b.chapter_uid)
                .map(|(i, _)| i + 1)
                .unwrap_or(usize::MAX)
        };
        ord_a
            .cmp(&ord_b)
            .then_with(|| a.chapter_uid.cmp(&b.chapter_uid))
            .then_with(|| a.range_start.cmp(&b.range_start))
            .then_with(|| a.create_time.cmp(&b.create_time))
    });
    notes
}

fn parse_range_start(range: Option<&str>) -> u64 {
    range
        .and_then(|r| r.split('-').next())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

pub fn chapter_markdown(book: &str, author: &str, chapter: &str, text: &ChapterText) -> String {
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
    if !text.blocks.is_empty() {
        for block in &text.blocks {
            match block.kind.as_str() {
                "heading" => {
                    out.push_str("### ");
                    out.push_str(&block.text);
                    out.push_str("\n\n");
                }
                "subheading" => {
                    out.push_str("#### ");
                    out.push_str(&block.text);
                    out.push_str("\n\n");
                }
                "quote" => {
                    for line in block.text.lines() {
                        out.push_str("> ");
                        out.push_str(line);
                        out.push('\n');
                    }
                    out.push('\n');
                }
                "code" => {
                    let fence = if block.text.contains("```") {
                        "````"
                    } else {
                        "```"
                    };
                    out.push_str(fence);
                    out.push('\n');
                    out.push_str(&block.text);
                    if !block.text.ends_with('\n') {
                        out.push('\n');
                    }
                    out.push_str(fence);
                    out.push_str("\n\n");
                }
                "divider" => {
                    out.push_str("---\n\n");
                }
                "list-item" => {
                    out.push_str("- ");
                    if !block.parts.is_empty() {
                        for part in &block.parts {
                            if part.kind == "footnote" {
                                out.push_str("（注：");
                                out.push_str(&part.text);
                                out.push('）');
                            } else {
                                out.push_str(&part.text);
                            }
                        }
                    } else {
                        out.push_str(&block.text);
                    }
                    out.push_str("\n\n");
                }
                "image" => {
                    out.push('*');
                    out.push_str(&block.text);
                    out.push_str("*\n\n");
                }
                _ => {
                    if !block.parts.is_empty() {
                        for part in &block.parts {
                            if part.kind == "footnote" {
                                out.push_str("（注：");
                                out.push_str(&part.text);
                                out.push('）');
                            } else {
                                out.push_str(&part.text);
                            }
                        }
                    } else {
                        out.push_str(&block.text);
                    }
                    out.push_str("\n\n");
                }
            }
        }
    } else {
        for paragraph in &text.paragraphs {
            out.push_str(paragraph);
            out.push_str("\n\n");
        }
    }
    out
}

pub fn notes_markdown(book: &str, author: &str, notes: &[BookNote]) -> String {
    let mut out = String::new();
    out.push_str("# ");
    out.push_str(book.trim());
    out.push_str(" · 读书笔记\n");
    if !author.trim().is_empty() {
        out.push('\n');
        out.push_str(author.trim());
        out.push('\n');
    }
    out.push('\n');
    if notes.is_empty() {
        out.push_str("这本书还没有划线或想法。\n");
        return out;
    }

    let mut current_chapter = String::new();
    for note in notes {
        if note.chapter_title != current_chapter {
            current_chapter = note.chapter_title.clone();
            out.push_str("## ");
            out.push_str(&current_chapter);
            out.push_str("\n\n");
        }
        if !note.mark_text.is_empty() {
            for line in note.mark_text.lines() {
                out.push_str("> ");
                out.push_str(line);
                out.push('\n');
            }
            out.push('\n');
        }
        if !note.content.is_empty() {
            out.push_str("- **想法**：");
            out.push_str(&note.content);
            out.push_str("\n\n");
        }
    }
    out
}

pub fn absorb_cookies(session: &mut Session, headers: &[(String, String)]) {
    let extra = extract_cookies(headers);
    for (key, raw) in extra {
        if key == "wr_skey" {
            session.skey = raw.clone();
        } else if key == "wr_vid" && valid_id(&raw) {
            session.vid = raw.clone();
        }
        session.cookies.insert(key, raw);
    }
}

pub fn extract_cookies(headers: &[(String, String)]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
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
        if raw.is_empty() || !valid_cookie_token(key) || !valid_cookie_value(raw) {
            continue;
        }
        out.insert(key.to_string(), raw.to_string());
    }
    out
}

fn decode_entity_escaped_html(input: &str) -> String {
    if input.starts_with("&lt;") && input.contains("&gt;") {
        let mut out = String::with_capacity(input.len());
        push_decoded(&mut out, input);
        out
    } else {
        input.to_string()
    }
}

fn blocks_from_content(content: &Value) -> ChapterText {
    match content {
        Value::String(text) => parse_plain_chapter(text),
        Value::Array(items) => {
            let mut blocks = Vec::new();
            for item in items {
                if let Some(text) = item.as_str() {
                    for line in split_plain(text) {
                        blocks.push(ChapterBlock::plain("text", line));
                    }
                } else if let Some(text) = item.get("text").and_then(Value::as_str) {
                    for line in split_plain(text) {
                        blocks.push(ChapterBlock::plain("text", line));
                    }
                }
            }
            limit_blocks(blocks, false)
        }
        _ => ChapterText {
            paragraphs: Vec::new(),
            blocks: Vec::new(),
            encrypted: false,
            truncated: false,
        },
    }
}

pub fn blocks_from_html(html: &str) -> ChapterText {
    let blocks = html_to_blocks(html);
    limit_blocks(blocks, false)
}

/// Parses and canonicalizes a remote image URL once via [`url::Url`].
///
/// Rejects backslashes (`\`), userinfo (`@` in authority), non-default ports,
/// IP literals, `localhost`, and any control/whitespace characters so the
/// canonical URL sent to the host transport and the cookie-origin check can
/// never disagree.
pub fn parse_image_url(raw: &str) -> Option<Url> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return None;
    }
    if trimmed
        .bytes()
        .any(|b| b < 0x20 || b == 0x7f || b.is_ascii_whitespace() || b == b'\\')
    {
        return None;
    }
    let candidate = if let Some(rest) = trimmed.strip_prefix("//") {
        format!("https://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        // Upgrade HTTP image URLs to HTTPS because OpenIDEA `net:<host>` grants HTTPS.
        format!("https://{rest}")
    } else if trimmed.starts_with("https://") {
        trimmed.to_string()
    } else {
        return None;
    };

    // Reject any `@` inside the raw authority component (including empty userinfo like `https://@host/`).
    let after_scheme = candidate.strip_prefix("https://")?;
    let raw_authority = after_scheme.split(['/', '?', '#']).next()?;
    if raw_authority.is_empty() || raw_authority.contains('@') || raw_authority.contains('\\') {
        return None;
    }

    let parsed = Url::parse(&candidate).ok()?;
    if parsed.scheme() != "https"
        || parsed.port().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.as_str().contains('\\')
    {
        return None;
    }
    match parsed.host()? {
        Host::Domain(domain)
            if !domain.is_empty()
                && !domain.eq_ignore_ascii_case("localhost")
                && domain.contains('.') =>
        {
            Some(parsed)
        }
        _ => None,
    }
}

/// Validates and canonicalizes a remote image URL extracted from chapter HTML.
pub fn normalize_image_url(raw: &str) -> Option<String> {
    parse_image_url(raw).map(Into::into)
}

/// Narrow HTTPS origin allowlist for attaching WeChat Read image session cookies.
///
/// Only standard-port `https://` URLs with no userinfo/backslashes on explicit
/// first-party WeChat Read hosts receive cookies; all other image hosts omit credentials.
pub fn is_weread_cookie_origin(url: &Url) -> bool {
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.as_str().contains('\\')
    {
        return false;
    }
    matches!(
        url.host(),
        Some(Host::Domain(host))
            if matches!(host, "weread.qq.com" | "res.weread.qq.com" | "i.weread.qq.com")
    )
}

/// Determines the image MIME type from HTTP headers or magic bytes.
pub fn image_mime_type(headers: &[(String, String)], body: &[u8]) -> &'static str {
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("content-type") {
            let ct = value.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
            match ct.as_str() {
                "image/png" => return "image/png",
                "image/jpeg" | "image/jpg" => return "image/jpeg",
                "image/gif" => return "image/gif",
                "image/webp" => return "image/webp",
                "image/svg+xml" => return "image/svg+xml",
                "image/avif" => return "image/avif",
                "image/bmp" => return "image/bmp",
                _ => {}
            }
        }
    }
    if body.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if body.starts_with(&[0xff, 0xd8, 0xff]) {
        "image/jpeg"
    } else if body.starts_with(b"GIF87a") || body.starts_with(b"GIF89a") {
        "image/gif"
    } else if body.len() >= 12 && &body[..4] == b"RIFF" && &body[8..12] == b"WEBP" {
        "image/webp"
    } else if body.starts_with(b"<svg") || body.starts_with(b"<?xml") {
        "image/svg+xml"
    } else {
        "image/jpeg"
    }
}

fn limit_blocks(mut blocks: Vec<ChapterBlock>, encrypted: bool) -> ChapterText {
    let mut used = 0;
    let mut truncated = false;
    blocks.retain(|block| {
        if truncated {
            return false;
        }
        if used + block.text.len() > MAX_CHAPTER_CHARS {
            truncated = true;
            return false;
        }
        used += block.text.len();
        true
    });
    let paragraphs = blocks.iter().map(|b| b.text.clone()).collect();
    ChapterText {
        paragraphs,
        blocks,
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

fn fold_html_newlines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' || ch == '\n' {
            // Skip consecutive newlines and HTML indentation spaces/tabs after a source line break.
            while matches!(chars.peek(), Some('\r' | '\n' | ' ' | '\t')) {
                chars.next();
            }
            let prev = out.chars().next_back();
            let next = chars.peek().copied();
            if let (Some(p), Some(n)) = (prev, next)
                && !p.is_whitespace()
                && !n.is_whitespace()
                && p.is_ascii_alphanumeric()
                && n.is_ascii_alphanumeric()
            {
                out.push(' ');
            }
        } else {
            out.push(ch);
        }
    }
    out.trim().to_string()
}

fn flush_paragraph(
    blocks: &mut Vec<ChapterBlock>,
    parts: &mut Vec<InlinePart>,
    buf: &mut String,
    kind: &str,
) {
    if parts.is_empty() {
        let folded = fold_html_newlines(buf);
        if !folded.is_empty() {
            blocks.push(ChapterBlock::plain(kind, folded));
        }
        buf.clear();
        return;
    }

    if !buf.is_empty() {
        let text = collapse_inline_whitespace(buf);
        if !text.is_empty() {
            parts.push(InlinePart {
                kind: "text".into(),
                text,
            });
        }
        buf.clear();
    }

    // Trim leading/trailing whitespace on the outer text parts of this paragraph.
    if let Some(first) = parts.first_mut()
        && first.kind == "text"
    {
        first.text = first.text.trim_start().to_string();
    }
    if let Some(last) = parts.last_mut()
        && last.kind == "text"
    {
        last.text = last.text.trim_end().to_string();
    }
    parts.retain(|p| !p.text.is_empty());

    let plain: String = parts
        .iter()
        .filter(|p| p.kind == "text")
        .map(|p| p.text.as_str())
        .collect();
    let plain = plain.trim().to_string();
    let has_footnote = parts.iter().any(|p| p.kind == "footnote");

    if !plain.is_empty() || has_footnote {
        blocks.push(ChapterBlock {
            kind: kind.to_string(),
            text: if plain.is_empty() {
                "注释".into()
            } else {
                plain
            },
            parts: if has_footnote {
                std::mem::take(parts)
            } else {
                Vec::new()
            },
            src: None,
            alt: None,
        });
    }
    parts.clear();
}

fn collapse_inline_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_nl = false;
    for ch in s.chars() {
        if ch == '\r' || ch == '\n' {
            if !prev_nl {
                prev_nl = true;
            }
        } else {
            prev_nl = false;
            out.push(ch);
        }
    }
    out
}

fn is_footnote_img(tag_raw: &str) -> bool {
    if extract_html_attr(tag_raw, "data-wr-footernote", 2000).is_some() {
        return true;
    }
    if let Some(cls) = extract_html_attr(tag_raw, "class", 256) {
        let lower = cls.to_ascii_lowercase();
        if lower.contains("qqreader-footnote")
            || lower.contains("footnote")
            || lower.contains("footernote")
        {
            return true;
        }
    }
    for attr in ["src", "data-src"] {
        if let Some(src) = extract_html_attr(tag_raw, attr, 2048) {
            let lower = src.to_ascii_lowercase();
            if lower.contains("zhu_black")
                || lower.contains("zhu_white")
                || lower.contains("footernote")
                || lower.contains("footnote")
            {
                return true;
            }
        }
    }
    false
}

fn extract_img_src(tag_raw: &str) -> Option<String> {
    let data_src = extract_html_attr(tag_raw, "data-src", 2048);
    let src = extract_html_attr(tag_raw, "src", 2048);
    data_src
        .as_deref()
        .and_then(normalize_image_url)
        .or_else(|| src.as_deref().and_then(normalize_image_url))
}

fn extract_svg_images(svg_slice: &str, blocks: &mut Vec<ChapterBlock>) {
    let lower = svg_slice.to_ascii_lowercase();
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find("<image") {
        let start = pos + rel;
        let Some(end_rel) = lower[start..].find('>') else {
            break;
        };
        let end = start + end_rel + 1;
        let tag_raw = &svg_slice[start..end];
        let src = extract_html_attr(tag_raw, "xlink:href", 2048)
            .or_else(|| extract_html_attr(tag_raw, "href", 2048))
            .as_deref()
            .and_then(normalize_image_url);
        if let Some(url) = src {
            blocks.push(ChapterBlock {
                kind: "image".into(),
                text: "[插图]".into(),
                parts: Vec::new(),
                src: Some(url),
                alt: None,
            });
        }
        pos = end;
    }
}

fn is_tag_boundary(b: Option<&u8>) -> bool {
    matches!(b, None | Some(b'>' | b'/' | b' ' | b'\n' | b'\r' | b'\t'))
}

/// Extracts preformatted code text from a `<pre>...</pre>` slice while preserving
/// indentation and newlines, stripping inner markup tags and decoding HTML entities.
fn extract_pre_code(pre_slice: &str) -> String {
    let lower = pre_slice.to_ascii_lowercase();
    let start = match lower.find('>') {
        Some(n) => n + 1,
        None => return String::new(),
    };
    let end = lower.rfind("</pre").unwrap_or(pre_slice.len());
    if start >= end {
        return String::new();
    }
    let inner = &pre_slice[start..end];
    let inner_lower = &lower[start..end];
    let bytes = inner.as_bytes();
    let mut out = String::with_capacity(inner.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let tag_end = inner_lower[i..]
                .find('>')
                .map(|n| i + n + 1)
                .unwrap_or(inner.len());
            let tag = &inner_lower[i..tag_end];
            if (tag.starts_with("<br")
                || tag.starts_with("</p")
                || tag.starts_with("</div")
                || tag.starts_with("</li")
                || tag.starts_with("</tr"))
                && !out.ends_with('\n')
            {
                out.push('\n');
            }
            i = tag_end;
            continue;
        }
        let next = inner[i..].find('<').map(|n| i + n).unwrap_or(inner.len());
        push_decoded(&mut out, &inner[i..next]);
        i = next;
    }
    let normalized = out.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    let first = lines.iter().position(|l| !l.trim().is_empty());
    let last = lines.iter().rposition(|l| !l.trim().is_empty());
    match (first, last) {
        (Some(f), Some(l)) if f <= l => lines[f..=l]
            .iter()
            .map(|line| line.trim_end())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn html_to_blocks(html: &str) -> Vec<ChapterBlock> {
    let lower = html.to_ascii_lowercase();
    let bytes = html.as_bytes();
    let mut blocks: Vec<ChapterBlock> = Vec::new();
    let mut current_kind = "text";
    let mut current_buf = String::new();
    let mut current_parts: Vec<InlinePart> = Vec::new();
    let mut in_blockquote = false;
    let mut in_list_item = false;

    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let rest = &lower[i..];
            if rest.starts_with("<!--") {
                i = skip_block(&lower, i, "-->");
                continue;
            }
            if rest.starts_with("<script") {
                i = skip_block(&lower, i, "</script>");
                continue;
            }
            if rest.starts_with("<style") {
                i = skip_block(&lower, i, "</style>");
                continue;
            }
            if rest.starts_with("<head")
                && matches!(rest.as_bytes().get(5), Some(b'>' | b' ' | b'\n' | b'\t'))
            {
                i = skip_block(&lower, i, "</head>");
                continue;
            }
            if rest.starts_with("<title") {
                i = skip_block(&lower, i, "</title>");
                continue;
            }
            if rest.starts_with("<svg") {
                let end = skip_block(&lower, i, "</svg>");
                flush_paragraph(&mut blocks, &mut current_parts, &mut current_buf, current_kind);
                extract_svg_images(&html[i..end], &mut blocks);
                i = end;
                continue;
            }
            if rest.starts_with("<pre") && is_tag_boundary(rest.as_bytes().get(4)) {
                let end = skip_block(&lower, i, "</pre>");
                flush_paragraph(&mut blocks, &mut current_parts, &mut current_buf, current_kind);
                let code = extract_pre_code(&html[i..end]);
                if !code.is_empty() {
                    blocks.push(ChapterBlock::plain("code", code));
                }
                i = end;
                continue;
            }

            let end = lower[i..]
                .find('>')
                .map(|n| i + n + 1)
                .unwrap_or(html.len());
            let tag_lower = &lower[i..end];
            let tag_raw = &html[i..end];

            let base_kind = |bq: bool, li: bool| {
                if bq {
                    "quote"
                } else if li {
                    "list-item"
                } else {
                    "text"
                }
            };

            if tag_lower.starts_with("<h1") || tag_lower.starts_with("<h2") {
                flush_paragraph(&mut blocks, &mut current_parts, &mut current_buf, current_kind);
                current_kind = "heading";
            } else if tag_lower.starts_with("<h3")
                || tag_lower.starts_with("<h4")
                || tag_lower.starts_with("<h5")
                || tag_lower.starts_with("<h6")
            {
                flush_paragraph(&mut blocks, &mut current_parts, &mut current_buf, current_kind);
                current_kind = "subheading";
            } else if tag_lower.starts_with("</h") {
                flush_paragraph(&mut blocks, &mut current_parts, &mut current_buf, current_kind);
                current_kind = base_kind(in_blockquote, in_list_item);
            } else if tag_lower.starts_with("<blockquote") {
                flush_paragraph(&mut blocks, &mut current_parts, &mut current_buf, current_kind);
                in_blockquote = true;
                current_kind = "quote";
            } else if tag_lower.starts_with("</blockquote") {
                flush_paragraph(&mut blocks, &mut current_parts, &mut current_buf, current_kind);
                in_blockquote = false;
                current_kind = base_kind(false, in_list_item);
            } else if tag_lower.starts_with("<hr") && is_tag_boundary(tag_lower.as_bytes().get(3)) {
                flush_paragraph(&mut blocks, &mut current_parts, &mut current_buf, current_kind);
                if blocks.last().map(|b| b.kind.as_str()) != Some("divider") {
                    blocks.push(ChapterBlock::plain("divider", "---"));
                }
                current_kind = base_kind(in_blockquote, in_list_item);
            } else if tag_lower.starts_with("<li") && is_tag_boundary(tag_lower.as_bytes().get(3)) {
                flush_paragraph(&mut blocks, &mut current_parts, &mut current_buf, current_kind);
                in_list_item = true;
                current_kind = base_kind(in_blockquote, true);
            } else if tag_lower.starts_with("</li") {
                flush_paragraph(&mut blocks, &mut current_parts, &mut current_buf, current_kind);
                in_list_item = false;
                current_kind = base_kind(in_blockquote, false);
            } else if tag_lower.starts_with("<img") {
                if is_footnote_img(tag_raw) {
                    let note = extract_html_attr(tag_raw, "data-wr-footernote", 2000)
                        .or_else(|| extract_html_attr(tag_raw, "alt", 2000))
                        .or_else(|| extract_html_attr(tag_raw, "title", 2000));
                    if let Some(note_text) = note {
                        let before = collapse_inline_whitespace(&current_buf);
                        if !before.is_empty() {
                            current_parts.push(InlinePart {
                                kind: "text".into(),
                                text: before,
                            });
                        }
                        current_buf.clear();
                        current_parts.push(InlinePart {
                            kind: "footnote".into(),
                            text: note_text,
                        });
                    }
                } else {
                    flush_paragraph(
                        &mut blocks,
                        &mut current_parts,
                        &mut current_buf,
                        current_kind,
                    );
                    let src = extract_img_src(tag_raw);
                    let alt = extract_html_attr(tag_raw, "alt", 240);
                    let label = match alt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        Some(a) => format!("[图片: {a}]"),
                        None => "[图片]".into(),
                    };
                    blocks.push(ChapterBlock {
                        kind: "image".into(),
                        text: label,
                        parts: Vec::new(),
                        src,
                        alt,
                    });
                }
            } else if tag_lower.starts_with("<br") {
                flush_paragraph(
                    &mut blocks,
                    &mut current_parts,
                    &mut current_buf,
                    current_kind,
                );
            } else if tag_lower.starts_with("<p")
                || tag_lower.starts_with("</p")
                || tag_lower.starts_with("<div")
                || tag_lower.starts_with("</div")
                || tag_lower.starts_with("<tr")
                || tag_lower.starts_with("</tr")
                || tag_lower.starts_with("<section")
                || tag_lower.starts_with("</section")
            {
                flush_paragraph(&mut blocks, &mut current_parts, &mut current_buf, current_kind);
                current_kind = base_kind(in_blockquote, in_list_item);
            }

            i = end;
            continue;
        }
        let next = html[i..].find('<').map(|n| i + n).unwrap_or(html.len());
        push_decoded(&mut current_buf, &html[i..next]);
        i = next;
    }
    flush_paragraph(&mut blocks, &mut current_parts, &mut current_buf, current_kind);
    blocks
}

fn extract_html_attr(tag: &str, attr_name: &str, max_chars: usize) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let needle = format!("{attr_name}=");
    let bytes = lower.as_bytes();
    let mut search_from = 0;
    let pos = loop {
        let rel = lower[search_from..].find(&needle)?;
        let candidate = search_from + rel;
        let boundary_ok = candidate == 0
            || bytes[candidate - 1].is_ascii_whitespace()
            || bytes[candidate - 1] == b'<';
        if boundary_ok {
            break candidate;
        }
        search_from = candidate + 1;
    };
    let rest = tag[pos + needle.len()..].trim_start();
    let first = rest.as_bytes().first().copied()?;
    let raw = if first == b'"' || first == b'\'' {
        let quote = first as char;
        let inner = &rest[1..];
        let end = inner.find(quote)?;
        &inner[..end]
    } else {
        let end = rest
            .find(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
            .unwrap_or(rest.len());
        &rest[..end]
    };
    let mut decoded = String::new();
    push_decoded(&mut decoded, raw);
    let trimmed = decoded.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.chars().take(max_chars).collect())
    }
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
        if end > 16 {
            out.push('&');
            rest = &rest[1..];
            continue;
        }
        let entity = &rest[1..end];
        if let Some(ch) = decode_entity(entity) {
            out.push(ch);
        } else if entity.starts_with('#') {
            // Unknown numeric entity: drop rather than showing raw code.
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
        "nbsp" | "ensp" | "emsp" | "thinsp" => Some(' '),
        "mdash" => Some('—'),
        "ndash" => Some('–'),
        "hellip" => Some('…'),
        "ldquo" => Some('“'),
        "rdquo" => Some('”'),
        "lsquo" => Some('‘'),
        "rsquo" => Some('’'),
        "middot" => Some('·'),
        "bull" => Some('•'),
        "copy" => Some('©'),
        "times" => Some('×'),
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
        let session = match parse_login_info(
            r#"{"succeed":true,"accessToken":"skey-1","refreshToken":"rt-9","webLoginVid":4242}"#,
        )
        .unwrap()
        {
            LoginUpdate::Success(session) => session,
            other => panic!("{other:?}"),
        };
        assert_eq!(session.vid, "4242");
        assert_eq!(session.skey, "skey-1");
        assert!(session.has_refresh_token());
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
    fn cookie_string_import_parses_all_wr_fields() {
        let session = Session::from_cookie_string(
            "Cookie: wr_vid=12345; wr_skey=abc_123; wr_rt=rt_xyz; wr_gid=999",
        )
        .unwrap();
        assert_eq!(session.vid, "12345");
        assert_eq!(session.skey, "abc_123");
        assert!(session.has_refresh_token());
        assert!(session.cookie_header().contains("wr_gid=999"));
        assert!(Session::from_cookie_string("wr_vid=123").is_err());
    }

    #[test]
    fn shelf_accepts_flat_nested_archives_and_progress() {
        let body = r#"{
            "books": [
                {"bookId":"10","title":"较早","author":"甲","readUpdateTime":1,"format":"epub"},
                {"book":{"bookId":"20","title":"较近","author":"乙"},"readUpdateTime":9}
            ],
            "bookProgress": [{"bookId":"20","progress":42,"chapterUid":7,"updateTime":99}],
            "archive": [{"archiveId":1,"name":"技术书","bookIds":["10","20"]}]
        }"#;
        let shelf = parse_shelf(body).unwrap();
        assert_eq!(shelf.books[0].id, "20");
        assert_eq!(shelf.books[0].progress, Some(42));
        assert_eq!(shelf.books[0].cloud_chapter_uid, Some(7));
        assert_eq!(shelf.last_read_book_id.as_deref(), Some("20"));
        assert_eq!(shelf.archives.len(), 1);
        assert_eq!(shelf.archives[0].name, "技术书");
        assert_eq!(shelf.books[1].format.as_deref(), Some("epub"));
    }

    #[test]
    fn chapters_parse_both_updated_and_chapters_envelopes() {
        let real_api = r#"{"data":[{"bookId":"10","updated":[
            {"chapterUid":1,"chapterIdx":1,"title":"序","level":1},
            {"chapterUid":2,"chapterIdx":2,"title":"正文","level":2}
        ]}]}"#;
        let chapters = parse_chapters(real_api).unwrap();
        assert_eq!(chapters.len(), 2);
        assert_eq!(chapters[1].level, 2);
        assert_eq!(chapters[1].title, "正文");

        let legacy = r#"{"data":[{"bookId":"10","chapters":[
            {"chapterUid":5,"title":"Legacy","level":1}
        ]}]}"#;
        assert_eq!(parse_chapters(legacy).unwrap()[0].uid, 5);
    }

    #[test]
    fn chapter_html_drops_scripts_head_and_preserves_structure() {
        let html = "<head><title>噪声标题</title></head><h2>第一章</h2><p>你好&mdash;世界&amp;你</p><blockquote>引文</blockquote><script>alert(1)</script><img src=x alt=\"示意图\">";
        let text = parse_chapter_body(html).unwrap();
        assert!(!text.paragraphs.iter().any(|p| p.contains("噪声标题")));
        assert!(!text.paragraphs.iter().any(|p| p.contains("alert")));
        assert_eq!(text.blocks[0].kind, "heading");
        assert_eq!(text.blocks[0].text, "第一章");
        assert_eq!(text.blocks[1].text, "你好—世界&你");
        assert_eq!(text.blocks[2].kind, "quote");
        assert_eq!(text.blocks[3].kind, "image");
        assert_eq!(text.blocks[3].text, "[图片: 示意图]");
    }

    #[test]
    fn inline_footnotes_stay_in_paragraph_and_real_images_keep_urls() {
        let html = r#"<p>21. 伊里亚（绰号：“火药桶<img class="qqreader-footnote" src="https://cdn.weread.qq.com/zhu_black.png" alt="“火药桶”为俄语习语，喻指性情暴躁的人。" />中尉”）——警察分局副局长。</p>
            <img data-src="https://res.weread.qq.com/wrepub/epub_3300012345_long_path_segment/OEBPS/Images/character_relationship_map.jpg" src="data:image/gif;base64,R0lGODlhAQABAAAAACw=" alt="人物关系图" />
            <svg viewBox="0 0 100 100"><image xlink:href="https://wfqqreader-1252317822.image.myqcloud.com/cover/diagram.png" /></svg>"#;
        let text = parse_chapter_body(html).unwrap();
        assert_eq!(text.blocks.len(), 3);
        // Footnote did NOT split the paragraph!
        assert_eq!(text.blocks[0].kind, "text");
        assert_eq!(
            text.blocks[0].text,
            "21. 伊里亚（绰号：“火药桶中尉”）——警察分局副局长。"
        );
        assert_eq!(text.blocks[0].parts.len(), 3);
        assert_eq!(text.blocks[0].parts[1].kind, "footnote");
        assert!(text.blocks[0].parts[1].text.contains("俄语习语"));

        // Real image preserved full long URL (>80 chars) from data-src!
        assert_eq!(text.blocks[1].kind, "image");
        assert_eq!(
            text.blocks[1].src.as_deref(),
            Some("https://res.weread.qq.com/wrepub/epub_3300012345_long_path_segment/OEBPS/Images/character_relationship_map.jpg")
        );
        assert_eq!(text.blocks[1].alt.as_deref(), Some("人物关系图"));

        // SVG <image xlink:href> extracted as real image!
        assert_eq!(text.blocks[2].kind, "image");
        assert_eq!(
            text.blocks[2].src.as_deref(),
            Some("https://wfqqreader-1252317822.image.myqcloud.com/cover/diagram.png")
        );
    }

    #[test]
    fn chapter_entity_escaped_html_is_decoded() {
        let escaped = "&lt;p&gt;第一段&lt;/p&gt;&lt;p&gt;第二段&lt;/p&gt;";
        let text = parse_chapter_body(escaped).unwrap();
        assert_eq!(text.paragraphs, vec!["第一段", "第二段"]);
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
            cookies: BTreeMap::new(),
        };
        absorb_cookies(
            &mut session,
            &[
                ("Set-Cookie".into(), "wr_skey=new; Path=/; HttpOnly".into()),
                ("Set-Cookie".into(), "wr_rt=rt123; Path=/; HttpOnly".into()),
            ],
        );
        assert_eq!(session.skey, "new");
        assert_eq!(session.vid, "1");
        assert!(session.has_refresh_token());
    }

    #[test]
    fn reader_urls_use_hashed_book_slug() {
        assert_eq!(
            reader_url("43208843").unwrap(),
            "https://weread.qq.com/web/reader/c9c321c07293508bc9c79df"
        );
        assert!(reader_url("../logout").is_err());
        let text = parse_plain_chapter("一段");
        let md = chapter_markdown("书", "作者", "第一章", &text);
        assert!(md.contains("# 书"));
        assert!(md.contains("## 第一章"));
    }

    #[test]
    fn notes_parser_merges_highlights_and_thoughts_and_exports_markdown() {
        let chapters = vec![Chapter {
            uid: 3,
            title: "第三章".into(),
            level: 1,
            idx: 3,
            review_id: None,
            publish_time: None,
            doc_url: None,
        }];
        let bm = r#"{"updated":[{"chapterUid":3,"markText":"划线句子","range":"100-120","createTime":10}]}"#;
        let rv = r#"{"reviews":[{"review":{"type":1,"chapterUid":3,"abstract":"原句","content":"我的想法","range":"200-220","createTime":20}}]}"#;
        let notes = parse_notes(Some(bm), Some(rv), &chapters);
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0].chapter_title, "第三章");
        let md = notes_markdown("测试书", "作者", &notes);
        assert!(md.contains("> 划线句子"));
        assert!(md.contains("**想法**：我的想法"));
    }

    #[test]
    fn search_results_parse_book_info_and_pagination() {
        let body = r#"{
            "books":[{"bookInfo":{"bookId":"822995","title":"三体","author":"刘慈欣","intro":"科幻","newRating":930,"newRatingDetail":{"title":"神作"}},"readingCount":12000}],
            "totalCount": 50,
            "hasMore": 1
        }"#;
        let page = parse_search_results(body, 0).unwrap();
        assert_eq!(page.books.len(), 1);
        assert_eq!(page.books[0].rating.as_deref(), Some("93.0%"));
        assert_eq!(page.books[0].rating_title.as_deref(), Some("神作"));
        assert!(page.has_more);
        assert_eq!(page.next_max_idx, 1);
    }

    #[test]
    fn category_ssr_html_and_chapter_thoughts_parse_cleanly() {
        let html = r#"<html><script>window.__INITIAL_STATE__={"categoryStoreModule":{"categoryBookList":[{"searchIdx":1,"readingCount":9800,"bookInfo":{"bookId":"822995","title":"三体","author":"刘慈欣","cover":"https://cdn.weread.qq.com/c.jpg","newRating":930}}]}};(function(){})();</script></html>"#;
        let books = parse_category_books(html).unwrap();
        assert_eq!(books.len(), 1);
        assert_eq!(books[0].rank, Some(1));
        assert_eq!(books[0].cover.as_deref(), Some("https://cdn.weread.qq.com/c.jpg"));

        let reviews = r#"{"reviews":[{"likesCount":12,"review":{"abstract":"原句","content":"写得真好","user":{"name":"书友A"}}}]}"#;
        let thoughts = parse_chapter_thoughts(reviews);
        assert_eq!(thoughts.len(), 1);
        assert_eq!(thoughts[0].author, "书友A");
        assert_eq!(thoughts[0].likes, 12);

        let report = report_progress_body("822995", 4, 2, 1_735_000_000, 42).unwrap();
        assert!(report.contains("\"appId\":\"wereader.openidea\""));
        assert!(report.contains("\"s\":\""));
    }

    #[test]
    fn mp_official_account_urls_parsers_and_auth_guards() {
        assert!(is_mp_book("MP_WXS_3593312790"));
        assert!(!is_mp_book("43208843"));
        assert_eq!(
            reader_url("MP_WXS_3593312790").unwrap(),
            "https://weread.qq.com/web/shelf"
        );

        // Bare 403 or -2041 risk control must NOT be treated as expired login.
        assert!(!unauthorized(403, r#"{"errCode":-1,"errMsg":"forbidden"}"#));
        assert!(!unauthorized(499, r#"{"errcode":-2041,"errmsg":"need verify"}"#));
        assert!(risk_control_error(r#"{"errcode":-2041}"#).is_some());
        assert!(unauthorized(401, "{}"));
        assert!(unauthorized(403, r#"{"errCode":-2012}"#));

        let cover = r#"{"data":[{"reviewId":"MP_WXS_1_abc","mpInfo":{"title":"第一篇推送"}}]}"#;
        let chapters = parse_mp_cover(cover).unwrap();
        assert_eq!(chapters.len(), 1);
        assert_eq!(chapters[0].title, "第一篇推送");
        assert_eq!(chapters[0].review_id.as_deref(), Some("MP_WXS_1_abc"));

        let article_html = r#"<html><body><div class="nav">导航</div><div id="js_content"><p>公众号正文第一段。</p><img data-src="https://mmbiz.qpic.cn/img/1.png" alt="配图"/></div><div class="footer">页脚</div></body></html>"#;
        let parsed = parse_mp_article_html(article_html).unwrap();
        assert_eq!(parsed.paragraphs[0], "公众号正文第一段。");
        assert!(!parsed.paragraphs.iter().any(|p| p.contains("导航") || p.contains("页脚")));
        assert!(parsed.blocks.iter().any(|b| b.kind == "image" && b.src.as_deref() == Some("https://mmbiz.qpic.cn/img/1.png")));
    }

    #[test]
    fn mp_paginated_web_and_mobile_parsers_and_url_validators() {
        assert_eq!(
            mp_articles_url("MP_WXS_123", 10).unwrap(),
            "https://weread.qq.com/web/mp/articles?bookId=MP_WXS_123&offset=10"
        );
        assert_eq!(
            mp_chapters_url("MP_WXS_123", 0, 30, false).unwrap(),
            "https://i.weread.qq.com/mp/chapters?bookId=MP_WXS_123&count=30&synckey=0"
        );
        assert_eq!(
            mp_chapters_url("MP_WXS_123", 30, 30, false).unwrap(),
            "https://i.weread.qq.com/mp/chapters?bookId=MP_WXS_123&count=30&offset=30"
        );
        assert_eq!(
            mp_chapters_url("MP_WXS_123", 30, 30, true).unwrap(),
            "https://i.weread.qq.com/mp/chapters?bookId=MP_WXS_123&count=30&offset=30&synckey=0"
        );

        assert_eq!(
            validate_external_article_url("http://mp.weixin.qq.com/s/abc_123").as_deref(),
            Some("https://mp.weixin.qq.com/s/abc_123")
        );
        assert!(validate_external_article_url("https://evil.example/s/abc").is_none());
        assert!(validate_external_article_url("https://mp.weixin.qq.com/other").is_none());

        // Tier 1: one broadcast group with two subReviews -> 2 flattened articles, next_offset += 20 slots
        let web_body = r#"{
            "reviews": [{
                "createTime": 1735000000,
                "subReviews": [
                    {"review": {"reviewId": "r1", "mpInfo": {"title": "头条文章", "originalId": "aBcDeFgHiJkLmNoPqR~uVw"}}},
                    {"review": {"reviewId": "r2", "mpInfo": {"title": "次条文章", "originalId": "WR00000000000000000000"}}}
                ]
            }]
        }"#;
        let page = parse_mp_web_articles(web_body, 5).unwrap();
        assert_eq!(page.articles.len(), 2);
        assert_eq!(page.next_offset, 25);
        assert!(page.has_more);
        assert_eq!(page.articles[0].publish_time, Some(1_735_000_000));
        assert_eq!(
            page.articles[0].doc_url.as_deref(),
            Some("https://mp.weixin.qq.com/s/aBcDeFgHiJkLmNoPqR_uVw")
        );
        assert_eq!(page.articles[1].doc_url, None);

        // Tier 2: i.weread.qq.com/mp/chapters
        let mobile_body = r#"{
            "hasMore": 0,
            "data": [
                {"reviewId": "m1", "createTime": 1735000100, "mpInfo": {"title": "历史文章一", "doc_url": "https://mp.weixin.qq.com/s?__biz=MzA="}}
            ]
        }"#;
        let mpage = parse_mp_mobile_chapters(mobile_body, 30, 30).unwrap();
        assert_eq!(mpage.articles.len(), 1);
        assert_eq!(mpage.next_offset, 31);
        assert!(!mpage.has_more);
        assert_eq!(
            mpage.articles[0].doc_url.as_deref(),
            Some("https://mp.weixin.qq.com/s?__biz=MzA=")
        );
    }

    #[test]
    fn rich_html_blocks_code_divider_list_and_markdown_export() {
        let html = r#"
            <h2>概览</h2>
            <ul><li>第一项</li><li><p>第二项</p></li></ul>
            <hr/><hr>
            <pre><code>fn main() {
    println!("&lt;hello&gt;");
}</code></pre>
        "#;
        let parsed = parse_chapter_body(html).unwrap();
        let kinds: Vec<&str> = parsed.blocks.iter().map(|b| b.kind.as_str()).collect();
        assert_eq!(kinds, vec!["heading", "list-item", "list-item", "divider", "code"]);
        let code_block = &parsed.blocks[4];
        assert!(code_block.text.contains("    println!(\"<hello>\");"));

        let md = chapter_markdown("技术书", "作者", "第一章", &parsed);
        assert!(md.contains("- 第一项"));
        assert!(md.contains("---\n\n"));
        assert!(md.contains("```\nfn main() {\n    println!(\"<hello>\");\n}\n```"));

        let prefs = Prefs {
            shelf_group: "mp".into(),
            ..Prefs::default()
        }
        .clamped();
        assert_eq!(prefs.shelf_group, "mp");
    }

    #[test]
    fn image_url_parser_rejects_backslashes_userinfo_and_scopes_cookie_origins() {
        // Backslash authority confusion and userinfo must be rejected outright.
        assert!(parse_image_url(r"https://sample.myqcloud.com\@weread.qq.com/image.png").is_none());
        assert!(parse_image_url("https://user@weread.qq.com/image.png").is_none());
        assert!(parse_image_url("https://user:pass@res.weread.qq.com/image.png").is_none());
        assert!(parse_image_url("https://@weread.qq.com/image.png").is_none());
        assert!(parse_image_url("https://res.weread.qq.com:8443/image.png").is_none());
        assert!(parse_image_url("https://127.0.0.1/image.png").is_none());
        assert!(parse_image_url("https://localhost/image.png").is_none());
        assert!(parse_image_url(r"https://weread.qq.com/img\a.png").is_none());

        // Extraction from chapter HTML must not preserve the malicious src.
        let html = r#"<p>正文</p><img src="https://sample.myqcloud.com\@weread.qq.com/image.png" alt="bad" />"#;
        let parsed = parse_chapter_body(html).unwrap();
        let img = parsed.blocks.iter().find(|b| b.kind == "image").unwrap();
        assert_eq!(img.src, None);

        // Narrow HTTPS origin allowlist for cookies.
        let allowed = parse_image_url("https://res.weread.qq.com/wrepub/a.png").unwrap();
        assert!(is_weread_cookie_origin(&allowed));
        let cdn = parse_image_url("https://sample.myqcloud.com/a.png").unwrap();
        assert!(!is_weread_cookie_origin(&cdn));
        let unknown_sub = parse_image_url("https://other.weread.qq.com/a.png").unwrap();
        assert!(!is_weread_cookie_origin(&unknown_sub));

        // Image cookie header must omit long-lived wr_rt refresh token.
        let session = Session {
            vid: "7".into(),
            skey: "dummy-skey".into(),
            name: "测试".into(),
            cookies: BTreeMap::from([
                ("wr_rt".into(), "dummy-rt".into()),
                ("wr_gid".into(), "123".into()),
            ]),
        };
        let img_cookie = session.image_cookie_header();
        assert!(img_cookie.contains("wr_skey=dummy-skey"));
        assert!(!img_cookie.contains("wr_rt="));
    }

    #[test]
    fn parse_chapters_and_reader_state_support_cb_imported_books() {
        assert!(is_imported_book("CB_AF9BZjBZcDpx6Zt6YT"));
        assert!(!is_imported_book("822995"));

        // String chapterUid and chapterInfos envelope
        let str_uid_json = r#"{"data":[{"chapterInfos":[{"chapterUid":"3","title":"00 | 开篇词","level":"1","chapterIdx":"1"}]}]}"#;
        let chapters = parse_chapters(str_uid_json).unwrap();
        assert_eq!(chapters.len(), 1);
        assert_eq!(chapters[0].uid, 3);
        assert_eq!(chapters[0].title, "00 | 开篇词");

        // /web/reader SSR __INITIAL_STATE__ with reader.chapterInfos and bookInfo.format
        let ssr_list = r#"<html><script>window.__INITIAL_STATE__={"reader":{"bookInfo":{"title":"开篇词","format":"epub"},"chapterInfos":[{"chapterUid":1,"title":"00 | 开篇词","chapterIdx":1,"level":1}]}};(function(){})();</script></html>"#;
        let (chs, fmt) = parse_reader_page_chapters(ssr_list);
        assert_eq!(fmt.as_deref(), Some("epub"));
        assert_eq!(chs.len(), 1);
        assert_eq!(chs[0].uid, 1);
        assert_eq!(chs[0].title, "00 | 开篇词");

        // /web/reader SSR __INITIAL_STATE__ with empty chapterInfos but currentChapter
        let ssr_single = r#"<html><script>window.__INITIAL_STATE__={"reader":{"bookInfo":{"title":"单篇导入","format":"txt"},"chapterInfos":[],"currentChapter":{"chapterUid":"2"}}};</script></html>"#;
        let (chs2, fmt2) = parse_reader_page_chapters(ssr_single);
        assert_eq!(fmt2.as_deref(), Some("txt"));
        assert_eq!(chs2.len(), 1);
        assert_eq!(chs2[0].uid, 2);
        assert_eq!(chs2[0].title, "单篇导入");
    }

    #[test]
    fn cos_pdf_download_url_parser_validates_strictly() {
        let valid = r#"{"url":"https://weread-epub-1258476243.file.myqcloud.com/user_upload/doc.pdf?sign=abc"}"#;
        let parsed = parse_cos_download_url(valid).unwrap();
        assert_eq!(parsed.host_str(), Some("weread-epub-1258476243.file.myqcloud.com"));
        assert!(!is_weread_cookie_origin(&parsed));

        // Rejects backslash and userinfo confusion in COS download responses.
        let evil = r#"{"url":"https://sample.myqcloud.com\\@weread.qq.com/doc.pdf"}"#;
        assert!(parse_cos_download_url(evil).is_none());
        let userinfo = r#"{"data":{"downloadUrl":"https://user:pass@weread.qq.com/doc.pdf"}}"#;
        assert!(parse_cos_download_url(userinfo).is_none());

        assert!(is_pdf_bytes(b"%PDF-1.7\n..."));
        assert!(is_pdf_bytes(b"\xef\xbb\xbf%PDF-1.4\n"));
        assert!(!is_pdf_bytes(b"<html>not a pdf</html>"));
    }

    #[test]
    fn html_source_newlines_fold_within_paragraph() {
        let html = "<p>亦叫作一个“容器”，但 AWT\n  在不同的场合应用了这个术语。</p><p>Hello\n  world</p>";
        let parsed = parse_chapter_body(html).unwrap();
        assert_eq!(parsed.paragraphs.len(), 2, "{:?}", parsed.paragraphs);
        assert_eq!(
            parsed.paragraphs[0],
            "亦叫作一个“容器”，但 AWT在不同的场合应用了这个术语。"
        );
        assert_eq!(parsed.paragraphs[1], "Hello world");
    }
}
