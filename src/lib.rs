mod network;
use network::{Profile, Session, Ssh};
use openidea_plugin::host::{self, Command};
use openidea_plugin::views::{View, ViewEvent, Viewport, Views};
use openidea_plugin::{Error, Invocation, LogLevel, Plugin, ProcessOutput, register_plugin};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};


thread_local! {
    static ENGLISH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn localized(zh: &'static str, en: &'static str) -> &'static str {
    if ENGLISH.with(|flag| flag.get()) { en } else { zh }
}

macro_rules! localized_format {
    ($zh:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if ENGLISH.with(|flag| flag.get()) {
            format!($en $(, $arg)*)
        } else {
            format!($zh $(, $arg)*)
        }
    };
}

const CONNECTIONS_KEY: &str = "connections";
const ACTIVE_KEY: &str = "active";
const HISTORY_KEY: &str = "query_history";
const HISTORY_LIMIT: usize = 100;
const STRING_PREVIEW_LIMIT: u64 = 200_000;
const PAGE_SIZE: u64 = 200;
const STREAM_LIMIT: u32 = 50;

const READ_COMMANDS: &[&str] = &[
    "PING",
    "ECHO",
    "DBSIZE",
    "INFO",
    "TIME",
    "LASTSAVE",
    "GET",
    "MGET",
    "GETRANGE",
    "STRLEN",
    "EXISTS",
    "TYPE",
    "TTL",
    "PTTL",
    "EXPIRETIME",
    "KEYS",
    "SCAN",
    "RANDOMKEY",
    "OBJECT",
    "MEMORY",
    "HGET",
    "HMGET",
    "HGETALL",
    "HKEYS",
    "HVALS",
    "HLEN",
    "HEXISTS",
    "HSCAN",
    "HSTRLEN",
    "HRANDFIELD",
    "LRANGE",
    "LLEN",
    "LINDEX",
    "LPOS",
    "SMEMBERS",
    "SISMEMBER",
    "SMISMEMBER",
    "SCARD",
    "SSCAN",
    "SRANDMEMBER",
    "ZRANGE",
    "ZREVRANGE",
    "ZRANGEBYSCORE",
    "ZREVRANGEBYSCORE",
    "ZRANGEBYLEX",
    "ZREVRANGEBYLEX",
    "ZCARD",
    "ZCOUNT",
    "ZSCORE",
    "ZMSCORE",
    "ZRANK",
    "ZREVRANK",
    "ZLEXCOUNT",
    "ZSCAN",
    "ZRANDMEMBER",
    "XLEN",
    "XRANGE",
    "XREVRANGE",
    "XINFO",
    "XPENDING",
    "GEOPOS",
    "GEODIST",
    "GEOHASH",
    "GEOSEARCH",
    "PFCOUNT",
    "BITCOUNT",
    "BITPOS",
    "BITFIELD_RO",
    "TOUCH",
];

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Connection {
    id: String,
    name: String,
    host: String,
    port: u16,
    db: u32,
    tls: bool,
    password: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
enum HistoryKind {
    Filter,
    Command,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
struct HistoryEntry {
    conn_id: String,
    db: u32,
    kind: HistoryKind,
    text: String,
    full_scan: bool,
    at: u128,
}

fn load_history() -> Result<Vec<HistoryEntry>, String> {
    let raw = host::storage::get(HISTORY_KEY).map_err(host_error)?;
    match raw {
        Some(raw) => serde_json::from_str(&raw).map_err(|e| localized_format!("读取查询历史失败：{e}", "Cannot read history: {e}")),
        None => Ok(Vec::new()),
    }
}

fn append_history(entry: HistoryEntry) -> Result<Vec<HistoryEntry>, String> {
    let mut history = load_history()?;
    history.insert(0, entry);
    history.truncate(HISTORY_LIMIT);
    let raw = serde_json::to_string(&history).map_err(|e| e.to_string())?;
    host::storage::set(HISTORY_KEY, &raw).map_err(host_error)?;
    Ok(history)
}

#[derive(Default)]
struct RedisViewer {
    session: Option<Session>,
    active: Option<String>,
}

fn now_millis() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn redis_cli_guidance() -> String {
    localized("无法运行 redis-cli：请在 设置 › 插件 › Redis Viewer 中允许「process:redis-cli」权限；如果 IDE 找不到 redis-cli，请在权限里为它选择本机可执行文件（例如 /opt/homebrew/bin/redis-cli）。", "Allow process:redis-cli under Settings › Plugins › Redis Viewer and select the local redis-cli executable.").into()
}

fn host_error(e: Error) -> String {
    let raw = e.to_string();
    match &e {
        Error::Denied(s) if s.contains("not trusted") => {
            localized("当前项目未受信任，IDE 不允许运行 redis-cli。请先信任当前项目，或关闭未受信任的项目。", "OpenIDEA cannot run redis-cli in an untrusted project.").into()
        }
        Error::Denied(s) if s.contains("redis-cli") => redis_cli_guidance(),
        Error::Failed(s) if s.contains("redis-cli") || s.contains("was not found on PATH") => redis_cli_guidance(),
        Error::Denied(s) if s == "storage" => {
            localized("无法读写插件存储：请在 设置 › 插件 › Redis Viewer 中允许「storage」权限。", "Allow storage under Settings › Plugins › Redis Viewer.").into()
        }
        Error::Denied(s) if s.contains("clipboard") => {
            localized("剪贴板权限被拒绝：请在 设置 › 插件 › Redis Viewer 中允许「clipboard」权限。", "Allow clipboard access under Settings › Plugins › Redis Viewer.").into()
        }
        _ => raw,
    }
}

fn load_connections() -> Result<Vec<Profile>, Error> {
    match host::storage::get(CONNECTIONS_KEY)? {
        Some(raw) if !raw.trim().is_empty() => serde_json::from_str(&raw).map_err(|e| Error::Failed(e.to_string())),
        _ => Ok(Vec::new()),
    }
}

fn persist_connections(list: &[Profile]) -> Result<(), Error> {
    let raw = serde_json::to_string(list).map_err(|e| Error::Failed(e.to_string()))?;
    host::storage::set(CONNECTIONS_KEY, &raw)
}

fn public_conn(c: &Profile) -> Value {
    json!({
        "id": c.id,
        "name": c.name,
        "host": c.host,
        "port": c.port,
        "db": c.db,
        "tls": c.tls,
        "hasPassword": !c.password.is_empty(),
        "ssh": c.ssh, "cluster": c.cluster,
    })
}

fn next_conn_id(list: &[Profile]) -> String {
    let mut n = now_millis();
    loop {
        let id = format!("c{n}");
        if !list.iter().any(|c| c.id == id) {
            return id;
        }
        n += 1;
    }
}

fn parse_u16_field(v: Option<&Value>, default: u16) -> Result<u16, String> {
    match v {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Number(n)) => n.as_u64().and_then(|n| u16::try_from(n).ok()).filter(|n| *n >= 1).ok_or_else(|| localized("端口需为 1–65535 的数字。", "Enter a port from 1 to 65535.").into()),
        Some(Value::String(s)) => s.trim().parse::<u16>().ok().filter(|n| *n >= 1).ok_or_else(|| localized("端口需为 1–65535 的数字。", "Enter a port from 1 to 65535.").into()),
        _ => Err(localized("端口需为 1–65535 的数字。", "Enter a port from 1 to 65535.").into()),
    }
}

fn parse_db_field(v: Option<&Value>, default: u32) -> Result<u32, String> {
    match v {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Number(n)) => n.as_u64().filter(|n| *n <= 4095).map(|n| n as u32).ok_or_else(|| localized("DB 序号需在 0–4095 之间。", "Enter a database number from 0 to 4095.").into()),
        Some(Value::String(s)) => s.trim().parse::<u32>().ok().filter(|n| *n <= 4095).ok_or_else(|| localized("DB 序号需在 0–4095 之间。", "Enter a database number from 0 to 4095.").into()),
        _ => Err(localized("DB 序号需在 0–4095 之间。", "Enter a database number from 0 to 4095.").into()),
    }
}

fn sanitize_cursor(raw: &str) -> String {
    if !raw.is_empty() && raw.chars().all(|c| c.is_ascii_digit()) { raw.to_string() } else { "0".into() }
}

fn value_to_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn parse_cli_json(raw: &str) -> Value {
    if raw.trim().is_empty() {
        return Value::Null;
    }
    serde_json::from_str(raw).unwrap_or_else(|_| Value::String(raw.to_string()))
}

fn parse_error_value(rest: &str) -> String {
    if let Ok(Value::String(s)) = serde_json::from_str::<Value>(rest) {
        return s;
    }
    rest.trim().trim_matches('"').to_string()
}

fn server_error_message(conn: &Connection, msg: &str) -> String {
    if msg.starts_with("MOVED ") || msg.starts_with("ASK ") {
        return localized("请使用 Cluster 模式重新连接以刷新槽位。","Reconnect in Cluster mode to refresh the slot map.").into();
    }
    let _ = conn;
    if msg.contains("NOAUTH") || msg.contains("WRONGPASS") || msg.contains("invalid password") {
        localized_format!("认证失败：Redis 需要密码或密码不正确（{msg}）。请检查连接配置中的密码。", "Redis authentication failed ({msg}). Check the password.")
    } else if msg.contains("WRONGTYPE") {
        localized_format!("类型不匹配：{msg}", "Wrong type: {msg}")
    } else if msg.contains("NOPERM") || msg.contains("no permissions") {
        localized_format!("当前 Redis 用户没有权限执行该操作：{msg}", "Permission denied: {msg}")
    } else if msg.contains("LOADING") {
        localized("Redis 正在加载数据集，请稍后再试。", "Redis is loading its dataset. Try again later.").into()
    } else if msg.contains("READONLY") {
        localized_format!("当前连接的是只读副本：{msg}", "Read-only replica: {msg}")
    } else {
        localized_format!("Redis 返回错误：{msg}", "Redis error: {msg}")
    }
}

fn friendly_transport_error(conn: &Connection, stderr: &str, stdout: &str) -> String {
    let detail = if !stderr.is_empty() {
        stderr
    } else if let Some(rest) = stdout.strip_prefix("error:") {
        return server_error_message(conn, &parse_error_value(rest));
    } else {
        stdout
    };
    let first = detail.lines().next().unwrap_or("").trim();
    let hostport = format!("{}:{}", conn.host, conn.port);
    if detail.contains("Could not connect to Redis") || detail.contains("Connection refused") || detail.contains("Failed to connect") {
        let hint = if conn.tls {
            localized("当前启用了 TLS，请确认服务端支持 TLS，或关闭连接配置里的 TLS 选项", "verify that the server supports TLS")
        } else {
            localized("请确认 Redis 已启动、地址和端口正确、网络可达", "check the host, port, network and server status")
        };
        return localized_format!("无法连接 Redis（{hostport}）：{hint}。", "Cannot connect to Redis ({hostport}): {hint}.");
    }
    if detail.contains("timed out") || detail.contains("Timeout") || detail.contains("timeout") {
        return localized_format!("连接 Redis（{hostport}）超时，请检查地址、端口或网络。", "Connection to {hostport} timed out. Check host, port and network.");
    }
    if detail.contains("WRONGPASS") || detail.contains("AUTH failed") || detail.contains("invalid password") {
        return localized("认证失败：密码错误，或 Redis 需要密码。请检查连接配置中的密码。", "Authentication failed. Check the Redis password.").into();
    }
    if detail.contains("SSL") || detail.contains("TLS") || detail.contains("handshake") {
        return localized_format!("TLS 连接失败（{hostport}）：{first}。请确认服务端启用了 TLS 且端口正确。", "TLS failed ({hostport}): {first}. Check server TLS support and port.");
    }
    localized_format!("redis-cli 执行失败（{hostport}）：{}", "redis-cli failed ({hostport}): {}", if first.is_empty() { localized("未知错误", "Unknown error") } else { first })
}

fn interpret_output(conn: &Connection, out: ProcessOutput) -> Result<String, String> {
    let stdout = out.stdout.trim_end_matches(|c| c == '\n' || c == '\r');
    let stderr = out.stderr.trim();
    if out.status != Some(0) {
        return Err(friendly_transport_error(conn, stderr, stdout));
    }
    if stderr.contains("WRONGPASS") || stderr.contains("AUTH failed") || stderr.contains("invalid password") {
        return Err(localized_format!("认证失败：{}。请检查连接配置中的密码。", "Authentication failed: {}. Check the password.",
            stderr.lines().next().unwrap_or(stderr).trim()
        ));
    }
    if let Some(rest) = stdout.strip_prefix("error:") {
        return Err(server_error_message(conn, &parse_error_value(rest)));
    }
    Ok(stdout.to_string())
}

fn build_command(conn: &Connection, db: u32, args: &[&str]) -> Command {
    let mut cmd = Command::new("redis-cli");
    cmd = cmd.arg("--json");
    if conn.tls {
        cmd = cmd.arg("--tls");
    }
    cmd = cmd
        .arg("-h")
        .arg(&conn.host)
        .arg("-p")
        .arg(&conn.port.to_string())
        .arg("-n")
        .arg(&db.to_string())
        .arg("-t")
        .arg("8");
    for a in args {
        cmd = cmd.arg(a);
    }
    if !conn.password.is_empty() {
        cmd = cmd.env("REDISCLI_AUTH", &conn.password);
    }
    cmd
}

fn run_cli(conn: &Connection, db: u32, args: &[&str]) -> Result<String, String> {
    let cmd = build_command(conn, db, args);
    let verb = args.first().filter(|v| v.len() < 24 && v.bytes().all(|c| c.is_ascii_alphabetic() || c == b'_')).copied().unwrap_or("query");
    let start = now_millis();
    host::log(LogLevel::Debug, &format!("redis-cli begin id={} db={db} verb={verb} argc={}", conn.id, args.len()));
    let result = host::run_command(&cmd, None, None).map_err(host_error)
        .and_then(|out| interpret_output(conn, out));
    host::log(LogLevel::Debug, &format!("redis-cli end id={} db={db} verb={verb} ok={} bytes={} ms={}",
        conn.id, result.is_ok(), result.as_ref().map_or(0, String::len), now_millis().saturating_sub(start)));
    result
}

fn call_json(conn: &Connection, db: u32, args: &[&str]) -> Result<Value, String> {
    let raw = run_cli(conn, db, args)?;
    Ok(parse_cli_json(&raw))
}

fn parse_info_field(info: &str, field: &str) -> Option<String> {
    info.lines().find_map(|line| {
        line.trim()
            .strip_prefix(field)
            .and_then(|rest| rest.strip_prefix(':'))
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    })
}

fn parse_keyspace(info: &str) -> Vec<Value> {
    let mut out = Vec::new();
    for line in info.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("db") else { continue };
        let Some((num_str, fields)) = rest.split_once(':') else { continue };
        let Ok(db) = num_str.parse::<u32>() else { continue };
        let mut keys = 0u64;
        let mut expires = 0u64;
        for pair in fields.split(',') {
            if let Some((k, v)) = pair.split_once('=') {
                match k.trim() {
                    "keys" => keys = v.trim().parse().unwrap_or(0),
                    "expires" => expires = v.trim().parse().unwrap_or(0),
                    _ => {}
                }
            }
        }
        out.push(json!({ "db": db, "keys": keys, "expires": expires }));
    }
    out.sort_by_key(|v| v["db"].as_u64().unwrap_or(0));
    out
}

fn normalize_pattern(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() || t == "*" {
        "*".into()
    } else if t.chars().any(|c| matches!(c, '*' | '?' | '[' | ']')) {
        t.to_string()
    } else {
        format!("*{t}*")
    }
}

fn scan_cursor_items(v: &Value) -> (String, Vec<Value>) {
    let arr = v.as_array().cloned().unwrap_or_default();
    let cursor = arr.first().map(value_to_string).filter(|c| !c.is_empty()).unwrap_or_else(|| "0".into());
    let items = arr.get(1).and_then(|x| x.as_array()).cloned().unwrap_or_default();
    (cursor, items)
}

fn normalize_score(v: Value) -> Value {
    match v {
        Value::String(s) => match s.parse::<f64>() {
            Ok(n) if n.is_finite() => serde_json::Number::from_f64(n).map(Value::Number).unwrap_or(Value::String(s)),
            _ => Value::String(s),
        },
        other => other,
    }
}

fn normalize_zset(v: &Value) -> Vec<Value> {
    let arr = v.as_array().cloned().unwrap_or_default();
    if !arr.is_empty() && arr.iter().all(|x| x.is_array()) {
        return arr
            .into_iter()
            .map(|pair| {
                let p = pair.as_array().cloned().unwrap_or_default();
                let member = p.first().cloned().unwrap_or(Value::Null);
                let score = normalize_score(p.get(1).cloned().unwrap_or(Value::Null));
                json!([member, score])
            })
            .collect();
    }
    arr.chunks(2)
        .filter(|c| c.len() == 2)
        .map(|c| json!([c[0], normalize_score(c[1].clone())]))
        .collect()
}

fn key_detail(conn: &Connection, db: u32, key: &str, cursor: &str, offset: u64) -> Result<Value, String> {
    let kind = value_to_string(&call_json(conn, db, &["TYPE", key])?);
    if kind == "none" {
        return Err(localized_format!("键「{key}」不存在（可能已过期或被删除）。", "Key “{key}” is missing or expired."));
    }
    let ttl = call_json(conn, db, &["TTL", key]).ok().and_then(|v| v.as_i64()).unwrap_or(-1);
    let encoding = call_json(conn, db, &["OBJECT", "ENCODING", key])
        .ok()
        .map(|v| value_to_string(&v))
        .filter(|s| !s.is_empty());
    let memory = call_json(conn, db, &["MEMORY", "USAGE", key]).ok().and_then(|v| v.as_u64());
    let cursor = sanitize_cursor(cursor);

    let value = match kind.as_str() {
        "string" => {
            let length = call_json(conn, db, &["STRLEN", key])?.as_u64().unwrap_or(0);
            let (text, truncated) = if length > STRING_PREVIEW_LIMIT {
                let end = (STRING_PREVIEW_LIMIT - 1).to_string();
                let raw = call_json(conn, db, &["GETRANGE", key, "0", &end])?;
                (value_to_string(&raw), true)
            } else {
                let raw = call_json(conn, db, &["GET", key])?;
                match raw {
                    Value::Null => (String::new(), false),
                    other => (value_to_string(&other), false),
                }
            };
            json!({ "kind": "string", "text": text, "length": length, "truncated": truncated })
        }
        "hash" => {
            let total = call_json(conn, db, &["HLEN", key])?.as_u64().unwrap_or(0);
            let raw = run_cli(conn, db, &["HSCAN", key, &cursor, "COUNT", &PAGE_SIZE.to_string()])?;
            let (next, items) = scan_cursor_items(&parse_cli_json(&raw));
            let pairs: Vec<Value> = items.chunks(2).filter(|c| c.len() == 2).map(|c| json!([c[0], c[1]])).collect();
            json!({ "kind": "hash", "total": total, "items": pairs, "cursor": next })
        }
        "list" => {
            let total = call_json(conn, db, &["LLEN", key])?.as_u64().unwrap_or(0);
            let end = offset.saturating_add(PAGE_SIZE - 1).to_string();
            let items = call_json(conn, db, &["LRANGE", key, &offset.to_string(), &end])?;
            let items = items.as_array().cloned().unwrap_or_default();
            json!({ "kind": "list", "total": total, "items": items, "offset": offset })
        }
        "set" => {
            let total = call_json(conn, db, &["SCARD", key])?.as_u64().unwrap_or(0);
            let raw = run_cli(conn, db, &["SSCAN", key, &cursor, "COUNT", &PAGE_SIZE.to_string()])?;
            let (next, items) = scan_cursor_items(&parse_cli_json(&raw));
            json!({ "kind": "set", "total": total, "items": items, "cursor": next })
        }
        "zset" => {
            let total = call_json(conn, db, &["ZCARD", key])?.as_u64().unwrap_or(0);
            let end = offset.saturating_add(PAGE_SIZE - 1).to_string();
            let raw = call_json(conn, db, &["ZRANGE", key, &offset.to_string(), &end, "WITHSCORES"])?;
            let items = normalize_zset(&raw);
            json!({ "kind": "zset", "total": total, "items": items, "offset": offset })
        }
        "stream" => {
            let total = call_json(conn, db, &["XLEN", key])?.as_u64().unwrap_or(0);
            let limit = STREAM_LIMIT.to_string();
            let items = call_json(conn, db, &["XRANGE", key, "-", "+", "COUNT", &limit])?;
            let items = items.as_array().cloned().unwrap_or_default();
            json!({ "kind": "stream", "total": total, "items": items, "offset": 0, "limited": total > STREAM_LIMIT as u64 })
        }
        other => json!({ "kind": "other", "note": localized_format!("暂不支持查看 {other} 类型的值", "Unsupported type: {other}") }),
    };

    Ok(json!({
        "key": key,
        "type": kind,
        "ttl": ttl,
        "encoding": encoding,
        "memory": memory,
        "value": value,
    }))
}

fn split_command(input: &str) -> Result<Vec<String>, String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut has_token = false;
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for ch in input.chars() {
        if escaped {
            cur.push(ch);
            has_token = true;
            escaped = false;
            continue;
        }
        match quote {
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                } else {
                    cur.push(ch);
                }
                has_token = true;
            }
            Some('"') => {
                if ch == '"' {
                    quote = None;
                } else if ch == '\\' {
                    escaped = true;
                } else {
                    cur.push(ch);
                }
                has_token = true;
            }
            _ => {
                if ch == '\'' || ch == '"' {
                    quote = Some(ch);
                    has_token = true;
                } else if ch == '\\' {
                    escaped = true;
                    has_token = true;
                } else if ch.is_whitespace() {
                    if has_token {
                        tokens.push(std::mem::take(&mut cur));
                        has_token = false;
                    }
                } else {
                    cur.push(ch);
                    has_token = true;
                }
            }
        }
        if tokens.len() > 64 {
            return Err(localized("命令参数过多（最多 64 个）。", "Too many arguments (maximum 64).").into());
        }
    }
    if escaped {
        return Err(localized("命令末尾有多余的反斜杠。", "Unexpected trailing backslash.").into());
    }
    if quote.is_some() {
        return Err(localized("命令中有未闭合的引号。", "Unclosed quote.").into());
    }
    if has_token {
        tokens.push(cur);
    }
    Ok(tokens)
}

fn run_console_command(conn: &Connection, db: u32, input: &str) -> Result<Value, String> {
    let tokens = split_command(input)?;
    let Some(first) = tokens.first() else {
        return Err(localized("请输入要执行的命令。", "Enter a command.").into());
    };
    let upper = first.to_ascii_uppercase();
    if upper == "SELECT" {
        return Err(localized("命令台为只读模式：切换数据库请在顶部选择 DB，不接受 SELECT。", "SELECT is blocked. Switch databases in Keys.").into());
    }
    if matches!(upper.as_str(), "AUTH" | "HELLO" | "QUIT" | "RESET") {
        return Err(localized_format!("命令台为只读模式：连接认证由连接配置管理，不接受 {upper}。", "Use connection settings for authentication. {upper} is blocked."));
    }
    if !READ_COMMANDS.iter().any(|c| *c == upper) {
        return Err(localized_format!("命令台为只读模式，{upper} 不是允许的只读查询命令。", "{upper} is unavailable in the read-only console."));
    }
    let args: Vec<&str> = tokens.iter().map(String::as_str).collect();
    let raw = run_cli(conn, db, &args)?;
    let data = if upper == "INFO" { Value::String(raw) } else { parse_cli_json(&raw) };
    Ok(json!({ "command": upper, "db": db, "data": data }))
}

impl RedisViewer {
    fn state_reply(&mut self) -> Result<Value, String> {
        let list = load_connections().map_err(host_error)?;
        let stored_active = host::storage::get(ACTIVE_KEY).map_err(host_error)?.filter(|s| !s.is_empty());
        let active = self.active.clone().or(stored_active).filter(|id| list.iter().any(|c| &c.id == id));
        self.active = active.clone();
        Ok(json!({
            "connections": list.iter().map(public_conn).collect::<Vec<_>>(),
            "active": active,
        }))
    }

    fn get_conn(&self, req: &Value) -> Result<Connection, String> {
        let profile = self.profile(req)?;
        if !profile.cluster && profile.ssh.is_none() { return Ok(profile.base); }
        let session = self.session.as_ref().filter(|x| x.profile == profile)
            .ok_or_else(|| localized("请重新连接。", "Reconnect first.").to_string())?;
        let mut conn = session.endpoint()?;
        if profile.cluster {
            if parse_db_field(req.get("db"), 0)? != 0 { return Err("Redis Cluster: DB 0 only".into()); }
            let map = session.topology.as_ref().ok_or("Reconnect to Redis Cluster")?;
            if let Some(key) = req["key"].as_str() { map.route(&mut conn, key)?; }
            if let Some(input) = req["input"].as_str() {
                let args = split_command(input)?;
                let index = match args.first().map(|a| a.to_ascii_uppercase()).as_deref() {
                    Some("MEMORY" | "OBJECT" | "XINFO") => 2,
                    Some("PING" | "INFO" | "TIME" | "ECHO" | "SCAN" | "DBSIZE" | "KEYS" | "LASTSAVE" | "RANDOMKEY") => return Ok(conn),
                    _ => 1,
                };
                if let Some(key) = args.get(index) { map.route(&mut conn, key)?; }
            }
        }
        Ok(conn)
    }

    fn profile(&self, req: &Value) -> Result<Profile, String> {
        let id = req.get("connId").and_then(|v| v.as_str()).unwrap_or("");
        let list = load_connections().map_err(host_error)?;
        list.into_iter().find(|c| c.id == id).ok_or_else(|| localized("连接不存在，请重新选择或新建连接。", "Select or add a connection.").to_string())
    }

    fn save_connection(&mut self, req: &Value) -> Result<Value, String> {
        let src = req.get("connection").unwrap_or(req);
        let host = src.get("host").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        if host.is_empty() {
            return Err(localized("请填写主机地址。", "Enter a host.").into());
        }
        if host.contains("://") {
            return Err(localized("主机地址只填 host（例如 127.0.0.1），不要带 redis:// 前缀。", "Enter only the host without redis://.").into());
        }
        if host.chars().any(|c| c.is_whitespace() || c == '/' || c == '?' || c == '#' || c == '@') {
            return Err(localized("主机地址不能包含空白、斜杠或 @。", "Host cannot contain whitespace, slashes or @.").into());
        }
        let port = parse_u16_field(src.get("port"), 6379)?;
        let db = parse_db_field(src.get("db"), 0)?;
        let tls = src.get("tls").and_then(|v| v.as_bool()).unwrap_or(false);
        let cluster = src["cluster"].as_bool().unwrap_or(false);
        let ssh: Option<Ssh> = serde_json::from_value(src["ssh"].clone()).map_err(|_| localized("SSH 配置不正确。", "Invalid SSH settings."))?;
        if let Some(config) = &ssh {
            config.validate(&host)?;
            if cluster { return Err(localized("集群需直接访问各主节点，不能共用单端口隧道。", "Cluster requires direct access to all primaries.").into()); }
        }
        if cluster && db != 0 { return Err("Redis Cluster: DB 0 only".into()); }
        let clear_password = src.get("clearPassword").and_then(|v| v.as_bool()).unwrap_or(false);
        let password = src.get("password").and_then(|v| v.as_str()).unwrap_or("");
        let name = src.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
        let name = if name.is_empty() { format!("{host}:{port}") } else { name.chars().take(80).collect() };
        let id = src.get("id").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty());

        let mut list = load_connections().map_err(host_error)?;
        let saved_id;
        if let Some(existing) = id.and_then(|id| list.iter_mut().find(|c| c.id == id)) {
            let endpoint_changed = existing.host != host || existing.port != port || existing.tls != tls || existing.cluster != cluster || existing.ssh != ssh;
            if endpoint_changed && !existing.password.is_empty() && password.is_empty() && !clear_password {
                return Err(localized("连接目标或连接方式已更改，请重新输入密码或勾选清除已保存的密码。", "Connection target or mode changed. Re-enter the password or clear the saved password.").into());
            }
            saved_id = existing.id.clone();
            existing.ssh = ssh;
            existing.cluster = cluster;
            existing.name = name;
            existing.host = host;
            existing.port = port;
            existing.db = db;
            existing.tls = tls;
            existing.password = if clear_password {
                String::new()
            } else if password.is_empty() {
                existing.password.clone()
            } else {
                password.to_string()
            };
        } else {
            saved_id = next_conn_id(&list);
            list.push(Profile {
                cluster,
                ssh,
                base: Connection {
                    id: saved_id.clone(),
                    name, host, port, db, tls,
                    password: if clear_password { String::new() } else { password.to_string() },
                },
            });
        }
        persist_connections(&list).map_err(host_error)?;
        if self.session.as_ref().is_some_and(|x| !list.contains(&x.profile)) { self.session = None; }
        let mut reply = self.state_reply()?;
        if let Some(obj) = reply.as_object_mut() {
            obj.insert("savedId".into(), Value::String(saved_id));
        }
        Ok(reply)
    }

    fn delete_connection(&mut self, req: &Value) -> Result<Value, String> {
        let id = req.get("connId").and_then(|v| v.as_str()).ok_or_else(|| localized("缺少连接 id。", "Missing connection ID.").to_string())?;
        let mut list = load_connections().map_err(host_error)?;
        list.retain(|c| c.id != id);
        persist_connections(&list).map_err(host_error)?;
        if self.session.as_ref().is_some_and(|x| !list.contains(&x.profile)) { self.session = None; }
        if self.active.as_deref() == Some(id) || host::storage::get(ACTIVE_KEY).map_err(host_error)?.as_deref() == Some(id) {
            self.active = list.first().map(|c| c.id.clone());
            let next = self.active.clone().unwrap_or_default();
            host::storage::set(ACTIVE_KEY, &next).map_err(host_error)?;
        }
        self.state_reply()
    }

    fn set_active(&mut self, req: &Value) -> Result<Value, String> {
        let id = req.get("connId").and_then(|v| v.as_str()).ok_or_else(|| localized("缺少连接 id。", "Missing connection ID.").to_string())?;
        let list = load_connections().map_err(host_error)?;
        if !list.iter().any(|c| c.id == id) {
            return Err(localized("连接不存在。", "Connection not found.").into());
        }
        self.active = Some(id.to_string());
        host::storage::set(ACTIVE_KEY, id).map_err(host_error)?;
        self.state_reply()
    }

    fn connect(&mut self, req: &Value) -> Result<Value, String> {
        let profile = self.profile(req)?;
        let db = parse_db_field(req.get("db"), profile.db)?;
        if profile.cluster && db != 0 { return Err("Redis Cluster: DB 0 only".into()); }
        self.session = None;
        let mut session = Session::start(profile)?;
        let conn = session.endpoint()?;
        let pong = parse_cli_json(&run_cli(&conn, db, &["PING"])?);
        if pong.as_str() != Some("PONG") {
            return Err(localized_format!("PING 返回了意外结果：{}", "Unexpected PING response: {}", value_to_string(&pong)));
        }
        let info = run_cli(&conn, db, &["INFO", "server"]).unwrap_or_default();
        if session.profile.cluster { session.discover()?; }
        let primaries = session.topology.as_ref().map(|m| m.count());
        let host = session.profile.host.clone();
        let port = session.profile.port;
        if session.profile.cluster || session.profile.ssh.is_some() { self.session = Some(session); }
        self.active = Some(conn.id.clone());
        let _ = host::storage::set(ACTIVE_KEY, &conn.id);
        Ok(json!({
            "info": {
                "pong": "PONG",
                "version": parse_info_field(&info, "redis_version"),
                "mode": parse_info_field(&info, "redis_mode"),
                "host": host, "port": port, "primaries": primaries,
                "db": db,
            }
        }))
    }

    fn keyspace(&self, req: &Value) -> Result<Value, String> {
        let conn = self.get_conn(req)?;
        let db = parse_db_field(req.get("db"), conn.db)?;
        if self.profile(req)?.cluster { return Ok(json!({"dbs":[]})); }
        let raw = run_cli(&conn, db, &["INFO", "keyspace"])?;
        Ok(json!({ "dbs": parse_keyspace(&raw) }))
    }

    fn scan(&self, req: &Value) -> Result<Value, String> {
        let mut conn = self.get_conn(req)?;
        let db = parse_db_field(req.get("db"), conn.db)?;
        let pattern = normalize_pattern(req.get("pattern").and_then(|v| v.as_str()).unwrap_or(""));
        let raw_cursor = req["cursor"].as_str().unwrap_or("0");
        let topology = self.session.as_ref().filter(|s| s.profile.id == conn.id).and_then(|s| s.topology.as_ref());
        let (index,cursor) = match topology {
            Some(map) => map.scan(&mut conn,raw_cursor)?,
            None => (0, sanitize_cursor(raw_cursor)),
        };
        let count = req.get("count").and_then(|v| v.as_u64()).unwrap_or(300).clamp(10, 1000);
        let count_s = count.to_string();
        let raw = run_cli(&conn, db, &["SCAN", &cursor, "MATCH", &pattern, "COUNT", &count_s])?;
        let reply = parse_cli_json(&raw);
        if !reply[1].is_array() || value_to_string(&reply[0]).parse::<u64>().is_err() {
            return Err(localized("SCAN 响应无效，请重新连接。","Invalid SCAN response. Reconnect.").into());
        }
        let (next, items) = scan_cursor_items(&reply);
        let next = topology.map_or(next.clone(), |map| map.advance(index, &next));
        let keys: Vec<Value> = items.iter().map(|x| Value::String(value_to_string(x))).collect();
        Ok(json!({ "keys": keys, "cursor": next, "done": next == "0", "pattern": pattern }))
    }

    fn exists(&self, req: &Value) -> Result<Value, String> {
        let conn = self.get_conn(req)?;
        let db = parse_db_field(req.get("db"), conn.db)?;
        let key = req
            .get("key")
            .and_then(|v| v.as_str())
            .filter(|k| !k.is_empty())
            .ok_or_else(|| localized("缺少键名。", "Missing key.").to_string())?;
        let raw = call_json(&conn, db, &["EXISTS", key])?;
        let exists = raw.as_u64().map(|n| n > 0).or_else(|| raw.as_i64().map(|n| n > 0)).unwrap_or(false);
        Ok(json!({ "exists": exists, "key": key }))
    }

    fn key(&self, req: &Value) -> Result<Value, String> {
        let conn = self.get_conn(req)?;
        let db = parse_db_field(req.get("db"), conn.db)?;
        let key = req
            .get("key")
            .and_then(|v| v.as_str())
            .filter(|k| !k.is_empty())
            .ok_or_else(|| localized("缺少键名。", "Missing key.").to_string())?;
        let cursor = sanitize_cursor(req.get("cursor").and_then(|v| v.as_str()).unwrap_or("0"));
        let offset = req.get("offset").and_then(|v| v.as_u64()).unwrap_or(0);
        key_detail(&conn, db, key, &cursor, offset)
    }

    fn record_filter(&self, req: &Value) -> Result<Value, String> {
        let conn = self.get_conn(req)?;
        let db = parse_db_field(req.get("db"), conn.db)?;
        let text = req.get("text").and_then(Value::as_str).unwrap_or("").trim();
        if text.is_empty() || text.len() > 16_384 {
            return Err(localized("筛选条件不能为空且不能超过 16 KB。", "Enter a filter up to 16 KB.").into());
        }
        let history = append_history(HistoryEntry {
            conn_id: conn.id,
            db,
            kind: HistoryKind::Filter,
            text: text.to_string(),
            full_scan: req.get("fullScan").and_then(Value::as_bool).unwrap_or(false),
            at: now_millis(),
        })?;
        Ok(json!({ "history": history }))
    }

    fn command(&self, req: &Value) -> Result<Value, String> {
        let conn = self.get_conn(req)?;
        let db = parse_db_field(req.get("db"), conn.db)?;
        let input = req.get("input").and_then(|v| v.as_str()).unwrap_or("").trim();
        if let Ok(tokens) = split_command(input) {
            if tokens.first().is_some_and(|verb| READ_COMMANDS.contains(&verb.to_ascii_uppercase().as_str())) {
                append_history(HistoryEntry {
                    conn_id: conn.id.clone(),
                    db,
                    kind: HistoryKind::Command,
                    text: input.to_string(),
                    full_scan: false,
                    at: now_millis(),
                })?;
            }
        }
        run_console_command(&conn, db, input)
    }

    fn handle_op(&mut self, op: &str, req: &Value) -> Result<Value, String> {
        match op {
            "ready" | "connections" => self.state_reply(),
            "open_repository" | "open_feedback" => {
                let url = if op == "open_repository" {
                    "https://github.com/Leo-Lion-h/openidea-redis-viewer"
                } else {
                    "https://github.com/Leo-Lion-h/openidea-redis-viewer/issues/new"
                };
                host::open_url(url).map_err(host_error)?;
                Ok(json!({}))
            }
            "history" => Ok(json!({ "history": load_history()? })),
            "record_filter" => self.record_filter(req),
            "save_connection" => self.save_connection(req),
            "delete_connection" => self.delete_connection(req),
            "set_active" => self.set_active(req),
            "connect" => self.connect(req),
            "keyspace" => self.keyspace(req),
            "scan" => self.scan(req),
            "disconnect" => {
                if self.session.as_ref().is_some_and(|s| req["connId"].as_str() == Some(&s.profile.id)) { self.session = None; }
                Ok(json!({}))
            }
            "measure" => {
                let conn = self.get_conn(req)?;
                let db = parse_db_field(req.get("db"), conn.db)?;
                let key = req["key"].as_str().ok_or("Missing key")?;
                if key.contains('\0') { return Err("Binary key unsupported".into()); }
                let bytes = call_json(&conn, db, &["MEMORY", "USAGE", key, "SAMPLES", "5"])?;
                if !bytes.is_null() && !bytes.is_u64() { return Err("Invalid MEMORY USAGE result".into()); }
                Ok(json!({"bytes": bytes}))
            }
            "exists" => self.exists(req),
            "key" => self.key(req),
            "command" => self.command(req),
            _ => Err(localized_format!("未知操作：{op}", "Unknown operation: {op}")),
        }
    }

    fn dispatch(&mut self, text: &str) -> Value {
        let req: Value = match serde_json::from_str(text) {
            Ok(v @ Value::Object(_)) => v,
            _ => return json!({ "ok": false, "error": localized("无法解析请求。", "Invalid request.") }),
        };
        let req_id = req.get("reqId").cloned().unwrap_or(Value::Null);
        let op = req.get("op").and_then(|v| v.as_str()).unwrap_or("");
        // Each panel supplies its own locale. Restore the previous value before returning.
        let previous = ENGLISH.with(|flag| flag.replace(req["locale"] == "en"));
        let label = match op {
            "connect" | "disconnect" | "measure" | "scan" | "key" | "command" | "exists" | "keyspace" => op,
            _ => "panel",
        };
        let seq = req_id.as_str().filter(|s| s.len() < 24 && s.starts_with("r") && s[1..].bytes().all(|b| b.is_ascii_digit())).unwrap_or("-");
        host::log(LogLevel::Debug, &format!("Redis Viewer begin seq={seq} op={label}"));
        let result = self.handle_op(op, &req);
        host::log(LogLevel::Debug, &format!("Redis Viewer end seq={seq} op={label} ok={}", result.is_ok()));
        ENGLISH.with(|flag| flag.set(previous));
        let data = match result {
            Ok(data) => data,
            Err(error) => return json!({ "ok": false, "reqId": req_id, "error": error }),
        };
        let mut reply = match data {
            Value::Object(mut map) => {
                map.insert("ok".into(), Value::Bool(true));
                Value::Object(map)
            }
            other => json!({ "ok": true, "data": other }),
        };
        if let Some(obj) = reply.as_object_mut() {
            obj.insert("reqId".into(), req_id);
        }
        reply
    }
}

impl Plugin for RedisViewer {
    fn run_command(&mut self, id: &str, _ctx: &Invocation, _arg: Option<&str>) -> Result<Option<String>, Error> {
        match id {
            "open" => {
                host::reveal_view("redis")?;
                Ok(None)
            }
            _ => Err(Error::NotFound(id.into())),
        }
    }
}

impl Views for RedisViewer {
    fn render(&mut self, _view: &str, _viewport: Option<Viewport>, _ctx: &Invocation) -> Result<View, Error> {
        Ok(View::message("Redis Viewer"))
    }

    fn handle(&mut self, view: &str, event: ViewEvent, _ctx: &Invocation) -> Result<(), Error> {
        if let ViewEvent::Message(text) = event {
            let reply = self.dispatch(&text);
            if let Err(e) = host::post_view_message(view, &reply.to_string()) {
                host::log(LogLevel::Warn, &format!("post_view_message failed: {e}"));
            }
        }
        Ok(())
    }
}

register_plugin!(RedisViewer, views);

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::mock::MockHost;
    use openidea_plugin::views::ViewEvent;

    fn caps() -> [&'static str; 3] {
        ["storage", "process:redis-cli", "clipboard"]
    }

    fn test_conn() -> Connection {
        Connection {
            id: "c1".into(),
            name: "local".into(),
            host: "127.0.0.1".into(),
            port: 6399,
            db: 0,
            tls: false,
            password: String::new(),
        }
    }

    fn mock_cli(mock: &MockHost) {
        mock.on_process("redis-cli", |args, _stdin| {
            let cmd_idx = args
                .iter()
                .position(|a| {
                    matches!(
                        a.as_str(),
                        "PING"
                            | "INFO"
                            | "TYPE"
                            | "TTL"
                            | "OBJECT"
                            | "MEMORY"
                            | "STRLEN"
                            | "GET"
                            | "GETRANGE"
                            | "HLEN"
                            | "HSCAN"
                            | "LLEN"
                            | "LRANGE"
                            | "SCARD"
                            | "SSCAN"
                            | "ZCARD"
                            | "ZRANGE"
                            | "XLEN"
                            | "XRANGE"
                            | "SCAN"
                    )
                })
                .expect("redis-cli args include a command");
            let cmd = args[cmd_idx].as_str();
            let rest = &args[cmd_idx + 1..];
            let stdout = match cmd {
                "PING" => "\"PONG\"".to_string(),
                "INFO" => match rest.first().map(String::as_str) {
                    Some("server") => "# Server\r\nredis_version:8.12.2\r\nredis_mode:standalone\r\n".into(),
                    _ => "# Keyspace\r\ndb0:keys=2,expires=1,avg_ttl=0\r\n".into(),
                },
                "SCAN" => "[\"0\",[\"demo:str\",\"demo:hash\"]]".into(),
                "TYPE" => "\"hash\"".into(),
                "TTL" => "110".into(),
                "OBJECT" => "\"hashtable\"".into(),
                "MEMORY" => "96".into(),
                "HLEN" => "2".into(),
                "HSCAN" => "[\"0\",[\"f1\",\"v1\",\"f2\",\"line1\\nline2\"]]".into(),
                "ZCARD" => "2".into(),
                "ZRANGE" => "[[\"m1\",1.5],[\"m2\",2]]".into(),
                _ => "null".into(),
            };
            Ok(ProcessOutput { status: Some(0), stdout, stderr: String::new() })
        });
    }

    fn call(plugin: &mut RedisViewer, req: Value) -> Value {
        plugin.dispatch(&req.to_string())
    }

    #[test]
    fn split_command_handles_quotes_and_escapes() {
        assert_eq!(split_command("GET foo").unwrap(), vec!["GET", "foo"]);
        assert_eq!(split_command("  keys  *:a* ").unwrap(), vec!["keys", "*:a*"]);
        assert_eq!(split_command("GET \"hello world\"").unwrap(), vec!["GET", "hello world"]);
        assert_eq!(split_command("GET 'it is'").unwrap(), vec!["GET", "it is"]);
        assert_eq!(split_command("GET \"a\\\"b\"").unwrap(), vec!["GET", "a\"b"]);
        assert_eq!(split_command("GET a\\ b").unwrap(), vec!["GET", "a b"]);
        assert_eq!(split_command("GET \"\"").unwrap(), vec!["GET", ""]);
        assert!(split_command("GET \"oops").is_err());
        assert!(split_command("GET oops\\").is_err());
        assert_eq!(split_command("   ").unwrap(), Vec::<String>::new());
    }

    #[test]
    fn normalize_pattern_wraps_plain_text() {
        assert_eq!(normalize_pattern(""), "*");
        assert_eq!(normalize_pattern("  "), "*");
        assert_eq!(normalize_pattern("*"), "*");
        assert_eq!(normalize_pattern("demo"), "*demo*");
        assert_eq!(normalize_pattern("user:*"), "user:*");
        assert_eq!(normalize_pattern("a?c"), "a?c");
        assert_eq!(normalize_pattern("x[12]"), "x[12]");
    }

    #[test]
    fn parse_keyspace_and_info_fields() {
        let dbs = parse_keyspace("# Keyspace\r\ndb2:keys=4,expires=1,avg_ttl=0\r\ndb0:keys=5,expires=1,avg_ttl=0,subexpiry=0\r\n");
        assert_eq!(dbs, vec![json!({"db":0,"keys":5,"expires":1}), json!({"db":2,"keys":4,"expires":1})]);
        let info = "# Server\r\nredis_version:8.12.2\r\nredis_mode:standalone\r\n";
        assert_eq!(parse_info_field(info, "redis_version").as_deref(), Some("8.12.2"));
        assert_eq!(parse_info_field(info, "redis_mode").as_deref(), Some("standalone"));
        assert_eq!(parse_info_field(info, "missing"), None);
    }

    #[test]
    fn saves_connections_without_exposing_passwords() {
        let mock = MockHost::install().with_capabilities(&caps());
        let mut plugin = RedisViewer::default();
        let saved = call(
            &mut plugin,
            json!({"op":"save_connection","reqId":"a1","connection":{"host":"127.0.0.1","port":6399,"password":"s3cret","db":0,"tls":false}}),
        );
        assert_eq!(saved["ok"], true, "{saved}");
        assert_eq!(saved["reqId"], "a1");
        let id = saved["savedId"].as_str().unwrap().to_string();
        assert_eq!(saved["connections"].as_array().unwrap().len(), 1);
        assert_eq!(saved["connections"][0]["name"], "127.0.0.1:6399");
        assert_eq!(saved["connections"][0]["hasPassword"], true);
        assert!(saved["connections"][0].get("password").is_none());
        assert!(!saved.to_string().contains("s3cret"));
        assert!(mock.storage().get("connections").unwrap().contains("s3cret"));

        let updated = call(
            &mut plugin,
            json!({"op":"save_connection","reqId":2,"connection":{"id":id,"name":"local","host":"127.0.0.1","port":6399,"password":""}}),
        );
        assert_eq!(updated["ok"], true, "{updated}");
        assert_eq!(updated["connections"][0]["name"], "local");
        assert_eq!(updated["connections"][0]["hasPassword"], true);
        assert!(mock.storage().get("connections").unwrap().contains("s3cret"));

        let cleared = call(
            &mut plugin,
            json!({"op":"save_connection","reqId":3,"connection":{"id":id,"host":"127.0.0.1","port":6399,"password":"","clearPassword":true}}),
        );
        assert_eq!(cleared["ok"], true, "{cleared}");
        assert_eq!(cleared["connections"][0]["hasPassword"], false);
        assert!(!mock.storage().get("connections").unwrap().contains("s3cret"));

        let deleted = call(&mut plugin, json!({"op":"delete_connection","reqId":4,"connId":id}));
        assert_eq!(deleted["ok"], true, "{deleted}");
        assert!(deleted["connections"].as_array().unwrap().is_empty());
    }

    #[test]
    fn history_is_local_shared_bounded_and_restored() {
        let mock = MockHost::install().with_capabilities(&caps());
        mock_cli(&mock);
        let mut plugin = RedisViewer::default();
        let saved = call(&mut plugin, json!({"op":"save_connection","connection":{"host":"127.0.0.1","port":6399}}));
        let id = saved["savedId"].as_str().unwrap();
        for i in 0..110 {
            let req = if i % 2 == 0 {
                json!({"op":"record_filter","connId":id,"db":i % 3,"text":format!("demo:{i}*"),"fullScan":true})
            } else {
                json!({"op":"command","connId":id,"db":i % 3,"input":"PING"})
            };
            let reply = call(&mut plugin, req);
            assert_eq!(reply["ok"], true, "{reply}");
        }
        let mut restarted = RedisViewer::default();
        let reply = call(&mut restarted, json!({"op":"history"}));
        let history = reply["history"].as_array().unwrap();
        assert_eq!(history.len(), 100);
        assert_eq!(history[0]["kind"], "command");
        assert_eq!(history[1]["text"], "demo:108*");
        assert_eq!(history[99]["text"], "demo:10*");
        assert_eq!(history[1]["fullScan"], true);
        assert_eq!(history[0]["connId"], id);
        assert_eq!(history[0]["db"], 1);
        assert!(history[0]["at"].as_u64().unwrap() > 0);
        assert!(mock.storage().contains_key(HISTORY_KEY));
    }

    #[test]
    fn history_keeps_connection_scope_and_excludes_authentication() {
        let mock = MockHost::install().with_capabilities(&caps());
        mock_cli(&mock);
        let mut plugin = RedisViewer::default();
        for name in ["first", "second"] {
            let saved = call(&mut plugin, json!({"op":"save_connection","connection":{"name":name,"host":"127.0.0.1","port":6399,"password":"connection-secret"}}));
            let id = saved["savedId"].as_str().unwrap();
            let recorded = call(&mut plugin, json!({"op":"record_filter","connId":id,"db":2,"text":"user:*"}));
            assert_eq!(recorded["ok"], true);
            let blocked = call(&mut plugin, json!({"op":"command","connId":id,"input":"AUTH private-password"}));
            assert_eq!(blocked["ok"], false);
        }
        let reply = call(&mut plugin, json!({"op":"history"}));
        let history = reply["history"].as_array().unwrap();
        assert_eq!(history.len(), 2);
        assert_ne!(history[0]["connId"], history[1]["connId"]);
        let raw = mock.storage().get(HISTORY_KEY).unwrap().clone();
        assert!(!raw.contains("private-password"));
        assert!(!raw.contains("connection-secret"));
        let missing = call(&mut plugin, json!({"op":"record_filter","connId":"missing","text":"*"}));
        assert_eq!(missing["ok"], false);
    }

    #[test]
    fn rejects_invalid_connection_fields() {
        let _mock = MockHost::install().with_capabilities(&caps());
        let mut plugin = RedisViewer::default();
        for (conn, needle) in [
            (json!({"host":"  "}), "主机"),
            (json!({"host":"redis://127.0.0.1"}), "redis://"),
            (json!({"host":"a b"}), "主机"),
            (json!({"host":"127.0.0.1","port":0}), "端口"),
            (json!({"host":"127.0.0.1","port":"abc"}), "端口"),
            (json!({"host":"127.0.0.1","port":70000}), "端口"),
            (json!({"host":"127.0.0.1","db":5000}), "DB"),
        ] {
            let reply = call(&mut plugin, json!({"op":"save_connection","reqId":1,"connection":conn}));
            assert_eq!(reply["ok"], false, "{reply}");
            assert!(reply["error"].as_str().unwrap().contains(needle), "{reply}");
        }
    }

    #[test]
    fn connects_scans_and_reads_typed_values() {
        let mock = MockHost::install().with_capabilities(&caps());
        mock_cli(&mock);
        let mut plugin = RedisViewer::default();
        let saved = call(&mut plugin, json!({"op":"save_connection","reqId":1,"connection":{"host":"127.0.0.1","port":6399}}));
        let id = saved["savedId"].as_str().unwrap().to_string();

        let connected = call(&mut plugin, json!({"op":"connect","reqId":2,"connId":id,"db":0}));
        assert_eq!(connected["ok"], true, "{connected}");
        assert_eq!(connected["info"]["version"], "8.12.2");
        assert_eq!(connected["info"]["mode"], "standalone");

        let keyspace = call(&mut plugin, json!({"op":"keyspace","reqId":3,"connId":id}));
        assert_eq!(keyspace["ok"], true, "{keyspace}");
        assert_eq!(keyspace["dbs"][0], json!({"db":0,"keys":2,"expires":1}));

        let scanned = call(&mut plugin, json!({"op":"scan","reqId":4,"connId":id,"pattern":"demo","cursor":"0"}));
        assert_eq!(scanned["ok"], true, "{scanned}");
        assert_eq!(scanned["keys"], json!(["demo:str","demo:hash"]));
        assert_eq!(scanned["pattern"], "*demo*");
        assert_eq!(scanned["done"], true);
        assert_eq!(scanned["cursor"], "0");

        let scan_run = mock.process_runs().into_iter().rev().find(|r| r.args.iter().any(|a| a == "SCAN")).unwrap();
        let joined = scan_run.args.join(" ");
        assert!(joined.contains("--json"), "{joined}");
        assert!(joined.contains("-h 127.0.0.1"), "{joined}");
        assert!(joined.contains("-p 6399"), "{joined}");
        assert!(joined.contains("-n 0"), "{joined}");
        assert!(joined.contains("SCAN 0 MATCH *demo* COUNT 300"), "{joined}");

        let hash = call(&mut plugin, json!({"op":"key","reqId":5,"connId":id,"key":"demo:hash"}));
        assert_eq!(hash["ok"], true, "{hash}");
        assert_eq!(hash["type"], "hash");
        assert_eq!(hash["ttl"], 110);
        assert_eq!(hash["encoding"], "hashtable");
        assert_eq!(hash["memory"], 96);
        assert_eq!(hash["value"]["kind"], "hash");
        assert_eq!(hash["value"]["total"], 2);
        assert_eq!(hash["value"]["items"], json!([["f1","v1"],["f2","line1\nline2"]]));
        assert_eq!(hash["value"]["cursor"], "0");

        // Cursor/offset inputs are sanitized before reaching redis-cli.
        let evil = call(&mut plugin, json!({"op":"scan","reqId":6,"connId":id,"cursor":"1 DEL x"}));
        assert_eq!(evil["ok"], true, "{evil}");
        let runs = mock.process_runs();
        assert!(runs.last().unwrap().args.iter().any(|a| a == "SCAN" ));
        assert!(runs.iter().all(|r| !r.args.iter().any(|a| a == "DEL")));

        // Unknown / unsupported keys and ids report friendly errors.
        let missing = call(&mut plugin, json!({"op":"key","reqId":7,"connId":"nope","key":"x"}));
        assert_eq!(missing["ok"], false);
        assert!(missing["error"].as_str().unwrap().contains("连接不存在"));
    }

    #[test]
    fn zset_and_set_values_are_normalized() {
        let mock = MockHost::install().with_capabilities(&caps());
        mock.on_process("redis-cli", |args, _stdin| {
            let out = if args.iter().any(|a| a == "ZCARD") {
                "1".to_string()
            } else if args.iter().any(|a| a == "ZRANGE") {
                "[[\"m1\",1.5],[\"m2\",\"2\"]]".to_string()
            } else if args.iter().any(|a| a == "SSCARD" || a == "SCARD") {
                "3".to_string()
            } else if args.iter().any(|a| a == "SSCAN") {
                "[\"0\",[\"x\",\"y\",\"z\"]]".to_string()
            } else if args.iter().any(|a| a == "TYPE") {
                "\"zset\"".to_string()
            } else if args.iter().any(|a| a == "TTL") {
                "-1".to_string()
            } else {
                "null".to_string()
            };
            Ok(ProcessOutput { status: Some(0), stdout: out, stderr: String::new() })
        });
        let conn = test_conn();
        let detail = key_detail(&conn, 0, "demo:zset", "0", 0).unwrap();
        assert_eq!(detail["type"], "zset");
        assert_eq!(detail["ttl"], -1);
        assert_eq!(detail["value"]["kind"], "zset");
        assert_eq!(detail["value"]["items"], json!([["m1", 1.5], ["m2", 2.0]]));

        let nested = normalize_zset(&json!(["m1", "1.5", "m2", "2"]));
        assert_eq!(nested, vec![json!(["m1", 1.5]), json!(["m2", 2.0])]);
    }

    #[test]
    fn console_is_read_only_and_parses_results() {
        let mock = MockHost::install().with_capabilities(&caps());
        let mut plugin = RedisViewer::default();
        let saved = call(&mut plugin, json!({"op":"save_connection","reqId":1,"connection":{"host":"127.0.0.1","port":6399}}));
        let id = saved["savedId"].as_str().unwrap().to_string();
        mock.on_process("redis-cli", |args, _stdin| {
            let out = if args.iter().any(|a| a == "INFO") {
                "# Server\r\nredis_version:8.12.2\r\n".to_string()
            } else {
                "\"PONG\"".to_string()
            };
            Ok(ProcessOutput { status: Some(0), stdout: out, stderr: String::new() })
        });

        let ping = call(&mut plugin, json!({"op":"command","reqId":2,"connId":id,"input":"ping"}));
        assert_eq!(ping["ok"], true, "{ping}");
        assert_eq!(ping["command"], "PING");
        assert_eq!(ping["data"], "PONG");

        let info = call(&mut plugin, json!({"op":"command","reqId":3,"connId":id,"input":"INFO server"}));
        assert_eq!(info["ok"], true, "{info}");
        assert!(info["data"].as_str().unwrap().contains("redis_version:8.12.2"));

        let before = mock.process_runs().len();
        for bad in ["SET a b", "DEL demo:str", "FLUSHALL", "select 1", "AUTH pw", "CONFIG GET *", "EVAL \"return 1\" 0", "GET \"oops"] {
            let reply = call(&mut plugin, json!({"op":"command","reqId":4,"connId":id,"input":bad}));
            assert_eq!(reply["ok"], false, "{bad}: {reply}");
        }
        assert_eq!(mock.process_runs().len(), before, "rejected commands must not spawn redis-cli");
        let select = call(&mut plugin, json!({"op":"command","reqId":5,"connId":id,"input":"select 1"}));
        assert!(select["error"].as_str().unwrap().contains("只读模式"), "{select}");
    }

    #[test]
    fn authenticated_commands_use_env_not_argv() {
        let mock = MockHost::install().with_capabilities(&["process:redis-cli"]);
        mock.on_process("redis-cli", |_args, _stdin| Ok(ProcessOutput { status: Some(0), stdout: String::new(), stderr: String::new() }));
        let mut conn = test_conn();
        conn.password = "s3cret".into();
        let _ = run_cli(&conn, 2, &["PING"]);
        let runs = mock.process_runs();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].env, vec![("REDISCLI_AUTH".to_string(), "s3cret".to_string())]);
        assert!(!runs[0].args.iter().any(|a| a.contains("s3cret")));
        let joined = runs[0].args.join(" ");
        assert!(joined.contains(" -n 2 "), "{joined}");
    }

    #[test]
    fn cli_errors_become_friendly_messages() {
        let conn = test_conn();
        let err = interpret_output(
            &conn,
            ProcessOutput {
                status: Some(0),
                stdout: "error:\"NOAUTH Authentication required.\"".into(),
                stderr: "AUTH failed: WRONGPASS invalid username-password pair or user is disabled.".into(),
            },
        )
        .unwrap_err();
        assert!(err.contains("认证失败"), "{err}");

        let err = interpret_output(
            &conn,
            ProcessOutput { status: Some(0), stdout: "error:\"NOAUTH Authentication required.\"".into(), stderr: String::new() },
        )
        .unwrap_err();
        assert!(err.contains("认证失败"), "{err}");

        let err = interpret_output(
            &conn,
            ProcessOutput {
                status: Some(1),
                stdout: String::new(),
                stderr: "Could not connect to Redis at 127.0.0.1:6398: setsockopt(TCP_NODELAY): Invalid argument".into(),
            },
        )
        .unwrap_err();
        assert!(err.contains("无法连接 Redis（127.0.0.1:6399）"), "{err}");

        let err = interpret_output(
            &conn,
            ProcessOutput { status: Some(0), stdout: "error:\"WRONGTYPE Operation against a key holding the wrong kind of value\"".into(), stderr: String::new() },
        )
        .unwrap_err();
        assert!(err.contains("类型不匹配"), "{err}");

        let denied = host_error(Error::Denied("process:redis-cli".into()));
        assert!(denied.contains("设置 › 插件"), "{denied}");
        assert!(denied.contains("redis-cli"), "{denied}");
    }

    #[test]
    fn view_events_round_trip_with_request_ids() {
        let mock = MockHost::install().with_capabilities(&caps());
        let mut plugin = RedisViewer::default();
        plugin.handle("redis", ViewEvent::Message(json!({"op":"ready","reqId":"r-1"}).to_string()), &mock.invocation()).unwrap();
        let messages = mock.view_messages();
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].0, "redis");
        let reply: Value = serde_json::from_str(&messages[0].1).unwrap();
        assert_eq!(reply["ok"], true, "{reply}");
        assert_eq!(reply["reqId"], "r-1");
        assert_eq!(reply["connections"], json!([]));

        plugin.handle("redis", ViewEvent::Message("not json".into()), &mock.invocation()).unwrap();
        let reply: Value = serde_json::from_str(&mock.view_messages()[1].1).unwrap();
        assert_eq!(reply["ok"], false);

        let missing = plugin.run_command("open", &mock.invocation(), None);
        assert!(missing.is_ok(), "reveal_view should succeed in the mock host");
        let unknown = plugin.run_command("nope", &mock.invocation(), None);
        assert!(unknown.is_err());
    }
}
