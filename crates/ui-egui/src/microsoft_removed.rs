// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Removing an account that signs in with Microsoft (#2633). Microsoft gives a program like
//! MailCraft no way to end its own sign-in there (no revocation address for one program's
//! grant), so once the window has forgotten the tokens it says that Microsoft keeps the sign-in
//! until it runs out, on a line above the status bar with a button for Microsoft's own page.
//!
//! Nothing is opened, and no dialog either, unless the owner presses that button: a removal by
//! a script or an agent only puts the line up. A grant another account in the mailbox still
//! signs in with is left alone (ending it there would sign that one out too), and the line goes
//! once an account that signs in as that user is in the mailbox again.

use egui::Ui;
use mailcraft_model::{Account, Directory, OAuthProvider};

use crate::MailApp;

/// Where a personal Microsoft account's owner removes a program's access.
pub(crate) const PERSONAL_PAGE: &str = "https://account.live.com/consent/Manage";
/// Where a work or school account's owner removes a program they consented to (My Apps), where
/// their organisation lets them.
pub(crate) const WORK_PAGE: &str = "https://myapplications.microsoft.com/";

/// A removed account whose Microsoft sign-in may still be there, and the page that ends it.
pub(crate) struct MicrosoftRemoved {
    pub(crate) page: &'static str,
    account: Account,
}

impl MailApp {
    /// Before `gone`'s tokens are forgotten: when it held a Microsoft sign-in of its own that no
    /// account in the mailbox signs in with, the line is put up, with the page for its kind.
    pub(crate) fn note_microsoft_removed(&mut self, gone: &Account) {
        let Some(oauth) = gone.oauth.as_ref().filter(|o| o.provider == OAuthProvider::Microsoft) else { return };
        if gone.shared_of.is_some() || gone.archive_of.is_some() || self.signs_in_as_microsoft(gone) {
            return;
        }
        // The directory the sign-in named is believed first; then the settings and the address.
        let named = self.tokens.get(&gone.id).or_else(|| self.graph_tokens.get(&gone.id)).map(|t| Directory::of_tenant(&t.tenant));
        let personal = match named {
            Some(Directory::Personal) => true,
            Some(Directory::Organisation) => false,
            _ => oauth.is_personal(&gone.email),
        };
        let page = if personal { PERSONAL_PAGE } else { WORK_PAGE };
        self.microsoft_removed = Some(MicrosoftRemoved { page, account: gone.clone() });
    }

    /// Whether an account in the mailbox signs in to Microsoft as `a`'s user does.
    fn signs_in_as_microsoft(&self, a: &Account) -> bool {
        let same_user = |b: &Account| b.email.trim().eq_ignore_ascii_case(a.email.trim()) || b.login().eq_ignore_ascii_case(a.login());
        self.session.mailbox.accounts.iter().any(|b| same_user(b) && b.oauth.as_ref().is_some_and(|o| o.provider == OAuthProvider::Microsoft))
    }
}

/// The line, while it is owed and no account signs in as the removed one's user again.
pub(crate) fn bar(app: &mut MailApp, ui: &mut Ui) {
    let Some(removed) = app.microsoft_removed.as_ref() else { return };
    if app.signs_in_as_microsoft(&removed.account) {
        app.microsoft_removed = None;
        return;
    }
    let page = removed.page;
    let said = tl!(
        "MailCraft has forgotten this account's sign-in on this computer. Microsoft keeps it until it expires; to end it now, remove MailCraft's access on Microsoft's page."
    );
    let ctx = ui.ctx().clone();
    let buttons = [("microsoftRemovedOpen", tl!("Open Microsoft's page"), true), ("microsoftRemovedOk", tl!("OK"), false)];
    crate::updates::bar(app, ui, "microsoft_removed", said, &buttons, |app, key| {
        if key == "microsoftRemovedOpen" {
            // Through the frame's links, which the host checks and opens (`browser.rs`).
            ctx.open_url(egui::OpenUrl::new_tab(page));
        }
        app.microsoft_removed = None;
    });
}

#[cfg(test)]
#[path = "microsoft_removed_tests.rs"]
mod tests;
