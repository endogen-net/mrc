//! HTTP framing, routing and bounded body acquisition. No scenario progression.
use bytes::Bytes;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{Request, Response, body::Incoming, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use std::{cell::RefCell, io};
use tokio::net::TcpStream;

pub(crate) enum Prepared {
    Sse(Vec<u8>),
    Reject(String),
}

pub(crate) enum Delivered {
    Reply,
    Rejection(String),
}

async fn acquire(request: Request<Incoming>) -> Result<(Value, usize), String> {
    if request.method() != "POST" || request.uri().path() != "/v1/responses"
        || request.uri().query().is_some()
    {
        return Err("expected POST /v1/responses".into());
    }
    let content_type = request.headers().get(hyper::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok()).unwrap_or("").split(';').next().unwrap_or("").trim();
    if !content_type.eq_ignore_ascii_case("application/json") {
        return Err("expected application/json content type".into());
    }
    let bytes = Limited::new(request.into_body(), crate::scenario::MAX_REQUEST_BYTES)
        .collect().await.map_err(|e| format!("request body acquisition: {e}"))?.to_bytes();
    let value = crate::responses::decode(&bytes)?;
    Ok((value, bytes.len()))
}

/// A single close-delimited HTTP/1 exchange. Completion is a local write fact,
/// not an acknowledgement from Turn. Hyper owns framing, including chunked input.
pub(crate) async fn exchange<F>(stream: TcpStream, prepare: F) -> io::Result<Delivered>
where F: FnOnce(Value, usize) -> io::Result<Prepared> {
    let prepare = RefCell::new(Some(prepare));
    let outcome = RefCell::new(None);
    let service = service_fn(|request| {
        let prepare = &prepare;
        let outcome = &outcome;
        async move {
            let prepared = match acquire(request).await {
                Ok((value, bytes)) => {
                    let callback = prepare.borrow_mut().take()
                        .ok_or_else(|| io::Error::other("more than one request on a closed connection"))?;
                    callback(value, bytes)?
                }
                Err(reason) => Prepared::Reject(reason),
            };
            let (status, content_type, bytes, delivered) = match prepared {
                Prepared::Sse(bytes) => (200, "text/event-stream", bytes, Delivered::Reply),
                Prepared::Reject(reason) => {
                    // No expected values or incoming context are reflected into an error response.
                    let bytes = json!({"error":{"type":"invalid_request_error",
                        "code":"simulator_expectation_failed","message":"Provider simulator rejected this exchange; inspect its evidence."}})
                        .to_string().into_bytes();
                    (400, "application/json", bytes, Delivered::Rejection(reason))
                }
            };
            *outcome.borrow_mut() = Some(delivered);
            Ok::<_, io::Error>(Response::builder().status(status)
                .header("content-type", content_type).header("connection", "close")
                .body(Full::<Bytes>::new(bytes.into())).expect("static response headers are valid"))
        }
    });
    http1::Builder::new().keep_alive(false).max_buf_size(32_768)
        .serve_connection(TokioIo::new(stream), service).await.map_err(io::Error::other)?;
    outcome.into_inner().ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "connection ended without a request"))
}

