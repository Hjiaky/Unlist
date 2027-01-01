// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//! Host and port presets for live connections, from `mail-providers.json`.

use std::sync::LazyLock;

use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
pub struct Provider {
    pub key: String,
    pub name: String,
    pub domains: Vec<String>,
    pub imap_host: String,
    pub imap_port: i64,
    pub smtp_host: String,
    pub smtp_port: i64,
    pub smtp_security: String,
}

static PRESETS: LazyLock<Vec<Provider>> = LazyLock::new(|| {
    #[derive(Deserialize)]
    struct File {
        providers: Vec<Provider>,
    }
    let file: File = serde_json::from_str(include_str!("../unlist/mail/data/mail-providers.json"))
        .expect("the file is part of the program and read by a test");
    file.providers
});

// Microsoft account mail domains and servers: they generally need OAuth for IMAP (not supported).
const MICROSOFT_DOMAINS: [&str; 6] = ["outlook.com", "hotmail.com", "live.com", "msn.com", "outlook.de", "hotmail.de"];
const MICROSOFT_HOSTS: [&str; 3] = ["outlook.office365.com", "smtp-mail.outlook.com", "smtp.office365.com"];

pub fn presets() -> &'static [Provider] {
    &PRESETS
}

pub fn get(key: &str) -> Option<&'static Provider> {
    PRESETS.iter().find(|provider| provider.key == key)
}

fn domain(address: &str) -> String {
    address.rsplit('@').next().unwrap_or_default().to_lowercase()
}

/// The preset whose domains include the address's domain.
pub fn for_address(address: &str) -> Option<&'static Provider> {
    let domain = domain(address);
    PRESETS.iter().find(|provider| provider.domains.contains(&domain))
}

pub fn looks_like_microsoft(address: &str, hosts: &[&str]) -> bool {
    let of_microsoft = |host: &&str| MICROSOFT_HOSTS.iter().any(|end| host.to_lowercase().ends_with(end));
    MICROSOFT_DOMAINS.contains(&domain(address).as_str()) || hosts.iter().any(of_microsoft)
}

impl Provider {
    /// Where to create the app password, in English: show it with `tr`.
    pub fn app_password(&self) -> &'static str {
        match self.key.as_str() {
            "gmail" => {
                "Turn on 2-Step Verification for the Google Account, then create an app password at \
                 myaccount.google.com/apppasswords. The option is missing for work and school accounts, for accounts \
                 protected only by security keys and with Advanced Protection: use file import (Google Takeout) then."
            }
            "gmx" => {
                "In the GMX web mail settings, turn on access by POP3 and IMAP. With two-factor authentication on, \
                 create an application-specific password in the security settings."
            }
            "webde" => {
                "In the WEB.DE web mail settings, turn on access by POP3 and IMAP. With two-factor authentication \
                 on, create an application-specific password in the security settings."
            }
            "posteo" => "Posteo uses the account password for IMAP and SMTP; it has no separate app passwords.",
            "mailboxorg" => {
                "Use the account password, or, with two-factor authentication on, an application password created in \
                 the mailbox.org settings."
            }
            "fastmail" => {
                "Create an app password in Fastmail's settings under Privacy & Security, with access to IMAP and SMTP."
            }
            "icloud" => {
                "Turn on two-factor authentication for the Apple Account, then create an app-specific password at \
                 account.apple.com under Sign-In and Security."
            }
            _ => "",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, tr, with_lang};

    #[test]
    fn every_preset_is_complete_and_explained_in_both_languages() {
        assert_eq!(presets().len(), 7);
        for provider in presets() {
            assert_eq!(provider.imap_port, 993, "{}", provider.key);
            assert!([("ssl", 465), ("starttls", 587)].contains(&(&*provider.smtp_security, provider.smtp_port)));
            assert!(std::ptr::eq(get(&provider.key).unwrap(), provider));
            let english = provider.app_password();
            assert!(!english.is_empty());
            assert_ne!(with_lang(Lang::De, || tr(english)), english);
        }
    }

    #[test]
    fn a_preset_or_a_warning_from_the_address() {
        assert_eq!(for_address("Alex@GoogleMail.com").unwrap().key, "gmail");
        assert!(for_address("alex@example.org").is_none() && for_address("").is_none() && get("").is_none());
        assert!(looks_like_microsoft("alex@Outlook.com", &[]));
        assert!(looks_like_microsoft("alex@firm.example", &["", "Outlook.Office365.com"]));
        assert!(!looks_like_microsoft("alex@gmail.com", &["imap.gmail.com"]));
    }
}
