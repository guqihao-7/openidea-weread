//! Tool-window protocol. The page posts one JSON message; the plugin answers
//! on the same view. Nothing here remembers the session in memory: OpenIDEA
//! may drop the instance, and [`openidea_plugin::host::storage`] is what
//! survives a restart.

use openidea_plugin::views::{View, ViewEvent, Viewport, Views};
use openidea_plugin::{
    ContentTab, Error, HttpRequest, Invocation, Plugin, StatusItem, host, register_plugin,
};
use serde_json::{Value, json};

use crate::client::{
    Chapter, LOGIN_POLL_MS, LoginUpdate, Prefs, READ_TIMEOUT_MS, Session, absorb_cookies,
    anonymous_headers, auth_headers, chapter_content_urls, chapter_list_body, chapter_list_url,
    chapter_markdown, confirm_url, login_info_url, login_uid_url, parse_chapter_body,
    parse_chapters, parse_login_info, parse_login_uid, parse_shelf, parse_user_name, reader_url,
    shelf_url, site_url, unauthorized, user_info_url,
};
use crate::qr;

const VIEW: &str = "weread";
const SESSION_KEY: &str = "session";
const LOGIN_KEY: &str = "login.uid";
const PREFS_KEY: &str = "prefs";
const PROGRESS_PREFIX: &str = "progress.";
const READING_KEY: &str = "reading";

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
                host::open_url(site_url())?;
                Ok(None)
            }
            "logout" => {
                clear_session()?;
                host::notify(
                    openidea_plugin::NotificationLevel::Info,
                    "微信读书",
                    "已退出。下次打开侧边栏时重新扫码。",
                );
                let _ = host::post_view_message(VIEW, &json!({"type":"logged-out"}).to_string());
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
                let session = load_session()?.ok_or_else(|| Error::Invalid("还没有登录".into()))?;
                let title = cursor
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("本章");
                let book_title = cursor
                    .get("bookTitle")
                    .and_then(Value::as_str)
                    .unwrap_or("微信读书");
                let author = cursor.get("author").and_then(Value::as_str).unwrap_or("");
                open_editor(&session, book_id, uid, book_title, author, title)?;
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
        let reply = match dispatch(&text) {
            Ok(value) => value,
            Err(err) => json!({"type":"error","message": err.to_string()}),
        };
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
        "logout" => {
            clear_session().map_err(|err| err.to_string())?;
            Ok(json!({"type":"logged-out"}))
        }
        "shelf" => shelf(),
        "book" => book(request.get("bookId").and_then(Value::as_str).unwrap_or("")),
        "chapter" => chapter(
            request.get("bookId").and_then(Value::as_str).unwrap_or(""),
            request
                .get("chapterUid")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0),
        ),
        "open-external" => open_external(request.get("bookId").and_then(Value::as_str)),
        "read-in-editor" => read_in_editor(&request),
        "save-prefs" => save_prefs(&request),
        _ => Err("不认识的操作".into()),
    }
}

fn hello() -> Result<Value, String> {
    let prefs = load_prefs();
    let Some(mut session) = load_session().map_err(|err| err.to_string())? else {
        touch_status("");
        return Ok(json!({"type":"hello","loggedIn": false, "prefs": prefs}));
    };
    match refresh_name(&mut session) {
        Ok(true) => {
            touch_status(&session.name);
            Ok(json!({"type":"hello","loggedIn": true, "name": session.name, "prefs": prefs}))
        }
        Ok(false) => {
            clear_session().ok();
            touch_status("");
            Ok(
                json!({"type":"hello","loggedIn": false, "prefs": prefs, "message": "登录已失效，请重新扫码"}),
            )
        }
        Err(err) => {
            touch_status(&session.name);
            Ok(
                json!({"type":"hello","loggedIn": true, "name": session.name, "prefs": prefs, "message": err}),
            )
        }
    }
}

fn start_login() -> Result<Value, String> {
    let response = fetch(login_uid_url(), None, LOGIN_POLL_MS)?;
    let uid = parse_login_uid(&response)?;
    host::storage::set(LOGIN_KEY, &uid).map_err(|err| err.to_string())?;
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
    let url = login_info_url(&uid, otp)?;
    let response = match fetch(&url, None, LOGIN_POLL_MS) {
        Ok(body) => body,
        Err(err) if is_timeout(&err) => return Ok(json!({"type":"pending","hint":"还在等扫码"})),
        Err(err) => return Err(err),
    };
    if response.trim().is_empty() {
        return Ok(json!({"type":"pending","hint":"还在等扫码"}));
    }
    match parse_login_info(&response)? {
        LoginUpdate::Success(mut session) => {
            let _ = refresh_name(&mut session);
            save_session(&session)?;
            host::storage::delete(LOGIN_KEY).map_err(|err| err.to_string())?;
            Ok(json!({"type":"logged-in","name": session.name}))
        }
        LoginUpdate::NeedOtp => Ok(json!({"type":"need-otp","hint":"微信读书要求输入验证码"})),
        LoginUpdate::Expired => {
            host::storage::delete(LOGIN_KEY).map_err(|err| err.to_string())?;
            Ok(json!({"type":"expired","hint":"二维码已失效，请刷新"}))
        }
        LoginUpdate::OtpRejected => Ok(json!({"type":"need-otp","hint":"验证码不正确，请重试"})),
        LoginUpdate::Rejected(message) => Err(message),
    }
}

fn shelf() -> Result<Value, String> {
    let mut session = require_session()?;
    let (status, body, headers) = fetch_raw(shelf_url(), Some(&session), READ_TIMEOUT_MS)?;
    absorb_cookies(&mut session, &headers);
    save_session(&session)?;
    if unauthorized(status, &body) {
        clear_session().ok();
        return Err("登录已失效，请重新扫码".into());
    }
    if status >= 400 {
        return Err(format!("书架请求失败（HTTP {status}）"));
    }
    let books = parse_shelf(&body)?;
    let books = books
        .into_iter()
        .map(|book| {
            json!({
                "id": book.id,
                "title": book.title,
                "author": book.author,
                "progress": book.progress,
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({"type":"shelf","books": books}))
}

fn book(book_id: &str) -> Result<Value, String> {
    let mut session = require_session()?;
    let body_text = chapter_list_body(book_id)?;
    let mut request = HttpRequest::post(chapter_list_url(), body_text.into_bytes());
    for (name, value) in auth_headers(&session) {
        request = request.header(&name, &value);
    }
    request = request.header("Content-Type", "application/json");
    request.timeout_ms = Some(READ_TIMEOUT_MS);
    let response = host::fetch(&request).map_err(|err| friendly_net(err.to_string()))?;
    absorb_cookies(&mut session, &response.headers);
    save_session(&session)?;
    let text = response.text();
    if unauthorized(response.status, &text) {
        clear_session().ok();
        return Err("登录已失效，请重新扫码".into());
    }
    let chapters = parse_chapters(&text)?;
    if chapters.is_empty() {
        return Err("这本书没有可读的章节目录".into());
    }
    let resume = resume_uid(book_id, &chapters);
    Ok(json!({
        "type": "book",
        "bookId": book_id,
        "chapters": chapters.iter().map(|chapter| json!({
            "uid": chapter.uid,
            "title": chapter.title,
            "level": chapter.level,
        })).collect::<Vec<_>>(),
        "resumeUid": resume,
    }))
}

fn chapter(book_id: &str, uid: u32) -> Result<Value, String> {
    let (_session, text) = read_chapter(book_id, uid)?;
    remember_progress(book_id, uid)?;
    Ok(json!({
        "type": "chapter",
        "bookId": book_id,
        "chapterUid": uid,
        "paragraphs": text.paragraphs,
        "encrypted": text.encrypted,
        "truncated": text.truncated,
    }))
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
    let session = require_session()?;
    open_editor(&session, book_id, uid, book_title, author, title)?;
    Ok(json!({"type":"editor-opened"}))
}

fn open_editor(
    session: &Session,
    book_id: &str,
    uid: u32,
    book_title: &str,
    author: &str,
    title: &str,
) -> Result<(), String> {
    let (_session, text) = read_chapter_with(session, book_id, uid)?;
    if text.encrypted {
        return Err("这一章是加密排版，请用浏览器打开微信读书阅读".into());
    }
    let markdown = chapter_markdown(book_title, author, title, &text.paragraphs);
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
    let cursor = json!({
        "bookId": book_id,
        "chapterUid": uid,
        "title": title,
        "bookTitle": book_title,
        "author": author,
    });
    host::storage::set(READING_KEY, &cursor.to_string()).map_err(|err| err.to_string())?;
    Ok(())
}

fn read_chapter(book_id: &str, uid: u32) -> Result<(Session, crate::client::ChapterText), String> {
    let session = require_session()?;
    read_chapter_with(&session, book_id, uid)
}

fn read_chapter_with(
    session: &Session,
    book_id: &str,
    uid: u32,
) -> Result<(Session, crate::client::ChapterText), String> {
    let mut session = session.clone();
    let mut last_error = "这一章没有打开".to_string();
    for url in chapter_content_urls(book_id, uid)? {
        let (status, body, headers) = fetch_raw(&url, Some(&session), READ_TIMEOUT_MS)?;
        absorb_cookies(&mut session, &headers);
        save_session(&session)?;
        if unauthorized(status, &body) {
            clear_session().ok();
            return Err("登录已失效，请重新扫码".into());
        }
        if status == 404 {
            last_error = "章节地址不存在".into();
            continue;
        }
        if status >= 400 {
            last_error = format!("章节请求失败（HTTP {status}）");
            continue;
        }
        return Ok((session, parse_chapter_body(&body)?));
    }
    Err(last_error)
}

fn open_external(book_id: Option<&str>) -> Result<Value, String> {
    let url = match book_id.filter(|id| !id.is_empty()) {
        Some(id) => reader_url(id)?,
        None => site_url().to_string(),
    };
    host::open_url(&url).map_err(|err| err.to_string())?;
    Ok(json!({"type":"opened","url": url}))
}

fn save_prefs(request: &Value) -> Result<Value, String> {
    let prefs = Prefs {
        font_size: request
            .get("fontSize")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(20),
        paper: request
            .get("paper")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        disguise: request
            .get("disguise")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        disguise_title: request
            .get("disguiseTitle")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    }
    .clamped();
    host::storage::set(
        PREFS_KEY,
        &serde_json::to_string(&prefs).map_err(|err| err.to_string())?,
    )
    .map_err(|err| err.to_string())?;
    Ok(json!({"type":"prefs","prefs": prefs}))
}

fn refresh_name(session: &mut Session) -> Result<bool, String> {
    let url = user_info_url(&session.vid)?;
    let (status, body, headers) = fetch_raw(&url, Some(session), READ_TIMEOUT_MS)?;
    absorb_cookies(session, &headers);
    if unauthorized(status, &body) {
        return Ok(false);
    }
    if let Some(name) = parse_user_name(&body) {
        session.name = name;
    }
    save_session(session)?;
    let _ = status;
    Ok(true)
}

fn resume_uid(book_id: &str, chapters: &[Chapter]) -> u32 {
    let key = format!("{PROGRESS_PREFIX}{book_id}");
    if let Ok(Some(saved)) = host::storage::get(&key)
        && let Ok(uid) = saved.parse::<u32>()
        && chapters.iter().any(|chapter| chapter.uid == uid)
    {
        return uid;
    }
    chapters.first().map(|chapter| chapter.uid).unwrap_or(0)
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

fn save_session(session: &Session) -> Result<(), String> {
    let raw = serde_json::to_string(session).map_err(|err| err.to_string())?;
    host::storage::set(SESSION_KEY, &raw).map_err(|err| err.to_string())
}

fn clear_session() -> Result<(), Error> {
    host::storage::delete(SESSION_KEY)?;
    host::storage::delete(LOGIN_KEY)?;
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

fn fetch(url: &str, session: Option<&Session>, timeout_ms: u32) -> Result<String, String> {
    let (status, body, _) = fetch_raw(url, session, timeout_ms)?;
    if status >= 400 {
        return Err(format!("请求失败（HTTP {status}）"));
    }
    Ok(body)
}

type RawResponse = (u16, String, Vec<(String, String)>);

fn fetch_raw(url: &str, session: Option<&Session>, timeout_ms: u32) -> Result<RawResponse, String> {
    let headers = match session {
        Some(session) => auth_headers(session),
        None => anonymous_headers(),
    };
    let mut request = HttpRequest::get(url);
    for (name, value) in headers {
        request = request.header(&name, &value);
    }
    request.timeout_ms = Some(timeout_ms);
    let response = host::fetch(&request).map_err(|err| friendly_net(err.to_string()))?;
    Ok((response.status, response.text(), response.headers))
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

fn touch_status(name: &str) {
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

    #[test]
    fn hello_without_a_session_asks_for_a_scan() {
        let host = installed();
        let reply = message(&mut Weread, &host, json!({"type":"hello"}));
        assert_eq!(reply["loggedIn"], false);
    }

    #[test]
    fn login_round_trip_stores_the_session_and_hides_the_key_from_the_page() {
        let host = installed();
        host.on_fetch(|request| {
            let body = if request.url.contains("getLoginUid") {
                r#"{"uid":"986ce9c3-d314-4d81-a9e5-bdd0547521fb"}"#
            } else if request.url.contains("getLoginInfo") {
                r#"{"succeed":true,"accessToken":"secret-skey","webLoginVid":7}"#
            } else if request.url.contains("userInfo") {
                r#"{"name":"读者"}"#
            } else {
                "{}"
            }
            .as_bytes()
            .to_vec();
            Ok(openidea_plugin::HttpResponse {
                status: 200,
                headers: vec![],
                body,
            })
        });
        let mut plugin = Weread;
        let qr = message(&mut plugin, &host, json!({"type":"start-login"}));
        assert_eq!(qr["type"], "qr", "{qr}");
        assert!(qr["svg"].as_str().unwrap().contains("<svg"));
        let logged = message(&mut plugin, &host, json!({"type":"poll"}));
        assert_eq!(logged["type"], "logged-in");
        assert_eq!(logged["name"], "读者");
        let raw = host
            .view_messages()
            .into_iter()
            .map(|(_, text)| text)
            .collect::<String>();
        assert!(!raw.contains("secret-skey"));
        let stored = host::storage::get(SESSION_KEY).unwrap().unwrap();
        assert!(stored.contains("secret-skey"));
    }

    #[test]
    fn a_timed_out_poll_stays_pending() {
        let host = installed();
        host::storage::set(LOGIN_KEY, "986ce9c3-d314-4d81-a9e5-bdd0547521fb").unwrap();
        host.on_fetch(|_request| Err(Error::Failed("timed out".into())));
        let reply = message(&mut Weread, &host, json!({"type":"poll"}));
        assert_eq!(reply["type"], "pending", "{reply}");
    }

    #[test]
    fn shelf_and_chapter_follow_the_stored_session() {
        let host = installed();
        host::storage::set(
            SESSION_KEY,
            &json!({"vid":"7","skey":"secret-skey","name":"读者"}).to_string(),
        )
        .unwrap();
        host.on_fetch(|request| {
            let body = if request.url.contains("shelf/sync") {
                r#"{"books":[{"bookId":"10","title":"测试书","author":"甲","readUpdateTime":3}]}"#
            } else if request.url.contains("chapterInfos") {
                r#"{"data":[{"chapters":[{"chapterUid":4,"title":"第一章","level":1}]}]}"#
            } else if request.url.contains("/chapter/") {
                r#"{"content":[{"text":"正文一段"}]}"#
            } else {
                r#"{"name":"读者"}"#
            }
            .as_bytes()
            .to_vec();
            assert!(
                request
                    .headers
                    .iter()
                    .any(|(name, value)| name == "x-skey" && value == "secret-skey")
            );
            Ok(openidea_plugin::HttpResponse {
                status: 200,
                headers: vec![],
                body,
            })
        });
        let mut plugin = Weread;
        let shelf = message(&mut plugin, &host, json!({"type":"shelf"}));
        assert_eq!(shelf["books"][0]["title"], "测试书", "{shelf}");
        let book = message(&mut plugin, &host, json!({"type":"book","bookId":"10"}));
        assert_eq!(book["chapters"][0]["uid"], 4);
        let chapter = message(
            &mut plugin,
            &host,
            json!({"type":"chapter","bookId":"10","chapterUid":4}),
        );
        assert_eq!(chapter["paragraphs"][0], "正文一段");
        assert_eq!(
            host::storage::get("progress.10").unwrap().as_deref(),
            Some("4")
        );
    }

    #[test]
    fn opening_the_official_site_uses_the_browser() {
        let host = installed();
        let reply = message(&mut Weread, &host, json!({"type":"open-external"}));
        assert_eq!(reply["url"], "https://weread.qq.com/");
        assert_eq!(
            host.opened_urls(),
            vec!["https://weread.qq.com/".to_string()]
        );
    }

    #[test]
    fn denied_network_is_explained() {
        let host = MockHost::install().with_capabilities(&["storage"]);
        let reply = message(&mut Weread, &host, json!({"type":"start-login"}));
        assert_eq!(reply["type"], "error");
        assert!(reply["message"].as_str().unwrap().contains("网络权限"));
    }
}
