// Copyright © Aptos Foundation
// SPDX-License-Identifier: Apache-2.0

use poem::{
    error::{ResponseError, SizedLimitError},
    http::{header, Method, StatusCode},
    web::{
        headers::{self, HeaderMapExt},
        CompressionAlgo,
    },
    Body, Endpoint, Error, Middleware, Request, Response, Result,
};
use std::{fmt, str::FromStr};

/// This middleware confirms that the Content-Length header is set and within
/// `max_size`, then rejects the body once the bytes read pass `max_size`.
/// runtime.rs runs it after request decompression, so that counts the
/// decompressed body. It only applies to POST requests.
pub struct PostSizeLimit {
    max_size: u64,
}

impl PostSizeLimit {
    pub fn new(max_size: u64) -> Self {
        Self { max_size }
    }
}

impl<E: Endpoint> Middleware<E> for PostSizeLimit {
    type Output = PostSizeLimitEndpoint<E>;

    fn transform(&self, ep: E) -> Self::Output {
        PostSizeLimitEndpoint {
            inner: ep,
            max_size: self.max_size,
        }
    }
}

/// Endpoint for PostSizeLimit middleware.
pub struct PostSizeLimitEndpoint<E> {
    inner: E,
    max_size: u64,
}

impl<E: Endpoint> Endpoint for PostSizeLimitEndpoint<E> {
    type Output = E::Output;

    async fn call(&self, mut req: Request) -> Result<Self::Output> {
        if req.method() != Method::POST {
            return self.inner.call(req).await;
        }

        // A Transfer-Encoding makes the framing ambiguous: hyper decodes the body as
        // chunked but keeps a Content-Length sent before it (and drops one sent after).
        // Reject it, 411 without a Content-Length as before, and close the connection.
        let content_length = req.headers().typed_get::<headers::ContentLength>();
        if req.headers().contains_key(header::TRANSFER_ENCODING) {
            let (status, message) = match content_length {
                None => (
                    StatusCode::LENGTH_REQUIRED,
                    "missing `Content-Length` header",
                ),
                Some(_) => (
                    StatusCode::BAD_REQUEST,
                    "Transfer-Encoding is not supported, use Content-Length",
                ),
            };
            return Err(CloseConnection { status, message }.into());
        }
        let content_length = content_length.ok_or(SizedLimitError::MissingContentLength)?;

        if content_length.0 > self.max_size {
            return Err(SizedLimitError::PayloadTooLarge.into());
        }

        // poem's Compression decodes "br" with a decoder that allocates the window the
        // stream declares, up to 1 GiB, before any byte is counted below. gzip and
        // deflate windows are 32 KiB, and poem leaves other encodings undecoded.
        let content_encoding = req.headers().get(header::CONTENT_ENCODING);
        let algo = content_encoding
            .and_then(|value| value.to_str().ok())
            .and_then(|value| CompressionAlgo::from_str(value).ok());
        if algo == Some(CompressionAlgo::BR) {
            return Err(Error::from_string(
                "Brotli request bodies are not supported",
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
            ));
        }

        // Fails with 413 as soon as more than max_size bytes have been read.
        let limit = usize::try_from(self.max_size).unwrap_or(usize::MAX);
        let body = req.take_body().into_bytes_limit(limit).await?;
        req.set_body(Body::from_bytes(body));

        self.inner.call(req).await
    }
}

/// An error whose response also closes the connection, so a request with
/// ambiguous framing cannot leave bytes behind for the next request.
#[derive(Debug)]
struct CloseConnection {
    status: StatusCode,
    message: &'static str,
}

impl fmt::Display for CloseConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message)
    }
}

impl std::error::Error for CloseConnection {}

impl ResponseError for CloseConnection {
    fn status(&self) -> StatusCode {
        self.status
    }

    fn as_response(&self) -> Response {
        Response::builder()
            .status(self.status)
            .header(header::CONNECTION, "close")
            .body(self.message)
    }
}

#[cfg(test)]
mod tests {
    use super::PostSizeLimit;
    use poem::{
        handler,
        http::{header, Method, StatusCode},
        Endpoint, EndpointExt, Request,
    };

    #[handler]
    async fn echo_len(body: Vec<u8>) -> String {
        body.len().to_string()
    }

    fn post(content_length: usize, body: Vec<u8>) -> Request {
        Request::builder()
            .method(Method::POST)
            .header(header::CONTENT_LENGTH, content_length)
            .body(body)
    }

    #[tokio::test]
    async fn test_post_size_limit_counts_bytes_read() {
        let ep = echo_len.with(PostSizeLimit::new(1024));

        let mut resp = ep.get_response(post(1024, vec![0; 1024])).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(resp.take_body().into_string().await.unwrap(), "1024");

        // A short Content-Length must not let a longer body through.
        let resp = ep.get_response(post(10, vec![0; 1025])).await;
        assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);

        let resp = ep.get_response(post(1025, vec![0; 1025])).await;
        assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);

        // The declared Content-Length alone is enough to reject.
        let resp = ep.get_response(post(1025, vec![0; 10])).await;
        assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }
}
