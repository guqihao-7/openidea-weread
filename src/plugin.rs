//! Tool-window protocol and OpenIDEA command handlers.
//!
//! Nothing sensitive or stateful lives only in instance memory: OpenIDEA may
//! reclaim the WASM instance while idle, so session, preferences, reading
//! progress, and the bounded chapter LRU cache all live in
//! [`openidea_plugin::host::storage`].

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use openidea_plugin::views::{View, ViewEvent, Viewport, Views};
use openidea_plugin::{
    ContentTab, Error, HttpRequest, Invocation, NotificationLevel, Plugin, StatusItem, host,
    register_plugin,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

use crate::client::{
    Chapter, ChapterText, LOGIN_POLL_MS, LoginUpdate, MpArticlePage, Prefs, READ_TIMEOUT_MS,
    Session, USER_AGENT, absorb_cookies, anonymous_headers, auth_headers, book_info_url,
    book_progress_url, bookmark_list_urls, category_page_url, chapter_list_body, chapter_list_urls,
    chapter_markdown, chapter_shard_body, chapter_shard_url, chapter_thoughts_url, confirm_url,
    cos_pdf_direct_url, cos_pdf_download_url, extract_cookies, image_mime_type, is_imported_book,
    is_mp_book, is_pdf_bytes, is_renewal_dead, is_weread_cookie_origin, legacy_chapter_urls,
    login_info_url, login_uid_url, mp_articles_url, mp_chapters_url, mp_content_url, mp_cover_url,
    notes_markdown, parse_book_info, parse_book_progress, parse_category_books, parse_chapter_body,
    parse_chapter_thoughts, parse_chapters, parse_cos_download_url, parse_image_url,
    parse_login_info, parse_login_uid, parse_mp_article_html, parse_mp_cover,
    parse_mp_mobile_chapters, parse_mp_web_articles, parse_notes, parse_plain_chapter,
    parse_reader_page_chapters, parse_search_results, parse_shelf, parse_user_name, reader_url,
    renewal_body, renewal_succeeded, renewal_url, report_progress_body, report_progress_url,
    review_list_urls, risk_control_error, search_books_url, shelf_add_body, shelf_add_url,
    shelf_urls, site_url, unauthorized, user_info_urls, valid_id, validate_external_article_url,
};
use crate::crypto::{base64_encode, decode_shard, verify_shard};
use crate::qr;

const VIEW: &str = "weread";
const SESSION_KEY: &str = "session";
const LOGIN_KEY: &str = "login.uid";
const LOGIN_COOKIES_KEY: &str = "login.cookies";
const PREFS_KEY: &str = "prefs";
const PROGRESS_PREFIX: &str = "progress.";
const SCROLL_PREFIX: &str = "scroll.";
const CLOUD_PREFIX: &str = "cloud.";
const READING_KEY: &str = "reading";
const CACHE_CHAPTER_PREFIX: &str = "cache.ch2.";
const CACHE_MP_CHAPTER_PREFIX: &str = "cache.mp.ch.";
const CACHE_MP_META_PREFIX: &str = "cache.mp.meta.";
const CACHE_INDEX_KEY: &str = "cache.index";
const CACHE_TOC_PREFIX: &str = "cache.toc.";
const CACHE_FORMAT_PREFIX: &str = "cache.fmt.";
const MAX_CACHED_CHAPTERS: usize = 40;
const MP_PAGE_SIZE: usize = 30;
const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;
const MAX_PDF_BYTES: usize = 16 * 1024 * 1024;
const SINGLE_MSG_IMAGE_BYTES: usize = 3 * 1024 * 1024;
/// Exact multiple of 3 bytes so every Base64 chunk decodes independently without mid-stream padding.
const IMAGE_RAW_CHUNK_BYTES: usize = 1_536 * 1024;
const IMAGE_TIMEOUT_MS: u32 = 20_000;
const PDF_TIMEOUT_MS: u32 = 30_000;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MpMeta {
    source: String,
    next_offset: usize,
    has_more: bool,
    degraded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notice: Option<String>,
}

#[derive(Default)]
pub struct Weread;

impl Plugin for Weread {
    fn run_command(
        &mut self,
        id: &str,
        _ctx: &Invocation,
        _arg: Option<&str>,
    ) -> Result<Option<String>, Error> {
        match id {
            "open" => {
                host::reveal_view(VIEW)?;
                Ok(None)
            }
            "open-site" => {
                let url = stored_reading()
                    .ok()
                    .and_then(|cursor| {
                        cursor
                            .get("bookId")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .and_then(|book_id| reader_url(book_id).ok())
                    })
                    .unwrap_or_else(|| site_url().to_string());
                host::open_url(&url)?;
                Ok(None)
            }
            "refresh-shelf" => {
                host::reveal_view(VIEW)?;
                let _ = host::post_view_message(
                    VIEW,
                    &json!({"type": "command-refresh-shelf"}).to_string(),
                );
                Ok(None)
            }
            "import-cookie" => {
                let Some(raw) = host::input("粘贴从浏览器复制的微信读书 Cookie（含 wr_vid 和 wr_skey）", None)? else {
                    return Ok(None);
                };
                match login_with_cookie(&raw) {
                    Ok(reply) => {
                        let _ = host::reveal_view(VIEW);
                        let _ = host::post_view_message(VIEW, &reply.to_string());
                        host::notify(
                            NotificationLevel::Info,
                            "微信读书",
                            "Cookie 登录成功，书架已就绪。",
                        );
                        Ok(None)
                    }
                    Err(msg) => Err(Error::Invalid(msg)),
                }
            }
            "logout" => {
                clear_session()?;
                let prefs = load_prefs();
                touch_status("", &prefs);
                host::notify(
                    NotificationLevel::Info,
                    "微信读书",
                    "已退出。下次打开侧边栏时重新扫码或导入 Cookie。",
                );
                let _ = host::post_view_message(VIEW, &json!({"type": "logged-out"}).to_string());
                Ok(None)
            }
            "read-here" => {
                let cursor = stored_reading()?;
                let book_id = cursor.get("bookId").and_then(Value::as_str).unwrap_or("");
                let uid = cursor
                    .get("chapterUid")
                    .and_then(Value::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(0);
                if book_id.is_empty() || uid == 0 {
                    return Err(Error::Invalid("先在侧边栏打开一章".into()));
                }
                let mut session =
                    load_session()?.ok_or_else(|| Error::Invalid("还没有登录".into()))?;
                let title = cursor
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("本章");
                let book_title = cursor
                    .get("bookTitle")
                    .and_then(Value::as_str)
                    .unwrap_or("微信读书");
                let author = cursor.get("author").and_then(Value::as_str).unwrap_or("");
                open_editor(&mut session, book_id, uid, book_title, author, title)?;
                Ok(None)
            }
            "export-notes" => {
                let cursor = stored_reading()?;
                let book_id = cursor.get("bookId").and_then(Value::as_str).unwrap_or("");
                if book_id.is_empty() {
                    return Err(Error::Invalid("先在侧边栏打开一本书".into()));
                }
                let mut session =
                    load_session()?.ok_or_else(|| Error::Invalid("还没有登录".into()))?;
                let book_title = cursor
                    .get("bookTitle")
                    .and_then(Value::as_str)
                    .unwrap_or("微信读书");
                let author = cursor.get("author").and_then(Value::as_str).unwrap_or("");
                open_notes_editor(&mut session, book_id, book_title, author)?;
                Ok(None)
            }
            _ => Err(Error::NotFound(id.into())),
        }
    }
}

impl Views for Weread {
    fn render(
        &mut self,
        _view: &str,
        _viewport: Option<Viewport>,
        _ctx: &Invocation,
    ) -> Result<View, Error> {
        Ok(View::message("微信读书"))
    }

    fn handle(&mut self, view: &str, event: ViewEvent, _ctx: &Invocation) -> Result<(), Error> {
        let ViewEvent::Message(text) = event else {
            return Ok(());
        };
        if view != VIEW {
            return Ok(());
        }
        let req_id = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.get("reqId").cloned());
        let mut reply = match dispatch(&text) {
            Ok(value) => value,
            Err(err) => json!({"type": "error", "message": err}),
        };
        if let (Some(id), Some(obj)) = (req_id, reply.as_object_mut()) {
            obj.insert("reqId".into(), id);
        }
        host::post_view_message(VIEW, &reply.to_string())
    }
}

fn dispatch(text: &str) -> Result<Value, String> {
    let request: Value =
        serde_json::from_str(text).map_err(|_| "页面发来的消息不是 JSON".to_string())?;
    let kind = request.get("type").and_then(Value::as_str).unwrap_or("");
    match kind {
        "hello" => hello(),
        "start-login" => start_login(),
        "poll" => poll(request.get("otp").and_then(Value::as_str)),
        "login-cookie" => login_with_cookie(
            request
                .get("cookie")
                .and_then(Value::as_str)
                .unwrap_or(""),
        ),
        "logout" => {
            clear_session().map_err(|err| err.to_string())?;
            let prefs = load_prefs();
            touch_status("", &prefs);
            Ok(json!({"type": "logged-out"}))
        }
        "shelf" => shelf(),
        "book" => book(
            request.get("bookId").and_then(Value::as_str).unwrap_or(""),
            request.get("force").and_then(Value::as_bool).unwrap_or(false),
        ),
        "mp-more" => mp_more(&request),
        "chapter" => chapter(&request),
        "prefetch-chapter" => prefetch_chapter(&request),
        "fetch-image" => fetch_image(
            request.get("url").and_then(Value::as_str).unwrap_or(""),
            request.get("kind").and_then(Value::as_str) == Some("chapter"),
        ),
        "fetch-pdf" => fetch_pdf(
            request.get("bookId").and_then(Value::as_str).unwrap_or(""),
            request.get("reqId").cloned(),
        ),
        "save-scroll" => save_scroll(&request),
        "notes" => notes(request.get("bookId").and_then(Value::as_str).unwrap_or("")),
        "chapter-thoughts" => chapter_thoughts(&request),
        "export-notes" => export_notes(&request),
        "search-books" => search_books(
            request.get("keyword").and_then(Value::as_str).unwrap_or(""),
            request
                .get("maxIdx")
                .and_then(Value::as_u64)
                .unwrap_or(0) as usize,
        ),
        "category-books" => category_books(
            request
                .get("categoryId")
                .and_then(Value::as_str)
                .unwrap_or("rising"),
        ),
        "add-shelf" => add_shelf(request.get("bookId").and_then(Value::as_str).unwrap_or("")),
        "open-external" => open_external(
            request.get("bookId").and_then(Value::as_str),
            request.get("articleUrl").and_then(Value::as_str),
        ),
        "read-in-editor" => read_in_editor(&request),
        "save-prefs" => save_prefs(&request),
        "clear-cache" => clear_cache(),
        _ => Err("不认识的操作".into()),
    }
}

fn hello() -> Result<Value, String> {
    let prefs = load_prefs();
    let last_reading = stored_reading().ok();
    let Some(mut session) = load_session().map_err(|err| err.to_string())? else {
        touch_status("", &prefs);
        return Ok(json!({
            "type": "hello",
            "loggedIn": false,
            "prefs": prefs,
            "lastReading": Value::Null,
        }));
    };
    match verify_or_renew_session(&mut session) {
        Ok(true) => {
            touch_status(&session.name, &prefs);
            Ok(json!({
                "type": "hello",
                "loggedIn": true,
                "name": session.name,
                "hasRefreshToken": session.has_refresh_token(),
                "prefs": prefs,
                "lastReading": last_reading,
            }))
        }
        Ok(false) => {
            clear_session().ok();
            touch_status("", &prefs);
            Ok(json!({
                "type": "hello",
                "loggedIn": false,
                "prefs": prefs,
                "lastReading": Value::Null,
                "message": "登录已失效，请重新扫码或导入 Cookie",
            }))
        }
        Err(err) => {
            touch_status(&session.name, &prefs);
            Ok(json!({
                "type": "hello",
                "loggedIn": true,
                "name": session.name,
                "hasRefreshToken": session.has_refresh_token(),
                "prefs": prefs,
                "lastReading": last_reading,
                "message": err,
            }))
        }
    }
}

fn start_login() -> Result<Value, String> {
    let (status, response, headers) = fetch_raw(login_uid_url(), None, None, LOGIN_POLL_MS)?;
    if status >= 400 {
        return Err(format!("获取二维码失败（HTTP {status}）"));
    }
    let uid = parse_login_uid(&response)?;
    host::storage::set(LOGIN_KEY, &uid).map_err(|err| err.to_string())?;
    let login_cookies = extract_cookies(&headers);
    if !login_cookies.is_empty()
        && let Ok(raw) = serde_json::to_string(&login_cookies)
    {
        let _ = host::storage::set(LOGIN_COOKIES_KEY, &raw);
    }
    let svg = qr::svg(&confirm_url(&uid)?)?;
    Ok(json!({
        "type": "qr",
        "svg": svg,
        "hint": "用微信扫一扫，确认登录微信读书"
    }))
}

fn poll(otp: Option<&str>) -> Result<Value, String> {
    let Some(uid) = host::storage::get(LOGIN_KEY).map_err(|err| err.to_string())? else {
        return Err("请先刷新二维码".into());
    };
    let mut temp_cookies = load_login_cookies();
    let cookie_header = if temp_cookies.is_empty() {
        None
    } else {
        Some(
            temp_cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("; "),
        )
    };
    let url = login_info_url(&uid, otp)?;
    let (status, response, headers) =
        match fetch_raw(&url, None, cookie_header.as_deref(), LOGIN_POLL_MS) {
            Ok(res) => res,
            Err(err) if is_timeout(&err) => {
                return Ok(json!({"type": "pending", "hint": "等待手机扫码确认…"}));
            }
            Err(err) => return Err(err),
        };
    for (k, v) in extract_cookies(&headers) {
        temp_cookies.insert(k, v);
    }
    if !temp_cookies.is_empty()
        && let Ok(raw) = serde_json::to_string(&temp_cookies)
    {
        let _ = host::storage::set(LOGIN_COOKIES_KEY, &raw);
    }

    if status == 401 || status == 403 {
        // WeChat Read occasionally gates anonymous QR polling with 401/-2013.
        return Ok(json!({
            "type": "qr-blocked",
            "hint": "微信读书扫码接口返回鉴权受限（HTTP 401），建议使用下方「导入 Cookie」登录。"
        }));
    }
    if status >= 400 {
        return Err(format!("登录轮询失败（HTTP {status}）"));
    }
    if response.trim().is_empty() {
        return Ok(json!({"type": "pending", "hint": "等待手机扫码确认…"}));
    }
    match parse_login_info(&response)? {
        LoginUpdate::Success(mut session) => {
            for (k, v) in temp_cookies {
                session.cookies.entry(k).or_insert(v);
            }
            absorb_cookies(&mut session, &headers);
            let _ = refresh_name(&mut session);
            save_session(&session)?;
            let _ = host::storage::delete(LOGIN_KEY);
            let _ = host::storage::delete(LOGIN_COOKIES_KEY);
            let prefs = load_prefs();
            touch_status(&session.name, &prefs);
            Ok(json!({
                "type": "logged-in",
                "name": session.name,
                "hasRefreshToken": session.has_refresh_token(),
            }))
        }
        LoginUpdate::NeedOtp => Ok(json!({"type": "need-otp", "hint": "微信读书要求输入验证码"})),
        LoginUpdate::Expired => {
            let _ = host::storage::delete(LOGIN_KEY);
            let _ = host::storage::delete(LOGIN_COOKIES_KEY);
            Ok(json!({"type": "expired", "hint": "二维码已失效，正在自动刷新…"}))
        }
        LoginUpdate::OtpRejected => {
            Ok(json!({"type": "need-otp", "hint": "验证码不正确，请重试"}))
        }
        LoginUpdate::Rejected(message) => Err(message),
    }
}

fn login_with_cookie(raw: &str) -> Result<Value, String> {
    let mut session = Session::from_cookie_string(raw)?;
    match verify_or_renew_session(&mut session) {
        Ok(true) => {
            save_session(&session)?;
            let _ = host::storage::delete(LOGIN_KEY);
            let _ = host::storage::delete(LOGIN_COOKIES_KEY);
            let prefs = load_prefs();
            touch_status(&session.name, &prefs);
            Ok(json!({
                "type": "logged-in",
                "name": session.name,
                "hasRefreshToken": session.has_refresh_token(),
            }))
        }
        Ok(false) => Err("Cookie 已失效或未登录，请先在浏览器打开微信读书确认已登录后重新复制".into()),
        Err(err) => Err(err),
    }
}

fn shelf() -> Result<Value, String> {
    let mut session = require_session()?;
    let body = fetch_shelf_body(&mut session)?;
    let shelf_data = parse_shelf(&body)?;

    // Remember book formats and cloud chapter cursors for faster opens.
    for book in &shelf_data.books {
        if let Some(fmt) = book.format.as_deref().filter(|s| !s.is_empty()) {
            let _ = host::storage::set(&format!("{CACHE_FORMAT_PREFIX}{}", book.id), fmt);
        }
        if let Some(uid) = book.cloud_chapter_uid {
            let _ = host::storage::set(&format!("{CLOUD_PREFIX}{}", book.id), &uid.to_string());
        }
    }

    let last_reading = stored_reading().ok();
    Ok(json!({
        "type": "shelf",
        "books": shelf_data.books,
        "archives": shelf_data.archives,
        "lastReadBookId": shelf_data.last_read_book_id,
        "lastReading": last_reading,
    }))
}

fn fetch_shelf_body(session: &mut Session) -> Result<String, String> {
    let mut renewed = false;
    loop {
        let mut last_error = "书架读取失败".to_string();
        let mut saw_unauth = false;
        for url in shelf_urls() {
            let (status, body, headers) = fetch_raw(url, Some(session), None, READ_TIMEOUT_MS)?;
            absorb_cookies(session, &headers);
            save_session(session)?;
            if unauthorized(status, &body) {
                saw_unauth = true;
                continue;
            }
            if status >= 400 {
                last_error = format!("书架请求失败（HTTP {status}）");
                continue;
            }
            return Ok(body);
        }
        if saw_unauth {
            if !renewed && try_renew_session(session) {
                renewed = true;
                continue;
            }
            clear_session().ok();
            return Err("登录已失效，请重新扫码或导入 Cookie".into());
        }
        return Err(last_error);
    }
}

fn book(book_id: &str, force: bool) -> Result<Value, String> {
    if !valid_id(book_id) {
        return Err("书目编号无效".into());
    }
    let mut session = require_session()?;
    let is_mp = is_mp_book(book_id);
    let cached_toc = load_cached_toc(book_id);
    let mut mp_meta: Option<MpMeta> = None;

    let (chapters, from_cache) = if is_mp {
        let cached_meta = load_cached_mp_meta(book_id);
        if !force
            && let Some(list) = cached_toc.clone()
            && let Some(meta) = cached_meta.clone()
            && !meta.degraded
        {
            mp_meta = Some(meta);
            (list, true)
        } else {
            match fetch_mp_first_page(&mut session, book_id) {
                Ok((fresh, meta)) if !fresh.is_empty() => {
                    save_cached_toc(book_id, &fresh);
                    save_cached_mp_meta(book_id, &meta);
                    mp_meta = Some(meta);
                    (fresh, false)
                }
                Ok(_) => {
                    if let Some(list) = cached_toc {
                        mp_meta = cached_meta;
                        (list, true)
                    } else {
                        return Err("该公众号暂未获取到可读文章，请点击「浏览器」打开查看".into());
                    }
                }
                Err(err) => {
                    if !err.contains("登录已失效")
                        && let Some(list) = cached_toc
                    {
                        mp_meta = cached_meta;
                        (list, true)
                    } else {
                        return Err(err);
                    }
                }
            }
        }
    } else if !force && let Some(list) = cached_toc.clone() {
        // Still try refreshing from network, falling back to cache on transient error.
        match fetch_chapters_online(&mut session, book_id) {
            Ok(fresh) if !fresh.is_empty() => {
                save_cached_toc(book_id, &fresh);
                (fresh, false)
            }
            Ok(_) => (list, true),
            Err(err) if err.contains("登录已失效") => return Err(err),
            Err(_) => (list, true),
        }
    } else {
        match fetch_chapters_online(&mut session, book_id) {
            Ok(fresh) if !fresh.is_empty() => {
                save_cached_toc(book_id, &fresh);
                (fresh, false)
            }
            Ok(_) => {
                if let Some(list) = cached_toc {
                    (list, true)
                } else {
                    return Err("这本书没有可读的章节目录".into());
                }
            }
            Err(err) => {
                if !err.contains("登录已失效")
                    && let Some(list) = cached_toc
                {
                    (list, true)
                } else {
                    return Err(err);
                }
            }
        }
    };

    // Best-effort cloud progress check for normal books so users resume across phone & IDE.
    let cloud_uid = if is_mp {
        None
    } else {
        fetch_cloud_progress(&mut session, book_id)
            .and_then(|p| p.chapter_uid)
            .or_else(|| {
                host::storage::get(&format!("{CLOUD_PREFIX}{book_id}"))
                    .ok()
                    .flatten()
                    .and_then(|s| s.parse::<u32>().ok())
            })
            .filter(|uid| chapters.iter().any(|ch| ch.uid == *uid))
    };

    let local_uid = if is_mp && force {
        None
    } else {
        host::storage::get(&format!("{PROGRESS_PREFIX}{book_id}"))
            .ok()
            .flatten()
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|uid| chapters.iter().any(|ch| ch.uid == *uid))
    };

    let resume = local_uid
        .or(cloud_uid)
        .or_else(|| chapters.first().map(|c| c.uid))
        .unwrap_or(0);
    let scroll_ratio = load_scroll_ratio(book_id, resume);

    let meta = mp_meta.unwrap_or_default();
    Ok(json!({
        "type": "book",
        "bookId": book_id,
        "isMp": is_mp,
        "chapters": chapters,
        "resumeUid": resume,
        "cloudChapterUid": cloud_uid,
        "scrollRatio": scroll_ratio,
        "fromCache": from_cache,
        "mpHasMore": is_mp && meta.has_more,
        "mpNextOffset": meta.next_offset,
        "mpSource": if is_mp && !meta.source.is_empty() { Value::String(meta.source) } else { Value::Null },
        "mpDegraded": is_mp && meta.degraded,
        "mpNotice": if is_mp { meta.notice } else { None },
    }))
}

fn mp_more(request: &Value) -> Result<Value, String> {
    let book_id = request.get("bookId").and_then(Value::as_str).unwrap_or("");
    if !valid_id(book_id) || !is_mp_book(book_id) {
        return Err("公众号编号无效".into());
    }
    let mut session = require_session()?;
    let mut chapters = load_cached_toc(book_id).unwrap_or_default();
    let mut meta = load_cached_mp_meta(book_id).unwrap_or_else(|| MpMeta {
        source: request
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("web-articles")
            .to_string(),
        next_offset: request
            .get("offset")
            .and_then(Value::as_u64)
            .unwrap_or(chapters.len() as u64) as usize,
        has_more: true,
        degraded: false,
        notice: None,
    });

    if !meta.has_more || meta.degraded || meta.source == "cover-only" {
        return Ok(json!({
            "type": "mp-more",
            "bookId": book_id,
            "chapters": chapters,
            "addedCount": 0,
            "mpHasMore": false,
            "mpNextOffset": meta.next_offset,
            "mpSource": meta.source,
            "mpDegraded": meta.degraded,
            "mpNotice": meta.notice,
        }));
    }

    let page = fetch_mp_next_page(&mut session, book_id, &meta.source, meta.next_offset)?;
    let mut seen: std::collections::BTreeSet<String> = chapters
        .iter()
        .filter_map(|c| c.review_id.clone())
        .collect();
    let mut next_uid = chapters.iter().map(|c| c.uid).max().unwrap_or(0);
    let mut added_count = 0usize;
    for mut article in page.articles {
        if let Some(rid) = article.review_id.as_ref()
            && !seen.insert(rid.clone())
        {
            continue;
        }
        next_uid += 1;
        article.uid = next_uid;
        article.idx = next_uid;
        chapters.push(article);
        added_count += 1;
    }

    let advanced = page.next_offset > meta.next_offset;
    meta.next_offset = page.next_offset;
    meta.has_more = page.has_more && advanced;
    meta.source = page.source.to_string();
    save_cached_toc(book_id, &chapters);
    save_cached_mp_meta(book_id, &meta);

    Ok(json!({
        "type": "mp-more",
        "bookId": book_id,
        "chapters": chapters,
        "addedCount": added_count,
        "mpHasMore": meta.has_more,
        "mpNextOffset": meta.next_offset,
        "mpSource": meta.source,
        "mpDegraded": meta.degraded,
        "mpNotice": meta.notice,
    }))
}

enum MpTierOutcome {
    Page(MpArticlePage),
    Empty,
    RiskControl(String),
    SessionExpired,
    Failed(String),
}

fn fetch_mp_first_page(
    session: &mut Session,
    book_id: &str,
) -> Result<(Vec<Chapter>, MpMeta), String> {
    let mut last_notice: Option<String> = None;

    // Tier 1: /web/mp/articles?bookId=...&offset=0 (rich broadcast list + publish time + doc_url)
    match try_mp_web_articles(session, book_id, 0) {
        MpTierOutcome::Page(page) if !page.articles.is_empty() => {
            let meta = MpMeta {
                source: page.source.to_string(),
                next_offset: page.next_offset,
                has_more: page.has_more,
                degraded: false,
                notice: None,
            };
            return Ok((page.articles, meta));
        }
        MpTierOutcome::SessionExpired => {
            return Err("登录已失效，请重新扫码或导入 Cookie".into());
        }
        MpTierOutcome::RiskControl(msg) => {
            last_notice = Some(msg);
        }
        MpTierOutcome::Page(_) | MpTierOutcome::Empty | MpTierOutcome::Failed(_) => {}
    }

    // Tier 2: i.weread.qq.com/mp/chapters?bookId=...&count=30&synckey=0
    match try_mp_mobile_chapters(session, book_id, 0) {
        MpTierOutcome::Page(page) if !page.articles.is_empty() => {
            let meta = MpMeta {
                source: page.source.to_string(),
                next_offset: page.next_offset,
                has_more: page.has_more,
                degraded: false,
                notice: None,
            };
            return Ok((page.articles, meta));
        }
        MpTierOutcome::SessionExpired => {
            return Err("登录已失效，请重新扫码或导入 Cookie".into());
        }
        MpTierOutcome::RiskControl(msg) => {
            last_notice = Some(msg);
        }
        MpTierOutcome::Page(_) | MpTierOutcome::Empty | MpTierOutcome::Failed(_) => {}
    }

    // Tier 3: /api/mp/cover?bookId=... (resilient latest-article fallback)
    match try_mp_cover_fallback(session, book_id) {
        Ok(chapters) => {
            let notice = last_notice.unwrap_or_else(|| {
                "历史文章分页接口暂时受限，当前展示最新一篇；可点击「浏览器」查看全部历史文章"
                    .into()
            });
            let meta = MpMeta {
                source: "cover-only".into(),
                next_offset: 0,
                has_more: false,
                degraded: true,
                notice: Some(notice),
            };
            Ok((chapters, meta))
        }
        Err(err) => {
            if err.contains("登录已失效") {
                Err(err)
            } else {
                Err(last_notice.unwrap_or(err))
            }
        }
    }
}

fn fetch_mp_next_page(
    session: &mut Session,
    book_id: &str,
    source: &str,
    offset: usize,
) -> Result<MpArticlePage, String> {
    let outcome = match source {
        "mobile-chapters" => try_mp_mobile_chapters(session, book_id, offset),
        _ => try_mp_web_articles(session, book_id, offset),
    };
    match outcome {
        MpTierOutcome::Page(page) => Ok(page),
        MpTierOutcome::Empty => Ok(MpArticlePage {
            articles: Vec::new(),
            next_offset: offset,
            has_more: false,
            source: if source == "mobile-chapters" {
                "mobile-chapters"
            } else {
                "web-articles"
            },
        }),
        MpTierOutcome::SessionExpired => Err("登录已失效，请重新扫码或导入 Cookie".into()),
        MpTierOutcome::RiskControl(msg) => Err(msg),
        MpTierOutcome::Failed(err) => Err(err),
    }
}

fn try_mp_web_articles(session: &mut Session, book_id: &str, offset: usize) -> MpTierOutcome {
    let url = match mp_articles_url(book_id, offset) {
        Ok(u) => u,
        Err(e) => return MpTierOutcome::Failed(e),
    };
    let referer = reader_url(book_id).ok();
    let mut renewed = false;
    loop {
        let (status, text, headers) = match fetch_raw_with_referer(
            &url,
            Some(session),
            None,
            referer.as_deref(),
            READ_TIMEOUT_MS,
        ) {
            Ok(resp) => resp,
            Err(err) => return MpTierOutcome::Failed(err),
        };
        absorb_cookies(session, &headers);
        let _ = save_session(session);
        if let Some(msg) = risk_control_error(&text) {
            return MpTierOutcome::RiskControl(msg.into());
        }
        if unauthorized(status, &text) {
            if !renewed && try_renew_session(session) {
                renewed = true;
                continue;
            }
            if confirm_session_expired(session) {
                return MpTierOutcome::SessionExpired;
            }
            return MpTierOutcome::Failed("公众号文章列表接口拒绝访问".into());
        }
        if status >= 400 {
            return MpTierOutcome::Failed(format!("公众号文章列表拉取失败（HTTP {status}）"));
        }
        return match parse_mp_web_articles(&text, offset) {
            Ok(page) if page.articles.is_empty() && offset == 0 => MpTierOutcome::Empty,
            Ok(page) => MpTierOutcome::Page(page),
            Err(err) => MpTierOutcome::Failed(err),
        };
    }
}

fn try_mp_mobile_chapters(session: &mut Session, book_id: &str, offset: usize) -> MpTierOutcome {
    let referer = reader_url(book_id).ok();
    let attempts: &[bool] = if offset == 0 {
        &[false]
    } else {
        // Retry once with `&synckey=0` if bare `offset` hits WeChat Read `-2041` validation.
        &[false, true]
    };
    let mut last_outcome = MpTierOutcome::Empty;
    for &with_synckey in attempts {
        let url = match mp_chapters_url(book_id, offset, MP_PAGE_SIZE, with_synckey) {
            Ok(u) => u,
            Err(e) => return MpTierOutcome::Failed(e),
        };
        let mut renewed = false;
        loop {
            let (status, text, headers) = match fetch_raw_with_referer(
                &url,
                Some(session),
                None,
                referer.as_deref(),
                READ_TIMEOUT_MS,
            ) {
                Ok(resp) => resp,
                Err(err) => return MpTierOutcome::Failed(err),
            };
            absorb_cookies(session, &headers);
            let _ = save_session(session);
            if let Some(msg) = risk_control_error(&text) {
                if offset > 0 && !with_synckey && text.contains("-2041") {
                    last_outcome = MpTierOutcome::RiskControl(msg.into());
                    break;
                }
                return MpTierOutcome::RiskControl(msg.into());
            }
            if unauthorized(status, &text) {
                if !renewed && try_renew_session(session) {
                    renewed = true;
                    continue;
                }
                if confirm_session_expired(session) {
                    return MpTierOutcome::SessionExpired;
                }
                return MpTierOutcome::Failed("公众号历史文章接口拒绝访问".into());
            }
            if status >= 400 {
                if offset > 0 && !with_synckey && status == 499 {
                    last_outcome = MpTierOutcome::Failed(format!(
                        "公众号历史文章拉取失败（HTTP {status}）"
                    ));
                    break;
                }
                return MpTierOutcome::Failed(format!("公众号历史文章拉取失败（HTTP {status}）"));
            }
            return match parse_mp_mobile_chapters(&text, offset, MP_PAGE_SIZE) {
                Ok(page) if page.articles.is_empty() && offset == 0 => MpTierOutcome::Empty,
                Ok(page) => MpTierOutcome::Page(page),
                Err(err) => MpTierOutcome::Failed(err),
            };
        }
    }
    last_outcome
}

fn try_mp_cover_fallback(session: &mut Session, book_id: &str) -> Result<Vec<Chapter>, String> {
    let url = mp_cover_url(book_id)?;
    let referer = reader_url(book_id).ok();
    let mut renewed = false;
    loop {
        let (status, text, headers) =
            fetch_raw_with_referer(&url, Some(session), None, referer.as_deref(), READ_TIMEOUT_MS)?;
        absorb_cookies(session, &headers);
        save_session(session)?;
        if let Some(msg) = risk_control_error(&text) {
            return Err(msg.into());
        }
        if unauthorized(status, &text) {
            if !renewed && try_renew_session(session) {
                renewed = true;
                continue;
            }
            if confirm_session_expired(session) {
                return Err("登录已失效，请重新扫码或导入 Cookie".into());
            }
            return Err("公众号接口拒绝访问，请点击「浏览器」打开公众号阅读".into());
        }
        if status >= 400 {
            return Err(format!(
                "公众号文章暂无法拉取（HTTP {status}），请点击「浏览器」打开查看"
            ));
        }
        let chapters = parse_mp_cover(&text)?;
        if chapters.is_empty() {
            return Err("该公众号暂未获取到最新文章，请点击「浏览器」打开查看".into());
        }
        return Ok(chapters);
    }
}

fn fetch_chapters_online(session: &mut Session, book_id: &str) -> Result<Vec<Chapter>, String> {
    let body_text = chapter_list_body(book_id)?;
    let mut renewed = false;
    loop {
        let mut last_error = "目录读取失败".to_string();
        let mut saw_unauth = false;
        for url in chapter_list_urls() {
            let (status, text, headers) =
                post_raw(url, body_text.as_bytes(), session, READ_TIMEOUT_MS)?;
            absorb_cookies(session, &headers);
            save_session(session)?;
            if let Some(msg) = risk_control_error(&text) {
                return Err(msg.into());
            }
            if unauthorized(status, &text) {
                saw_unauth = true;
                continue;
            }
            if status >= 400 {
                last_error = format!("目录请求失败（HTTP {status}）");
                continue;
            }
            match parse_chapters(&text) {
                Ok(chapters) if !chapters.is_empty() => return Ok(chapters),
                Ok(_) => {
                    last_error = "这本书没有可读的章节目录".into();
                }
                Err(err) => {
                    last_error = err;
                }
            }
        }
        if saw_unauth {
            if !renewed && try_renew_session(session) {
                renewed = true;
                continue;
            }
            if confirm_session_expired(session) {
                return Err("登录已失效，请重新扫码或导入 Cookie".into());
            }
            // Do NOT return early here: backup endpoints such as `i.weread.qq.com`
            // routinely reject web cookies with 401 even when the session is valid.
            // Fall through to `/web/reader` SSR and `CB_*` single-chapter fallbacks.
        }

        // Fallback: fetch the web reader SSR page (`window.__INITIAL_STATE__`) when
        // chapterInfos returns empty — common for user-imported books (`CB_*`) and single articles.
        if let Ok(page_url) = reader_url(book_id)
            && let Ok((status, html, headers)) =
                fetch_raw(&page_url, Some(session), None, READ_TIMEOUT_MS)
        {
            absorb_cookies(session, &headers);
            let _ = save_session(session);
            if let Some(msg) = risk_control_error(&html) {
                return Err(msg.into());
            }
            if (200..300).contains(&status) {
                let (ssr_chapters, ssr_format) = parse_reader_page_chapters(&html);
                if let Some(fmt) = ssr_format {
                    let _ = host::storage::set(&format!("{CACHE_FORMAT_PREFIX}{book_id}"), &fmt);
                }
                if !ssr_chapters.is_empty() {
                    return Ok(ssr_chapters);
                }
            }
        }

        // Final fallback for single-document user-imported books (`CB_*`) that have no TOC at all.
        if is_imported_book(book_id) {
            return Ok(vec![Chapter {
                uid: 1,
                title: "正文".into(),
                level: 1,
                idx: 1,
                review_id: None,
                publish_time: None,
                doc_url: None,
            }]);
        }

        return Err(last_error);
    }
}

fn fetch_cloud_progress(session: &mut Session, book_id: &str) -> Option<crate::client::CloudProgress> {
    let url = book_progress_url(book_id).ok()?;
    let (status, body, headers) = fetch_raw(&url, Some(session), None, 3_000).ok()?;
    absorb_cookies(session, &headers);
    let _ = save_session(session);
    if !(200..300).contains(&status) {
        return None;
    }
    let progress = parse_book_progress(&body)?;
    if let Some(uid) = progress.chapter_uid {
        let _ = host::storage::set(&format!("{CLOUD_PREFIX}{book_id}"), &uid.to_string());
    }
    Some(progress)
}

fn chapter(request: &Value) -> Result<Value, String> {
    let book_id = request.get("bookId").and_then(Value::as_str).unwrap_or("");
    let uid = request
        .get("chapterUid")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0);
    let force = request
        .get("force")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let review_id = request
        .get("reviewId")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            load_cached_toc(book_id)
                .and_then(|toc| toc.into_iter().find(|c| c.uid == uid).and_then(|c| c.review_id))
        });

    let mut session = require_session()?;
    let (text, from_cache) = if is_mp_book(book_id) {
        read_mp_article_with(&mut session, book_id, uid, review_id.as_deref(), force)?
    } else {
        read_chapter_with(&mut session, book_id, uid, force)?
    };
    remember_progress(book_id, uid)?;

    // Always update READING_KEY so `read-here` and `export-notes` commands work immediately.
    let existing = stored_reading().ok();
    let book_title = request
        .get("bookTitle")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            existing
                .as_ref()
                .filter(|c| c.get("bookId").and_then(Value::as_str) == Some(book_id))
                .and_then(|c| c.get("bookTitle").and_then(Value::as_str))
                .map(ToOwned::to_owned)
        })
        .unwrap_or_else(|| "微信读书".into());
    let author = request
        .get("author")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .or_else(|| {
            existing
                .as_ref()
                .filter(|c| c.get("bookId").and_then(Value::as_str) == Some(book_id))
                .and_then(|c| c.get("author").and_then(Value::as_str))
                .map(ToOwned::to_owned)
        })
        .unwrap_or_default();
    let title = request
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            load_cached_toc(book_id)
                .and_then(|toc| toc.into_iter().find(|c| c.uid == uid).map(|c| c.title))
        })
        .unwrap_or_else(|| format!("第 {uid} 章"));
    save_reading_cursor(book_id, uid, &book_title, &author, &title);

    // Best-effort cloud reading progress sync for normal books so phone & IDE stay in sync.
    if !is_mp_book(book_id) && load_prefs().sync_progress {
        let chapter_idx = request
            .get("chapterIdx")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .or_else(|| {
                load_cached_toc(book_id)
                    .and_then(|toc| toc.into_iter().find(|c| c.uid == uid).map(|c| c.idx))
            })
            .unwrap_or(0);
        report_progress_best_effort(&mut session, book_id, uid, chapter_idx);
    }

    let cached_fmt = host::storage::get(&format!("{CACHE_FORMAT_PREFIX}{book_id}"))
        .ok()
        .flatten();
    let can_view_pdf = is_imported_book(book_id) || cached_fmt.as_deref() == Some("pdf");
    let pdf_available = text.encrypted && can_view_pdf;

    let scroll_ratio = load_scroll_ratio(book_id, uid);
    Ok(json!({
        "type": "chapter",
        "bookId": book_id,
        "chapterUid": uid,
        "isMp": is_mp_book(book_id),
        "paragraphs": text.paragraphs,
        "blocks": text.blocks,
        "encrypted": text.encrypted,
        "pdfAvailable": pdf_available,
        "canViewPdf": can_view_pdf,
        "truncated": text.truncated,
        "fromCache": from_cache,
        "scrollRatio": scroll_ratio,
    }))
}

fn prefetch_chapter(request: &Value) -> Result<Value, String> {
    let book_id = request.get("bookId").and_then(Value::as_str).unwrap_or("");
    let uid = request
        .get("chapterUid")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0);
    if !valid_id(book_id) || uid == 0 || is_mp_book(book_id) {
        return Ok(json!({"type": "prefetched", "ok": false}));
    }
    if load_cached_chapter(book_id, uid).is_some() {
        return Ok(json!({"type": "prefetched", "bookId": book_id, "chapterUid": uid, "ok": true}));
    }
    let Ok(mut session) = require_session() else {
        return Ok(json!({"type": "prefetched", "ok": false}));
    };
    let ok = read_chapter_with(&mut session, book_id, uid, false)
        .map(|(text, _)| !text.encrypted && !text.paragraphs.is_empty())
        .unwrap_or(false);
    Ok(json!({"type": "prefetched", "bookId": book_id, "chapterUid": uid, "ok": ok}))
}

fn report_progress_best_effort(session: &mut Session, book_id: &str, uid: u32, chapter_idx: u32) {
    let now = unix_now_secs();
    let rand_n = (now as u32).wrapping_mul(17).wrapping_add(uid) % 1000;
    let Ok(body) = report_progress_body(book_id, uid, chapter_idx, now, rand_n) else {
        return;
    };
    if let Ok((_status, _text, headers)) =
        post_raw(report_progress_url(), body.as_bytes(), session, 2_500)
    {
        absorb_cookies(session, &headers);
        let _ = save_session(session);
    }
}

fn chapter_thoughts(request: &Value) -> Result<Value, String> {
    let book_id = request.get("bookId").and_then(Value::as_str).unwrap_or("");
    let uid = request
        .get("chapterUid")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0);
    if is_mp_book(book_id) {
        return Ok(json!({
            "type": "chapter-thoughts",
            "bookId": book_id,
            "chapterUid": uid,
            "thoughts": [],
        }));
    }
    let url = chapter_thoughts_url(book_id, uid)?;
    let mut session = require_session()?;
    let body = fetch_first_ok_get(&mut session, &[url])?;
    let thoughts = body
        .as_deref()
        .map(parse_chapter_thoughts)
        .unwrap_or_default();
    Ok(json!({
        "type": "chapter-thoughts",
        "bookId": book_id,
        "chapterUid": uid,
        "thoughts": thoughts,
    }))
}

fn category_books(category_id: &str) -> Result<Value, String> {
    let url = category_page_url(category_id)?;
    let session = load_session().ok().flatten();
    let mut request = HttpRequest::get(&url);
    let headers = match session.as_ref() {
        Some(s) => auth_headers(s),
        None => anonymous_headers(),
    };
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("accept") {
            continue;
        }
        request = request.header(&name, &value);
    }
    request = request.header("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8");
    request.timeout_ms = Some(8_000);
    let response = host::fetch(&request).map_err(|err| friendly_net(err.to_string()))?;
    if response.status >= 400 {
        return Err(format!("榜单加载失败（HTTP {}）", response.status));
    }
    let books = parse_category_books(&response.text())?;
    Ok(json!({
        "type": "category-books",
        "categoryId": category_id,
        "books": books,
    }))
}

fn fetch_image(raw_url: &str, is_chapter: bool) -> Result<Value, String> {
    let Some(canonical_url) = parse_image_url(raw_url) else {
        return Ok(json!({
            "type": "image-error",
            "url": raw_url,
            "message": "图片地址无效",
        }));
    };

    let build_req = |target: &Url, timeout_ms: u32| {
        let mut request = HttpRequest::get(target.as_str())
            .header("User-Agent", USER_AGENT)
            .header("Referer", "https://weread.qq.com/")
            .header("Accept", "image/avif,image/webp,image/apng,image/*,*/*;q=0.8");
        if is_weread_cookie_origin(target)
            && let Ok(Some(session)) = load_session()
        {
            request = request.header("Cookie", &session.image_cookie_header());
        }
        request.timeout_ms = Some(timeout_ms);
        request
    };

    let cos_fallback_url = (canonical_url.query().is_none()
        && canonical_url
            .host_str()
            .is_some_and(|h| h.ends_with(".myqcloud.com")))
    .then(|| {
        let mut fallback = canonical_url.clone();
        fallback.set_query(Some("imageMogr2/thumbnail/2400x2400>/quality/85"));
        fallback
    });

    let mut slow_task: Option<host::Task> = None;
    let first_attempt = host::fetch(&build_req(&canonical_url, 4_000));
    let fetched = match first_attempt {
        Ok(res) => Ok(res),
        Err(err) if is_chapter && is_timeout(&err.to_string()) => {
            // Only open an IDE background task when a genuinely large/slow chapter
            // illustration exceeds the silent 4s budget.
            let task = host::begin_task("微信读书: 加载高清插图", false);
            task.report(0, None, Some("高清插图较大，正在下载…"));
            slow_task = Some(task);
            host::fetch(&build_req(&canonical_url, IMAGE_TIMEOUT_MS))
        }
        Err(err) => Err(err),
    };

    let mut response = match fetched {
        Ok(res) => res,
        Err(Error::Denied(cap)) => {
            let host_name = canonical_url.host_str().unwrap_or_default();
            let friendly = if cap.starts_with("net.http:") {
                format!(
                    "图片重定向到非加密 HTTP 地址（{cap}），已被安全沙箱拦截，请点击「浏览器」查看原图"
                )
            } else if let Some(denied_host) = cap.strip_prefix("net:") {
                if denied_host.eq_ignore_ascii_case(host_name) {
                    format!(
                        "图片域名 {host_name} 未获网络权限（{cap}），请在 设置 › 插件 › 微信读书 中确认勾选并重载插件"
                    )
                } else {
                    format!(
                        "图片从 {host_name} 重定向到 {denied_host}，该目标域名未获网络权限（{cap}）"
                    )
                }
            } else {
                format!("图片加载被拒绝（{cap}），请在 设置 › 插件 › 微信读书 中检查权限")
            };
            return Ok(json!({
                "type": "image-error",
                "url": raw_url,
                "message": friendly,
                "needsPermission": true,
                "deniedCapability": cap,
            }));
        }
        Err(err) => {
            let msg = err.to_string();
            let lower = msg.to_ascii_lowercase();
            let too_large =
                lower.contains("limit") || lower.contains("too large") || lower.contains("16 m");
            if too_large && let Some(fallback) = cos_fallback_url.as_ref() {
                if let Some(task) = slow_task.as_ref() {
                    task.report(0, None, Some("原图超过 16 MB，尝试加载压缩版…"));
                }
                match host::fetch(&build_req(fallback, IMAGE_TIMEOUT_MS)) {
                    Ok(res) if (200..300).contains(&res.status) && !res.body.is_empty() => res,
                    _ => {
                        return Ok(json!({
                            "type": "image-error",
                            "url": raw_url,
                            "message": "图片超过 16 MB 宿主上限，请点击「浏览器」查看原图",
                        }));
                    }
                }
            } else {
                let friendly = if too_large {
                    "图片超过 16 MB 宿主上限，请点击「浏览器」查看原图".into()
                } else {
                    format!("图片加载失败：{msg}")
                };
                return Ok(json!({
                    "type": "image-error",
                    "url": raw_url,
                    "message": friendly,
                }));
            }
        }
    };

    if !(200..300).contains(&response.status) || response.body.is_empty() {
        return Ok(json!({
            "type": "image-error",
            "url": raw_url,
            "message": format!("图片请求失败（HTTP {}）", response.status),
        }));
    }
    if response.body.len() > MAX_IMAGE_BYTES {
        if let Some(fallback) = cos_fallback_url.as_ref()
            && let Ok(res) = host::fetch(&build_req(fallback, IMAGE_TIMEOUT_MS))
            && (200..300).contains(&res.status)
            && !res.body.is_empty()
            && res.body.len() <= MAX_IMAGE_BYTES
        {
            response = res;
        } else {
            return Ok(json!({
                "type": "image-error",
                "url": raw_url,
                "message": "图片超过 16 MB 宿主上限，请点击「浏览器」查看原图",
            }));
        }
    }
    let mime = image_mime_type(&response.headers, &response.body);
    if response.body.len() <= SINGLE_MSG_IMAGE_BYTES {
        let data_url = format!("data:{mime};base64,{}", base64_encode(&response.body));
        return Ok(json!({
            "type": "image-data",
            "url": raw_url,
            "dataUrl": data_url,
        }));
    }

    let chunks: Vec<&[u8]> = response.body.chunks(IMAGE_RAW_CHUNK_BYTES).collect();
    let total = chunks.len();
    for (index, chunk) in chunks.iter().enumerate() {
        if let Some(task) = slow_task.as_ref() {
            task.report(
                (index + 1) as u32,
                Some(total as u32),
                Some("正在传输高清插图…"),
            );
        }
        let payload = json!({
            "type": "image-chunk",
            "url": raw_url,
            "mime": mime,
            "index": index,
            "total": total,
            "chunk": base64_encode(chunk),
        });
        if index + 1 == total {
            return Ok(payload);
        }
        if let Err(err) = host::post_view_message(VIEW, &payload.to_string()) {
            return Ok(json!({
                "type": "image-error",
                "url": raw_url,
                "message": format!("大图传输失败：{err}"),
            }));
        }
    }

    Ok(json!({
        "type": "image-error",
        "url": raw_url,
        "message": "图片为空",
    }))
}

fn fetch_pdf(book_id: &str, req_id: Option<Value>) -> Result<Value, String> {
    if !valid_id(book_id) {
        return Ok(json!({
            "type": "pdf-error",
            "bookId": book_id,
            "message": "书目编号无效",
        }));
    }
    let mut session = match require_session() {
        Ok(s) => s,
        Err(msg) => {
            return Ok(json!({
                "type": "pdf-error",
                "bookId": book_id,
                "message": msg,
            }));
        }
    };

    let task = host::begin_task("微信读书: 下载 PDF", false);
    task.report(0, Some(4), Some("正在获取 PDF 下载地址…"));

    let build_pdf_req = |target: &Url, session: &Session, timeout_ms: u32| {
        let mut req = HttpRequest::get(target.as_str())
            .header("User-Agent", USER_AGENT)
            .header("Referer", "https://weread.qq.com/")
            .header("Accept", "application/pdf,application/json,*/*");
        if is_weread_cookie_origin(target) {
            req = req.header("Cookie", &session.image_cookie_header());
        }
        req.timeout_ms = Some(timeout_ms);
        req
    };

    let map_fetch_error = |err: Error, target: &Url| -> Value {
        match err {
            Error::Denied(cap) => {
                let host_name = target.host_str().unwrap_or_default();
                let friendly = if cap.starts_with("net.http:") {
                    format!(
                        "PDF 重定向到非加密 HTTP 地址（{cap}），已被安全沙箱拦截，请点击「浏览器」阅读"
                    )
                } else if let Some(denied_host) = cap.strip_prefix("net:") {
                    if denied_host.eq_ignore_ascii_case(host_name) {
                        format!(
                            "PDF 域名 {host_name} 未获网络权限（{cap}），请在 设置 › 插件 › 微信读书 中确认勾选并重载插件"
                        )
                    } else {
                        format!(
                            "PDF 从 {host_name} 重定向到 {denied_host}，该目标域名未获网络权限（{cap}），请点击「浏览器」阅读"
                        )
                    }
                } else {
                    format!("PDF 缺少网络权限（{cap}），请在 设置 › 插件 › 微信读书 中允许")
                };
                json!({
                    "type": "pdf-error",
                    "bookId": book_id,
                    "message": friendly,
                    "deniedCapability": cap,
                })
            }
            other => {
                let msg = other.to_string();
                let lower = msg.to_ascii_lowercase();
                let too_large = lower.contains("limit")
                    || lower.contains("too large")
                    || lower.contains("16 m");
                let friendly = if too_large {
                    "该 PDF 超过插件 16 MB 单次下载上限，请点击「浏览器」阅读原版".into()
                } else {
                    format!("PDF 下载失败：{msg}")
                };
                json!({
                    "type": "pdf-error",
                    "bookId": book_id,
                    "message": friendly,
                })
            }
        }
    };

    let endpoint_raw = cos_pdf_download_url(book_id)?;
    let Some(endpoint_url) = parse_image_url(&endpoint_raw) else {
        return Ok(json!({
            "type": "pdf-error",
            "bookId": book_id,
            "message": "PDF 下载地址无效",
        }));
    };

    let mut renewed = false;
    let pdf_bytes: Vec<u8> = loop {
        let first_resp = match host::fetch(&build_pdf_req(&endpoint_url, &session, PDF_TIMEOUT_MS))
        {
            Ok(res) => res,
            Err(err) => return Ok(map_fetch_error(err, &endpoint_url)),
        };
        absorb_cookies(&mut session, &first_resp.headers);
        let _ = save_session(&session);

        if (200..300).contains(&first_resp.status) && is_pdf_bytes(&first_resp.body) {
            break first_resp.body;
        }

        let first_text = String::from_utf8_lossy(&first_resp.body).into_owned();
        if let Some(msg) = risk_control_error(&first_text) {
            return Ok(json!({
                "type": "pdf-error",
                "bookId": book_id,
                "message": msg,
            }));
        }
        if unauthorized(first_resp.status, &first_text) {
            if !renewed && try_renew_session(&mut session) {
                renewed = true;
                continue;
            }
            if confirm_session_expired(&mut session) {
                return Ok(json!({
                    "type": "pdf-error",
                    "bookId": book_id,
                    "message": "登录已失效，请重新扫码或导入 Cookie",
                }));
            }
        }

        // Resolve canonical signed COS download URL and fetch raw PDF bytes without leaking cookies.
        if (200..300).contains(&first_resp.status)
            && let Some(download_url) = parse_cos_download_url(&first_text)
        {
            task.report(1, Some(4), Some("正在下载原始 PDF…"));
            let pdf_resp =
                match host::fetch(&build_pdf_req(&download_url, &session, PDF_TIMEOUT_MS)) {
                    Ok(res) => res,
                    Err(err) => return Ok(map_fetch_error(err, &download_url)),
                };
            if !(200..300).contains(&pdf_resp.status) {
                return Ok(json!({
                    "type": "pdf-error",
                    "bookId": book_id,
                    "message": format!("PDF 文件下载失败（HTTP {}），请点击「浏览器」阅读原版", pdf_resp.status),
                }));
            }
            if pdf_resp.body.len() > MAX_PDF_BYTES {
                return Ok(json!({
                    "type": "pdf-error",
                    "bookId": book_id,
                    "message": "该 PDF 超过插件 16 MB 单次下载上限，请点击「浏览器」阅读原版",
                }));
            }
            if is_pdf_bytes(&pdf_resp.body) {
                break pdf_resp.body;
            }
            return Ok(json!({
                "type": "pdf-error",
                "bookId": book_id,
                "message": "返回内容不是有效的 PDF 文件，请点击「浏览器」阅读原版",
            }));
        }

        // Fallback: try direct `/cos/download?bookId=...` without `getUrl=1`.
        if let Ok(direct_raw) = cos_pdf_direct_url(book_id)
            && let Some(direct_url) = parse_image_url(&direct_raw)
        {
            task.report(1, Some(4), Some("尝试直连下载 PDF…"));
            match host::fetch(&build_pdf_req(&direct_url, &session, PDF_TIMEOUT_MS)) {
                Ok(res)
                    if (200..300).contains(&res.status)
                        && res.body.len() <= MAX_PDF_BYTES
                        && is_pdf_bytes(&res.body) =>
                {
                    break res.body;
                }
                Err(err) => return Ok(map_fetch_error(err, &direct_url)),
                _ => {}
            }
        }

        return Ok(json!({
            "type": "pdf-error",
            "bookId": book_id,
            "message": "未能获取到该书的原始 PDF 文件（可能是付费/加密章节），请点击「浏览器」阅读原版",
        }));
    };

    if pdf_bytes.len() > MAX_PDF_BYTES {
        return Ok(json!({
            "type": "pdf-error",
            "bookId": book_id,
            "message": "该 PDF 超过插件 16 MB 单次下载上限，请点击「浏览器」阅读原版",
        }));
    }

    let _ = host::storage::set(&format!("{CACHE_FORMAT_PREFIX}{book_id}"), "pdf");
    let total_bytes = pdf_bytes.len();
    let chunks: Vec<&[u8]> = pdf_bytes.chunks(IMAGE_RAW_CHUNK_BYTES).collect();
    let total = chunks.len();
    for (index, chunk) in chunks.iter().enumerate() {
        task.report(
            (2 + (index * 2) / total.max(1)) as u32,
            Some(4),
            Some("正在传输 PDF 到阅读器…"),
        );
        let mut payload = json!({
            "type": "pdf-chunk",
            "bookId": book_id,
            "bytes": total_bytes,
            "index": index,
            "total": total,
            "chunk": base64_encode(chunk),
        });
        if index + 1 == total {
            return Ok(payload);
        }
        if let (Some(id), Some(obj)) = (req_id.as_ref(), payload.as_object_mut()) {
            obj.insert("reqId".into(), id.clone());
        }
        if let Err(err) = host::post_view_message(VIEW, &payload.to_string()) {
            return Ok(json!({
                "type": "pdf-error",
                "bookId": book_id,
                "message": format!("PDF 传输失败：{err}"),
            }));
        }
    }

    Ok(json!({
        "type": "pdf-error",
        "bookId": book_id,
        "message": "PDF 内容为空",
    }))
}

fn save_scroll(request: &Value) -> Result<Value, String> {
    let book_id = request.get("bookId").and_then(Value::as_str).unwrap_or("");
    let uid = request
        .get("chapterUid")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0);
    let ratio = request
        .get("ratio")
        .and_then(Value::as_u64)
        .map(|n| n.min(1000) as u32)
        .unwrap_or(0);
    if valid_id(book_id) && uid > 0 {
        let _ = host::storage::set(&format!("{SCROLL_PREFIX}{book_id}"), &format!("{uid}:{ratio}"));
    }
    Ok(json!({"type": "scroll-saved"}))
}

fn load_scroll_ratio(book_id: &str, uid: u32) -> u32 {
    let Ok(Some(raw)) = host::storage::get(&format!("{SCROLL_PREFIX}{book_id}")) else {
        return 0;
    };
    let Some((saved_uid, ratio)) = raw.split_once(':') else {
        return 0;
    };
    if saved_uid.parse::<u32>().ok() == Some(uid) {
        ratio.parse::<u32>().unwrap_or(0).min(1000)
    } else {
        0
    }
}

fn read_in_editor(request: &Value) -> Result<Value, String> {
    let book_id = request.get("bookId").and_then(Value::as_str).unwrap_or("");
    let uid = request
        .get("chapterUid")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0);
    let book_title = request
        .get("bookTitle")
        .and_then(Value::as_str)
        .unwrap_or("微信读书");
    let author = request.get("author").and_then(Value::as_str).unwrap_or("");
    let title = request
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("本章");
    let mut session = require_session()?;
    open_editor(&mut session, book_id, uid, book_title, author, title)?;
    Ok(json!({"type": "editor-opened"}))
}

fn open_editor(
    session: &mut Session,
    book_id: &str,
    uid: u32,
    book_title: &str,
    author: &str,
    title: &str,
) -> Result<(), String> {
    let (text, _from_cache) = if is_mp_book(book_id) {
        let rid = load_cached_toc(book_id)
            .and_then(|toc| toc.into_iter().find(|c| c.uid == uid).and_then(|c| c.review_id));
        read_mp_article_with(session, book_id, uid, rid.as_deref(), false)?
    } else {
        read_chapter_with(session, book_id, uid, false)?
    };
    if text.encrypted || text.paragraphs.is_empty() {
        return Err("这一章是加密或付费试读排版，请用浏览器打开微信读书阅读".into());
    }
    let markdown = chapter_markdown(book_title, author, title, &text);
    let tab_title = format!("{book_title} · {title}");
    host::open_content_tab(&ContentTab {
        key: format!("weread-{book_id}-{uid}"),
        title: tab_title.chars().take(80).collect(),
        file_name: Some("chapter.md".into()),
        language: Some("markdown".into()),
        content: markdown,
        read_only: true,
        actions: Vec::new(),
    })
    .map_err(|err| err.to_string())?;
    save_reading_cursor(book_id, uid, book_title, author, title);
    Ok(())
}

fn notes(book_id: &str) -> Result<Value, String> {
    if !valid_id(book_id) {
        return Err("书目编号无效".into());
    }
    if is_mp_book(book_id) {
        return Ok(json!({
            "type": "notes",
            "bookId": book_id,
            "notes": [],
        }));
    }
    let mut session = require_session()?;
    let list = fetch_book_notes(&mut session, book_id)?;
    Ok(json!({
        "type": "notes",
        "bookId": book_id,
        "notes": list,
    }))
}

fn export_notes(request: &Value) -> Result<Value, String> {
    let book_id = request.get("bookId").and_then(Value::as_str).unwrap_or("");
    let book_title = request
        .get("bookTitle")
        .and_then(Value::as_str)
        .unwrap_or("微信读书");
    let author = request.get("author").and_then(Value::as_str).unwrap_or("");
    if !valid_id(book_id) {
        return Err("书目编号无效".into());
    }
    if is_mp_book(book_id) {
        return Err("公众号订阅不支持导出电子书划线笔记".into());
    }
    let mut session = require_session()?;
    open_notes_editor(&mut session, book_id, book_title, author)?;
    Ok(json!({"type": "notes-exported"}))
}

fn open_notes_editor(
    session: &mut Session,
    book_id: &str,
    book_title: &str,
    author: &str,
) -> Result<(), String> {
    let list = fetch_book_notes(session, book_id)?;
    let markdown = notes_markdown(book_title, author, &list);
    let tab_title = format!("{book_title} · 读书笔记");
    host::open_content_tab(&ContentTab {
        key: format!("weread-notes-{book_id}"),
        title: tab_title.chars().take(80).collect(),
        file_name: Some("notes.md".into()),
        language: Some("markdown".into()),
        content: markdown,
        read_only: true,
        actions: Vec::new(),
    })
    .map_err(|err| err.to_string())?;
    Ok(())
}

fn fetch_book_notes(
    session: &mut Session,
    book_id: &str,
) -> Result<Vec<crate::client::BookNote>, String> {
    let task = host::begin_task("微信读书: 读取笔记", false);
    task.report(0, Some(2), Some("正在拉取划线…"));
    let bookmarks = fetch_first_ok_get(session, &bookmark_list_urls(book_id)?)?;
    task.report(1, Some(2), Some("正在拉取想法…"));
    let reviews = fetch_first_ok_get(session, &review_list_urls(book_id)?)?;
    let chapters = load_cached_toc(book_id).unwrap_or_default();
    Ok(parse_notes(bookmarks.as_deref(), reviews.as_deref(), &chapters))
}

fn fetch_first_ok_get(session: &mut Session, urls: &[String]) -> Result<Option<String>, String> {
    let mut renewed = false;
    loop {
        let mut saw_unauth = false;
        for url in urls {
            let Ok((status, body, headers)) = fetch_raw(url, Some(session), None, READ_TIMEOUT_MS)
            else {
                continue;
            };
            absorb_cookies(session, &headers);
            let _ = save_session(session);
            if let Some(msg) = risk_control_error(&body) {
                return Err(msg.into());
            }
            if unauthorized(status, &body) {
                saw_unauth = true;
                continue;
            }
            if (200..300).contains(&status) {
                return Ok(Some(body));
            }
        }
        if saw_unauth {
            if !renewed && try_renew_session(session) {
                renewed = true;
                continue;
            }
            if confirm_session_expired(session) {
                return Err("登录已失效，请重新扫码或导入 Cookie".into());
            }
            return Ok(None);
        }
        return Ok(None);
    }
}

fn search_books(keyword: &str, max_idx: usize) -> Result<Value, String> {
    let url = search_books_url(keyword, max_idx, 20)?;
    let session = load_session().ok().flatten();
    let (status, body, _) = fetch_raw(&url, session.as_ref(), None, READ_TIMEOUT_MS)?;
    if status >= 400 {
        return Err(format!("搜索失败（HTTP {status}）"));
    }
    let page = parse_search_results(&body, max_idx)?;
    Ok(json!({
        "type": "search-results",
        "keyword": keyword.trim(),
        "books": page.books,
        "totalCount": page.total_count,
        "hasMore": page.has_more,
        "nextMaxIdx": page.next_max_idx,
    }))
}

fn add_shelf(book_id: &str) -> Result<Value, String> {
    let body_text = shelf_add_body(book_id)?;
    let mut session = require_session()?;
    let mut renewed = false;
    loop {
        let (status, text, headers) =
            post_raw(shelf_add_url(), body_text.as_bytes(), &session, READ_TIMEOUT_MS)?;
        absorb_cookies(&mut session, &headers);
        save_session(&session)?;
        if let Some(msg) = risk_control_error(&text) {
            return Err(msg.into());
        }
        if unauthorized(status, &text) {
            if !renewed && try_renew_session(&mut session) {
                renewed = true;
                continue;
            }
            if confirm_session_expired(&mut session) {
                return Err("登录已失效，请重新扫码或导入 Cookie".into());
            }
            return Err("加入书架被拒绝，请在浏览器中操作".into());
        }
        if status >= 400 {
            return Err(format!("加入书架失败（HTTP {status}）"));
        }
        if let Ok(val) = serde_json::from_str::<Value>(&text)
            && let Some(code) = val
                .get("errCode")
                .or_else(|| val.get("errcode"))
                .and_then(Value::as_i64)
            && code != 0
        {
            let msg = val
                .get("errMsg")
                .and_then(Value::as_str)
                .unwrap_or("加入书架被拒绝");
            return Err(msg.to_string());
        }
        return Ok(json!({"type": "added-shelf", "bookId": book_id}));
    }
}

fn read_mp_article_with(
    session: &mut Session,
    book_id: &str,
    uid: u32,
    review_id: Option<&str>,
    force: bool,
) -> Result<(ChapterText, bool), String> {
    if !valid_id(book_id) || uid == 0 {
        return Err("公众号文章编号无效".into());
    }
    let Some(rid) = review_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err("未找到该公众号文章的编号，请点击「浏览器」打开查看".into());
    };
    let cache_key = format!("{CACHE_MP_CHAPTER_PREFIX}{book_id}.{rid}");
    if !force && let Some(cached) = load_cached_chapter_by_key(&cache_key) {
        return Ok((cached, true));
    }

    let task = host::begin_task("微信读书: 加载公众号文章", false);
    task.report(0, Some(2), Some("正在拉取公众号正文…"));
    let url = mp_content_url(rid)?;
    let referer = reader_url(book_id).ok();
    let mut renewed = false;
    loop {
        let (status, body, headers) =
            fetch_raw_with_referer(&url, Some(session), None, referer.as_deref(), READ_TIMEOUT_MS)?;
        absorb_cookies(session, &headers);
        save_session(session)?;
        if let Some(msg) = risk_control_error(&body) {
            return Err(msg.into());
        }
        if unauthorized(status, &body) {
            if !renewed && try_renew_session(session) {
                renewed = true;
                continue;
            }
            if confirm_session_expired(session) {
                return Err("登录已失效，请重新扫码或导入 Cookie".into());
            }
            return Err("该公众号文章暂无法通过网页接口读取，请点击「浏览器」打开查看".into());
        }
        if status >= 400 {
            return Err(format!(
                "公众号文章加载失败（HTTP {status}），请点击「浏览器」打开查看"
            ));
        }
        task.report(1, Some(2), Some("正在解析文章排版…"));
        let parsed = parse_mp_article_html(&body)?;
        if !parsed.paragraphs.is_empty() || !parsed.blocks.is_empty() {
            save_cached_chapter_by_key(cache_key, &parsed);
            return Ok((parsed, false));
        }
        return Err("该公众号文章正文为空或需要验证，请点击「浏览器」打开查看".into());
    }
}

fn read_chapter_with(
    session: &mut Session,
    book_id: &str,
    uid: u32,
    force: bool,
) -> Result<(ChapterText, bool), String> {
    if !valid_id(book_id) || uid == 0 {
        return Err("章节编号无效".into());
    }
    if !force && let Some(cached) = load_cached_chapter(book_id, uid) {
        return Ok((cached, true));
    }

    let task = host::begin_task("微信读书: 加载章节", false);
    let mut renewed = false;

    loop {
        task.report(0, Some(4), Some("正在获取图书格式…"));
        let format = match resolve_book_format(session, book_id) {
            Ok(fmt) => fmt,
            Err(FormatError::Unauthorized) => {
                if !renewed && try_renew_session(session) {
                    renewed = true;
                    continue;
                }
                if confirm_session_expired(session) {
                    return Err("登录已失效，请重新扫码或导入 Cookie".into());
                }
                None
            }
            Err(FormatError::Unknown) => None,
        };

        if let Some(fmt) = format.as_deref() {
            task.report(1, Some(4), Some("正在拉取章节正文…"));
            if let Some(text) = fetch_sharded_chapter(session, book_id, uid, fmt, &task) {
                save_cached_chapter(book_id, uid, &text);
                return Ok((text, false));
            }
            if is_imported_book(book_id) && uid == 1 {
                for probe_uid in [2u32, 3u32] {
                    if let Some(text) =
                        fetch_sharded_chapter(session, book_id, probe_uid, fmt, &task)
                    {
                        save_cached_chapter(book_id, uid, &text);
                        return Ok((text, false));
                    }
                }
            }
            // Shard fetch failed: try session renewal once before giving up or falling back.
            if !renewed && try_renew_session(session) {
                renewed = true;
                continue;
            }
        } else if is_imported_book(book_id) {
            let probe_uids: &[u32] = if uid == 1 { &[1, 2, 3] } else { &[uid] };
            for probe_fmt in ["epub", "txt"] {
                task.report(1, Some(4), Some("正在探测导入书正文格式…"));
                for &probe_uid in probe_uids {
                    if let Some(text) =
                        fetch_sharded_chapter(session, book_id, probe_uid, probe_fmt, &task)
                    {
                        let _ = host::storage::set(
                            &format!("{CACHE_FORMAT_PREFIX}{book_id}"),
                            probe_fmt,
                        );
                        save_cached_chapter(book_id, uid, &text);
                        return Ok((text, false));
                    }
                }
            }
        }

        // Fallback to direct/legacy endpoints (supports plain JSON/HTML responses and mocks).
        task.report(3, Some(4), Some("尝试备用正文接口…"));
        if let Some(result) = fetch_legacy_chapter(session, book_id, uid)? {
            if !result.encrypted && !result.paragraphs.is_empty() {
                save_cached_chapter(book_id, uid, &result);
            }
            return Ok((result, false));
        }

        // If we had a known format and shards failed even after renewal, check if session actually died.
        if confirm_session_expired(session) {
            return Err("登录已失效，请重新扫码或导入 Cookie".into());
        }

        return Ok((
            ChapterText {
                paragraphs: Vec::new(),
                blocks: Vec::new(),
                encrypted: true,
                truncated: false,
            },
            false,
        ));
    }
}

enum FormatError {
    Unauthorized,
    Unknown,
}

fn resolve_book_format(session: &mut Session, book_id: &str) -> Result<Option<String>, FormatError> {
    let cache_key = format!("{CACHE_FORMAT_PREFIX}{book_id}");
    if let Ok(Some(cached)) = host::storage::get(&cache_key)
        && matches!(cached.as_str(), "epub" | "pdf" | "txt")
    {
        return Ok(Some(cached));
    }
    let url = book_info_url(book_id).map_err(|_| FormatError::Unknown)?;
    let (status, body, headers) =
        fetch_raw(&url, Some(session), None, READ_TIMEOUT_MS).map_err(|_| FormatError::Unknown)?;
    absorb_cookies(session, &headers);
    let _ = save_session(session);
    if unauthorized(status, &body) {
        return Err(FormatError::Unauthorized);
    }
    let info = parse_book_info(&body);
    if info.auth_error.is_some() && info.format.is_none() {
        return Err(FormatError::Unauthorized);
    }
    if let Some(fmt) = info.format
        && !fmt.is_empty()
    {
        let _ = host::storage::set(&cache_key, &fmt);
        return Ok(Some(fmt));
    }
    Ok(None)
}

fn fetch_sharded_chapter(
    session: &mut Session,
    book_id: &str,
    uid: u32,
    format: &str,
    task: &host::Task,
) -> Option<ChapterText> {
    let now = unix_now_secs();
    if format == "epub" || format == "pdf" {
        let mut combined = String::new();
        for (step, shard) in ["e_0", "e_1", "e_3"].iter().enumerate() {
            task.report((step + 1) as u32, Some(4), Some("正在解码章节分片…"));
            let part = fetch_single_shard(session, shard, book_id, uid, 0, now, step as u32)?;
            combined.push_str(&part);
        }
        let html = decode_shard(&combined);
        if html.trim().is_empty() {
            return None;
        }
        parse_chapter_body(&html).ok()
    } else if format == "txt" {
        task.report(1, Some(4), Some("正在解码章节文本…"));
        let t0 = fetch_single_shard(session, "t_0", book_id, uid, 0, now, 1)?;
        task.report(2, Some(4), Some("正在解码章节文本…"));
        let t1 = fetch_single_shard(session, "t_1", book_id, uid, 1, now, 2)?;
        let decoded = decode_shard(&format!("{t0}{t1}"));
        if decoded.trim().is_empty() {
            return None;
        }
        Some(parse_plain_chapter(&decoded))
    } else {
        None
    }
}

fn fetch_single_shard(
    session: &mut Session,
    shard: &str,
    book_id: &str,
    uid: u32,
    st: u8,
    now_secs: u64,
    salt: u32,
) -> Option<String> {
    let rand_n = ((now_secs as u32).wrapping_mul(31).wrapping_add(uid).wrapping_add(salt * 997))
        % 10_000;
    let body = chapter_shard_body(book_id, uid, st, now_secs, rand_n).ok()?;
    let url = chapter_shard_url(shard);
    let (status, raw, headers) =
        post_raw(&url, body.as_bytes(), session, READ_TIMEOUT_MS).ok()?;
    absorb_cookies(session, &headers);
    let _ = save_session(session);
    if !(200..400).contains(&status) || raw.is_empty() {
        return None;
    }
    verify_shard(&raw).map(ToOwned::to_owned)
}

fn fetch_legacy_chapter(
    session: &mut Session,
    book_id: &str,
    uid: u32,
) -> Result<Option<ChapterText>, String> {
    for url in legacy_chapter_urls(book_id, uid)? {
        let Ok((status, body, headers)) = fetch_raw(&url, Some(session), None, READ_TIMEOUT_MS)
        else {
            continue;
        };
        absorb_cookies(session, &headers);
        save_session(session)?;
        if let Some(msg) = risk_control_error(&body) {
            return Err(msg.into());
        }
        if unauthorized(status, &body) {
            continue;
        }
        if status >= 400 {
            continue;
        }
        if let Ok(parsed) = parse_chapter_body(&body) {
            return Ok(Some(parsed));
        }
    }
    Ok(None)
}

fn open_external(book_id: Option<&str>, article_url: Option<&str>) -> Result<Value, String> {
    let url = if let Some(raw) = article_url.map(str::trim).filter(|s| !s.is_empty()) {
        validate_external_article_url(raw).ok_or_else(|| "文章原文链接无效".to_string())?
    } else {
        match book_id.filter(|id| !id.is_empty()) {
            Some(id) => reader_url(id)?,
            None => site_url().to_string(),
        }
    };
    host::open_url(&url).map_err(|err| err.to_string())?;
    Ok(json!({"type": "opened", "url": url}))
}

fn save_prefs(request: &Value) -> Result<Value, String> {
    let mut prefs = load_prefs();
    if let Some(n) = request
        .get("fontSize")
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
    {
        prefs.font_size = n;
    }
    if let Some(ff) = request.get("fontFamily").and_then(Value::as_str) {
        prefs.font_family = ff.to_string();
    }
    if let Some(lh) = request.get("lineHeight").and_then(Value::as_str) {
        prefs.line_height = lh.to_string();
    }
    if let Some(theme) = request.get("theme").and_then(Value::as_str) {
        prefs.theme = theme.to_string();
    } else if let Some(paper) = request.get("paper").and_then(Value::as_bool) {
        prefs.theme = if paper { "paper".into() } else { "auto".into() };
    }
    if let Some(indent) = request.get("indent").and_then(Value::as_bool) {
        prefs.indent = indent;
    }
    if let Some(sync) = request.get("syncProgress").and_then(Value::as_bool) {
        prefs.sync_progress = sync;
    }
    if let Some(group) = request.get("shelfGroup").and_then(Value::as_str) {
        prefs.shelf_group = group.to_string();
    }
    if let Some(sort) = request.get("shelfSort").and_then(Value::as_str) {
        prefs.shelf_sort = sort.to_string();
    }
    let prefs = prefs.clamped();
    save_prefs_value(&prefs)?;
    Ok(json!({"type": "prefs", "prefs": prefs}))
}

fn save_prefs_value(prefs: &Prefs) -> Result<(), String> {
    host::storage::set(
        PREFS_KEY,
        &serde_json::to_string(prefs).map_err(|err| err.to_string())?,
    )
    .map_err(|err| err.to_string())
}

/// Only clears the stored session when `/web/user` confirms the login session is
/// genuinely expired (even after attempting `wr_rt` renewal). Resource-specific
/// 401/403 responses (e.g. `MP_WXS_*` official accounts) or transient network
/// errors never wipe a valid login.
fn confirm_session_expired(session: &mut Session) -> bool {
    if matches!(verify_or_renew_session(session), Ok(false)) {
        clear_session().ok();
        true
    } else {
        false
    }
}

fn verify_or_renew_session(session: &mut Session) -> Result<bool, String> {
    match refresh_name(session) {
        Ok(true) => Ok(true),
        Ok(false) => {
            if try_renew_session(session) {
                refresh_name(session)
            } else {
                Ok(false)
            }
        }
        Err(err) => Err(err),
    }
}

fn try_renew_session(session: &mut Session) -> bool {
    if !session.has_refresh_token() {
        return false;
    }
    let body = renewal_body();
    let Ok((status, text, headers)) =
        post_raw(renewal_url(), body.as_bytes(), session, READ_TIMEOUT_MS)
    else {
        return false;
    };
    absorb_cookies(session, &headers);
    let _ = save_session(session);
    if is_renewal_dead(&text) {
        return false;
    }
    renewal_succeeded(status, &text)
}

fn refresh_name(session: &mut Session) -> Result<bool, String> {
    let urls = user_info_urls(&session.vid)?;
    let mut last_err = None;
    let mut saw_unauth = false;
    for url in urls {
        match fetch_raw(&url, Some(session), None, READ_TIMEOUT_MS) {
            Ok((status, body, headers)) => {
                absorb_cookies(session, &headers);
                if unauthorized(status, &body) {
                    saw_unauth = true;
                    continue;
                }
                if status >= 400 {
                    last_err = Some(format!("用户信息获取失败（HTTP {status}）"));
                    continue;
                }
                if let Some(name) = parse_user_name(&body) {
                    session.name = name;
                }
                save_session(session)?;
                return Ok(true);
            }
            Err(err) => {
                last_err = Some(err);
            }
        }
    }
    if saw_unauth {
        return Ok(false);
    }
    Err(last_err.unwrap_or_else(|| "无法连接到微信读书".into()))
}

fn load_cached_chapter_by_key(key: &str) -> Option<ChapterText> {
    let raw = host::storage::get(key).ok().flatten()?;
    serde_json::from_str::<ChapterText>(&raw).ok()
}

fn load_cached_chapter(book_id: &str, uid: u32) -> Option<ChapterText> {
    load_cached_chapter_by_key(&format!("{CACHE_CHAPTER_PREFIX}{book_id}.{uid}"))
}

fn save_cached_chapter(book_id: &str, uid: u32, text: &ChapterText) {
    save_cached_chapter_by_key(format!("{CACHE_CHAPTER_PREFIX}{book_id}.{uid}"), text);
}

fn save_cached_chapter_by_key(key: String, text: &ChapterText) {
    if text.encrypted || text.paragraphs.is_empty() {
        return;
    }
    let Ok(raw) = serde_json::to_string(text) else {
        return;
    };
    if host::storage::set(&key, &raw).is_err() {
        return;
    }
    let mut index: Vec<String> = host::storage::get(CACHE_INDEX_KEY)
        .ok()
        .flatten()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    index.retain(|entry| entry != &key);
    index.push(key);
    while index.len() > MAX_CACHED_CHAPTERS {
        let oldest = index.remove(0);
        let _ = host::storage::delete(&oldest);
    }
    if let Ok(encoded) = serde_json::to_string(&index) {
        let _ = host::storage::set(CACHE_INDEX_KEY, &encoded);
    }
}

fn load_cached_toc(book_id: &str) -> Option<Vec<Chapter>> {
    let raw = host::storage::get(&format!("{CACHE_TOC_PREFIX}{book_id}"))
        .ok()
        .flatten()?;
    serde_json::from_str::<Vec<Chapter>>(&raw)
        .ok()
        .filter(|list| !list.is_empty())
}

fn save_cached_toc(book_id: &str, chapters: &[Chapter]) {
    if let Ok(raw) = serde_json::to_string(chapters) {
        let _ = host::storage::set(&format!("{CACHE_TOC_PREFIX}{book_id}"), &raw);
    }
}

fn load_cached_mp_meta(book_id: &str) -> Option<MpMeta> {
    let raw = host::storage::get(&format!("{CACHE_MP_META_PREFIX}{book_id}"))
        .ok()
        .flatten()?;
    serde_json::from_str::<MpMeta>(&raw).ok()
}

fn save_cached_mp_meta(book_id: &str, meta: &MpMeta) {
    if let Ok(raw) = serde_json::to_string(meta) {
        let _ = host::storage::set(&format!("{CACHE_MP_META_PREFIX}{book_id}"), &raw);
    }
}

fn clear_cache() -> Result<Value, String> {
    let keys = host::storage::keys("cache.").map_err(|err| err.to_string())?;
    let count = keys.len();
    for key in keys {
        let _ = host::storage::delete(&key);
    }
    Ok(json!({"type": "cache-cleared", "count": count}))
}

fn save_reading_cursor(book_id: &str, uid: u32, book_title: &str, author: &str, title: &str) {
    let cursor = json!({
        "bookId": book_id,
        "chapterUid": uid,
        "title": title,
        "bookTitle": book_title,
        "author": author,
    });
    let _ = host::storage::set(READING_KEY, &cursor.to_string());
}

fn remember_progress(book_id: &str, uid: u32) -> Result<(), String> {
    host::storage::set(&format!("{PROGRESS_PREFIX}{book_id}"), &uid.to_string())
        .map_err(|err| err.to_string())
}

fn require_session() -> Result<Session, String> {
    load_session()?.ok_or_else(|| "还没有登录".to_string())
}

fn load_session() -> Result<Option<Session>, Error> {
    match host::storage::get(SESSION_KEY)? {
        Some(raw) => match serde_json::from_str(&raw) {
            Ok(session) => Ok(Some(session)),
            Err(_) => {
                host::storage::delete(SESSION_KEY)?;
                Ok(None)
            }
        },
        None => Ok(None),
    }
}

fn load_login_cookies() -> BTreeMap<String, String> {
    host::storage::get(LOGIN_COOKIES_KEY)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn save_session(session: &Session) -> Result<(), String> {
    let raw = serde_json::to_string(session).map_err(|err| err.to_string())?;
    host::storage::set(SESSION_KEY, &raw).map_err(|err| err.to_string())
}

fn clear_session() -> Result<(), Error> {
    host::storage::delete(SESSION_KEY)?;
    host::storage::delete(LOGIN_KEY)?;
    host::storage::delete(LOGIN_COOKIES_KEY)?;
    Ok(())
}

fn load_prefs() -> Prefs {
    host::storage::get(PREFS_KEY)
        .ok()
        .flatten()
        .and_then(|raw| serde_json::from_str::<Prefs>(&raw).ok())
        .unwrap_or_default()
        .clamped()
}

fn stored_reading() -> Result<Value, Error> {
    match host::storage::get(READING_KEY)? {
        Some(raw) => serde_json::from_str(&raw).map_err(|err| Error::Invalid(err.to_string())),
        None => Err(Error::Invalid("先在侧边栏打开一章".into())),
    }
}

type RawResponse = (u16, String, Vec<(String, String)>);

fn fetch_raw(
    url: &str,
    session: Option<&Session>,
    extra_cookie: Option<&str>,
    timeout_ms: u32,
) -> Result<RawResponse, String> {
    fetch_raw_with_referer(url, session, extra_cookie, None, timeout_ms)
}

fn fetch_raw_with_referer(
    url: &str,
    session: Option<&Session>,
    extra_cookie: Option<&str>,
    referer: Option<&str>,
    timeout_ms: u32,
) -> Result<RawResponse, String> {
    let headers = match session {
        Some(session) => auth_headers(session),
        None => anonymous_headers(),
    };
    let mut request = HttpRequest::get(url);
    for (name, value) in headers {
        if referer.is_some() && name.eq_ignore_ascii_case("referer") {
            continue;
        }
        request = request.header(&name, &value);
    }
    if let Some(r) = referer {
        request = request.header("Referer", r);
    }
    if session.is_none()
        && let Some(cookie) = extra_cookie
    {
        request = request.header("Cookie", cookie);
    }
    request.timeout_ms = Some(timeout_ms);
    let response = host::fetch(&request).map_err(|err| friendly_net(err.to_string()))?;
    Ok((response.status, response.text(), response.headers))
}

fn post_raw(
    url: &str,
    body: &[u8],
    session: &Session,
    timeout_ms: u32,
) -> Result<RawResponse, String> {
    let mut request = HttpRequest::post(url, body.to_vec());
    for (name, value) in auth_headers(session) {
        request = request.header(&name, &value);
    }
    request = request.header("Content-Type", "application/json");
    request.timeout_ms = Some(timeout_ms);
    let response = host::fetch(&request).map_err(|err| friendly_net(err.to_string()))?;
    Ok((response.status, response.text(), response.headers))
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(1_735_000_000)
}

fn is_timeout(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("timeout") || lower.contains("timed out") || message.contains("超时")
}

fn friendly_net(message: String) -> String {
    if message.contains("denied") || message.contains("net:") {
        "没有访问微信读书的网络权限。请到 设置 › 插件 › 微信读书 里允许 weread.qq.com 和 i.weread.qq.com。".into()
    } else {
        message
    }
}

fn touch_status(name: &str, _prefs: &Prefs) {
    let text = if name.is_empty() {
        "微信读书".into()
    } else {
        format!("微信读书 · {name}")
    };
    host::set_status_item(
        "weread",
        &StatusItem {
            text,
            tooltip: Some("打开微信读书".into()),
            command: Some("open".into()),
        },
    );
}

register_plugin!(Weread, views);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::md5_hex;
    use openidea_plugin::mock::MockHost;
    use openidea_plugin::views::ViewEvent;

    fn installed() -> MockHost {
        MockHost::install().with_capabilities(&[
            "storage",
            "net:weread.qq.com",
            "net:i.weread.qq.com",
        ])
    }

    fn message(plugin: &mut Weread, host: &MockHost, body: Value) -> Value {
        plugin
            .handle(
                VIEW,
                ViewEvent::Message(body.to_string()),
                &host.invocation(),
            )
            .unwrap();
        let (_view, raw) = host.view_messages().last().cloned().unwrap();
        serde_json::from_str(&raw).unwrap()
    }

    fn make_shard_response(b64_payload: &str) -> Vec<u8> {
        let mut chars: Vec<char> = b64_payload.chars().collect();
        let len = chars.len();
        let take = 4usize.min(len.div_ceil(10));
        let mut bits = String::new();
        for idx in 0..take {
            let ch = chars[len - 1 - idx] as u32;
            let bin = format!("{ch:b}");
            if let Ok(base4) = u64::from_str_radix(&bin, 4) {
                bits.push_str(&base4.to_string());
            }
        }
        let modulo = len - take - 2;
        let width = modulo.to_string().len();
        let mut positions = Vec::new();
        let mut i = 0;
        while positions.len() < 10 && i + width < bits.len() {
            positions.push(bits[i..i + width].parse::<usize>().unwrap() % modulo);
            if i + 1 + width <= bits.len() {
                positions.push(bits[i + 1..i + 1 + width].parse::<usize>().unwrap() % modulo);
            }
            i += width;
        }
        let mut p = 0;
        while p + 1 < positions.len() {
            for j in 0..=1 {
                chars.swap(positions[p] + j, positions[p + 1] + j);
            }
            p += 2;
        }
        let mut body = String::from("Z");
        body.extend(chars);
        let digest = md5_hex(body.as_bytes()).to_ascii_uppercase();
        format!("{digest}{body}").into_bytes()
    }

    #[test]
    fn hello_without_a_session_asks_for_a_scan() {
        let host = installed();
        let reply = message(&mut Weread, &host, json!({"type": "hello", "reqId": 7}));
        assert_eq!(reply["loggedIn"], false);
        assert_eq!(reply["reqId"], 7);
    }

    #[test]
    fn login_round_trip_stores_the_session_and_hides_the_key_from_the_page() {
        let host = installed();
        host.on_fetch(|request| {
            let (body, headers) = if request.url.contains("getLoginUid") {
                (
                    r#"{"uid":"986ce9c3-d314-4d81-a9e5-bdd0547521fb"}"#,
                    vec![("Set-Cookie".into(), "wr_gid=111; Path=/".into())],
                )
            } else if request.url.contains("getLoginInfo") {
                (
                    r#"{"succeed":true,"accessToken":"secret-skey","refreshToken":"rt-secret","webLoginVid":7}"#,
                    vec![],
                )
            } else if request.url.contains("/web/user") {
                (r#"{"name":"读者"}"#, vec![])
            } else {
                ("{}", vec![])
            };
            Ok(openidea_plugin::HttpResponse {
                status: 200,
                headers,
                body: body.as_bytes().to_vec(),
            })
        });
        let mut plugin = Weread;
        let qr = message(&mut plugin, &host, json!({"type": "start-login"}));
        assert_eq!(qr["type"], "qr", "{qr}");
        assert!(qr["svg"].as_str().unwrap().contains("<svg"));
        let logged = message(&mut plugin, &host, json!({"type": "poll"}));
        assert_eq!(logged["type"], "logged-in");
        assert_eq!(logged["name"], "读者");
        assert_eq!(logged["hasRefreshToken"], true);
        let raw = host
            .view_messages()
            .into_iter()
            .map(|(_, text)| text)
            .collect::<String>();
        assert!(!raw.contains("secret-skey"));
        assert!(!raw.contains("rt-secret"));
        let stored = host::storage::get(SESSION_KEY).unwrap().unwrap();
        assert!(stored.contains("secret-skey"));
        assert!(stored.contains("wr_gid"));
    }

    #[test]
    fn cookie_import_logs_in_and_verifies_session() {
        let host = installed();
        host.on_fetch(|request| {
            assert!(
                request
                    .headers
                    .iter()
                    .any(|(k, v)| k == "Cookie" && v.contains("wr_rt=rt1"))
            );
            Ok(openidea_plugin::HttpResponse {
                status: 200,
                headers: vec![],
                body: r#"{"name":"Cookie读者"}"#.as_bytes().to_vec(),
            })
        });
        let reply = message(
            &mut Weread,
            &host,
            json!({"type": "login-cookie", "cookie": "wr_vid=42; wr_skey=sk1; wr_rt=rt1"}),
        );
        assert_eq!(reply["type"], "logged-in", "{reply}");
        assert_eq!(reply["name"], "Cookie读者");
    }

    #[test]
    fn a_timed_out_poll_stays_pending() {
        let host = installed();
        host::storage::set(LOGIN_KEY, "986ce9c3-d314-4d81-a9e5-bdd0547521fb").unwrap();
        host.on_fetch(|_request| Err(Error::Failed("timed out".into())));
        let reply = message(&mut Weread, &host, json!({"type": "poll"}));
        assert_eq!(reply["type"], "pending", "{reply}");
    }

    #[test]
    fn shelf_sharded_chapter_cache_and_read_here_command_work_end_to_end() {
        let host = installed();
        host::storage::set(
            SESSION_KEY,
            &json!({"vid":"7","skey":"secret-skey","name":"读者","cookies":{"wr_rt":"rt1"}})
                .to_string(),
        )
        .unwrap();
        let shard_bytes = make_shard_response("PHA+5L2g5aW977yM5b6u5L+h6K+75LmmPC9wPg==");
        let body_len = shard_bytes.len();
        let raw_payload = String::from_utf8(shard_bytes).unwrap();
        let full_body = &raw_payload[32..];
        let cut1 = full_body.len() / 3;
        let cut2 = (full_body.len() * 2) / 3;
        let s0 = format!(
            "{}{}",
            md5_hex(&full_body.as_bytes()[..cut1]).to_ascii_uppercase(),
            &full_body[..cut1]
        );
        let s1 = format!(
            "{}{}",
            md5_hex(&full_body.as_bytes()[cut1..cut2]).to_ascii_uppercase(),
            &full_body[cut1..cut2]
        );
        let s3 = format!(
            "{}{}",
            md5_hex(&full_body.as_bytes()[cut2..]).to_ascii_uppercase(),
            &full_body[cut2..]
        );
        assert!(body_len > 32);

        host.on_fetch(move |request| {
            let body = if request.url.contains("shelf/sync") {
                r#"{"books":[{"bookId":"10","title":"测试书","author":"甲","readUpdateTime":3,"format":"epub"}],"bookProgress":[{"bookId":"10","chapterUid":4,"progress":50,"updateTime":10}],"archive":[{"name":"我的书单","bookIds":["10"]}]}"#
                    .as_bytes()
                    .to_vec()
            } else if request.url.contains("chapterInfos") {
                r#"{"data":[{"bookId":"10","updated":[{"chapterUid":4,"chapterIdx":1,"title":"第一章","level":1}]}]}"#
                    .as_bytes()
                    .to_vec()
            } else if request.url.contains("getProgress") {
                r#"{"book":{"chapterUid":4,"progress":50}}"#.as_bytes().to_vec()
            } else if request.url.contains("/chapter/e_0") {
                s0.as_bytes().to_vec()
            } else if request.url.contains("/chapter/e_1") {
                s1.as_bytes().to_vec()
            } else if request.url.contains("/chapter/e_3") {
                s3.as_bytes().to_vec()
            } else {
                r#"{"name":"读者"}"#.as_bytes().to_vec()
            };
            Ok(openidea_plugin::HttpResponse {
                status: 200,
                headers: vec![],
                body,
            })
        });

        let mut plugin = Weread;
        let shelf = message(&mut plugin, &host, json!({"type": "shelf"}));
        assert_eq!(shelf["books"][0]["title"], "测试书", "{shelf}");
        assert_eq!(shelf["archives"][0]["name"], "我的书单");

        let book = message(&mut plugin, &host, json!({"type": "book", "bookId": "10"}));
        assert_eq!(book["chapters"][0]["uid"], 4);
        assert_eq!(book["resumeUid"], 4);

        let chapter = message(
            &mut plugin,
            &host,
            json!({"type": "chapter", "bookId": "10", "chapterUid": 4, "bookTitle": "测试书", "author": "甲", "title": "第一章"}),
        );
        assert_eq!(chapter["paragraphs"][0], "你好，微信读书", "{chapter}");
        assert_eq!(chapter["fromCache"], false);

        // Second fetch hits local cache.
        let cached = message(
            &mut plugin,
            &host,
            json!({"type": "chapter", "bookId": "10", "chapterUid": 4}),
        );
        assert_eq!(cached["fromCache"], true);

        // `read-here` command now works immediately after reading in sidebar!
        plugin
            .run_command("read-here", &host.invocation(), None)
            .expect("read-here should succeed using saved READING_KEY");
    }

    #[test]
    fn expired_skey_renews_automatically_with_wr_rt() {
        let host = installed();
        host::storage::set(
            SESSION_KEY,
            &json!({"vid":"7","skey":"old-skey","name":"读者","cookies":{"wr_rt":"valid-rt"}})
                .to_string(),
        )
        .unwrap();
        host.on_fetch(|request| {
            if request.url.contains("/web/login/renewal") {
                return Ok(openidea_plugin::HttpResponse {
                    status: 200,
                    headers: vec![("Set-Cookie".into(), "wr_skey=fresh-skey; Path=/".into())],
                    body: br#"{"succ":1}"#.to_vec(),
                });
            }
            let has_fresh = request
                .headers
                .iter()
                .any(|(k, v)| k == "x-skey" && v == "fresh-skey");
            if !has_fresh {
                return Ok(openidea_plugin::HttpResponse {
                    status: 401,
                    headers: vec![],
                    body: br#"{"errCode":-2012}"#.to_vec(),
                });
            }
            Ok(openidea_plugin::HttpResponse {
                status: 200,
                headers: vec![],
                body: r#"{"books":[{"bookId":"99","title":"续期成功书","author":"乙"}]}"#
                    .as_bytes()
                    .to_vec(),
            })
        });
        let reply = message(&mut Weread, &host, json!({"type": "shelf"}));
        assert_eq!(reply["books"][0]["title"], "续期成功书", "{reply}");
    }

    #[test]
    fn opening_book_in_browser_uses_hashed_reader_url() {
        let host = installed();
        let reply = message(
            &mut Weread,
            &host,
            json!({"type": "open-external", "bookId": "43208843"}),
        );
        assert_eq!(
            reply["url"],
            "https://weread.qq.com/web/reader/c9c321c07293508bc9c79df"
        );
        assert_eq!(
            host.opened_urls(),
            vec!["https://weread.qq.com/web/reader/c9c321c07293508bc9c79df".to_string()]
        );
    }

    #[test]
    fn denied_network_is_explained() {
        let host = MockHost::install().with_capabilities(&["storage"]);
        let reply = message(&mut Weread, &host, json!({"type": "start-login"}));
        assert_eq!(reply["type"], "error");
        assert!(reply["message"].as_str().unwrap().contains("网络权限"));
    }

    #[test]
    fn fetch_image_proxies_to_data_url_and_scopes_cookies() {
        let host = MockHost::install().with_capabilities(&[
            "storage",
            "net:res.weread.qq.com",
            "net:wfqqreader-1252317822.image.myqcloud.com",
        ]);
        host::storage::set(
            SESSION_KEY,
            &json!({"vid":"7","skey":"secret-skey","name":"读者"}).to_string(),
        )
        .unwrap();
        host.on_fetch(|request| {
            let cookie_val = request
                .headers
                .iter()
                .find(|(k, _)| k == "Cookie")
                .map(|(_, v)| v.as_str());
            if request.url.contains("res.weread.qq.com") {
                let c = cookie_val.expect("allowlisted weread image origin should include session cookie");
                assert!(c.contains("wr_skey=secret-skey"));
                assert!(!c.contains("wr_rt="), "image fetch must not send wr_rt refresh token");
            } else {
                assert!(
                    cookie_val.is_none(),
                    "third-party CDN must not receive session cookie"
                );
            }
            Ok(openidea_plugin::HttpResponse {
                status: 200,
                headers: vec![("Content-Type".into(), "image/png".into())],
                body: vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a],
            })
        });
        let mut plugin = Weread;
        let r1 = message(
            &mut plugin,
            &host,
            json!({"type": "fetch-image", "url": "https://res.weread.qq.com/img/a.png"}),
        );
        assert_eq!(r1["type"], "image-data", "{r1}");
        assert!(r1["dataUrl"].as_str().unwrap().starts_with("data:image/png;base64,"));

        let r2 = message(
            &mut plugin,
            &host,
            json!({"type": "fetch-image", "url": "https://wfqqreader-1252317822.image.myqcloud.com/b.png"}),
        );
        assert_eq!(r2["type"], "image-data", "{r2}");
    }

    #[test]
    fn fetch_image_rejects_backslash_and_userinfo_without_leaking_cookies() {
        let host = MockHost::install().with_capabilities(&[
            "storage",
            "net:sample.myqcloud.com",
            "net:res.weread.qq.com",
            "net:other.weread.qq.com",
        ]);
        host::storage::set(
            SESSION_KEY,
            &json!({
                "vid": "7",
                "skey": "dummy-skey",
                "name": "读者",
                "cookies": {"wr_rt": "dummy-rt", "wr_gid": "99"}
            })
            .to_string(),
        )
        .unwrap();

        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, bool)>::new()));
        let seen = requests.clone();
        host.on_fetch(move |request| {
            let has_cookie = request
                .headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("cookie"));
            seen.lock().unwrap().push((request.url.clone(), has_cookie));
            Ok(openidea_plugin::HttpResponse {
                status: 200,
                headers: vec![("Content-Type".into(), "image/png".into())],
                body: vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a],
            })
        });

        let mut plugin = Weread;
        for bad_url in [
            r"https://sample.myqcloud.com\@weread.qq.com/image.png",
            "https://user:pass@res.weread.qq.com/image.png",
            "https://@weread.qq.com/image.png",
            "https://res.weread.qq.com:8443/image.png",
        ] {
            let reply = message(
                &mut plugin,
                &host,
                json!({"type": "fetch-image", "url": bad_url, "kind": "chapter"}),
            );
            assert_eq!(reply["type"], "image-error", "must reject {bad_url}: {reply}");
        }
        assert!(
            requests.lock().unwrap().is_empty(),
            "rejected malicious URLs must never reach host::fetch"
        );

        // Non-allowlisted subdomain (not in explicit cookie origin allowlist) must omit Cookie header.
        let reply_other = message(
            &mut plugin,
            &host,
            json!({"type": "fetch-image", "url": "https://other.weread.qq.com/image.png", "kind": "chapter"}),
        );
        assert_eq!(reply_other["type"], "image-data", "{reply_other}");
        let log = requests.lock().unwrap();
        assert_eq!(log.len(), 1);
        assert_eq!(log[0].0, "https://other.weread.qq.com/image.png");
        assert!(
            !log[0].1,
            "non-allowlisted image host must not receive Cookie header"
        );
    }

    #[test]
    fn fetch_image_chunks_large_images_over_single_message_limit() {
        let host = MockHost::install().with_capabilities(&["storage", "net:res.weread.qq.com"]);
        let mut big = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        big.resize(SINGLE_MSG_IMAGE_BYTES + 100, 0xAB);
        let expected = big.clone();
        host.on_fetch(move |_request| {
            Ok(openidea_plugin::HttpResponse {
                status: 200,
                headers: vec![("Content-Type".into(), "image/png".into())],
                body: big.clone(),
            })
        });

        let mut plugin = Weread;
        plugin
            .handle(
                VIEW,
                ViewEvent::Message(
                    json!({"type": "fetch-image", "url": "https://res.weread.qq.com/img/big.png"})
                        .to_string(),
                ),
                &host.invocation(),
            )
            .unwrap();

        let chunks: Vec<Value> = host
            .view_messages()
            .into_iter()
            .map(|(_, raw)| serde_json::from_str::<Value>(&raw).unwrap())
            .filter(|v| v["type"] == "image-chunk")
            .collect();
        assert_eq!(chunks.len(), 3, "3 MiB + 100 B should split into 3 chunks");

        let mut reassembled = Vec::with_capacity(expected.len());
        for (i, msg) in chunks.iter().enumerate() {
            assert_eq!(msg["index"], i);
            assert_eq!(msg["total"], 3);
            assert_eq!(msg["mime"], "image/png");
            let b64 = msg["chunk"].as_str().unwrap();
            if i + 1 < chunks.len() {
                assert!(
                    !b64.contains('='),
                    "non-final chunk should have zero Base64 padding"
                );
            }
            reassembled.extend(crate::crypto::base64_decode(b64).unwrap());
        }
        assert_eq!(reassembled, expected);
    }

    #[test]
    fn fetch_image_falls_back_to_cos_resize_when_over_host_limit() {
        let host = MockHost::install().with_capabilities(&[
            "storage",
            "net:wfqqreader-1252317822.image.myqcloud.com",
        ]);
        host.on_fetch(|request| {
            if request.url.contains("imageMogr2") {
                Ok(openidea_plugin::HttpResponse {
                    status: 200,
                    headers: vec![("Content-Type".into(), "image/jpeg".into())],
                    body: vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10],
                })
            } else {
                Err(Error::Failed("response body exceeds 16 MiB limit".into()))
            }
        });

        let reply = message(
            &mut Weread,
            &host,
            json!({"type": "fetch-image", "url": "https://wfqqreader-1252317822.image.myqcloud.com/huge.jpg"}),
        );
        assert_eq!(reply["type"], "image-data", "{reply}");
        assert!(
            reply["dataUrl"]
                .as_str()
                .unwrap()
                .starts_with("data:image/jpeg;base64,")
        );
    }

    #[test]
    fn fetch_image_reports_exact_denied_redirect_capability() {
        let host = MockHost::install().with_capabilities(&["storage", "net:res.weread.qq.com"]);
        host.on_fetch(|_request| Err(Error::Denied("net:cdn.other-host.example".into())));

        let reply = message(
            &mut Weread,
            &host,
            json!({"type": "fetch-image", "url": "https://res.weread.qq.com/wrepub/a.png"}),
        );
        assert_eq!(reply["type"], "image-error", "{reply}");
        assert_eq!(reply["deniedCapability"], "net:cdn.other-host.example");
        let text = reply["message"].as_str().unwrap();
        assert!(text.contains("cdn.other-host.example"), "{text}");
        assert!(text.contains("重定向"), "{text}");

        host.on_fetch(|_request| Err(Error::Denied("net.http:res.weread.qq.com".into())));
        let reply2 = message(
            &mut Weread,
            &host,
            json!({"type": "fetch-image", "url": "https://res.weread.qq.com/wrepub/b.png"}),
        );
        assert_eq!(reply2["deniedCapability"], "net.http:res.weread.qq.com");
        assert!(reply2["message"].as_str().unwrap().contains("HTTP"));
    }

    #[test]
    fn mp_official_account_reads_article_without_logging_out() {
        let host = installed();
        host::storage::set(
            SESSION_KEY,
            &json!({"vid":"7","skey":"secret-skey","name":"读者","cookies":{"wr_rt":"rt1"}})
                .to_string(),
        )
        .unwrap();
        host.on_fetch(|request| {
            let body = if request.url.contains("/web/mp/articles") && request.url.contains("offset=0") {
                assert!(
                    request
                        .headers
                        .iter()
                        .any(|(k, v)| k == "Referer" && v == "https://weread.qq.com/web/shelf"),
                    "MP requests should send valid weread.qq.com referer"
                );
                r#"{
                    "reviews": [{
                        "createTime": 1735000000,
                        "subReviews": [
                            {"review": {"reviewId": "MP_WXS_3593312790_99", "mpInfo": {"title": "今日深度文章", "doc_url": "https://mp.weixin.qq.com/s/depth99"}}},
                            {"review": {"reviewId": "MP_WXS_3593312790_98", "mpInfo": {"title": "次条快讯"}}}
                        ]
                    }]
                }"#
            } else if request.url.contains("/web/mp/articles") && request.url.contains("offset=20") {
                // Include one duplicate reviewId to verify deduplication and one new article.
                r#"{
                    "hasMore": 0,
                    "reviews": [{
                        "createTime": 1734900000,
                        "subReviews": [
                            {"review": {"reviewId": "MP_WXS_3593312790_98", "mpInfo": {"title": "次条快讯"}}},
                            {"review": {"reviewId": "MP_WXS_3593312790_97", "mpInfo": {"title": "昨日历史文章"}}}
                        ]
                    }]
                }"#
            } else if request.url.contains("/web/mp/content") {
                r#"<html><body><div id="js_content"><p>欢迎阅读公众号文章。</p></div></body></html>"#
            } else {
                panic!("unexpected endpoint for MP book: {}", request.url);
            };
            Ok(openidea_plugin::HttpResponse {
                status: 200,
                headers: vec![],
                body: body.as_bytes().to_vec(),
            })
        });

        let mut plugin = Weread;
        let book_reply = message(
            &mut plugin,
            &host,
            json!({"type": "book", "bookId": "MP_WXS_3593312790"}),
        );
        assert_eq!(book_reply["type"], "book", "{book_reply}");
        assert_eq!(book_reply["isMp"], true);
        assert_eq!(book_reply["mpHasMore"], true);
        assert_eq!(book_reply["mpNextOffset"], 20);
        assert_eq!(book_reply["mpSource"], "web-articles");
        assert_eq!(book_reply["chapters"].as_array().unwrap().len(), 2);
        assert_eq!(book_reply["chapters"][0]["title"], "今日深度文章");
        assert_eq!(
            book_reply["chapters"][0]["docUrl"],
            "https://mp.weixin.qq.com/s/depth99"
        );

        let more_reply = message(
            &mut plugin,
            &host,
            json!({"type": "mp-more", "bookId": "MP_WXS_3593312790"}),
        );
        assert_eq!(more_reply["type"], "mp-more", "{more_reply}");
        assert_eq!(more_reply["addedCount"], 1);
        assert_eq!(more_reply["mpHasMore"], false);
        let all_chapters = more_reply["chapters"].as_array().unwrap();
        assert_eq!(all_chapters.len(), 3);
        assert_eq!(all_chapters[2]["title"], "昨日历史文章");
        assert_eq!(all_chapters[2]["uid"], 3);

        let chapter_reply = message(
            &mut plugin,
            &host,
            json!({"type": "chapter", "bookId": "MP_WXS_3593312790", "chapterUid": 1}),
        );
        assert_eq!(chapter_reply["type"], "chapter", "{chapter_reply}");
        assert_eq!(chapter_reply["paragraphs"][0], "欢迎阅读公众号文章。");

        // Opening validated original WeChat article URL succeeds; arbitrary host is rejected.
        let opened = message(
            &mut plugin,
            &host,
            json!({"type": "open-external", "articleUrl": "https://mp.weixin.qq.com/s/depth99"}),
        );
        assert_eq!(opened["type"], "opened", "{opened}");
        assert_eq!(opened["url"], "https://mp.weixin.qq.com/s/depth99");
        let rejected = message(
            &mut plugin,
            &host,
            json!({"type": "open-external", "articleUrl": "https://evil.example/s/depth99"}),
        );
        assert_eq!(rejected["type"], "error");
        assert!(host::storage::get(SESSION_KEY).unwrap().is_some());
    }

    #[test]
    fn mp_waterfall_falls_back_to_mobile_chapters_and_cover_degraded() {
        let host = installed();
        host::storage::set(
            SESSION_KEY,
            &json!({"vid":"7","skey":"secret-skey","name":"读者"}).to_string(),
        )
        .unwrap();

        // Case A: Tier 1 fails -> Tier 2 i.weread.qq.com/mp/chapters succeeds -> page 2 retries with synckey=0 on -2041.
        host.on_fetch(|request| {
            if request.url.contains("/web/mp/articles") {
                return Ok(openidea_plugin::HttpResponse {
                    status: 404,
                    headers: vec![],
                    body: b"not found".to_vec(),
                });
            }
            if request.url.contains("i.weread.qq.com/mp/chapters") {
                if request.url.contains("offset=2") && !request.url.contains("synckey=0") {
                    return Ok(openidea_plugin::HttpResponse {
                        status: 499,
                        headers: vec![],
                        body: r#"{"errcode":-2041,"errmsg":"need synckey"}"#.as_bytes().to_vec(),
                    });
                }
                if request.url.contains("offset=2") && request.url.contains("synckey=0") {
                    return Ok(openidea_plugin::HttpResponse {
                        status: 200,
                        headers: vec![],
                        body: r#"{"hasMore":0,"data":[{"reviewId":"m3","createTime":1734800000,"mpInfo":{"title":"第三篇"}}]}"#.as_bytes().to_vec(),
                    });
                }
                return Ok(openidea_plugin::HttpResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"{"hasMore":1,"data":[{"reviewId":"m1","mpInfo":{"title":"第一篇"}},{"reviewId":"m2","mpInfo":{"title":"第二篇"}}]}"#.as_bytes().to_vec(),
                });
            }
            panic!("unexpected url in Case A: {}", request.url);
        });

        let mut plugin = Weread;
        let book_a = message(
            &mut plugin,
            &host,
            json!({"type": "book", "bookId": "MP_WXS_1001"}),
        );
        assert_eq!(book_a["type"], "book", "{book_a}");
        assert_eq!(book_a["mpSource"], "mobile-chapters");
        assert_eq!(book_a["mpHasMore"], true);
        assert_eq!(book_a["chapters"].as_array().unwrap().len(), 2);

        let more_a = message(
            &mut plugin,
            &host,
            json!({"type": "mp-more", "bookId": "MP_WXS_1001"}),
        );
        assert_eq!(more_a["type"], "mp-more", "{more_a}");
        assert_eq!(more_a["addedCount"], 1);
        assert_eq!(more_a["mpHasMore"], false);
        assert_eq!(more_a["chapters"][2]["title"], "第三篇");

        // Case B: Both Tier 1 and Tier 2 return -2041 -> Tier 3 /api/mp/cover succeeds in degraded mode.
        host.on_fetch(|request| {
            if request.url.contains("/web/mp/articles")
                || request.url.contains("i.weread.qq.com/mp/chapters")
            {
                return Ok(openidea_plugin::HttpResponse {
                    status: 499,
                    headers: vec![],
                    body: r#"{"errcode":-2041,"errmsg":"risk control"}"#.as_bytes().to_vec(),
                });
            }
            if request.url.contains("/api/mp/cover") {
                return Ok(openidea_plugin::HttpResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"{"reviewId":"cov1","title":"最新一篇"}"#.as_bytes().to_vec(),
                });
            }
            panic!("unexpected url in Case B: {}", request.url);
        });

        let book_b = message(
            &mut plugin,
            &host,
            json!({"type": "book", "bookId": "MP_WXS_2002"}),
        );
        assert_eq!(book_b["type"], "book", "{book_b}");
        assert_eq!(book_b["mpSource"], "cover-only");
        assert_eq!(book_b["mpDegraded"], true);
        assert_eq!(book_b["mpHasMore"], false);
        assert!(book_b["mpNotice"].as_str().unwrap().contains("-2041"));
        assert_eq!(book_b["chapters"][0]["title"], "最新一篇");
        assert!(host::storage::get(SESSION_KEY).unwrap().is_some());
    }

    #[test]
    fn mp_or_book_403_and_2041_never_wipe_valid_session() {
        let host = installed();
        host::storage::set(
            SESSION_KEY,
            &json!({"vid":"7","skey":"secret-skey","name":"读者"}).to_string(),
        )
        .unwrap();
        host.on_fetch(|request| {
            if request.url.contains("/web/user") {
                return Ok(openidea_plugin::HttpResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"{"name":"读者"}"#.as_bytes().to_vec(),
                });
            }
            if request.url.contains("/web/mp/articles")
                || request.url.contains("/mp/chapters")
                || request.url.contains("/api/mp/cover")
            {
                return Ok(openidea_plugin::HttpResponse {
                    status: 499,
                    headers: vec![],
                    body: r#"{"errcode":-2041,"errmsg":"need verify"}"#.as_bytes().to_vec(),
                });
            }
            // Simulate a normal book whose chapterInfos endpoint returns 401/403 even though the user is logged in.
            Ok(openidea_plugin::HttpResponse {
                status: 401,
                headers: vec![],
                body: r#"{"errCode":-2012}"#.as_bytes().to_vec(),
            })
        });

        let mut plugin = Weread;
        let mp_err = message(
            &mut plugin,
            &host,
            json!({"type": "book", "bookId": "MP_WXS_3593312790"}),
        );
        assert_eq!(mp_err["type"], "error", "{mp_err}");
        let msg = mp_err["message"].as_str().unwrap();
        assert!(msg.contains("-2041"), "{msg}");
        assert!(!msg.contains("登录已失效"), "{msg}");
        assert!(
            host::storage::get(SESSION_KEY).unwrap().is_some(),
            "session must remain intact after -2041"
        );

        let book_err = message(
            &mut plugin,
            &host,
            json!({"type": "book", "bookId": "123456"}),
        );
        assert_eq!(book_err["type"], "error", "{book_err}");
        assert!(
            !book_err["message"].as_str().unwrap().contains("登录已失效"),
            "valid /web/user session must not be wiped by a single book 401"
        );
        assert!(
            host::storage::get(SESSION_KEY).unwrap().is_some(),
            "session must remain intact when /web/user still succeeds"
        );
    }

    #[test]
    fn cb_imported_book_falls_back_to_reader_state_and_single_chapter() {
        let host = installed();
        host::storage::set(
            SESSION_KEY,
            &json!({"vid":"7","skey":"secret-skey","name":"读者","cookies":{"wr_rt":"rt1"}})
                .to_string(),
        )
        .unwrap();

        let shard_bytes = make_shard_response("PHA+5L2g5aW977yM5oiR5piv546L5LqJPC9wPg==");
        let raw_payload = String::from_utf8(shard_bytes).unwrap();
        let full_body = &raw_payload[32..];
        let cut1 = full_body.len() / 3;
        let cut2 = (full_body.len() * 2) / 3;
        let s0 = format!(
            "{}{}",
            md5_hex(&full_body.as_bytes()[..cut1]).to_ascii_uppercase(),
            &full_body[..cut1]
        );
        let s1 = format!(
            "{}{}",
            md5_hex(&full_body.as_bytes()[cut1..cut2]).to_ascii_uppercase(),
            &full_body[cut1..cut2]
        );
        let s3 = format!(
            "{}{}",
            md5_hex(&full_body.as_bytes()[cut2..]).to_ascii_uppercase(),
            &full_body[cut2..]
        );

        let reader_with_toc = reader_url("CB_AF9BZjBZcDpx6Zt6YT").unwrap();
        let reader_no_toc = reader_url("CB_SingleDocNoToc123").unwrap();

        host.on_fetch(move |request| {
            if request.url.contains("i.weread.qq.com/book/chapterInfos") {
                return Ok(openidea_plugin::HttpResponse {
                    status: 401,
                    headers: vec![],
                    body: r#"{"errCode":-2012,"errMsg":"登录超时"}"#.as_bytes().to_vec(),
                });
            }
            if request.url.contains("/web/user") {
                return Ok(openidea_plugin::HttpResponse {
                    status: 200,
                    headers: vec![],
                    body: r#"{"name":"读者","userVid":7}"#.as_bytes().to_vec(),
                });
            }
            let body = if request.url.contains("chapterInfos") {
                // Simulates WeChat Read returning an empty TOC for user-imported CB_* documents.
                r#"{"data":[{"bookId":"CB_AF9BZjBZcDpx6Zt6YT","updated":[]}]}"#.to_string()
            } else if request.url == reader_with_toc {
                r#"<html><script>window.__INITIAL_STATE__={"reader":{"bookInfo":{"title":"00 | 开篇词","format":"epub"},"chapterInfos":[{"chapterUid":1,"title":"00 | 开篇词","chapterIdx":1,"level":1}]}};</script></html>"#.to_string()
            } else if request.url == reader_no_toc {
                r#"<html><script>window.__INITIAL_STATE__={"reader":{"bookId":"CB_SingleDocNoToc123","bookInfo":{"format":"epub"}}};</script></html>"#.to_string()
            } else if request.url.contains("book/info") {
                r#"{"bookId":"CB_SingleDocNoToc123","title":"单篇导入","format":"epub"}"#.to_string()
            } else if request.url.contains("/chapter/e_0") {
                s0.clone()
            } else if request.url.contains("/chapter/e_1") {
                s1.clone()
            } else if request.url.contains("/chapter/e_3") {
                s3.clone()
            } else if request.url.contains("getProgress") {
                r#"{"book":{}}"#.to_string()
            } else {
                r#"{}"#.to_string()
            };
            Ok(openidea_plugin::HttpResponse {
                status: 200,
                headers: vec![],
                body: body.into_bytes(),
            })
        });

        let mut plugin = Weread;

        // 1) CB_* book with empty chapterInfos recovers TOC + format from /web/reader SSR page.
        let b1 = message(
            &mut plugin,
            &host,
            json!({"type": "book", "bookId": "CB_AF9BZjBZcDpx6Zt6YT"}),
        );
        assert_eq!(b1["type"], "book", "{b1}");
        assert_eq!(b1["chapters"].as_array().unwrap().len(), 1);
        assert_eq!(b1["chapters"][0]["title"], "00 | 开篇词");
        let c1 = message(
            &mut plugin,
            &host,
            json!({"type": "chapter", "bookId": "CB_AF9BZjBZcDpx6Zt6YT", "chapterUid": 1}),
        );
        assert_eq!(c1["type"], "chapter", "{c1}");
        assert_eq!(c1["paragraphs"][0], "你好，我是王争");

        // 2) CB_* book with neither chapterInfos nor SSR TOC synthesizes single chapter uid=1
        //    and probes epub shards even when book/info omits format.
        let b2 = message(
            &mut plugin,
            &host,
            json!({"type": "book", "bookId": "CB_SingleDocNoToc123"}),
        );
        assert_eq!(b2["type"], "book", "{b2}");
        assert_eq!(b2["chapters"].as_array().unwrap().len(), 1);
        assert_eq!(b2["chapters"][0]["title"], "正文");
        let c2 = message(
            &mut plugin,
            &host,
            json!({"type": "chapter", "bookId": "CB_SingleDocNoToc123", "chapterUid": 1}),
        );
        assert_eq!(c2["type"], "chapter", "{c2}");
        assert_eq!(c2["paragraphs"][0], "你好，我是王争");
    }

    #[test]
    fn fetch_pdf_resolves_cos_url_without_leaking_cookies_and_chunks() {
        let host = MockHost::install().with_capabilities(&[
            "storage",
            "net:res.weread.qq.com",
            "net:weread-epub-1258476243.file.myqcloud.com",
        ]);
        host::storage::set(
            SESSION_KEY,
            &json!({
                "vid": "7",
                "skey": "dummy-skey",
                "name": "读者",
                "cookies": {"wr_rt": "dummy-rt", "wr_gid": "99"}
            })
            .to_string(),
        )
        .unwrap();

        let mut pdf_payload = b"%PDF-1.7\n".to_vec();
        pdf_payload.resize(IMAGE_RAW_CHUNK_BYTES + 64, b'A');
        let expected_pdf = pdf_payload.clone();

        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(String, Option<String>)>::new()));
        let seen_clone = seen.clone();
        host.on_fetch(move |request| {
            let cookie = request
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("cookie"))
                .map(|(_, v)| v.clone());
            seen_clone.lock().unwrap().push((request.url.clone(), cookie));

            if request.url.contains("res.weread.qq.com/cos/download?getUrl=1") {
                Ok(openidea_plugin::HttpResponse {
                    status: 200,
                    headers: vec![("Content-Type".into(), "application/json".into())],
                    body: r#"{"url":"https://weread-epub-1258476243.file.myqcloud.com/doc.pdf?sign=ok"}"#
                        .as_bytes()
                        .to_vec(),
                })
            } else if request.url.contains("weread-epub-1258476243.file.myqcloud.com/doc.pdf") {
                Ok(openidea_plugin::HttpResponse {
                    status: 200,
                    headers: vec![("Content-Type".into(), "application/pdf".into())],
                    body: pdf_payload.clone(),
                })
            } else {
                Ok(openidea_plugin::HttpResponse {
                    status: 404,
                    headers: vec![],
                    body: vec![],
                })
            }
        });

        let mut plugin = Weread;
        plugin
            .handle(
                VIEW,
                ViewEvent::Message(
                    json!({"type": "fetch-pdf", "bookId": "CB_05LGvzGxLGuh6WZ6UM", "reqId": 42})
                        .to_string(),
                ),
                &host.invocation(),
            )
            .unwrap();

        let chunks: Vec<Value> = host
            .view_messages()
            .into_iter()
            .map(|(_, raw)| serde_json::from_str::<Value>(&raw).unwrap())
            .filter(|v| v["type"] == "pdf-chunk")
            .collect();
        assert_eq!(chunks.len(), 2, "1.5 MiB + 64 B should split into 2 chunks");
        assert_eq!(chunks[0]["reqId"], 42);
        assert_eq!(chunks[1]["reqId"], 42);
        assert_eq!(chunks[0]["bytes"], expected_pdf.len());

        let mut reassembled = Vec::with_capacity(expected_pdf.len());
        for chunk in &chunks {
            let decoded = crate::crypto::base64_decode(chunk["chunk"].as_str().unwrap()).unwrap();
            reassembled.extend_from_slice(&decoded);
        }
        assert_eq!(reassembled, expected_pdf);

        let log = seen.lock().unwrap();
        assert_eq!(log.len(), 2);
        let first_cookie = log[0].1.as_deref().expect("res.weread.qq.com must receive session cookie");
        assert!(first_cookie.contains("wr_skey=dummy-skey"));
        assert!(!first_cookie.contains("wr_rt="), "PDF fetch must not leak wr_rt");
        assert!(
            log[1].1.is_none(),
            "third-party COS PDF URL must never receive Cookie header"
        );
    }
}
