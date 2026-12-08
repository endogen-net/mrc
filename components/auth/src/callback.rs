use crate::{AuthError, PendingLogin, Result};
use std::{net::Ipv4Addr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use zeroize::Zeroizing;

/// Binds only numeric IPv4 loopback, before authorization starts.
pub struct Loopback {
    listener: TcpListener,
    redirect: String,
}
impl Loopback {
    pub async fn bind(port: u16) -> Result<Self> {
        Self::bind_with_method(port, crate::LoginMethod::Dynamic).await
    }
    pub async fn bind_with_method(port: u16, method: crate::LoginMethod) -> Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
            .await
            .map_err(|error| AuthError::Listener.io(&error,"loopback_listener",None))?;
        let port = listener
            .local_addr()
            .map_err(|error| AuthError::Listener.io(&error,"loopback_listener",None))?
            .port();
        Ok(Self {
            listener,
            redirect: format!("http://{}:{port}/auth/callback", if method == crate::LoginMethod::Codex { "localhost" } else { "127.0.0.1" }),
        })
    }
    pub fn redirect_uri(&self) -> &str {
        &self.redirect
    }
    pub async fn receive(&self, pending: &PendingLogin) -> Result<String> {
        if pending.redirect_uri() != self.redirect {
            return Err(AuthError::Callback);
        }
        loop {
            let (mut socket, remote) = self
                .listener
                .accept()
                .await
                .map_err(|error| AuthError::Listener.io(&error,"loopback_listener",None))?;
            if !remote.ip().is_loopback() {
                continue;
            }
            let result = tokio::time::timeout(
                Duration::from_secs(crate::definitions::LOOPBACK_READ_SECONDS),
                read_callback(&mut socket, &self.redirect),
            )
            .await;
            let url=match result {Ok(Ok(url))=>url,Ok(Err(error))=>{let _=error.report_observation(&pending.reporting);continue;},Err(error)=>{let _=AuthError::Callback.safe_native(&error,"callback_read_deadline").report_observation(&pending.reporting);continue;}};
            let validation = pending.validate_callback_url(&url);
            let accepted = matches!(
                validation,
                Ok(())
                    | Err(AuthError::Declined
                        | AuthError::AuthorizationFailed
                        | AuthError::RegistrationIncomplete
                        | AuthError::Conflict)
            );
            let (status, body) = if accepted {
                (
                    "200 OK",
                    "Callback received. Return to MRC to check authentication. You may close this page.",
                )
            } else {
                ("400 Bad Request", "Callback rejected. Return to MRC.")
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: default-src 'none'\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            let delivery = tokio::time::timeout(
                Duration::from_secs(crate::definitions::LOOPBACK_WRITE_SECONDS),
                socket.write_all(response.as_bytes()),
            )
            .await;
            match delivery {Ok(Ok(()))=>{},Ok(Err(error))=>{let _=AuthError::Callback.io(&error,"write_callback_response",None).report_observation(&pending.reporting);},Err(error)=>{let _=AuthError::Callback.safe_native(&error,"callback_write_deadline").report_observation(&pending.reporting);}}
            if !accepted {if let Err(error)=&validation {let _=error.report_observation(&pending.reporting);}}
            if accepted {
                return Ok(url);
            }
            if matches!(validation, Err(AuthError::Expired)) {
                return Err(AuthError::Expired);
            }
        }
    }
}
async fn read_callback(socket: &mut TcpStream, redirect: &str) -> Result<String> {
    let mut bytes = Zeroizing::new(Vec::new());
    let mut chunk = [0u8; 1024];
    loop {
        let n = socket
            .read(&mut chunk)
            .await
            .map_err(|error| AuthError::Callback.io(&error,"read_callback_request",None))?;
        if n == 0 || bytes.len() + n > crate::definitions::LOOPBACK_MAX_BYTES {
            return Err(AuthError::Callback);
        }
        bytes.extend_from_slice(&chunk[..n]);
        if bytes.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    let request = std::str::from_utf8(&bytes).map_err(|error| AuthError::Callback.safe_native(&error,"decode_callback_request"))?;
    let mut lines = request.split("\r\n");
    let mut first = lines.next().ok_or(AuthError::Callback)?.split_whitespace();
    if first.next() != Some("GET") {
        return Err(AuthError::Callback);
    }
    let target = first.next().ok_or(AuthError::Callback)?;
    if !target.starts_with("/auth/callback?")
        || first.next() != Some("HTTP/1.1")
        || first.next().is_some()
    {
        return Err(AuthError::Callback);
    }
    let base = url::Url::parse(redirect).map_err(|error| AuthError::Callback.safe_native(&error,"decode_callback_request"))?;
    let expected_host = format!("127.0.0.1:{}", base.port().ok_or(AuthError::Callback)?);
    let hosts: Vec<_> = lines
        .filter_map(|line| line.split_once(':'))
        .filter(|(k, _)| k.eq_ignore_ascii_case("host"))
        .map(|(_, v)| v.trim())
        .collect();
    if hosts != [expected_host.as_str()] {
        return Err(AuthError::Callback);
    }
    Ok(format!("http://{expected_host}{target}"))
}
