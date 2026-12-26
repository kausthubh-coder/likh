//! The one place that speaks HTTP. Headers given here (the bearer token) are
//! never formatted into an error.

use crate::error::{Result, T3Error};
use std::time::Duration;

pub(crate) struct Http {
    agent: ureq::Agent,
}

pub(crate) struct Reply {
    pub status: u16,
    pub content_type: String,
    pub session: Option<String>,
    pub body: String,
}

impl Http {
    pub fn new(timeout: Duration) -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(timeout))
            .http_status_as_error(false)
            // T3 answers its own origin; a redirect elsewhere would carry the token away.
            .max_redirects(0)
            .build()
            .into();
        Http { agent }
    }

    pub fn get(&self, url: &str) -> Result<Reply> {
        let response = self.agent.get(url).header("accept", "application/json").call().map_err(transport)?;
        read(response)
    }

    pub fn post(&self, url: &str, headers: &[(&str, &str)], content_type: &str, body: &str) -> Result<Reply> {
        let mut request = self.agent.post(url).header("content-type", content_type);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = request.send(body).map_err(transport)?;
        read(response)
    }

    pub fn delete(&self, url: &str, headers: &[(&str, &str)]) -> Result<Reply> {
        let mut request = self.agent.delete(url);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let response = request.call().map_err(transport)?;
        read(response)
    }
}

fn read(mut response: ureq::http::Response<ureq::Body>) -> Result<Reply> {
    let header = |name: &str| response.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
    let status = response.status().as_u16();
    let content_type = header("content-type").unwrap_or_default();
    let session = header("mcp-session-id");
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|e| T3Error::Protocol(format!("reading the answer failed ({e})")))?;
    Ok(Reply { status, content_type, session, body })
}

fn transport(error: ureq::Error) -> T3Error {
    // ureq's error text names the host and the failure, never request headers.
    T3Error::NotRunning(error.to_string())
}
