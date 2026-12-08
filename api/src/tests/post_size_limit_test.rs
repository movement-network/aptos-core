// Copyright © Aptos Foundation
// SPDX-License-Identifier: Apache-2.0

//! The POST size limit through the server's own middleware stack, sent as raw
//! HTTP/1.1 so hyper parses exactly these bytes.

use super::new_test_context_with_config;
use aptos_api_test_context::{current_function_name, ApiSpecificConfig, TestContext};
use aptos_config::config::NodeConfig;
use poem::{
    web::{Compress, CompressionAlgo},
    IntoResponse,
};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const LIMIT: usize = 1024;

fn new_context_with_limit(test_name: String) -> TestContext {
    let mut node_config = NodeConfig::default();
    node_config.api.content_length_limit = Some(LIMIT as u64);
    new_test_context_with_config(test_name, node_config)
}

/// A valid view request, padded with JSON whitespace to `len` bytes.
fn view_request(len: usize) -> Vec<u8> {
    let mut body =
        br#"{"function":"0x1::chain_id::get","type_arguments":[],"arguments":[]}"#.to_vec();
    body.resize(len, b' ');
    body
}

async fn compress(algo: CompressionAlgo, data: Vec<u8>) -> Vec<u8> {
    let resp = Compress::new(data, algo).into_response();
    resp.into_body().into_vec().await.unwrap()
}

/// Asks the server to close the connection after its response.
const CLOSE: &str = "Connection: close\r\n";

/// POSTs `body` to /v1/view with the extra `headers`, then reads until the server
/// closes the connection. Returns the status, the raw response and whether the
/// server closed the connection within 10 seconds.
async fn raw_post(context: &TestContext, headers: &str, body: &[u8]) -> (u16, String, bool) {
    let ApiSpecificConfig::V1(address) = context.api_specific_config;
    let mut stream = tokio::net::TcpStream::connect(address).await.unwrap();
    let head = format!(
        "POST /v1/view HTTP/1.1\r\nHost: localhost\r\n\
         Content-Type: application/json\r\n{headers}\r\n"
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    // The server may reply and close before it has read the whole body.
    let _ = stream.write_all(body).await;
    let mut response = Vec::new();
    // A reset after the reply also counts as closed; keep whatever arrived.
    let read = stream.read_to_end(&mut response);
    let closed = tokio::time::timeout(Duration::from_secs(10), read)
        .await
        .is_ok();
    let response = String::from_utf8_lossy(&response).into_owned();
    let status = response.split(' ').nth(1).and_then(|s| s.parse().ok());
    (status.unwrap_or(0), response, closed)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_post_within_size_limit() {
    let context = new_context_with_limit(current_function_name!());

    let body = view_request(LIMIT);
    let headers = format!("{CLOSE}Content-Length: {}\r\n", body.len());
    let (status, resp, _) = raw_post(&context, &headers, &body).await;
    assert_eq!(status, 200, "{resp}");

    // Content-Length is the compressed size; the body decompresses to the limit.
    let body = compress(CompressionAlgo::GZIP, view_request(LIMIT)).await;
    let headers = format!(
        "{CLOSE}Content-Encoding: gzip\r\nContent-Length: {}\r\n",
        body.len()
    );
    let (status, resp, _) = raw_post(&context, &headers, &body).await;
    assert_eq!(status, 200, "{resp}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_post_rejects_gzip_body_expanding_past_size_limit() {
    let context = new_context_with_limit(current_function_name!());

    let body = compress(CompressionAlgo::GZIP, view_request(64 * LIMIT)).await;
    assert!(body.len() < LIMIT);
    let headers = format!(
        "{CLOSE}Content-Encoding: gzip\r\nContent-Length: {}\r\n",
        body.len()
    );
    let (status, resp, _) = raw_post(&context, &headers, &body).await;
    assert_eq!(status, 413, "{resp}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_post_rejects_brotli_body() {
    let context = new_context_with_limit(current_function_name!());

    // Even a valid Brotli body within the limit: its decoder sizes its window from the stream.
    let body = compress(CompressionAlgo::BR, view_request(LIMIT)).await;
    let headers = format!(
        "{CLOSE}Content-Encoding: br\r\nContent-Length: {}\r\n",
        body.len()
    );
    let (status, resp, _) = raw_post(&context, &headers, &body).await;
    assert_eq!(status, 415, "{resp}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_post_rejects_transfer_encoding() {
    let context = new_context_with_limit(current_function_name!());
    let body = view_request(4 * LIMIT);
    let chunked = [
        format!("{:x}\r\n", body.len()).as_bytes(),
        &body,
        b"\r\n0\r\n\r\n",
    ]
    .concat();

    // hyper keeps a Content-Length that comes before Transfer-Encoding: chunked, but
    // reads the body as chunked. The client does not ask to close; the server must.
    let headers = "Content-Length: 10\r\nTransfer-Encoding: chunked\r\n";
    let (status, resp, closed) = raw_post(&context, headers, &chunked).await;
    assert_eq!(status, 400, "{resp}");
    assert!(
        resp.contains("Transfer-Encoding is not supported"),
        "{resp}"
    );
    assert!(
        resp.contains(r#""error_code":"web_framework_error""#),
        "{resp}"
    );
    assert!(closed, "{resp}");

    // hyper drops a Content-Length that comes after Transfer-Encoding, so this is a
    // missing Content-Length, as before; it must close the connection too.
    let headers = "Transfer-Encoding: chunked\r\nContent-Length: 10\r\n";
    let (status, resp, closed) = raw_post(&context, headers, &chunked).await;
    assert_eq!(status, 411, "{resp}");
    assert!(closed, "{resp}");
}
