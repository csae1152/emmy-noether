//! Mails of the account management: sent over SMTP, or saved as files as long
//! as no mail server is set up (on one's own machine only).

use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use askama::Template;
use lettre::message::{header::ContentType, Attachment, Mailbox, MultiPart, SinglePart};
use lettre::{Address, AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor};

const LOGO: &[u8] = include_bytes!("../static/logo-mail.png");

#[derive(Clone)]
pub enum Delivery {
    Smtp(AsyncSmtpTransport<Tokio1Executor>),
    Folder(PathBuf),
}

#[derive(Clone)]
pub struct Mailer {
    delivery: Delivery,
    from: Mailbox,
}

#[derive(Template)]
#[template(path = "mail.html")]
struct MailHtml<'a> {
    content: &'a Content,
}

/// What a mail says. `password`: text for the line of the password; `None`: no such line.
pub struct Content {
    pub title: &'static str,
    pub intro: &'static str,
    pub user: String,
    pub password: Option<String>,
    pub link: String,
    pub button: &'static str,
    pub note: &'static str,
}

impl Content {
    fn text(&self) -> String {
        let password = self.password.as_ref().map_or(String::new(), |p| format!("Password: {p}\n"));
        format!(
            "{}\n\n{}\n\nUser name: {}\n{password}\n{}: {}\n\n{}\n\nEmmy Noether\nCalibration-history analytics for quantum processors\n",
            self.title, self.intro, self.user, self.button, self.link, self.note
        )
    }
}

/// A plain address of the usual form, in lower case.
pub fn normalise(address: &str) -> Option<String> {
    let a = address.trim().to_lowercase();
    let host = a.rsplit_once('@')?.1;
    let usual = a.len() <= 254 && a.is_ascii() && host.contains('.') && !host.starts_with('[') && !a.contains(['"', ' ']);
    (usual && a.parse::<Address>().is_ok()).then_some(a)
}

impl Mailer {
    /// `url`: smtps://user:password@host (TLS) or
    /// smtp://user:password@host:587?tls=required (STARTTLS).
    pub fn smtp(url: &str, from: &str) -> Result<Mailer> {
        let (scheme, rest) = url.split_once("://").context("the SMTP address must start with smtps:// or smtp://")?;
        let host = rest.split(['/', '?']).next().unwrap_or_default();
        let host = host.rsplit_once('@').map_or(host, |h| h.1);
        let local = host == "localhost" || host.starts_with("localhost:") || host.starts_with("127.0.0.1");
        if scheme != "smtps" && !url.contains("tls=required") && !local {
            bail!("the SMTP connection would not be encrypted: use smtps://… or add ?tls=required");
        }
        // the message of the library may contain the address with the password
        let transport = AsyncSmtpTransport::<Tokio1Executor>::from_url(url)
            .map_err(|_| anyhow::anyhow!("the SMTP address is not valid (special characters in the password must be URL-encoded)"))?
            .timeout(Some(std::time::Duration::from_secs(20)))
            .build();
        Ok(Mailer { delivery: Delivery::Smtp(transport), from: from.parse().context("the sender address is not valid")? })
    }

    pub fn folder(dir: PathBuf) -> Mailer {
        Mailer { delivery: Delivery::Folder(dir), from: "Emmy Noether <noreply@localhost.localdomain>".parse().expect("valid") }
    }

    /// Folder for the mails, if they are not really sent.
    pub fn saved_to(&self) -> Option<&PathBuf> {
        match &self.delivery {
            Delivery::Folder(d) => Some(d),
            Delivery::Smtp(_) => None,
        }
    }

    pub async fn send(&self, c: &Content) -> Result<()> {
        let html = MailHtml { content: c }.render()?;
        let id = format!("<{}@{}>", crate::auth::random_token(), self.from.email.domain());
        let message = Message::builder()
            .from(self.from.clone())
            .to(Mailbox::new(None, c.user.parse()?))
            .subject(c.title)
            .message_id(Some(id))
            .multipart(
                MultiPart::alternative().singlepart(SinglePart::plain(c.text())).multipart(
                    MultiPart::related()
                        .singlepart(SinglePart::html(html.clone()))
                        .singlepart(Attachment::new_inline("logo".into()).body(LOGO.to_vec(), ContentType::parse("image/png")?)),
                ),
            )?;
        match &self.delivery {
            Delivery::Smtp(t) => {
                t.send(message).await.context("the mail server did not accept the message")?;
            }
            Delivery::Folder(dir) => {
                std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
                let name = format!("{}-{}", chrono::Utc::now().format("%Y%m%d-%H%M%S%3f"), c.user.replace(|c: char| !c.is_ascii_alphanumeric(), "_"));
                std::fs::write(dir.join(format!("{name}.eml")), message.formatted())?;
                // the same to open in a browser
                let page = dir.join(format!("{name}.html"));
                std::fs::write(dir.join("logo.png"), LOGO)?;
                std::fs::write(&page, html.replace("cid:logo", "logo.png"))?;
                println!("mail to {} saved: {}", c.user, page.display());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(normalise(" Ada.L@Lab.Example.org ").as_deref(), Some("ada.l@lab.example.org"));
        for bad in ["", "ada", "ada@", "@lab.org", "ada@lab", "a b@lab.org", "ada@lab.org\r\nBcc: x@y.org", "ada@[1.2.3.4]", "a@b@c.org", "Ada <ada@lab.org>"] {
            assert_eq!(normalise(bad), None, "{bad}");
        }
    }

    #[tokio::test]
    async fn passwords_do_not_travel_unencrypted() {
        let from = "Lab <noreply@lab.org>";
        assert!(Mailer::smtp("smtps://u:p@mail.lab.org", from).is_ok());
        assert!(Mailer::smtp("smtp://u:p@mail.lab.org:587?tls=required", from).is_ok());
        assert!(Mailer::smtp("smtp://127.0.0.1:2525", from).is_ok());
        for bad in ["smtp://u:secret@mail.lab.org:587", "mail.lab.org", "smtps://u:secret@mail.lab.org:x"] {
            let e = Mailer::smtp(bad, from).err().expect(bad);
            assert!(!format!("{e:#}").contains("secret"));
        }
    }
}
