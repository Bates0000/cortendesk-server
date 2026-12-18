use hbb_common::{
    bytes::Bytes,
    rendezvous_proto::{HeaderEntry, HttpProxyRequest, HttpProxyResponse},
};
use std::{sync::OnceLock, time::Duration};

static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

fn client() -> &'static reqwest::Client {
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(10))   // 必须小于 stream_connection 的 RECEIVE_TIMEOUT
            .build()
            .expect("http proxy client")
    })
}

fn console_url() -> String {
    crate::common::get_arg_opt("CORTENDESK_CONSOLE_URL")
        .unwrap_or_default()
        .trim()
        .trim_end_matches('/')
        .to_owned()
}

// hop-by-hop 头不能透传，尤其 Host / Content-Length
const HOP: &[&str] = &[
    "host", "content-length", "connection", "transfer-encoding", "keep-alive",
    "proxy-authenticate", "proxy-authorization", "te", "trailer", "upgrade",
];

pub async fn forward(req: HttpProxyRequest) -> HttpProxyResponse {
    let mut out = HttpProxyResponse::new();
    let base = console_url();

    // 只代理 /api/，别让 21116 变成任意 URL 的开放代理
    if base.is_empty() || !req.path.starts_with("/api/") {
        out.error = "invalid proxy target".into();
        return out;
    }
    let method = match req.method.as_str() {
        "GET" => reqwest::Method::GET,
        "POST" => reqwest::Method::POST,
        "PUT" => reqwest::Method::PUT,
        "DELETE" => reqwest::Method::DELETE,
        _ => { out.error = "method not allowed".into(); return out; }
    };

    let url = format!("{base}{}", req.path);   // base 是 http://127.0.0.1:8080
    let mut builder = client().request(method, &url);
    for h in req.headers.iter() {
        let name = h.name.to_ascii_lowercase();
        if HOP.contains(&name.as_str()) { continue; }
        if let (Ok(n), Ok(v)) = (
            reqwest::header::HeaderName::from_bytes(name.as_bytes()),
            reqwest::header::HeaderValue::from_str(&h.value),
        ) {
            builder = builder.header(n, v);   // Authorization: Bearer ... 在这里透传
        }
    }
    if !req.body.is_empty() {
        builder = builder.body(req.body.to_vec());
    }

    match builder.send().await {
        Ok(res) => {
            out.status = res.status().as_u16() as i32;
            for (n, v) in res.headers().iter() {
                let ln = n.as_str().to_ascii_lowercase();
                if HOP.contains(&ln.as_str()) { continue; }
                out.headers.push(HeaderEntry {
                    name: n.as_str().to_owned(),
                    value: v.to_str().unwrap_or_default().to_owned(),
                    ..Default::default()
                });
            }
            match res.bytes().await {
                // 客户端 http_proxy_response_to_json 把 body 当 UTF-8 文本解析
                Ok(b) => out.body = Bytes::from(b.to_vec()),
                Err(e) => out.error = e.to_string(),
            }
        }
        Err(e) => out.error = e.to_string(),
    }
    out
}
