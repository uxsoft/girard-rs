//! GPUI's HTTP client, backed by reqwest on the app's tokio runtime. GPUI
//! uses it to load images from the web, such as those in the agent's Markdown.

use anyhow::Result;
use futures::{AsyncReadExt as _, FutureExt as _, future::BoxFuture};
use gpui_kit::http_client::{AsyncBody, HttpClient, Request, Response, Url, http::HeaderValue};

use crate::runtime;

pub struct ReqwestHttpClient {
    client: reqwest::Client,
    user_agent: HeaderValue,
}

impl ReqwestHttpClient {
    pub fn new() -> Self {
        let user_agent = concat!("zedpilot/", env!("CARGO_PKG_VERSION"));
        Self {
            client: reqwest::Client::builder()
                .user_agent(user_agent)
                .build()
                .unwrap_or_default(),
            user_agent: HeaderValue::from_static(user_agent),
        }
    }
}

impl HttpClient for ReqwestHttpClient {
    fn user_agent(&self) -> Option<&HeaderValue> {
        Some(&self.user_agent)
    }

    fn proxy(&self) -> Option<&Url> {
        None
    }

    fn send(&self, req: Request<AsyncBody>) -> BoxFuture<'static, Result<Response<AsyncBody>>> {
        let client = self.client.clone();
        let (parts, mut body) = req.into_parts();
        async move {
            let mut bytes = Vec::new();
            body.read_to_end(&mut bytes).await?;
            // gpui and reqwest may link different `http` versions, so go
            // through plain strings and bytes.
            let method = reqwest::Method::from_bytes(parts.method.as_str().as_bytes())?;
            let mut request = client.request(method, parts.uri.to_string()).body(bytes);
            for (name, value) in &parts.headers {
                request = request.header(name.as_str(), value.as_bytes());
            }
            let (status, headers, body) = runtime::on_tokio(async move {
                let response = request.send().await?;
                let status = response.status().as_u16();
                let headers: Vec<(String, Vec<u8>)> = response
                    .headers()
                    .iter()
                    .map(|(name, value)| (name.to_string(), value.as_bytes().to_vec()))
                    .collect();
                Ok((status, headers, response.bytes().await?))
            })
            .await?;
            let mut response = Response::builder().status(status);
            for (name, value) in headers {
                response = response.header(name, value);
            }
            Ok(response.body(AsyncBody::from(body.to_vec()))?)
        }
        .boxed()
    }
}
