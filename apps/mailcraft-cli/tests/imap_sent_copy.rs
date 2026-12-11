// SPDX-FileCopyrightText: MailCraft contributors
// SPDX-License-Identifier: MIT OR Apache-2.0
//! A message sent from an IMAP account ends with exactly one copy in the server's mailbox for sent
//! mail, whatever became of the run that sent it (#2657): one the server wouldn't take, one whose
//! connection went before or while the copy was on its way, and one whose run was cut off after
//! sending all wait to go up, and the next run puts the copy there once. Until then the message
//! is not taken for one the server has. Fake servers and invented mail only.
#![cfg(not(target_arch = "wasm32"))]

#[allow(dead_code)]
#[path = "../../../crates/net/src/fake.rs"]
mod fake;

use std::sync::atomic::AtomicBool;

use fake::{Fake, FakeImap, FakeMailbox, FakeSmtp, ImapWorld, SmtpWorld};
use mailcraft_engine::Session;
use mailcraft_engine::cmd::account::{SyncTotals, apply_sync, apply_sync_part, sync_request};
use mailcraft_model::sync::SyncResult;
use mailcraft_model::{FolderKind, Id, Mailbox, Message, Queued};
use serde_json::json;

const PASSWORD: &str = "hunter2";

fn mailbox(raw: &str, flags: &str, uid_validity: u32) -> FakeMailbox {
    FakeMailbox { raw: raw.into(), flags: flags.into(), uid_validity, messages: Vec::new(), refuse_open: false, next_uid: 0 }
}

struct Rig {
    imap: FakeImap,
    smtp: FakeSmtp,
    s: Session,
    account: Id,
}

impl Rig {
    fn new() -> Rig {
        let imap = Fake::imap(ImapWorld {
            user: "ada@example.org".into(),
            password: PASSWORD.into(),
            uidplus: true,
            mailboxes: vec![mailbox("INBOX", "\\HasNoChildren", 11), mailbox("Sent", "\\HasNoChildren \\Sent", 21)],
            ..Default::default()
        });
        let smtp = Fake::smtp(SmtpWorld { user: "ada@example.org".into(), password: PASSWORD.into(), auth: true, ..Default::default() });
        let mut s = Session::at(Mailbox::with_local_account("", ""), 1_800_000_000, 0);
        let servers = json!({
            "email": "ada@example.org", "displayName": "Ada",
            "incoming": {"host": "127.0.0.1", "port": imap.port, "security": "none"},
            "outgoing": {"host": "127.0.0.1", "port": smtp.port, "security": "none"},
        });
        let account = s.run("account.add", &servers).unwrap()["id"].as_u64().unwrap();
        let mut rig = Rig { imap, smtp, s, account };
        // The folders follow the server's mailboxes before anything is sent.
        rig.sync();
        rig
    }

    fn send(&mut self, subject: &str) -> Id {
        let made = json!({"account": self.account, "to": "kit@example.org", "subject": subject, "body": "Hello."});
        self.s.run("mail.new", &made).unwrap();
        self.s.run("compose.send", &json!({})).unwrap();
        self.titled(subject)
    }

    /// One whole run, every piece taken in; returns the problems it told.
    fn sync(&mut self) -> Vec<String> {
        let mut request = sync_request(&self.s, self.account).unwrap();
        request.password = PASSWORD.into();
        let result = mailcraft_net::sync(&request);
        let errors = result.errors.clone();
        apply_sync(&mut self.s, result).unwrap();
        errors
    }

    /// A run whose pieces are taken in until `last` is, and no further: the program was closed or
    /// stopped there, whatever the run went on to do on the server.
    fn sync_cut_after(&mut self, last: impl Fn(&SyncResult) -> bool) {
        let mut request = sync_request(&self.s, self.account).unwrap();
        request.password = PASSWORD.into();
        let (mut totals, mut over) = (SyncTotals::default(), false);
        mailcraft_net::sync_with(&request, &AtomicBool::new(false), &mut |piece| {
            if over {
                return;
            }
            over = last(&piece);
            apply_sync_part(&mut self.s, &mut totals, piece).unwrap();
        });
        assert!(over, "the run never said that much");
    }

    fn titled(&self, subject: &str) -> Id {
        let ids: Vec<Id> = self.s.mailbox.messages.values().filter(|m| m.account == self.account && m.subject == subject).map(|m| m.id).collect();
        assert_eq!(ids.len(), 1, "{subject} here once");
        ids[0]
    }

    fn message(&self, id: Id) -> &Message {
        self.s.mailbox.message(id).unwrap()
    }

    fn in_sent_items(&self, id: Id) -> bool {
        self.s.mailbox.folder_of_kind(self.account, FolderKind::Sent) == Some(self.message(id).folder)
    }

    /// Its copy waits to go up.
    fn waits(&self, id: Id) -> bool {
        self.s.mailbox.queued.iter().any(|q| matches!(q, Queued::PlaceMessage { message, .. } if *message == id))
    }

    /// How many copies the server's mailbox for sent mail has of the message `subject`.
    fn copies_there(&self, subject: &str) -> usize {
        let needle = format!("Subject: {subject}\r\n");
        let world = self.imap.world();
        world
            .mailboxes
            .iter()
            .filter(|m| m.raw == "Sent")
            .flat_map(|m| m.messages.iter())
            .filter(|m| String::from_utf8_lossy(&m.body).contains(&needle))
            .count()
    }

    fn delivered(&self) -> usize {
        self.smtp.world().delivered.len()
    }

    /// The message is in Sent Items with the UID of its one copy on the server, and nothing waits.
    fn settled(&self, id: Id, subject: &str) {
        let m = self.message(id);
        assert!(self.in_sent_items(id), "in Sent Items");
        assert_eq!(self.copies_there(subject), 1, "one copy on the server");
        assert!(m.uid != 0 && m.synced.is_some_and(|s| s.uid == m.uid), "known by its UID there: {:?} {:?}", m.uid, m.synced);
        assert!(!self.waits(id), "nothing waits to go up");
        assert!(m.placed.is_empty());
    }
}

#[test]
fn a_copy_that_goes_up_at_once_is_there_once_and_nothing_waits() {
    let mut rig = Rig::new();
    let id = rig.send("Plain");
    assert_eq!(rig.sync(), Vec::<String>::new());
    assert_eq!(rig.delivered(), 1);
    rig.settled(id, "Plain");
    // Another run changes nothing.
    assert_eq!(rig.sync(), Vec::<String>::new());
    rig.settled(id, "Plain");
}

#[test]
fn a_copy_the_server_refused_waits_and_the_next_run_puts_it_there_once() {
    let mut rig = Rig::new();
    let id = rig.send("Refused");
    rig.imap.world().refuse = vec!["APPEND".into()];
    let errors = rig.sync();
    assert!(errors.iter().any(|e| e.starts_with("Couldn't keep a copy of \"Refused\" on the server")), "{errors:?}");
    assert_eq!((rig.delivered(), rig.copies_there("Refused")), (1, 0));
    // Sent, in Sent Items, and still not on the server: never taken for a copy there is.
    assert!(rig.in_sent_items(id) && rig.waits(id));
    rig.imap.world().refuse.clear();
    assert_eq!(rig.sync(), Vec::<String>::new());
    assert_eq!(rig.delivered(), 1, "sent once");
    rig.settled(id, "Refused");
}

#[test]
fn a_copy_refused_again_stays_in_sent_items_on_this_computer_only() {
    let mut rig = Rig::new();
    let id = rig.send("Twice refused");
    rig.imap.world().refuse = vec!["APPEND".into()];
    rig.sync();
    let errors = rig.sync();
    assert!(errors.iter().any(|e| e.contains("Twice refused")), "{errors:?}");
    // Said twice; the message stays where it is, kept here.
    assert!(rig.in_sent_items(id) && !rig.waits(id));
    assert!(rig.message(id).synced.is_none() && rig.message(id).placed.is_empty());
    rig.imap.world().refuse.clear();
    rig.sync();
    assert_eq!(rig.copies_there("Twice refused"), 0);
    assert!(rig.in_sent_items(id));
}

#[test]
fn a_connection_lost_before_the_copy_set_out_leaves_it_waiting() {
    let mut rig = Rig::new();
    let id = rig.send("Before");
    // The incoming server ends the session at the list of folders, before the copy goes.
    rig.imap.world().hang_up_on = Some("LIST".into());
    assert!(!rig.sync().is_empty());
    assert_eq!((rig.delivered(), rig.copies_there("Before")), (1, 0));
    assert!(rig.in_sent_items(id) && rig.waits(id));
    rig.imap.world().hang_up_on = None;
    assert_eq!(rig.sync(), Vec::<String>::new());
    assert_eq!(rig.delivered(), 1);
    rig.settled(id, "Before");
}

#[test]
fn a_connection_lost_while_the_copy_was_on_its_way_never_makes_a_second() {
    for arrived in [true, false] {
        let mut rig = Rig::new();
        let id = rig.send("On its way");
        if arrived {
            // The server keeps it, and hangs up before it says so.
            rig.imap.world().hang_up_after = Some("APPEND".into());
        } else {
            rig.imap.world().hang_up_on = Some("APPEND".into());
        }
        assert!(!rig.sync().is_empty());
        assert_eq!(rig.copies_there("On its way"), usize::from(arrived));
        assert!(rig.in_sent_items(id) && rig.waits(id), "arrived: {arrived}");
        rig.imap.world().hang_up_on = None;
        assert_eq!(rig.sync(), Vec::<String>::new());
        rig.settled(id, "On its way");
        assert_eq!(rig.delivered(), 1);
    }
}

#[test]
fn a_run_cut_off_after_sending_leaves_the_copy_waiting_and_the_next_puts_it_there_once() {
    for appended in [false, true] {
        let mut rig = Rig::new();
        let id = rig.send("Cut off");
        if !appended {
            // The copy never set out.
            rig.imap.world().hang_up_on = Some("LIST".into());
        }
        // Only the piece that says it was sent is taken in: the program was closed there.
        rig.sync_cut_after(|piece| !piece.sent.is_empty());
        assert_eq!(rig.copies_there("Cut off"), usize::from(appended));
        assert!(rig.in_sent_items(id) && rig.waits(id), "appended: {appended}");
        rig.imap.world().hang_up_on = None;
        assert_eq!(rig.sync(), Vec::<String>::new());
        rig.settled(id, "Cut off");
        assert_eq!(rig.delivered(), 1);
    }
}

#[test]
fn an_account_that_keeps_no_copy_puts_none_there_and_nothing_waits() {
    let mut rig = Rig::new();
    rig.s.run("account.edit", &json!({"id": rig.account, "skipSentAppend": true})).unwrap();
    let id = rig.send("Not kept");
    assert_eq!(rig.sync(), Vec::<String>::new());
    assert_eq!((rig.delivered(), rig.copies_there("Not kept")), (1, 0));
    assert!(rig.in_sent_items(id) && !rig.waits(id));
}
