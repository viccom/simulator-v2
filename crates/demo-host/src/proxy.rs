use axum::body::Body;
use axum::http::header::{self, HeaderName, HeaderValue};
use axum::http::{HeaderMap, Method, Response};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;

pub(crate) async fn forward(
    simulator_addr: &str,
    method: Method,
    uri: String,
    mut headers: HeaderMap,
    body: Body,
) -> Result<Response<Body>, String> {
    let body = axum::body::to_bytes(body, 16 * 1024 * 1024)
        .await
        .map_err(|error| format!("read request body: {error}"))?;
    let stream = TcpStream::connect(simulator_addr)
        .await
        .map_err(|error| format!("connect simulator {simulator_addr}: {error}"))?;
    let io = TokioIo::new(stream);
    let (mut sender, connection) = http1::handshake(io)
        .await
        .map_err(|error| format!("simulator HTTP handshake: {error}"))?;
    tokio::spawn(async move {
        let _ = connection.await;
    });

    headers.remove(header::HOST);
    headers.remove(header::CONTENT_LENGTH);
    if !body.is_empty() {
        headers.insert(
            header::CONTENT_LENGTH,
            HeaderValue::from_str(&body.len().to_string())
                .map_err(|error| format!("content length: {error}"))?,
        );
    }
    headers.insert(
        header::HOST,
        HeaderValue::from_str(simulator_addr)
            .map_err(|error| format!("simulator host header: {error}"))?,
    );

    let mut request = hyper::Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::from(body))
        .map_err(|error| format!("build simulator request: {error}"))?;
    *request.headers_mut() = headers;

    let upstream = sender
        .send_request(request)
        .await
        .map_err(|error| format!("simulator request failed: {error}"))?;
    let status = upstream.status();
    let upstream_headers = upstream.headers().clone();
    let body = upstream.into_body();

    let mut response = Response::new(Body::new(body));
    *response.status_mut() = status;
    for (name, value) in upstream_headers.iter() {
        if !is_hop_by_hop(name) && *name != header::CONTENT_LENGTH {
            response.headers_mut().insert(name.clone(), value.clone());
        }
    }
    Ok(response)
}

fn is_hop_by_hop(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
    )
}
