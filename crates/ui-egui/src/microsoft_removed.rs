// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! Removing an account that signs in with Microsoft (#2633). Microsoft gives a program like
//! MailCraft no way to end its own sign-in there (no revocation address for one program's
//! grant), so once the window has forgotten the tokens it says that Microsoft keeps the sign-in
//! until it runs out, on a line above the status bar with a button for Microsoft's own page.
//!
//! Nothing is opened, and no dialog either, unless the owner presses that button: a removal by
//! a script or an agent only puts the line up. A grant another account in the mailbox still
//! signs in with (the same user through the same application) is left alone: ending it there
//! would sign that one out too. A line goes once such an account has signed in again. More
//! than one removal waiting are offered one at a time, in the order they came, each grant once
//! (a later removal of the same grant brings its line up to date). Only the owner's own press
//! counts: a click the control channel sends does nothing.

use egui::Ui;
use mailcraft_model::sync::Tokens;
use mailcraft_model::{Account, Directory, Id, OAuthProvider};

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
    /// The application its grant is of (its own id, or this installation's when it named none),
    /// as it was when the account was removed.
    client: String,
}

impl MailApp {
    /// Before `gone`'s tokens are forgotten: when it held a Microsoft sign-in of its own that no
    /// account in the mailbox signs in with, the line is put up, with the page for its kind.
    pub(crate) fn note_microsoft_removed(&mut self, gone: &Account) {
        let Some(oauth) = gone.oauth.as_ref().filter(|o| o.provider == OAuthProvider::Microsoft) else { return };
        let client = self.effective_oauth(oauth.clone()).client_id;
        if gone.shared_of.is_some() || gone.archive_of.is_some() || self.signs_in_as_microsoft(gone, &client) {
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
        let removed = MicrosoftRemoved { page, account: gone.clone(), client };
        // The same grant owed already: its line says what this removal knows, in its place.
        match self.microsoft_removed.iter_mut().find(|r| same_user(&r.account, gone) && r.client == removed.client) {
            Some(owed) => *owed = removed,
            // lean: grows by one a removal; bounded by the accounts the owner removes before reading.
            None => self.microsoft_removed.push(removed),
        }
    }

    /// Every frame, whatever is laid out: a line goes once an account has signed in with its
    /// grant again (its tokens taken in), not when one is merely set up to.
    pub(crate) fn prune_microsoft_removed(&mut self) {
        if self.microsoft_removed.is_empty() {
            return;
        }
        let owed = std::mem::take(&mut self.microsoft_removed);
        self.microsoft_removed = owed.into_iter().filter(|r| !self.microsoft_signed_in(&r.account, &r.client, true)).collect();
    }

    /// Whether an account in the mailbox signs in to Microsoft as `a`'s user does, through the
    /// application `client` (an account's grant is its application's: another's is not ended).
    fn signs_in_as_microsoft(&self, a: &Account, client: &str) -> bool {
        self.microsoft_signed_in(a, client, false)
    }

    /// [`Self::signs_in_as_microsoft`], and with `done` only an account whose sign-in has
    /// completed in this window (its tokens taken in).
    fn microsoft_signed_in(&self, a: &Account, client: &str, done: bool) -> bool {
        self.session.mailbox.accounts.iter().any(|b| {
            same_user(a, b)
                && b.oauth.as_ref().is_some_and(|o| o.provider == OAuthProvider::Microsoft && self.effective_oauth(o.clone()).client_id == client)
                && (!done || self.signed_in_since_client_changed(b.id))
        })
    }

    /// Whether account `id` holds tokens, other than those it held when this installation's
    /// Microsoft application last changed (they are the old application's grant).
    fn signed_in_since_client_changed(&self, id: Id) -> bool {
        let before = self.microsoft_tokens_before.get(&id);
        [self.tokens.get(&id), self.graph_tokens.get(&id)].into_iter().flatten().any(|t| before.is_none_or(|b| !b.contains(&fingerprint(t))))
    }

    /// This installation's Microsoft application is about to change: what is held now was
    /// given to the one before.
    pub(crate) fn note_microsoft_client_changed(&mut self) {
        let held: Vec<(Id, u64)> = self.tokens.iter().chain(self.graph_tokens.iter()).map(|(id, t)| (*id, fingerprint(t))).collect();
        for (id, print) in held {
            // lean: one entry per token held at a change; bounded by the accounts and the changes.
            let prints = self.microsoft_tokens_before.entry(id).or_default();
            if !prints.contains(&print) {
                prints.push(print);
            }
        }
    }
}

/// Tokens told apart without keeping them: a hash of the access and refresh tokens, in memory
/// only, never written or shown.
fn fingerprint(t: &Tokens) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (t.access.as_str(), t.refresh.as_str()).hash(&mut h);
    h.finish()
}

/// Whether `a` and `b` sign in as the same user: the same address, or the same sign-in name when
/// that is an address (a bare name such as `admin` is anybody's in another directory), whatever
/// the case.
fn same_user(a: &Account, b: &Account) -> bool {
    let address = |x: &str, y: &str| x.contains('@') && x.eq_ignore_ascii_case(y);
    address(a.email.trim(), b.email.trim()) || address(a.login(), b.login())
}

/// The line for the first removal owed, while no account has signed in with its grant again.
pub(crate) fn bar(app: &mut MailApp, ui: &mut Ui) {
    app.prune_microsoft_removed();
    let Some(removed) = app.microsoft_removed.first() else { return };
    let page = removed.page;
    // The address as names are shown: format characters taken out, and capped.
    let address = mailcraft_names::shown(&removed.account.email, 254);
    let said = crate::i18n::fmt(
        tl!(
            "MailCraft has forgotten the sign-in of {address} on this computer. Microsoft keeps it until it expires; to end it now, remove MailCraft's access on Microsoft's page."
        ),
        &[("address", &address)],
    );
    let ctx = ui.ctx().clone();
    let buttons = [("microsoftRemovedOpen", tl!("Open Microsoft's page"), true), ("microsoftRemovedOk", tl!("OK"), false)];
    crate::updates::bar(app, ui, "microsoft_removed", &said, &buttons, |app, key| {
        // The owner's press only: a click the control channel sent (a script, an agent) neither
        // opens the page nor puts the line away.
        if app.driven || app.control_recent() {
            return;
        }
        if key == "microsoftRemovedOpen" {
            // Through the frame's links, which the host checks and opens (`browser.rs`).
            ctx.open_url(egui::OpenUrl::new_tab(page));
        }
        // Only the line that was shown goes; the next one owed comes up.
        if !app.microsoft_removed.is_empty() {
            app.microsoft_removed.remove(0);
        }
    });
}

#[cfg(test)]
#[path = "microsoft_removed_tests.rs"]
mod tests;
