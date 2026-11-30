//! The real SMTP transport, built on lettre's async SMTP client.
//!
//! [`LettreTransport::new`] maps [`SmtpConfig`](crate::SmtpConfig)
//! onto lettre's builders: implicit TLS (`tls`) is lettre's
//! `relay` (SMTPS, port 465 by default), STARTTLS (`starttls`) is
//! `starttls_relay` (port 587 by default), and `off` is a
//! plaintext `builder_dangerous` client (a local relay only).
//! Authentication is sent only when a username + password are
//! both configured. Construction never opens a connection — the
//! first `send` dials — so a bad host surfaces as a send error,
//! not a startup error.

use lettre::message::header::ContentType;
use lettre::message::{Attachment, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};

use crate::{MailError, MailTransport, OutgoingMail, SmtpConfig, SmtpTls};

/// lettre-backed [`MailTransport`].
pub struct LettreTransport {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: lettre::Address,
}

impl LettreTransport {
    pub fn new(config: &SmtpConfig) -> Result<Self, MailError> {
        let from = config
            .from
            .parse::<lettre::Address>()
            .map_err(|e| MailError::Config(format!("DF_SMTP_FROM is not an email address: {e}")))?;
        let mut builder = match config.tls {
            SmtpTls::Tls => AsyncSmtpTransport::<Tokio1Executor>::relay(&config.host)
                .map_err(|e| MailError::Config(format!("SMTP relay setup failed: {e}")))?,
            SmtpTls::StartTls => AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&config.host)
                .map_err(|e| MailError::Config(format!("SMTP STARTTLS relay setup failed: {e}")))?,
            SmtpTls::Off => {
                AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(config.host.clone())
            }
        };
        builder = builder.port(config.port);
        if let (Some(username), Some(password)) = (&config.username, &config.password) {
            builder = builder.credentials(Credentials::new(username.clone(), password.clone()));
        }
        Ok(LettreTransport {
            transport: builder.build(),
            from,
        })
    }
}

impl MailTransport for LettreTransport {
    async fn send(&self, mail: &OutgoingMail) -> Result<(), MailError> {
        let to = mail
            .to
            .parse::<lettre::Address>()
            .map_err(|e| MailError::Transport(format!("bad recipient {:?}: {e}", mail.to)))?;
        let mut mixed = MultiPart::mixed().singlepart(SinglePart::plain(mail.body.clone()));
        for attachment in &mail.attachments {
            let content_type = ContentType::parse(attachment.content_type).map_err(|e| {
                MailError::Transport(format!(
                    "bad attachment content type {:?}: {e}",
                    attachment.content_type
                ))
            })?;
            mixed = mixed.singlepart(
                Attachment::new(attachment.file_name.clone())
                    .body(attachment.bytes.clone(), content_type),
            );
        }
        let message = Message::builder()
            .from(self.from.clone().into())
            .to(to.into())
            .subject(mail.subject.clone())
            .multipart(mixed)
            .map_err(|e| MailError::Transport(format!("cannot build message: {e}")))?;
        self.transport
            .send(message)
            .await
            .map_err(|e| MailError::Transport(e.to_string()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    /// A minimal SMTP server on loopback: greets, answers EHLO /
    /// MAIL / RCPT / DATA with 250 (354 for DATA), captures the
    /// message bytes up to the terminating `.` line, answers QUIT.
    /// Enough for lettre's client to complete a real SMTP
    /// conversation with no mail server involved.
    struct FakeSmtp {
        addr: std::net::SocketAddr,
        received: Arc<Mutex<Vec<String>>>,
        shutdown: tokio::sync::oneshot::Sender<()>,
    }

    impl FakeSmtp {
        async fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let received = Arc::new(Mutex::new(Vec::new()));
            let (shutdown_tx, mut shutdown_rx) = tokio::sync::oneshot::channel::<()>();
            let received_clone = received.clone();
            tokio::spawn(async move {
                loop {
                    let accept = tokio::select! {
                        _ = &mut shutdown_rx => break,
                        accepted = listener.accept() => accepted,
                    };
                    let Ok((socket, _)) = accept else { break };
                    let received = received_clone.clone();
                    tokio::spawn(async move {
                        let (reader, mut writer) = socket.into_split();
                        let mut lines = BufReader::new(reader).lines();
                        writer.write_all(b"220 fake-smtp ESMTP\r\n").await.unwrap();
                        let mut in_data = false;
                        let mut message = String::new();
                        while let Ok(Some(line)) = lines.next_line().await {
                            if in_data {
                                if line == "." {
                                    received.lock().unwrap().push(message.clone());
                                    message.clear();
                                    in_data = false;
                                    writer.write_all(b"250 OK queued\r\n").await.unwrap();
                                } else {
                                    message.push_str(&line);
                                    message.push('\n');
                                }
                                continue;
                            }
                            let upper = line.to_ascii_uppercase();
                            if upper.starts_with("EHLO") || upper.starts_with("HELO") {
                                writer
                                    .write_all(b"250-fake-smtp\r\n250 8BITMIME\r\n")
                                    .await
                                    .unwrap();
                            } else if upper.starts_with("MAIL FROM")
                                || upper.starts_with("RCPT TO")
                                || upper == "NOOP"
                                || upper == "RSET"
                            {
                                writer.write_all(b"250 OK\r\n").await.unwrap();
                            } else if upper == "DATA" {
                                in_data = true;
                                writer
                                    .write_all(b"354 End data with <CR><LF>.<CR><LF>\r\n")
                                    .await
                                    .unwrap();
                            } else if upper == "QUIT" {
                                writer.write_all(b"221 Bye\r\n").await.unwrap();
                                break;
                            } else {
                                writer.write_all(b"250 OK\r\n").await.unwrap();
                            }
                        }
                    });
                }
            });
            FakeSmtp {
                addr,
                received,
                shutdown: shutdown_tx,
            }
        }
    }

    #[tokio::test]
    async fn lettre_transport_delivers_to_a_loopback_smtp_server() {
        let server = FakeSmtp::start().await;
        let config = SmtpConfig {
            host: "127.0.0.1".to_string(),
            port: server.addr.port(),
            username: None,
            password: None,
            tls: SmtpTls::Off,
            from: "pos@example.com".to_string(),
        };
        let transport = LettreTransport::new(&config).unwrap();
        transport
            .send(&OutgoingMail {
                to: "manager@example.com".to_string(),
                subject: "KPI dashboard 2026-01-10".to_string(),
                body: "Decor POS report: kpi-dashboard.".to_string(),
                attachments: vec![crate::MailAttachment {
                    file_name: "kpi-2026-01-10.pdf".to_string(),
                    content_type: "application/pdf",
                    bytes: b"%PDF-1.4 fake pdf".to_vec(),
                }],
            })
            .await
            .unwrap();
        // The fake server captured exactly one message, addressed
        // to the recipient, with the subject and the attachment.
        let received = server.received.lock().unwrap();
        assert_eq!(received.len(), 1);
        let message = &received[0];
        assert!(message.contains("manager@example.com"), "{message}");
        assert!(message.contains("KPI dashboard 2026-01-10"), "{message}");
        assert!(message.contains("kpi-2026-01-10.pdf"), "{message}");
        assert!(message.contains("application/pdf"), "{message}");
        drop(received);
        let _ = server.shutdown.send(());
    }

    #[tokio::test]
    async fn lettre_transport_reports_an_unreachable_server() {
        // Port 1 on loopback refuses connections: the send must
        // fail with a transport error, not panic or hang.
        let config = SmtpConfig {
            host: "127.0.0.1".to_string(),
            port: 1,
            username: None,
            password: None,
            tls: SmtpTls::Off,
            from: "pos@example.com".to_string(),
        };
        let transport = LettreTransport::new(&config).unwrap();
        let err = transport
            .send(&OutgoingMail {
                to: "manager@example.com".to_string(),
                subject: "test".to_string(),
                body: "body".to_string(),
                attachments: vec![],
            })
            .await
            .unwrap_err();
        assert!(err.to_string().contains("SMTP send failed"), "{err}");
    }
}
